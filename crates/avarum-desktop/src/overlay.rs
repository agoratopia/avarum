//! Pre-warmed native floating price-check overlay window (content-fitted `520px`
//! center-corridor docked window in `SidePanel` mode or `436px` compact card in
//! `NearCursor` mode, borderless, always-on-top, flat `--bg-base` shell with
//! translucent `1px` alpha hairlines).
//!
//! Spawned once hidden at application startup so triggering the global hotkey
//! updates props, positions near the cursor on the target monitor's DPI, and
//! calls `set_visible(true)` in `<40ms` with zero white flash.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use avarum_core::Game;
use avarum_core::api::{BoardEventKind, LeagueInfo};
use avarum_core::item_parser::{ItemFlag, ItemRarity, ParsedItem, parse_item_text};
use avarum_core::map_danger::{DangerModConfig, evaluate_map_danger};
use avarum_core::poe2_corruption::{
    evaluate_price_check_unique_hook, extract_live_prices_from_lookup,
};
use avarum_core::poe2_triage::evaluate_tablet_or_relic;
use avarum_core::price_check::{PriceIndexEntry, PriceIndexLookup, ProfitHook};
use avarum_core::trade_query::{
    ActiveFilters, IronRuneTier, StatIndex, TradeListing, WhatIfPreset, apply_what_if_for_item,
    build_smart_filters, build_trade_search_payload, compare_listing_mods,
    default_poe2_iron_rune_tier, eligible_what_if_presets, estimate_poe2_what_if_upgrade_cost,
    is_broad_price_currency, plan_empty_search_retry, poe2_iron_rune_tier_upgrades_item,
    trade_query_browser_url,
};
use avarum_core::unid_unique::{
    apply_unid_unique_selection, apply_unid_unique_smart_defaults, evaluate_unid_unique_id,
    resolve_unid_unique_candidates,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::desktop::tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use dioxus::desktop::tao::event::Event;
use dioxus::desktop::tao::monitor::MonitorHandle;
#[cfg(target_os = "windows")]
use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
use dioxus::desktop::tao::window::Theme;
use dioxus::desktop::{
    Config as DesktopConfig, DesktopContext, WindowBuilder, WindowCloseBehaviour, WindowEvent,
    use_muda_event_handler, use_tray_icon_event_handler, use_tray_menu_event_handler, use_window,
    use_wry_event_handler,
};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use tokio::sync::{mpsc, watch};

use crate::api::{ApiClient, ApiClientError};
use crate::comp_drawer::{
    COMP_BLUR_HANDSHAKE_MS, COMP_DRAWER_LEAVE_GRACE_MS, COMP_HOVER_CLOSE_GRACE_MS,
    COMP_HOVER_OPEN_DELAY_MS, COMP_TRIANGLE_HOLD_MS, CompDrawerApp, CompDrawerAppProps,
    CompDrawerBridge, CompDrawerRequest, CompDrawerSide, OverlayAnchorRect,
    build_comp_drawer_config, close_comp_drawer_window, compute_comp_drawer_rect,
    estimate_comp_drawer_height, is_moving_toward_drawer,
};
use crate::config::{AppConfig, OverlayPlacement, save_config_to};
use crate::db::{DbWriteOp, DesktopDbContext};
use crate::format::{
    format_clean_amount, format_int, format_timestamp_freshness, pick_default_league,
    resolve_active_league,
};
#[cfg(target_os = "windows")]
use crate::hotkey::{CaptureOutcome, HideoutOutcome, capture_hovered_item, send_hideout_command};
use crate::hotkey::{
    CursorDismissCheck, CursorTracker, HotkeyTrigger, MONITOR_MARGIN, MonitorRect,
    OVERLAY_MAX_HEIGHT, OVERLAY_WIDTH, OverlayHeightHints, OverlayPreviewDraft, TrayCommand,
    TrayHandles, compute_overlay_rect, evaluate_cursor_auto_dismiss, hotkeys_conflict,
    parse_hotkey_chord, pick_monitor_index_for_cursor, scale_logical_px,
};
use crate::hotkey_hook::HookBindings;
#[cfg(target_os = "windows")]
use crate::hotkey_hook::{HookAction, KeyboardHookHandle, RemnantWatchRect};
use crate::notifications::NotificationSender;
use crate::notifications::system::{
    clipboard_error_alert, config_save_error_alert, hotkeys_pause_notice, poesessid_expired_alert,
    system_warning, trade_catalog_error_alert,
};
#[cfg(target_os = "windows")]
use crate::notifications::system::{hotkey_error_alert, uipi_elevation_alert};
use crate::poeprices::{PoePricesClient, PoePricesEstimate, is_eligible_for_poeprices};
use crate::price_history::{
    PriceHistoryEntry, PriceHistoryHandle, PriceHistoryStore, best_positive_hook,
    default_history_base_unit, is_exchange_index_entry, resolve_index_entry_unit_base,
    should_persist_live_median,
};
#[cfg(target_os = "windows")]
use crate::remnant_ocr::{RemnantCaptureError, capture_and_ocr_remnant_window};
use crate::remnant_overlay::{
    RemnantOverlayApp, RemnantOverlayAppProps, RemnantOverlayBridge, RemnantOverlayRequest,
    build_remnant_overlay_config, close_remnant_overlay_window, sample_remnant_preview_rows,
};
use crate::routes::{MarketNavTarget, Poe2CorruptionPrefill, ToolId};
use crate::trade_catalog::{
    default_trade_catalog_cache_path, load_cached_stat_index_async, load_or_fetch_trade_catalog,
    next_catalog_refresh_delay,
};
use crate::trade_client::{
    TradeClient, TradeClientError, TradeRequestStatus, TradeSearchOptions, TradeSearchResult,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::{
    FilterChange, FilterChangeKind, ListingHoverEvent, ListingsTape, ListingsTapeError,
    ModFilterDeck, Poe2UpgradeStrip, PoePricesEstimateStrip, ProfitHookStrip, RarityHeader,
    SparklineSvg, TabletRelicTriageStrip, UnidIdWorthStrip, UnidUniquePickerStrip,
    UniqueVaalHookStrip, focus_first_invalid_mod_well, format_dual_price, format_dual_price_parts,
    format_listing_equipment_summary, format_native_price, format_native_price_parts,
    format_what_if_delta_and_base, glance_empty_status, has_invalid_mod_range, has_loosable_bounds,
    loosen_filter_bounds, measure_listing_row_top, merge_and_renormalize_listings, open_trade_url,
    profit_hook_target, rarity_slug, resolve_stack_total,
};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, FigureSize, SignedFigure, SignedPercent, use_presence, use_presence_value,
};

const FOCUS_GRACE_MS: u64 = 250;
const DRAG_BLUR_GUARD_MS: u64 = 350;
const OVERLAY_PRE_REVEAL_WAIT_MS: u64 = 36;
const AUTO_SEARCH_GRACE_MS: u64 = 280;

/// Formats a polite screen-reader announcement when a live trade search finishes
/// inside the Price Check overlay.
#[must_use]
pub fn format_overlay_search_announcement(
    total: u64,
    live_median: Option<f64>,
    native_live: Option<(f64, &str)>,
    base_unit: &str,
    divine_rate: Option<f64>,
    preset: Option<WhatIfPreset>,
) -> String {
    let prefix = preset.map_or_else(String::new, |p| format!("{}: ", p.label()));
    if total == 0 {
        return format!("{prefix}Search complete: no live listings found.");
    }
    let noun = if total == 1 { "listing" } else { "listings" };
    let count_txt = format_int(total);
    let price_txt = live_median
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| format_dual_price(v, base_unit, divine_rate).0)
        .or_else(|| {
            native_live
                .filter(|(amt, _)| amt.is_finite() && *amt > 0.0)
                .map(|(amt, slug)| format_native_price(amt, slug))
        });
    match price_txt {
        Some(price) => format!("{prefix}Search complete: {count_txt} {noun}, median {price}."),
        None => format!("{prefix}Search complete: {count_txt} {noun}."),
    }
}

/// Formats a polite screen-reader announcement on rate-limit cooldown transitions
/// so screen readers are notified when throttling starts or clears without
/// announcing every second tick.
#[must_use]
pub fn format_overlay_cooldown_announcement(
    queued_secs: Option<u64>,
    cooldown_secs: u64,
    was_cooling: bool,
) -> Option<String> {
    if let Some(secs) = queued_secs {
        if !was_cooling {
            let unit = if secs == 1 { "second" } else { "seconds" };
            return Some(format!(
                "Trade rate limit active. Search queued for {secs} {unit}."
            ));
        }
        return None;
    }
    if cooldown_secs > 0 {
        if !was_cooling {
            let unit = if cooldown_secs == 1 {
                "second"
            } else {
                "seconds"
            };
            return Some(format!(
                "Trade rate limit active. Wait {cooldown_secs} {unit}."
            ));
        }
        return None;
    }
    if was_cooling {
        return Some("Trade rate limit cleared. Ready to search.".to_owned());
    }
    None
}
const CURSOR_LEAVE_GRACE_MS: u64 = 240;
const CURSOR_POLL_MS: u64 = 70;
#[cfg(target_os = "windows")]
const HIDEOUT_COOLDOWN_MS: u64 = 450;
#[cfg(target_os = "windows")]
const REMNANT_RESCAN_DEBOUNCE_MS: u64 = 140;
#[cfg(target_os = "windows")]
const REMNANT_FOCUS_POLL_MS: u64 = 250;
#[cfg(target_os = "windows")]
const REMNANT_EMPTY_PILL_TTL_MS: u64 = 2400;
#[cfg(target_os = "windows")]
const REMNANT_ERROR_PILL_TTL_MS: u64 = 5000;
const OVERLAY_HISTORY_LIMIT: usize = 15;
const OVERLAY_COMPACT_BREAKPOINT: f64 = 480.0;
const OVERLAY_NARROW_BREAKPOINT: f64 = 416.0;
const CACHE_RETRY_DELAYS_SECS: &[u64] = &[3, 10, 30];
const ON_DEMAND_CACHE_RETRY_COOLDOWN: Duration = Duration::from_secs(60);

/// Converts a physical overlay window width into logical CSS pixels.
fn effective_overlay_width_logical(phys_w: u32, scale: f64) -> f64 {
    f64::from(phys_w) / scale.max(1.0)
}

/// Returns `true` when the overlay should render in compact density (`<480px`),
/// independent of `NearCursor` vs `SidePanel` placement mode.
fn is_compact_overlay_width(width_logical: f64) -> bool {
    width_logical < OVERLAY_COMPACT_BREAKPOINT
}

/// Returns `true` when the overlay is in the narrow tier (`<416px`), hiding the
/// sparkline, shrinking the item icon to `32x32`, and locking the eyebrow to 2 chunks.
fn is_narrow_overlay_width(width_logical: f64) -> bool {
    width_logical < OVERLAY_NARROW_BREAKPOINT
}

/// Formats a compact eyebrow freshness string (`"14m"`, `"3h stale"`) so the
/// Glance eyebrow never exceeds 2 short uppercase chunks.
fn compact_eyebrow_age(fresh: &crate::format::Freshness) -> String {
    let short = fresh
        .label
        .replace("Just now", "<1m")
        .replace(" min ago", "m")
        .replace(" hr ago", "h")
        .replace(" d ago", "d");
    if fresh.stale {
        format!("{short} stale")
    } else {
        short
    }
}

/// `Arc<T>` wrapper whose `PartialEq` compares pointer identity (`Arc::ptr_eq`)
/// so Dioxus component prop diffing never deeply walks multi-thousand-entry
/// `PriceIndexLookup` or `StatIndex` tables on every re-render.
#[derive(Debug)]
pub struct PtrEqArc<T>(pub Arc<T>);

impl<T> PtrEqArc<T> {
    /// Wraps an existing [`Arc`] in a pointer-equality handle.
    pub fn new(inner: Arc<T>) -> Self {
        Self(inner)
    }
}

impl<T> Clone for PtrEqArc<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> PartialEq for PtrEqArc<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Eq for PtrEqArc<T> {}

impl<T> Deref for PtrEqArc<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Returns the unjittered base backoff delay before the next background
/// cache-warming attempt, or `None` when retries are exhausted or the failure
/// is non-transient (`401`/`403`/`404`).
fn base_cache_retry_delay(err: Option<&ApiClientError>, attempt: usize) -> Option<Duration> {
    if matches!(
        err,
        Some(
            ApiClientError::Unauthorized | ApiClientError::Forbidden | ApiClientError::NotFound(_)
        )
    ) {
        return None;
    }
    CACHE_RETRY_DELAYS_SECS
        .get(attempt)
        .copied()
        .map(Duration::from_secs)
}

/// Returns a jittered backoff delay before the next background cache-warming attempt,
/// or `None` when retries are exhausted or the failure is non-transient (`401`/`403`/`404`).
fn next_cache_retry_delay(err: Option<&ApiClientError>, attempt: usize) -> Option<Duration> {
    base_cache_retry_delay(err, attempt).map(crate::api::jitter_backoff_duration)
}

/// Returns `true` when an on-demand overlay cache refresh is allowed after
/// `last_attempt` (throttled to [`ON_DEMAND_CACHE_RETRY_COOLDOWN`]).
fn should_trigger_on_demand_refresh(last_attempt: Option<Instant>, now: Instant) -> bool {
    last_attempt
        .is_none_or(|prev| now.saturating_duration_since(prev) >= ON_DEMAND_CACHE_RETRY_COOLDOWN)
}

/// Payload pushed from the main app to the pre-warmed floating overlay window.
#[derive(Clone, PartialEq)]
pub struct OverlayRequest {
    /// Monotonic trigger sequence number (forces reactive refresh).
    pub seq: u64,
    /// Synchronous wall-clock instant when the overlay reveal was initiated
    /// (used by the DOM blur guard so reopening never races `rx_sub.changed()`).
    pub opened_at: Instant,
    /// Parsed Path of Exile item.
    pub item: ParsedItem,
    /// Pre-resolved instant valuation match from `price_index`, computed once on capture.
    pub matched: Option<PriceIndexEntry>,
    /// Pre-evaluated Map & Waystone danger-modifier header tags.
    pub danger_tags: Vec<String>,
    /// League-history entry ID assigned in the main app's session ledger (`None` when offline with no league).
    pub entry_id: Option<u64>,
    /// Active game (`PoE 1` or `PoE 2`).
    pub game: Game,
    /// Active league name.
    pub league: String,
    /// Indexed league instant-pricing lookup, if available (pointer-equality `Arc`).
    pub price_index: Option<PtrEqArc<PriceIndexLookup>>,
    /// Compiled static GGG stat catalog index for mod matching (pointer-equality `Arc`).
    pub stat_index: PtrEqArc<StatIndex>,
    /// Authenticated server API client (for cached `/icons/*` URLs).
    pub api_client: Option<ApiClient>,
    /// Shared app-scoped GGG Trade API client (preserves rate-limit buckets).
    pub trade_client: Option<TradeClient>,
    /// Shared desktop HTTP client for optional `poeprices.info` PoE 1 rare estimates.
    pub poeprices_client: Option<PoePricesClient>,
    /// Configured default roll-minimum tolerance percentage (`50..=100`).
    pub roll_tolerance_pct: u8,
    /// Whether non-exchange items auto-trigger a live trade search on open.
    pub auto_search_rares: bool,
    /// Whether identified PoE 1 rares automatically query `poeprices.info` in parallel.
    pub poeprices_enabled: bool,
    /// Whether the untouched overlay auto-dismisses when the cursor leaves the item/corridor.
    pub auto_dismiss_on_leave: bool,
    /// Placement strategy used when positioning and revealing this request.
    pub placement: OverlayPlacement,
    /// Cursor coordinates `(x, y)` in physical pixels at trigger time.
    pub cursor: (i32, i32),
    /// Configured Map & Waystone danger-modifier highlight rules.
    pub danger_mods: DangerModConfig,
    /// Monotonic hotkey capture epoch (`0` for non-hotkey triggers like Settings previews).
    pub capture_epoch: u64,
}

/// Full interactive price-check state handed off from the floating overlay to
/// the main Price Check Workbench so escalating an item opens warm with zero
/// duplicate GGG Trade query.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayHandoffSnapshot {
    /// Session ledger entry ID, when recorded against a known league.
    pub entry_id: Option<u64>,
    /// Game context of the checked item.
    pub game: Game,
    /// League name used for the overlay search.
    pub league: String,
    /// Parsed item (including any resolved magic base type).
    pub item: ParsedItem,
    /// User-edited filter state (toggled mods, min/max bounds, status, currency).
    pub filters: ActiveFilters,
    /// Cached live GGG trade listings & histogram, if fetched in the overlay.
    pub search_result: Option<TradeSearchResult>,
    /// Exact filters used to produce `search_result`, if any.
    pub searched_filters: Option<ActiveFilters>,
    /// Currently active What-If preset, if any.
    pub active_preset: Option<WhatIfPreset>,
    /// Selected PoE 2 Iron Rune tier when `Poe2ArtificerIronRunes` is active.
    pub iron_rune_tier: IronRuneTier,
    /// Snapshot of pre-What-If filters so clearing What-If in Workbench restores them.
    pub saved_base_filters: Option<ActiveFilters>,
    /// Cached As-Is baseline result when What-If is active.
    pub baseline_result: Option<TradeSearchResult>,
    /// Exact filters used to produce `baseline_result`, if any.
    pub baseline_searched_filters: Option<ActiveFilters>,
    /// Baseline median in base currency.
    pub baseline_median: Option<f64>,
    /// `true` when `search_result` came from automatic `0`-result filter relaxation.
    pub result_relaxed: bool,
    /// Cached `poeprices.info` instant estimate from the overlay, if fetched.
    pub poeprices_estimate: Option<PoePricesEstimate>,
    /// Whether `poeprices.info` already completed for this item in the overlay.
    pub poeprices_fetched: bool,
}

/// Actions sent from the floating overlay window back to the main `App` shell.
#[derive(Debug, Clone)]
pub enum OverlayAction {
    /// Bring the main window to the front on `ToolId::PriceCheck` focused on `entry_id`
    /// with the overlay's warm filter/result/What-If state preserved.
    OpenInWorkbench {
        /// Session ledger entry ID to select, when recorded against a known league.
        entry_id: Option<u64>,
        /// Game context of the checked item.
        game: Game,
        /// When `true`, open the inspector directly on the Market & Crafts tab.
        open_market_tab: bool,
        /// Full interactive overlay state snapshot for zero-refetch hydration.
        handoff: Box<OverlayHandoffSnapshot>,
    },
    /// Bring the main window to the front navigated to a `Avarum` profit hook board.
    OpenProfitHook {
        /// Destination tool and optional Exchange market ID.
        target: MarketNavTarget,
        /// Game context of the checked item.
        game: Game,
    },
    /// Bring the main window to the front on `ToolId::Poe2Corruption` Uniques tab prefilled.
    OpenPoe2Corruption {
        /// Unique price & slot pool handoff payload.
        prefill: Poe2CorruptionPrefill,
        /// Game context of the checked item (`Game::Poe2`).
        game: Game,
    },
    /// Bring the main window to the front navigated to `ToolId::Settings`.
    OpenSettings,
    /// Force-retry fetching the GGG trade stat catalog for `game` from the overlay.
    RetryCatalog {
        /// Game whose static trade catalog should be reloaded.
        game: Game,
    },
    /// Update the recorded live median price on `entry_id` in the session ledger.
    LiveMedianUpdated {
        /// Session ledger entry ID.
        entry_id: u64,
        /// Median listing price in base currency.
        median_base: Option<f64>,
        /// Active base currency unit (`"c"` or `"ex"`) used to normalize `median_base`.
        base_unit: String,
    },
}

/// Returns `true` when an overlay item should automatically trigger a live GGG
/// trade search on open (or once a loaded stat catalog upgrades its filters).
///
/// Only Currency Exchange items (`exchange_buy` or `exchange_sell` present) and
/// commodities stay instant-only; items backed solely by `poe.ninja` stash
/// overviews (Uniques, Maps, Skill Gems, etc.) still auto-search live Trade so
/// the overlay shows real market listings alongside/replacing `Ninja Index`.
fn should_auto_search_overlay(
    req: &OverlayRequest,
    matched: Option<&PriceIndexEntry>,
    filters: &ActiveFilters,
    cooldown_secs: u64,
    auto_triggered: bool,
    active_preset: Option<WhatIfPreset>,
    reveal_allowed: bool,
) -> bool {
    let is_exchange_matched =
        matched.is_some_and(|m| m.exchange_buy.is_some() || m.exchange_sell.is_some());
    reveal_allowed
        && !auto_triggered
        && active_preset.is_none()
        && !req.league.is_empty()
        && cooldown_secs == 0
        && req.auto_search_rares
        && !is_exchange_matched
        && filters.auto_search
}

/// Returns `true` when an overlay item should automatically query
/// `poeprices.info` in parallel alongside live GGG Trade search.
fn should_fetch_poeprices_overlay(
    req: &OverlayRequest,
    already_fetched: bool,
    reveal_allowed: bool,
) -> bool {
    reveal_allowed
        && !already_fetched
        && req.poeprices_enabled
        && !req.league.trim().is_empty()
        && req.poeprices_client.is_some()
        && is_eligible_for_poeprices(req.game, &req.item)
}

/// Builds smart Trade filters for an [`OverlayRequest`], applying the game's
/// default listing currency (PoE 1 `"chaos_divine"`, PoE 2 `None` / Any) and
/// resolving unidentified unique candidates so single-unique bases auto-search
/// while multi-unique / uncataloged bases wait for explicit unique selection.
fn build_overlay_smart_filters(req: &OverlayRequest) -> ActiveFilters {
    let mut filters =
        build_smart_filters(&req.item, &req.stat_index, req.game, req.roll_tolerance_pct);
    if req.item.rarity == ItemRarity::Unique && req.item.has_flag(ItemFlag::Unidentified) {
        apply_unid_unique_smart_defaults(
            &req.item,
            req.game,
            &req.stat_index,
            req.price_index.as_deref(),
            &mut filters,
        );
    }
    filters
}

/// Preserves an explicit unidentified-unique selection and user-edited bounds/currency
/// across catalog-upgrade or cache-miss filter rebuilds.
fn preserve_unid_unique_edits(
    item: &ParsedItem,
    prev: &ActiveFilters,
    rebuilt: &mut ActiveFilters,
) {
    if item.rarity == ItemRarity::Unique
        && item.has_flag(ItemFlag::Unidentified)
        && let Some(ref uname) = prev.selected_unique_name
    {
        rebuilt.selected_unique_name = Some(uname.clone());
        rebuilt.identified = prev.identified;
        rebuilt.min_ilvl = prev.min_ilvl;
        rebuilt.max_ilvl = prev.max_ilvl;
        rebuilt.auto_search = prev.auto_search;
    }
}

/// Resolves the fresh unidentified live median in base currency for the
/// overlay's `UnidIdWorthStrip`, requiring exact trade payload parity so
/// stale medians from other iLvl/corrupted/currency/unique queries never
/// feed into EV verdicts.
#[allow(clippy::too_many_arguments)]
fn resolve_overlay_unid_price_base(
    item: &ParsedItem,
    game: Game,
    cur_preset: Option<WhatIfPreset>,
    cur_filters: &ActiveFilters,
    saved_base_filters: Option<&ActiveFilters>,
    baseline_searched_filters: Option<&ActiveFilters>,
    searched_filters: Option<&ActiveFilters>,
    effective_baseline_median: Option<f64>,
    live_median: Option<f64>,
) -> Option<f64> {
    if cur_preset == Some(WhatIfPreset::Identified) {
        let saved_base = saved_base_filters?;
        let base_sf = baseline_searched_filters?;
        if saved_base.identified != Some(false)
            || saved_base.selected_unique_name != cur_filters.selected_unique_name
        {
            return None;
        }
        if build_trade_search_payload(item, saved_base, game)
            != build_trade_search_payload(item, base_sf, game)
        {
            return None;
        }
        effective_baseline_median
    } else if cur_preset.is_none() && cur_filters.identified == Some(false) {
        let sf = searched_filters?;
        if sf.identified != Some(false)
            || build_trade_search_payload(item, sf, game)
                != build_trade_search_payload(item, cur_filters, game)
        {
            return None;
        }
        live_median
    } else {
        None
    }
}

/// Resolves the comparable baseline median in base currency for a What-If
/// delta/strikethrough readout, suppressing the comparison when the baseline
/// came from a different listing currency or already completed without a
/// base-normalized median (for example a native-only or zero-listing search).
fn resolve_what_if_baseline_median(
    baseline_median: Option<f64>,
    baseline_result: Option<&TradeSearchResult>,
    baseline_searched_filters: Option<&ActiveFilters>,
    cur_filters: &ActiveFilters,
    game: Game,
    index_val: Option<f64>,
) -> Option<f64> {
    if baseline_searched_filters.is_some_and(|bsf| bsf.price_currency != cur_filters.price_currency)
    {
        return None;
    }
    if let Some(med) = baseline_median {
        return Some(med);
    }
    if baseline_result.is_some()
        || !is_broad_price_currency(cur_filters.price_currency.as_deref(), game)
    {
        return None;
    }
    index_val
}

/// Restores `(search_result, searched_filters, baseline_median)` from an
/// [`OverlayItemCache`], ensuring a discarded What-If cache (`!reuse_cache`)
/// never leaks a hypothetical What-If result as the item's live baseline.
fn restore_cache_results(
    cache: Option<&OverlayItemCache>,
    reuse_cache: bool,
    query_changed: bool,
) -> (
    Option<TradeSearchResult>,
    Option<ActiveFilters>,
    Option<f64>,
) {
    let Some(c) = cache else {
        return (None, None, None);
    };
    if reuse_cache {
        let med = c.baseline_median.or_else(|| {
            c.result_preset
                .is_none()
                .then(|| c.search_result.as_ref().and_then(|r| r.summary.median_base))
                .flatten()
        });
        return (c.search_result.clone(), c.searched_filters.clone(), med);
    }
    let (res, sf) = if c.result_preset.is_some() {
        (
            c.baseline_result.clone(),
            c.baseline_searched_filters.clone(),
        )
    } else {
        (c.search_result.clone(), c.searched_filters.clone())
    };
    let med = if query_changed {
        None
    } else {
        c.baseline_median
            .or_else(|| res.as_ref().and_then(|r| r.summary.median_base))
    };
    (res, sf, med)
}

/// Snapshot of pre-What-If baseline state preserved when toggling What-If presets
/// so clearing What-If restores manual filter edits and cached As-Is results cleanly.
#[derive(Debug, Clone, PartialEq)]
struct WhatIfBaselineSnapshot {
    base_filters: ActiveFilters,
    baseline_result: Option<TradeSearchResult>,
    baseline_searched_filters: Option<ActiveFilters>,
    baseline_median: Option<f64>,
}

#[derive(Clone, Copy)]
struct WhatIfApplyCtx<'a> {
    item: &'a ParsedItem,
    game: Game,
    roll_tolerance_pct: u8,
    rune_tier: IronRuneTier,
}

/// Applies entering a What-If `preset`, snapshotting the user's manual filters
/// and As-Is results on first entry (or preserving the original snapshot when
/// switching directly between two What-If presets).
fn enter_what_if_snapshot(
    existing: Option<WhatIfBaselineSnapshot>,
    current_filters: &ActiveFilters,
    current_result: Option<&TradeSearchResult>,
    current_searched_filters: Option<&ActiveFilters>,
    current_baseline_median: Option<f64>,
    preset: WhatIfPreset,
    ctx: WhatIfApplyCtx<'_>,
) -> (ActiveFilters, WhatIfBaselineSnapshot) {
    let snapshot = existing.unwrap_or_else(|| {
        let result_matches = current_result.is_some()
            && current_searched_filters.is_some_and(|sf| sf == current_filters);
        let filters_diverged = current_searched_filters.is_some_and(|sf| sf != current_filters);
        let adopted_result = result_matches.then(|| current_result.cloned()).flatten();
        let adopted_sf = result_matches
            .then(|| current_searched_filters.cloned())
            .flatten();
        let seed_med = if filters_diverged {
            None
        } else {
            current_baseline_median
                .or_else(|| adopted_result.as_ref().and_then(|r| r.summary.median_base))
        };
        WhatIfBaselineSnapshot {
            base_filters: current_filters.clone(),
            baseline_result: adopted_result,
            baseline_searched_filters: adopted_sf,
            baseline_median: seed_med,
        }
    });
    let next_filters = apply_what_if_for_item(
        ctx.item,
        &snapshot.base_filters,
        preset,
        ctx.game,
        ctx.roll_tolerance_pct,
        ctx.rune_tier,
    );
    (next_filters, snapshot)
}

/// Restores pre-What-If filters and cached As-Is result when exiting What-If,
/// returning `(restored_filters, restored_result, restored_sf, needs_currency_refetch)`.
fn exit_what_if_snapshot(
    saved_base_filters: Option<ActiveFilters>,
    baseline_result: Option<TradeSearchResult>,
    baseline_searched_filters: Option<ActiveFilters>,
    fallback_filters: &ActiveFilters,
) -> (
    ActiveFilters,
    Option<TradeSearchResult>,
    Option<ActiveFilters>,
    bool,
) {
    let restored_filters = saved_base_filters.unwrap_or_else(|| fallback_filters.clone());
    let currency_diverged = baseline_result.is_some()
        && baseline_searched_filters
            .as_ref()
            .is_some_and(|sf| sf.price_currency != restored_filters.price_currency);
    (
        restored_filters,
        baseline_result,
        baseline_searched_filters,
        currency_diverged,
    )
}

/// Shared communication channels between the main window and the pre-warmed overlay.
#[allow(clippy::struct_field_names)]
#[derive(Clone)]
pub struct OverlayBridge {
    /// Watch channel broadcasting the latest [`OverlayRequest`] to the overlay DOM.
    pub request_tx: watch::Sender<Option<OverlayRequest>>,
    /// Watch channel broadcasting compiled per-game [`StatIndex`] updates to an already-open overlay.
    pub stat_index_tx: watch::Sender<HashMap<Game, Arc<StatIndex>>>,
    /// Watch channel broadcasting league [`PriceIndexLookup`] updates to an already-open overlay.
    pub price_index_tx: watch::Sender<HashMap<(Game, String), Arc<PriceIndexLookup>>>,
    /// Unbounded sender for overlay -> main-window navigation & history updates.
    pub action_tx: mpsc::UnboundedSender<OverlayAction>,
    /// Watch channel signaling app shutdown so the overlay closes itself even if
    /// `main` exits before `new_window(...).await` polls.
    pub shutdown_tx: watch::Sender<bool>,
    /// Monotonic hotkey capture attempt epoch; incremented on the main UI thread
    /// before each capture so a superseded trigger never reveals and steals focus
    /// during a subsequent hotkey capture.
    pub capture_epoch: Arc<AtomicU64>,
    /// Shared bridge coordinating the paired hover comparison drawer window.
    pub comp_drawer: CompDrawerBridge,
}

/// Tracks whether the active overlay request should play the fast 90ms
/// `comp-swap-fade` on inner content (strictly for Back/Forward history
/// navigation inside an already-open overlay, never on initial hotkey reveal).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OverlayHistorySwapState {
    swap_seq: u64,
    animate_for_req_seq: Option<u64>,
}

impl OverlayHistorySwapState {
    fn on_history_step(&mut self, next_req_seq: u64) {
        self.swap_seq = self.swap_seq.wrapping_add(1);
        self.animate_for_req_seq = Some(next_req_seq);
    }

    fn on_new_open_or_dismiss(&mut self) {
        self.animate_for_req_seq = None;
    }

    fn swap_key_for(self, active_req_seq: u64) -> Option<u64> {
        (self.animate_for_req_seq == Some(active_req_seq)).then_some(self.swap_seq)
    }
}

fn should_reveal_overlay_request(req_epoch: u64, active_epoch: u64) -> bool {
    req_epoch == 0 || req_epoch == active_epoch
}

impl PartialEq for OverlayBridge {
    fn eq(&self, other: &Self) -> bool {
        self.request_tx.same_channel(&other.request_tx)
    }
}

/// Builds the frameless, always-on-top, hidden-at-launch `tao` [`WindowBuilder`]
/// for the pre-warmed floating price-check overlay.
///
/// Configured unfocused so `dioxus-desktop`'s `handle_initialize_msg` (which
/// applies the main window's startup visibility to every secondary window)
/// never steals focus before `OverlayApp` re-hides it on mount.
pub fn build_overlay_window_builder() -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title("Avarum price check")
        .with_inner_size(LogicalSize::new(f64::from(OVERLAY_WIDTH), 420.0))
        .with_visible(false)
        .with_focused(false)
        .with_decorations(false)
        .with_always_on_top(true)
        .with_resizable(false)
        .with_theme(Some(Theme::Dark));

    #[cfg(target_os = "windows")]
    let builder = builder
        .with_skip_taskbar(true)
        .with_undecorated_shadow(true);

    builder
}

/// Builds the Dioxus desktop [`DesktopConfig`] for the pre-warmed overlay window,
/// embedding the compiled stylesheet & fonts and matching `--bg-base` (`#121110`).
pub fn build_overlay_config(stylesheet: &str) -> DesktopConfig {
    let cfg = crate::ui::chrome::harden_desktop_config(
        DesktopConfig::new()
            .with_window(build_overlay_window_builder())
            .with_background_color((18, 17, 16, 255))
            .with_close_behaviour(WindowCloseBehaviour::WindowHides)
            .with_tray_icon_show_window_on_click(false)
            .with_custom_head(crate::ui::chrome::custom_head_html(stylesheet)),
    );

    // Move off-screen via `SetWindowPos` immediately after creation (`tao` ignores
    // out-of-monitor `WindowBuilder::with_position` on Windows) so `handle_initialize_msg`
    // never flashes on the primary monitor before `OverlayApp` re-hides it on mount.
    #[cfg(target_os = "windows")]
    let cfg = cfg
        .with_windows_browser_args(crate::ui::chrome::WINDOWS_WEBVIEW_BROWSER_ARGS)
        .with_on_window(|win, _| {
            win.set_outer_position(PhysicalPosition::new(-32_000, -32_000));
        });

    #[cfg(not(target_os = "macos"))]
    let cfg = cfg.with_menu(None);

    cfg
}

fn monitor_handle_to_rect(m: &MonitorHandle) -> MonitorRect {
    let pos = m.position();
    let sz = m.size();
    #[allow(clippy::cast_possible_wrap)]
    MonitorRect {
        x: pos.x,
        y: pos.y,
        width: sz.width as i32,
        height: sz.height as i32,
    }
}

fn resolve_monitor_for_point(
    overlay_ctx: &DesktopContext,
    point: (i32, i32),
) -> (MonitorRect, f64) {
    let handles: Vec<_> = overlay_ctx.available_monitors().collect();
    let rects: Vec<MonitorRect> = handles.iter().map(monitor_handle_to_rect).collect();
    let target_idx = pick_monitor_index_for_cursor(point, &rects);
    let monitor = target_idx
        .and_then(|i| rects.get(i).copied())
        .unwrap_or(MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
    let scale = target_idx
        .and_then(|i| handles.get(i))
        .map_or_else(|| overlay_ctx.scale_factor(), MonitorHandle::scale_factor)
        .max(1.0);
    (monitor, scale)
}

const OVERLAY_FIT_MIN_HEIGHT: f64 = 140.0;

/// Computes the content-fitted physical `(x, y, width, height)` for an open
/// overlay window given its measured intrinsic logical height, clamping height
/// within monitor bounds (`OVERLAY_MAX_HEIGHT` cap in `NearCursor` mode, full
/// usable monitor height in `SidePanel` mode) and shifting `y` upward only when
/// growing would clip past the bottom monitor edge.
///
/// Uses `.ceil()` so fractional DPI scales (`1.25x`, `1.75x`) never round below
/// the required CSS height, allows 1px upward growth, and ignores 1px shrink
/// jitter or non-finite / non-positive measurements.
fn compute_fitted_overlay_rect(
    placement: OverlayPlacement,
    current_pos: (i32, i32),
    current_size: (u32, u32),
    content_logical_h: f64,
    monitor: MonitorRect,
    scale: f64,
) -> Option<(i32, i32, u32, u32)> {
    if !content_logical_h.is_finite() || content_logical_h <= 0.0 {
        return None;
    }
    let scale = scale.max(1.0);
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let max_avail_h = monitor
        .height
        .saturating_sub(margin.saturating_mul(2))
        .max(200);
    #[allow(clippy::cast_possible_truncation)]
    let min_h = ((OVERLAY_FIT_MIN_HEIGHT * scale).ceil() as i32).clamp(140, max_avail_h);
    let max_h = match placement {
        OverlayPlacement::SidePanel => max_avail_h,
        OverlayPlacement::NearCursor => {
            scale_logical_px(OVERLAY_MAX_HEIGHT, scale).clamp(min_h, max_avail_h)
        }
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let target_h = ((content_logical_h * scale).ceil() as i32).clamp(min_h, max_h) as u32;
    if target_h <= current_size.1 && current_size.1 - target_h < 2 {
        return None;
    }
    let min_y = monitor.y.saturating_add(margin);
    #[allow(clippy::cast_possible_wrap)]
    let max_y = monitor
        .y
        .saturating_add(monitor.height)
        .saturating_sub(target_h as i32)
        .saturating_sub(margin)
        .max(min_y);
    let next_y = current_pos.1.clamp(min_y, max_y);
    Some((current_pos.0, next_y, current_size.0, target_h))
}

/// Rescales dimensions for an overlay that the user explicitly dragged to a
/// monitor, preserving its current monitor and position (clamped to scaled
/// `MONITOR_MARGIN`) instead of teleporting back to `req.cursor`.
fn compute_dragged_rescale_rect(
    placement: OverlayPlacement,
    current_pos: (i32, i32),
    logical_w: f64,
    logical_h: f64,
    monitor: MonitorRect,
    next_scale: f64,
) -> (i32, i32, u32, u32) {
    let scale = next_scale.max(1.0);
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let max_avail_w = monitor
        .width
        .saturating_sub(margin.saturating_mul(2))
        .max(200);
    let max_avail_h = monitor
        .height
        .saturating_sub(margin.saturating_mul(2))
        .max(200);
    let safe_w = if logical_w.is_finite() && logical_w > 0.0 {
        logical_w
    } else {
        f64::from(OVERLAY_WIDTH)
    };
    let safe_h = if logical_h.is_finite() && logical_h > 0.0 {
        logical_h
    } else {
        OVERLAY_FIT_MIN_HEIGHT
    };
    #[allow(clippy::cast_possible_truncation)]
    let min_h = ((OVERLAY_FIT_MIN_HEIGHT * scale).ceil() as i32).clamp(140, max_avail_h);
    let max_h = match placement {
        OverlayPlacement::SidePanel => max_avail_h,
        OverlayPlacement::NearCursor => {
            scale_logical_px(OVERLAY_MAX_HEIGHT, scale).clamp(min_h, max_avail_h)
        }
    };
    #[allow(clippy::cast_possible_truncation)]
    let phys_w = ((safe_w * scale).ceil() as i32).clamp(200, max_avail_w);
    #[allow(clippy::cast_possible_truncation)]
    let phys_h = ((safe_h * scale).ceil() as i32).clamp(min_h, max_h);
    let min_x = monitor.x.saturating_add(margin);
    let max_x = monitor
        .x
        .saturating_add(monitor.width)
        .saturating_sub(phys_w)
        .saturating_sub(margin)
        .max(min_x);
    let min_y = monitor.y.saturating_add(margin);
    let max_y = monitor
        .y
        .saturating_add(monitor.height)
        .saturating_sub(phys_h)
        .saturating_sub(margin)
        .max(min_y);
    #[allow(clippy::cast_sign_loss)]
    (
        current_pos.0.clamp(min_x, max_x),
        current_pos.1.clamp(min_y, max_y),
        phys_w as u32,
        phys_h as u32,
    )
}

fn height_hints_for_request(
    game: Game,
    item: &ParsedItem,
    matched: Option<&PriceIndexEntry>,
    price_index: Option<&PriceIndexLookup>,
    danger_tags: &[String],
) -> OverlayHeightHints {
    let has_vaal_hook = game == Game::Poe2
        && matched.and_then(|m| m.base_value).is_some_and(|price| {
            let live = price_index.map(extract_live_prices_from_lookup);
            evaluate_price_check_unique_hook(item, price, live.as_ref(), Some(1.0), true).is_some()
        });
    OverlayHeightHints {
        has_exchange: matched
            .is_some_and(|m| m.exchange_buy.is_some() || m.exchange_sell.is_some()),
        has_hooks: matched.is_some_and(|m| !m.profit_hooks.is_empty()) || has_vaal_hook,
        has_danger_tags: !danger_tags.is_empty(),
    }
}

/// Positions and resizes the pre-warmed overlay window while still hidden so
/// a single-frame DOM measurement can settle before `set_visible(true)`.
fn prepare_overlay_window(
    overlay_ctx: &DesktopContext,
    req: &OverlayRequest,
) -> (i32, i32, u32, u32, MonitorRect, f64, f64) {
    let hints = height_hints_for_request(
        req.game,
        &req.item,
        req.matched.as_ref(),
        req.price_index.as_deref(),
        &req.danger_tags,
    );
    let prev_scale = overlay_ctx.scale_factor().max(1.0);
    let (monitor, scale) = resolve_monitor_for_point(overlay_ctx, req.cursor);
    let (x, y, phys_w, phys_h) =
        compute_overlay_rect(req.placement, req.cursor, monitor, scale, &req.item, hints);
    overlay_ctx.set_outer_position(PhysicalPosition::new(x, y));
    overlay_ctx.set_inner_size(PhysicalSize::new(phys_w, phys_h));
    (x, y, phys_w, phys_h, monitor, scale, prev_scale)
}

/// Reveals a prepared overlay window and re-applies bounds if crossing mixed-DPI
/// monitors so `WM_DPICHANGED` never double-scales or misplaces the window.
fn reveal_prepared_overlay_window(
    overlay_ctx: &DesktopContext,
    rect: (i32, i32, u32, u32),
    prev_scale: f64,
    target_scale: f64,
) {
    let (x, y, phys_w, phys_h) = rect;
    overlay_ctx.set_outer_position(PhysicalPosition::new(x, y));
    overlay_ctx.set_inner_size(PhysicalSize::new(phys_w, phys_h));
    overlay_ctx.set_visible(true);
    if (prev_scale - target_scale).abs() > 0.01 {
        overlay_ctx.set_outer_position(PhysicalPosition::new(x, y));
        overlay_ctx.set_inner_size(PhysicalSize::new(phys_w, phys_h));
    }
    overlay_ctx.set_focus();
}

/// Resizes the visible overlay window vertically to match its measured intrinsic
/// DOM height, clamping cleanly against whichever monitor the overlay occupies.
/// Returns `true` when the window position or height changed.
fn fit_overlay_window_height(
    overlay_ctx: &DesktopContext,
    placement: OverlayPlacement,
    content_logical_h: f64,
    fallback_cursor: (i32, i32),
) -> bool {
    let cur_pos = overlay_ctx.outer_position().unwrap_or_default();
    let cur_size = overlay_ctx.inner_size();
    let (monitor, scale) = overlay_ctx.current_monitor().map_or_else(
        || resolve_monitor_for_point(overlay_ctx, fallback_cursor),
        |m| (monitor_handle_to_rect(&m), m.scale_factor().max(1.0)),
    );
    if let Some((nx, ny, nw, nh)) = compute_fitted_overlay_rect(
        placement,
        (cur_pos.x, cur_pos.y),
        (cur_size.width, cur_size.height),
        content_logical_h,
        monitor,
        scale,
    ) {
        if ny != cur_pos.y {
            overlay_ctx.set_outer_position(PhysicalPosition::new(nx, ny));
        }
        overlay_ctx.set_inner_size(PhysicalSize::new(nw, nh));
        return true;
    }
    false
}

/// Handle returned by [`use_overlay_controller`] for triggering sample previews
/// and closing/hiding the main window cleanly with the pre-warmed overlay.
#[derive(Clone, Copy)]
pub struct OverlayController {
    trigger_tx: Signal<mpsc::UnboundedSender<HotkeyTrigger>>,
    overlay_win: Signal<Option<DesktopContext>>,
    comp_drawer_win: Signal<Option<DesktopContext>>,
    remnant_win: Signal<Option<DesktopContext>>,
    remnant_bridge: Signal<RemnantOverlayBridge>,
    shutdown_tx: Signal<watch::Sender<bool>>,
    cfg: Signal<AppConfig>,
    leagues: Signal<Vec<LeagueInfo>>,
    db_ctx: Signal<DesktopDbContext>,
    sessions_handle: Signal<Option<crate::sessions::SessionsHandle>>,
    flips_handle: Signal<Option<crate::flips::FlipsHandle>>,
    stat_cache: Signal<HashMap<Game, Arc<StatIndex>>>,
    stat_index_tx: Signal<watch::Sender<HashMap<Game, Arc<StatIndex>>>>,
}

impl OverlayController {
    /// Opens the pre-warmed floating Remnant pricer card with deterministic
    /// sample PoE 2 rewards centered near the main window.
    pub fn show_remnant_sample(&self) {
        let main_win = dioxus::desktop::window();
        let pos = main_win.outer_position().unwrap_or_default();
        let size = main_win.outer_size();
        #[allow(clippy::cast_possible_wrap)]
        let anchor = (
            pos.x.saturating_add((size.width as i32) / 3),
            pos.y.saturating_add((size.height as i32) / 5),
        );
        let cur_cfg = self.cfg.peek().clone();
        let cur_leagues = self.leagues.peek().clone();
        let league = pick_default_league(
            &cur_leagues,
            Game::Poe2,
            cur_cfg.remembered_league(Game::Poe2),
        )
        .unwrap_or_else(|| "Runes of Aldur".to_owned());
        let bridge = self.remnant_bridge.peek().clone();
        let seq = bridge.next_seq();
        bridge.show(RemnantOverlayRequest {
            seq,
            league,
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            updated_at: Some(Utc::now().timestamp()),
            rows: sample_remnant_preview_rows(),
            capture_origin: anchor,
            panel_bounds: None,
            anchor_point: anchor,
            error_message: None,
            scanning: false,
            is_preview: true,
        });
    }

    /// Opens the pre-warmed floating overlay with sample Path of Exile item text
    /// positioned near the center of the main window, optionally applying
    /// unsaved Settings draft overrides for live previews.
    pub fn show_sample(
        &self,
        raw_text: String,
        game: Game,
        preview_overrides: Option<OverlayPreviewDraft>,
    ) {
        let main_win = dioxus::desktop::window();
        let pos = main_win.outer_position().unwrap_or_default();
        let size = main_win.outer_size();
        #[allow(clippy::cast_possible_wrap)]
        let cursor = (
            pos.x.saturating_add((size.width as i32) / 2),
            pos.y.saturating_add((size.height as i32) / 3),
        );
        let parsed = parse_item_text(&raw_text).ok();
        let _ = self.trigger_tx.peek().send(HotkeyTrigger {
            raw_text,
            parsed,
            detected_game: Some(game),
            cursor,
            preview_overrides,
            auto_dismiss_override: Some(false),
            capture_epoch: 0,
        });
    }

    /// Handles clicking the main window's close button: hides to system tray on
    /// Windows when `close_to_tray && enabled`, otherwise closes both windows cleanly.
    pub fn handle_main_close(&self) {
        let cur = self.cfg.peek().clone();
        let main_win = dioxus::desktop::window();
        if should_hide_to_tray(&cur) {
            main_win.set_visible(false);
            return;
        }
        self.quit_for_update();
    }

    /// Flushes local state, signals background workers to stop, and closes every
    /// desktop window unconditionally (bypassing `close_to_tray`) so the process
    /// exits cleanly for an update handoff.
    pub fn quit_for_update(&self) {
        let main_win = dioxus::desktop::window();
        if let Some(sh) = self.sessions_handle.peek().as_ref() {
            sh.flush_sync();
        }
        if let Some(fh) = self.flips_handle.peek().as_ref() {
            fh.flush_sync();
        }
        self.db_ctx.peek().flush_sync();
        let _ = self.shutdown_tx.peek().send(true);
        quit_app(
            &main_win,
            self.overlay_win.peek().as_ref(),
            self.comp_drawer_win.peek().as_ref(),
            self.remnant_win.peek().as_ref(),
        );
    }

    /// Updates the overlay's cached [`StatIndex`] for `game` when another view
    /// (such as `PriceCheckView`) finishes a fresh direct catalog load.
    pub fn sync_stat_index(&self, game: Game, stat_index: Arc<StatIndex>) {
        let mut cache = self.stat_cache;
        cache.write().insert(game, stat_index);
        let _ = self.stat_index_tx.peek().send(cache.peek().clone());
    }
}

/// Global hotkey press routed through the single serialized Windows worker
/// so price-check capture and `/hideout` never race on the clipboard or `SendInput`.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy)]
enum HotkeyPress {
    PriceCheck(Instant),
    Hideout(Instant),
    Remnant(Instant),
    RemnantDismiss,
    RemnantCleanupIfHidden,
    RemnantPanelActivity,
    RemnantAutoRescan(u64),
}

/// Computes the physical desktop watch rectangle covering the Runeshape panel
/// (expanded on left/top/bottom for borders and category tabs, while keeping
/// the right edge flush so clicks/scrolls over the docked price rail never
/// trigger spurious rescans).
#[cfg(target_os = "windows")]
fn compute_remnant_watch_rect(
    panel_bounds: Option<crate::remnant_ocr::WindowBounds>,
    capture_origin: (i32, i32),
    capture_size: (u32, u32),
) -> RemnantWatchRect {
    let base = if let Some(pb) = panel_bounds {
        #[allow(clippy::cast_possible_wrap)]
        RemnantWatchRect {
            x: pb.x,
            y: pb.y,
            width: pb.width as i32,
            height: pb.height as i32,
        }
    } else {
        #[allow(clippy::cast_possible_wrap)]
        RemnantWatchRect {
            x: capture_origin.0,
            y: capture_origin.1,
            width: capture_size.0 as i32,
            height: capture_size.1 as i32,
        }
    };
    base.expand_left_panel(20)
}

/// Cancels all active Remnant background tasks (debounce rescan, focus watcher,
/// pill auto-dismiss TTL) and unhooks `WH_MOUSE_LL`.
#[cfg(target_os = "windows")]
fn clear_remnant_runtime_tasks(
    scan_gen: &mut u64,
    rescan_task: &mut Option<Task>,
    focus_task: &mut Option<Task>,
    pill_ttl_task: &mut Option<Task>,
    hook_handle: Signal<Option<KeyboardHookHandle>>,
) {
    *scan_gen = scan_gen.wrapping_add(1);
    if let Some(prev) = rescan_task.take() {
        prev.cancel();
    }
    if let Some(prev) = focus_task.take() {
        prev.cancel();
    }
    if let Some(prev) = pill_ttl_task.take() {
        prev.cancel();
    }
    if let Some(h) = hook_handle.peek().as_ref() {
        h.set_remnant_watch(None);
    }
}

/// Evaluates captured Remnant OCR lines against the cached PoE 2 price index
/// and catalog pool labels, returning `(rows, RemnantOverlayRequest)`.
#[cfg(target_os = "windows")]
fn build_remnant_request_from_capture(
    capture: &crate::remnant_ocr::RemnantCaptureResult,
    seq: u64,
    league: String,
    lookup: &PriceIndexLookup,
    cached_pools: &[String],
) -> RemnantOverlayRequest {
    let resp = lookup.response();
    let pool_refs: Vec<&str> = cached_pools.iter().map(String::as_str).collect();
    let rows =
        avarum_core::remnant_pricer::price_remnant_ocr_lines(&capture.lines, lookup, &pool_refs);
    let updated_at = match (resp.exchange_updated_at, resp.ninja_updated_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    RemnantOverlayRequest {
        seq,
        league,
        base_unit: resp.base_unit.clone(),
        divine_rate: resp.divine_rate,
        updated_at,
        rows,
        capture_origin: capture.capture_origin,
        panel_bounds: capture.panel_bounds,
        anchor_point: capture.anchor_point,
        error_message: None,
        scanning: false,
        is_preview: false,
    }
}

/// Spawns a short auto-dismiss timer for transient Remnant status/error pills.
#[cfg(target_os = "windows")]
fn spawn_remnant_pill_ttl(
    delay_ms: u64,
    pill_seq: u64,
    rem_bridge: RemnantOverlayBridge,
    worker_tx: mpsc::UnboundedSender<HotkeyPress>,
) -> Task {
    spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if rem_bridge
            .request_tx
            .borrow()
            .as_ref()
            .is_some_and(|r| r.seq == pill_seq)
        {
            let _ = worker_tx.send(HotkeyPress::RemnantDismiss);
        }
    })
}

/// Returns `true` when at least one background hotkey (price-check overlay,
/// PoE 2 Remnant OCR pricer, or a valid configured hideout shortcut) is active
/// and warrants keeping the app in the system tray on close.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn has_active_hotkey(
    price_check_enabled: bool,
    hideout_hotkey: &str,
    remnant_enabled: bool,
    remnant_hotkey: &str,
) -> bool {
    let ho_trimmed = hideout_hotkey.trim();
    let rem_trimmed = remnant_hotkey.trim();
    price_check_enabled
        || (!ho_trimmed.is_empty() && parse_hotkey_chord(ho_trimmed).is_ok())
        || (remnant_enabled && !rem_trimmed.is_empty() && parse_hotkey_chord(rem_trimmed).is_ok())
}

/// Inputs controlling which Price Check, Hideout, and Remnant hotkeys should
/// be active on the Windows low-level keyboard hook.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct HookBindingInputs<'a> {
    price_check_enabled: bool,
    price_check_hotkey: &'a str,
    allow_outside_poe: bool,
    hideout_hotkey: &'a str,
    remnant_enabled: bool,
    remnant_hotkey: &'a str,
    paused: bool,
    recording: bool,
}

/// Resolved active keyboard hook bindings and per-hotkey validation errors.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct ResolvedHookBindings {
    bindings: HookBindings,
    price_check_error: Option<String>,
    hideout_error: Option<String>,
    remnant_error: Option<String>,
}

/// Resolves active Price Check, Hideout, and Remnant bindings for the Windows
/// low-level keyboard hook, suppressing lower-priority bindings on conflict and
/// clearing all bindings while paused or recording.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn resolve_hook_bindings(input: HookBindingInputs<'_>) -> ResolvedHookBindings {
    if input.paused || input.recording {
        return ResolvedHookBindings {
            bindings: HookBindings::default(),
            price_check_error: None,
            hideout_error: None,
            remnant_error: None,
        };
    }

    let mut price_check = None;
    let mut price_check_error = None;
    if input.price_check_enabled {
        match parse_hotkey_chord(input.price_check_hotkey) {
            Ok(chord) => price_check = Some(chord),
            Err(err) => price_check_error = Some(err),
        }
    }

    let ho_trimmed = input.hideout_hotkey.trim();
    let ho_conflict = input.price_check_enabled
        && !ho_trimmed.is_empty()
        && hotkeys_conflict(input.price_check_hotkey, ho_trimmed);
    let mut hideout = None;
    let mut hideout_error = None;
    if !ho_trimmed.is_empty() && !ho_conflict {
        match parse_hotkey_chord(ho_trimmed) {
            Ok(chord) => hideout = Some(chord),
            Err(err) => hideout_error = Some(err),
        }
    }

    let rem_trimmed = input.remnant_hotkey.trim();
    let rem_conflict = !rem_trimmed.is_empty()
        && ((input.price_check_enabled && hotkeys_conflict(input.price_check_hotkey, rem_trimmed))
            || (!ho_trimmed.is_empty() && hotkeys_conflict(ho_trimmed, rem_trimmed)));
    let mut remnant = None;
    let mut remnant_error = None;
    if input.remnant_enabled && !rem_trimmed.is_empty() {
        if rem_conflict {
            remnant_error = Some(format!(
                "Remnant hotkey {rem_trimmed} conflicts with another shortcut and was not registered."
            ));
        } else {
            match parse_hotkey_chord(rem_trimmed) {
                Ok(chord) => remnant = Some(chord),
                Err(err) => remnant_error = Some(err),
            }
        }
    }

    ResolvedHookBindings {
        bindings: HookBindings {
            price_check,
            allow_outside_poe: (price_check.is_some() || remnant.is_some())
                && input.allow_outside_poe,
            hideout,
            remnant,
        },
        price_check_error,
        hideout_error,
        remnant_error,
    }
}

fn should_hide_to_tray(cfg: &AppConfig) -> bool {
    #[cfg(target_os = "windows")]
    {
        has_active_hotkey(
            cfg.price_check.enabled,
            &cfg.price_check.hideout_hotkey,
            cfg.remnant_pricer.enabled,
            &cfg.remnant_pricer.hotkey,
        ) && cfg.price_check.close_to_tray
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cfg;
        false
    }
}

fn close_overlay_window(overlay_win: Option<&DesktopContext>) {
    if let Some(ov) = overlay_win {
        ov.set_close_behavior(WindowCloseBehaviour::WindowCloses);
        ov.close();
    }
}

fn quit_app(
    main_win: &DesktopContext,
    overlay_win: Option<&DesktopContext>,
    comp_drawer_win: Option<&DesktopContext>,
    remnant_win: Option<&DesktopContext>,
) {
    close_remnant_overlay_window(remnant_win);
    close_comp_drawer_window(comp_drawer_win);
    close_overlay_window(overlay_win);
    main_win.set_close_behavior(WindowCloseBehaviour::WindowCloses);
    main_win.close();
}

fn restore_main_window(main_win: &DesktopContext) {
    main_win.set_visible(true);
    main_win.set_minimized(false);
    main_win.set_focus();
}

fn heal_history_magic_items(
    mut history: Signal<PriceHistoryStore>,
    history_handle: PriceHistoryHandle,
    game: Game,
    stat_index: &StatIndex,
) {
    if !history.peek().has_unresolved_magic_items(game) {
        return;
    }
    let modified = history
        .write()
        .resolve_magic_base_types_entries(game, stat_index);
    if !modified.is_empty() {
        history_handle.enqueue_op(DbWriteOp::UpsertPriceHistoryBatch(modified));
    }
}

/// Shared App signals passed into [`use_overlay_controller`].
#[derive(Clone, Copy)]
pub struct OverlayRuntimeSignals {
    /// Active desktop config signal.
    pub cfg: Signal<AppConfig>,
    /// Config file path signal for persisting overlay cross-game handoffs.
    pub config_path: Signal<PathBuf>,
    /// Blocks automatic config writes when startup load failed so corrupt files are not overwritten.
    pub auto_persist_blocked: Signal<bool>,
    /// Active leagues list signal.
    pub leagues: Signal<Vec<LeagueInfo>>,
    /// Persistent session price history signal.
    pub history: Signal<PriceHistoryStore>,
    /// Active tool route signal.
    pub active_tool: Signal<ToolId>,
    /// Exchange market focus ID signal.
    pub focus_market_id: Signal<Option<i64>>,
    /// Price Check Workbench focused entry ID signal.
    pub focus_price_entry_id: Signal<Option<u64>>,
    /// Monotonic sequence forcing `PriceCheckView` to re-select `focus_price_entry_id`.
    pub focus_price_entry_seq: Signal<u64>,
    /// When `true`, open the focused workbench entry directly on the Market & Crafts tab.
    pub focus_price_market_tab: Signal<bool>,
    /// Warm overlay handoff state (filters, cached listings, What-If) passed into `PriceCheckView`.
    pub focus_price_handoff: Signal<Option<OverlayHandoffSnapshot>>,
    /// Prefill payload for jumping from the overlay into the PoE 2 Corruption Uniques tab.
    pub prefill_poe2_corruption: Signal<Option<Poe2CorruptionPrefill>>,
    /// Monotonic sequence forcing `Poe2CorruptionView` to apply a new Price Check prefill.
    pub prefill_poe2_corruption_seq: Signal<u64>,
    /// When `true`, Settings is actively recording a hotkey chord and global shortcuts pause.
    pub hotkey_recording: Signal<bool>,
    /// SSE price-index revision counter.
    pub price_index_rev: Signal<u64>,
    /// Per-game one-way counters (`[poe1, poe2]`) bumped when background catalog
    /// refresh persists newly modified content from GGG.
    pub catalog_refreshed_rev: [Signal<u64>; 2],
}

/// Initializes the pre-warmed hidden overlay window, Dioxus-native Windows
/// global hotkey & system tray handlers, cross-game `PriceIndex`/`StatIndex`
/// cache warming, OS close-request cleanup, and overlay-to-app routing.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn use_overlay_controller(
    signals: &OverlayRuntimeSignals,
    api_client: Option<&ApiClient>,
    trade_client: Option<&TradeClient>,
    poeprices_client: Option<&PoePricesClient>,
    stylesheet: &'static str,
    auxiliary_stylesheet: &'static str,
    shutdown_tx: watch::Sender<bool>,
    notif_sender: NotificationSender,
    on_toggle_dnd: EventHandler<()>,
) -> OverlayController {
    let signals = *signals;
    let main_win = use_window();
    let mut overlay_win = use_signal(|| Option::<DesktopContext>::None);
    let mut comp_drawer_win = use_signal(|| Option::<DesktopContext>::None);
    let mut remnant_win = use_signal(|| Option::<DesktopContext>::None);
    let mut overlay_seq = use_signal(|| 0u64);
    let overlay_paused = use_signal(|| false);

    let api_cloned = api_client.cloned();
    let mut api_sig = use_signal(|| api_cloned.clone());
    if *api_sig.peek() != api_cloned {
        api_sig.set(api_cloned);
    }
    let tc_cloned = trade_client.cloned();
    let mut tc_sig = use_signal(|| tc_cloned.clone());
    if *tc_sig.peek() != tc_cloned {
        tc_sig.set(tc_cloned);
    }
    let pp_cloned = poeprices_client.cloned();
    let mut pp_sig = use_signal(|| pp_cloned.clone());
    if *pp_sig.peek() != pp_cloned {
        pp_sig.set(pp_cloned);
    }

    let mut index_cache = use_signal(HashMap::<(Game, String), Arc<PriceIndexLookup>>::new);
    let mut remnant_pool_cache = use_signal(HashMap::<String, Vec<String>>::new);
    let mut stat_cache = use_signal(HashMap::<Game, Arc<StatIndex>>::new);
    let db_ctx = use_context::<DesktopDbContext>();
    let db_ctx_sig = use_signal(move || db_ctx);
    let history_handle = use_context::<PriceHistoryHandle>();

    let notif_for_bridge = notif_sender.clone();
    let (bridge, action_rx_opt, trigger_tx_init, trigger_rx_opt) = use_hook(|| {
        let (request_tx, _) = watch::channel(None::<OverlayRequest>);
        let (stat_index_tx, _) = watch::channel(HashMap::<Game, Arc<StatIndex>>::new());
        let (price_index_tx, _) =
            watch::channel(HashMap::<(Game, String), Arc<PriceIndexLookup>>::new());
        let (action_tx, action_rx) = mpsc::unbounded_channel::<OverlayAction>();
        let (trigger_tx, trigger_rx) = mpsc::unbounded_channel::<HotkeyTrigger>();
        let capture_epoch = Arc::new(AtomicU64::new(0));
        let comp_drawer = CompDrawerBridge::new(shutdown_tx.clone(), notif_for_bridge);
        (
            OverlayBridge {
                request_tx,
                stat_index_tx,
                price_index_tx,
                action_tx,
                shutdown_tx,
                capture_epoch,
                comp_drawer,
            },
            Rc::new(RefCell::new(Some(action_rx))),
            trigger_tx,
            Rc::new(RefCell::new(Some(trigger_rx))),
        )
    });
    let trigger_tx_sig = use_signal(move || trigger_tx_init);
    let shutdown_tx_for_ctrl = bridge.shutdown_tx.clone();
    let shutdown_tx_sig = use_signal(move || shutdown_tx_for_ctrl);
    let remnant_bridge = use_hook(|| RemnantOverlayBridge::new(bridge.shutdown_tx.clone()));
    let remnant_bridge_sig = use_signal({
        let rb = remnant_bridge.clone();
        move || rb
    });
    let stat_index_tx_for_ctrl = bridge.stat_index_tx.clone();
    let stat_index_tx_sig = use_signal(move || stat_index_tx_for_ctrl);

    // Warm cached disk StatIndex files off the UI thread so startup and overlay
    // pre-warming never stall on multi-MB JSON deserialization.
    let stat_tx_for_disk_warm = bridge.stat_index_tx.clone();
    use_hook(move || {
        spawn(async move {
            let (poe1, poe2) = tokio::join!(
                load_cached_stat_index_async(Game::Poe1),
                load_cached_stat_index_async(Game::Poe2),
            );
            let mut updated = false;
            for (game, idx_opt) in [(Game::Poe1, poe1), (Game::Poe2, poe2)] {
                if let Some(idx) = idx_opt {
                    heal_history_magic_items(signals.history, history_handle, game, &idx);
                    let mut cache = stat_cache.write();
                    if cache.get(&game).is_none_or(|existing| existing.is_empty()) {
                        cache.insert(game, idx);
                        updated = true;
                    }
                }
            }
            if updated {
                let _ = stat_tx_for_disk_warm.send(stat_cache.peek().clone());
            }
        });
    });

    // Pre-warm ONE hidden overlay window once at startup.
    let main_for_prewarm = main_win.clone();
    let bridge_for_prewarm = bridge.clone();
    use_hook(move || {
        spawn(async move {
            let shutdown_check = bridge_for_prewarm.shutdown_tx.clone();
            let dom = VirtualDom::new_with_props(
                OverlayApp,
                OverlayAppProps {
                    bridge: bridge_for_prewarm,
                },
            );
            let ctx = main_for_prewarm
                .new_window(dom, build_overlay_config(stylesheet))
                .await;
            if *shutdown_check.borrow() {
                close_overlay_window(Some(&ctx));
                return;
            }
            overlay_win.set(Some(ctx));
        });
    });

    // Pre-warm ONE hidden paired comparison drawer window once at startup.
    let main_for_comp = main_win.clone();
    let comp_bridge_for_prewarm = bridge.comp_drawer.clone();
    use_hook(move || {
        spawn(async move {
            let shutdown_check = comp_bridge_for_prewarm.shutdown_tx.clone();
            let dom = VirtualDom::new_with_props(
                CompDrawerApp,
                CompDrawerAppProps {
                    bridge: comp_bridge_for_prewarm,
                },
            );
            let ctx = main_for_comp
                .new_window(dom, build_comp_drawer_config(auxiliary_stylesheet))
                .await;
            if *shutdown_check.borrow() {
                close_comp_drawer_window(Some(&ctx));
                return;
            }
            comp_drawer_win.set(Some(ctx));
        });
    });

    // Pre-warm ONE hidden PoE 2 Remnant pricer overlay window once at startup.
    let main_for_remnant = main_win.clone();
    let remnant_bridge_for_prewarm = remnant_bridge.clone();
    use_hook(move || {
        spawn(async move {
            let shutdown_check = remnant_bridge_for_prewarm.shutdown_tx.clone();
            let dom = VirtualDom::new_with_props(
                RemnantOverlayApp,
                RemnantOverlayAppProps {
                    bridge: remnant_bridge_for_prewarm,
                },
            );
            let ctx = main_for_remnant
                .new_window(dom, build_remnant_overlay_config(auxiliary_stylesheet))
                .await;
            if *shutdown_check.borrow() {
                close_remnant_overlay_window(Some(&ctx));
                return;
            }
            remnant_win.set(Some(ctx));
        });
    });

    // Ensure OS CloseRequested (Alt+F4, taskbar close, non-Windows WM close)
    // closes the hidden pre-warmed overlay too when not hiding to tray so the
    // process exits cleanly instead of lingering invisibly.
    let main_id = main_win.id();
    let shutdown_for_close = bridge.shutdown_tx.clone();
    let sessions_for_close = try_use_context::<crate::sessions::SessionsHandle>();
    let flips_for_close = try_use_context::<crate::flips::FlipsHandle>();
    let sessions_handle_sig = use_signal({
        let sh = sessions_for_close.clone();
        move || sh
    });
    let flips_handle_sig = use_signal({
        let fh = flips_for_close.clone();
        move || fh
    });
    use_wry_event_handler(move |event, _| {
        if let Event::WindowEvent {
            window_id,
            event: WindowEvent::CloseRequested,
            ..
        } = event
            && *window_id == main_id
            && !should_hide_to_tray(&signals.cfg.peek())
        {
            if let Some(sh) = &sessions_for_close {
                sh.flush_sync();
            }
            if let Some(fh) = &flips_for_close {
                fh.flush_sync();
            }
            db_ctx_sig.peek().flush_sync();
            let _ = shutdown_for_close.send(true);
            close_remnant_overlay_window(remnant_win.peek().as_ref());
            close_comp_drawer_window(comp_drawer_win.peek().as_ref());
            close_overlay_window(overlay_win.peek().as_ref());
        }
    });

    // Initialize system tray icon once and route tray menu/click events through Dioxus hooks.
    // `dioxus-desktop` 0.7 registers `muda::MenuEvent`'s `OnceCell` handler for menubar events
    // before tray events, so tray menu clicks arrive as `MudaMenuEvent` rather than `TrayMenuEvent`.
    // Register both hooks so tray actions work today and remain forward-compatible if Dioxus splits them.
    let tray = use_hook(|| Rc::new(TrayHandles::init()));
    let tray_for_muda = Rc::clone(&tray);
    let main_for_muda = main_win.clone();
    let shutdown_for_muda = bridge.shutdown_tx.clone();
    let sessions_for_muda = try_use_context::<crate::sessions::SessionsHandle>();
    let flips_for_muda = try_use_context::<crate::flips::FlipsHandle>();
    let notif_for_muda = notif_sender.clone();
    use_muda_event_handler(move |ev| {
        if let Some(cmd) = tray_for_muda.map_menu_event(ev) {
            if matches!(cmd, TrayCommand::Quit) {
                if let Some(sh) = &sessions_for_muda {
                    sh.flush_sync();
                }
                if let Some(fh) = &flips_for_muda {
                    fh.flush_sync();
                }
                db_ctx_sig.peek().flush_sync();
            }
            handle_tray_command(
                cmd,
                &main_for_muda,
                overlay_win.peek().as_ref(),
                comp_drawer_win.peek().as_ref(),
                remnant_win.peek().as_ref(),
                &shutdown_for_muda,
                overlay_paused,
                &notif_for_muda,
                on_toggle_dnd,
            );
        }
    });

    let tray_for_menu = Rc::clone(&tray);
    let main_for_menu = main_win.clone();
    let shutdown_for_menu = bridge.shutdown_tx.clone();
    let sessions_for_menu = try_use_context::<crate::sessions::SessionsHandle>();
    let flips_for_menu = try_use_context::<crate::flips::FlipsHandle>();
    let notif_for_menu = notif_sender.clone();
    use_tray_menu_event_handler(move |ev| {
        if let Some(cmd) = tray_for_menu.map_menu_event(ev) {
            if matches!(cmd, TrayCommand::Quit) {
                if let Some(sh) = &sessions_for_menu {
                    sh.flush_sync();
                }
                if let Some(fh) = &flips_for_menu {
                    fh.flush_sync();
                }
                db_ctx_sig.peek().flush_sync();
            }
            handle_tray_command(
                cmd,
                &main_for_menu,
                overlay_win.peek().as_ref(),
                comp_drawer_win.peek().as_ref(),
                remnant_win.peek().as_ref(),
                &shutdown_for_menu,
                overlay_paused,
                &notif_for_menu,
                on_toggle_dnd,
            );
        }
    });

    let main_for_icon = main_win.clone();
    let shutdown_for_icon = bridge.shutdown_tx.clone();
    let notif_for_icon = notif_sender.clone();
    use_tray_icon_event_handler(move |ev| {
        if let Some(cmd) = TrayHandles::map_icon_event(ev) {
            handle_tray_command(
                cmd,
                &main_for_icon,
                overlay_win.peek().as_ref(),
                comp_drawer_win.peek().as_ref(),
                remnant_win.peek().as_ref(),
                &shutdown_for_icon,
                overlay_paused,
                &notif_for_icon,
                on_toggle_dnd,
            );
        }
    });

    // Keep the Windows tray DND menu item label synchronized with persisted config.
    let tray_for_dnd = Rc::clone(&tray);
    let dnd_memo = use_memo(move || (signals.cfg)().notifications.dnd);
    use_effect(move || {
        tray_for_dnd.set_dnd_label(dnd_memo());
    });

    // Memoize ONLY hotkey & tray settings so unrelated config edits (sidebar,
    // budget, game/league switch) never churn the keyboard hook or duplicate toasts.
    let pc_runtime_memo = use_memo(move || {
        let cfg = (signals.cfg)();
        let pc = cfg.price_check;
        let rem = cfg.remnant_pricer;
        (
            pc.enabled,
            pc.hotkey,
            pc.hideout_hotkey,
            pc.close_to_tray,
            pc.allow_outside_poe,
            rem.enabled,
            rem.hotkey,
            overlay_paused(),
            (signals.hotkey_recording)(),
        )
    });

    #[cfg(target_os = "windows")]
    let (press_tx, press_rx_opt) = use_hook(|| {
        let (tx, rx) = mpsc::unbounded_channel::<HotkeyPress>();
        (tx, Rc::new(RefCell::new(Some(rx))))
    });
    #[cfg(target_os = "windows")]
    let mut hook_handle = use_signal(|| Option::<KeyboardHookHandle>::None);
    #[cfg(target_os = "windows")]
    let mut last_pc_err_chord = use_signal(|| Option::<String>::None);
    #[cfg(target_os = "windows")]
    let mut last_hideout_err_chord = use_signal(|| Option::<String>::None);
    #[cfg(target_os = "windows")]
    let mut last_remnant_err_chord = use_signal(|| Option::<String>::None);
    #[cfg(target_os = "windows")]
    let mut last_hook_err_bits = use_signal(|| Option::<u64>::None);

    #[cfg(target_os = "windows")]
    {
        // Serialize BOTH price-check capture and `/hideout` through one worker
        // so they never race on the shared Windows clipboard or `SendInput`
        // stream, and so `/hideout` bumps `capture_epoch` to cancel any pending
        // overlay reveal before sending keystrokes into Path of Exile.
        let trigger_tx_for_press = trigger_tx_sig;
        let capture_epoch_for_press = Arc::clone(&bridge.capture_epoch);
        let comp_drawer_for_press = bridge.comp_drawer.clone();
        let notif_for_press = notif_sender.clone();
        let remnant_bridge_for_press = remnant_bridge.clone();
        let press_tx_for_worker = press_tx.clone();
        use_future(move || {
            let rx_opt = press_rx_opt.borrow_mut().take();
            let capture_epoch = Arc::clone(&capture_epoch_for_press);
            let comp_drawer = comp_drawer_for_press.clone();
            let notif_press = notif_for_press.clone();
            let rem_bridge = remnant_bridge_for_press.clone();
            let worker_tx = press_tx_for_worker.clone();
            async move {
                let Some(mut rx) = rx_opt else {
                    return;
                };
                let mut pending_press: Option<HotkeyPress> = None;
                let mut last_hideout_sent_at: Option<Instant> = None;
                let mut remnant_scan_gen: u64 = 0;
                let mut remnant_rescan_task: Option<Task> = None;
                let mut remnant_focus_task: Option<Task> = None;
                let mut remnant_empty_ttl_task: Option<Task> = None;
                while let Some(press) = match pending_press.take() {
                    Some(p) => Some(p),
                    None => rx.recv().await,
                } {
                    match press {
                        HotkeyPress::PriceCheck(_pressed_at) => {
                            let pc = signals.cfg.peek().price_check.clone();
                            if !pc.enabled
                                || *overlay_paused.peek()
                                || *signals.hotkey_recording.peek()
                            {
                                continue;
                            }
                            let Ok(chord) = parse_hotkey_chord(&pc.hotkey) else {
                                continue;
                            };
                            let allow_outside = pc.allow_outside_poe;
                            let epoch =
                                capture_epoch.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                            // If our own overlay or comparison drawer is currently visible/focused,
                            // hide both first so Windows returns foreground focus to Path of Exile.
                            comp_drawer.hide();
                            let just_hid_comp = if let Some(cd) =
                                comp_drawer_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                cd.set_visible(false);
                                true
                            } else {
                                false
                            };
                            let just_hid_overlay = if let Some(ov) =
                                overlay_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                ov.set_visible(false);
                                true
                            } else {
                                just_hid_comp
                            };
                            let tx = trigger_tx_for_press.peek().clone();
                            let captured = tokio::task::spawn_blocking(move || {
                                capture_hovered_item(
                                    allow_outside,
                                    chord,
                                    just_hid_overlay,
                                    move |mut trig| {
                                        trig.capture_epoch = epoch;
                                        let _ = tx.send(trig);
                                    },
                                )
                            })
                            .await;
                            let drop_until = match captured {
                                Ok(CaptureOutcome::Dispatched { captured_at }) => captured_at,
                                _ => Instant::now(),
                            };
                            // Drop duplicate price-check key-repeat presses queued during capture,
                            // while preserving any fresh press or hideout command that arrived after.
                            while let Ok(next_press) = rx.try_recv() {
                                match next_press {
                                    HotkeyPress::PriceCheck(ts) if ts > drop_until => {
                                        pending_press = Some(HotkeyPress::PriceCheck(ts));
                                    }
                                    HotkeyPress::Hideout(ts) => {
                                        pending_press = Some(HotkeyPress::Hideout(ts));
                                    }
                                    HotkeyPress::Remnant(ts) => {
                                        pending_press = Some(HotkeyPress::Remnant(ts));
                                    }
                                    HotkeyPress::RemnantDismiss => {
                                        pending_press = Some(HotkeyPress::RemnantDismiss);
                                    }
                                    HotkeyPress::PriceCheck(_)
                                    | HotkeyPress::RemnantCleanupIfHidden
                                    | HotkeyPress::RemnantPanelActivity
                                    | HotkeyPress::RemnantAutoRescan(_) => {}
                                }
                            }
                            match captured {
                                Ok(CaptureOutcome::Dispatched { .. } | CaptureOutcome::NoItem)
                                | Err(_) => {}
                                Ok(CaptureOutcome::ElevationRequired) => {
                                    notif_press.emit(uipi_elevation_alert(
                                        "Path of Exile appears elevated; run Avarum as Administrator to capture items.",
                                    ));
                                }
                            }
                        }
                        HotkeyPress::Hideout(_pressed_at) => {
                            if last_hideout_sent_at.is_some_and(|t| {
                                t.elapsed() < Duration::from_millis(HIDEOUT_COOLDOWN_MS)
                            }) {
                                continue;
                            }
                            let pc = signals.cfg.peek().price_check.clone();
                            let hideout_hk = pc.hideout_hotkey.trim();
                            if hideout_hk.is_empty()
                                || *overlay_paused.peek()
                                || *signals.hotkey_recording.peek()
                            {
                                continue;
                            }
                            let Ok(chord) = parse_hotkey_chord(hideout_hk) else {
                                continue;
                            };
                            // Cancel any in-flight price-check reveal before hiding overlays
                            // so the overlay cannot steal focus mid-`/hideout`.
                            let _ = capture_epoch.fetch_add(1, Ordering::AcqRel);
                            comp_drawer.hide();
                            let just_hid_comp = if let Some(cd) =
                                comp_drawer_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                cd.set_visible(false);
                                true
                            } else {
                                false
                            };
                            let just_hid_overlay = if let Some(ov) =
                                overlay_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                ov.set_visible(false);
                                true
                            } else {
                                just_hid_comp
                            };
                            let outcome = tokio::task::spawn_blocking(move || {
                                send_hideout_command(chord, just_hid_overlay)
                            })
                            .await;
                            // Drop duplicate hideout key-repeat presses queued during execution,
                            // while preserving any subsequent price-check press.
                            while let Ok(next_press) = rx.try_recv() {
                                match next_press {
                                    HotkeyPress::PriceCheck(ts) => {
                                        pending_press = Some(HotkeyPress::PriceCheck(ts));
                                    }
                                    HotkeyPress::Remnant(ts) => {
                                        pending_press = Some(HotkeyPress::Remnant(ts));
                                    }
                                    HotkeyPress::RemnantDismiss => {
                                        pending_press = Some(HotkeyPress::RemnantDismiss);
                                    }
                                    HotkeyPress::Hideout(_)
                                    | HotkeyPress::RemnantCleanupIfHidden
                                    | HotkeyPress::RemnantPanelActivity
                                    | HotkeyPress::RemnantAutoRescan(_) => {}
                                }
                            }
                            match outcome {
                                Ok(HideoutOutcome::Sent) => {
                                    last_hideout_sent_at = Some(Instant::now());
                                }
                                Ok(HideoutOutcome::NotInGame) | Err(_) => {}
                                Ok(HideoutOutcome::ElevationRequired) => {
                                    notif_press.emit(uipi_elevation_alert(
                                        "Path of Exile appears elevated; run Avarum as Administrator to send hotkeys.",
                                    ));
                                }
                            }
                        }
                        HotkeyPress::RemnantDismiss => {
                            clear_remnant_runtime_tasks(
                                &mut remnant_scan_gen,
                                &mut remnant_rescan_task,
                                &mut remnant_focus_task,
                                &mut remnant_empty_ttl_task,
                                hook_handle,
                            );
                            rem_bridge.hide();
                        }
                        HotkeyPress::RemnantCleanupIfHidden => {
                            if !rem_bridge.is_active() {
                                clear_remnant_runtime_tasks(
                                    &mut remnant_scan_gen,
                                    &mut remnant_rescan_task,
                                    &mut remnant_focus_task,
                                    &mut remnant_empty_ttl_task,
                                    hook_handle,
                                );
                            }
                        }
                        HotkeyPress::RemnantPanelActivity => {
                            let active_non_preview = rem_bridge
                                .request_tx
                                .borrow()
                                .as_ref()
                                .is_some_and(|r| !r.is_preview && r.error_message.is_none());
                            if !active_non_preview {
                                continue;
                            }
                            rem_bridge.set_scanning(true);
                            remnant_scan_gen = remnant_scan_gen.wrapping_add(1);
                            let target_gen = remnant_scan_gen;
                            if let Some(prev) = remnant_rescan_task.take() {
                                prev.cancel();
                            }
                            let tx_rescan = worker_tx.clone();
                            remnant_rescan_task = Some(spawn(async move {
                                tokio::time::sleep(Duration::from_millis(
                                    REMNANT_RESCAN_DEBOUNCE_MS,
                                ))
                                .await;
                                let _ = tx_rescan.send(HotkeyPress::RemnantAutoRescan(target_gen));
                            }));
                        }
                        HotkeyPress::RemnantAutoRescan(gen_id) => {
                            if gen_id != remnant_scan_gen || !rem_bridge.is_active() {
                                continue;
                            }
                            let cur_cfg = signals.cfg.peek().clone();
                            if !cur_cfg.remnant_pricer.enabled || *overlay_paused.peek() {
                                rem_bridge.set_scanning(false);
                                continue;
                            }
                            let allow_outside = cur_cfg.price_check.allow_outside_poe;
                            let custom_region = cur_cfg.remnant_pricer.custom_region;

                            // Capture in-place without hiding the rail (docked right of the book).
                            let cap_res = tokio::task::spawn_blocking(move || {
                                capture_and_ocr_remnant_window(allow_outside, custom_region, false)
                            })
                            .await;

                            if gen_id != remnant_scan_gen || !rem_bridge.is_active() {
                                continue;
                            }

                            let cur_leagues = signals.leagues.peek().clone();
                            let league = resolve_active_league(
                                &cur_leagues,
                                Game::Poe2,
                                cur_cfg.remembered_league(Game::Poe2),
                            )
                            .unwrap_or_default();
                            let cached_idx = if league.is_empty() {
                                None
                            } else {
                                index_cache
                                    .peek()
                                    .get(&(Game::Poe2, league.clone()))
                                    .cloned()
                            };

                            match cap_res {
                                Ok(Err(RemnantCaptureError::NotInPoe2)) => {
                                    let _ = worker_tx.send(HotkeyPress::RemnantDismiss);
                                }
                                Ok(Ok(capture)) => {
                                    if let Some(lookup) = cached_idx {
                                        let cached_pools = remnant_pool_cache
                                            .peek()
                                            .get(&league)
                                            .cloned()
                                            .unwrap_or_default();
                                        let seq = rem_bridge.next_seq();
                                        let req = build_remnant_request_from_capture(
                                            &capture,
                                            seq,
                                            league,
                                            &lookup,
                                            &cached_pools,
                                        );
                                        if capture.panel_bounds.is_none() && req.rows.is_empty() {
                                            let _ = worker_tx.send(HotkeyPress::RemnantDismiss);
                                            continue;
                                        }
                                        let watch_rect = compute_remnant_watch_rect(
                                            capture.panel_bounds,
                                            capture.capture_origin,
                                            capture.capture_size,
                                        );
                                        if let Some(h) = hook_handle.peek().as_ref() {
                                            h.set_remnant_watch(Some(watch_rect));
                                        }
                                        rem_bridge.show(req);
                                    } else {
                                        rem_bridge.set_scanning(false);
                                    }
                                }
                                Ok(Err(_)) | Err(_) => {
                                    rem_bridge.set_scanning(false);
                                }
                            }
                        }
                        HotkeyPress::Remnant(_pressed_at) => {
                            let cur_cfg = signals.cfg.peek().clone();
                            if !cur_cfg.remnant_pricer.enabled
                                || *overlay_paused.peek()
                                || *signals.hotkey_recording.peek()
                            {
                                continue;
                            }
                            let allow_outside = cur_cfg.price_check.allow_outside_poe;
                            let custom_region = cur_cfg.remnant_pricer.custom_region;

                            // Cancel any in-flight price-check reveal or rescan and synchronously
                            // hide open overlays so the PoE 2 Remnant panel is unobstructed.
                            let _ = capture_epoch.fetch_add(1, Ordering::AcqRel);
                            clear_remnant_runtime_tasks(
                                &mut remnant_scan_gen,
                                &mut remnant_rescan_task,
                                &mut remnant_focus_task,
                                &mut remnant_empty_ttl_task,
                                hook_handle,
                            );
                            rem_bridge.hide();
                            comp_drawer.hide();
                            let just_hid_comp = if let Some(cd) =
                                comp_drawer_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                cd.set_visible(false);
                                true
                            } else {
                                false
                            };
                            let just_hid_pc = if let Some(ov) =
                                overlay_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                ov.set_visible(false);
                                true
                            } else {
                                false
                            };
                            let just_hid_rem = if let Some(rw) =
                                remnant_win.peek().as_ref().filter(|w| w.is_visible())
                            {
                                rw.set_visible(false);
                                true
                            } else {
                                false
                            };
                            let just_hid_overlay = just_hid_comp || just_hid_pc || just_hid_rem;

                            let cap_res = tokio::task::spawn_blocking(move || {
                                capture_and_ocr_remnant_window(
                                    allow_outside,
                                    custom_region,
                                    just_hid_overlay,
                                )
                            })
                            .await;

                            let drop_until = Instant::now();
                            while let Ok(next_press) = rx.try_recv() {
                                match next_press {
                                    HotkeyPress::Remnant(ts) if ts > drop_until => {
                                        pending_press = Some(HotkeyPress::Remnant(ts));
                                    }
                                    HotkeyPress::PriceCheck(ts) => {
                                        pending_press = Some(HotkeyPress::PriceCheck(ts));
                                    }
                                    HotkeyPress::Hideout(ts) => {
                                        pending_press = Some(HotkeyPress::Hideout(ts));
                                    }
                                    HotkeyPress::Remnant(_)
                                    | HotkeyPress::RemnantDismiss
                                    | HotkeyPress::RemnantCleanupIfHidden
                                    | HotkeyPress::RemnantPanelActivity
                                    | HotkeyPress::RemnantAutoRescan(_) => {}
                                }
                            }

                            let cur_leagues = signals.leagues.peek().clone();
                            let league = resolve_active_league(
                                &cur_leagues,
                                Game::Poe2,
                                cur_cfg.remembered_league(Game::Poe2),
                            )
                            .unwrap_or_default();
                            let cached_idx = if league.is_empty() {
                                None
                            } else {
                                index_cache
                                    .peek()
                                    .get(&(Game::Poe2, league.clone()))
                                    .cloned()
                            };

                            match cap_res {
                                Ok(Err(RemnantCaptureError::NotInPoe2)) | Err(_) => {}
                                Ok(Err(err)) => {
                                    tracing::warn!(error = %err, "remnant OCR capture failed");
                                    let cursor =
                                        CursorTracker::new().position().unwrap_or((960, 400));
                                    let seq = rem_bridge.next_seq();
                                    rem_bridge.show(RemnantOverlayRequest {
                                        seq,
                                        league,
                                        base_unit: "ex".to_owned(),
                                        divine_rate: None,
                                        updated_at: None,
                                        rows: Vec::new(),
                                        capture_origin: cursor,
                                        panel_bounds: None,
                                        anchor_point: cursor,
                                        error_message: Some(err.user_message()),
                                        scanning: false,
                                        is_preview: false,
                                    });
                                    remnant_empty_ttl_task = Some(spawn_remnant_pill_ttl(
                                        REMNANT_ERROR_PILL_TTL_MS,
                                        seq,
                                        rem_bridge.clone(),
                                        worker_tx.clone(),
                                    ));
                                }
                                Ok(Ok(capture)) => {
                                    let seq = rem_bridge.next_seq();
                                    if let Some(lookup) = cached_idx {
                                        let cached_pools = remnant_pool_cache
                                            .peek()
                                            .get(&league)
                                            .cloned()
                                            .unwrap_or_default();
                                        let req = build_remnant_request_from_capture(
                                            &capture,
                                            seq,
                                            league,
                                            &lookup,
                                            &cached_pools,
                                        );
                                        let has_panel =
                                            !req.rows.is_empty() || capture.panel_bounds.is_some();
                                        rem_bridge.show(req);
                                        if has_panel {
                                            let watch_rect = compute_remnant_watch_rect(
                                                capture.panel_bounds,
                                                capture.capture_origin,
                                                capture.capture_size,
                                            );
                                            if let Some(h) = hook_handle.peek().as_ref() {
                                                h.set_remnant_watch(Some(watch_rect));
                                            }
                                            if !allow_outside {
                                                let tx_focus = worker_tx.clone();
                                                let rb_focus = rem_bridge.clone();
                                                remnant_focus_task = Some(spawn(async move {
                                                    loop {
                                                        tokio::time::sleep(Duration::from_millis(
                                                            REMNANT_FOCUS_POLL_MS,
                                                        ))
                                                        .await;
                                                        if !rb_focus.is_active() {
                                                            break;
                                                        }
                                                        let still_poe2 =
                                                            tokio::task::spawn_blocking(|| {
                                                                let Ok(active) =
                                                                    active_win_pos_rs::get_active_window()
                                                                else {
                                                                    return false;
                                                                };
                                                                let path = active
                                                                    .process_path
                                                                    .to_string_lossy();
                                                                crate::hotkey::detect_poe_game(
                                                                    &path,
                                                                    &active.title,
                                                                ) == Some(Game::Poe2)
                                                                    || crate::hotkey::is_overlay_window_title(
                                                                        &active.title,
                                                                    )
                                                            })
                                                            .await
                                                            .unwrap_or(false);
                                                        if !still_poe2 {
                                                            let _ = tx_focus
                                                                .send(HotkeyPress::RemnantDismiss);
                                                            break;
                                                        }
                                                    }
                                                }));
                                            }
                                        } else {
                                            remnant_empty_ttl_task = Some(spawn_remnant_pill_ttl(
                                                REMNANT_EMPTY_PILL_TTL_MS,
                                                seq,
                                                rem_bridge.clone(),
                                                worker_tx.clone(),
                                            ));
                                        }
                                    } else {
                                        rem_bridge.show(RemnantOverlayRequest {
                                            seq,
                                            league,
                                            base_unit: "ex".to_owned(),
                                            divine_rate: None,
                                            updated_at: None,
                                            rows: Vec::new(),
                                            capture_origin: capture.capture_origin,
                                            panel_bounds: capture.panel_bounds,
                                            anchor_point: capture.anchor_point,
                                            error_message: Some(
                                                "PoE 2 price index is still loading or unavailable. Check Connection diagnostics in Settings."
                                                    .to_owned(),
                                            ),
                                            scanning: false,
                                            is_preview: false,
                                        });
                                        remnant_empty_ttl_task = Some(spawn_remnant_pill_ttl(
                                            REMNANT_ERROR_PILL_TTL_MS,
                                            seq,
                                            rem_bridge.clone(),
                                            worker_tx.clone(),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        // Sync passive `Escape` observation on every show/hide (covering live rails,
        // error/empty pills, and Settings previews) and clean up `WH_MOUSE_LL`/tasks
        // whenever the rail closes from its own Close button without racing a fresh open.
        let rem_req_for_dismiss = remnant_bridge.request_tx.clone();
        let press_tx_for_dismiss = press_tx.clone();
        use_future(move || {
            let mut rx = rem_req_for_dismiss.subscribe();
            let tx = press_tx_for_dismiss.clone();
            async move {
                let mut was_some = rx.borrow().is_some();
                if let Some(h) = hook_handle.peek().as_ref() {
                    h.set_remnant_visible(was_some);
                }
                while rx.changed().await.is_ok() {
                    let is_some = rx.borrow().is_some();
                    if let Some(h) = hook_handle.peek().as_ref() {
                        h.set_remnant_visible(is_some);
                    }
                    if was_some && !is_some {
                        let _ = tx.send(HotkeyPress::RemnantCleanupIfHidden);
                    }
                    was_some = is_some;
                }
            }
        });

        // Unhook the Windows low-level keyboard hook promptly on shutdown.
        let shutdown_for_hook = bridge.shutdown_tx.clone();
        use_future(move || {
            let mut rx = shutdown_for_hook.subscribe();
            async move {
                while !*rx.borrow() {
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
                drop(hook_handle.write().take());
            }
        });
    }

    let tray_for_sync = Rc::clone(&tray);
    let main_for_close_sync = main_win.clone();
    use_effect(move || {
        let (
            enabled,
            _hotkey_str,
            hideout_hotkey_str,
            close_to_tray,
            _allow_outside_poe,
            remnant_enabled,
            remnant_hotkey_str,
            paused,
            _recording,
        ) = pc_runtime_memo();
        tray_for_sync.set_paused_label(paused);

        #[cfg(target_os = "windows")]
        {
            let any_hotkey_active = has_active_hotkey(
                enabled,
                &hideout_hotkey_str,
                remnant_enabled,
                &remnant_hotkey_str,
            );
            main_for_close_sync.set_close_behavior(if any_hotkey_active && close_to_tray {
                WindowCloseBehaviour::WindowHides
            } else {
                WindowCloseBehaviour::WindowCloses
            });
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (
                &main_for_close_sync,
                enabled,
                hideout_hotkey_str,
                close_to_tray,
                remnant_enabled,
                remnant_hotkey_str,
            );
        }
    });

    // Manage ONE Windows `WH_KEYBOARD_LL` hook thread covering Price Check,
    // Hideout, and Remnant hotkeys. Swallowing keys inside `WH_KEYBOARD_LL`
    // drops `D` before Windows updates `GetAsyncKeyState` or Raw Input so PoE 2
    // WASD movement never fires on `Ctrl+D`, and foreground gating happens
    // synchronously on matching keypresses without polling.
    #[cfg(target_os = "windows")]
    {
        let shutdown_for_hook_sync = bridge.shutdown_tx.clone();
        let notif_for_hk = notif_sender.clone();
        use_effect(move || {
            let (
                enabled,
                pc_hotkey_str,
                hideout_hotkey_str,
                _close_to_tray,
                allow_outside_poe,
                remnant_enabled,
                remnant_hotkey_str,
                paused,
                recording,
            ) = pc_runtime_memo();
            let pc_trimmed = pc_hotkey_str.trim().to_owned();
            let ho_trimmed = hideout_hotkey_str.trim().to_owned();
            let rem_trimmed = remnant_hotkey_str.trim().to_owned();

            if last_pc_err_chord.peek().as_deref() != Some(pc_trimmed.as_str()) {
                last_pc_err_chord.set(None);
            }
            if last_hideout_err_chord.peek().as_deref() != Some(ho_trimmed.as_str()) {
                last_hideout_err_chord.set(None);
            }
            if last_remnant_err_chord.peek().as_deref() != Some(rem_trimmed.as_str()) {
                last_remnant_err_chord.set(None);
            }

            if *shutdown_for_hook_sync.borrow() {
                drop(hook_handle.write().take());
                return;
            }

            let resolved = resolve_hook_bindings(HookBindingInputs {
                price_check_enabled: enabled,
                price_check_hotkey: &pc_trimmed,
                allow_outside_poe,
                hideout_hotkey: &ho_trimmed,
                remnant_enabled,
                remnant_hotkey: &rem_trimmed,
                paused,
                recording,
            });

            if let Some(msg) = resolved.price_check_error
                && last_pc_err_chord.peek().as_deref() != Some(pc_trimmed.as_str())
            {
                last_pc_err_chord.set(Some(pc_trimmed.clone()));
                notif_for_hk.emit(hotkey_error_alert(
                    "price-check",
                    &pc_trimmed,
                    "Invalid Price Check hotkey",
                    msg,
                ));
            }
            if let Some(msg) = resolved.hideout_error
                && last_hideout_err_chord.peek().as_deref() != Some(ho_trimmed.as_str())
            {
                last_hideout_err_chord.set(Some(ho_trimmed.clone()));
                notif_for_hk.emit(hotkey_error_alert(
                    "hideout",
                    &ho_trimmed,
                    "Invalid Hideout hotkey",
                    msg,
                ));
            }
            if let Some(msg) = resolved.remnant_error
                && last_remnant_err_chord.peek().as_deref() != Some(rem_trimmed.as_str())
            {
                last_remnant_err_chord.set(Some(rem_trimmed.clone()));
                notif_for_hk.emit(hotkey_error_alert(
                    "remnant",
                    &rem_trimmed,
                    "Invalid Remnant hotkey",
                    msg,
                ));
            }

            let bindings = resolved.bindings;
            if bindings.is_empty() {
                last_hook_err_bits.set(None);
                drop(hook_handle.write().take());
                return;
            }

            let packed = bindings.pack();
            if let Some(existing) = hook_handle.peek().as_ref() {
                existing.update_bindings(bindings);
                last_hook_err_bits.set(None);
                return;
            }

            let press_sender = press_tx.clone();
            match KeyboardHookHandle::start(bindings, move |action| {
                let press = match action {
                    HookAction::PriceCheck => HotkeyPress::PriceCheck(Instant::now()),
                    HookAction::Hideout => HotkeyPress::Hideout(Instant::now()),
                    HookAction::Remnant => HotkeyPress::Remnant(Instant::now()),
                    HookAction::RemnantDismiss => HotkeyPress::RemnantDismiss,
                    HookAction::RemnantPanelActivity => HotkeyPress::RemnantPanelActivity,
                };
                let _ = press_sender.send(press);
            }) {
                Ok(handle) => {
                    handle.set_remnant_visible(remnant_bridge_sig.peek().is_active());
                    last_hook_err_bits.set(None);
                    hook_handle.set(Some(handle));
                }
                Err(err) => {
                    if *last_hook_err_bits.peek() != Some(packed) {
                        last_hook_err_bits.set(Some(packed));
                        notif_for_hk.emit(hotkey_error_alert(
                            "ll-hook",
                            &packed.to_string(),
                            "Could not start global hotkey hook",
                            err,
                        ));
                    }
                }
            }
        });
    }

    // Warm BOTH PoE 1 and PoE 2 PriceIndex caches keyed only on remembered leagues,
    // leagues list, and price-index SSE revisions (never full AppConfig).
    let remembered_memo = use_memo(move || (signals.cfg)().last_leagues);
    let mut cache_gen = use_signal(|| 0u64);
    let mut cache_tasks = use_signal(Vec::<Task>::new);
    let mut last_api_client = use_signal(|| Option::<ApiClient>::None);
    let mut last_idx_rev = use_signal(|| *signals.price_index_rev.peek());
    let mut last_idx_attempt = use_signal(HashMap::<(Game, String), Instant>::new);
    let price_tx_for_warm_outer = bridge.price_index_tx.clone();
    use_effect(move || {
        let remembered: BTreeMap<Game, String> = remembered_memo();
        let cur_leagues = (signals.leagues)();
        let idx_rev = (signals.price_index_rev)();
        let cur_client = api_sig();

        for prev in cache_tasks.write().drain(..) {
            prev.cancel();
        }
        let epoch = cache_gen.peek().wrapping_add(1);
        cache_gen.set(epoch);

        if *last_api_client.peek() != cur_client {
            last_api_client.set(cur_client.clone());
            index_cache.write().clear();
            let _ = price_tx_for_warm_outer.send(HashMap::new());
            remnant_pool_cache.write().clear();
            last_idx_attempt.write().clear();
        }

        let Some(client) = cur_client else {
            return;
        };

        if idx_rev != *last_idx_rev.peek() {
            last_idx_rev.set(idx_rev);
            client.invalidate_board(BoardEventKind::PriceIndex);
        }

        let mut spawned = Vec::new();
        for game in Game::ALL {
            if let Some(lg) = pick_default_league(
                &cur_leagues,
                game,
                remembered.get(&game).map(String::as_str),
            ) {
                let c_idx = client.clone();
                let lg_rem = lg.clone();
                let price_tx_for_warm = price_tx_for_warm_outer.clone();
                spawned.push(spawn(async move {
                    let mut attempt = 0usize;
                    loop {
                        last_idx_attempt
                            .write()
                            .insert((game, lg.clone()), Instant::now());
                        match c_idx.price_index(game, &lg).await {
                            Ok(raw_idx) => {
                                let built = tokio::task::spawn_blocking(move || {
                                    Arc::new(PriceIndexLookup::new(raw_idx))
                                })
                                .await;
                                if let Ok(lookup) = built
                                    && *cache_gen.peek() == epoch
                                {
                                    index_cache.write().insert((game, lg), lookup);
                                    let _ = price_tx_for_warm.send(index_cache.peek().clone());
                                }
                                break;
                            }
                            Err(err) => {
                                tracing::warn!(
                                    %game,
                                    league = %lg,
                                    attempt,
                                    error = %err,
                                    "failed to warm overlay price index"
                                );
                                if *cache_gen.peek() != epoch {
                                    break;
                                }
                                let Some(delay) = next_cache_retry_delay(Some(&err), attempt)
                                else {
                                    break;
                                };
                                tokio::time::sleep(delay).await;
                                if *cache_gen.peek() != epoch {
                                    break;
                                }
                                c_idx.invalidate_board(BoardEventKind::PriceIndex);
                                attempt += 1;
                            }
                        }
                    }
                }));
                if game == Game::Poe2 {
                    let c_rem = client.clone();
                    spawned.push(spawn(async move {
                        let mut attempt = 0usize;
                        loop {
                            match c_rem.remnants(Game::Poe2, &lg_rem).await {
                                Ok(board) => {
                                    if *cache_gen.peek() == epoch {
                                        let pools: Vec<String> = board
                                            .recipes
                                            .into_iter()
                                            .filter(|r| {
                                                matches!(
                                                    r.valuation,
                                                    avarum_core::remnants::RemnantRecipeValuation::UnpricedPool {
                                                        is_random_pool: true,
                                                    }
                                                )
                                            })
                                            .map(|r| r.reward_name)
                                            .collect::<std::collections::BTreeSet<_>>()
                                            .into_iter()
                                            .collect();
                                        remnant_pool_cache.write().insert(lg_rem, pools);
                                    }
                                    break;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        league = %lg_rem,
                                        attempt,
                                        error = %err,
                                        "failed to warm overlay remnant pool labels"
                                    );
                                    if *cache_gen.peek() != epoch {
                                        break;
                                    }
                                    let Some(delay) = next_cache_retry_delay(Some(&err), attempt)
                                    else {
                                        break;
                                    };
                                    tokio::time::sleep(delay).await;
                                    if *cache_gen.peek() != epoch {
                                        break;
                                    }
                                    c_rem.invalidate_board(BoardEventKind::Remnants);
                                    attempt += 1;
                                }
                            }
                        }
                    }));
                }
            }
        }
        cache_tasks.set(spawned);
    });

    // Warm BOTH PoE 1 and PoE 2 static StatIndex caches independently of server/league
    // changes, keyed only on the direct GGG Trade client.
    let mut cat_gen = use_signal(|| 0u64);
    let mut cat_tasks = use_signal(Vec::<Task>::new);
    let mut last_cat_trade_client = use_signal(|| Option::<TradeClient>::None);
    let mut last_cat_attempt = use_signal(HashMap::<Game, Instant>::new);
    let stat_tx_for_warm = bridge.stat_index_tx.clone();
    let notif_for_cat_warm = notif_sender.clone();
    use_effect(move || {
        let cur_tc = tc_sig();

        for prev in cat_tasks.write().drain(..) {
            prev.cancel();
        }
        let epoch = cat_gen.peek().wrapping_add(1);
        cat_gen.set(epoch);

        if *last_cat_trade_client.peek() != cur_tc {
            last_cat_trade_client.set(cur_tc.clone());
            last_cat_attempt.write().clear();
        }

        if cur_tc.is_none() {
            return;
        }

        let mut spawned = Vec::new();
        for game in Game::ALL {
            let tc_cat = cur_tc.clone();
            let stat_tx = stat_tx_for_warm.clone();
            let mut cat_refreshed_rev = match game {
                Game::Poe1 => signals.catalog_refreshed_rev[0],
                Game::Poe2 => signals.catalog_refreshed_rev[1],
            };
            let notif_cat = notif_for_cat_warm.clone();
            spawned.push(spawn(async move {
                const MAX_CATALOG_RETRY_WAIT: Duration = Duration::from_mins(10);
                let cache_path = default_trade_catalog_cache_path(game);
                let mut attempt = 0usize;
                loop {
                    last_cat_attempt.write().insert(game, Instant::now());
                    match load_or_fetch_trade_catalog(tc_cat.as_ref(), game, &cache_path, false)
                        .await
                    {
                        Ok(resolved) => {
                            if *cat_gen.peek() != epoch {
                                break;
                            }
                            let needs_cache_update = resolved.content_changed
                                || stat_cache
                                    .peek()
                                    .get(&game)
                                    .is_none_or(|existing| existing.is_empty());
                            if needs_cache_update {
                                heal_history_magic_items(
                                    signals.history,
                                    history_handle,
                                    game,
                                    &resolved.stat_index,
                                );
                                stat_cache.write().insert(game, resolved.stat_index);
                                let _ = stat_tx.send(stat_cache.peek().clone());
                            }
                            if resolved.content_changed {
                                let next_rev = cat_refreshed_rev.peek().wrapping_add(1);
                                cat_refreshed_rev.set(next_rev);
                            }
                            let sleep_for = if let Some(err) = resolved.refresh_error {
                                tracing::warn!(
                                    %game,
                                    attempt,
                                    error = %err,
                                    "overlay trade catalog refresh fell back to stale disk cache"
                                );
                                if !err.retryable {
                                    break;
                                }
                                let base_delay = next_cache_retry_delay(None, attempt)
                                    .unwrap_or(MAX_CATALOG_RETRY_WAIT);
                                attempt = attempt.saturating_add(1);
                                err.retry_after
                                    .map_or(base_delay, |ra| base_delay.max(ra))
                                    .min(MAX_CATALOG_RETRY_WAIT)
                            } else {
                                attempt = 0;
                                next_catalog_refresh_delay(
                                    &resolved.catalog,
                                    chrono::Utc::now().timestamp(),
                                )
                            };
                            tokio::time::sleep(sleep_for).await;
                            if *cat_gen.peek() != epoch {
                                break;
                            }
                        }
                        Err(err) => {
                            if *cat_gen.peek() != epoch {
                                break;
                            }
                            tracing::warn!(
                                %game,
                                attempt,
                                error = %err,
                                "failed to warm overlay trade catalog"
                            );
                            if err.session_required {
                                notif_cat.emit(poesessid_expired_alert());
                            } else if attempt == 0 {
                                notif_cat.emit(trade_catalog_error_alert(
                                    game,
                                    err.user_message(),
                                    false,
                                    false,
                                ));
                            }
                            if !err.retryable {
                                break;
                            }
                            let Some(base_delay) = next_cache_retry_delay(None, attempt) else {
                                break;
                            };
                            let delay = err
                                .retry_after
                                .map_or(base_delay, |ra| base_delay.max(ra))
                                .min(MAX_CATALOG_RETRY_WAIT);
                            tokio::time::sleep(delay).await;
                            if *cat_gen.peek() != epoch {
                                break;
                            }
                            attempt += 1;
                        }
                    }
                }
            }));
        }
        cat_tasks.set(spawned);
    });

    // Consume captured HotkeyTriggers (and Settings "Test Overlay" triggers).
    let bridge_for_trigger = bridge;
    use_future(move || {
        let bridge_inner = bridge_for_trigger.clone();
        let rx_opt = trigger_rx_opt.borrow_mut().take();
        async move {
            let Some(mut rx) = rx_opt else {
                return;
            };
            while let Some(trigger) = rx.recv().await {
                let mut parsed = if let Some(p) = trigger.parsed {
                    p
                } else {
                    let Ok(p) = parse_item_text(&trigger.raw_text) else {
                        continue;
                    };
                    p
                };
                let cur_cfg = signals.cfg.peek().clone();
                let game = trigger
                    .detected_game
                    .or(parsed.game_hint)
                    .unwrap_or(cur_cfg.last_game);
                let league_opt = resolve_active_league(
                    &signals.leagues.peek(),
                    game,
                    cur_cfg.remembered_league(game),
                );
                let league = league_opt.clone().unwrap_or_default();

                let cached_idx = league_opt
                    .as_ref()
                    .and_then(|lg| index_cache.peek().get(&(game, lg.clone())).cloned());
                let cached_stats = stat_cache
                    .peek()
                    .get(&game)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(StatIndex::default()));
                cached_stats.resolve_magic_item_base_type(&mut parsed);

                // Trigger a throttled on-demand refresh when a capture hits an empty
                // PriceIndex or StatIndex cache so recovered/upgraded servers self-heal.
                if (league_opt.is_some() && cached_idx.is_none()) || cached_stats.is_empty() {
                    let idx_epoch = *cache_gen.peek();
                    let cat_epoch = *cat_gen.peek();
                    let now = Instant::now();
                    let cur_api = api_sig.peek().clone();
                    let cur_tc = tc_sig.peek().clone();
                    if let Some(ref lg_name) = league_opt
                        && cached_idx.is_none()
                        && let Some(c_idx) = cur_api.clone()
                        && should_trigger_on_demand_refresh(
                            last_idx_attempt
                                .peek()
                                .get(&(game, lg_name.clone()))
                                .copied(),
                            now,
                        )
                    {
                        last_idx_attempt
                            .write()
                            .insert((game, lg_name.clone()), now);
                        let lg = lg_name.clone();
                        let price_tx_ondemand = bridge_inner.price_index_tx.clone();
                        spawn(async move {
                            c_idx.invalidate_board(BoardEventKind::PriceIndex);
                            match c_idx.price_index(game, &lg).await {
                                Ok(raw_idx) => {
                                    let built = tokio::task::spawn_blocking(move || {
                                        Arc::new(PriceIndexLookup::new(raw_idx))
                                    })
                                    .await;
                                    if let Ok(lookup) = built
                                        && *cache_gen.peek() == idx_epoch
                                    {
                                        index_cache.write().insert((game, lg), lookup);
                                        let _ = price_tx_ondemand.send(index_cache.peek().clone());
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        %game,
                                        league = %lg,
                                        error = %err,
                                        "on-demand overlay price index refresh failed"
                                    );
                                }
                            }
                        });
                    }
                    if cached_stats.is_empty()
                        && cur_tc.is_some()
                        && should_trigger_on_demand_refresh(
                            last_cat_attempt.peek().get(&game).copied(),
                            now,
                        )
                    {
                        last_cat_attempt.write().insert(game, now);
                        let stat_tx = bridge_inner.stat_index_tx.clone();
                        let notif_refresh = bridge_inner.comp_drawer.notif_sender.clone();
                        spawn(async move {
                            let cache_path = default_trade_catalog_cache_path(game);
                            match load_or_fetch_trade_catalog(
                                cur_tc.as_ref(),
                                game,
                                &cache_path,
                                false,
                            )
                            .await
                            {
                                Ok(resolved) => {
                                    if *cat_gen.peek() == cat_epoch {
                                        heal_history_magic_items(
                                            signals.history,
                                            history_handle,
                                            game,
                                            &resolved.stat_index,
                                        );
                                        stat_cache.write().insert(game, resolved.stat_index);
                                        let _ = stat_tx.send(stat_cache.peek().clone());
                                    }
                                }
                                Err(err) => {
                                    if *cat_gen.peek() != cat_epoch {
                                        return;
                                    }
                                    tracing::warn!(
                                        %game,
                                        error = %err,
                                        "on-demand overlay trade catalog refresh failed"
                                    );
                                    if err.session_required {
                                        notif_refresh.emit(poesessid_expired_alert());
                                    } else {
                                        notif_refresh.emit(trade_catalog_error_alert(
                                            game,
                                            err.user_message(),
                                            false,
                                            false,
                                        ));
                                    }
                                }
                            }
                        });
                    }
                }

                let matched = cached_idx
                    .as_deref()
                    .and_then(|idx| idx.lookup(&parsed).cloned());
                let effective_danger_mods = trigger.preview_overrides.as_ref().map_or_else(
                    || cur_cfg.price_check.danger_mods.clone(),
                    |d| d.danger_mods.clone(),
                );
                let danger_tags = evaluate_map_danger(&parsed, &effective_danger_mods).tags;
                let unit = cached_idx.as_deref().map_or_else(
                    || match game {
                        Game::Poe1 => "c".to_owned(),
                        Game::Poe2 => "ex".to_owned(),
                    },
                    |i| i.response().base_unit.clone(),
                );

                // Only record session history when a real live or remembered league is known
                // so offline previews never fabricate orphaned `"Standard"` entries.
                let recorded_entry = if let Some(ref known_league) = league_opt {
                    let hist_entry = PriceHistoryEntry {
                        id: 0,
                        checked_at: Utc::now().timestamp(),
                        game,
                        league: known_league.clone(),
                        item: parsed.clone(),
                        instant_base: matched.as_ref().and_then(resolve_index_entry_unit_base),
                        instant_unit: unit,
                        icon_file: matched.as_ref().and_then(|m| m.icon_file.clone()),
                        market_id: matched.as_ref().and_then(|m| m.market_id),
                        live_median_base: None,
                        top_hook: matched
                            .as_ref()
                            .and_then(|m| best_positive_hook(&m.profit_hooks)),
                        starred: false,
                    };
                    let mut hist_sig = signals.history;
                    let id = hist_sig.write().record(hist_entry);
                    hist_sig.peek().get_entry(id)
                } else {
                    None
                };
                let entry_id = recorded_entry.as_ref().map(|e| e.id);

                // Broadcast the request immediately; `OverlayApp` reveals the window in
                // `use_effect` right after rendering `seq` so the previous item never flashes.
                let seq = overlay_seq.peek().wrapping_add(1);
                overlay_seq.set(seq);
                let _ = bridge_inner.request_tx.send(Some(OverlayRequest {
                    seq,
                    opened_at: Instant::now(),
                    item: parsed,
                    matched,
                    danger_tags,
                    entry_id,
                    game,
                    league,
                    price_index: cached_idx.map(PtrEqArc::new),
                    stat_index: PtrEqArc::new(cached_stats),
                    api_client: api_sig.peek().clone(),
                    trade_client: tc_sig.peek().clone(),
                    poeprices_client: pp_sig.peek().clone(),
                    roll_tolerance_pct: trigger
                        .preview_overrides
                        .as_ref()
                        .map_or(cur_cfg.price_check.roll_tolerance_pct, |d| {
                            d.roll_tolerance_pct
                        }),
                    auto_search_rares: trigger
                        .preview_overrides
                        .as_ref()
                        .map_or(cur_cfg.price_check.auto_search_rares, |d| {
                            d.auto_search_rares
                        }),
                    poeprices_enabled: trigger
                        .preview_overrides
                        .as_ref()
                        .map_or(cur_cfg.price_check.poeprices_enabled, |d| {
                            d.poeprices_enabled
                        }),
                    auto_dismiss_on_leave: trigger
                        .auto_dismiss_override
                        .unwrap_or(cur_cfg.price_check.auto_dismiss_on_leave),
                    placement: trigger
                        .preview_overrides
                        .as_ref()
                        .map_or(cur_cfg.price_check.placement, |d| d.placement),
                    cursor: trigger.cursor,
                    danger_mods: effective_danger_mods,
                    capture_epoch: trigger.capture_epoch,
                }));

                // Enqueue incremental SQLite write after overlay dispatch.
                if let Some(entry) = recorded_entry {
                    history_handle.enqueue_op(DbWriteOp::UpsertPriceHistory(entry));
                }
            }
        }
    });

    // Consume actions sent back from the overlay window ("App", profit hooks, catalog retry, live medians).
    let main_for_actions = main_win;
    let stat_tx_for_actions = stat_index_tx_sig;
    let notif_for_actions_outer = notif_sender;
    use_future(move || {
        let main_act = main_for_actions.clone();
        let rx_opt = action_rx_opt.borrow_mut().take();
        let notif_for_actions = notif_for_actions_outer.clone();
        async move {
            let Some(mut rx) = rx_opt else {
                return;
            };
            let mut cfg_sig = signals.cfg;
            let config_path_sig = signals.config_path;
            let auto_persist_blocked_sig = signals.auto_persist_blocked;
            let mut active_tool_sig = signals.active_tool;
            let mut focus_market_sig = signals.focus_market_id;
            let mut focus_entry_sig = signals.focus_price_entry_id;
            let mut focus_entry_seq_sig = signals.focus_price_entry_seq;
            let mut focus_market_tab_sig = signals.focus_price_market_tab;
            let mut focus_handoff_sig = signals.focus_price_handoff;
            let mut prefill_p2c_sig = signals.prefill_poe2_corruption;
            let mut prefill_p2c_seq_sig = signals.prefill_poe2_corruption_seq;
            let mut hist_sig = signals.history;

            let switch_game_and_persist = |cfg_s: &mut Signal<AppConfig>, game: Game| {
                if cfg_s.peek().last_game == game {
                    return;
                }
                let mut next = cfg_s.peek().clone();
                next.last_game = game;
                cfg_s.set(next.clone());
                if !*auto_persist_blocked_sig.peek()
                    && let Err(err) = save_config_to(&config_path_sig.peek(), &next)
                {
                    tracing::warn!(error = %err, "failed to save config after overlay game switch");
                    notif_for_actions.emit(config_save_error_alert(err.user_message(), false));
                }
            };

            while let Some(action) = rx.recv().await {
                match action {
                    OverlayAction::OpenInWorkbench {
                        entry_id,
                        game,
                        open_market_tab,
                        handoff,
                    } => {
                        switch_game_and_persist(&mut cfg_sig, game);
                        focus_market_sig.set(None);
                        focus_entry_sig.set(entry_id);
                        focus_market_tab_sig.set(entry_id.is_some() && open_market_tab);
                        focus_handoff_sig.set(Some(*handoff));
                        if entry_id.is_some() {
                            let next_seq = focus_entry_seq_sig.peek().wrapping_add(1);
                            focus_entry_seq_sig.set(next_seq);
                        }
                        active_tool_sig.set(ToolId::PriceCheck);
                        restore_main_window(&main_act);
                    }
                    OverlayAction::OpenProfitHook { target, game } => {
                        switch_game_and_persist(&mut cfg_sig, game);
                        focus_entry_sig.set(None);
                        focus_market_tab_sig.set(false);
                        focus_handoff_sig.set(None);
                        focus_market_sig.set(target.market_id);
                        active_tool_sig.set(target.tool);
                        restore_main_window(&main_act);
                    }
                    OverlayAction::OpenPoe2Corruption { prefill, game } => {
                        switch_game_and_persist(&mut cfg_sig, game);
                        focus_entry_sig.set(None);
                        focus_market_tab_sig.set(false);
                        focus_handoff_sig.set(None);
                        focus_market_sig.set(None);
                        prefill_p2c_sig.set(Some(prefill));
                        let next_seq = prefill_p2c_seq_sig.peek().wrapping_add(1);
                        prefill_p2c_seq_sig.set(next_seq);
                        active_tool_sig.set(ToolId::Poe2Corruption);
                        restore_main_window(&main_act);
                    }
                    OverlayAction::OpenSettings => {
                        focus_entry_sig.set(None);
                        focus_market_tab_sig.set(false);
                        focus_handoff_sig.set(None);
                        focus_market_sig.set(None);
                        active_tool_sig.set(ToolId::Settings);
                        restore_main_window(&main_act);
                    }
                    OverlayAction::RetryCatalog { game } => {
                        let cur_tc = tc_sig.peek().clone();
                        let stat_tx = stat_tx_for_actions.peek().clone();
                        let notif_retry = notif_for_actions.clone();
                        let mut cat_refreshed_rev = match game {
                            Game::Poe1 => signals.catalog_refreshed_rev[0],
                            Game::Poe2 => signals.catalog_refreshed_rev[1],
                        };
                        spawn(async move {
                            let cache_path = default_trade_catalog_cache_path(game);
                            match load_or_fetch_trade_catalog(
                                cur_tc.as_ref(),
                                game,
                                &cache_path,
                                true,
                            )
                            .await
                            {
                                Ok(resolved) => {
                                    heal_history_magic_items(
                                        signals.history,
                                        history_handle,
                                        game,
                                        &resolved.stat_index,
                                    );
                                    stat_cache.write().insert(game, resolved.stat_index);
                                    let _ = stat_tx.send(stat_cache.peek().clone());
                                    if resolved.content_changed {
                                        let next_rev = cat_refreshed_rev.peek().wrapping_add(1);
                                        cat_refreshed_rev.set(next_rev);
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        %game,
                                        error = %err,
                                        "overlay manual trade catalog retry failed"
                                    );
                                    if err.session_required {
                                        notif_retry.emit(poesessid_expired_alert());
                                    } else {
                                        notif_retry.emit(trade_catalog_error_alert(
                                            game,
                                            err.user_message(),
                                            true,
                                            false,
                                        ));
                                    }
                                }
                            }
                        });
                    }
                    OverlayAction::LiveMedianUpdated {
                        entry_id,
                        median_base,
                        base_unit,
                    } => {
                        let unit_changed = hist_sig.write().update_live_median_with_unit(
                            entry_id,
                            median_base,
                            &base_unit,
                        );
                        if unit_changed && let Some(updated) = hist_sig.peek().get_entry(entry_id) {
                            history_handle.enqueue_op(DbWriteOp::UpsertPriceHistory(updated));
                        } else {
                            history_handle.enqueue_op(DbWriteOp::UpdatePriceHistoryLiveMedian {
                                id: entry_id,
                                live_median_base: median_base,
                            });
                        }
                    }
                }
            }
        }
    });

    OverlayController {
        trigger_tx: trigger_tx_sig,
        overlay_win,
        comp_drawer_win,
        remnant_win,
        remnant_bridge: remnant_bridge_sig,
        shutdown_tx: shutdown_tx_sig,
        cfg: signals.cfg,
        leagues: signals.leagues,
        db_ctx: db_ctx_sig,
        sessions_handle: sessions_handle_sig,
        flips_handle: flips_handle_sig,
        stat_cache,
        stat_index_tx: stat_index_tx_sig,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_tray_command(
    cmd: TrayCommand,
    main_win: &DesktopContext,
    overlay_win: Option<&DesktopContext>,
    comp_drawer_win: Option<&DesktopContext>,
    remnant_win: Option<&DesktopContext>,
    shutdown_tx: &watch::Sender<bool>,
    mut overlay_paused: Signal<bool>,
    notif_sender: &NotificationSender,
    on_toggle_dnd: EventHandler<()>,
) {
    match cmd {
        TrayCommand::OpenApp => restore_main_window(main_win),
        TrayCommand::TogglePause => {
            overlay_paused.toggle();
            notif_sender.emit(hotkeys_pause_notice(*overlay_paused.peek()));
        }
        TrayCommand::ToggleDnd => on_toggle_dnd.call(()),
        TrayCommand::Quit => {
            let _ = shutdown_tx.send(true);
            quit_app(main_win, overlay_win, comp_drawer_win, remnant_win);
        }
    }
}

/// Props passed into the secondary pre-warmed [`OverlayApp`] `VirtualDom`.
#[derive(Props, Clone, PartialEq)]
pub struct OverlayAppProps {
    /// Shared watch/action channels connecting this overlay window to `App`.
    pub bridge: OverlayBridge,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, PartialEq)]
struct OverlayItemCache {
    filters: ActiveFilters,
    search_result: Option<TradeSearchResult>,
    searched_filters: Option<ActiveFilters>,
    auto_triggered: bool,
    catalog_loaded: bool,
    active_preset: Option<WhatIfPreset>,
    iron_rune_tier: IronRuneTier,
    result_preset: Option<WhatIfPreset>,
    saved_base_filters: Option<ActiveFilters>,
    baseline_result: Option<TradeSearchResult>,
    baseline_searched_filters: Option<ActiveFilters>,
    baseline_median: Option<f64>,
    result_relaxed: bool,
    poeprices_estimate: Option<PoePricesEstimate>,
    poeprices_fetched: bool,
}

#[derive(Clone)]
struct OverlaySearchDispatch {
    filters: ActiveFilters,
    preset: Option<WhatIfPreset>,
    debounce_ms: u64,
    force: bool,
    allow_auto_relax: bool,
}

/// Returns `true` when the displayed overlay trade listings no longer match the
/// active trade search payload and no live, queued, or debounced search is
/// already scheduled for those filters.
fn is_overlay_filters_stale(
    item: &ParsedItem,
    game: Game,
    has_result: bool,
    in_progress: bool,
    searched_filters: Option<&ActiveFilters>,
    pending_filters: Option<&ActiveFilters>,
    cur_filters: &ActiveFilters,
) -> bool {
    if !has_result || in_progress || pending_filters == Some(cur_filters) {
        return false;
    }
    searched_filters.is_some_and(|sf| {
        sf != cur_filters
            && build_trade_search_payload(item, sf, game)
                != build_trade_search_payload(item, cur_filters, game)
    })
}

/// Resolves the browser Trade URL for the overlay: reuses the short query-ID
/// URL from `cur_res` only when `searched_filters` matches `cur_filters`,
/// otherwise embeds the current unsent/modified filters directly via `?q=...`.
fn resolve_overlay_trade_url(
    req: &OverlayRequest,
    cur_filters: &ActiveFilters,
    cur_res: Option<&TradeSearchResult>,
    searched_filters: Option<&ActiveFilters>,
) -> String {
    if let Some(res) = cur_res
        && searched_filters == Some(cur_filters)
    {
        return res.trade_url.clone();
    }
    let payload = build_trade_search_payload(&req.item, cur_filters, req.game);
    trade_query_browser_url(req.game, &req.league, &payload)
}

/// Non-reactive per-sequence cache store shared between `OverlayApp` and
/// `OverlayBody` so filter edits and search results persist across Back/Forward
/// history navigation without re-rendering `OverlayApp`.
#[derive(Clone, Default)]
struct OverlayCacheHandle(Rc<RefCell<HashMap<u64, OverlayItemCache>>>);

impl PartialEq for OverlayCacheHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl OverlayCacheHandle {
    fn get(&self, seq: u64) -> Option<OverlayItemCache> {
        self.0.borrow().get(&seq).cloned()
    }

    fn set(&self, seq: u64, cache: OverlayItemCache) {
        self.0.borrow_mut().insert(seq, cache);
    }

    fn retain_seqs(&self, valid_seqs: &[u64]) {
        self.0
            .borrow_mut()
            .retain(|seq, _| valid_seqs.contains(seq));
    }
}

/// Bounded in-session overlay history supporting Back/Forward navigation while
/// keeping `OverlayItemCache` updates out of the reactive history signal.
#[derive(Clone, Default)]
struct OverlayHistory {
    entries: Vec<OverlayRequest>,
    pos: usize,
}

impl OverlayHistory {
    fn with_initial(initial: Option<OverlayRequest>) -> Self {
        match initial {
            Some(req) => Self {
                entries: vec![req],
                pos: 0,
            },
            None => Self::default(),
        }
    }

    fn push(&mut self, req: OverlayRequest) {
        if !self.entries.is_empty() && self.pos + 1 < self.entries.len() {
            self.entries.truncate(self.pos + 1);
        }
        self.entries.push(req);
        if self.entries.len() > OVERLAY_HISTORY_LIMIT {
            let excess = self.entries.len() - OVERLAY_HISTORY_LIMIT;
            self.entries.drain(0..excess);
        }
        self.pos = self.entries.len().saturating_sub(1);
    }

    fn current(&self) -> Option<&OverlayRequest> {
        self.entries.get(self.pos)
    }

    fn active_seqs(&self) -> Vec<u64> {
        self.entries.iter().map(|e| e.seq).collect()
    }

    fn can_back(&self) -> bool {
        self.pos > 0
    }

    fn can_forward(&self) -> bool {
        self.pos + 1 < self.entries.len()
    }

    fn step_back(&mut self) -> Option<OverlayRequest> {
        if self.pos > 0 {
            self.pos -= 1;
            return self.entries.get(self.pos).cloned();
        }
        None
    }

    fn step_forward(&mut self) -> Option<OverlayRequest> {
        if self.pos + 1 < self.entries.len() {
            self.pos += 1;
            return self.entries.get(self.pos).cloned();
        }
        None
    }
}

/// Root Dioxus component rendered inside the pre-warmed floating overlay window.
#[allow(clippy::too_many_lines)]
#[component]
pub fn OverlayApp(props: OverlayAppProps) -> Element {
    let overlay_win = use_window();
    let bridge = props.bridge.clone();
    let initial_req = bridge.request_tx.borrow().clone();
    let mut history = use_signal(|| OverlayHistory::with_initial(initial_req));
    let mut history_swap = use_signal(OverlayHistorySwapState::default);
    let item_caches = use_hook(OverlayCacheHandle::default);
    let mut pinned = use_signal(|| false);
    let mut interacted = use_signal(|| false);
    let mut pointer_in_overlay = use_signal(|| false);
    let mut overlay_focused = use_signal(|| true);
    let mut submit_search_seq = use_signal(|| 0u64);
    let mut effective_width = use_signal(|| f64::from(OVERLAY_WIDTH));
    let drag_guard_until = use_hook(|| Rc::new(Cell::new(Option::<Instant>::None)));
    let user_dragged = use_hook(|| Rc::new(Cell::new(false)));
    let last_measured_h = use_hook(|| Rc::new(Cell::new(Option::<(u64, f64)>::None)));
    let measured_tx = use_hook(|| watch::channel(Option::<(u64, f64)>::None).0);
    let mut max_revealed_seq = use_signal(|| 0u64);
    let mut dismiss_seq = use_signal(|| 0u64);
    let mut reanchor_seq = use_signal(|| 0u64);
    let mut unlock_comp_seq = use_signal(|| 0u64);
    let mut reveal_task = use_signal(|| Option::<Task>::None);
    let mut leave_task = use_signal(|| Option::<Task>::None);

    use_effect(move || {
        let _ = dioxus::document::eval(crate::ui::primitives::SLIDING_INDICATORS_SCRIPT);
    });

    // Close this secondary overlay window itself whenever shutdown is signaled,
    // even if `main` exited before `new_window(...).await` was polled.
    let win_for_shutdown = overlay_win.clone();
    let shutdown_tx_sub = bridge.shutdown_tx.clone();
    use_future(move || {
        let mut rx = shutdown_tx_sub.subscribe();
        let win_sd = win_for_shutdown.clone();
        async move {
            if *rx.borrow() {
                close_overlay_window(Some(&win_sd));
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    close_overlay_window(Some(&win_sd));
                    return;
                }
            }
        }
    });

    // Position and reveal the overlay ONLY after `OverlayApp` has rendered a new
    // trigger (`req.seq > max_revealed_seq`), settling one layout frame while
    // hidden before `set_visible(true)` so zero post-reveal HWND jump occurs.
    let win_for_reveal = overlay_win.clone();
    let drag_guard_for_reveal = Rc::clone(&drag_guard_until);
    let user_dragged_for_reveal = Rc::clone(&user_dragged);
    let measured_for_reveal = Rc::clone(&last_measured_h);
    let measured_tx_for_reveal = measured_tx.clone();
    let capture_epoch_for_reveal = Arc::clone(&bridge.capture_epoch);
    let comp_for_reveal = bridge.comp_drawer.clone();
    use_effect(move || {
        let active_req = history.read().current().cloned();
        if let Some(req) = active_req {
            if req.seq > *max_revealed_seq.peek() {
                max_revealed_seq.set(req.seq);
                drag_guard_for_reveal.set(None);
                user_dragged_for_reveal.set(false);
                pointer_in_overlay.set(false);
                comp_for_reveal.hide();
                if let Some(prev) = reveal_task.write().take() {
                    prev.cancel();
                }
                if let Some(prev) = leave_task.write().take() {
                    prev.cancel();
                }
                if !should_reveal_overlay_request(
                    req.capture_epoch,
                    capture_epoch_for_reveal.load(Ordering::Acquire),
                ) {
                    let next_d = dismiss_seq.peek().wrapping_add(1);
                    dismiss_seq.set(next_d);
                    return;
                }
                let (x, y, phys_w, phys_h, monitor, scale, prev_scale) =
                    prepare_overlay_window(&win_for_reveal, &req);
                effective_width.set(effective_overlay_width_logical(phys_w, scale));
                overlay_focused.set(true);

                let win_show = win_for_reveal.clone();
                let drag_watch = Rc::clone(&drag_guard_for_reveal);
                let comp_watch = comp_for_reveal.clone();
                let measured_check = Rc::clone(&measured_for_reveal);
                let mut rx_m = measured_tx_for_reveal.subscribe();
                let capture_epoch_check = Arc::clone(&capture_epoch_for_reveal);
                let watch_seq = req.seq;
                let watch_epoch = req.capture_epoch;
                let placement = req.placement;
                let origin = req.cursor;
                let auto_dismiss = req.auto_dismiss_on_leave;

                let task = spawn(async move {
                    if measured_check.get().is_none_or(|(s, _)| s != watch_seq) {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(OVERLAY_PRE_REVEAL_WAIT_MS),
                            async {
                                loop {
                                    if rx_m.borrow().is_some_and(|(s, _)| s == watch_seq) {
                                        break;
                                    }
                                    if rx_m.changed().await.is_err() {
                                        break;
                                    }
                                }
                            },
                        )
                        .await;
                    }
                    if *max_revealed_seq.peek() != watch_seq {
                        return;
                    }
                    if !should_reveal_overlay_request(
                        watch_epoch,
                        capture_epoch_check.load(Ordering::Acquire),
                    ) {
                        let next_d = dismiss_seq.peek().wrapping_add(1);
                        dismiss_seq.set(next_d);
                        return;
                    }
                    let mut final_rect = (x, y, phys_w, phys_h);
                    if let Some((m_seq, content_h)) = measured_check.get()
                        && m_seq == watch_seq
                        && let Some(fitted) = compute_fitted_overlay_rect(
                            placement,
                            (x, y),
                            (phys_w, phys_h),
                            content_h,
                            monitor,
                            scale,
                        )
                    {
                        final_rect = fitted;
                    }
                    reveal_prepared_overlay_window(&win_show, final_rect, prev_scale, scale);

                    if auto_dismiss {
                        let win_poll = win_show.clone();
                        let drag_poll = Rc::clone(&drag_watch);
                        let comp_poll = comp_watch.clone();
                        let poll_task = spawn(async move {
                            tokio::time::sleep(Duration::from_millis(CURSOR_LEAVE_GRACE_MS)).await;
                            let cursor_tracker = CursorTracker::new();
                            let mut outside_strikes: u8 = 0;
                            loop {
                                if *max_revealed_seq.peek() != watch_seq
                                    || !win_poll.is_visible()
                                    || *pinned.peek()
                                    || *interacted.peek()
                                {
                                    break;
                                }
                                let in_drag =
                                    drag_poll.get().is_some_and(|until| Instant::now() < until);
                                let hovering_surface = *pointer_in_overlay.peek()
                                    || comp_poll.drawer_hovered.load(Ordering::Acquire)
                                    || comp_poll.locked.load(Ordering::Acquire);
                                if hovering_surface {
                                    // Hover-pause auto-dismiss without permanently locking the
                                    // unpinned overlay; moving away resumes dismissal cleanly.
                                    outside_strikes = 0;
                                } else if !in_drag
                                    && let Some(cur) = cursor_tracker.position()
                                    && let Ok(pos) = win_poll.outer_position()
                                {
                                    let sz = win_poll.inner_size();
                                    #[allow(clippy::cast_possible_wrap)]
                                    let rect = MonitorRect {
                                        x: pos.x,
                                        y: pos.y,
                                        width: sz.width as i32,
                                        height: sz.height as i32,
                                    };
                                    let cur_scale = win_poll.scale_factor().max(1.0);
                                    match evaluate_cursor_auto_dismiss(cur, origin, rect, cur_scale)
                                    {
                                        CursorDismissCheck::InsideOverlay
                                        | CursorDismissCheck::InSafeZone => {
                                            outside_strikes = 0;
                                        }
                                        CursorDismissCheck::Dismiss => {
                                            outside_strikes = outside_strikes.saturating_add(1);
                                            if outside_strikes >= 2 {
                                                pinned.set(false);
                                                drag_poll.set(None);
                                                comp_poll.hide();
                                                history_swap.write().on_new_open_or_dismiss();
                                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                                dismiss_seq.set(next_d);
                                                win_poll.set_visible(false);
                                                break;
                                            }
                                        }
                                    }
                                }
                                tokio::time::sleep(Duration::from_millis(CURSOR_POLL_MS)).await;
                            }
                        });
                        leave_task.set(Some(poll_task));
                    }
                });
                reveal_task.set(Some(task));
            }
        } else {
            if let Some(prev) = reveal_task.write().take() {
                prev.cancel();
            }
            comp_for_reveal.hide();
            let next_d = dismiss_seq.peek().wrapping_add(1);
            dismiss_seq.set(next_d);
            win_for_reveal.set_visible(false);
        }
    });

    // Track async Win32 header drag lifecycle & mixed-DPI scale changes via tao
    // window events: `drag_guard_until` is strictly time-bounded so it can never
    // stick permanently even when WebView2 consumes pointer events.
    let overlay_id = overlay_win.id();
    let win_for_wry = overlay_win.clone();
    let drag_guard_wry = Rc::clone(&drag_guard_until);
    let user_dragged_wry = Rc::clone(&user_dragged);
    let measured_for_wry = Rc::clone(&last_measured_h);
    let comp_for_wry = bridge.comp_drawer.clone();
    use_wry_event_handler(move |event, _| {
        if let Event::WindowEvent {
            window_id, event, ..
        } = event
            && *window_id == overlay_id
        {
            match event {
                WindowEvent::Moved(_) => {
                    if drag_guard_wry
                        .get()
                        .is_some_and(|until| Instant::now() < until)
                    {
                        drag_guard_wry.set(Some(Instant::now() + Duration::from_millis(700)));
                    } else if win_for_wry.is_visible()
                        && comp_for_wry.locked.load(Ordering::Acquire)
                    {
                        let next_r = reanchor_seq.peek().wrapping_add(1);
                        reanchor_seq.set(next_r);
                    }
                }
                WindowEvent::Resized(new_size) if win_for_wry.is_visible() => {
                    let scale = win_for_wry.scale_factor().max(1.0);
                    let logical_w = effective_overlay_width_logical(new_size.width, scale);
                    if (logical_w - *effective_width.peek()).abs() > 0.5 {
                        effective_width.set(logical_w);
                    }
                    if comp_for_wry.locked.load(Ordering::Acquire) {
                        let next_r = reanchor_seq.peek().wrapping_add(1);
                        reanchor_seq.set(next_r);
                    }
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. }
                    if drag_guard_wry
                        .get()
                        .is_none_or(|until| Instant::now() >= until)
                        && win_for_wry.is_visible() =>
                {
                    if let Some(req) = history.peek().current().cloned() {
                        let next_scale = scale_factor.max(1.0);
                        let (x, y, w, h) = if user_dragged_wry.get() {
                            // Preserve the user's dragged monitor and position; rescale dimensions only.
                            let cur_pos = win_for_wry.outer_position().unwrap_or_default();
                            let (monitor, _) = win_for_wry.current_monitor().map_or_else(
                                || resolve_monitor_for_point(&win_for_wry, (cur_pos.x, cur_pos.y)),
                                |m| (monitor_handle_to_rect(&m), m.scale_factor().max(1.0)),
                            );
                            let logical_w = *effective_width.peek();
                            let logical_h = measured_for_wry
                                .get()
                                .filter(|(m_seq, _)| *m_seq == req.seq)
                                .map_or_else(
                                    || {
                                        let hints = height_hints_for_request(
                                            req.game,
                                            &req.item,
                                            req.matched.as_ref(),
                                            req.price_index.as_deref(),
                                            &req.danger_tags,
                                        );
                                        f64::from(if is_compact_overlay_width(logical_w) {
                                            crate::hotkey::estimate_overlay_height(&req.item, hints)
                                        } else {
                                            crate::hotkey::estimate_side_panel_height(
                                                &req.item, hints,
                                            )
                                        })
                                    },
                                    |(_, h)| h,
                                );
                            compute_dragged_rescale_rect(
                                req.placement,
                                (cur_pos.x, cur_pos.y),
                                logical_w,
                                logical_h,
                                monitor,
                                next_scale,
                            )
                        } else {
                            let hints = height_hints_for_request(
                                req.game,
                                &req.item,
                                req.matched.as_ref(),
                                req.price_index.as_deref(),
                                &req.danger_tags,
                            );
                            let (monitor, _) = resolve_monitor_for_point(&win_for_wry, req.cursor);
                            let (mut rx, mut ry, mut rw, mut rh) = compute_overlay_rect(
                                req.placement,
                                req.cursor,
                                monitor,
                                next_scale,
                                &req.item,
                                hints,
                            );
                            if let Some((m_seq, content_h)) = measured_for_wry.get()
                                && m_seq == req.seq
                                && let Some((fx, fy, fw, fh)) = compute_fitted_overlay_rect(
                                    req.placement,
                                    (rx, ry),
                                    (rw, rh),
                                    content_h,
                                    monitor,
                                    next_scale,
                                )
                            {
                                (rx, ry, rw, rh) = (fx, fy, fw, fh);
                            }
                            (rx, ry, rw, rh)
                        };
                        win_for_wry.set_outer_position(PhysicalPosition::new(x, y));
                        win_for_wry.set_inner_size(PhysicalSize::new(w, h));
                        effective_width.set(effective_overlay_width_logical(w, next_scale));
                        if comp_for_wry.locked.load(Ordering::Acquire) {
                            let next_r = reanchor_seq.peek().wrapping_add(1);
                            reanchor_seq.set(next_r);
                        }
                    }
                }
                _ => {}
            }
        }
    });

    // Subscribe to incoming OverlayRequests pushed from the main window.
    let rx_sub_tx = bridge.request_tx.clone();
    let caches_for_sub = item_caches.clone();
    let comp_for_sub = bridge.comp_drawer.clone();
    use_future(move || {
        let mut rx_sub = rx_sub_tx.subscribe();
        let caches_sub = caches_for_sub.clone();
        let comp_sub = comp_for_sub.clone();
        async move {
            while rx_sub.changed().await.is_ok() {
                if let Some(latest) = rx_sub.borrow().clone() {
                    comp_sub.hide();
                    history_swap.write().on_new_open_or_dismiss();
                    interacted.set(false);
                    pointer_in_overlay.set(false);
                    let valid_seqs = {
                        let mut hist = history.write();
                        hist.push(latest);
                        hist.active_seqs()
                    };
                    caches_sub.retain_seqs(&valid_seqs);
                }
            }
        }
    });

    // Subscribe to Escape / external-blur dismissals forwarded from the paired comparison drawer.
    let win_for_comp_esc = overlay_win.clone();
    let drag_guard_for_comp_esc = Rc::clone(&drag_guard_until);
    let comp_for_esc = bridge.comp_drawer.clone();
    use_future(move || {
        let mut rx_esc = comp_for_esc.dismiss_escape_tx.subscribe();
        let win_esc = win_for_comp_esc.clone();
        let drag_esc = Rc::clone(&drag_guard_for_comp_esc);
        let comp_esc = comp_for_esc.clone();
        async move {
            while rx_esc.changed().await.is_ok() {
                if comp_esc.locked.load(Ordering::Acquire) {
                    let next_u = unlock_comp_seq.peek().wrapping_add(1);
                    unlock_comp_seq.set(next_u);
                    comp_esc.hide();
                    if win_esc.is_visible() {
                        win_esc.set_focus();
                    }
                    continue;
                }
                pinned.set(false);
                drag_esc.set(None);
                comp_esc.hide();
                history_swap.write().on_new_open_or_dismiss();
                let next_d = dismiss_seq.peek().wrapping_add(1);
                dismiss_seq.set(next_d);
                win_esc.set_visible(false);
            }
        }
    });

    let win_for_comp_blur = overlay_win.clone();
    let drag_guard_for_comp_blur = Rc::clone(&drag_guard_until);
    let comp_for_blur = bridge.comp_drawer.clone();
    use_future(move || {
        let mut rx_blur = comp_for_blur.dismiss_blur_tx.subscribe();
        let win_blur = win_for_comp_blur.clone();
        let drag_blur = Rc::clone(&drag_guard_for_comp_blur);
        let comp_blur = comp_for_blur.clone();
        async move {
            while rx_blur.changed().await.is_ok() {
                let in_drag = drag_blur.get().is_some_and(|until| Instant::now() < until);
                if !*pinned.peek()
                    && !in_drag
                    && !comp_blur.overlay_focused.load(Ordering::Acquire)
                    && !comp_blur.drawer_focused.load(Ordering::Acquire)
                {
                    pinned.set(false);
                    drag_blur.set(None);
                    comp_blur.hide();
                    history_swap.write().on_new_open_or_dismiss();
                    let next_d = dismiss_seq.peek().wrapping_add(1);
                    dismiss_seq.set(next_d);
                    win_blur.set_visible(false);
                }
            }
        }
    });

    // Subscribe to live StatIndex updates so an already-open overlay unlocks mod
    // filters and upgrades to smart mod filtering the moment the catalog loads.
    let mut live_stat_indexes = use_signal(|| bridge.stat_index_tx.borrow().clone());
    let stat_sub_tx = bridge.stat_index_tx.clone();
    use_future(move || {
        let mut rx_stat = stat_sub_tx.subscribe();
        async move {
            while rx_stat.changed().await.is_ok() {
                live_stat_indexes.set(rx_stat.borrow().clone());
            }
        }
    });

    // Subscribe to live PriceIndex updates so an already-open overlay receives
    // freshly warmed or SSE-refreshed prices and divine rates immediately.
    let mut live_price_indexes = use_signal(|| bridge.price_index_tx.borrow().clone());
    let price_sub_tx = bridge.price_index_tx.clone();
    use_future(move || {
        let mut rx_price = price_sub_tx.subscribe();
        async move {
            while rx_price.changed().await.is_ok() {
                live_price_indexes.set(rx_price.borrow().clone());
            }
        }
    });

    // Blur-to-dismiss, hover-pause, Alt+Left/Right history nav, post-drag focus
    // restoration, and global Escape dismissal driven from WebView DOM events.
    let win_for_events = overlay_win.clone();
    let req_tx_for_blur = bridge.request_tx.clone();
    let drag_guard_for_blur = Rc::clone(&drag_guard_until);
    let measured_for_events = Rc::clone(&last_measured_h);
    let measured_tx_for_events = measured_tx;
    let comp_for_events = bridge.comp_drawer.clone();
    let blur_seq = use_hook(|| Rc::new(Cell::new(0u64)));
    use_future(move || {
        let win_ev = win_for_events.clone();
        let req_tx_ev = req_tx_for_blur.clone();
        let drag_guard_ev = Rc::clone(&drag_guard_for_blur);
        let measured_ev = Rc::clone(&measured_for_events);
        let measured_tx_ev = measured_tx_for_events.clone();
        let comp_ev = comp_for_events.clone();
        let blur_seq_ev = Rc::clone(&blur_seq);
        async move {
            let mut eval = dioxus::document::eval(
                r#"
                let interactedSeq = null;
                let headerDragArmed = false;
                const currentSeq = () => {
                    const root = document.querySelector("[data-ov-seq]");
                    return root ? root.getAttribute("data-ov-seq") : null;
                };
                const markInteract = () => {
                    const seq = currentSeq();
                    if (seq && seq === interactedSeq) return;
                    interactedSeq = seq;
                    dioxus.send("interact");
                };
                document.documentElement.addEventListener("pointerenter", () => {
                    dioxus.send("pointer_enter");
                });
                document.documentElement.addEventListener("pointerleave", () => {
                    dioxus.send("pointer_leave");
                });
                window.addEventListener("mousedown", (e) => {
                    if (
                        e.button === 0 &&
                        e.target &&
                        e.target.closest &&
                        e.target.closest('[data-ov-part="header"]')
                    ) {
                        headerDragArmed = true;
                    }
                    markInteract();
                }, true);
                window.addEventListener("wheel", markInteract, { capture: true, passive: true });
                window.addEventListener("focus", () => dioxus.send("focus"));
                window.addEventListener("blur", () => dioxus.send("blur"));
                window.addEventListener("pointerup", () => {
                    if (headerDragArmed) {
                        headerDragArmed = false;
                        dioxus.send("pointerup");
                    }
                });
                window.addEventListener("keydown", (e) => {
                    const active = document.activeElement;
                    const inField = active && (
                        active.tagName === "INPUT" ||
                        active.tagName === "TEXTAREA" ||
                        active.tagName === "SELECT"
                    );
                    if (e.key === "Escape") {
                        if (inField) {
                            // Let ModNumericWell's own Escape handler revert dirty drafts without blurring;
                            // when the field is already clean, let Escape dismiss the overlay.
                            if (active.hasAttribute && active.hasAttribute("data-esc-revert")) {
                                if (active.getAttribute("data-esc-dirty") === "true") {
                                    return;
                                }
                                e.preventDefault();
                                e.stopPropagation();
                                dioxus.send("escape");
                                return;
                            }
                            e.preventDefault();
                            e.stopPropagation();
                            dioxus.send("escape");
                            return;
                        }
                        e.preventDefault();
                        e.stopPropagation();
                        dioxus.send("escape");
                        return;
                    }
                    if (e.ctrlKey && e.key === "Enter") {
                        e.preventDefault();
                        e.stopPropagation();
                        markInteract();
                        dioxus.send("submit_search");
                        return;
                    }
                    if (!inField && e.altKey && e.key === "ArrowLeft") {
                        e.preventDefault();
                        e.stopPropagation();
                        dioxus.send("history_back");
                        return;
                    }
                    if (!inField && e.altKey && e.key === "ArrowRight") {
                        e.preventDefault();
                        e.stopPropagation();
                        dioxus.send("history_forward");
                        return;
                    }
                    if (e.key === "Control" || e.key === "Alt" || e.key === "Shift" || e.key === "Meta") {
                        return;
                    }
                    markInteract();
                }, true);

                const observeTargets = new Set();
                let lastSeq = null;
                let lastSentH = "";
                let rafPending = false;
                let cachedBodyEl = null;
                let cachedBodyClass = "";
                let cachedBodyPadY = 0;
                let cachedRootEl = null;
                let cachedRootClass = "";
                let cachedBorderY = 0;
                let watchedRoot = null;
                let watchedShell = null;
                const measureAndSend = () => {
                    rafPending = false;
                    const root = document.querySelector("[data-ov-seq]");
                    if (!root) return;
                    const seq = root.getAttribute("data-ov-seq");
                    if (seq !== lastSeq) {
                        lastSeq = seq;
                        lastSentH = "";
                        cachedBodyEl = null;
                        cachedBodyClass = "";
                        cachedRootEl = null;
                        cachedRootClass = "";
                    }
                    const header = root.querySelector('[data-ov-part="header"]');
                    const glance = root.querySelector('[data-ov-part="glance"]');
                    const body = root.querySelector('[data-ov-part="body"]');
                    const inner = root.querySelector('[data-ov-part="body-inner"]');
                    if (!header || !glance) return;
                    let bodyH = 0;
                    if (body && inner) {
                        if (body !== cachedBodyEl || body.className !== cachedBodyClass) {
                            const cs = getComputedStyle(body);
                            cachedBodyPadY =
                                (parseFloat(cs.paddingTop) || 0) +
                                (parseFloat(cs.paddingBottom) || 0);
                            cachedBodyEl = body;
                            cachedBodyClass = body.className;
                        }
                        bodyH = inner.getBoundingClientRect().height + cachedBodyPadY;
                    }
                    if (root !== cachedRootEl || root.className !== cachedRootClass) {
                        const rcs = getComputedStyle(root);
                        cachedBorderY =
                            (parseFloat(rcs.borderTopWidth) || 0) +
                            (parseFloat(rcs.borderBottomWidth) || 0);
                        cachedRootEl = root;
                        cachedRootClass = root.className;
                    }
                    const edge = root.querySelector('[data-ov-part="rarity-edge"]');
                    const total =
                        (edge ? edge.getBoundingClientRect().height : 0) +
                        header.getBoundingClientRect().height +
                        glance.getBoundingClientRect().height +
                        bodyH +
                        cachedBorderY;
                    const formatted = total.toFixed(2);
                    if (total > 0 && formatted !== lastSentH && seq) {
                        lastSentH = formatted;
                        dioxus.send("resize:" + seq + ":" + formatted);
                    }
                };
                const scheduleMeasure = () => {
                    if (!rafPending) {
                        rafPending = true;
                        requestAnimationFrame(measureAndSend);
                    }
                };
                const ro = new ResizeObserver(scheduleMeasure);
                const rootMo = new MutationObserver(() => syncObserved());
                const shellMo = new MutationObserver(() => syncObserved());
                const syncObserved = () => {
                    const root = document.querySelector("[data-ov-seq]");
                    if (root !== watchedRoot) {
                        rootMo.disconnect();
                        watchedRoot = root;
                        if (root) {
                            rootMo.observe(root, {
                                childList: true,
                                subtree: false,
                                attributes: true,
                                attributeFilter: ["data-ov-seq"],
                            });
                        }
                    }
                    const shell = root
                        ? (root.querySelector('[data-ov-part="main"]') || root.querySelector('[data-ov-part="shell"]'))
                        : null;
                    if (shell !== watchedShell) {
                        shellMo.disconnect();
                        watchedShell = shell;
                        if (shell) {
                            shellMo.observe(shell, { childList: true, subtree: false });
                        }
                    }
                    const seq = root ? root.getAttribute("data-ov-seq") : null;
                    const isNewSeq = seq !== lastSeq;
                    let changed = isNewSeq;
                    const next = new Set(
                        root
                            ? root.querySelectorAll(
                                  '[data-ov-part="header"], [data-ov-part="glance"], [data-ov-part="body-inner"]'
                              )
                            : []
                    );
                    for (const el of observeTargets) {
                        if (!next.has(el)) {
                            ro.unobserve(el);
                            observeTargets.delete(el);
                            changed = true;
                        }
                    }
                    for (const el of next) {
                        if (!observeTargets.has(el)) {
                            ro.observe(el);
                            observeTargets.add(el);
                            changed = true;
                        }
                    }
                    if (isNewSeq && seq) {
                        cachedBodyEl = null;
                        cachedRootEl = null;
                        setTimeout(measureAndSend, 0);
                    }
                    if (changed) {
                        cachedBodyEl = null;
                        cachedRootEl = null;
                        scheduleMeasure();
                    }
                };
                const mountHost = document.getElementById("main") || document.body;
                new MutationObserver(syncObserved).observe(mountHost, {
                    childList: true,
                    subtree: false,
                });
                window.addEventListener("focus", scheduleMeasure);
                syncObserved();
                await new Promise(() => {});
                "#,
            );
            while let Ok(kind) = eval.recv::<String>().await {
                if let Some(rest) = kind.strip_prefix("resize:") {
                    if let Some((raw_seq, raw_h)) = rest.split_once(':')
                        && let Ok(msg_seq) = raw_seq.parse::<u64>()
                        && let Ok(content_h) = raw_h.parse::<f64>()
                        && let Some((active_seq, placement, cursor)) = history
                            .peek()
                            .current()
                            .map(|r| (r.seq, r.placement, r.cursor))
                        && msg_seq == active_seq
                    {
                        measured_ev.set(Some((msg_seq, content_h)));
                        let _ = measured_tx_ev.send(Some((msg_seq, content_h)));
                        let in_drag = drag_guard_ev
                            .get()
                            .is_some_and(|until| Instant::now() < until);
                        if !in_drag
                            && win_ev.is_visible()
                            && fit_overlay_window_height(&win_ev, placement, content_h, cursor)
                            && comp_ev.locked.load(Ordering::Acquire)
                        {
                            let next_r = reanchor_seq.peek().wrapping_add(1);
                            reanchor_seq.set(next_r);
                        }
                    }
                    continue;
                }
                match kind.as_str() {
                    "pointer_enter" => {
                        pointer_in_overlay.set(true);
                    }
                    "pointer_leave" => {
                        pointer_in_overlay.set(false);
                    }
                    "focus" => {
                        overlay_focused.set(true);
                        comp_ev.overlay_focused.store(true, Ordering::Release);
                        blur_seq_ev.set(blur_seq_ev.get().wrapping_add(1));
                    }
                    "submit_search" => {
                        if !*interacted.peek() {
                            interacted.set(true);
                        }
                        let next_s = submit_search_seq.peek().wrapping_add(1);
                        submit_search_seq.set(next_s);
                    }
                    "interact" => {
                        if !*interacted.peek() {
                            interacted.set(true);
                        }
                    }
                    "history_back" => {
                        if let Some(next_req) = history.write().step_back() {
                            history_swap.write().on_history_step(next_req.seq);
                            comp_ev.hide();
                            interacted.set(true);
                        }
                    }
                    "history_forward" => {
                        if let Some(next_req) = history.write().step_forward() {
                            history_swap.write().on_history_step(next_req.seq);
                            comp_ev.hide();
                            interacted.set(true);
                        }
                    }
                    "escape" => {
                        if comp_ev.locked.load(Ordering::Acquire) {
                            let next_u = unlock_comp_seq.peek().wrapping_add(1);
                            unlock_comp_seq.set(next_u);
                            comp_ev.hide();
                            continue;
                        }
                        pinned.set(false);
                        drag_guard_ev.set(None);
                        comp_ev.hide();
                        history_swap.write().on_new_open_or_dismiss();
                        let next_d = dismiss_seq.peek().wrapping_add(1);
                        dismiss_seq.set(next_d);
                        win_ev.set_visible(false);
                    }
                    "pointerup" => {
                        if drag_guard_ev
                            .get()
                            .is_some_and(|until| Instant::now() < until)
                        {
                            drag_guard_ev.set(Some(
                                Instant::now() + Duration::from_millis(DRAG_BLUR_GUARD_MS),
                            ));
                            win_ev.set_focus();
                            // Replay any DOM resize that arrived while the drag guard was active.
                            let win_replay = win_ev.clone();
                            let drag_replay = Rc::clone(&drag_guard_ev);
                            let measured_replay = Rc::clone(&measured_ev);
                            spawn(async move {
                                tokio::time::sleep(Duration::from_millis(DRAG_BLUR_GUARD_MS + 15))
                                    .await;
                                let still_dragging = drag_replay
                                    .get()
                                    .is_some_and(|until| Instant::now() < until);
                                if !still_dragging
                                    && win_replay.is_visible()
                                    && let Some((active_seq, placement, cursor)) = history
                                        .peek()
                                        .current()
                                        .map(|r| (r.seq, r.placement, r.cursor))
                                    && let Some((m_seq, content_h)) = measured_replay.get()
                                    && m_seq == active_seq
                                {
                                    fit_overlay_window_height(
                                        &win_replay,
                                        placement,
                                        content_h,
                                        cursor,
                                    );
                                }
                            });
                        }
                    }
                    "blur" => {
                        overlay_focused.set(false);
                        comp_ev.overlay_focused.store(false, Ordering::Release);
                        let b_seq = blur_seq_ev.get().wrapping_add(1);
                        blur_seq_ev.set(b_seq);
                        let win_blur = win_ev.clone();
                        let req_tx_blur = req_tx_ev.clone();
                        let drag_blur = Rc::clone(&drag_guard_ev);
                        let comp_blur = comp_ev.clone();
                        let blur_seq_check = Rc::clone(&blur_seq_ev);
                        spawn(async move {
                            tokio::time::sleep(Duration::from_millis(COMP_BLUR_HANDSHAKE_MS)).await;
                            if blur_seq_check.get() != b_seq {
                                return;
                            }
                            if comp_blur.overlay_focused.load(Ordering::Acquire)
                                || comp_blur.drawer_focused.load(Ordering::Acquire)
                            {
                                return;
                            }
                            let grace = Duration::from_millis(FOCUS_GRACE_MS);
                            let elapsed = req_tx_blur
                                .borrow()
                                .as_ref()
                                .map_or(grace + Duration::from_secs(1), |r| r.opened_at.elapsed());
                            let in_drag =
                                drag_blur.get().is_some_and(|until| Instant::now() < until);
                            if !*pinned.peek() && elapsed > grace && !in_drag {
                                pinned.set(false);
                                drag_blur.set(None);
                                comp_blur.hide();
                                history_swap.write().on_new_open_or_dismiss();
                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                dismiss_seq.set(next_d);
                                win_blur.set_visible(false);
                            }
                        });
                    }
                    _ => {}
                }
            }
        }
    });

    let (mut req, can_back, can_forward) = {
        let hist_ref = history.read();
        let Some(cur) = hist_ref.current().cloned() else {
            return rsx! {
                div { class: "h-dvh-screen w-screen bg-canvas" }
            };
        };
        (cur, hist_ref.can_back(), hist_ref.can_forward())
    };

    let overlay_active = overlay_win.is_visible() || req.seq > *max_revealed_seq.peek();
    if overlay_active && req.stat_index.is_empty() {
        let live_map = live_stat_indexes();
        if let Some(live_idx) = live_map.get(&req.game).cloned()
            && !live_idx.is_empty()
        {
            req.stat_index = PtrEqArc::new(live_idx);
        }
    }
    if overlay_active && !req.league.is_empty() {
        let live_pi_map = live_price_indexes();
        if let Some(live_pi) = live_pi_map.get(&(req.game, req.league.clone())).cloned() {
            let needs_update = req
                .price_index
                .as_ref()
                .is_none_or(|cur| !Arc::ptr_eq(&cur.0, &live_pi));
            if needs_update {
                req.matched = live_pi.lookup(&req.item).cloned();
                req.price_index = Some(PtrEqArc::new(live_pi));
            }
        }
    }
    let entry_id = req.entry_id;
    let game = req.game;
    let active_seq = req.seq;
    let frame_rarity = rarity_slug(&req.item);
    let frame_cls =
        "overlay-frame flex h-dvh-screen w-screen flex-col overflow-hidden text-body select-none";

    rsx! {
        div {
            class: "{frame_cls}",
            "data-ov-seq": "{active_seq}",
            "data-rarity": "{frame_rarity}",
            "data-focused": overlay_focused().to_string(),
            tabindex: "-1",
            // Center-out 2px rarity edge draw on every fresh trigger / history swap while
            // keeping root `.overlay-frame` stationary (zero DWM shadow peel).
            for seq in [active_seq] {
                div {
                    key: "ov-rarity-edge-{seq}",
                    class: "overlay-rarity-edge",
                    "data-ov-part": "rarity-edge",
                    "data-rarity": "{frame_rarity}",
                    "aria-hidden": "true",
                }
            }
            // Single-element iterator forces Dioxus's keyed fragment reconciler to
            // remount `OverlayBody` cleanly on every new `req.seq`.
            for r in [req] {
                {
                    let win_for_drag = overlay_win.clone();
                    let drag_guard_for_drag = Rc::clone(&drag_guard_until);
                    let user_dragged_for_drag = Rc::clone(&user_dragged);
                    let drag_guard_for_close = Rc::clone(&drag_guard_until);
                    let drag_guard_for_open = Rc::clone(&drag_guard_until);
                    let drag_guard_for_hook = Rc::clone(&drag_guard_until);
                    let drag_guard_for_corrupt = Rc::clone(&drag_guard_until);
                    let drag_guard_for_settings = Rc::clone(&drag_guard_until);
                    let win_for_close = overlay_win.clone();
                    let win_for_open = overlay_win.clone();
                    let win_for_hook = overlay_win.clone();
                    let win_for_corrupt = overlay_win.clone();
                    let win_for_settings = overlay_win.clone();
                    let action_tx_open = bridge.action_tx.clone();
                    let action_tx_hook = bridge.action_tx.clone();
                    let action_tx_corrupt = bridge.action_tx.clone();
                    let action_tx_settings = bridge.action_tx.clone();
                    let action_tx_retry_cat = bridge.action_tx.clone();
                    let action_tx_med = bridge.action_tx.clone();
                    let comp_for_body = bridge.comp_drawer.clone();
                    let comp_for_back = bridge.comp_drawer.clone();
                    let comp_for_fwd = bridge.comp_drawer.clone();
                    let comp_for_drag = bridge.comp_drawer.clone();
                    let comp_for_close = bridge.comp_drawer.clone();
                    let comp_for_open = bridge.comp_drawer.clone();
                    let comp_for_hook = bridge.comp_drawer.clone();
                    let comp_for_corrupt = bridge.comp_drawer.clone();
                    let comp_for_settings = bridge.comp_drawer.clone();
                    let reveal_allowed = overlay_win.is_visible()
                        || (r.seq > *max_revealed_seq.peek()
                            && should_reveal_overlay_request(
                                r.capture_epoch,
                                bridge.capture_epoch.load(Ordering::Acquire),
                            ));
                    let history_swap_key = history_swap().swap_key_for(r.seq);
                    rsx! {
                        OverlayBody {
                            key: "ov-{r.seq}",
                            req: r,
                            caches: item_caches.clone(),
                            comp_drawer: comp_for_body,
                            dismiss_seq: dismiss_seq(),
                            submit_search_seq: submit_search_seq(),
                            reanchor_seq: reanchor_seq(),
                            unlock_comp_seq: unlock_comp_seq(),
                            effective_width: effective_width(),
                            reveal_allowed,
                            history_swap_key,
                            pinned: pinned(),
                            can_back,
                            can_forward,
                            on_back: move |()| {
                                if let Some(next_req) = history.write().step_back() {
                                    history_swap.write().on_history_step(next_req.seq);
                                    comp_for_back.hide();
                                    interacted.set(true);
                                }
                            },
                            on_forward: move |()| {
                                if let Some(next_req) = history.write().step_forward() {
                                    history_swap.write().on_history_step(next_req.seq);
                                    comp_for_fwd.hide();
                                    interacted.set(true);
                                }
                            },
                            on_drag: move |()| {
                                // Dragging the overlay header auto-pins it and preserves its
                                // user-chosen monitor/position across DPI scale changes.
                                pinned.set(true);
                                interacted.set(true);
                                user_dragged_for_drag.set(true);
                                comp_for_drag.hide();
                                let next_u = unlock_comp_seq.peek().wrapping_add(1);
                                unlock_comp_seq.set(next_u);
                                drag_guard_for_drag.set(Some(Instant::now() + Duration::from_millis(1_500)));
                                win_for_drag.drag();
                            },
                            on_toggle_pin: move |()| pinned.toggle(),
                            on_close: move |()| {
                                pinned.set(false);
                                drag_guard_for_close.set(None);
                                comp_for_close.hide();
                                history_swap.write().on_new_open_or_dismiss();
                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                dismiss_seq.set(next_d);
                                win_for_close.set_visible(false);
                            },
                            on_open_app: move |(open_market_tab, handoff): (bool, Box<OverlayHandoffSnapshot>)| {
                                pinned.set(false);
                                drag_guard_for_open.set(None);
                                comp_for_open.hide();
                                history_swap.write().on_new_open_or_dismiss();
                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                dismiss_seq.set(next_d);
                                let _ = action_tx_open.send(OverlayAction::OpenInWorkbench {
                                    entry_id,
                                    game,
                                    open_market_tab,
                                    handoff,
                                });
                                win_for_open.set_visible(false);
                            },
                            on_open_hook: move |target: MarketNavTarget| {
                                pinned.set(false);
                                drag_guard_for_hook.set(None);
                                comp_for_hook.hide();
                                history_swap.write().on_new_open_or_dismiss();
                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                dismiss_seq.set(next_d);
                                let _ = action_tx_hook.send(OverlayAction::OpenProfitHook { target, game });
                                win_for_hook.set_visible(false);
                            },
                            on_open_poe2_corruption: move |prefill: Poe2CorruptionPrefill| {
                                pinned.set(false);
                                drag_guard_for_corrupt.set(None);
                                comp_for_corrupt.hide();
                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                dismiss_seq.set(next_d);
                                let _ = action_tx_corrupt
                                    .send(OverlayAction::OpenPoe2Corruption { prefill, game });
                                win_for_corrupt.set_visible(false);
                            },
                            on_open_settings: move |()| {
                                pinned.set(false);
                                drag_guard_for_settings.set(None);
                                comp_for_settings.hide();
                                history_swap.write().on_new_open_or_dismiss();
                                let next_d = dismiss_seq.peek().wrapping_add(1);
                                dismiss_seq.set(next_d);
                                let _ = action_tx_settings.send(OverlayAction::OpenSettings);
                                win_for_settings.set_visible(false);
                            },
                            on_retry_catalog: move |()| {
                                let _ = action_tx_retry_cat.send(OverlayAction::RetryCatalog { game });
                            },
                            on_live_median: move |(median_base, base_unit): (Option<f64>, String)| {
                                if let Some(id) = entry_id {
                                    let _ = action_tx_med.send(OverlayAction::LiveMedianUpdated {
                                        entry_id: id,
                                        median_base,
                                        base_unit,
                                    });
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
#[component]
fn OverlayBody(
    req: OverlayRequest,
    caches: OverlayCacheHandle,
    comp_drawer: CompDrawerBridge,
    dismiss_seq: u64,
    submit_search_seq: u64,
    reanchor_seq: u64,
    unlock_comp_seq: u64,
    effective_width: f64,
    reveal_allowed: bool,
    history_swap_key: Option<u64>,
    pinned: bool,
    can_back: bool,
    can_forward: bool,
    on_back: EventHandler<()>,
    on_forward: EventHandler<()>,
    on_drag: EventHandler<()>,
    on_toggle_pin: EventHandler<()>,
    on_close: EventHandler<()>,
    on_open_app: EventHandler<(bool, Box<OverlayHandoffSnapshot>)>,
    on_open_hook: EventHandler<MarketNavTarget>,
    on_open_poe2_corruption: EventHandler<Poe2CorruptionPrefill>,
    on_open_settings: EventHandler<()>,
    on_retry_catalog: EventHandler<()>,
    on_live_median: EventHandler<(Option<f64>, String)>,
) -> Element {
    let ov_win = use_window();
    let matched = req.matched.as_ref();
    let price_resp = req.price_index.as_deref().map(PriceIndexLookup::response);
    let base_unit = price_resp.map_or_else(
        || match req.game {
            Game::Poe1 => "c".to_owned(),
            Game::Poe2 => "ex".to_owned(),
        },
        |i| i.base_unit.clone(),
    );
    let mut base_unit_sig = use_signal(|| base_unit.clone());
    if *base_unit_sig.peek() != base_unit {
        base_unit_sig.set(base_unit.clone());
    }
    let divine_rate = price_resp.and_then(|i| i.divine_rate);

    let mut loaded_seq = use_signal(|| req.seq);
    let mut last_dismiss_seq = use_signal(|| dismiss_seq);
    let mut last_submit_seq = use_signal(|| submit_search_seq);
    let mut last_reanchor_seq = use_signal(|| reanchor_seq);
    let mut last_unlock_comp_seq = use_signal(|| unlock_comp_seq);
    let mut effective_width_sig = use_signal(|| effective_width);
    if (*effective_width_sig.peek() - effective_width).abs() > 0.5 {
        effective_width_sig.set(effective_width);
    }
    let mut req_sig = use_signal(|| req.clone());
    let initial_cache = use_hook(|| caches.get(req.seq));
    let initial_catalog_loaded = !req.stat_index.is_empty();
    let cache_usable = initial_cache
        .as_ref()
        .is_some_and(|c| c.catalog_loaded || !initial_catalog_loaded);
    let mut had_stats = use_signal(|| initial_catalog_loaded);
    let initial_filters = if cache_usable && let Some(c) = initial_cache.as_ref() {
        c.filters.clone()
    } else {
        let mut built = build_overlay_smart_filters(&req);
        if let Some(prev) = initial_cache.as_ref() {
            let prev_base = prev.saved_base_filters.as_ref().unwrap_or(&prev.filters);
            built.rarity = prev_base.rarity;
            built.status = prev_base.status;
            built.price_currency.clone_from(&prev_base.price_currency);
            preserve_unid_unique_edits(&req.item, prev_base, &mut built);
        }
        built
    };
    let initial_query_changed = !cache_usable
        && initial_cache.as_ref().is_some_and(|prev| {
            build_trade_search_payload(&req.item, &initial_filters, req.game)
                != build_trade_search_payload(&req.item, &prev.filters, req.game)
        });
    let (init_res, init_sf, init_base_med) =
        restore_cache_results(initial_cache.as_ref(), cache_usable, initial_query_changed);
    let mut filters = use_signal(move || initial_filters);
    let mut search_result = use_signal(move || init_res);
    let mut searched_filters = use_signal(move || init_sf);
    let mut active_preset = use_signal(|| {
        if cache_usable {
            initial_cache.as_ref().and_then(|c| c.active_preset)
        } else {
            None
        }
    });
    let mut iron_rune_tier = use_signal(|| {
        if cache_usable {
            initial_cache
                .as_ref()
                .map_or(IronRuneTier::default(), |c| c.iron_rune_tier)
        } else {
            IronRuneTier::default()
        }
    });
    let mut result_preset = use_signal(|| {
        if cache_usable {
            initial_cache.as_ref().and_then(|c| c.result_preset)
        } else {
            None
        }
    });
    let mut saved_base_filters = use_signal(|| {
        if cache_usable {
            initial_cache
                .as_ref()
                .and_then(|c| c.saved_base_filters.clone())
        } else {
            None
        }
    });
    let mut baseline_result = use_signal(|| {
        if cache_usable {
            initial_cache
                .as_ref()
                .and_then(|c| c.baseline_result.clone())
        } else {
            None
        }
    });
    let mut baseline_searched_filters = use_signal(|| {
        if cache_usable {
            initial_cache
                .as_ref()
                .and_then(|c| c.baseline_searched_filters.clone())
        } else {
            None
        }
    });
    let mut baseline_median = use_signal(move || init_base_med);
    let mut result_relaxed =
        use_signal(|| cache_usable && initial_cache.as_ref().is_some_and(|c| c.result_relaxed));
    let mut poeprices_estimate = use_signal(|| {
        initial_cache
            .as_ref()
            .and_then(|c| c.poeprices_estimate.clone())
    });
    let mut poeprices_fetched =
        use_signal(|| initial_cache.as_ref().is_some_and(|c| c.poeprices_fetched));
    let mut poeprices_loading = use_signal(|| false);
    let mut poeprices_task = use_signal(|| Option::<Task>::None);
    let mut poeprices_seq = use_signal(|| 0u64);
    let mut hovered_listing_id = use_signal(|| Option::<String>::None);
    let mut locked_listing = use_signal(|| Option::<(TradeListing, f64)>::None);
    let mut active_comp_session = use_signal(|| Option::<u64>::None);
    let mut last_comp_span = use_signal(|| Option::<(CompDrawerSide, f64, f64)>::None);
    let mut row_hovered = use_signal(|| false);
    let mut comp_hover_task = use_signal(|| Option::<Task>::None);
    let comp_for_hide = comp_drawer.clone();
    let ov_win_for_hide = ov_win.clone();
    let hide_comp_drawer = use_callback(move |restore_focus: bool| {
        if let Some(prev) = comp_hover_task.write().take() {
            prev.cancel();
        }
        row_hovered.set(false);
        if restore_focus
            && ov_win_for_hide.is_visible()
            && comp_for_hide.drawer_focused.load(Ordering::Acquire)
        {
            ov_win_for_hide.set_focus();
        }
        if hovered_listing_id.peek().is_some() {
            hovered_listing_id.set(None);
        }
        if locked_listing.peek().is_some() {
            locked_listing.set(None);
        }
        active_comp_session.set(None);
        last_comp_span.set(None);
        comp_for_hide.hide();
    });

    let comp_for_send = comp_drawer.clone();
    let ov_win_for_send = ov_win.clone();
    let send_comp_drawer = use_callback(
        move |(listing, row_top_logical, locked): (TradeListing, f64, bool)| {
            if !ov_win_for_send.is_visible() {
                return;
            }
            let cur_req = req_sig.peek().clone();
            let equipment_specs =
                format_listing_equipment_summary(&listing.equipment, Some(&cur_req.item));
            let compared_mods = compare_listing_mods(&cur_req.item, &listing);
            let cur_pos = ov_win_for_send.outer_position().unwrap_or_default();
            let cur_size = ov_win_for_send.inner_size();
            let (monitor, scale) = ov_win_for_send.current_monitor().map_or_else(
                || resolve_monitor_for_point(&ov_win_for_send, cur_req.cursor),
                |m| (monitor_handle_to_rect(&m), m.scale_factor().max(1.0)),
            );
            let anchor = OverlayAnchorRect {
                pos: (cur_pos.x, cur_pos.y),
                size: (cur_size.width, cur_size.height),
                monitor,
                scale,
            };
            let est_h =
                estimate_comp_drawer_height(&listing, compared_mods.len(), equipment_specs.len());
            let (_, dy, _, dh, side) = compute_comp_drawer_rect(anchor, row_top_logical, est_h);
            let top_rel = f64::from(dy.saturating_sub(cur_pos.y)) / scale;
            let bot_rel = top_rel + f64::from(dh) / scale;
            last_comp_span.set(Some((side, top_rel, bot_rel)));

            let existing_session = *active_comp_session.peek();
            let session_id = existing_session.unwrap_or_else(|| {
                let next = comp_for_send.next_open_session_id();
                active_comp_session.set(Some(next));
                next
            });
            let seq = comp_for_send.next_seq();
            comp_for_send.locked.store(locked, Ordering::Release);
            hovered_listing_id.set(Some(listing.id.clone()));
            let _ = comp_for_send.request_tx.send(Some(CompDrawerRequest {
                seq,
                open_session_id: session_id,
                locked,
                listing,
                game: cur_req.game,
                trade_client: cur_req.trade_client.clone(),
                equipment_specs,
                compared_mods,
                base_unit: base_unit_sig.peek().clone(),
                row_top_logical,
                anchor,
            }));
        },
    );

    // When the pointer leaves the comparison drawer itself, dismiss after a
    // brief pointer-bridge grace window unless locked or re-entered.
    let comp_for_leave = comp_drawer.clone();
    let ov_win_for_leave = ov_win.clone();
    use_future(move || {
        let mut rx_leave = comp_for_leave.drawer_leave_tx.subscribe();
        let comp_l = comp_for_leave.clone();
        let win_l = ov_win_for_leave.clone();
        async move {
            while rx_leave.changed().await.is_ok() {
                if locked_listing.peek().is_some() {
                    continue;
                }
                if let Some(prev) = comp_hover_task.write().take() {
                    prev.cancel();
                }
                let comp_check = comp_l.clone();
                let win_check = win_l.clone();
                let task = spawn(async move {
                    tokio::time::sleep(Duration::from_millis(COMP_DRAWER_LEAVE_GRACE_MS)).await;
                    if locked_listing.peek().is_none()
                        && !*row_hovered.peek()
                        && !comp_check.drawer_hovered.load(Ordering::Acquire)
                    {
                        if win_check.is_visible()
                            && comp_check.drawer_focused.load(Ordering::Acquire)
                        {
                            win_check.set_focus();
                        }
                        if hovered_listing_id.peek().is_some() {
                            hovered_listing_id.set(None);
                        }
                        active_comp_session.set(None);
                        last_comp_span.set(None);
                        comp_check.hide();
                    }
                });
                comp_hover_task.set(Some(task));
            }
        }
    });

    // Subscribe to clicks on the Lock/Unlock toggle button inside `CompDrawerApp`.
    let comp_for_lock_toggle = comp_drawer.clone();
    use_future(move || {
        let mut rx_toggle = comp_for_lock_toggle.toggle_lock_tx.subscribe();
        let comp_t = comp_for_lock_toggle.clone();
        async move {
            while rx_toggle.changed().await.is_ok() {
                if locked_listing.peek().is_some() {
                    locked_listing.set(None);
                    comp_t.locked.store(false, Ordering::Release);
                    if let Some(cur) = comp_t.request_tx.borrow().clone() {
                        send_comp_drawer.call((cur.listing, cur.row_top_logical, false));
                    }
                } else if let Some(cur) = comp_t.request_tx.borrow().clone() {
                    locked_listing.set(Some((cur.listing.clone(), cur.row_top_logical)));
                    send_comp_drawer.call((cur.listing, cur.row_top_logical, true));
                }
            }
        }
    });

    let mut searching = use_signal(|| false);
    let mut queued_secs = use_signal(|| Option::<u64>::None);
    let mut loading_more = use_signal(|| false);
    let mut loading_more_queued_secs = use_signal(|| Option::<u64>::None);
    let mut load_more_task = use_signal(|| Option::<Task>::None);
    let mut catalog_retrying = use_signal(|| false);
    let mut pending_search_filters = use_signal(|| Option::<ActiveFilters>::None);
    let mut pending_dur_ms = use_signal(|| FilterChangeKind::Toggle.debounce_ms().unwrap_or(900));
    let mut tint_gen = use_signal(|| 0u64);
    let mut search_error = use_signal(|| Option::<String>::None);
    let mut travel_error = use_signal(|| Option::<String>::None);
    let mut search_task = use_signal(|| Option::<Task>::None);
    let mut search_seq = use_signal(|| 0u64);
    let mut auto_triggered = use_signal(|| {
        !initial_query_changed && initial_cache.as_ref().is_some_and(|c| c.auto_triggered)
    });
    let initial_cooldown = req
        .trade_client
        .as_ref()
        .map_or(0, TradeClient::search_blocking_secs);
    let initial_fetch_cd = req
        .trade_client
        .as_ref()
        .map_or(0, TradeClient::fetch_blocking_secs);
    let mut cooldown_secs = use_signal(|| initial_cooldown);
    let mut fetch_cooldown_secs = use_signal(|| initial_fetch_cd);
    let mut cooldown_task = use_signal(|| Option::<Task>::None);
    let mut search_announcement = use_signal(String::new);
    let mut cooldown_announcement = use_signal(String::new);
    let mut was_cooling = use_signal(|| initial_cooldown.max(initial_fetch_cd) > 0);
    let save_cache = {
        let caches_save = caches.clone();
        move |seq: u64, cache: OverlayItemCache| {
            caches_save.set(seq, cache);
        }
    };
    let build_cache_snapshot = move || OverlayItemCache {
        filters: filters.peek().clone(),
        search_result: search_result.peek().clone(),
        searched_filters: searched_filters.peek().clone(),
        auto_triggered: *auto_triggered.peek(),
        catalog_loaded: *had_stats.peek(),
        active_preset: *active_preset.peek(),
        iron_rune_tier: *iron_rune_tier.peek(),
        result_preset: *result_preset.peek(),
        saved_base_filters: saved_base_filters.peek().clone(),
        baseline_result: baseline_result.peek().clone(),
        baseline_searched_filters: baseline_searched_filters.peek().clone(),
        baseline_median: *baseline_median.peek(),
        result_relaxed: *result_relaxed.peek(),
        poeprices_estimate: poeprices_estimate.peek().clone(),
        poeprices_fetched: *poeprices_fetched.peek() && !*poeprices_loading.peek(),
    };
    let build_handoff_snapshot = move || {
        let cur_req = req_sig.peek().clone();
        let cur_preset = *active_preset.peek();
        let results_match_preset = *result_preset.peek() == cur_preset;
        let cur_filters = filters.peek().clone();
        let cur_saved_base = saved_base_filters.peek().clone();
        let target_cur = cur_saved_base
            .as_ref()
            .map_or(&cur_filters.price_currency, |f| &f.price_currency);
        let baseline_currency_matches = baseline_searched_filters
            .peek()
            .as_ref()
            .is_none_or(|bsf| &bsf.price_currency == target_cur);
        let handoff_baseline_res = baseline_currency_matches
            .then(|| baseline_result.peek().clone())
            .flatten();
        let handoff_baseline_sf = baseline_currency_matches
            .then(|| baseline_searched_filters.peek().clone())
            .flatten();
        let handoff_baseline_med = baseline_currency_matches
            .then(|| *baseline_median.peek())
            .flatten();
        OverlayHandoffSnapshot {
            entry_id: cur_req.entry_id,
            game: cur_req.game,
            league: cur_req.league,
            item: cur_req.item,
            filters: cur_filters,
            search_result: results_match_preset
                .then(|| search_result.peek().clone())
                .flatten(),
            searched_filters: results_match_preset
                .then(|| searched_filters.peek().clone())
                .flatten(),
            active_preset: cur_preset,
            iron_rune_tier: *iron_rune_tier.peek(),
            saved_base_filters: cur_saved_base,
            baseline_result: handoff_baseline_res.clone(),
            baseline_searched_filters: handoff_baseline_sf,
            baseline_median: handoff_baseline_med,
            result_relaxed: *result_relaxed.peek()
                && (handoff_baseline_res.is_some()
                    || (cur_preset.is_none()
                        && results_match_preset
                        && search_result.peek().is_some())),
            poeprices_estimate: poeprices_estimate.peek().clone(),
            poeprices_fetched: *poeprices_fetched.peek() && !*poeprices_loading.peek(),
        }
    };

    let sync_cooldowns = use_callback(move |()| {
        if let Some(prev) = cooldown_task.write().take() {
            prev.cancel();
        }
        let (s_cd, f_cd) = req_sig.peek().trade_client.as_ref().map_or((0, 0), |tc| {
            (tc.search_blocking_secs(), tc.fetch_blocking_secs())
        });
        cooldown_secs.set(s_cd);
        fetch_cooldown_secs.set(f_cd);
        if s_cd == 0 && f_cd == 0 {
            return;
        }
        let task = spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let (next_s, next_f) = req_sig.peek().trade_client.as_ref().map_or((0, 0), |tc| {
                    (tc.search_blocking_secs(), tc.fetch_blocking_secs())
                });
                cooldown_secs.set(next_s);
                fetch_cooldown_secs.set(next_f);
                if next_s == 0 && next_f == 0 {
                    break;
                }
            }
            if search_error
                .peek()
                .as_deref()
                .is_some_and(|e| e.contains("rate limit"))
            {
                search_error.set(None);
            }
        });
        cooldown_task.set(Some(task));
    });

    use_hook(move || {
        if initial_cooldown > 0 || initial_fetch_cd > 0 {
            sync_cooldowns.call(());
        }
    });

    use_effect(move || {
        let q = queued_secs();
        let cd = cooldown_secs().max(fetch_cooldown_secs());
        let prev = *was_cooling.peek();
        if let Some(msg) = format_overlay_cooldown_announcement(q, cd, prev) {
            cooldown_announcement.set(msg);
        }
        let now_cooling = q.is_some() || cd > 0;
        if now_cooling != prev {
            was_cooling.set(now_cooling);
        }
    });

    if *last_unlock_comp_seq.peek() != unlock_comp_seq {
        last_unlock_comp_seq.set(unlock_comp_seq);
        hide_comp_drawer.call(true);
    }

    if *last_reanchor_seq.peek() != reanchor_seq {
        last_reanchor_seq.set(reanchor_seq);
        if let Some((locked_item, prev_y)) = locked_listing.peek().clone() {
            spawn(async move {
                let row_top = measure_listing_row_top(&locked_item.id, prev_y).await;
                if locked_listing
                    .peek()
                    .as_ref()
                    .is_some_and(|(cur, _)| cur.id == locked_item.id)
                {
                    locked_listing.set(Some((locked_item.clone(), row_top)));
                    send_comp_drawer.call((locked_item, row_top, true));
                }
            });
        }
    }

    if *last_dismiss_seq.peek() != dismiss_seq {
        last_dismiss_seq.set(dismiss_seq);
        hide_comp_drawer.call(false);
        if let Some(prev) = search_task.write().take() {
            prev.cancel();
        }
        if let Some(prev_more) = load_more_task.write().take() {
            prev_more.cancel();
        }
        if let Some(prev_pp) = poeprices_task.write().take() {
            prev_pp.cancel();
        }
        let next_pp_seq = poeprices_seq.peek().wrapping_add(1);
        poeprices_seq.set(next_pp_seq);
        if *poeprices_loading.peek() {
            poeprices_loading.set(false);
            poeprices_fetched.set(false);
        }
        let next_search_seq = search_seq.peek().wrapping_add(1);
        search_seq.set(next_search_seq);
        pending_search_filters.set(None);
        queued_secs.set(None);
        searching.set(false);
        loading_more.set(false);
        loading_more_queued_secs.set(None);
        search_announcement.set(String::new());
        cooldown_announcement.set(String::new());
    }

    if *loaded_seq.peek() != req.seq {
        search_announcement.set(String::new());
        hide_comp_drawer.call(false);
        if let Some(prev) = search_task.write().take() {
            prev.cancel();
        }
        if let Some(prev_more) = load_more_task.write().take() {
            prev_more.cancel();
        }
        if let Some(prev_pp) = poeprices_task.write().take() {
            prev_pp.cancel();
        }
        let next_pp_seq = poeprices_seq.peek().wrapping_add(1);
        poeprices_seq.set(next_pp_seq);
        poeprices_loading.set(false);
        let next_search_seq = search_seq.peek().wrapping_add(1);
        search_seq.set(next_search_seq);
        loaded_seq.set(req.seq);
        pending_search_filters.set(None);
        req_sig.set(req.clone());
        let restored_cache = caches.get(req.seq);
        let catalog_ready = !req.stat_index.is_empty();
        let reuse_cache = restored_cache
            .as_ref()
            .is_some_and(|c| c.catalog_loaded || !catalog_ready);
        had_stats.set(catalog_ready);
        if catalog_ready {
            catalog_retrying.set(false);
        }
        let next_filters = if reuse_cache && let Some(c) = restored_cache.as_ref() {
            c.filters.clone()
        } else {
            let mut built = build_overlay_smart_filters(&req);
            if let Some(prev) = restored_cache.as_ref() {
                let prev_base = prev.saved_base_filters.as_ref().unwrap_or(&prev.filters);
                built.rarity = prev_base.rarity;
                built.status = prev_base.status;
                built.price_currency.clone_from(&prev_base.price_currency);
                preserve_unid_unique_edits(&req.item, prev_base, &mut built);
            }
            built
        };
        let query_changed = !reuse_cache
            && restored_cache.as_ref().is_some_and(|prev| {
                build_trade_search_payload(&req.item, &next_filters, req.game)
                    != build_trade_search_payload(&req.item, &prev.filters, req.game)
            });
        let (restored_res, restored_sf, restored_med) =
            restore_cache_results(restored_cache.as_ref(), reuse_cache, query_changed);
        filters.set(next_filters);
        search_result.set(restored_res);
        searched_filters.set(restored_sf);
        active_preset.set(if reuse_cache {
            restored_cache.as_ref().and_then(|c| c.active_preset)
        } else {
            None
        });
        iron_rune_tier.set(if reuse_cache {
            restored_cache
                .as_ref()
                .map_or(IronRuneTier::default(), |c| c.iron_rune_tier)
        } else {
            IronRuneTier::default()
        });
        result_preset.set(if reuse_cache {
            restored_cache.as_ref().and_then(|c| c.result_preset)
        } else {
            None
        });
        saved_base_filters.set(if reuse_cache {
            restored_cache
                .as_ref()
                .and_then(|c| c.saved_base_filters.clone())
        } else {
            None
        });
        baseline_result.set(if reuse_cache {
            restored_cache
                .as_ref()
                .and_then(|c| c.baseline_result.clone())
        } else {
            None
        });
        baseline_searched_filters.set(if reuse_cache {
            restored_cache
                .as_ref()
                .and_then(|c| c.baseline_searched_filters.clone())
        } else {
            None
        });
        baseline_median.set(restored_med);
        result_relaxed
            .set(reuse_cache && restored_cache.as_ref().is_some_and(|c| c.result_relaxed));
        poeprices_estimate.set(
            restored_cache
                .as_ref()
                .and_then(|c| c.poeprices_estimate.clone()),
        );
        poeprices_fetched.set(restored_cache.as_ref().is_some_and(|c| c.poeprices_fetched));
        searching.set(false);
        queued_secs.set(None);
        loading_more.set(false);
        loading_more_queued_secs.set(None);
        search_error.set(None);
        travel_error.set(None);
        auto_triggered
            .set(!query_changed && restored_cache.as_ref().is_some_and(|c| c.auto_triggered));
        sync_cooldowns.call(());
    } else if !*had_stats.peek() && !req.stat_index.is_empty() {
        if let Some(prev) = search_task.write().take() {
            prev.cancel();
        }
        if let Some(prev_more) = load_more_task.write().take() {
            prev_more.cancel();
        }
        let next_search_seq = search_seq.peek().wrapping_add(1);
        search_seq.set(next_search_seq);
        pending_search_filters.set(None);
        queued_secs.set(None);
        searching.set(false);
        loading_more.set(false);
        loading_more_queued_secs.set(None);
        had_stats.set(true);
        catalog_retrying.set(false);
        req_sig.set(req.clone());
        if result_preset.peek().is_some() {
            let restored_res = baseline_result.write().take();
            let restored_sf = baseline_searched_filters.write().take();
            search_result.set(restored_res);
            searched_filters.set(restored_sf);
        } else {
            baseline_result.set(None);
            baseline_searched_filters.set(None);
        }
        let prev_f = filters.peek().clone();
        let prev_base = saved_base_filters
            .peek()
            .clone()
            .unwrap_or_else(|| prev_f.clone());
        active_preset.set(None);
        result_preset.set(None);
        saved_base_filters.set(None);
        let mut rebuilt = build_overlay_smart_filters(&req);
        rebuilt.rarity = prev_base.rarity;
        rebuilt.status = prev_base.status;
        rebuilt.price_currency.clone_from(&prev_base.price_currency);
        preserve_unid_unique_edits(&req.item, &prev_base, &mut rebuilt);
        let query_changed = build_trade_search_payload(&req.item, &rebuilt, req.game)
            != build_trade_search_payload(&req.item, &prev_base, req.game);
        if query_changed {
            baseline_median.set(None);
        }
        let next_auto = *auto_triggered.peek() && !query_changed;
        filters.set(rebuilt);
        auto_triggered.set(next_auto);
        save_cache(req.seq, build_cache_snapshot());
    } else if req_sig.peek().price_index != req.price_index
        || req_sig.peek().matched != req.matched
        || req_sig.peek().stat_index != req.stat_index
    {
        req_sig.set(req.clone());
    }

    let game = req.game;
    let caches_for_search = caches.clone();
    let ov_win_for_search = ov_win.clone();

    let notif_for_search_cb = comp_drawer.notif_sender.clone();
    let run_search = use_callback(move |dispatch: OverlaySearchDispatch| {
        let OverlaySearchDispatch {
            filters: cur_filters,
            preset: preset_opt,
            debounce_ms,
            force,
            allow_auto_relax,
        } = dispatch;
        if let Some(prev) = search_task.write().take() {
            prev.cancel();
        }
        if let Some(prev_more) = load_more_task.write().take() {
            prev_more.cancel();
        }
        queued_secs.set(None);
        loading_more.set(false);
        loading_more_queued_secs.set(None);
        let cur_req = req_sig.peek().clone();
        if cur_req.league.is_empty() {
            pending_search_filters.set(None);
            searching.set(false);
            search_error.set(Some(
                "No active league. Waiting for api.avarum.io to load leagues.".to_owned(),
            ));
            return;
        }
        if has_invalid_mod_range(&cur_filters) {
            pending_search_filters.set(None);
            searching.set(false);
            if force {
                focus_first_invalid_mod_well();
            }
            return;
        }
        let Some(tc) = cur_req.trade_client.clone() else {
            pending_search_filters.set(None);
            searching.set(false);
            search_error.set(Some("Invalid POESESSID in Settings.".to_owned()));
            return;
        };
        let payload = build_trade_search_payload(&cur_req.item, &cur_filters, cur_req.game);
        if !force
            && search_result.peek().is_some()
            && *result_preset.peek() == preset_opt
            && searched_filters.peek().as_ref().is_some_and(|sf| {
                build_trade_search_payload(&cur_req.item, sf, cur_req.game) == payload
            })
        {
            let seq = search_seq.peek().wrapping_add(1);
            search_seq.set(seq);
            pending_search_filters.set(None);
            search_error.set(None);
            searching.set(false);
            return;
        }
        let active_cd = tc.search_blocking_secs();
        if active_cd > 0
            && (force || !tc.has_cached_search(cur_req.game, &cur_req.league, &payload, 10))
        {
            pending_search_filters.set(None);
            searching.set(false);
            sync_cooldowns.call(());
            return;
        }
        let seq = search_seq.peek().wrapping_add(1);
        search_seq.set(seq);
        search_error.set(None);
        if debounce_ms == 0 {
            pending_search_filters.set(None);
            search_announcement.set(String::new());
            searching.set(true);
        } else {
            searching.set(false);
            pending_dur_ms.set(debounce_ms);
            pending_search_filters.set(Some(cur_filters.clone()));
        }

        let req_filters = cur_filters;
        let req_item = cur_req.item;
        let lg = cur_req.league;
        let idx = cur_req.price_index;
        let req_game = cur_req.game;
        let req_seq = cur_req.seq;
        let is_ambiguous_unid_unique = req_item.rarity == ItemRarity::Unique
            && req_item.has_flag(ItemFlag::Unidentified)
            && (!cur_req.stat_index.has_unique_catalog()
                || resolve_unid_unique_candidates(
                    &req_item,
                    req_game,
                    &cur_req.stat_index,
                    idx.as_deref(),
                )
                .len()
                    != 1);
        let caches_done = caches_for_search.clone();
        let ov_win_search = ov_win_for_search.clone();
        let notif_search = notif_for_search_cb.clone();
        let task = spawn(async move {
            if debounce_ms > 0 {
                tokio::time::sleep(Duration::from_millis(debounce_ms)).await;
                if *search_seq.peek() != seq {
                    return;
                }
                pending_search_filters.set(None);
                if !ov_win_search.is_visible() {
                    searching.set(false);
                    queued_secs.set(None);
                    return;
                }
                let cd_after_sleep = tc.search_blocking_secs();
                if cd_after_sleep > 0
                    && (force || !tc.has_cached_search(req_game, &lg, &payload, 10))
                {
                    searching.set(false);
                    queued_secs.set(None);
                    sync_cooldowns.call(());
                    return;
                }
                search_announcement.set(String::new());
                searching.set(true);
            }
            let res = tc
                .search_and_fetch_with_status(
                    req_game,
                    &lg,
                    &payload,
                    idx.as_deref(),
                    TradeSearchOptions::new(10).with_force_refresh(force),
                    move |status| {
                        if *search_seq.peek() != seq {
                            return;
                        }
                        match status {
                            TradeRequestStatus::Queued { wait_secs } => {
                                queued_secs.set(Some(wait_secs));
                                searching.set(false);
                            }
                            TradeRequestStatus::Running => {
                                queued_secs.set(None);
                                search_announcement.set(String::new());
                                searching.set(true);
                            }
                        }
                    },
                )
                .await;
            match res {
                Ok(mut final_res) => {
                    if *search_seq.peek() != seq {
                        return;
                    }
                    let mut final_filters = req_filters;
                    let mut was_relaxed = false;
                    let mut filters_broadened = false;
                    if allow_auto_relax
                        && preset_opt.is_none()
                        && final_res.summary.listings.is_empty()
                        && ov_win_search.is_visible()
                        && tc.can_auto_relax()
                    {
                        let retry_plan =
                            plan_empty_search_retry(&req_item, &final_filters, req_game);
                        if let Some((relaxed_f, marks_relaxed)) = retry_plan {
                            let relaxed_payload =
                                build_trade_search_payload(&req_item, &relaxed_f, req_game);
                            if relaxed_payload != payload {
                                let retry = tc
                                    .search_and_fetch_with_status(
                                        req_game,
                                        &lg,
                                        &relaxed_payload,
                                        idx.as_deref(),
                                        TradeSearchOptions::new(10),
                                        move |status| {
                                            if *search_seq.peek() != seq {
                                                return;
                                            }
                                            match status {
                                                TradeRequestStatus::Queued { wait_secs } => {
                                                    queued_secs.set(Some(wait_secs));
                                                    searching.set(false);
                                                }
                                                TradeRequestStatus::Running => {
                                                    queued_secs.set(None);
                                                    search_announcement.set(String::new());
                                                    searching.set(true);
                                                }
                                            }
                                        },
                                    )
                                    .await;
                                if *search_seq.peek() != seq {
                                    return;
                                }
                                if let Ok(relaxed_res) = retry {
                                    final_res = relaxed_res;
                                    final_filters = relaxed_f;
                                    filters_broadened = true;
                                    was_relaxed = marks_relaxed;
                                } else if let Err(TradeClientError::SessionRequired) = retry {
                                    notif_search.emit(poesessid_expired_alert());
                                }
                            }
                        }
                    }

                    queued_secs.set(None);
                    sync_cooldowns.call(());
                    if filters_broadened {
                        filters.set(final_filters.clone());
                    }
                    if preset_opt.is_none() {
                        result_relaxed.set(was_relaxed);
                        baseline_median.set(final_res.summary.median_base);
                        if should_persist_live_median(
                            &req_item,
                            &final_filters,
                            req_game,
                            is_ambiguous_unid_unique,
                            final_res.summary.median_base,
                        ) {
                            let active_unit = idx.as_deref().map_or_else(
                                || default_history_base_unit(req_game).to_owned(),
                                |i| i.response().base_unit.clone(),
                            );
                            on_live_median.call((final_res.summary.median_base, active_unit));
                        }
                    }
                    let live_unit = idx.as_deref().map_or_else(
                        || default_history_base_unit(req_game).to_owned(),
                        |i| i.response().base_unit.clone(),
                    );
                    let live_div = idx.as_deref().and_then(|i| i.response().divine_rate);
                    search_announcement.set(format_overlay_search_announcement(
                        final_res.total,
                        final_res.summary.median_base,
                        final_res
                            .summary
                            .native_median_amount
                            .zip(final_res.summary.native_median_currency.as_deref()),
                        &live_unit,
                        live_div,
                        preset_opt,
                    ));
                    result_preset.set(preset_opt);
                    searched_filters.set(Some(final_filters));
                    hide_comp_drawer.call(true);
                    search_result.set(Some(final_res));
                    let next_tint = tint_gen.peek().wrapping_add(1);
                    tint_gen.set(next_tint);
                    caches_done.set(req_seq, build_cache_snapshot());
                    searching.set(false);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "overlay trade search failed");
                    if *search_seq.peek() == seq {
                        if matches!(err, TradeClientError::SessionRequired) {
                            notif_search.emit(poesessid_expired_alert());
                        }
                        queued_secs.set(None);
                        sync_cooldowns.call(());
                        search_error.set(Some(err.user_message()));
                        searching.set(false);
                    }
                }
            }
        });
        search_task.set(Some(task));
    });

    let caches_for_more = caches.clone();
    let seq_for_more = req.seq;
    let notif_for_more_cb = comp_drawer.notif_sender.clone();
    let on_load_more = EventHandler::new(move |()| {
        if *loading_more.peek() || loading_more_queued_secs.peek().is_some() {
            return;
        }
        let Some(cur) = search_result.peek().clone() else {
            return;
        };
        let cur_req = req_sig.peek().clone();
        let Some(tc) = cur_req.trade_client.clone() else {
            return;
        };
        if tc.fetch_blocking_secs() > 0 {
            sync_cooldowns.call(());
            return;
        }
        if cur.fetched_count >= cur.all_ids.len() {
            return;
        }
        let remaining_ids = cur.all_ids[cur.fetched_count..].to_vec();
        let batch_len = remaining_ids.len().min(10);
        let query_id = cur.query_id.clone();
        let idx = cur_req.price_index;
        let req_game = cur_req.game;
        let req_item_more = cur_req.item.clone();
        let is_ambiguous_unid_more = req_item_more.rarity == ItemRarity::Unique
            && req_item_more.has_flag(ItemFlag::Unidentified)
            && (!cur_req.stat_index.has_unique_catalog()
                || resolve_unid_unique_candidates(
                    &req_item_more,
                    req_game,
                    &cur_req.stat_index,
                    idx.as_deref(),
                )
                .len()
                    != 1);
        let seq = *search_seq.peek();
        let caches_done = caches_for_more.clone();
        let notif_more = notif_for_more_cb.clone();
        loading_more.set(true);
        loading_more_queued_secs.set(None);
        let task = spawn(async move {
            match tc
                .fetch_more_with_status(
                    req_game,
                    &query_id,
                    &remaining_ids[..batch_len],
                    idx.as_deref(),
                    move |status| {
                        if *search_seq.peek() != seq {
                            return;
                        }
                        match status {
                            TradeRequestStatus::Queued { wait_secs } => {
                                loading_more_queued_secs.set(Some(wait_secs));
                                loading_more.set(false);
                            }
                            TradeRequestStatus::Running => {
                                loading_more_queued_secs.set(None);
                                loading_more.set(true);
                            }
                        }
                    },
                )
                .await
            {
                Ok((more, rl)) => {
                    if *search_seq.peek() != seq {
                        return;
                    }
                    loading_more_queued_secs.set(None);
                    sync_cooldowns.call(());
                    let existing = search_result.peek().clone();
                    if let Some(mut updated) = existing
                        && updated.query_id == query_id
                    {
                        updated.fetched_count =
                            (updated.fetched_count + batch_len).min(updated.all_ids.len());
                        let combined = std::mem::take(&mut updated.listings);
                        let rem = updated.all_ids[updated.fetched_count..].to_vec();
                        let fresh_idx = req_sig.peek().price_index.clone();
                        let currencies = tc.currency_catalog_snapshot(req_game);
                        let summary = merge_and_renormalize_listings(
                            combined,
                            more,
                            req_game,
                            fresh_idx.as_deref(),
                            currencies.as_ref(),
                            updated.total,
                            updated.query_id.clone(),
                            updated.trade_url.clone(),
                            rem,
                            Utc::now().timestamp(),
                        );
                        updated.listings.clone_from(&summary.listings);
                        updated.summary = summary;
                        updated.rate_limit = rl;
                        if active_preset.peek().is_none() && result_preset.peek().is_none() {
                            baseline_median.set(updated.summary.median_base);
                            if let Some(ref sf) = *searched_filters.peek()
                                && should_persist_live_median(
                                    &req_item_more,
                                    sf,
                                    req_game,
                                    is_ambiguous_unid_more,
                                    updated.summary.median_base,
                                )
                            {
                                let active_unit = fresh_idx.as_deref().map_or_else(
                                    || default_history_base_unit(req_game).to_owned(),
                                    |i| i.response().base_unit.clone(),
                                );
                                on_live_median.call((updated.summary.median_base, active_unit));
                            }
                        }
                        search_result.set(Some(updated));
                        let next_tint = tint_gen.peek().wrapping_add(1);
                        tint_gen.set(next_tint);
                        caches_done.set(seq_for_more, build_cache_snapshot());
                    }
                    loading_more.set(false);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "overlay trade load-more failed");
                    if *search_seq.peek() == seq {
                        if matches!(err, TradeClientError::SessionRequired) {
                            notif_more.emit(poesessid_expired_alert());
                        }
                        loading_more_queued_secs.set(None);
                        sync_cooldowns.call(());
                        search_error.set(Some(err.user_message()));
                        loading_more.set(false);
                    }
                }
            }
        });
        load_more_task.set(Some(task));
    });

    if *last_submit_seq.peek() != submit_search_seq {
        last_submit_seq.set(submit_search_seq);
        if !req.league.is_empty() && cooldown_secs() == 0 && !searching() && queued_secs().is_none()
        {
            run_search.call(OverlaySearchDispatch {
                filters: filters.peek().clone(),
                preset: *active_preset.peek(),
                debounce_ms: 0,
                force: true,
                allow_auto_relax: false,
            });
        }
    }

    // Auto-search non-exchange items (rares, bases, tablets, uniques, gems) once on
    // open (and again if the stat catalog finishes loading mid-view) when enabled and ready.
    let auto_search_cd = {
        let cd = cooldown_secs();
        if cd > 0 && !auto_triggered() && reveal_allowed && active_preset.peek().is_none() {
            let cur_filters = filters.peek();
            let cached = req.trade_client.as_ref().is_some_and(|tc| {
                let payload = build_trade_search_payload(&req.item, &cur_filters, req.game);
                tc.has_cached_search(req.game, &req.league, &payload, 10)
            });
            if cached { 0 } else { cd }
        } else {
            cd
        }
    };
    if should_auto_search_overlay(
        &req,
        matched,
        &filters.peek(),
        auto_search_cd,
        auto_triggered(),
        *active_preset.peek(),
        reveal_allowed,
    ) {
        auto_triggered.set(true);
        save_cache(req.seq, build_cache_snapshot());
        run_search.call(OverlaySearchDispatch {
            filters: filters.peek().clone(),
            preset: None,
            debounce_ms: AUTO_SEARCH_GRACE_MS,
            force: false,
            allow_auto_relax: true,
        });
    }

    // Fire optional `poeprices.info` instant ML estimate in parallel on every
    // identified PoE 1 rare check, independent of GGG Trade rate limits.
    if should_fetch_poeprices_overlay(&req, poeprices_fetched(), reveal_allowed)
        && let Some(pp_client) = req.poeprices_client.clone()
    {
        if let Some(prev_pp) = poeprices_task.write().take() {
            prev_pp.cancel();
        }
        let pp_seq = poeprices_seq.peek().wrapping_add(1);
        poeprices_seq.set(pp_seq);
        poeprices_fetched.set(true);
        poeprices_loading.set(true);
        let req_game = req.game;
        let req_league = req.league.clone();
        let req_item = req.item.clone();
        let req_idx = req.price_index.clone();
        let req_seq_id = req.seq;
        let caches_pp = caches.clone();
        let task = spawn(async move {
            let est = pp_client
                .estimate(req_game, &req_league, &req_item, req_idx.as_deref())
                .await;
            if *poeprices_seq.peek() != pp_seq {
                return;
            }
            poeprices_estimate.set(est);
            poeprices_loading.set(false);
            caches_pp.set(req_seq_id, build_cache_snapshot());
        });
        poeprices_task.set(Some(task));
    }

    let cur_res = search_result();
    let cur_filters = filters();
    let cur_preset = active_preset();
    let what_if_active = cur_preset.is_some();
    let what_if_ready = cur_preset.is_some()
        && result_preset() == cur_preset
        && !searching()
        && queued_secs().is_none();
    let live_median = cur_res.as_ref().and_then(|r| r.summary.median_base);
    let native_live = cur_res.as_ref().and_then(|r| {
        r.summary
            .native_median_amount
            .zip(r.summary.native_median_currency.clone())
    });
    let index_val = matched.and_then(resolve_index_entry_unit_base);
    let base_res_snap = baseline_result();
    let base_sf_snap = baseline_searched_filters();
    let effective_baseline_median = resolve_what_if_baseline_median(
        baseline_median(),
        base_res_snap.as_ref(),
        base_sf_snap.as_ref(),
        &cur_filters,
        game,
        index_val,
    );
    let source_lbl = if let Some(preset) = cur_preset {
        preset.label()
    } else if live_median.is_some() || native_live.is_some() {
        "Live Median"
    } else if matched.is_some_and(is_exchange_index_entry) {
        "Exchange"
    } else if matched.is_some() {
        "Ninja Index"
    } else {
        "Live Search"
    };
    let index_freshness =
        if !what_if_active && live_median.is_none() && native_live.is_none() && matched.is_some() {
            price_resp.and_then(|idx| {
                let ts = idx
                    .exchange_updated_at
                    .into_iter()
                    .chain(idx.ninja_updated_at)
                    .max()?;
                Some(format_timestamp_freshness(Some(ts), Utc::now().timestamp()))
            })
        } else {
            None
        };
    let is_unid_unique =
        req.item.rarity == ItemRarity::Unique && req.item.has_flag(ItemFlag::Unidentified);
    let unid_candidates = if is_unid_unique {
        resolve_unid_unique_candidates(&req.item, game, &req.stat_index, req.price_index.as_deref())
    } else {
        Vec::new()
    };
    let resolved_unique_name = cur_filters.selected_unique_name.clone();
    let awaiting_unid_pick =
        is_unid_unique && unid_candidates.len() > 1 && resolved_unique_name.is_none();
    let resolved_icon = matched
        .and_then(|m| m.icon_file.as_deref().filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .or_else(|| {
            resolved_unique_name.as_deref().and_then(|uname| {
                unid_candidates
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(uname))
                    .and_then(|c| c.icon_file.as_deref().filter(|s| !s.is_empty()))
                    .map(str::to_owned)
                    .or_else(|| {
                        req.price_index
                            .as_deref()
                            .and_then(|idx| idx.lookup_icon_by_name(uname).map(str::to_owned))
                    })
            })
        });
    let header_icon = resolved_icon.clone().or_else(|| {
        (is_unid_unique && resolved_unique_name.is_none()).then(|| {
            req.price_index
                .as_deref()
                .and_then(|idx| idx.base_type_icon(&req.item.base_type).map(str::to_owned))
        })?
    });
    let searched_f_snap = searched_filters();
    let saved_base_snap = saved_base_filters();
    let effective_unid_price_base = resolve_overlay_unid_price_base(
        &req.item,
        game,
        cur_preset,
        &cur_filters,
        saved_base_snap.as_ref(),
        base_sf_snap.as_ref(),
        searched_f_snap.as_ref(),
        effective_baseline_median,
        live_median,
    );
    let unid_id_assessment = if is_unid_unique {
        resolved_unique_name.as_deref().and_then(|uname| {
            evaluate_unid_unique_id(
                game,
                uname,
                &req.item,
                effective_unid_price_base,
                req.price_index.as_deref(),
            )
        })
    } else {
        None
    };

    let spark_points: Vec<Option<f64>> =
        matched.map_or_default(|m| m.sparkline_48h.iter().copied().map(Some).collect());
    let show_mod_deck = !req.item.is_commodity();
    let what_if_presets = if show_mod_deck {
        eligible_what_if_presets(&req.item, game)
            .into_iter()
            .filter(|&p| p != WhatIfPreset::Identified || resolved_unique_name.is_some())
            .collect()
    } else {
        Vec::new()
    };
    let cd = cooldown_secs();
    let queued = queued_secs();
    let low_quota_label = req.trade_client.as_ref().and_then(|tc| {
        let rl = tc.search_rate_limit();
        match (rl.remaining, rl.limit) {
            (Some(rem), Some(lim)) if lim > 0 && rem <= 2 => Some(format!("{rem}/{lim} left")),
            _ => None,
        }
    });
    let stack_total = if what_if_active {
        None
    } else {
        req.item.stack_size.and_then(|s| {
            resolve_stack_total(
                live_median,
                native_live
                    .as_ref()
                    .map(|(amt, slug)| (*amt, slug.as_str())),
                index_val,
                s.current,
                &base_unit,
                divine_rate,
            )
        })
    };

    let compact_ui = is_compact_overlay_width(effective_width);
    let narrow_ui = is_narrow_overlay_width(effective_width);
    let head_glyph_sz = 13;

    let header_actions = rsx! {
        div {
            class: "flex items-center gap-1",
            onmousedown: move |ev| ev.stop_propagation(),
            if can_back || can_forward {
                button {
                    r#type: "button",
                    class: "ov-icon-btn",
                    disabled: !can_back,
                    title: "Previous checked item (Alt+Left)",
                    aria_label: "Previous checked item",
                    onclick: move |_| on_back.call(()),
                    Glyph { kind: GlyphKind::ChevronLeft, size: head_glyph_sz }
                }
                button {
                    r#type: "button",
                    class: "ov-icon-btn",
                    disabled: !can_forward,
                    title: "Next checked item (Alt+Right)",
                    aria_label: "Next checked item",
                    onclick: move |_| on_forward.call(()),
                    Glyph { kind: GlyphKind::ChevronRight, size: head_glyph_sz }
                }
                span {
                    class: "mx-0.5 h-3.5 w-px shrink-0 bg-line-strong",
                    "aria-hidden": "true",
                }
            }
            button {
                r#type: "button",
                class: "ov-icon-btn",
                title: if pinned { "Unpin overlay" } else { "Pin overlay on top" },
                aria_label: if pinned { "Unpin overlay" } else { "Pin overlay on top" },
                aria_pressed: pinned.to_string(),
                onclick: move |_| on_toggle_pin.call(()),
                Glyph { kind: GlyphKind::Pin, size: head_glyph_sz }
            }
            button {
                r#type: "button",
                class: "ov-icon-btn",
                title: "Open in Price Check Workbench",
                aria_label: "Open in Price Check Workbench",
                onclick: move |_| on_open_app.call((false, Box::new(build_handoff_snapshot()))),
                Glyph { kind: GlyphKind::Workbench, size: head_glyph_sz }
            }
            crate::ui::primitives::CloseButton {
                title: Some("Dismiss (Esc)".to_owned()),
                aria_label: "Dismiss overlay".to_owned(),
                onclick: move |_| {
                    if let Some(prev) = search_task.write().take() {
                        prev.cancel();
                    }
                    if let Some(prev_pp) = poeprices_task.write().take() {
                        prev_pp.cancel();
                    }
                    let next_pp_seq = poeprices_seq.peek().wrapping_add(1);
                    poeprices_seq.set(next_pp_seq);
                    if *poeprices_loading.peek() {
                        poeprices_loading.set(false);
                        poeprices_fetched.set(false);
                    }
                    let next_search_seq = search_seq.peek().wrapping_add(1);
                    search_seq.set(next_search_seq);
                    pending_search_filters.set(None);
                    queued_secs.set(None);
                    searching.set(false);
                    on_close.call(());
                },
            }
        }
    };

    let clear_what_if_for_manual_edit = use_callback(move |()| {
        if result_preset.peek().is_some() {
            hide_comp_drawer.call(true);
            let restored_res = baseline_result.write().take();
            let restored_sf = baseline_searched_filters.write().take();
            search_result.set(restored_res);
            searched_filters.set(restored_sf);
        } else {
            baseline_result.set(None);
            baseline_searched_filters.set(None);
        }
        active_preset.set(None);
        result_preset.set(None);
        saved_base_filters.set(None);
        baseline_median.set(None);
    });

    let caches_for_loosen = caches.clone();
    let seq_for_loosen = req.seq;
    let loosen_handler = has_loosable_bounds(&cur_filters).then(|| {
        EventHandler::new(move |()| {
            let next = loosen_filter_bounds(&filters.peek(), 0.10);
            clear_what_if_for_manual_edit.call(());
            filters.set(next.clone());
            caches_for_loosen.set(seq_for_loosen, build_cache_snapshot());
            run_search.call(OverlaySearchDispatch {
                filters: next,
                preset: None,
                debounce_ms: 0,
                force: true,
                allow_auto_relax: false,
            });
        })
    });

    let caches_for_currency = caches.clone();
    let seq_for_currency = req.seq;
    let currency_change_handler = EventHandler::new(move |next_cur: Option<String>| {
        let mut next = filters.peek().clone();
        if next.price_currency == next_cur {
            return;
        }
        next.price_currency.clone_from(&next_cur);
        let existing_base = saved_base_filters.peek().clone();
        if let Some(mut base_f) = existing_base {
            base_f.price_currency = next_cur;
            saved_base_filters.set(Some(base_f));
        }
        let preset_now = *active_preset.peek();
        filters.set(next.clone());
        caches_for_currency.set(seq_for_currency, build_cache_snapshot());
        run_search.call(OverlaySearchDispatch {
            filters: next,
            preset: preset_now,
            debounce_ms: 0,
            force: false,
            allow_auto_relax: false,
        });
    });

    let caches_for_unid = caches.clone();
    let seq_for_unid = req.seq;
    let on_select_unid_unique = EventHandler::new(move |unique_name: String| {
        let cur_req = req_sig.peek().clone();
        let mut next = saved_base_filters
            .peek()
            .clone()
            .unwrap_or_else(|| filters.peek().clone());
        if next
            .selected_unique_name
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(&unique_name))
        {
            return;
        }
        clear_what_if_for_manual_edit.call(());
        next.identified = Some(false);
        next.auto_search = true;
        apply_unid_unique_selection(
            &cur_req.item,
            cur_req.game,
            &unique_name,
            &mut next,
            cur_req.price_index.as_deref(),
        );
        search_result.set(None);
        searched_filters.set(None);
        baseline_median.set(None);
        result_relaxed.set(false);
        auto_triggered.set(true);
        filters.set(next.clone());
        caches_for_unid.set(seq_for_unid, build_cache_snapshot());
        run_search.call(OverlaySearchDispatch {
            filters: next,
            preset: None,
            debounce_ms: 0,
            force: true,
            allow_auto_relax: false,
        });
    });

    let caches_for_what_if = caches.clone();
    let seq_for_what_if = req.seq;
    let on_pick_what_if = EventHandler::new(move |preset_opt: Option<WhatIfPreset>| {
        if let Some(preset) = preset_opt {
            if *cooldown_secs.peek() > 0 {
                return;
            }
            let existing =
                saved_base_filters
                    .peek()
                    .clone()
                    .map(|base_filters| WhatIfBaselineSnapshot {
                        base_filters,
                        baseline_result: baseline_result.peek().clone(),
                        baseline_searched_filters: baseline_searched_filters.peek().clone(),
                        baseline_median: *baseline_median.peek(),
                    });
            let cur_req = req_sig.peek().clone();
            let effective_tier = if preset == WhatIfPreset::Poe2ArtificerIronRunes {
                let resolved = default_poe2_iron_rune_tier(&cur_req.item, *iron_rune_tier.peek());
                iron_rune_tier.set(resolved);
                resolved
            } else {
                *iron_rune_tier.peek()
            };
            let (next_f, snap) = enter_what_if_snapshot(
                existing,
                &filters.peek(),
                search_result.peek().as_ref(),
                searched_filters.peek().as_ref(),
                *baseline_median.peek(),
                preset,
                WhatIfApplyCtx {
                    item: &cur_req.item,
                    game: cur_req.game,
                    roll_tolerance_pct: cur_req.roll_tolerance_pct,
                    rune_tier: effective_tier,
                },
            );
            saved_base_filters.set(Some(snap.base_filters));
            baseline_result.set(snap.baseline_result);
            baseline_searched_filters.set(snap.baseline_searched_filters);
            baseline_median.set(snap.baseline_median);
            auto_triggered.set(true);
            active_preset.set(Some(preset));
            filters.set(next_f.clone());
            caches_for_what_if.set(seq_for_what_if, build_cache_snapshot());
            run_search.call(OverlaySearchDispatch {
                filters: next_f,
                preset: Some(preset),
                debounce_ms: 0,
                force: true,
                allow_auto_relax: false,
            });
        } else {
            if let Some(prev) = search_task.write().take() {
                prev.cancel();
            }
            if let Some(prev_more) = load_more_task.write().take() {
                prev_more.cancel();
            }
            let next_seq = search_seq.peek().wrapping_add(1);
            search_seq.set(next_seq);
            pending_search_filters.set(None);
            queued_secs.set(None);
            searching.set(false);
            loading_more.set(false);
            loading_more_queued_secs.set(None);
            search_error.set(None);

            let (restored_filters, restored_res, restored_sf, currency_diverged) =
                exit_what_if_snapshot(
                    saved_base_filters.write().take(),
                    baseline_result.write().take(),
                    baseline_searched_filters.write().take(),
                    &filters.peek(),
                );

            active_preset.set(None);
            result_preset.set(None);
            hide_comp_drawer.call(true);
            filters.set(restored_filters.clone());
            search_result.set(restored_res);
            searched_filters.set(restored_sf);
            caches_for_what_if.set(seq_for_what_if, build_cache_snapshot());
            if currency_diverged {
                run_search.call(OverlaySearchDispatch {
                    filters: restored_filters,
                    preset: None,
                    debounce_ms: 0,
                    force: false,
                    allow_auto_relax: false,
                });
            }
        }
    });

    let caches_for_tier = caches.clone();
    let seq_for_tier = req.seq;
    let on_select_rune_tier = EventHandler::new(move |tier: IronRuneTier| {
        if *cooldown_secs.peek() > 0 {
            return;
        }
        let cur_req = req_sig.peek().clone();
        if !poe2_iron_rune_tier_upgrades_item(&cur_req.item, tier) {
            return;
        }
        iron_rune_tier.set(tier);
        if *active_preset.peek() == Some(WhatIfPreset::Poe2ArtificerIronRunes) {
            let base = saved_base_filters
                .peek()
                .clone()
                .unwrap_or_else(|| filters.peek().clone());
            let next_f = apply_what_if_for_item(
                &cur_req.item,
                &base,
                WhatIfPreset::Poe2ArtificerIronRunes,
                cur_req.game,
                cur_req.roll_tolerance_pct,
                tier,
            );
            result_preset.set(None);
            filters.set(next_f.clone());
            caches_for_tier.set(seq_for_tier, build_cache_snapshot());
            run_search.call(OverlaySearchDispatch {
                filters: next_f,
                preset: Some(WhatIfPreset::Poe2ArtificerIronRunes),
                debounce_ms: 0,
                force: true,
                allow_auto_relax: false,
            });
        }
    });

    let comp_for_hover = comp_drawer.clone();
    let ov_win_for_hover = ov_win.clone();
    let hover_listing_handler = EventHandler::new(move |ev: Option<ListingHoverEvent>| {
        if locked_listing.peek().is_some() {
            return;
        }
        if let Some(prev) = comp_hover_task.write().take() {
            prev.cancel();
        }
        if let Some(hover_ev) = ev {
            row_hovered.set(true);
            let already_open = comp_for_hover.request_tx.borrow().is_some();
            let in_corridor = already_open
                && hover_ev
                    .prev_pointer
                    .zip(hover_ev.pointer)
                    .zip(*last_comp_span.peek())
                    .is_some_and(|((prev_pt, curr_pt), (side, top_y, bot_y))| {
                        is_moving_toward_drawer(
                            prev_pt,
                            curr_pt,
                            side,
                            *effective_width_sig.peek(),
                            top_y,
                            bot_y,
                        )
                    });
            let delay_ms = if in_corridor {
                COMP_TRIANGLE_HOLD_MS
            } else if already_open || hover_ev.pointer.is_none() {
                0
            } else {
                COMP_HOVER_OPEN_DELAY_MS
            };
            let listing = hover_ev.listing;
            let row_top_logical = hover_ev.row_top_logical;
            if delay_ms == 0 {
                send_comp_drawer.call((listing, row_top_logical, false));
            } else {
                let task = spawn(async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if *row_hovered.peek() && locked_listing.peek().is_none() {
                        send_comp_drawer.call((listing, row_top_logical, false));
                    }
                });
                comp_hover_task.set(Some(task));
            }
        } else {
            row_hovered.set(false);
            if comp_for_hover.request_tx.borrow().is_some() {
                let comp_close = comp_for_hover.clone();
                let win_close = ov_win_for_hover.clone();
                let task = spawn(async move {
                    tokio::time::sleep(Duration::from_millis(COMP_HOVER_CLOSE_GRACE_MS)).await;
                    if locked_listing.peek().is_none()
                        && !*row_hovered.peek()
                        && !comp_close.drawer_hovered.load(Ordering::Acquire)
                    {
                        if win_close.is_visible()
                            && comp_close.drawer_focused.load(Ordering::Acquire)
                        {
                            win_close.set_focus();
                        }
                        if hovered_listing_id.peek().is_some() {
                            hovered_listing_id.set(None);
                        }
                        active_comp_session.set(None);
                        last_comp_span.set(None);
                        comp_close.hide();
                    }
                });
                comp_hover_task.set(Some(task));
            }
        }
    });

    let lock_listing_handler = EventHandler::new(move |ev: Option<(TradeListing, f64)>| {
        if let Some(prev) = comp_hover_task.write().take() {
            prev.cancel();
        }
        if let Some((listing, row_top_logical)) = ev {
            let already_locked_same = locked_listing
                .peek()
                .as_ref()
                .is_some_and(|(cur, _)| cur.id == listing.id);
            if already_locked_same {
                hide_comp_drawer.call(true);
            } else {
                locked_listing.set(Some((listing.clone(), row_top_logical)));
                send_comp_drawer.call((listing, row_top_logical, true));
            }
        } else {
            hide_comp_drawer.call(true);
        }
    });

    let invalid_range = has_invalid_mod_range(&cur_filters);
    let filters_stale = is_overlay_filters_stale(
        &req.item,
        game,
        cur_res.is_some(),
        searching() || queued.is_some(),
        searched_filters().as_ref(),
        pending_search_filters().as_ref(),
        &cur_filters,
    );
    let stale_banner_phase = use_presence(filters_stale && cur_res.is_some(), DEFAULT_EXIT_MS);
    let is_pending_debounce = pending_search_filters().is_some();
    let listings_dimmed =
        filters_stale || is_pending_debounce || (what_if_active && !what_if_ready);
    let listings_seam_cls = if show_mod_deck {
        "border-t border-line-strong pt-3 space-y-1.5"
    } else {
        "space-y-1.5"
    };
    let listings_el = cur_res.clone().map(|res| {
        let stale_exiting = stale_banner_phase.is_exiting();
        rsx! {
            div {
                class: "{listings_seam_cls}",
                "data-ov-section": "listings",
                if stale_banner_phase.is_mounted() {
                    div {
                        class: "banner-slot",
                        style: "--banner-gap: 0px;",
                        "data-state": stale_banner_phase.data_state(),
                        aria_hidden: if stale_exiting { Some("true") } else { None },
                        "inert": stale_exiting.then_some(""),
                        div { class: "banner-slot-inner",
                            div {
                                role: if stale_exiting { None } else { Some("status") },
                                class: "banner-reveal flex items-center justify-between gap-2 rounded-sm border border-warn-edge bg-raised px-2.5 py-1 text-xs text-warn",
                                span { class: "inline-flex items-center gap-1.5",
                                    Glyph { kind: GlyphKind::Warn, size: 12 }
                                    span { "Filters changed" }
                                }
                                button {
                                    r#type: "button",
                                    class: "inline-action-btn nums",
                                    disabled: stale_exiting || cd > 0 || invalid_range,
                                    "data-cooldown": (cd > 0).to_string(),
                                    title: if invalid_range {
                                        "Minimum value cannot exceed maximum value."
                                    } else if cd > 0 {
                                        "Trade site rate limit active"
                                    } else {
                                        "Search live trade listings with updated filters"
                                    },
                                    onclick: move |_| {
                                        run_search.call(OverlaySearchDispatch {
                                            filters: filters.peek().clone(),
                                            preset: *active_preset.peek(),
                                            debounce_ms: 0,
                                            force: true,
                                            allow_auto_relax: false,
                                        });
                                    },
                                    if cd > 0 { "Wait {cd}s" } else { "Search" }
                                }
                            }
                        }
                    }
                }
                div { class: if listings_dimmed { "listings-dim-after" } else { "listings-dim-wrap" },
                    ListingsTape {
                        result: res,
                        base_unit: base_unit.clone(),
                        divine_in_base: divine_rate,
                        compact: compact_ui,
                        show_trade_button: false,
                        travel_ctx: req.trade_client.clone().map(|tc| (tc, game)),
                        currency_filter: Some((game, cur_filters.price_currency.clone())),
                        on_currency_change: Some(currency_change_handler),
                        hovered_listing_id: Some(hovered_listing_id),
                        locked_listing_id: locked_listing().map(|(l, _)| l.id),
                        on_hover_listing: Some(hover_listing_handler),
                        on_lock_listing: Some(lock_listing_handler),
                        preview_limit: compact_ui.then_some(5),
                        loading_more: loading_more(),
                        loading_more_queued_secs: loading_more_queued_secs(),
                        cooldown_secs: cd.max(fetch_cooldown_secs()),
                        relaxed: result_relaxed() && cur_preset.is_none(),
                        on_load_more: (!compact_ui).then_some(on_load_more),
                        on_loosen_filters: loosen_handler,
                        on_error: Some(EventHandler::new({
                            let notif_tape = comp_drawer.notif_sender.clone();
                            move |err: ListingsTapeError| match err {
                                ListingsTapeError::Clipboard => {
                                    search_error.set(Some("Could not access clipboard.".to_owned()));
                                    notif_tape.emit(clipboard_error_alert());
                                }
                                ListingsTapeError::Browser(msg) => {
                                    search_error.set(Some(msg.clone()));
                                    notif_tape.emit(system_warning(msg, None, false));
                                }
                            }
                        })),
                        on_travel_error: Some(EventHandler::new(move |msg: String| {
                            travel_error.set(Some(msg));
                        })),
                        on_travel_success: Some(EventHandler::new(move |()| {
                            travel_error.set(None);
                        })),
                    }
                }
            }
        }
    });

    let top_hook = matched.and_then(|m| best_positive_hook(&m.profit_hooks));
    let has_top_hook = top_hook.is_some();
    let extra_hooks = matched.map_or(0, |m| m.profit_hooks.len().saturating_sub(1));
    let unique_vaal_hook = if game == Game::Poe2 {
        let baseline_unique_price = if what_if_active {
            effective_baseline_median
        } else {
            live_median.or(index_val)
        };
        baseline_unique_price.and_then(|price| {
            let live_prices = req
                .price_index
                .as_deref()
                .map(extract_live_prices_from_lookup);
            evaluate_price_check_unique_hook(
                &req.item,
                price,
                live_prices.as_ref(),
                Some(1.0),
                true,
            )
        })
    } else {
        None
    };
    let cur_err = search_error();
    let cur_travel_err = travel_error();
    let present_err = use_presence_value(cur_err, DEFAULT_EXIT_MS);
    let present_travel_err = use_presence_value(cur_travel_err, DEFAULT_EXIT_MS);
    let poe2_tablet_relic_triage = if game == Game::Poe2 {
        evaluate_tablet_or_relic(&req.item)
    } else {
        None
    };
    let has_unique_vaal_hook = unique_vaal_hook.is_some();
    let has_tablet_relic_triage = poe2_tablet_relic_triage.is_some();
    let has_unid_picker = unid_candidates.len() > 1;
    let has_unid_id_strip = unid_id_assessment.is_some();
    let has_body_content = has_unid_picker
        || has_unid_id_strip
        || top_hook.is_some()
        || has_unique_vaal_hook
        || has_tablet_relic_triage
        || present_err.is_some()
        || present_travel_err.is_some()
        || listings_el.is_some()
        || show_mod_deck;
    let glance_border = if has_body_content {
        "border-b border-line-strong"
    } else {
        ""
    };
    let glance_band_cls = if compact_ui {
        format!("relative shrink-0 {glance_border} bg-elevated px-3 py-2 space-y-2")
    } else {
        format!("relative shrink-0 {glance_border} bg-elevated px-4 py-3 space-y-3")
    };
    let meta_lbl_cls = "label-sc shrink-0";
    let glance_num_cls = "figure-glance text-value";
    let glance_unit_cls = if compact_ui {
        "text-sm font-normal text-muted"
    } else {
        "text-base font-normal text-muted"
    };
    let glance_sec_cls = if compact_ui {
        "text-xs text-muted"
    } else {
        "text-sm text-muted"
    };
    let glance_tot_cls = if compact_ui {
        "text-xs font-medium text-body"
    } else {
        "text-sm font-medium text-body"
    };
    let ext_btn_cls = if compact_ui {
        "btn-ghost h-7 w-7 p-0"
    } else {
        "btn-ghost h-[30px] w-[30px] p-0"
    };
    let search_btn_cls = if compact_ui {
        "btn-bronze h-7 min-w-[88px] px-2.5 text-xs nums"
    } else {
        "btn-bronze h-[30px] min-w-[88px] px-3 text-xs nums"
    };
    let body_cls = if compact_ui {
        "min-h-0 flex-1 overflow-y-auto overscroll-contain px-3 py-2"
    } else {
        "min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 py-3"
    };
    let body_inner_cls = if compact_ui { "space-y-3" } else { "space-y-4" };
    let progress_phase = if is_pending_debounce {
        "pending"
    } else if searching() || queued.is_some() {
        "active"
    } else {
        "idle"
    };
    let progress_key = if is_pending_debounce {
        format!("pb-{}", search_seq())
    } else {
        "pb-steady".to_owned()
    };
    let hero_dim_cls = if is_pending_debounce || filters_stale || (what_if_active && !what_if_ready)
    {
        "glance-hero-dim"
    } else {
        "glance-hero-wrap"
    };
    let hero_tint_cls = if tint_gen() > 0 { "changed-tint" } else { "" };
    let hero_val_key = format!("gv-{}-{}", req.seq, tint_gen());
    let show_index_change_24h = !what_if_active && live_median.is_none() && native_live.is_none();
    let index_change_24h = if show_index_change_24h {
        matched.and_then(|m| m.change_24h)
    } else {
        None
    };

    let history_swap_cls = if history_swap_key.is_some() {
        "comp-swap-fade flex min-h-0 flex-1 flex-col overflow-hidden"
    } else {
        "flex min-h-0 flex-1 flex-col overflow-hidden"
    };

    rsx! {
        div { class: "{history_swap_cls}", "data-ov-part": "shell",
        // Draggable rarity-accented header
        header {
            class: "shrink-0 cursor-grab active:cursor-grabbing",
            "data-ov-part": "header",
            onmousedown: move |ev| {
                if ev.trigger_button() == Some(MouseButton::Primary) {
                    on_drag.call(());
                }
            },
            RarityHeader {
                item: req.item.clone(),
                icon_file: header_icon,
                client: req.api_client.clone(),
                resolved_unique_name: resolved_unique_name.clone(),
                unidentified_preselect: awaiting_unid_pick,
                compact: compact_ui,
                narrow: narrow_ui,
                is_page_heading: true,
                danger_tags: req.danger_tags.clone(),
                actions: Some(header_actions),
            }
        }

        main {
            class: "flex min-h-0 flex-1 flex-col overflow-hidden",
            "data-ov-part": "main",
            aria_label: "Price check details",
        span {
            class: "sr-only",
            role: "status",
            aria_live: "polite",
            aria_atomic: "true",
            "{search_announcement}"
        }
        span {
            class: "sr-only",
            role: "status",
            aria_live: "polite",
            aria_atomic: "true",
            "{cooldown_announcement}"
        }
        // Glance valuation band
        div {
            class: "{glance_band_cls}",
            "data-ov-part": "glance",
            div { class: "flex flex-wrap items-center justify-between gap-x-3 gap-y-2",
                div {
                    class: if compact_ui {
                        "min-w-0 flex-1"
                    } else {
                        "min-w-[168px] flex-1"
                    },
                    // Locked <=2-chunk 11px uppercase eyebrow (strict flex-nowrap in <416px narrow tier)
                    div {
                        class: if narrow_ui {
                            "flex flex-nowrap items-center gap-x-1.5 overflow-hidden min-w-0"
                        } else {
                            "flex flex-wrap items-center gap-x-1.5 gap-y-0.5 min-w-0"
                        },
                        span {
                            class: if what_if_active {
                                "{meta_lbl_cls} text-title"
                            } else {
                                "{meta_lbl_cls}"
                            },
                            "{source_lbl}"
                        }
                        if let Some(ref fresh) = index_freshness {
                            span { class: "text-faint/60 shrink-0", "aria-hidden": "true", "·" }
                            span {
                                class: if fresh.stale {
                                    "label-sc nums inline-flex shrink-0 items-center gap-1 text-stale"
                                } else {
                                    "label-sc nums shrink-0 text-faint"
                                },
                                if fresh.stale {
                                    Glyph { kind: GlyphKind::Clock, size: 10 }
                                }
                                span { "{compact_eyebrow_age(fresh)}" }
                            }
                        } else if let Some(ref quota_txt) = low_quota_label {
                            span { class: "text-faint/60 shrink-0", "aria-hidden": "true", "·" }
                            span {
                                class: "label-sc nums inline-flex shrink-0 items-center gap-1 text-warn",
                                title: "Remaining GGG trade search quota in the current window",
                                Glyph { kind: GlyphKind::Warn, size: 10 }
                                span { "{quota_txt}" }
                            }
                        } else if !req.league.is_empty() {
                            span { class: "text-faint/60 shrink-0", "aria-hidden": "true", "·" }
                            span { class: "label-sc truncate text-faint", "{req.league}" }
                        }
                    }
                    div { class: "{hero_dim_cls}",
                        if what_if_active && !what_if_ready {
                            div { class: "mt-0.5 flex h-8 items-center",
                                if searching() || queued.is_some() {
                                    div {
                                        class: "skeleton-bar h-6 w-28",
                                        "aria-label": "{glance_empty_status(searching(), queued, None)}",
                                    }
                                } else {
                                    span { class: "text-sm leading-8 text-muted",
                                        "{glance_empty_status(searching(), queued, None)}"
                                    }
                                }
                            }
                        } else if what_if_ready {
                            if let Some(val) = live_median {
                                {
                                    let (num, unit, sec) =
                                        format_dual_price_parts(val, &base_unit, divine_rate);
                                    let what_if_cmp = effective_baseline_median.map(|b| {
                                        format_what_if_delta_and_base(
                                            val,
                                            b,
                                            &base_unit,
                                            divine_rate,
                                        )
                                    });
                                    rsx! {
                                        for hk in [hero_val_key.clone()] {
                                            div {
                                                key: "{hk}",
                                                class: "nums mt-0.5 flex flex-wrap items-baseline gap-x-2 gap-y-0.5",
                                                span { class: "inline-flex items-baseline gap-1 {hero_tint_cls}",
                                                    span { class: "{glance_num_cls}", "{num}" }
                                                    span { class: "{glance_unit_cls}", "{unit}" }
                                                }
                                                if let Some((diff, ref diff_unit, ref from_lbl)) = what_if_cmp {
                                                    SignedFigure {
                                                        value: diff,
                                                        unit: diff_unit.clone(),
                                                        size: FigureSize::Cell,
                                                    }
                                                    span {
                                                        class: "{glance_sec_cls}",
                                                        title: "Baseline As-Is median",
                                                        "{from_lbl}"
                                                    }
                                                } else if let Some(ref s) = sec {
                                                    span { class: "{glance_sec_cls}", "{s}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            } else if let Some((amt, ref slug)) = native_live {
                                {
                                    let (num, unit) = format_native_price_parts(amt, slug);
                                    rsx! {
                                        for hk in [hero_val_key.clone()] {
                                            div {
                                                key: "{hk}",
                                                class: "nums mt-0.5 flex flex-wrap items-baseline gap-x-2 gap-y-0.5",
                                                span { class: "inline-flex items-baseline gap-1 {hero_tint_cls}",
                                                    span { class: "{glance_num_cls}", "{num}" }
                                                    span { class: "{glance_unit_cls}", "{unit}" }
                                                }
                                                if let Some(base_val) = effective_baseline_median {
                                                    {
                                                        let (b_num, b_unit, _) = format_dual_price_parts(
                                                            base_val,
                                                            &base_unit,
                                                            divine_rate,
                                                        );
                                                        let from_txt = if b_unit == unit {
                                                            format!("from {b_num}")
                                                        } else {
                                                            format!("from {b_num} {b_unit}")
                                                        };
                                                        rsx! {
                                                            span {
                                                                class: "{glance_sec_cls}",
                                                                title: "Baseline As-Is median",
                                                                "{from_txt}"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            } else {
                                div { class: "mt-0.5 flex h-8 items-center text-sm text-muted",
                                    "{glance_empty_status(false, None, cur_res.as_ref().map(|r| r.total))}"
                                }
                            }
                        } else if let Some(val) = live_median {
                            {
                                let (num, unit, sec) =
                                    format_dual_price_parts(val, &base_unit, divine_rate);
                                rsx! {
                                    for hk in [hero_val_key.clone()] {
                                        div {
                                            key: "{hk}",
                                            class: "nums mt-0.5 flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5",
                                            span { class: "inline-flex items-baseline gap-1 {hero_tint_cls}",
                                                span { class: "{glance_num_cls}", "{num}" }
                                                span { class: "{glance_unit_cls}", "{unit}" }
                                            }
                                            if let Some(ref s) = sec {
                                                span { class: "{glance_sec_cls}", "{s}" }
                                            }
                                            if let Some(ref tot) = stack_total {
                                                span { class: "{glance_tot_cls}", "{tot}" }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if let Some((amt, ref slug)) = native_live {
                            {
                                let (num, unit) = format_native_price_parts(amt, slug);
                                rsx! {
                                    for hk in [hero_val_key.clone()] {
                                        div {
                                            key: "{hk}",
                                            class: "nums mt-0.5 flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5",
                                            span { class: "inline-flex items-baseline gap-1 {hero_tint_cls}",
                                                span { class: "{glance_num_cls}", "{num}" }
                                                span { class: "{glance_unit_cls}", "{unit}" }
                                            }
                                            if let Some(ref tot) = stack_total {
                                                span { class: "{glance_tot_cls}", "{tot}" }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if let Some(val) = index_val {
                            {
                                let (num, unit, sec) =
                                    format_dual_price_parts(val, &base_unit, divine_rate);
                                rsx! {
                                    div { class: "nums mt-0.5 flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5",
                                        span { class: "inline-flex items-baseline gap-1",
                                            span { class: "{glance_num_cls}", "{num}" }
                                            span { class: "{glance_unit_cls}", "{unit}" }
                                        }
                                        if let Some(ch) = index_change_24h {
                                            SignedPercent { ratio: ch, size: FigureSize::Cell }
                                        }
                                        if let Some(s) = sec {
                                            span { class: "{glance_sec_cls}", "{s}" }
                                        }
                                        if let Some(ref tot) = stack_total {
                                            span { class: "{glance_tot_cls}", "{tot}" }
                                        }
                                    }
                                }
                            }
                        } else if searching() || queued.is_some() || is_pending_debounce {
                            div { class: "mt-0.5 flex h-8 items-center",
                                div {
                                    class: "skeleton-bar h-6 w-28",
                                    "aria-label": "{glance_empty_status(searching(), queued, None)}",
                                }
                            }
                        } else {
                            div { class: "mt-0.5 flex h-8 items-center text-sm text-muted",
                                if awaiting_unid_pick && cur_res.is_none() {
                                    "Select unique below"
                                } else {
                                    "{glance_empty_status(false, None, cur_res.as_ref().map(|r| r.total))}"
                                }
                            }
                        }
                    }
                }
                div {
                    class: if compact_ui {
                        "flex shrink-0 items-center gap-1.5"
                    } else {
                        "flex shrink-0 items-center gap-2"
                    },
                    if !narrow_ui && !spark_points.is_empty() {
                        SparklineSvg {
                            points: spark_points,
                            width: if compact_ui { 72 } else { 88 },
                            height: if compact_ui { 24 } else { 28 },
                            change_24h: matched.and_then(|m| m.change_24h),
                            unit: base_unit.clone(),
                        }
                    }
                    button {
                        r#type: "button",
                        class: "{ext_btn_cls}",
                        disabled: req.league.is_empty(),
                        title: if req.league.is_empty() {
                            "No active league"
                        } else {
                            "Open query on pathofexile.com"
                        },
                        aria_label: "Open query on pathofexile.com",
                        onclick: move |_| {
                            let url = resolve_overlay_trade_url(
                                &req_sig.peek(),
                                &filters.peek(),
                                search_result.peek().as_ref(),
                                searched_filters.peek().as_ref(),
                            );
                            if let Err(err) = open_trade_url(&url) {
                                search_error.set(Some(err));
                            }
                        },
                        Glyph {
                            kind: GlyphKind::External,
                            size: if compact_ui { 12 } else { 14 },
                        }
                    }
                    button {
                        r#type: "button",
                        class: "{search_btn_cls}",
                        "data-cooldown": (queued.is_some() || cd > 0).to_string(),
                        title: if req.league.is_empty() {
                            "No active league"
                        } else if invalid_range {
                            "Minimum value cannot exceed maximum value."
                        } else if queued.is_some() {
                            "Queued for next trade API slot"
                        } else if cd > 0 {
                            "Trade site rate limit active"
                        } else {
                            "Search now (Ctrl+Enter)"
                        },
                        aria_label: "Search live trade listings",
                        disabled: searching()
                            || queued.is_some()
                            || cd > 0
                            || req.league.is_empty()
                            || invalid_range,
                        onclick: move |_| {
                            run_search.call(OverlaySearchDispatch {
                                filters: filters.peek().clone(),
                                preset: *active_preset.peek(),
                                debounce_ms: 0,
                                force: true,
                                allow_auto_relax: false,
                            });
                        },
                        Glyph {
                            kind: GlyphKind::Search,
                            size: if compact_ui { 12 } else { 13 },
                        }
                        span {
                            if let Some(q) = queued {
                                "Queued {q}s"
                            } else if searching() {
                                "Searching…"
                            } else if cd > 0 {
                                "Wait {cd}s"
                            } else {
                                "Search"
                            }
                        }
                    }
                }
            }

            if let Some(m) = matched
                && (m.exchange_buy.is_some() || m.exchange_sell.is_some() || m.market_id.is_some())
            {
                {
                    let has_rates = m.exchange_buy.is_some() || m.exchange_sell.is_some();
                    let ex_cols = if m.exchange_buy.is_some() && m.exchange_sell.is_some() {
                        "grid-cols-2"
                    } else {
                        "grid-cols-1"
                    };
                    let ex_gap = if compact_ui { "gap-1.5" } else { "gap-2" };
                    rsx! {
                        div {
                            class: if has_rates {
                                "flex items-stretch {ex_gap}"
                            } else {
                                "flex items-center justify-end"
                            },
                            if has_rates {
                                div {
                                    class: if compact_ui {
                                        "grid min-w-0 flex-1 {ex_cols} gap-1.5"
                                    } else {
                                        "grid min-w-0 flex-1 {ex_cols} gap-2.5"
                                    },
                                    if let Some(buy) = m.exchange_buy {
                                        div {
                                            class: if compact_ui {
                                                "step-buy flex min-w-0 items-baseline justify-between gap-1.5 px-2 py-1"
                                            } else {
                                                "step-buy flex min-w-0 items-baseline justify-between gap-2 px-3 py-2"
                                            },
                                            span { class: "label-sc shrink-0 text-buy", "Buy" }
                                            span {
                                                class: if compact_ui {
                                                    "nums truncate text-xs font-medium text-value"
                                                } else {
                                                    "nums truncate text-sm font-medium text-value"
                                                },
                                                title: format!("{} {}", format_clean_amount(buy), base_unit),
                                                "{format_clean_amount(buy)} {base_unit}"
                                            }
                                        }
                                    }
                                    if let Some(sell) = m.exchange_sell {
                                        div {
                                            class: if compact_ui {
                                                "step-sell flex min-w-0 items-baseline justify-between gap-1.5 px-2 py-1"
                                            } else {
                                                "step-sell flex min-w-0 items-baseline justify-between gap-2 px-3 py-2"
                                            },
                                            span { class: "label-sc shrink-0 text-sell", "Sell" }
                                            span {
                                                class: if compact_ui {
                                                    "nums truncate text-xs font-medium text-value"
                                                } else {
                                                    "nums truncate text-sm font-medium text-value"
                                                },
                                                title: format!("{} {}", format_clean_amount(sell), base_unit),
                                                "{format_clean_amount(sell)} {base_unit}"
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(mid) = m.market_id {
                                button {
                                    r#type: "button",
                                    class: if has_rates {
                                        "inline-action-btn h-auto shrink-0 px-2.5"
                                    } else {
                                        "inline-action-btn shrink-0 px-2.5"
                                    },
                                    title: "Open in Exchange",
                                    aria_label: "Open in Exchange",
                                    onclick: move |_| {
                                        on_open_hook.call(MarketNavTarget {
                                            tool: ToolId::Exchange,
                                            market_id: Some(mid),
                                        });
                                    },
                                    span { "Exchange" }
                                    Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                }
                            }
                        }
                    }
                }
            }

            if req.poeprices_enabled && !what_if_active {
                PoePricesEstimateStrip {
                    estimate: poeprices_estimate()
                        .map(|e| e.with_price_index(req.price_index.as_deref())),
                    loading: poeprices_loading(),
                    base_unit: base_unit.clone(),
                    divine_in_base: divine_rate,
                    compact: compact_ui,
                }
            }

            // Continuous 2px debounce/search progress rail along the bottom edge
            div { class: "glance-progress-rail", "aria-hidden": "true",
                for pk in [progress_key] {
                    div {
                        key: "{pk}",
                        class: "glance-progress-bar",
                        "data-phase": "{progress_phase}",
                        style: "--pending-dur: {pending_dur_ms()}ms;",
                    }
                }
            }
        }

        // Scrollable body: profit hook + error + What-If + mod deck + live listings
        if has_body_content {
            div {
                class: "{body_cls}",
                "data-ov-part": "body",
                div {
                    class: "{body_inner_cls}",
                    "data-ov-part": "body-inner",
                    if has_unid_picker {
                        UnidUniquePickerStrip {
                            candidates: unid_candidates.clone(),
                            selected: resolved_unique_name.clone(),
                            base_unit: base_unit.clone(),
                            divine_in_base: divine_rate,
                            client: req.api_client.clone(),
                            compact: compact_ui,
                            on_select: on_select_unid_unique,
                        }
                    }

                    if let Some(assessment) = unid_id_assessment {
                        UnidIdWorthStrip {
                            assessment,
                            base_unit: base_unit.clone(),
                            divine_in_base: divine_rate,
                            client: req.api_client.clone(),
                            fallback_icon_file: resolved_icon.clone(),
                            compact: compact_ui,
                        }
                    }

                    if let Some(hook) = top_hook {
                        ProfitHookStrip {
                            hook,
                            base_unit: base_unit.clone(),
                            divine_in_base: divine_rate,
                            extra_hooks,
                            on_open_more: Some(EventHandler::new(move |()| {
                                on_open_app.call((true, Box::new(build_handoff_snapshot())));
                            })),
                            on_open: move |h: ProfitHook| {
                                on_open_hook.call(profit_hook_target(&h, game));
                            },
                        }
                    }

                    if let Some(vaal_hook) = unique_vaal_hook {
                        UniqueVaalHookStrip {
                            hook: vaal_hook,
                            base_unit: base_unit.clone(),
                            divine_in_base: divine_rate,
                            compact: compact_ui,
                            on_open: move |prefill: Poe2CorruptionPrefill| {
                                on_open_poe2_corruption.call(prefill);
                            },
                        }
                    }

                    if let Some(triage) = poe2_tablet_relic_triage {
                        TabletRelicTriageStrip {
                            triage,
                            compact: compact_ui,
                        }
                    }

                    for (err_idx, (err_key, (err, err_phase))) in present_err
                        .map(|p| ("search", p))
                        .into_iter()
                        .chain(present_travel_err.map(|p| ("travel", p)))
                        .enumerate()
                    {
                        {
                            let exiting = err_phase.is_exiting();
                            let is_first_child = !has_unid_picker
                                && !has_unid_id_strip
                                && !has_top_hook
                                && !has_unique_vaal_hook
                                && !has_tablet_relic_triage
                                && err_idx == 0;
                            let err_gap = if is_first_child {
                                "--banner-gap: 0px;"
                            } else if compact_ui {
                                "--banner-gap: 0.75rem;"
                            } else {
                                "--banner-gap: 1rem;"
                            };
                            let is_settings_err =
                                err.contains("POESESSID") || err.contains("Settings");
                            rsx! {
                                div {
                                    key: "ov-err-{err_key}",
                                    class: "banner-slot",
                                    style: "{err_gap}",
                                    "data-state": err_phase.data_state(),
                                    aria_hidden: if exiting { Some("true") } else { None },
                                    "inert": exiting.then_some(""),
                                    div { class: "banner-slot-inner",
                                        div {
                                            role: if exiting { None } else { Some("alert") },
                                            class: "banner-reveal flex items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-2.5 py-1.5 text-xs text-danger-text select-text",
                                            div { class: "flex min-w-0 items-center gap-1.5",
                                                Glyph { kind: GlyphKind::Warn, size: 12 }
                                                span { class: "break-words", "{err}" }
                                            }
                                            if is_settings_err {
                                                button {
                                                    r#type: "button",
                                                    class: "inline-action-btn shrink-0 select-none",
                                                    disabled: exiting,
                                                    onclick: move |_| on_open_settings.call(()),
                                                    "Settings"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if !what_if_presets.is_empty() {
                        {
                            let cur_rune_tier = iron_rune_tier();
                            let poe2_upgrade_est = match (game, cur_preset, price_resp) {
                                (Game::Poe2, Some(p), Some(resp)) if p.is_poe2_upgrade() => {
                                    estimate_poe2_what_if_upgrade_cost(
                                        &req.item,
                                        p,
                                        cur_rune_tier,
                                        resp,
                                    )
                                }
                                _ => None,
                            };
                            rsx! {
                                div {
                                    class: "space-y-1.5",
                                    "data-ov-section": "what-if",
                                    div {
                                        role: "group",
                                        aria_label: "What-If presets",
                                        class: if compact_ui {
                                            "mod-deck-compact flex flex-wrap items-center gap-1.5"
                                        } else {
                                            "flex flex-wrap items-center gap-1.5"
                                        },
                                        span { class: "label-sc mr-0.5", "What-If" }
                                        for preset in what_if_presets {
                                            {
                                                let is_on = cur_preset == Some(preset);
                                                let blocked_by_cd = cd > 0 && !is_on;
                                                rsx! {
                                                    button {
                                                        key: "{preset.label()}",
                                                        r#type: "button",
                                                        class: "pill-toggle nums",
                                                        disabled: req.league.is_empty() || blocked_by_cd,
                                                        "data-cooldown": blocked_by_cd.to_string(),
                                                        title: if req.league.is_empty() {
                                                            "No active league".to_owned()
                                                        } else if blocked_by_cd {
                                                            format!("Wait {cd}s")
                                                        } else if is_on {
                                                            "Clear What-If preset".to_owned()
                                                        } else {
                                                            "Preview What-If market value".to_owned()
                                                        },
                                                        aria_pressed: is_on.to_string(),
                                                        onclick: move |_| {
                                                            on_pick_what_if.call(if is_on { None } else { Some(preset) });
                                                        },
                                                        if blocked_by_cd {
                                                            "{preset.label()} · Wait {cd}s"
                                                        } else {
                                                            "{preset.label()}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some(p) = cur_preset.filter(|p| p.is_poe2_upgrade()) {
                                        Poe2UpgradeStrip {
                                            preset: p,
                                            rune_tier: cur_rune_tier,
                                            upgradable_tiers: IronRuneTier::ALL.map(|t| {
                                                poe2_iron_rune_tier_upgrades_item(&req.item, t)
                                            }),
                                            estimate: poe2_upgrade_est,
                                            baseline_median: effective_baseline_median,
                                            current_median: if what_if_ready { live_median } else { None },
                                            loading: what_if_active && !what_if_ready,
                                            cooldown_secs: cd,
                                            divine_rate,
                                            base_unit: base_unit.clone(),
                                            compact: compact_ui,
                                            on_select_tier: on_select_rune_tier,
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if show_mod_deck {
                        {
                            let caches_for_reset = caches.clone();
                            let caches_for_change = caches.clone();
                            let seq_for_deck = req.seq;
                            rsx! {
                                div { "data-ov-section": "mods",
                                    ModFilterDeck {
                                        game,
                                        item: req.item.clone(),
                                        filters: cur_filters,
                                        roll_tolerance_pct: req.roll_tolerance_pct,
                                        compact: compact_ui,
                                        catalog_loaded: !req.stat_index.is_empty(),
                                        catalog_retrying: catalog_retrying(),
                                        danger_mods: Some(req.danger_mods.clone()),
                                        on_retry_catalog: Some(EventHandler::new(move |()| {
                                            if !*catalog_retrying.peek() {
                                                catalog_retrying.set(true);
                                                on_retry_catalog.call(());
                                                spawn(async move {
                                                    tokio::time::sleep(Duration::from_secs(12))
                                                        .await;
                                                    catalog_retrying.set(false);
                                                });
                                            }
                                        })),
                                        on_submit_search: Some(EventHandler::new(move |()| {
                                            run_search.call(OverlaySearchDispatch {
                                                filters: filters.peek().clone(),
                                                preset: *active_preset.peek(),
                                                debounce_ms: 0,
                                                force: true,
                                                allow_auto_relax: false,
                                            });
                                        })),
                                        on_reset_smart: Some(EventHandler::new(move |()| {
                                            let cur_req = req_sig.peek().clone();
                                            let prev_selected =
                                                filters.peek().selected_unique_name.clone();
                                            clear_what_if_for_manual_edit.call(());
                                            let mut reset = build_overlay_smart_filters(&cur_req);
                                            if reset.selected_unique_name.is_none()
                                                && let Some(ref uname) = prev_selected
                                            {
                                                apply_unid_unique_selection(
                                                    &cur_req.item,
                                                    cur_req.game,
                                                    uname,
                                                    &mut reset,
                                                    cur_req.price_index.as_deref(),
                                                );
                                                reset.auto_search = true;
                                            }
                                            filters.set(reset.clone());
                                            caches_for_reset.set(seq_for_deck, build_cache_snapshot());
                                            if reset.auto_search {
                                                run_search.call(OverlaySearchDispatch {
                                                    filters: reset,
                                                    preset: None,
                                                    debounce_ms: FilterChangeKind::Immediate
                                                        .debounce_ms()
                                                        .unwrap_or(0),
                                                    force: false,
                                                    allow_auto_relax: false,
                                                });
                                            } else {
                                                if let Some(prev) = search_task.write().take() {
                                                    prev.cancel();
                                                }
                                                if let Some(prev_more) =
                                                    load_more_task.write().take()
                                                {
                                                    prev_more.cancel();
                                                }
                                                let seq = search_seq.peek().wrapping_add(1);
                                                search_seq.set(seq);
                                                pending_search_filters.set(None);
                                                queued_secs.set(None);
                                                searching.set(false);
                                                loading_more.set(false);
                                                loading_more_queued_secs.set(None);
                                            }
                                        })),
                                        onchange: move |change: FilterChange| {
                                            clear_what_if_for_manual_edit.call(());
                                            filters.set(change.filters.clone());
                                            caches_for_change.set(seq_for_deck, build_cache_snapshot());
                                            if let Some(debounce_ms) = change.kind.debounce_ms() {
                                                run_search.call(OverlaySearchDispatch {
                                                    filters: change.filters,
                                                    preset: None,
                                                    debounce_ms,
                                                    force: false,
                                                    allow_auto_relax: false,
                                                });
                                            } else {
                                                if let Some(prev) = search_task.write().take() {
                                                    prev.cancel();
                                                }
                                                if let Some(prev_more) =
                                                    load_more_task.write().take()
                                                {
                                                    prev_more.cancel();
                                                }
                                                let seq = search_seq.peek().wrapping_add(1);
                                                search_seq.set(seq);
                                                pending_search_filters.set(None);
                                                searching.set(false);
                                                queued_secs.set(None);
                                                loading_more.set(false);
                                                loading_more_queued_secs.set(None);
                                            }
                                        },
                                    }
                                }
                            }
                        }
                    }

                    if let Some(el) = listings_el {
                        {el}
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
    use dioxus::desktop::tao::dpi::{LogicalSize, Size};
    use dioxus::desktop::tao::window::Theme;

    use super::*;

    #[test]
    fn overlay_window_builder_is_frameless_hidden_always_on_top() {
        let builder = build_overlay_window_builder();
        let attrs = &builder.window;
        assert!(!attrs.visible);
        assert!(!attrs.focused);
        assert!(!attrs.decorations);
        assert!(attrs.always_on_top);
        assert!(!attrs.resizable);
        assert_eq!(attrs.preferred_theme, Some(Theme::Dark));
        assert_eq!(
            attrs.inner_size,
            Some(Size::Logical(LogicalSize::new(
                f64::from(OVERLAY_WIDTH),
                420.0,
            )))
        );
    }

    #[test]
    fn fits_overlay_height_to_content_and_clamps_monitor_bounds() {
        let mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        // SidePanel shrinks cleanly to sparse content without moving top edge.
        let (x, y, w, h) = compute_fitted_overlay_rect(
            OverlayPlacement::SidePanel,
            (800, MONITOR_MARGIN),
            (520, 720),
            480.0,
            mon,
            1.0,
        )
        .unwrap();
        assert_eq!((x, y, w, h), (800, MONITOR_MARGIN, 520, 480));

        // SidePanel grows up to usable monitor height when listings + mods are tall.
        let (_, sy, _, sh) = compute_fitted_overlay_rect(
            OverlayPlacement::SidePanel,
            (800, MONITOR_MARGIN),
            (520, 480),
            1_400.0,
            mon,
            1.0,
        )
        .unwrap();
        assert_eq!(sy, MONITOR_MARGIN);
        assert_eq!(sh, u32::try_from(1080 - MONITOR_MARGIN * 2).unwrap());

        // NearCursor respects OVERLAY_MAX_HEIGHT and shifts upward if near bottom edge.
        let (nx, ny, nw, nh) = compute_fitted_overlay_rect(
            OverlayPlacement::NearCursor,
            (980, 750),
            (436, 280),
            900.0,
            mon,
            1.0,
        )
        .unwrap();
        assert_eq!(nx, 980);
        assert_eq!(nw, 436);
        assert_eq!(nh, u32::try_from(OVERLAY_MAX_HEIGHT).unwrap());
        assert_eq!(ny, 1080 - OVERLAY_MAX_HEIGHT - MONITOR_MARGIN);

        // 1px shrink jitter is ignored, while 1px upward growth is honored.
        assert!(
            compute_fitted_overlay_rect(
                OverlayPlacement::SidePanel,
                (800, MONITOR_MARGIN),
                (520, 480),
                479.0,
                mon,
                1.0,
            )
            .is_none()
        );
        assert_eq!(
            compute_fitted_overlay_rect(
                OverlayPlacement::SidePanel,
                (800, MONITOR_MARGIN),
                (520, 480),
                481.0,
                mon,
                1.0,
            ),
            Some((800, MONITOR_MARGIN, 520, 481))
        );
    }

    #[test]
    fn fits_overlay_height_at_fractional_hidpi_negative_monitors_and_bad_inputs() {
        let mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };

        // Fractional HiDPI scales ceil upward so physical height / scale >= logical height.
        let (_, _, _, h_125) = compute_fitted_overlay_rect(
            OverlayPlacement::SidePanel,
            (800, MONITOR_MARGIN),
            (650, 500),
            501.0,
            MonitorRect {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
            },
            1.25,
        )
        .unwrap();
        assert_eq!(h_125, 627);
        assert!(f64::from(h_125) / 1.25 >= 501.0);

        let (_, _, _, h_175) = compute_fitted_overlay_rect(
            OverlayPlacement::SidePanel,
            (800, MONITOR_MARGIN),
            (910, 700),
            503.0,
            MonitorRect {
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
            },
            1.75,
        )
        .unwrap();
        assert_eq!(h_175, 881);
        assert!(f64::from(h_175) / 1.75 >= 503.0);

        // Negative-Y secondary monitor clamps against monitor.y + scaled margin and respects min floor.
        let upper_mon = MonitorRect {
            x: 0,
            y: -1080,
            width: 1920,
            height: 1080,
        };
        let (_, neg_y, _, min_floor_h) = compute_fitted_overlay_rect(
            OverlayPlacement::SidePanel,
            (800, -1080 + MONITOR_MARGIN),
            (520, 400),
            60.0,
            upper_mon,
            1.5,
        )
        .unwrap();
        assert_eq!(neg_y, -1080 + scale_logical_px(MONITOR_MARGIN, 1.5));
        assert_eq!(min_floor_h, 210);

        // Non-positive and non-finite measurements are ignored.
        for bad in [0.0, -50.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                compute_fitted_overlay_rect(
                    OverlayPlacement::SidePanel,
                    (800, MONITOR_MARGIN),
                    (520, 480),
                    bad,
                    mon,
                    1.0,
                )
                .is_none()
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn overlay_history_tracks_navigation_branch_truncation_limit_and_cached_state() {
        let make_req = |seq: u64, name: &str| {
            OverlayRequest {
            seq,
            opened_at: Instant::now(),
            item: parse_item_text(&format!(
                "Item Class: Stackable Currency\nRarity: Currency\n{name}\n--------\nStack Size: 1/20"
            ))
            .unwrap(),
            matched: None,
            danger_tags: Vec::new(),
            entry_id: Some(seq),
            game: Game::Poe1,
            league: "Settlers".to_owned(),
            price_index: None,
            stat_index: PtrEqArc::new(Arc::new(StatIndex::default())),
            api_client: None,
            trade_client: None,
            poeprices_client: None,
            roll_tolerance_pct: 80,
            auto_search_rares: true,
            poeprices_enabled: true,
            auto_dismiss_on_leave: true,
            placement: OverlayPlacement::SidePanel,
            cursor: (400, 400),
            danger_mods: DangerModConfig::default(),
            capture_epoch: 0,
        }
        };

        let mut hist = OverlayHistory::default();
        let caches = OverlayCacheHandle::default();
        assert!(!hist.can_back());
        assert!(!hist.can_forward());

        hist.push(make_req(1, "Chaos Orb"));
        hist.push(make_req(2, "Divine Orb"));
        hist.push(make_req(3, "Mirror of Kalandra"));
        assert!(hist.can_back());
        assert!(!hist.can_forward());
        assert_eq!(hist.current().unwrap().seq, 3);

        let cached_filters = build_smart_filters(
            &hist.current().unwrap().item,
            &StatIndex::default(),
            Game::Poe1,
            80,
        );
        caches.set(
            2,
            OverlayItemCache {
                filters: cached_filters.clone(),
                search_result: None,
                searched_filters: None,
                auto_triggered: true,
                catalog_loaded: false,
                active_preset: None,
                iron_rune_tier: IronRuneTier::default(),
                result_preset: None,
                saved_base_filters: None,
                baseline_result: None,
                baseline_searched_filters: None,
                baseline_median: None,
                result_relaxed: false,
                poeprices_estimate: None,
                poeprices_fetched: false,
            },
        );

        let back = hist.step_back().unwrap();
        assert_eq!(back.seq, 2);
        assert!(caches.get(back.seq).is_some_and(|c| c.auto_triggered));
        assert!(hist.can_back());
        assert!(hist.can_forward());

        // Pushing a new item while stepped back drops the forward branch (`seq 3`).
        hist.push(make_req(4, "Exalted Orb"));
        caches.retain_seqs(&hist.active_seqs());
        assert!(!hist.can_forward());
        assert_eq!(hist.current().unwrap().seq, 4);
        assert_eq!(hist.step_back().unwrap().seq, 2);
        assert_eq!(hist.step_forward().unwrap().seq, 4);

        // Exceeding `OVERLAY_HISTORY_LIMIT` evicts the oldest entries while staying at the tip.
        for seq in 5..=25 {
            hist.push(make_req(seq, "Chaos Orb"));
        }
        caches.retain_seqs(&hist.active_seqs());
        assert_eq!(hist.entries.len(), OVERLAY_HISTORY_LIMIT);
        assert_eq!(hist.current().unwrap().seq, 25);
        assert_eq!(hist.entries.first().unwrap().seq, 11);
        assert!(caches.get(2).is_none());

        // `resolve_overlay_trade_url` reuses query-ID URL only while filters still match.
        let req_cur = hist.current().unwrap().clone();
        let mut modified = cached_filters.clone();
        modified.status = avarum_core::trade_query::TradeStatus::Available;
        let fake_res = TradeSearchResult {
            query_id: "q_old".to_owned(),
            total: 1,
            all_ids: vec!["a".to_owned()],
            fetched_count: 1,
            listings: Vec::new(),
            summary: avarum_core::trade_query::analyze_listings(
                Vec::new(),
                1,
                "q_old".to_owned(),
                "https://www.pathofexile.com/trade/search/Settlers/q_old".to_owned(),
                Vec::new(),
                0,
            ),
            trade_url: "https://www.pathofexile.com/trade/search/Settlers/q_old".to_owned(),
            rate_limit: crate::trade_client::RateLimitSnapshot::default(),
            fetched_at: Instant::now(),
            fetched_at_unix: 0,
        };
        assert_eq!(
            resolve_overlay_trade_url(
                &req_cur,
                &cached_filters,
                Some(&fake_res),
                Some(&cached_filters)
            ),
            "https://www.pathofexile.com/trade/search/Settlers/q_old"
        );
        let updated_url =
            resolve_overlay_trade_url(&req_cur, &modified, Some(&fake_res), Some(&cached_filters));
        assert!(updated_url.starts_with("https://www.pathofexile.com/trade/search/Settlers?q="));
        assert!(updated_url.contains("available"));
    }

    #[test]
    fn cache_retry_policy_stops_on_auth_or_404_and_throttles_on_demand_refresh() {
        let transient = ApiClientError::Transport("timeout".to_owned());
        assert_eq!(
            base_cache_retry_delay(Some(&transient), 0),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            base_cache_retry_delay(Some(&transient), 1),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            base_cache_retry_delay(Some(&transient), 2),
            Some(Duration::from_secs(30))
        );
        assert_eq!(base_cache_retry_delay(Some(&transient), 3), None);

        // Jittered delays stay within [50%, 150%] of the base schedule.
        for (attempt, base_ms) in [(0usize, 3_000u64), (1, 10_000), (2, 30_000)] {
            let delay = next_cache_retry_delay(Some(&transient), attempt)
                .expect("transient attempt should return jittered delay");
            assert!(
                delay >= Duration::from_millis(base_ms / 2)
                    && delay <= Duration::from_millis(base_ms + base_ms / 2),
                "attempt {attempt} jittered delay {delay:?} out of bounds"
            );
        }
        assert_eq!(next_cache_retry_delay(Some(&transient), 3), None);

        // Empty-catalog retries follow the same bounded schedule.
        assert_eq!(
            base_cache_retry_delay(None, 0),
            Some(Duration::from_secs(3))
        );
        let empty_delay = next_cache_retry_delay(None, 0).expect("empty attempt 0 delay");
        assert!(
            empty_delay >= Duration::from_millis(1_500)
                && empty_delay <= Duration::from_millis(4_500)
        );
        assert_eq!(next_cache_retry_delay(None, 3), None);

        // 401, 403, and 404 stop the background retry loop immediately.
        assert_eq!(
            next_cache_retry_delay(Some(&ApiClientError::Unauthorized), 0),
            None
        );
        assert_eq!(
            next_cache_retry_delay(Some(&ApiClientError::Forbidden), 0),
            None
        );
        assert_eq!(
            next_cache_retry_delay(Some(&ApiClientError::NotFound("not found".to_owned())), 0),
            None
        );

        let t0 = Instant::now();
        assert!(should_trigger_on_demand_refresh(None, t0));
        assert!(!should_trigger_on_demand_refresh(
            Some(t0),
            t0 + Duration::from_secs(30)
        ));
        assert!(should_trigger_on_demand_refresh(
            Some(t0),
            t0 + ON_DEMAND_CACHE_RETRY_COOLDOWN
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn auto_search_overlay_runs_for_rares_and_normal_bases_even_before_catalog_loads() {
        let make_req = |raw: &str| OverlayRequest {
            seq: 1,
            opened_at: Instant::now(),
            item: parse_item_text(raw).unwrap(),
            matched: None,
            danger_tags: Vec::new(),
            entry_id: Some(1),
            game: Game::Poe2,
            league: "Conquerors of Wraeclast".to_owned(),
            price_index: None,
            stat_index: PtrEqArc::new(Arc::new(StatIndex::default())),
            api_client: None,
            trade_client: None,
            poeprices_client: None,
            roll_tolerance_pct: 80,
            auto_search_rares: true,
            poeprices_enabled: true,
            auto_dismiss_on_leave: true,
            placement: OverlayPlacement::SidePanel,
            cursor: (400, 400),
            danger_mods: DangerModConfig::default(),
            capture_epoch: 0,
        };

        let rare_req = make_req(
            "Item Class: Body Armours\nRarity: Rare\nViper Salvation\nIron Cuirass\n--------\nItem Level: 13\n--------\n16% increased Armour\n+8% to Fire Resistance\n",
        );
        let rare_filters =
            build_smart_filters(&rare_req.item, &rare_req.stat_index, Game::Poe2, 80);
        assert!(should_auto_search_overlay(
            &rare_req,
            None,
            &rare_filters,
            0,
            false,
            None,
            true
        ));
        assert!(!should_auto_search_overlay(
            &rare_req,
            None,
            &rare_filters,
            0,
            false,
            None,
            false
        ));
        assert!(!should_auto_search_overlay(
            &rare_req,
            None,
            &rare_filters,
            0,
            false,
            Some(WhatIfPreset::BenchCraftLife),
            true
        ));
        assert!(!should_auto_search_overlay(
            &rare_req,
            None,
            &rare_filters,
            5,
            false,
            None,
            true
        ));
        assert!(!should_auto_search_overlay(
            &rare_req,
            None,
            &rare_filters,
            0,
            true,
            None,
            true
        ));

        let normal_req = make_req(
            "Item Class: Body Armours\nRarity: Normal\nIron Cuirass\n--------\nItem Level: 84\n",
        );
        let normal_filters =
            build_smart_filters(&normal_req.item, &normal_req.stat_index, Game::Poe2, 80);
        assert!(should_auto_search_overlay(
            &normal_req,
            None,
            &normal_filters,
            0,
            false,
            None,
            true
        ));

        let currency_req = make_req(
            "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n--------\nStack Size: 1/20\n",
        );
        let currency_filters =
            build_smart_filters(&currency_req.item, &currency_req.stat_index, Game::Poe2, 80);
        assert!(!should_auto_search_overlay(
            &currency_req,
            None,
            &currency_filters,
            0,
            false,
            None,
            true
        ));
    }

    #[test]
    fn auto_search_overlay_runs_for_ninja_only_items_and_skips_exchange() {
        let item = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeadhunter\nLeather Belt\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let req = OverlayRequest {
            seq: 1,
            opened_at: Instant::now(),
            item,
            matched: None,
            danger_tags: Vec::new(),
            entry_id: Some(1),
            game: Game::Poe2,
            league: "Conquerors of Wraeclast".to_owned(),
            price_index: None,
            stat_index: PtrEqArc::new(Arc::new(StatIndex::default())),
            api_client: None,
            trade_client: None,
            poeprices_client: None,
            roll_tolerance_pct: 80,
            auto_search_rares: true,
            poeprices_enabled: true,
            auto_dismiss_on_leave: true,
            placement: OverlayPlacement::SidePanel,
            cursor: (400, 400),
            danger_mods: DangerModConfig::default(),
            capture_epoch: 0,
        };
        let filters = build_smart_filters(&req.item, &req.stat_index, Game::Poe2, 80);
        let ninja_only_entry = PriceIndexEntry {
            lookup_key: "unique:headhunter:leather belt:0:u".to_owned(),
            display_name: "Headhunter".to_owned(),
            base_type: Some("Leather Belt".to_owned()),
            variant: None,
            category: "UniqueAccessories".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(15_000.0),
            divine_value: Some(50.0),
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(120),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };
        assert!(should_auto_search_overlay(
            &req,
            Some(&ninja_only_entry),
            &filters,
            0,
            false,
            None,
            true
        ));

        let mut exchange_buy_entry = ninja_only_entry.clone();
        exchange_buy_entry.exchange_buy = Some(15_000.0);
        assert!(!should_auto_search_overlay(
            &req,
            Some(&exchange_buy_entry),
            &filters,
            0,
            false,
            None,
            true
        ));

        let mut exchange_sell_entry = ninja_only_entry;
        exchange_sell_entry.exchange_sell = Some(14_500.0);
        assert!(!should_auto_search_overlay(
            &req,
            Some(&exchange_sell_entry),
            &filters,
            0,
            false,
            None,
            true
        ));
    }

    #[test]
    fn what_if_baseline_resolution_and_cache_restore_prevent_stale_comparisons() {
        let item = parse_item_text(
            "Item Class: Body Armours\nRarity: Rare\nApocalypse Shell\nVaal Regalia\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n",
        )
        .unwrap();
        let base_filters = build_smart_filters(&item, &StatIndex::default(), Game::Poe1, 80);
        let mut div_filters = base_filters.clone();
        div_filters.price_currency = Some("divine".to_owned());

        let mk_result = |qid: &str, med: Option<f64>, native_amt: Option<f64>| TradeSearchResult {
            query_id: qid.to_owned(),
            total: 3,
            all_ids: vec!["a".to_owned()],
            fetched_count: 1,
            listings: Vec::new(),
            summary: avarum_core::trade_query::ListingSummary {
                total: 3,
                query_id: qid.to_owned(),
                trade_url: String::new(),
                remaining_ids: Vec::new(),
                listings: Vec::new(),
                median_base: med,
                native_median_amount: native_amt,
                native_median_currency: native_amt.map(|_| "divine".to_owned()),
                min_clean_base: med,
                max_clean_base: med,
                histogram: Vec::new(),
            },
            trade_url: String::new(),
            rate_limit: crate::trade_client::RateLimitSnapshot::default(),
            fetched_at: Instant::now(),
            fetched_at_unix: 0,
        };

        let base_res = mk_result("base", Some(120.0), None);
        let native_only_res = mk_result("native", None, Some(2.0));
        let what_if_res = mk_result("wi", Some(450.0), None);
        let resolve = |med, res, bsf, cur| {
            resolve_what_if_baseline_median(med, res, bsf, cur, Game::Poe1, Some(90.0))
        };

        // Live baseline median wins when currency matches; suppressed on currency mismatch.
        assert_eq!(
            resolve(
                Some(120.0),
                Some(&base_res),
                Some(&base_filters),
                &base_filters
            ),
            Some(120.0)
        );
        assert_eq!(
            resolve(
                Some(120.0),
                Some(&base_res),
                Some(&base_filters),
                &div_filters
            ),
            None
        );

        // Native-only baseline result does not silently cross out index_val.
        assert_eq!(
            resolve(
                None,
                Some(&native_only_res),
                Some(&base_filters),
                &base_filters
            ),
            None
        );

        // Indexed item without prior baseline search falls back to index_val under broad currency.
        assert_eq!(resolve(None, None, None, &base_filters), Some(90.0));
        assert_eq!(resolve(None, None, None, &div_filters), None);

        // Discarding a What-If cache restores the baseline result instead of leaking What-If as Live Median.
        let wi_f = avarum_core::trade_query::apply_what_if(
            &base_filters,
            WhatIfPreset::SixLink,
            Game::Poe1,
        );
        let wi_cache = OverlayItemCache {
            filters: wi_f.clone(),
            search_result: Some(what_if_res.clone()),
            searched_filters: Some(wi_f),
            auto_triggered: true,
            catalog_loaded: false,
            active_preset: Some(WhatIfPreset::SixLink),
            iron_rune_tier: IronRuneTier::default(),
            result_preset: Some(WhatIfPreset::SixLink),
            saved_base_filters: Some(base_filters.clone()),
            baseline_result: Some(base_res.clone()),
            baseline_searched_filters: Some(base_filters.clone()),
            baseline_median: Some(120.0),
            result_relaxed: false,
            poeprices_estimate: None,
            poeprices_fetched: false,
        };
        let (res_reused, _, med_reused) = restore_cache_results(Some(&wi_cache), true, false);
        assert_eq!(res_reused.unwrap().query_id, "wi");
        assert_eq!(med_reused, Some(120.0));

        let (res_discarded, sf_discarded, med_discarded) =
            restore_cache_results(Some(&wi_cache), false, true);
        assert_eq!(res_discarded.unwrap().query_id, "base");
        assert_eq!(sf_discarded, Some(base_filters));
        assert_eq!(med_discarded, None);
    }

    #[test]
    fn ptr_eq_arc_uses_pointer_identity() {
        let a = PtrEqArc::new(Arc::new(StatIndex::default()));
        let b = a.clone();
        let c = PtrEqArc::new(Arc::new(StatIndex::default()));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn capture_epoch_gates_superseded_hotkey_reveals() {
        assert!(should_reveal_overlay_request(0, 0));
        assert!(should_reveal_overlay_request(0, 5));
        assert!(should_reveal_overlay_request(3, 3));
        assert!(!should_reveal_overlay_request(2, 3));
    }

    #[test]
    fn overlay_filters_stale_waits_for_idle_and_skips_matching_debounce_or_payload() {
        let item = avarum_core::item_parser::parse_item_text(
            "Item Class: Body Armours\nRarity: Rare\nApocalypse Shell\nVaal Regalia\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n",
        )
        .unwrap();
        let base = build_smart_filters(&item, &StatIndex::default(), Game::Poe1, 80);
        let mut edited = base.clone();
        edited.min_links = Some(6);

        assert!(!is_overlay_filters_stale(
            &item,
            Game::Poe1,
            false,
            false,
            Some(&base),
            None,
            &edited
        ));
        assert!(!is_overlay_filters_stale(
            &item,
            Game::Poe1,
            true,
            true,
            Some(&base),
            None,
            &edited
        ));
        assert!(!is_overlay_filters_stale(
            &item,
            Game::Poe1,
            true,
            false,
            Some(&base),
            None,
            &base
        ));
        // Pending debounced search for the edited filters suppresses stale flash.
        assert!(!is_overlay_filters_stale(
            &item,
            Game::Poe1,
            true,
            false,
            Some(&base),
            Some(&edited),
            &edited
        ));
        // Pending debounced search for a DIFFERENT filter still marks cur_filters stale.
        assert!(is_overlay_filters_stale(
            &item,
            Game::Poe1,
            true,
            false,
            Some(&base),
            Some(&base),
            &edited
        ));
        // Idle (e.g. penalty blocked auto-search) marks listings stale.
        assert!(is_overlay_filters_stale(
            &item,
            Game::Poe1,
            true,
            false,
            Some(&base),
            None,
            &edited
        ));
        // Editing a disabled mod's min value leaves the trade payload identical -> NOT stale.
        let mut base_disabled = base.clone();
        if let Some(m) = base_disabled.mods.first_mut() {
            m.enabled = false;
        }
        let mut disabled_edit = base_disabled.clone();
        if let Some(m) = disabled_edit.mods.first_mut() {
            m.min = Some(55.0);
        }
        assert_ne!(base_disabled, disabled_edit);
        assert!(!is_overlay_filters_stale(
            &item,
            Game::Poe1,
            true,
            false,
            Some(&base_disabled),
            None,
            &disabled_edit
        ));
    }

    #[test]
    fn responsive_breakpoints_and_compact_eyebrow_age() {
        // 520px desktop SidePanel -> standard density
        assert!(!is_compact_overlay_width(effective_overlay_width_logical(
            520, 1.0
        )));
        assert!(!is_narrow_overlay_width(520.0));
        // 449px 1080p SidePanel -> compact density (not narrow)
        assert!(is_compact_overlay_width(effective_overlay_width_logical(
            449, 1.0
        )));
        assert!(!is_narrow_overlay_width(449.0));
        // 436px NearCursor at 150% DPI (654 phys px) -> compact density (not narrow)
        let logical_150 = effective_overlay_width_logical(654, 1.5);
        assert!(is_compact_overlay_width(logical_150));
        assert!(!is_narrow_overlay_width(logical_150));
        // 380px narrow viewport -> both compact and narrow
        assert!(is_compact_overlay_width(380.0));
        assert!(is_narrow_overlay_width(380.0));

        assert_eq!(
            compact_eyebrow_age(&crate::format::format_timestamp_freshness(
                Some(1_000),
                1_015,
            )),
            "<1m"
        );
        assert_eq!(
            compact_eyebrow_age(&crate::format::Freshness {
                label: "14 min ago".to_owned(),
                stale: false,
            }),
            "14m"
        );
        assert_eq!(
            compact_eyebrow_age(&crate::format::Freshness {
                label: "3 hr ago".to_owned(),
                stale: true,
            }),
            "3h stale"
        );
    }

    #[test]
    fn dragged_overlay_rescale_preserves_monitor_and_clamps_scaled_margin() {
        let secondary = MonitorRect {
            x: 2560,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let (x, y, w, h) = compute_dragged_rescale_rect(
            OverlayPlacement::NearCursor,
            (3100, 120),
            436.0,
            420.0,
            secondary,
            1.25,
        );
        // Stays on the secondary monitor near the user's dragged position instead of teleporting.
        assert_eq!(x, 3100);
        assert_eq!(y, 120);
        assert_eq!(w, 545);
        assert_eq!(h, 525);

        // Near bottom-right edge clamps cleanly inside scaled MONITOR_MARGIN (18px at 1.5x).
        let (cx, cy, cw, ch) = compute_dragged_rescale_rect(
            OverlayPlacement::NearCursor,
            (4400, 900),
            436.0,
            420.0,
            secondary,
            1.5,
        );
        let margin = scale_logical_px(MONITOR_MARGIN, 1.5);
        assert_eq!(cw, 654);
        assert_eq!(ch, 630);
        assert_eq!(cx, secondary.x + secondary.width - 654 - margin);
        assert_eq!(cy, secondary.y + secondary.height - 630 - margin);
    }

    #[test]
    fn what_if_snapshot_and_restore_preserves_manual_edits_and_baseline() {
        let item = parse_item_text(
            "Item Class: Body Armours\nRarity: Rare\nApocalypse Shell\nVaal Regalia\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n",
        )
        .unwrap();
        let mut manual_filters = build_smart_filters(&item, &StatIndex::default(), Game::Poe1, 80);
        manual_filters.min_ilvl = Some(86);
        manual_filters.min_links = Some(5);
        manual_filters.corrupted = Some(true);

        let base_res = TradeSearchResult {
            query_id: "q_base".to_owned(),
            total: 4,
            all_ids: vec!["1".to_owned()],
            fetched_count: 1,
            listings: Vec::new(),
            summary: avarum_core::trade_query::ListingSummary {
                total: 4,
                query_id: "q_base".to_owned(),
                trade_url: String::new(),
                remaining_ids: Vec::new(),
                listings: Vec::new(),
                median_base: Some(150.0),
                native_median_amount: None,
                native_median_currency: None,
                min_clean_base: Some(140.0),
                max_clean_base: Some(160.0),
                histogram: Vec::new(),
            },
            trade_url: String::new(),
            rate_limit: crate::trade_client::RateLimitSnapshot::default(),
            fetched_at: Instant::now(),
            fetched_at_unix: 0,
        };

        let apply_ctx = WhatIfApplyCtx {
            item: &item,
            game: Game::Poe1,
            roll_tolerance_pct: 80,
            rune_tier: IronRuneTier::default(),
        };
        // Entering SixLink snapshots manual bounds (5L, iLvl 86) and baseline median (150c).
        let (wi_filters, snap) = enter_what_if_snapshot(
            None,
            &manual_filters,
            Some(&base_res),
            Some(&manual_filters),
            None,
            WhatIfPreset::SixLink,
            WhatIfApplyCtx { ..apply_ctx },
        );
        assert_eq!(wi_filters.min_links, Some(6));
        assert_eq!(snap.base_filters.min_links, Some(5));
        assert_eq!(snap.baseline_median, Some(150.0));

        // Switching directly to another What-If preset preserves the ORIGINAL manual snapshot.
        let (wi_filters_2, snap_2) = enter_what_if_snapshot(
            Some(snap),
            &wi_filters,
            None,
            Some(&wi_filters),
            Some(150.0),
            WhatIfPreset::Uncorrupted,
            apply_ctx,
        );
        assert_eq!(wi_filters_2.corrupted, Some(false));
        assert_ne!(wi_filters_2, manual_filters);
        assert_eq!(snap_2.base_filters.min_links, Some(5));

        // Exiting What-If restores manual edits and cached As-Is result with zero refetch.
        let (restored_filters, restored_res, restored_searched, needs_refetch) =
            exit_what_if_snapshot(
                Some(snap_2.base_filters),
                snap_2.baseline_result,
                snap_2.baseline_searched_filters,
                &wi_filters_2,
            );
        assert_eq!(restored_filters, manual_filters);
        assert_eq!(restored_res.unwrap().query_id, "q_base");
        assert_eq!(restored_searched, Some(manual_filters.clone()));
        assert!(!needs_refetch);

        // Stale pre-edit result must NOT be adopted into What-If baseline snapshot when
        // current_filters diverged from current_searched_filters.
        let mut edited_filters = manual_filters.clone();
        edited_filters.min_links = Some(4);
        let (_, stale_snap) = enter_what_if_snapshot(
            None,
            &edited_filters,
            Some(&base_res),
            Some(&manual_filters),
            Some(150.0),
            WhatIfPreset::SixLink,
            WhatIfApplyCtx {
                item: &item,
                game: Game::Poe1,
                roll_tolerance_pct: 80,
                rune_tier: IronRuneTier::default(),
            },
        );
        assert!(stale_snap.baseline_result.is_none());
        assert!(stale_snap.baseline_searched_filters.is_none());
        assert_eq!(stale_snap.baseline_median, None);
    }

    #[test]
    fn active_hotkey_and_tray_gating() {
        assert!(has_active_hotkey(true, "", false, ""));
        assert!(has_active_hotkey(false, "F5", false, ""));
        assert!(has_active_hotkey(false, "  alt + f5 ", false, ""));
        assert!(has_active_hotkey(false, "", true, "Alt+R"));
        assert!(!has_active_hotkey(false, "", false, "Alt+R"));
        assert!(!has_active_hotkey(false, "", true, "NotAKey"));
        assert!(!has_active_hotkey(false, "", false, ""));
        assert!(!has_active_hotkey(false, "   ", false, ""));
        assert!(!has_active_hotkey(false, "NotAKey", false, ""));

        let mut cfg = AppConfig::default();
        cfg.price_check.close_to_tray = true;
        cfg.price_check.enabled = false;
        cfg.price_check.hideout_hotkey = "F5".to_owned();
        #[cfg(target_os = "windows")]
        assert!(should_hide_to_tray(&cfg));
        #[cfg(not(target_os = "windows"))]
        assert!(!should_hide_to_tray(&cfg));

        // Invalid or empty hideout hotkey with Price Check and Remnant Pricer disabled must not hide to tray.
        cfg.remnant_pricer.enabled = false;
        cfg.price_check.hideout_hotkey = "NotAKey".to_owned();
        assert!(!should_hide_to_tray(&cfg));
        cfg.price_check.hideout_hotkey = String::new();
        assert!(!should_hide_to_tray(&cfg));

        // Enabling Remnant Pricer alone still keeps tray hide active on Windows.
        cfg.remnant_pricer.enabled = true;
        #[cfg(target_os = "windows")]
        assert!(should_hide_to_tray(&cfg));
        #[cfg(not(target_os = "windows"))]
        assert!(!should_hide_to_tray(&cfg));

        // Respect close_to_tray = false even when hotkeys are active.
        cfg.price_check.enabled = true;
        cfg.price_check.hideout_hotkey = "F5".to_owned();
        cfg.price_check.close_to_tray = false;
        assert!(!should_hide_to_tray(&cfg));
    }

    #[test]
    fn resolves_hook_bindings_with_conflict_and_pause_gating() {
        let base = HookBindingInputs {
            price_check_enabled: true,
            price_check_hotkey: "Ctrl+D",
            allow_outside_poe: false,
            hideout_hotkey: "F5",
            remnant_enabled: true,
            remnant_hotkey: "Alt+R",
            paused: false,
            recording: false,
        };
        let resolved = resolve_hook_bindings(base);
        assert_eq!(
            resolved.bindings.price_check,
            Some(parse_hotkey_chord("Ctrl+D").unwrap())
        );
        assert!(!resolved.bindings.allow_outside_poe);
        assert_eq!(
            resolved.bindings.hideout,
            Some(parse_hotkey_chord("F5").unwrap())
        );
        assert_eq!(
            resolved.bindings.remnant,
            Some(parse_hotkey_chord("Alt+R").unwrap())
        );
        assert!(resolved.price_check_error.is_none());
        assert!(resolved.hideout_error.is_none());
        assert!(resolved.remnant_error.is_none());

        let outside = resolve_hook_bindings(HookBindingInputs {
            allow_outside_poe: true,
            ..base
        });
        assert!(outside.bindings.allow_outside_poe);

        // Pausing or recording clears all hook bindings and suppresses parse errors.
        assert!(
            resolve_hook_bindings(HookBindingInputs {
                allow_outside_poe: true,
                paused: true,
                ..base
            })
            .bindings
            .is_empty()
        );
        assert!(
            resolve_hook_bindings(HookBindingInputs {
                allow_outside_poe: true,
                recording: true,
                ..base
            })
            .bindings
            .is_empty()
        );

        // Empty or invalid hideout chord drops Hideout (and reports error for invalid).
        let empty_ho = resolve_hook_bindings(HookBindingInputs {
            hideout_hotkey: "",
            ..base
        });
        assert!(empty_ho.bindings.hideout.is_none());
        assert!(empty_ho.hideout_error.is_none());

        let bad_ho = resolve_hook_bindings(HookBindingInputs {
            hideout_hotkey: "NotAKey",
            ..base
        });
        assert!(bad_ho.bindings.hideout.is_none());
        assert!(bad_ho.hideout_error.is_some());
    }

    #[test]
    fn resolves_hook_binding_conflicts_across_all_three_shortcuts() {
        let base = HookBindingInputs {
            price_check_enabled: true,
            price_check_hotkey: "Ctrl+D",
            allow_outside_poe: false,
            hideout_hotkey: "F5",
            remnant_enabled: true,
            remnant_hotkey: "Alt+R",
            paused: false,
            recording: false,
        };

        // Remnant conflict with Price Check or Hideout drops Remnant with a clear error.
        let rem_conflict_pc = resolve_hook_bindings(HookBindingInputs {
            remnant_hotkey: "ctrl + d",
            ..base
        });
        assert!(rem_conflict_pc.bindings.remnant.is_none());
        assert!(
            rem_conflict_pc
                .remnant_error
                .as_deref()
                .is_some_and(|m| m.contains("conflicts"))
        );

        let rem_conflict_ho = resolve_hook_bindings(HookBindingInputs {
            remnant_hotkey: "f5",
            ..base
        });
        assert!(rem_conflict_ho.bindings.remnant.is_none());
        assert!(rem_conflict_ho.remnant_error.is_some());

        // Conflict with Price Check suppresses Hideout only while Price Check is enabled.
        let conflict_same = resolve_hook_bindings(HookBindingInputs {
            price_check_hotkey: "F5",
            hideout_hotkey: "f5",
            ..base
        });
        assert_eq!(
            conflict_same.bindings.price_check,
            Some(parse_hotkey_chord("F5").unwrap())
        );
        assert!(conflict_same.bindings.hideout.is_none());
        assert!(conflict_same.hideout_error.is_none());

        let conflict_reordered = resolve_hook_bindings(HookBindingInputs {
            price_check_hotkey: "Ctrl+Alt+F5",
            hideout_hotkey: " alt + control + f5 ",
            ..base
        });
        assert!(conflict_reordered.bindings.price_check.is_some());
        assert!(conflict_reordered.bindings.hideout.is_none());

        let no_conflict_when_pc_off = resolve_hook_bindings(HookBindingInputs {
            price_check_enabled: false,
            price_check_hotkey: "F5",
            allow_outside_poe: true,
            hideout_hotkey: "f5",
            remnant_enabled: false,
            ..base
        });
        assert!(no_conflict_when_pc_off.bindings.price_check.is_none());
        assert!(!no_conflict_when_pc_off.bindings.allow_outside_poe);
        assert_eq!(
            no_conflict_when_pc_off.bindings.hideout,
            Some(parse_hotkey_chord("F5").unwrap())
        );
    }

    #[test]
    fn overlay_history_swap_state_animates_only_back_forward_steps_never_initial_open() {
        let mut state = OverlayHistorySwapState::default();
        // Initial open on seq 1 stays instant with zero swap animation.
        assert_eq!(state.swap_key_for(1), None);

        // New hotkey capture push clears any prior swap animation.
        state.on_new_open_or_dismiss();
        assert_eq!(state.swap_key_for(2), None);

        // Stepping Back to seq 1 activates fast swap fade exclusively for seq 1.
        state.on_history_step(1);
        assert_eq!(state.swap_key_for(1), Some(1));
        assert_eq!(state.swap_key_for(2), None);

        // Stepping Forward to seq 2 advances swap key for seq 2.
        state.on_history_step(2);
        assert_eq!(state.swap_key_for(2), Some(2));
        assert_eq!(state.swap_key_for(1), None);

        // Dismissing or opening a new item clears swap animation so next open is instant.
        state.on_new_open_or_dismiss();
        assert_eq!(state.swap_key_for(2), None);
        assert_eq!(state.swap_key_for(3), None);
    }

    #[test]
    fn overlay_poeprices_trigger_runs_in_parallel_only_for_eligible_poe1_rares() {
        let client = PoePricesClient::with_api_url("http://127.0.0.1:1/api").unwrap();
        let make_req = |game: Game, league: &str, enabled: bool, raw: &str| OverlayRequest {
            seq: 1,
            opened_at: Instant::now(),
            item: parse_item_text(raw).unwrap(),
            matched: None,
            danger_tags: Vec::new(),
            entry_id: Some(1),
            game,
            league: league.to_owned(),
            price_index: None,
            stat_index: PtrEqArc::new(Arc::new(StatIndex::default())),
            api_client: None,
            trade_client: None,
            poeprices_client: Some(client.clone()),
            roll_tolerance_pct: 80,
            auto_search_rares: false,
            poeprices_enabled: enabled,
            auto_dismiss_on_leave: true,
            placement: OverlayPlacement::SidePanel,
            cursor: (400, 400),
            danger_mods: DangerModConfig::default(),
            capture_epoch: 0,
        };

        let poe1_rare = "Item Class: Helmets\nRarity: Rare\nBramble Crown\nHubris Circlet\n--------\nItem Level: 86\n--------\n+98 to maximum Life\n";
        let poe1_unique =
            "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nItem Level: 85\n";

        let eligible = make_req(Game::Poe1, "Settlers", true, poe1_rare);
        assert!(should_fetch_poeprices_overlay(&eligible, false, true));
        assert!(!should_fetch_poeprices_overlay(&eligible, true, true));
        assert!(!should_fetch_poeprices_overlay(&eligible, false, false));

        let disabled = make_req(Game::Poe1, "Settlers", false, poe1_rare);
        assert!(!should_fetch_poeprices_overlay(&disabled, false, true));

        let empty_league = make_req(Game::Poe1, "   ", true, poe1_rare);
        assert!(!should_fetch_poeprices_overlay(&empty_league, false, true));

        let poe2 = make_req(Game::Poe2, "Dawn of the Hunt", true, poe1_rare);
        assert!(!should_fetch_poeprices_overlay(&poe2, false, true));

        let unique = make_req(Game::Poe1, "Settlers", true, poe1_unique);
        assert!(!should_fetch_poeprices_overlay(&unique, false, true));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn overlay_unid_unique_filters_auto_resolve_single_base_and_gate_multi_base() {
        let catalog = avarum_core::price_check::TradeCatalogResponse {
            game: Game::Poe1,
            updated_at: Some(1_700_000_000),
            stats: Vec::new(),
            items: vec![
                avarum_core::price_check::TradeItemEntry {
                    base_type: "Large Cluster Jewel".to_owned(),
                    name: Some("Voices".to_owned()),
                    category: "Jewels".to_owned(),
                    unique: true,
                    disc: None,
                },
                avarum_core::price_check::TradeItemEntry {
                    base_type: "Prismatic Jewel".to_owned(),
                    name: Some("Watcher's Eye".to_owned()),
                    category: "Jewels".to_owned(),
                    unique: true,
                    disc: None,
                },
                avarum_core::price_check::TradeItemEntry {
                    base_type: "Prismatic Jewel".to_owned(),
                    name: Some("Sublime Vision".to_owned()),
                    category: "Jewels".to_owned(),
                    unique: true,
                    disc: None,
                },
            ],
            currencies: Vec::new(),
        };
        let stat_index = PtrEqArc::new(Arc::new(StatIndex::from_catalog(&catalog)));
        let make_req = |raw: &str| OverlayRequest {
            seq: 1,
            opened_at: Instant::now(),
            item: parse_item_text(raw).unwrap(),
            matched: None,
            danger_tags: Vec::new(),
            entry_id: Some(1),
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            price_index: None,
            stat_index: stat_index.clone(),
            api_client: None,
            trade_client: None,
            poeprices_client: None,
            roll_tolerance_pct: 80,
            auto_search_rares: true,
            poeprices_enabled: false,
            auto_dismiss_on_leave: true,
            placement: OverlayPlacement::SidePanel,
            cursor: (400, 400),
            danger_mods: DangerModConfig::default(),
            capture_epoch: 0,
        };

        // Single-unique base auto-resolves and allows immediate auto-search.
        let single_req = make_req(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nUnidentified",
        );
        let single_f = build_overlay_smart_filters(&single_req);
        assert_eq!(single_f.selected_unique_name.as_deref(), Some("Voices"));
        assert_eq!(single_f.identified, Some(false));
        assert!(single_f.auto_search);
        assert!(should_auto_search_overlay(
            &single_req,
            None,
            &single_f,
            0,
            false,
            None,
            true,
        ));

        // Multi-unique base suppresses auto-search until the player selects the unique.
        let multi_req = make_req(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 86\n--------\nUnidentified",
        );
        let multi_f = build_overlay_smart_filters(&multi_req);
        assert_eq!(multi_f.selected_unique_name, None);
        assert!(!multi_f.auto_search);
        assert!(!should_auto_search_overlay(
            &multi_req, None, &multi_f, 0, false, None, true,
        ));

        // Empty catalog disables auto-search instead of firing a nameless query.
        let mut empty_cat_req = make_req(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 86\n--------\nUnidentified",
        );
        empty_cat_req.stat_index = PtrEqArc::new(Arc::new(StatIndex::default()));
        let empty_cat_f = build_overlay_smart_filters(&empty_cat_req);
        assert_eq!(empty_cat_f.selected_unique_name, None);
        assert!(!empty_cat_f.auto_search);

        // Catalog-upgrade filter rebuild preserves user currency and explicit unid pick.
        let mut edited = empty_cat_f;
        edited.selected_unique_name = Some("Watcher's Eye".to_owned());
        edited.price_currency = Some("divine".to_owned());
        edited.min_ilvl = Some(86);
        edited.auto_search = true;
        let mut rebuilt = build_overlay_smart_filters(&multi_req);
        rebuilt.price_currency.clone_from(&edited.price_currency);
        preserve_unid_unique_edits(&multi_req.item, &edited, &mut rebuilt);
        assert_eq!(
            rebuilt.selected_unique_name.as_deref(),
            Some("Watcher's Eye")
        );
        assert_eq!(rebuilt.price_currency.as_deref(), Some("divine"));
        assert_eq!(rebuilt.min_ilvl, Some(86));

        // Catalog-upgrade during WhatIfPreset::Identified preserves saved_base_filters (`identified = Some(false)`).
        let base_unid = rebuilt.clone();
        let wi_identified = avarum_core::trade_query::apply_what_if(
            &base_unid,
            WhatIfPreset::Identified,
            Game::Poe1,
        );
        assert_eq!(wi_identified.identified, Some(true));
        let mut rebuilt_after_wi = build_overlay_smart_filters(&multi_req);
        preserve_unid_unique_edits(&multi_req.item, &base_unid, &mut rebuilt_after_wi);
        assert_eq!(rebuilt_after_wi.identified, Some(false));

        // `resolve_overlay_unid_price_base` requires exact payload parity and `Some(base_sf)` during What-If.
        assert_eq!(
            resolve_overlay_unid_price_base(
                &multi_req.item,
                Game::Poe1,
                None,
                &base_unid,
                None,
                None,
                Some(&base_unid),
                None,
                Some(500.0),
            ),
            Some(500.0)
        );
        let mut changed_ilvl = base_unid.clone();
        changed_ilvl.min_ilvl = Some(87);
        assert_eq!(
            resolve_overlay_unid_price_base(
                &multi_req.item,
                Game::Poe1,
                None,
                &changed_ilvl,
                None,
                None,
                Some(&base_unid),
                None,
                Some(500.0),
            ),
            None
        );
        // WhatIfPreset::Identified requires `Some(baseline_searched_filters)` matching `saved_base_filters`.
        assert_eq!(
            resolve_overlay_unid_price_base(
                &multi_req.item,
                Game::Poe1,
                Some(WhatIfPreset::Identified),
                &wi_identified,
                Some(&base_unid),
                None,
                Some(&wi_identified),
                Some(500.0),
                Some(420.0),
            ),
            None
        );
        assert_eq!(
            resolve_overlay_unid_price_base(
                &multi_req.item,
                Game::Poe1,
                Some(WhatIfPreset::Identified),
                &wi_identified,
                Some(&base_unid),
                Some(&base_unid),
                Some(&wi_identified),
                Some(500.0),
                Some(420.0),
            ),
            Some(500.0)
        );
    }

    #[test]
    fn overlay_live_announcements_cover_search_results_and_cooldown_transitions() {
        assert_eq!(
            format_overlay_search_announcement(0, None, None, "c", Some(150.0), None),
            "Search complete: no live listings found."
        );
        assert_eq!(
            format_overlay_search_announcement(1, Some(300.0), None, "c", Some(150.0), None),
            "Search complete: 1 listing, median 2 div."
        );
        assert_eq!(
            format_overlay_search_announcement(
                24,
                None,
                Some((45.0, "chaos")),
                "c",
                Some(150.0),
                Some(WhatIfPreset::SixLink),
            ),
            "6-Link: Search complete: 24 listings, median 45 c."
        );
        assert_eq!(
            format_overlay_search_announcement(7, None, None, "ex", Some(200.0), None),
            "Search complete: 7 listings."
        );

        assert_eq!(
            format_overlay_cooldown_announcement(Some(3), 0, false),
            Some("Trade rate limit active. Search queued for 3 seconds.".to_owned())
        );
        assert_eq!(format_overlay_cooldown_announcement(Some(2), 0, true), None);
        assert_eq!(
            format_overlay_cooldown_announcement(None, 1, false),
            Some("Trade rate limit active. Wait 1 second.".to_owned())
        );
        assert_eq!(format_overlay_cooldown_announcement(None, 5, true), None);
        assert_eq!(
            format_overlay_cooldown_announcement(None, 0, true),
            Some("Trade rate limit cleared. Ready to search.".to_owned())
        );
        assert_eq!(format_overlay_cooldown_announcement(None, 0, false), None);
    }
}

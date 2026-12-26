//! In-app Price Check Workbench (`ToolId::PriceCheck`): persistent session
//! ledger / dump-tab valuation feed on the left, paired with a docked
//! **Mod Lab** (What-If presets, interactive mod filters, histogram, live
//! listings) and **Market & Crafts** context pane (`ExchangeChart` + profit hooks).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use avarum_core::Game;
use avarum_core::api::MarketDetailResponse;
use avarum_core::api::{BoardEventKind, ExchangeRange};
use avarum_core::item_parser::{ItemFlag, ItemRarity, ParsedItem, parse_item_text};
use avarum_core::map_danger::evaluate_map_danger;
use avarum_core::poe2_corruption::{
    evaluate_price_check_unique_hook, extract_live_prices_from_lookup,
};
use avarum_core::poe2_craft_inspector::{CraftCurrencyPrices, ModLevelIndex, inspect_poe2_rare};
use avarum_core::poe2_triage::{TriageVerdict, evaluate_tablet_or_relic};
use avarum_core::price_check::{
    PriceIndexEntry, PriceIndexLookup, ProfitHook, TradeCatalogResponse,
};
use avarum_core::trade_query::{
    ActiveFilters, IronRuneTier, Poe2UpgradeEstimate, StatIndex, WhatIfPreset,
    apply_what_if_for_item, build_smart_filters, build_trade_search_payload,
    default_poe2_iron_rune_tier, eligible_what_if_presets, estimate_poe2_what_if_upgrade_cost,
    is_broad_price_currency, plan_empty_search_retry, poe2_iron_rune_tier_upgrades_item,
};
use avarum_core::unid_unique::{
    apply_unid_unique_selection, apply_unid_unique_smart_defaults, evaluate_unid_unique_id,
    resolve_unid_unique_candidates,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::config::PriceCheckConfig;
use crate::db::DbWriteOp;
use crate::flips::FlipDraft;
use crate::format::{format_amount, format_clean_amount, format_timestamp_freshness};
use crate::notifications::NotificationBus;
use crate::notifications::system::{
    clipboard_error_alert, poesessid_expired_alert, system_warning, trade_catalog_error_alert,
};
use crate::overlay::{OverlayHandoffSnapshot, PtrEqArc};
use crate::poeprices::{PoePricesClient, PoePricesEstimate, is_eligible_for_poeprices};
use crate::price_history::{
    PriceHistoryEntry, PriceHistoryHandle, PriceHistoryStore, best_positive_hook,
    default_history_base_unit, entry_unit_matches_live, is_exchange_index_entry,
    resolve_entry_valuation, resolve_index_entry_unit_base, should_persist_live_median,
};
use crate::routes::{
    MarketNavTarget, Poe2CorruptionPrefill, SavedViewState, ToolId, ViewMemoryHandle,
};
use crate::trade_catalog::{
    default_trade_catalog_cache_path, load_cached_stat_index_async, load_or_fetch_trade_catalog,
};
use crate::trade_client::{
    TradeClient, TradeClientError, TradeRequestStatus, TradeSearchOptions, TradeSearchResult,
};
use crate::triage::{
    TriageBucket, TriagePlan, TriagePriceSource, TriagedItem, build_triage_plan,
    format_triage_floor_input, parse_triage_floor_input, resolve_positive_hook,
};
use crate::ui::charts::ExchangeChart;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::changed_tint_class;
use crate::ui::poe2_craft_inspector::Poe2CraftInspectorStrip;
use crate::ui::price_check_parts::{
    FilterChange, FilterChangeKind, ListingsTape, ListingsTapeError, ModFilterDeck,
    Poe2UpgradeStrip, PoePricesEstimateStrip, ProfitHookStrip, RarityHeader, SparklineSvg,
    TabletRelicTriageStrip, UnidIdWorthStrip, UnidUniquePickerStrip, UniqueVaalHookStrip,
    focus_first_invalid_mod_well, format_dual_price, format_native_price, glance_empty_status,
    has_invalid_mod_range, has_loosable_bounds, item_meta_specs, loosen_filter_bounds,
    merge_and_renormalize_listings, profit_hook_target, rarity_text_class, resolve_stack_total,
    scale_signed_dual_price,
};
use crate::ui::primitives::{
    AlternateLeagueButton, BOARD_TALL_ROW_HEIGHT_PX, BUDGET_DEBOUNCE_MS, BoardErrorState,
    BoardRefreshErrorBanner, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPaneShell, EmptyState,
    FieldErrorBanner, FigureSize, FreshnessNote, ItemIcon, LeagueSwitchHandle, PresencePhase,
    SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, Tip, VirtualBoard,
    use_collapsible_presence, use_debounced_query, use_presence, use_presence_value,
    use_virtual_board_with_row_height,
};
use crate::views::ledger_pane::LogFlipAction;

const WORKBENCH_AUTO_SEARCH_GRACE_MS: u64 = 280;
const UNDO_CLEAR_TTL_MS: u64 = 8_000;
const UNDO_TTL_TICK_MS: u64 = 100;
/// Threshold above which a single Triage bucket caps initially rendered rows with an
/// explicit `"Show all N items"` toggle instead of nesting a vertical scrollport.
const TRIAGE_BUCKET_CAP_THRESHOLD: usize = 120;

/// Precomputed keyboard navigation neighbors for one [`TriageItemRow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct TriageRowNeighbors {
    prev: Option<u64>,
    next: Option<u64>,
    first: Option<u64>,
    last: Option<u64>,
}

/// Builds an O(N) map of `(prev, next, first, last)` row IDs across all visible
/// triage buckets (respecting `below_floor_open` and per-bucket cap expansion) so each
/// [`TriageItemRow`] receives four `Option<u64>` values instead of cloning the full list.
fn build_triage_row_neighbors(
    plan: &TriagePlan,
    below_floor_open: bool,
    expanded_buckets: &HashSet<TriageBucket>,
) -> std::collections::HashMap<u64, TriageRowNeighbors> {
    let ids: Vec<u64> = plan
        .buckets
        .iter()
        .filter(|g| g.bucket != TriageBucket::BelowFloor || below_floor_open)
        .flat_map(|g| {
            let cap = if g.items.len() > TRIAGE_BUCKET_CAP_THRESHOLD
                && !expanded_buckets.contains(&g.bucket)
            {
                TRIAGE_BUCKET_CAP_THRESHOLD
            } else {
                g.items.len()
            };
            g.items[..cap].iter().map(|i| i.entry.id)
        })
        .collect();
    let first = ids.first().copied();
    let last = ids.last().copied();
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    for (idx, &id) in ids.iter().enumerate() {
        map.insert(
            id,
            TriageRowNeighbors {
                prev: idx.checked_sub(1).and_then(|p| ids.get(p).copied()),
                next: ids.get(idx + 1).copied(),
                first,
                last,
            },
        );
    }
    map
}

const SAMPLE_POE1_RARE: &str = "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Energy Shield: 312 (augmented)
--------
Item Level: 86
--------
{ Implicit Modifier }
10% increased Effect of Non-Curse Auras from your Skills (implicit)
--------
{ Prefix Modifier \"Resplendent\" (Tier: 1) }
+98(90-99) to maximum Life
{ Prefix Modifier \"Incandescent\" (Tier: 1) }
+64(55-68) to maximum Energy Shield
{ Suffix Modifier \"of the Phoenix\" (Tier: 1) }
+46(46-48)% to Fire Resistance
{ Suffix Modifier \"of the Tempest\" (Tier: 2) }
+42(42-45)% to Lightning Resistance
{ Suffix Modifier \"of the Walrus\" (Tier: 2) }
+39(36-41)% to Cold Resistance (crafted)
";

const SAMPLE_POE1_CURRENCY: &str = "\
Item Class: Stackable Currency
Rarity: Currency
Divine Orb
--------
Stack Size: 3/20
";

const SAMPLE_POE2_RARE: &str = "\
Item Class: Quarterstaves
Rarity: Rare
Storm Pillar
Gothic Quarterstaff
--------
Physical Damage: 124-212 (augmented)
Lightning Damage: 18-340 (augmented)
Critical Hit Chance: 12.40% (augmented)
Attacks per Second: 1.56 (augmented)
--------
Item Level: 82
--------
{ Rune Modifier }
Adds 1 to 20 Lightning Damage (rune)
--------
{ Prefix Modifier \"Tyrannical\" (Tier: 1) }
164(155-169)% increased Physical Damage
{ Prefix Modifier \"Electrocuting\" (Tier: 1) }
Adds 18(14-24) to 340(310-360) Lightning Damage
{ Suffix Modifier \"of Celebration\" (Tier: 1) }
24(22-25)% increased Attack Speed
{ Suffix Modifier \"of Ruin\" (Tier: 2) }
+2.10(1.80-2.40)% to Critical Hit Chance
";

const SAMPLE_POE2_CURRENCY: &str = "\
Item Class: Stackable Currency
Rarity: Currency
Exalted Orb
--------
Stack Size: 12/20
";

/// Returns a rich sample Path of Exile clipboard item for testing the overlay
/// or Price Check Workbench without launching the game.
pub const fn sample_item_for_game(game: Game) -> &'static str {
    match game {
        Game::Poe1 => SAMPLE_POE1_RARE,
        Game::Poe2 => SAMPLE_POE2_RARE,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerFilter {
    All,
    Starred,
    Rares,
    Uniques,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkbenchMode {
    Ledger,
    Triage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UndoBatchKind {
    Removed,
    ClearedUnstarred,
    ClearedBucket(TriageBucket),
}

#[derive(Debug, Clone, PartialEq)]
struct UndoClearedBatch {
    entries: Vec<PriceHistoryEntry>,
    kind: UndoBatchKind,
}

fn merge_undo_batch(
    existing: Option<UndoClearedBatch>,
    incoming: UndoClearedBatch,
) -> UndoClearedBatch {
    let Some(mut prev) = existing else {
        return incoming;
    };
    for entry in incoming.entries {
        if !prev.entries.iter().any(|e| e.id == entry.id) {
            prev.entries.push(entry);
        }
    }
    prev.kind = match (prev.kind, incoming.kind) {
        (UndoBatchKind::ClearedUnstarred, UndoBatchKind::ClearedUnstarred) => {
            UndoBatchKind::ClearedUnstarred
        }
        (UndoBatchKind::ClearedBucket(a), UndoBatchKind::ClearedBucket(b)) if a == b => {
            UndoBatchKind::ClearedBucket(a)
        }
        _ => UndoBatchKind::Removed,
    };
    prev
}

fn format_undo_banner(batch: &UndoClearedBatch) -> String {
    let count = batch.entries.len();
    match batch.kind {
        UndoBatchKind::ClearedBucket(bucket) => {
            let noun = if count == 1 { "item" } else { "items" };
            format!("Cleared {count} unstarred {} {noun}.", bucket.label())
        }
        UndoBatchKind::ClearedUnstarred => {
            let noun = if count == 1 { "item" } else { "items" };
            format!("Cleared {count} unstarred {noun}.")
        }
        UndoBatchKind::Removed => {
            if count == 1 {
                format!("Removed \"{}\".", batch.entries[0].item.name)
            } else {
                format!("Removed {count} items.")
            }
        }
    }
}

/// Returns `true` when the displayed Workbench live trade listings no longer
/// match the active trade search payload and no search or debounce is pending.
pub fn is_workbench_filters_stale(
    has_result: bool,
    in_progress: bool,
    pending_debounce: bool,
    searched_payload: Option<&serde_json::Value>,
    current_payload: &serde_json::Value,
) -> bool {
    if !has_result || in_progress || pending_debounce {
        return false;
    }
    searched_payload.is_some_and(|sp| sp != current_payload)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectorTab {
    ModLab,
    MarketCrafts,
}

/// Resolves the workbench's effective league and whether it came from an
/// offline remembered fallback. Blank/whitespace values are ignored and
/// `"Standard"` is never fabricated when no league is known.
pub fn resolve_workbench_league(
    live_league: Option<&str>,
    remembered_league: Option<&str>,
) -> (Option<String>, bool) {
    let live = live_league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if live.is_some() {
        return (live, false);
    }
    let remembered = remembered_league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let is_offline = remembered.is_some();
    (remembered, is_offline)
}

fn heal_workbench_history_magic_items(
    mut history: Signal<PriceHistoryStore>,
    history_handle: PriceHistoryHandle,
    game: Game,
    stat_index: &StatIndex,
) {
    if !history.peek().has_unresolved_magic_items(game) {
        return;
    }
    let mut next_store = history.peek().clone();
    let modified = next_store.resolve_magic_base_types_entries(game, stat_index);
    if !modified.is_empty() {
        history.set(next_store);
        history_handle.enqueue_op(DbWriteOp::UpsertPriceHistoryBatch(modified));
    }
}

/// Top-level Price Check Workbench view (`ToolId::PriceCheck`).
#[component]
pub fn PriceCheckView(
    client: Option<ApiClient>,
    trade_client: Option<TradeClient>,
    #[props(default = None)] poeprices_client: Option<PoePricesClient>,
    game: Game,
    league: Option<String>,
    remembered_league: Option<String>,
    price_index_rev: u64,
    #[props(default = 0)] mod_levels_rev: u64,
    catalog_refreshed_rev: u64,
    price_check_cfg: PriceCheckConfig,
    mut history: Signal<PriceHistoryStore>,
    focus_entry_id: Option<u64>,
    focus_entry_seq: u64,
    #[props(default = false)] focus_market_tab: bool,
    #[props(default = None)] focus_handoff: Option<OverlayHandoffSnapshot>,
    close_detail_seq: u64,
    on_catalog_synced: EventHandler<(Game, Arc<StatIndex>)>,
    on_triage_floor_change: EventHandler<(Game, f64)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_open_poe2_corruption: EventHandler<Poe2CorruptionPrefill>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let notif_bus = use_context::<NotificationBus>();
    let history_handle = use_context::<PriceHistoryHandle>();
    let mut confirm_reset_history = use_signal(|| false);
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::PriceCheck, game)));

    let mut price_index = use_signal(|| Option::<PtrEqArc<PriceIndexLookup>>::None);
    let mut mod_level_index = use_signal(|| PtrEqArc::new(Arc::new(ModLevelIndex::default())));
    let mut mod_levels_loading = use_signal(|| false);
    let mut mod_levels_task = use_signal(|| Option::<Task>::None);
    let mut trade_catalog = use_signal(|| Option::<Arc<TradeCatalogResponse>>::None);
    let mut stat_index = use_signal(|| PtrEqArc::new(Arc::new(StatIndex::default())));

    let mut search_query = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let ledger_vboard =
        use_virtual_board_with_row_height("price-check-ledger-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut ledger_filter = use_signal(|| match init_saved.mode {
        Some(1) => LedgerFilter::Starred,
        Some(2) => LedgerFilter::Rares,
        Some(3) => LedgerFilter::Uniques,
        _ => LedgerFilter::All,
    });
    let mut workbench_mode = use_signal(|| match init_saved.sub_mode {
        Some(1) => WorkbenchMode::Triage,
        _ => WorkbenchMode::Ledger,
    });
    let mut saved_inspector_tab = use_signal(|| match init_saved.option_num {
        Some(0) => Some(InspectorTab::ModLab),
        Some(1) => Some(InspectorTab::MarketCrafts),
        _ => None,
    });
    let mut below_floor_expanded = use_signal(|| Option::<bool>::None);
    let initial_floor = price_check_cfg.triage_floor(game);
    let mut floor_input = use_signal(move || format_triage_floor_input(initial_floor));
    let mut floor_applied = use_signal(move || initial_floor);
    let mut floor_error = use_signal(|| Option::<String>::None);
    let mut floor_timer = use_signal(|| Option::<Task>::None);
    let mut last_floor_sync = use_signal(move || (game, initial_floor));
    let mut show_paste = use_signal(|| false);
    let mut paste_text = use_signal(String::new);
    let mut paste_error = use_signal(|| Option::<String>::None);
    let mut selected_id = use_signal(|| {
        focus_entry_id.or_else(|| init_saved.selected.as_deref().and_then(|s| s.parse().ok()))
    });
    let mut last_close_seq = use_signal(|| close_detail_seq);
    let undo_cleared = use_signal(|| Option::<UndoClearedBatch>::None);
    let undo_seq = use_signal(|| 0u64);
    let mut undo_hovered = use_signal(|| false);
    let mut undo_focused = use_signal(|| false);
    let mut undo_task = use_signal(|| Option::<Task>::None);

    let clear_undo_batch = move || {
        let mut seq_sig = undo_seq;
        let mut cleared_sig = undo_cleared;
        let mut task_sig = undo_task;
        let mut hov_sig = undo_hovered;
        let mut foc_sig = undo_focused;
        if let Some(prev) = task_sig.write().take() {
            prev.cancel();
        }
        let seq = seq_sig.peek().wrapping_add(1);
        seq_sig.set(seq);
        hov_sig.set(false);
        foc_sig.set(false);
        cleared_sig.set(None);
    };

    let queue_undo_batch = move |batch: UndoClearedBatch| {
        let mut seq_sig = undo_seq;
        let mut cleared_sig = undo_cleared;
        let mut task_sig = undo_task;
        let mut hov_sig = undo_hovered;
        let mut foc_sig = undo_focused;
        if let Some(prev) = task_sig.write().take() {
            prev.cancel();
        }
        let existing = cleared_sig.peek().clone();
        if existing.is_none() {
            hov_sig.set(false);
            foc_sig.set(false);
        }
        let merged = merge_undo_batch(existing, batch);
        let seq = seq_sig.peek().wrapping_add(1);
        seq_sig.set(seq);
        cleared_sig.set(Some(merged));
        let task = spawn(async move {
            let mut elapsed_ms = 0u64;
            while elapsed_ms < UNDO_CLEAR_TTL_MS {
                tokio::time::sleep(Duration::from_millis(UNDO_TTL_TICK_MS)).await;
                if *seq_sig.peek() != seq {
                    return;
                }
                if !*hov_sig.peek() && !*foc_sig.peek() {
                    elapsed_ms = elapsed_ms.saturating_add(UNDO_TTL_TICK_MS);
                }
            }
            if *seq_sig.peek() == seq {
                hov_sig.set(false);
                foc_sig.set(false);
                cleared_sig.set(None);
            }
        });
        task_sig.set(Some(task));
    };

    let cfg_floor_now = price_check_cfg.triage_floor(game);
    let floor_sync_key = (game, cfg_floor_now);
    if *last_floor_sync.peek() != floor_sync_key {
        let (prev_game, _) = *last_floor_sync.peek();
        last_floor_sync.set(floor_sync_key);
        let game_switched = prev_game != game;
        let is_clean = floor_timer.peek().is_none() && floor_error.peek().is_none();
        if game_switched || is_clean {
            if let Some(prev) = floor_timer.write().take() {
                prev.cancel();
            }
            floor_input.set(format_triage_floor_input(cfg_floor_now));
            floor_applied.set(cfg_floor_now);
            floor_error.set(None);
            if game_switched {
                below_floor_expanded.set(None);
            }
        }
    }

    use_drop(move || {
        if let Ok(mut guard) = undo_task.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
        if let Ok(mut guard) = floor_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
            if let Ok(raw) = floor_input.try_read()
                && let Ok(val) = parse_triage_floor_input(&raw)
                && let Ok(sync) = last_floor_sync.try_read()
            {
                let (cur_game, saved_val) = *sync;
                if (val - saved_val).abs() > 1e-9 {
                    on_triage_floor_change.call((cur_game, val));
                }
            }
        }
    });

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let filter_code = match ledger_filter() {
            LedgerFilter::All => 0,
            LedgerFilter::Starred => 1,
            LedgerFilter::Rares => 2,
            LedgerFilter::Uniques => 3,
        };
        let mode_code = match workbench_mode() {
            WorkbenchMode::Ledger => 0,
            WorkbenchMode::Triage => 1,
        };
        let tab_code = saved_inspector_tab().map(|t| match t {
            InspectorTab::ModLab => 0,
            InspectorTab::MarketCrafts => 1,
        });
        mem_save.set_board(
            ToolId::PriceCheck,
            cur_game,
            SavedViewState {
                search: search_query.committed_value(),
                mode: Some(filter_code),
                sub_mode: Some(mode_code),
                option_num: tab_code,
                selected: selected_id().map(|id| id.to_string()),
                ..SavedViewState::default()
            },
        );
    }));

    let mut index_task = use_signal(|| Option::<Task>::None);
    let mut cat_task = use_signal(|| Option::<Task>::None);
    let mut manual_cat_reload = use_signal(|| 0u64);
    let mut last_manual_cat = use_signal(|| 0u64);
    let mut catalog_retrying = use_signal(|| false);

    // Escape closes the topmost transient surface first (PasteDrawer before WorkbenchInspector).
    let mut pending_handoff = use_signal(|| {
        if focus_entry_id.is_some() {
            focus_handoff.clone()
        } else {
            None
        }
    });
    if close_detail_seq != last_close_seq() {
        last_close_seq.set(close_detail_seq);
        if *show_paste.peek() {
            show_paste.set(false);
            focus_paste_trigger();
        } else {
            selected_id.set(None);
            pending_handoff.set(None);
        }
    }

    // Focus entry pushed from overlay ("App") - keyed on monotonic sequence so
    // re-opening the same deduplicated entry after closing it still selects it.
    let mut last_focus_seq = use_signal(|| focus_entry_seq);
    let mut pending_market_tab = use_signal(|| focus_market_tab && focus_entry_id.is_some());
    if focus_entry_seq != last_focus_seq() {
        last_focus_seq.set(focus_entry_seq);
        if focus_entry_id.is_some() {
            selected_id.set(focus_entry_id);
            pending_market_tab.set(focus_market_tab);
            pending_handoff.set(focus_handoff.clone());
        } else {
            pending_market_tab.set(false);
            pending_handoff.set(None);
        }
    }

    // Fetch per-league PriceIndex whenever client, game, league, SSE rev, or manual retry changes.
    // Preserves the last good index across failed SSE refreshes and surfaces a dismissible retry strip.
    let mut price_index_error = use_signal(|| Option::<String>::None);
    let mut manual_idx_reload = use_signal(|| 0u64);
    let mut last_idx_scope = use_signal(|| (client.clone(), game, league.clone()));
    let mut last_idx_rev = use_signal(|| price_index_rev);
    let mut idx_req_seq = use_signal(|| 0u64);
    use_effect(use_reactive(
        &(
            client.clone(),
            game,
            league.clone(),
            price_index_rev,
            manual_idx_reload(),
        ),
        move |(cur_client, cur_game, cur_league, rev, _manual)| {
            if let Some(prev) = index_task.write().take() {
                prev.cancel();
            }
            let seq = idx_req_seq.peek().wrapping_add(1);
            idx_req_seq.set(seq);

            let next_scope = (cur_client.clone(), cur_game, cur_league.clone());
            let scope_changed = *last_idx_scope.peek() != next_scope;
            if scope_changed {
                last_idx_scope.set(next_scope);
                price_index.set(None);
                price_index_error.set(None);
            }

            let (Some(c), Some(lg)) = (cur_client, cur_league) else {
                price_index.set(None);
                price_index_error.set(None);
                return;
            };
            if rev != *last_idx_rev.peek() {
                last_idx_rev.set(rev);
                c.invalidate_board(BoardEventKind::PriceIndex);
            }
            let task = spawn(async move {
                match c.price_index(cur_game, &lg).await {
                    Ok(raw) => {
                        if let Ok(lookup) = tokio::task::spawn_blocking(move || {
                            Arc::new(PriceIndexLookup::new(raw))
                        })
                        .await
                            && *idx_req_seq.peek() == seq
                        {
                            price_index.set(Some(PtrEqArc::new(lookup)));
                            price_index_error.set(None);
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load price index");
                        if *idx_req_seq.peek() == seq {
                            price_index_error.set(Some(err.user_message()));
                        }
                    }
                }
            });
            index_task.set(Some(task));
        },
    ));

    // Fetch PoE 2 craftable mod required_level catalog whenever client, game, SSE rev, or manual retry changes.
    let mut last_ml_rev = use_signal(|| mod_levels_rev);
    let mut last_ml_manual = use_signal(|| 0u64);
    let mut ml_req_seq = use_signal(|| 0u64);
    use_effect(use_reactive(
        &(client.clone(), game, mod_levels_rev, manual_idx_reload()),
        move |(cur_client, cur_game, rev, manual)| {
            if let Some(prev) = mod_levels_task.write().take() {
                prev.cancel();
            }
            let seq = ml_req_seq.peek().wrapping_add(1);
            ml_req_seq.set(seq);

            if cur_game != Game::Poe2 {
                mod_levels_loading.set(false);
                if !mod_level_index.peek().is_empty() {
                    mod_level_index.set(PtrEqArc::new(Arc::new(ModLevelIndex::default())));
                }
                return;
            }
            let Some(c) = cur_client else {
                mod_levels_loading.set(false);
                if !mod_level_index.peek().is_empty() {
                    mod_level_index.set(PtrEqArc::new(Arc::new(ModLevelIndex::default())));
                }
                return;
            };
            let manual_changed = manual != *last_ml_manual.peek();
            if rev != *last_ml_rev.peek() || manual_changed {
                last_ml_rev.set(rev);
                last_ml_manual.set(manual);
                c.invalidate_board(BoardEventKind::ModLevels);
            }
            mod_levels_loading.set(true);
            let task = spawn(async move {
                match c.mod_levels(Game::Poe2).await {
                    Ok(raw) => {
                        let built = tokio::task::spawn_blocking(move || {
                            Arc::new(ModLevelIndex::from_response(raw.as_ref()))
                        })
                        .await;
                        if *ml_req_seq.peek() == seq {
                            if let Ok(idx) = built {
                                mod_level_index.set(PtrEqArc::new(idx));
                            }
                            mod_levels_loading.set(false);
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load PoE 2 mod levels catalog");
                        if *ml_req_seq.peek() == seq {
                            mod_levels_loading.set(false);
                        }
                    }
                }
            });
            mod_levels_task.set(Some(task));
        },
    ));

    // Fetch per-game static TradeCatalog directly from GGG (with local disk + ETag cache)
    // whenever the trade client, game, background refresh revision, or manual reload changes.
    let mut last_cat_game = use_signal(|| game);
    use_effect(use_reactive(
        &(
            trade_client.clone(),
            game,
            catalog_refreshed_rev,
            manual_cat_reload(),
        ),
        move |(cur_tc, cur_game, _cat_rev, manual_cat)| {
            let game_changed = *last_cat_game.peek() != cur_game;
            let is_manual = manual_cat != *last_manual_cat.peek();
            // Never let a background revision cancel an in-flight manual reload for the same game.
            if !game_changed && !is_manual && *catalog_retrying.peek() {
                return;
            }
            if let Some(prev) = cat_task.write().take() {
                prev.cancel();
            }
            if game_changed {
                last_cat_game.set(cur_game);
                trade_catalog.set(None);
                stat_index.set(PtrEqArc::new(Arc::new(StatIndex::default())));
            }
            if is_manual {
                last_manual_cat.set(manual_cat);
                catalog_retrying.set(true);
            } else {
                catalog_retrying.set(false);
            }
            let task = spawn(async move {
                if stat_index.peek().is_empty()
                    && let Some(cached_idx) = load_cached_stat_index_async(cur_game).await
                {
                    heal_workbench_history_magic_items(
                        history,
                        history_handle,
                        cur_game,
                        &cached_idx,
                    );
                    stat_index.set(PtrEqArc::new(cached_idx));
                }
                if cur_tc.is_none() {
                    if is_manual {
                        catalog_retrying.set(false);
                        notif_bus.emit(system_warning(
                            "Cannot reload trade catalog without a trade client.",
                            None,
                            true,
                        ));
                    }
                    return;
                }
                let cache_path = default_trade_catalog_cache_path(cur_game);
                match load_or_fetch_trade_catalog(cur_tc.as_ref(), cur_game, &cache_path, is_manual)
                    .await
                {
                    Ok(resolved) => {
                        heal_workbench_history_magic_items(
                            history,
                            history_handle,
                            cur_game,
                            &resolved.stat_index,
                        );
                        if resolved.content_changed {
                            on_catalog_synced.call((cur_game, Arc::clone(&resolved.stat_index)));
                        }
                        stat_index.set(PtrEqArc::new(resolved.stat_index));
                        trade_catalog.set(Some(resolved.catalog));
                        if is_manual {
                            catalog_retrying.set(false);
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load trade catalog");
                        if is_manual {
                            catalog_retrying.set(false);
                        }
                        if err.session_required {
                            notif_bus.emit(poesessid_expired_alert());
                        } else {
                            notif_bus.emit(trade_catalog_error_alert(
                                cur_game,
                                err.user_message(),
                                is_manual,
                                is_manual,
                            ));
                        }
                    }
                }
            });
            cat_task.set(Some(task));
        },
    ));

    let (effective_league, is_offline_league) =
        resolve_workbench_league(league.as_deref(), remembered_league.as_deref());
    let mut game_sig = use_signal(|| game);
    if *game_sig.peek() != game {
        game_sig.set(game);
        clear_undo_batch();
    }
    let mut league_sig = use_signal(|| effective_league.clone());
    if *league_sig.peek() != effective_league {
        league_sig.set(effective_league.clone());
        clear_undo_batch();
    }
    let cur_index = price_index();
    let base_unit = cur_index.as_ref().map_or_else(
        || default_base_unit(game).to_owned(),
        |i| i.response().base_unit.clone(),
    );
    let divine_rate = cur_index.as_ref().and_then(|i| i.response().divine_rate);

    let enqueue_history_op = move |op: DbWriteOp| {
        history_handle.enqueue_op(op);
    };

    let analyze_raw = use_callback(move |raw: String| {
        let Some(active_lg) = league_sig.peek().clone() else {
            paste_error.set(Some(
                "Connect to the Avarum server in Settings to select an active league first."
                    .to_owned(),
            ));
            return;
        };
        match parse_item_text(&raw) {
            Ok(mut parsed) => {
                paste_error.set(None);
                stat_index.peek().resolve_magic_item_base_type(&mut parsed);
                let active_game = *game_sig.peek();
                let idx_snapshot = price_index.peek().clone();
                let matched = idx_snapshot.as_deref().and_then(|idx| idx.lookup(&parsed));
                let active_unit = idx_snapshot.as_deref().map_or_else(
                    || default_base_unit(active_game).to_owned(),
                    |i| i.response().base_unit.clone(),
                );
                let entry = PriceHistoryEntry {
                    id: 0,
                    checked_at: Utc::now().timestamp(),
                    game: active_game,
                    league: active_lg,
                    item: parsed,
                    instant_base: matched.and_then(resolve_index_entry_unit_base),
                    instant_unit: active_unit,
                    icon_file: matched.and_then(|m| m.icon_file.clone()),
                    market_id: matched.and_then(|m| m.market_id),
                    live_median_base: None,
                    top_hook: matched.and_then(|m| best_positive_hook(&m.profit_hooks)),
                    starred: false,
                };
                let mut next_store = history.peek().clone();
                let id = next_store.record(entry);
                if let Some(saved) = next_store.get_entry(id) {
                    enqueue_history_op(DbWriteOp::UpsertPriceHistory(saved));
                }
                history.set(next_store);
                pending_market_tab.set(false);
                pending_handoff.set(None);
                selected_id.set(Some(id));
                show_paste.set(false);
                paste_text.set(String::new());
            }
            Err(err) => {
                paste_error.set(Some(err.user_message().to_owned()));
            }
        }
    });

    let league_entries_memo: Memo<PtrEqArc<Vec<PriceHistoryEntry>>> = use_memo(move || {
        let store = history();
        let cur_game = game_sig();
        let cur_lg = league_sig();
        let rows = cur_lg.as_deref().map_or_else(Vec::new, |lg| {
            store
                .entries
                .iter()
                .filter(|e| e.game == cur_game && e.league == lg)
                .cloned()
                .collect()
        });
        PtrEqArc::new(Arc::new(rows))
    });

    let starred_totals_memo = use_memo(move || {
        let store = history();
        let cur_game = game_sig();
        let cur_lg = league_sig();
        let idx = price_index();
        cur_lg.as_deref().map_or((0usize, 0.0f64), |lg| {
            store.starred_total_with_index(cur_game, lg, idx.as_deref())
        })
    });

    let search_matched_memo: Memo<PtrEqArc<Vec<PriceHistoryEntry>>> = use_memo(move || {
        let entries = league_entries_memo();
        let q = search_query.committed_value().trim().to_ascii_lowercase();
        if q.is_empty() {
            return entries;
        }
        let rows: Vec<PriceHistoryEntry> = entries
            .iter()
            .filter(|e| ledger_entry_matches_query(e, &q))
            .cloned()
            .collect();
        PtrEqArc::new(Arc::new(rows))
    });

    let visible_entries_memo: Memo<PtrEqArc<Vec<PriceHistoryEntry>>> = use_memo(move || {
        let matched = search_matched_memo();
        let flt = ledger_filter();
        if flt == LedgerFilter::All {
            return matched;
        }
        let rows: Vec<PriceHistoryEntry> = matched
            .iter()
            .filter(|e| match flt {
                LedgerFilter::All => true,
                LedgerFilter::Starred => e.starred,
                LedgerFilter::Rares => e.item.rarity == ItemRarity::Rare,
                LedgerFilter::Uniques => e.item.rarity == ItemRarity::Unique,
            })
            .cloned()
            .collect();
        PtrEqArc::new(Arc::new(rows))
    });

    let triage_plan_memo: Memo<Option<PtrEqArc<TriagePlan>>> = use_memo(move || {
        if workbench_mode() != WorkbenchMode::Triage {
            return None;
        }
        let matched = search_matched_memo();
        let idx = price_index();
        let floor = floor_applied();
        Some(PtrEqArc::new(Arc::new(build_triage_plan(
            &matched,
            idx.as_deref(),
            floor,
        ))))
    });

    let (starred_count, starred_sum) = starred_totals_memo();
    let query_lower = search_query.committed_value().trim().to_ascii_lowercase();
    let active_filter = ledger_filter();
    let active_mode = workbench_mode();
    let is_triage = active_mode == WorkbenchMode::Triage;
    let league_entries = league_entries_memo();
    let search_matched_entries = search_matched_memo();
    let visible_entries = visible_entries_memo();
    let triage_plan = triage_plan_memo();

    let selected_entry =
        selected_id().and_then(|id| league_entries.iter().find(|e| e.id == id).cloned());

    let freshness_ts = cur_index.as_deref().and_then(|i| {
        let resp = i.response();
        resp.exchange_updated_at
            .into_iter()
            .chain(resp.ninja_updated_at)
            .max()
    });
    let freshness = format_timestamp_freshness(freshness_ts, Utc::now().timestamp());
    let inspector_target = effective_league
        .as_ref()
        .zip(selected_entry)
        .map(|(cur_lg, entry)| (cur_lg.clone(), entry, cur_index.clone()));
    let present_inspector = use_presence_value(inspector_target, DEFAULT_EXIT_MS);
    let has_pane = present_inspector.is_some();
    let present_undo = use_presence_value(undo_cleared(), DEFAULT_EXIT_MS);
    let paste_phase = use_presence(show_paste(), DEFAULT_EXIT_MS);

    rsx! {
        div {
            class: if has_pane {
                "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row board-has-pane"
            } else {
                "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row"
            },
            // Left: Session Ledger & Paste Input
            div {
                class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col gap-4 overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5",

                // Header & Freshness
                div { class: "flex shrink-0 flex-wrap items-center justify-between gap-3",
                    div { class: "flex items-baseline gap-3",
                        h1 { class: "title-page",
                            "Price Check"
                        }
                        if is_offline_league && let Some(ref lg) = effective_league {
                            span {
                                class: "tag tag-warn inline-flex items-center gap-1",
                                title: "Disconnected from Avarum server; using last remembered league",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                span { "Offline · {lg}" }
                            }
                        }
                        if cur_index.is_some() {
                            FreshnessNote { freshness, source: "Index".to_owned() }
                        }
                    }
                    div { class: "flex flex-wrap items-center gap-2",
                        if starred_count > 0 {
                            {
                                let (primary, _) = format_dual_price(starred_sum, &base_unit, divine_rate);
                                let is_starred_view =
                                    !is_triage && active_filter == LedgerFilter::Starred;
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: is_starred_view.to_string(),
                                        title: "Filter starred items in Ledger",
                                        onclick: move |_| {
                                            workbench_mode.set(WorkbenchMode::Ledger);
                                            ledger_filter.set(if is_starred_view {
                                                LedgerFilter::All
                                            } else {
                                                LedgerFilter::Starred
                                            });
                                        },
                                        Glyph { kind: GlyphKind::StarFilled, size: 11, class: "text-bronze-hi".to_owned() }
                                        span { "{starred_count} · {primary}" }
                                    }
                                }
                            }
                        }
                        button {
                            id: "price-check-paste-btn",
                            r#type: "button",
                            class: if show_paste() { "btn-ghost btn-sm border-bronze-edge text-value" } else { "btn-bronze btn-sm" },
                            disabled: effective_league.is_none(),
                            aria_expanded: show_paste().to_string(),
                            aria_controls: paste_phase.is_mounted().then_some("paste-drawer-panel"),
                            onclick: move |_| {
                                show_paste.toggle();
                                paste_error.set(None);
                            },
                            Glyph { kind: GlyphKind::Paste, size: 13 }
                            span { "Paste Item" }
                        }
                        if !is_triage
                            && let Some(ref cur_lg) = effective_league
                            && active_filter != LedgerFilter::Starred
                            && visible_entries.iter().any(|e| !e.starred)
                        {
                            {
                                let lg_clear = cur_lg.clone();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm",
                                        title: "Clear unstarred ledger items",
                                        onclick: move |_| {
                                            let mut next = history.peek().clone();
                                            let removed = next.clear_unstarred(game, &lg_clear);
                                            if !removed.is_empty() {
                                                if selected_id
                                                    .peek()
                                                    .is_some_and(|sel| removed.iter().any(|e| e.id == sel))
                                                {
                                                    selected_id.set(None);
                                                }
                                                let removed_ids = removed.iter().map(|e| e.id).collect();
                                                enqueue_history_op(DbWriteOp::DeletePriceHistoryBatch(removed_ids));
                                                history.set(next);
                                                queue_undo_batch(UndoClearedBatch {
                                                    entries: removed,
                                                    kind: UndoBatchKind::ClearedUnstarred,
                                                });
                                            }
                                        },
                                        "Clear unstarred"
                                    }
                                }
                            }
                        }
                    }
                }

                // Corrupt legacy price_history.json / DB recovery banner
                if let Some(err) = history_handle.load_error.read().clone() {
                    div {
                        class: "flex flex-wrap items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                        role: "alert",
                        div { class: "inline-flex items-center gap-1.5",
                            Glyph { kind: GlyphKind::Warn, size: 13 }
                            span { "{err}" }
                        }
                        div { class: "flex items-center gap-2",
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    confirm_reset_history.set(false);
                                    history_handle.retry_load();
                                },
                                "Retry"
                            }
                            if confirm_reset_history() {
                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm text-danger-text",
                                    onclick: move |_| {
                                        confirm_reset_history.set(false);
                                        history_handle.reset_corrupt_store();
                                    },
                                    "Confirm Reset"
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| confirm_reset_history.set(false),
                                    "Cancel"
                                }
                            } else {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm text-danger-text",
                                    onclick: move |_| confirm_reset_history.set(true),
                                    "Reset File"
                                }
                            }
                        }
                    }
                }

                // Undo clear / remove banner
                if let Some((removed_batch, undo_phase)) = present_undo {
                    {
                        let exiting = undo_phase.is_exiting();
                        let banner_text = format_undo_banner(&removed_batch);
                        let restore_entries = removed_batch.entries;
                        rsx! {
                            div {
                                class: "banner-slot",
                                style: "--banner-gap: 1rem;",
                                "data-state": undo_phase.data_state(),
                                aria_hidden: if exiting { Some("true") } else { None },
                                div { class: "banner-slot-inner",
                                    div {
                                        class: "banner-reveal flex items-center justify-between gap-3 rounded-sm border border-bronze-edge bg-open px-3.5 py-2 text-xs",
                                        role: if exiting { None } else { Some("status") },
                                        aria_live: if exiting { None } else { Some("polite") },
                                        onmouseenter: move |_| undo_hovered.set(true),
                                        onmouseleave: move |_| undo_hovered.set(false),
                                        onfocusin: move |_| undo_focused.set(true),
                                        onfocusout: move |_| undo_focused.set(false),
                                        span { class: "nums text-body", "{banner_text}" }
                                        div { class: "flex items-center gap-1.5",
                                            button {
                                                r#type: "button",
                                                disabled: exiting,
                                                class: "btn-bronze btn-sm h-7",
                                                onclick: move |_| {
                                                    if !exiting {
                                                        let mut next = history.peek().clone();
                                                        next.restore_entries(restore_entries.clone());
                                                        enqueue_history_op(DbWriteOp::UpsertPriceHistoryBatch(restore_entries.clone()));
                                                        history.set(next);
                                                        clear_undo_batch();
                                                    }
                                                },
                                                "Undo"
                                            }
                                            button {
                                                r#type: "button",
                                                disabled: exiting,
                                                class: "icon-btn h-7 w-7",
                                                aria_label: "Dismiss undo",
                                                onclick: move |_| {
                                                    if !exiting {
                                                        clear_undo_batch();
                                                    }
                                                },
                                                Glyph { kind: GlyphKind::Close, size: 11 }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Inline paste drawer
                if paste_phase.is_mounted() {
                    div {
                        class: "collapse-slot collapse-flex-gap shrink-0",
                        style: "--collapse-gap: 1rem;",
                        "data-state": paste_phase.data_state(),
                        aria_hidden: if paste_phase.is_exiting() { Some("true") } else { None },
                        div { class: "collapse-slot-inner",
                            PasteDrawer {
                                value: paste_text(),
                                error: paste_error(),
                                exiting: paste_phase.is_exiting(),
                                oninput: move |v| {
                                    paste_text.set(v);
                                    paste_error.set(None);
                                },
                                onanalyze: move |raw: String| analyze_raw.call(raw),
                                onclose: move |()| {
                                    show_paste.set(false);
                                    focus_paste_trigger();
                                },
                            }
                        }
                    }
                }

                // Mode toggle + search + filter / triage floor bar
                div { class: "flex shrink-0 flex-col gap-1.5",
                div { class: "flex flex-wrap items-center gap-2",
                    div { class: "seg", role: "group", aria_label: "Workbench mode",
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (!is_triage).to_string(),
                            onclick: move |_| workbench_mode.set(WorkbenchMode::Ledger),
                            "Ledger"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: is_triage.to_string(),
                            onclick: move |_| workbench_mode.set(WorkbenchMode::Triage),
                            "Triage"
                        }
                    }
                    crate::ui::primitives::BoardSearchInput {
                        id: "ledger-search".to_owned(),
                        value: (search_query.draft)(),
                        placeholder: if is_triage {
                            "Filter triage…".to_owned()
                        } else {
                            "Filter ledger…".to_owned()
                        },
                        aria_label: "Filter checked items".to_owned(),
                        compact: true,
                        container_class: "min-w-[180px] flex-1 max-w-xs".to_owned(),
                        oninput: move |v| {
                            search_query.set(v);
                            ledger_vboard.reset();
                        },
                        onclear: move |()| {
                            search_query.clear();
                            ledger_vboard.reset();
                        },
                    }
                    if is_triage {
                        {
                            let (_, saved_floor) = last_floor_sync();
                            let floor_dirty = floor_input() != format_triage_floor_input(saved_floor)
                                || floor_error().is_some()
                                || floor_timer.peek().is_some();
                            rsx! {
                        TriageFloorWell {
                            value: floor_input(),
                            error: floor_error(),
                            is_dirty: floor_dirty,
                            unit: base_unit.clone(),
                            oninput: move |raw: String| {
                                floor_input.set(raw.clone());
                                if let Some(prev) = floor_timer.write().take() {
                                    prev.cancel();
                                }
                                match parse_triage_floor_input(&raw) {
                                    Ok(val) => {
                                        floor_error.set(None);
                                        if (*floor_applied.peek() - val).abs() > 1e-9 {
                                            floor_applied.set(val);
                                        }
                                        let target_game = *game_sig.peek();
                                        let task = spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(BUDGET_DEBOUNCE_MS)).await;
                                            floor_timer.set(None);
                                            on_triage_floor_change.call((target_game, val));
                                        });
                                        floor_timer.set(Some(task));
                                    }
                                    Err(msg) => {
                                        floor_error.set(Some(msg));
                                    }
                                }
                            },
                            onflush: move |()| {
                                if let Some(prev) = floor_timer.write().take() {
                                    prev.cancel();
                                }
                                let raw = floor_input.peek().clone();
                                if let Ok(val) = parse_triage_floor_input(&raw) {
                                    floor_error.set(None);
                                    floor_applied.set(val);
                                    floor_input.set(format_triage_floor_input(val));
                                    let target_game = *game_sig.peek();
                                    let (_, saved_val) = *last_floor_sync.peek();
                                    if (val - saved_val).abs() > 1e-9 {
                                        on_triage_floor_change.call((target_game, val));
                                    }
                                }
                            },
                            onrevert: move |()| {
                                if let Some(prev) = floor_timer.write().take() {
                                    prev.cancel();
                                }
                                let (_, saved) = *last_floor_sync.peek();
                                floor_applied.set(saved);
                                floor_input.set(format_triage_floor_input(saved));
                                floor_error.set(None);
                            },
                        }
                            }
                        }
                    } else {
                        div { class: "seg seg-wrap", role: "group", aria_label: "Ledger filter",
                            for (flt, lbl) in [
                                (LedgerFilter::All, "All"),
                                (LedgerFilter::Starred, "Starred"),
                                (LedgerFilter::Rares, "Rares"),
                                (LedgerFilter::Uniques, "Uniques"),
                            ] {
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (active_filter == flt).to_string(),
                                    onclick: move |_| {
                                        ledger_filter.set(flt);
                                        ledger_vboard.reset();
                                    },
                                    "{lbl}"
                                }
                            }
                        }
                    }
                }

                if is_triage {
                    FieldErrorBanner {
                        id: Some("triage-floor-err".to_owned()),
                        error: floor_error(),
                    }
                }
                }

                BoardRefreshErrorBanner {
                    error: price_index_error()
                        .map(|err| format!("Price index unavailable: {err}")),
                    on_retry: {
                        let client_retry = client.clone();
                        move |()| {
                            if let Some(ref api) = client_retry {
                                api.invalidate_board(BoardEventKind::PriceIndex);
                            }
                            manual_idx_reload.set(manual_idx_reload().wrapping_add(1));
                        }
                    },
                    on_dismiss: move |()| price_index_error.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                // Ledger or Triage board / empty state
                if effective_league.is_none() {
                    {
                        let league_ctx = try_use_context::<LeagueSwitchHandle>();
                        let leagues_loading = client.is_some()
                            && league_ctx.is_some_and(|h| (h.loading)());
                        let leagues_err = if client.is_some() {
                            league_ctx.and_then(|h| (h.error)())
                        } else {
                            None
                        };
                        rsx! {
                            div { class: "flex min-h-0 flex-1 flex-col justify-center",
                                if leagues_loading {
                                    SkeletonBoard {}
                                } else if let Some(err) = leagues_err {
                                    BoardErrorState {
                                        title: "Could not load leagues".to_owned(),
                                        error: err,
                                        on_retry: move |()| {
                                            if let Some(h) = league_ctx {
                                                h.on_retry.call(());
                                            }
                                        },
                                        on_open_settings,
                                    }
                                } else {
                                    EmptyState {
                                        title: "No active league".to_owned(),
                                        note: None,
                                        AlternateLeagueButton { game, current_league: league.clone() }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| on_open_settings.call(()),
                                            "Open Settings"
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if is_triage {
                    if search_matched_entries.is_empty() {
                        {
                            let is_filtered_empty = !query_lower.is_empty() && !league_entries.is_empty();
                            rsx! {
                                EmptyState {
                                    title: if is_filtered_empty {
                                        "No matching items".to_owned()
                                    } else {
                                        "No items checked yet".to_owned()
                                    },
                                    note: None,
                                    if is_filtered_empty {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| {
                                                search_query.clear();
                                                ledger_vboard.reset();
                                            },
                                            "Clear search"
                                        }
                                    } else {
                                        button {
                                            r#type: "button",
                                            class: "btn-bronze btn-sm",
                                            onclick: move |_| show_paste.set(true),
                                            Glyph { kind: GlyphKind::Paste, size: 13 }
                                            span { "Paste Item" }
                                        }
                                        if game == Game::Poe1 {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| analyze_raw.call(SAMPLE_POE1_RARE.to_owned()),
                                                "Sample Rare"
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| analyze_raw.call(SAMPLE_POE1_CURRENCY.to_owned()),
                                                "Divine Orb"
                                            }
                                        } else {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| analyze_raw.call(SAMPLE_POE2_RARE.to_owned()),
                                                "Sample Staff"
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| analyze_raw.call(SAMPLE_POE2_CURRENCY.to_owned()),
                                                "Exalted Orb"
                                            }
                                        }
                                        if client.is_none() {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| on_open_settings.call(()),
                                                "Settings"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if let Some(plan) = triage_plan {
                        {
                            let below_open =
                                below_floor_expanded().unwrap_or(!plan.has_actionable_items());
                            let lg_bucket_clear = effective_league.clone().unwrap_or_default();
                            rsx! {
                                TriageSummaryStrip {
                                    summary: plan.summary,
                                    base_unit: base_unit.clone(),
                                    divine_rate,
                                }
                                TriageBoard {
                                    plan,
                                    filter_reset_key: format!("{query_lower}|{}", floor_applied().to_bits()),
                                    base_unit: base_unit.clone(),
                                    divine_rate,
                                    selected_id: selected_id(),
                                    client: client.clone(),
                                    below_floor_open: below_open,
                                    on_toggle_below_floor: move |()| {
                                        below_floor_expanded.set(Some(!below_open));
                                    },
                                    on_select: move |id| {
                                        pending_market_tab.set(false);
                                        pending_handoff.set(None);
                                        selected_id.set(Some(id));
                                    },
                                    on_toggle_star: move |id| {
                                        let mut next = history.peek().clone();
                                        if let Some(starred) = next.toggle_star(id) {
                                            enqueue_history_op(DbWriteOp::UpdatePriceHistoryStarred {
                                                id,
                                                starred,
                                            });
                                            history.set(next);
                                        }
                                    },
                                    on_remove: move |id| {
                                        let mut next = history.peek().clone();
                                        if let Some(removed) = next.remove_entry(id) {
                                            if *selected_id.peek() == Some(id) {
                                                selected_id.set(None);
                                            }
                                            enqueue_history_op(DbWriteOp::DeletePriceHistory(id));
                                            history.set(next);
                                            queue_undo_batch(UndoClearedBatch {
                                                entries: vec![removed],
                                                kind: UndoBatchKind::Removed,
                                            });
                                        }
                                    },
                                    on_clear_bucket: move |(bucket, ids): (TriageBucket, HashSet<u64>)| {
                                        if ids.is_empty() {
                                            return;
                                        }
                                        let mut next = history.peek().clone();
                                        let removed =
                                            next.clear_unstarred_by_ids(game, &lg_bucket_clear, &ids);
                                        if !removed.is_empty() {
                                            if selected_id
                                                .peek()
                                                .is_some_and(|sel| removed.iter().any(|e| e.id == sel))
                                            {
                                                selected_id.set(None);
                                            }
                                            let removed_ids = removed.iter().map(|e| e.id).collect();
                                            enqueue_history_op(DbWriteOp::DeletePriceHistoryBatch(removed_ids));
                                            history.set(next);
                                            queue_undo_batch(UndoClearedBatch {
                                                entries: removed,
                                                kind: UndoBatchKind::ClearedBucket(bucket),
                                            });
                                        }
                                    },
                                    on_open_hook: move |hook: ProfitHook| {
                                        on_navigate.call(profit_hook_target(&hook, game));
                                    },
                                }
                            }
                        }
                    }
                } else if visible_entries.is_empty() {
                    {
                        let is_filtered_empty = active_filter != LedgerFilter::All || !query_lower.is_empty();
                        rsx! {
                            EmptyState {
                                title: if is_filtered_empty {
                                    "No matching items".to_owned()
                                } else {
                                    "No items checked yet".to_owned()
                                },
                                note: None,
                                if is_filtered_empty {
                                    if !query_lower.is_empty() {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| {
                                                search_query.clear();
                                                ledger_vboard.reset();
                                            },
                                            "Clear search"
                                        }
                                    }
                                    if active_filter != LedgerFilter::All {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| {
                                                ledger_filter.set(LedgerFilter::All);
                                                ledger_vboard.reset();
                                            },
                                            "Show all"
                                        }
                                    }
                                } else {
                                    button {
                                        r#type: "button",
                                        class: "btn-bronze btn-sm",
                                        onclick: move |_| show_paste.set(true),
                                        Glyph { kind: GlyphKind::Paste, size: 13 }
                                        span { "Paste Item" }
                                    }
                                    if game == Game::Poe1 {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| analyze_raw.call(SAMPLE_POE1_RARE.to_owned()),
                                            "Sample Rare"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| analyze_raw.call(SAMPLE_POE1_CURRENCY.to_owned()),
                                            "Divine Orb"
                                        }
                                    } else {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| analyze_raw.call(SAMPLE_POE2_RARE.to_owned()),
                                            "Sample Staff"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| analyze_raw.call(SAMPLE_POE2_CURRENCY.to_owned()),
                                            "Exalted Orb"
                                        }
                                    }
                                    if client.is_none() {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| on_open_settings.call(()),
                                            "Settings"
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    LedgerTable {
                        entries: visible_entries,
                        vboard: ledger_vboard,
                        selected_id: selected_id(),
                        client: client.clone(),
                        price_index: cur_index.clone(),
                        divine_rate,
                        on_select: move |id| {
                            pending_market_tab.set(false);
                            pending_handoff.set(None);
                            selected_id.set(Some(id));
                        },
                        on_close: move |()| {
                            if *show_paste.peek() {
                                show_paste.set(false);
                                focus_paste_trigger();
                            } else {
                                pending_handoff.set(None);
                                selected_id.set(None);
                            }
                        },
                        on_toggle_star: move |id| {
                            let mut next = history.peek().clone();
                            if let Some(starred) = next.toggle_star(id) {
                                enqueue_history_op(DbWriteOp::UpdatePriceHistoryStarred {
                                    id,
                                    starred,
                                });
                                history.set(next);
                            }
                        },
                        on_remove: move |id| {
                            let mut next = history.peek().clone();
                            if let Some(removed) = next.remove_entry(id) {
                                if *selected_id.peek() == Some(id) {
                                    selected_id.set(None);
                                }
                                enqueue_history_op(DbWriteOp::DeletePriceHistory(id));
                                history.set(next);
                                queue_undo_batch(UndoClearedBatch {
                                    entries: vec![removed],
                                    kind: UndoBatchKind::Removed,
                                });
                            }
                        },
                    }
                }
            }

            // Right: Docked Workbench Inspector
            if let Some(((cur_lg, entry, inspector_index), inspector_phase)) = present_inspector {
                WorkbenchInspector {
                    entry,
                    phase: inspector_phase,
                    client: client.clone(),
                    trade_client: trade_client.clone(),
                    poeprices_client: poeprices_client.clone(),
                    league: cur_lg,
                    price_index: inspector_index,
                    mod_level_index: mod_level_index(),
                    mod_levels_loading: mod_levels_loading(),
                    stat_index: stat_index(),
                    catalog_retrying: catalog_retrying(),
                    focus_market_tab: pending_market_tab(),
                    saved_tab: saved_inspector_tab(),
                    on_tab_change: move |next_tab| saved_inspector_tab.set(Some(next_tab)),
                    focus_entry_seq,
                    handoff: pending_handoff(),
                    price_check_cfg: price_check_cfg.clone(),
                    on_toggle_star: move |id| {
                        let mut next = history.peek().clone();
                        if let Some(starred) = next.toggle_star(id) {
                            enqueue_history_op(DbWriteOp::UpdatePriceHistoryStarred {
                                id,
                                starred,
                            });
                            history.set(next);
                        }
                    },
                    on_live_median: move |(id, med, active_unit): (u64, Option<f64>, String)| {
                        let mut next = history.peek().clone();
                        let unit_changed =
                            next.update_live_median_with_unit(id, med, &active_unit);
                        if unit_changed
                            && let Some(updated) = next.get_entry(id)
                        {
                            enqueue_history_op(DbWriteOp::UpsertPriceHistory(updated));
                        } else {
                            enqueue_history_op(DbWriteOp::UpdatePriceHistoryLiveMedian {
                                id,
                                live_median_base: med,
                            });
                        }
                        history.set(next);
                    },
                    on_navigate,
                    on_open_poe2_corruption,
                    on_open_settings,
                    on_retry_catalog: move |()| {
                        if !*catalog_retrying.peek() {
                            manual_cat_reload.set(manual_cat_reload().wrapping_add(1));
                        }
                    },
                    on_close: move |()| {
                        pending_market_tab.set(false);
                        pending_handoff.set(None);
                        selected_id.set(None);
                    },
                }
            }
        }
    }
}

fn focus_paste_trigger() {
    let _ = dioxus::document::eval(
        r"(function() {
            var panel = document.getElementById('paste-drawer-panel');
            var active = document.activeElement;
            var shouldRestore = !active || active === document.body || (panel && panel.contains(active));
            if (shouldRestore) {
                document.getElementById('price-check-paste-btn')?.focus({ preventScroll: true });
            }
        })();",
    );
}

#[component]
fn PasteDrawer(
    value: String,
    error: Option<String>,
    #[props(default = false)] exiting: bool,
    oninput: EventHandler<String>,
    onanalyze: EventHandler<String>,
    onclose: EventHandler<()>,
) -> Element {
    let val_submit = value.clone();
    let val_key = value.clone();
    rsx! {
        div {
            id: "paste-drawer-panel",
            class: "collapse-reveal board-card p-3.5 space-y-2.5",
            onkeydown: move |ev| {
                if !exiting && ev.key() == Key::Escape {
                    ev.prevent_default();
                    ev.stop_propagation();
                    onclose.call(());
                }
            },
            div { class: "flex items-center justify-between gap-2",
                label { r#for: "paste-item-text", class: "label-sc", "Clipboard Item Text" }
                crate::ui::primitives::CloseButton {
                    disabled: exiting,
                    aria_label: "Close paste panel".to_owned(),
                    onclick: move |_| {
                        if !exiting {
                            onclose.call(());
                        }
                    },
                }
            }
            textarea {
                id: "paste-item-text",
                class: if error.is_some() {
                    "field field-error h-28 w-full py-2 font-mono text-xs leading-relaxed resize-y"
                } else {
                    "field h-28 w-full py-2 font-mono text-xs leading-relaxed resize-y"
                },
                disabled: exiting,
                aria_invalid: error.is_some().to_string(),
                aria_describedby: if error.is_some() { Some("paste-item-err") } else { None },
                placeholder: "Paste Ctrl+C or Ctrl+Alt+C item text…",
                autofocus: !exiting,
                value: "{value}",
                oninput: move |ev| oninput.call(ev.value()),
                onkeydown: move |ev| {
                    if !exiting
                        && ev.key() == Key::Enter
                        && (ev.modifiers().ctrl() || ev.modifiers().meta())
                        && !val_key.trim().is_empty()
                    {
                        ev.prevent_default();
                        onanalyze.call(val_key.clone());
                    }
                },
            }
            FieldErrorBanner {
                id: Some("paste-item-err".to_owned()),
                error: if exiting { None } else { error.clone() },
            }
            div { class: "flex items-center justify-end gap-2",
                button {
                    r#type: "button",
                    class: "btn-bronze btn-sm",
                    disabled: exiting || val_submit.trim().is_empty(),
                    onclick: move |_| {
                        if !exiting {
                            onanalyze.call(val_submit.clone());
                        }
                    },
                    "Analyze"
                }
            }
        }
    }
}

#[component]
fn LedgerTable(
    entries: PtrEqArc<Vec<PriceHistoryEntry>>,
    vboard: VirtualBoard,
    selected_id: Option<u64>,
    client: Option<ApiClient>,
    price_index: Option<PtrEqArc<PriceIndexLookup>>,
    divine_rate: Option<f64>,
    on_select: EventHandler<u64>,
    on_close: EventHandler<()>,
    on_toggle_star: EventHandler<u64>,
    on_remove: EventHandler<u64>,
) -> Element {
    let now_unix = Utc::now().timestamp();
    let live_base_unit = price_index
        .as_ref()
        .map(|idx| idx.response().base_unit.as_str());
    let total_len = entries.len();
    let vwin = vboard.window(total_len);
    rsx! {
        div {
            class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
            "data-vboard": vboard.id(),
            "data-vboard-row-h": "48",
            "data-scroll-restore": "true",
            onmounted: move |_| vboard.measure(),
            table {
                class: "board board-star-first",
                aria_rowcount: (total_len + 1).to_string(),
                thead {
                    tr {
                        th { scope: "col", class: "w-10",
                            span { class: "sr-only", "Star" }
                        }
                        th { scope: "col", "Item" }
                        th { scope: "col", class: "text-right",
                            Tip {
                                label: "Value".to_owned(),
                                detail: "Live trade median when searched, otherwise Exchange or Ninja index".to_owned(),
                            }
                        }
                        th { scope: "col", class: "board-detail text-right",
                            Tip {
                                label: "Hook".to_owned(),
                                detail: "Top linked Avarum craft or flip opportunity".to_owned(),
                            }
                        }
                        th { scope: "col", class: "board-detail text-right", "Checked" }
                        th { scope: "col", class: "w-9",
                            span { class: "sr-only", "Remove" }
                        }
                    }
                }
                tbody {
                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                    for (offset, entry) in entries[vwin.start..vwin.end].iter().enumerate() {
                        {
                            let row_idx = vwin.start + offset;
                            let id = entry.id;
                            let is_lit = selected_id == Some(id);
                            let name_cls = rarity_text_class(entry.item.rarity);
                            let show_base = !entry.item.base_type.is_empty()
                                && entry.item.base_type != entry.item.name;
                            let specs: Vec<(String, &'static str)> = ledger_row_specs(&entry.item);
                            let matched = price_index
                                .as_deref()
                                .and_then(|idx| idx.lookup(&entry.item));
                            let icon_src = matched
                                .and_then(|m| m.icon_file.as_deref())
                                .or(entry.icon_file.as_deref())
                                .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                            let age = format_timestamp_freshness(Some(entry.checked_at), now_unix);
                            let unit_ok = entry_unit_matches_live(entry, live_base_unit);
                            let (unit_val, is_live, eff_unit) =
                                resolve_entry_valuation(entry, price_index.as_deref(), live_base_unit);
                            let stack_qty =
                                entry.item.stack_size.map_or(1, |s| s.current.max(1));
                            let total_val = unit_val.map(|v| v * f64::from(stack_qty));
                            let price_display = total_val
                                .map(|v| format_dual_price(v, eff_unit, divine_rate));
                            let stack_sub_label = (stack_qty > 1)
                                .then(|| {
                                    unit_val.map(|u| {
                                        let (unit_p, _) =
                                            format_dual_price(u, eff_unit, divine_rate);
                                        format!("{stack_qty}× · {unit_p}")
                                    })
                                })
                                .flatten();
                            let row_hook = resolve_positive_hook(entry, matched, unit_ok);
                            let remove_label = format!("Remove {}", entry.item.name);

                            rsx! {
                                tr {
                                    key: "row-{id}",
                                    class: "group",
                                    aria_rowindex: (row_idx + 2).to_string(),
                                    "data-lit": is_lit.to_string(),
                                    onclick: move |_| on_select.call(id),
                                    td { class: "px-2",
                                        button {
                                            r#type: "button",
                                            class: if entry.starred {
                                                "icon-btn h-7 w-7 text-bronze-hi"
                                            } else {
                                                "icon-btn h-7 w-7 text-faint hover:text-muted"
                                            },
                                            aria_label: if entry.starred { "Unstar item" } else { "Star item" },
                                            aria_pressed: entry.starred.to_string(),
                                            onclick: move |ev| {
                                                ev.stop_propagation();
                                                on_toggle_star.call(id);
                                            },
                                            Glyph {
                                                kind: if entry.starred {
                                                    GlyphKind::StarFilled
                                                } else {
                                                    GlyphKind::Star
                                                },
                                                size: 14,
                                            }
                                        }
                                    }
                                    td { class: "max-w-[360px]",
                                        button {
                                            id: "ledger-row-{row_idx}",
                                            r#type: "button",
                                            class: "flex w-full min-w-0 max-w-[360px] cursor-pointer items-center gap-2.5 rounded-xs text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                                            aria_pressed: is_lit.to_string(),
                                            onclick: move |ev| {
                                                ev.stop_propagation();
                                                on_select.call(id);
                                            },
                                            onkeydown: move |ev| {
                                                if vboard.handle_button_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "ledger-row",
                                                ) {
                                                    on_close.call(());
                                                }
                                            },
                                            if let Some(src) = icon_src {
                                                ItemIcon {
                                                    src,
                                                    size: 24,
                                                    lazy: true,
                                                    class: "h-6 w-6".to_owned(),
                                                }
                                            }
                                            div { class: "min-w-0",
                                                div {
                                                    class: "truncate text-sm font-medium {name_cls}",
                                                    title: "{entry.item.name}",
                                                    "{entry.item.name}"
                                                }
                                                if show_base || !specs.is_empty() {
                                                    div { class: "nums flex items-center gap-1.5 truncate text-xs text-muted",
                                                        if show_base {
                                                            span {
                                                                class: "truncate",
                                                                title: "{entry.item.base_type}",
                                                                "{entry.item.base_type}"
                                                            }
                                                        }
                                                        for (idx, (lbl, tone)) in specs.into_iter().enumerate() {
                                                            if show_base || idx > 0 {
                                                                span { class: "text-faint/60", "aria-hidden": "true", "·" }
                                                            }
                                                            span {
                                                                class: if lbl.starts_with("Imbued: ") {
                                                                    format!("min-w-0 truncate {tone}")
                                                                } else {
                                                                    format!("shrink-0 {tone}")
                                                                },
                                                                "{lbl}"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    td { class: "nums text-right whitespace-nowrap",
                                        if let Some((primary, sec)) = price_display {
                                            div { class: "flex flex-col items-end",
                                                div { class: "flex items-baseline justify-end gap-1.5",
                                                    if is_live {
                                                        span { class: "text-xs text-muted", "live" }
                                                    }
                                                    span { class: "text-sm font-medium text-value",
                                                        "{primary}"
                                                    }
                                                }
                                                 if let Some(ref stack_sub) = stack_sub_label {
                                                     span { class: "text-xs text-muted", "{stack_sub}" }
                                                 } else if let Some(s) = sec {
                                                     span { class: "text-xs text-muted", "{s}" }
                                                 }
                                             }
                                         } else {
                                             span { class: "text-xs text-faint", "—" }
                                         }
                                     }
                                     td { class: "board-detail text-right whitespace-nowrap",
                                         if let Some(ref hook) = row_hook {
                                             {
                                                 let (hook_val, hook_unit) = scale_signed_dual_price(
                                                     hook.profit_base,
                                                     eff_unit,
                                                     divine_rate,
                                                 );
                                                 rsx! {
                                                     SignedFigure {
                                                         value: hook_val,
                                                         unit: hook_unit,
                                                         size: FigureSize::Cell,
                                                     }
                                                 }
                                             }
                                         } else {
                                             span { class: "text-xs text-faint", "—" }
                                         }
                                     }
                                    td { class: "board-detail nums text-right text-xs text-muted whitespace-nowrap",
                                        "{age.label}"
                                    }
                                    td { class: "px-1.5 text-right",
                                        button {
                                            r#type: "button",
                                            class: "icon-btn h-7 w-7 text-muted hover:text-value active:text-value",
                                            title: "{remove_label}",
                                            aria_label: "{remove_label}",
                                            onclick: move |ev| {
                                                ev.stop_propagation();
                                                on_remove.call(id);
                                            },
                                            onkeydown: move |ev| {
                                                if ev.key() == Key::Enter
                                                    || ev.key() == Key::Character(" ".to_owned())
                                                {
                                                    ev.stop_propagation();
                                                }
                                            },
                                            Glyph { kind: GlyphKind::Close, size: 11 }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                }
            }
        }
    }
}

fn focus_triage_row(id: u64) {
    let script = format!("document.getElementById('triage-row-{id}')?.focus();");
    let _ = dioxus::document::eval(&script);
}

#[component]
fn TriageFloorWell(
    value: String,
    error: Option<String>,
    is_dirty: bool,
    unit: String,
    oninput: EventHandler<String>,
    onflush: EventHandler<()>,
    onrevert: EventHandler<()>,
) -> Element {
    let title = format!("Below-floor minimum value in {unit}");
    rsx! {
        div { class: "relative flex items-center gap-2",
            label { r#for: "triage-floor-input", class: "label-sc", title: "{title}", "Floor" }
            div { class: "relative w-24",
                input {
                    id: "triage-floor-input",
                    r#type: "text",
                    inputmode: "decimal",
                    class: if error.is_some() {
                        "field field-sm field-error nums w-full pr-8 text-right"
                    } else {
                        "field field-sm nums w-full pr-8 text-right"
                    },
                    aria_label: "{title}",
                    aria_invalid: error.is_some().to_string(),
                    aria_describedby: if error.is_some() { Some("triage-floor-err") } else { None },
                    placeholder: "5",
                    value: "{value}",
                    oninput: move |ev| oninput.call(ev.value()),
                    onblur: move |_| onflush.call(()),
                    onkeydown: move |ev| match ev.key() {
                        Key::Enter => {
                            ev.prevent_default();
                            onflush.call(());
                        }
                        Key::Escape if is_dirty => {
                            ev.prevent_default();
                            ev.stop_propagation();
                            onrevert.call(());
                        }
                        _ => {}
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

#[component]
fn TriageSummaryStrip(
    summary: crate::triage::TriageSummary,
    base_unit: String,
    divine_rate: Option<f64>,
) -> Element {
    let (liquid_primary, liquid_sec) =
        format_dual_price(summary.liquid_total_base, &base_unit, divine_rate);
    let (faustus_primary, _) =
        format_dual_price(summary.faustus_total_base, &base_unit, divine_rate);
    let (trade_primary, _) =
        format_dual_price(summary.trade_site_total_base, &base_unit, divine_rate);
    let has_upside = summary.craft_upside_base > 1e-9;
    let (upside_val, upside_unit) =
        scale_signed_dual_price(summary.craft_upside_base, &base_unit, divine_rate);
    let upside_tip = if has_upside && summary.priced_items > 0 {
        let (with_crafts, _) =
            format_dual_price(summary.total_with_crafts_base(), &base_unit, divine_rate);
        format!("Expected extra profit per Craft First execution ({with_crafts} total with crafts)")
    } else {
        "Additional expected profit per Craft First execution".to_owned()
    };

    rsx! {
        div { class: "shrink-0 flex flex-wrap items-center justify-between gap-x-6 gap-y-2 rounded-[5px] border border-line bg-sunken px-4 py-2.5",
            div { class: "flex flex-col",
                span { class: "label-sc",
                    Tip {
                        label: "Session Liquid".to_owned(),
                        detail: "Instant sell value across all priced items in this session".to_owned(),
                    }
                }
                div { class: "nums flex items-baseline gap-2",
                    if summary.priced_items > 0 {
                        span { class: "figure-glance text-value",
                            "{liquid_primary}"
                        }
                        if let Some(sec) = liquid_sec {
                            span { class: "text-xs text-muted", "{sec}" }
                        }
                    } else {
                        span { class: "figure-glance text-faint",
                            "—"
                        }
                    }
                }
            }
            div { class: "flex flex-wrap items-center gap-x-5 gap-y-1.5",
                div { class: "flex flex-col items-end",
                    span { class: "label-sc",
                        Tip {
                            label: "Craft Upside".to_owned(),
                            detail: upside_tip,
                        }
                    }
                    if has_upside {
                        SignedFigure {
                            value: upside_val,
                            unit: upside_unit,
                            size: FigureSize::Base,
                        }
                    } else {
                        span { class: "nums text-[15px] leading-5 text-faint", "—" }
                    }
                }
                span {
                    class: "hidden h-7 w-px bg-line-strong sm:inline-block",
                    "aria-hidden": "true",
                }
                div { class: "flex flex-col items-end",
                    span { class: "label-sc", "Faustus" }
                    span {
                        class: if summary.faustus_total_base > 0.0 {
                            "nums text-[15px] leading-5 text-value"
                        } else {
                            "nums text-[15px] leading-5 text-faint"
                        },
                        if summary.faustus_total_base > 0.0 {
                            "{faustus_primary}"
                        } else {
                            "—"
                        }
                    }
                }
                div { class: "flex flex-col items-end",
                    span { class: "label-sc", "Trade Site" }
                    span {
                        class: if summary.trade_site_total_base > 0.0 {
                            "nums text-[15px] leading-5 text-value"
                        } else {
                            "nums text-[15px] leading-5 text-faint"
                        },
                        if summary.trade_site_total_base > 0.0 {
                            "{trade_primary}"
                        } else {
                            "—"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn TriageBoard(
    plan: PtrEqArc<TriagePlan>,
    filter_reset_key: String,
    base_unit: String,
    divine_rate: Option<f64>,
    selected_id: Option<u64>,
    client: Option<ApiClient>,
    below_floor_open: bool,
    on_toggle_below_floor: EventHandler<()>,
    on_select: EventHandler<u64>,
    on_toggle_star: EventHandler<u64>,
    on_remove: EventHandler<u64>,
    on_clear_bucket: EventHandler<(TriageBucket, HashSet<u64>)>,
    on_open_hook: EventHandler<ProfitHook>,
) -> Element {
    let mut expanded_buckets = use_signal(HashSet::<TriageBucket>::new);
    let mut last_reset_key = use_signal(|| filter_reset_key.clone());
    use_effect(use_reactive(&filter_reset_key, move |next_key| {
        if *last_reset_key.peek() != next_key {
            last_reset_key.set(next_key);
            expanded_buckets.write().clear();
        }
    }));

    let cur_expanded = expanded_buckets();
    let nav_neighbors = PtrEqArc::new(Arc::new(build_triage_row_neighbors(
        &plan,
        below_floor_open,
        &cur_expanded,
    )));
    let floor_label = format!("{} {base_unit}", format_clean_amount(plan.floor));

    rsx! {
        div { class: "short-vp-triage-board min-h-[200px] min-[1120px]:min-h-0 flex-1 overflow-auto space-y-3 pr-0.5", "data-scroll-restore": "true",
            for (bucket_idx, group) in plan.buckets.iter().enumerate() {
                if !group.items.is_empty() {
                    {
                        let bucket_key = group.bucket;
                        let is_expanded =
                            bucket_key != TriageBucket::BelowFloor || below_floor_open;
                        let show_all_rows = cur_expanded.contains(&bucket_key);
                        rsx! {
                            TriageBucketSection {
                                key: "bucket-{bucket_key:?}",
                                plan: plan.clone(),
                                bucket_idx,
                                bucket: bucket_key,
                                floor_label: floor_label.clone(),
                                base_unit: base_unit.clone(),
                                divine_rate,
                                selected_id,
                                client: client.clone(),
                                nav_neighbors: nav_neighbors.clone(),
                                expanded: is_expanded,
                                show_all_rows,
                                on_toggle_show_all: move |()| {
                                    let mut set = expanded_buckets.write();
                                    if !set.remove(&bucket_key) {
                                        set.insert(bucket_key);
                                    }
                                },
                                on_toggle_expand: move |()| on_toggle_below_floor.call(()),
                                on_focus_row: move |target_id: u64| {
                                    focus_triage_row(target_id);
                                },
                                on_select,
                                on_toggle_star,
                                on_remove,
                                on_clear_bucket,
                                on_open_hook,
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn TriageBucketSection(
    plan: PtrEqArc<TriagePlan>,
    bucket_idx: usize,
    bucket: TriageBucket,
    floor_label: String,
    base_unit: String,
    divine_rate: Option<f64>,
    selected_id: Option<u64>,
    client: Option<ApiClient>,
    nav_neighbors: PtrEqArc<std::collections::HashMap<u64, TriageRowNeighbors>>,
    expanded: bool,
    show_all_rows: bool,
    on_toggle_show_all: EventHandler<()>,
    on_toggle_expand: EventHandler<()>,
    on_focus_row: EventHandler<u64>,
    on_select: EventHandler<u64>,
    on_toggle_star: EventHandler<u64>,
    on_remove: EventHandler<u64>,
    on_clear_bucket: EventHandler<(TriageBucket, HashSet<u64>)>,
    on_open_hook: EventHandler<ProfitHook>,
) -> Element {
    let (collapse_phase, animate_enter) = use_collapsible_presence(expanded, DEFAULT_EXIT_MS);
    let Some(group) = plan.buckets.get(bucket_idx) else {
        return rsx! {};
    };
    let item_count = group.items.len();
    let is_capped = item_count > TRIAGE_BUCKET_CAP_THRESHOLD && !show_all_rows;
    let visible_count = if is_capped {
        TRIAGE_BUCKET_CAP_THRESHOLD
    } else {
        item_count
    };
    let unstarred_ids = group.unstarred_ids();
    let can_clear = group.unstarred_count > 0;
    let (subtotal_primary, _) = format_dual_price(group.total_base, &base_unit, divine_rate);
    let (upside_val, upside_unit) =
        scale_signed_dual_price(group.craft_upside_base, &base_unit, divine_rate);
    let is_collapsible = bucket == TriageBucket::BelowFloor;
    let (bucket_glyph, glyph_cls) = match bucket {
        TriageBucket::CraftFirst => (GlyphKind::Anvil, "text-profit"),
        TriageBucket::FaustusInstant => (GlyphKind::Spread, "text-sell"),
        TriageBucket::TradeSite => (GlyphKind::PriceCheck, "text-value"),
        TriageBucket::BelowFloor => (GlyphKind::ChevronDown, "text-muted"),
    };
    let show_table = !is_collapsible || collapse_phase.is_mounted();

    let bucket_table = show_table.then(|| {
        rsx! {
            table {
                class: "board board-star-first",
                aria_rowcount: (visible_count + 1).to_string(),
                thead {
                    tr {
                        th { scope: "col", class: "w-10",
                            span { class: "sr-only", "Star" }
                        }
                        th { scope: "col", "Item" }
                        match bucket {
                            TriageBucket::CraftFirst => rsx! {
                                th { scope: "col", "Upgrade" }
                                th { scope: "col", class: "board-detail text-right", "Sell Now" }
                                th { scope: "col", class: "text-right",
                                    Tip {
                                        label: "Upgraded".to_owned(),
                                        detail: "Instant value plus expected craft hook profit".to_owned(),
                                    }
                                }
                            },
                            TriageBucket::FaustusInstant => rsx! {
                                th { scope: "col", class: "board-detail text-right", "Rate" }
                                th { scope: "col", class: "board-detail text-right", "Qty" }
                                th { scope: "col", class: "text-right", "Total" }
                            },
                            TriageBucket::TradeSite => rsx! {
                                th { scope: "col", class: "board-detail text-right", "Source" }
                                th { scope: "col", class: "text-right", "Value" }
                            },
                            TriageBucket::BelowFloor => rsx! {
                                th { scope: "col", class: "text-right", "Value" }
                            },
                        }
                        th { scope: "col", class: "w-9",
                            span { class: "sr-only", "Remove" }
                        }
                    }
                }
                tbody {
                    for (row_idx, item) in group.items[..visible_count].iter().enumerate() {
                        {
                            let neighbors = nav_neighbors
                                .get(&item.entry.id)
                                .copied()
                                .unwrap_or_default();
                            rsx! {
                                TriageItemRow {
                                    key: "triage-row-{item.entry.id}",
                                    item: item.clone(),
                                    row_idx,
                                    bucket,
                                    base_unit: base_unit.clone(),
                                    divine_rate,
                                    selected_id,
                                    client: client.clone(),
                                    neighbors,
                                    on_focus_row,
                                    on_select,
                                    on_toggle_star,
                                    on_remove,
                                    on_open_hook,
                                }
                            }
                        }
                    }
                }
            }
            if item_count > TRIAGE_BUCKET_CAP_THRESHOLD {
                div { class: "flex items-center justify-center rounded-b-[4px] border-t border-line bg-raised px-3 py-1.5",
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm nums",
                        onclick: move |_| on_toggle_show_all.call(()),
                        if is_capped {
                            "Show all {item_count} items"
                        } else {
                            "Show first {TRIAGE_BUCKET_CAP_THRESHOLD}"
                        }
                    }
                }
            }
        }
    });

    rsx! {
        section {
            class: "board-card triage-bucket-card",
            aria_label: "{bucket.label()}",
            div {
                class: if is_collapsible {
                    if show_table {
                        "flex flex-wrap items-center justify-between gap-2 rounded-t-[4px] bg-raised px-3 py-2"
                    } else {
                        "flex flex-wrap items-center justify-between gap-2 rounded-[4px] bg-raised px-3 py-2"
                    }
                } else {
                    "flex flex-wrap items-center justify-between gap-2 rounded-t-[4px] border-b border-line-strong bg-raised px-3 py-2"
                },
                div { class: "flex items-center gap-2 min-w-0",
                    if is_collapsible {
                        button {
                            r#type: "button",
                            class: "triage-bucket-toggle",
                            aria_expanded: expanded.to_string(),
                            aria_controls: "triage-bucket-below-floor",
                            onclick: move |_| on_toggle_expand.call(()),
                            span {
                                class: if expanded {
                                    "inline-flex shrink-0 text-muted rotate-0 transition-transform duration-base motion-reduce:transition-none"
                                } else {
                                    "inline-flex shrink-0 text-muted -rotate-90 transition-transform duration-base motion-reduce:transition-none"
                                },
                                Glyph { kind: bucket_glyph, size: 13 }
                            }
                            span { class: "label-sc text-body", "{bucket.label()}" }
                            span { class: "nums text-xs text-muted", "· {item_count}" }
                            span { class: "nums text-xs text-faint", "< {floor_label}" }
                        }
                    } else {
                        div { class: "flex items-center gap-2",
                            Glyph { kind: bucket_glyph, size: 13, class: glyph_cls.to_owned() }
                            span { class: "label-sc text-value", "{bucket.label()}" }
                            span { class: "nums text-xs text-muted", "· {item_count}" }
                        }
                    }
                }
                div { class: "flex items-center gap-3",
                    div { class: "nums flex items-baseline gap-2.5 text-xs",
                        if group.total_base > 0.0 {
                            span { class: "font-medium text-value", "{subtotal_primary}" }
                        }
                        if bucket == TriageBucket::CraftFirst && group.craft_upside_base > 1e-9 {
                            SignedFigure {
                                value: upside_val,
                                unit: upside_unit,
                                size: FigureSize::Cell,
                            }
                        }
                    }
                    button {
                        r#type: "button",
                        class: "inline-action-btn",
                        disabled: !can_clear,
                        title: if can_clear {
                            format!("{} unstarred items (starred items are kept)", bucket.clear_label())
                        } else {
                            "All items in this bucket are starred".to_owned()
                        },
                        onclick: move |_| on_clear_bucket.call((bucket, unstarred_ids.clone())),
                        "{bucket.clear_label()}"
                    }
                }
            }

            if let Some(table_el) = bucket_table {
                if is_collapsible {
                    {
                        let exiting = collapse_phase.is_exiting();
                        rsx! {
                            div {
                                id: "triage-bucket-below-floor",
                                class: "collapse-slot",
                                "data-state": collapse_phase.data_state(),
                                "data-enter": if animate_enter { "animated" } else { "settled" },
                                aria_hidden: if exiting { Some("true") } else { None },
                                "inert": exiting.then_some(""),
                                div { class: "collapse-slot-inner",
                                    div { class: "collapse-reveal border-t border-line-strong",
                                        {table_el}
                                    }
                                }
                            }
                        }
                    }
                } else {
                    {table_el}
                }
            }
        }
    }
}

#[component]
fn TriageItemRow(
    item: TriagedItem,
    row_idx: usize,
    bucket: TriageBucket,
    base_unit: String,
    divine_rate: Option<f64>,
    selected_id: Option<u64>,
    client: Option<ApiClient>,
    neighbors: TriageRowNeighbors,
    on_focus_row: EventHandler<u64>,
    on_select: EventHandler<u64>,
    on_toggle_star: EventHandler<u64>,
    on_remove: EventHandler<u64>,
    on_open_hook: EventHandler<ProfitHook>,
) -> Element {
    let entry = item.entry;
    let id = entry.id;
    let prev_id = neighbors.prev;
    let next_id = neighbors.next;
    let first_id = neighbors.first;
    let last_id = neighbors.last;
    let is_lit = selected_id == Some(id);
    let name_cls = rarity_text_class(entry.item.rarity);
    let show_base = !entry.item.base_type.is_empty() && entry.item.base_type != entry.item.name;
    let specs: Vec<(String, &'static str)> =
        item_meta_specs(&entry.item).into_iter().take(3).collect();
    let icon_src = item
        .icon_file
        .as_deref()
        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
    let remove_label = format!("Remove {}", entry.item.name);
    let total_display = item
        .total_base
        .map(|v| format_dual_price(v, &base_unit, divine_rate));
    let unit_rate_label = item
        .unit_base
        .map(|v| format!("{} {base_unit}", format_clean_amount(v)));
    let upgraded_display = item
        .upgraded_base
        .map(|v| format_dual_price(v, &base_unit, divine_rate));
    let is_muted_row = bucket == TriageBucket::BelowFloor;

    rsx! {
        tr {
            class: "group",
            aria_rowindex: (row_idx + 2).to_string(),
            "data-lit": is_lit.to_string(),
            "data-muted": is_muted_row.to_string(),
            onclick: move |_| on_select.call(id),
            td { class: "px-2",
                button {
                    r#type: "button",
                    class: if entry.starred {
                        "icon-btn h-7 w-7 text-bronze-hi"
                    } else {
                        "icon-btn h-7 w-7 text-faint hover:text-muted"
                    },
                    aria_label: if entry.starred { "Unstar item" } else { "Star item" },
                    aria_pressed: entry.starred.to_string(),
                    onclick: move |ev| {
                        ev.stop_propagation();
                        on_toggle_star.call(id);
                    },
                    Glyph {
                        kind: if entry.starred {
                            GlyphKind::StarFilled
                        } else {
                            GlyphKind::Star
                        },
                        size: 14,
                    }
                }
            }
            td { class: "max-w-[360px]",
                button {
                    id: "triage-row-{id}",
                    r#type: "button",
                    class: "flex w-full min-w-0 max-w-[360px] cursor-pointer items-center gap-2.5 rounded-xs text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                    aria_pressed: is_lit.to_string(),
                    onclick: move |ev| {
                        ev.stop_propagation();
                        on_select.call(id);
                    },
                    onkeydown: move |ev| match ev.key() {
                        Key::ArrowDown => {
                            if let Some(target) = next_id {
                                ev.prevent_default();
                                on_focus_row.call(target);
                            }
                        }
                        Key::ArrowUp => {
                            if let Some(target) = prev_id {
                                ev.prevent_default();
                                on_focus_row.call(target);
                            }
                        }
                        Key::Home => {
                            if let Some(target) = first_id {
                                ev.prevent_default();
                                on_focus_row.call(target);
                            }
                        }
                        Key::End => {
                            if let Some(target) = last_id {
                                ev.prevent_default();
                                on_focus_row.call(target);
                            }
                        }
                        _ => {}
                    },
                    if let Some(src) = icon_src {
                        ItemIcon {
                            src,
                            size: 24,
                            lazy: true,
                            class: "h-6 w-6".to_owned(),
                        }
                    }
                    div { class: "min-w-0",
                        div {
                            class: "truncate text-sm font-medium {name_cls}",
                            title: "{entry.item.name}",
                            "{entry.item.name}"
                        }
                        if show_base || !specs.is_empty() {
                            div { class: "nums flex items-center gap-1.5 truncate text-xs text-muted",
                                if show_base {
                                    span {
                                        class: "truncate",
                                        title: "{entry.item.base_type}",
                                        "{entry.item.base_type}"
                                    }
                                }
                                for (idx, (lbl, tone)) in specs.into_iter().enumerate() {
                                    if show_base || idx > 0 {
                                        span { class: "text-faint/60", "aria-hidden": "true", "·" }
                                    }
                                    span { class: "shrink-0 {tone}", "{lbl}" }
                                }
                            }
                        }
                    }
                }
            }
            match bucket {
                TriageBucket::CraftFirst => rsx! {
                    td { class: "whitespace-nowrap",
                        if let Some(ref hook) = item.hook {
                            {
                                let hook_click = hook.clone();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "inline-action-btn max-w-[180px]",
                                        title: "{hook.label}",
                                        onclick: move |ev| {
                                            ev.stop_propagation();
                                            on_open_hook.call(hook_click.clone());
                                        },
                                        onkeydown: move |ev| {
                                            if ev.key() == Key::Enter
                                                || ev.key() == Key::Character(" ".to_owned())
                                            {
                                                ev.stop_propagation();
                                            }
                                        },
                                        Glyph { kind: GlyphKind::Anvil, size: 11, class: "text-bronze-hi".to_owned() }
                                        span { class: "truncate", "{hook.label}" }
                                        Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "text-muted".to_owned() }
                                    }
                                }
                            }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                    td { class: "board-detail nums text-right whitespace-nowrap",
                        if let Some((primary, sec)) = total_display {
                            div { class: "flex flex-col items-end",
                                span { class: "text-sm text-muted", "{primary}" }
                                if let Some(s) = sec {
                                    span { class: "text-xs text-faint", "{s}" }
                                }
                            }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                    td { class: "nums text-right whitespace-nowrap",
                        div { class: "flex flex-col items-end",
                            if let Some((up_primary, _)) = upgraded_display {
                                span { class: "text-sm font-medium text-value", "{up_primary}" }
                            }
                            if let Some(ref hook) = item.hook {
                                {
                                    let (delta_val, delta_unit) = scale_signed_dual_price(
                                        hook.profit_base,
                                        &base_unit,
                                        divine_rate,
                                    );
                                    rsx! {
                                        SignedFigure {
                                            value: delta_val,
                                            unit: delta_unit,
                                            size: FigureSize::Cell,
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                TriageBucket::FaustusInstant => rsx! {
                    td { class: "board-detail nums text-right whitespace-nowrap",
                        if let Some(ref rate_lbl) = unit_rate_label {
                            span { class: "text-xs text-muted", "{rate_lbl}" }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                    td { class: "board-detail nums text-right text-xs text-muted whitespace-nowrap",
                        "×{item.stack_qty}"
                    }
                    td { class: "nums text-right whitespace-nowrap",
                        if let Some((primary, sec)) = total_display {
                            div { class: "flex flex-col items-end",
                                span { class: "text-sm font-medium text-value", "{primary}" }
                                if let Some(s) = sec {
                                    span { class: "text-xs text-muted", "{s}" }
                                }
                            }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                },
                TriageBucket::TradeSite => rsx! {
                    td { class: "board-detail nums text-right text-xs text-muted whitespace-nowrap",
                        if matches!(
                            item.price_source,
                            TriagePriceSource::Unpriced | TriagePriceSource::Index
                        ) && let Some(ref tr) = item.poe2_triage
                        {
                            span { class: "tag tag-profit",
                                Glyph { kind: GlyphKind::Check, size: 11 }
                                "{tr.summary_tag}"
                            }
                        } else {
                            match item.price_source {
                                TriagePriceSource::Live => "Live",
                                TriagePriceSource::Exchange => "Exchange",
                                TriagePriceSource::Index => "Ninja",
                                TriagePriceSource::Unpriced => "—",
                            }
                        }
                    }
                    td { class: "nums text-right whitespace-nowrap",
                        if let Some((primary, sec)) = total_display {
                            div { class: "flex flex-col items-end",
                                span { class: "text-sm font-medium text-value", "{primary}" }
                                if let Some(s) = sec {
                                    span { class: "text-xs text-muted", "{s}" }
                                }
                            }
                        } else if let Some(ref tr) = item.poe2_triage {
                            span { class: "text-xs font-medium text-profit", "{tr.verdict.label()}" }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                },
                TriageBucket::BelowFloor => rsx! {
                    td { class: "nums text-right whitespace-nowrap",
                        if let Some(ref tr) = item.poe2_triage
                            && item.price_source != TriagePriceSource::Live
                        {
                            div { class: "flex items-center justify-end gap-1.5",
                                if tr.verdict == TriageVerdict::Reforge {
                                    span { class: "tag tag-warn",
                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                        "{tr.verdict.label()}"
                                    }
                                } else {
                                    span { class: "tag", "{tr.verdict.label()}" }
                                }
                                if let Some((primary, _)) = total_display {
                                    span { class: "text-xs text-muted", "{primary}" }
                                }
                            }
                        } else if let Some((primary, _)) = total_display {
                            span { class: "text-sm text-muted", "{primary}" }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                },
            }
            td { class: "px-1.5 text-right",
                button {
                    r#type: "button",
                    class: "icon-btn h-7 w-7 text-muted hover:text-value active:text-value",
                    title: "{remove_label}",
                    aria_label: "{remove_label}",
                    onclick: move |ev| {
                        ev.stop_propagation();
                        on_remove.call(id);
                    },
                    onkeydown: move |ev| {
                        if ev.key() == Key::Enter || ev.key() == Key::Character(" ".to_owned()) {
                            ev.stop_propagation();
                        }
                    },
                    Glyph { kind: GlyphKind::Close, size: 11 }
                }
            }
        }
    }
}

fn default_tab_for_item(item: &ParsedItem) -> InspectorTab {
    if item.is_commodity() || item.rarity == ItemRarity::Gem {
        InspectorTab::MarketCrafts
    } else {
        InspectorTab::ModLab
    }
}

/// Initial interactive state hydrated into `WorkbenchInspector`, populated warm
/// from an [`OverlayHandoffSnapshot`] when escalating from the floating overlay
/// or built fresh from smart defaults otherwise.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq)]
struct WorkbenchSeed {
    filters: ActiveFilters,
    search_result: Option<TradeSearchResult>,
    searched_payload: Option<serde_json::Value>,
    searched_filters: Option<ActiveFilters>,
    active_preset: Option<WhatIfPreset>,
    iron_rune_tier: IronRuneTier,
    saved_base_filters: Option<ActiveFilters>,
    baseline_result: Option<TradeSearchResult>,
    baseline_payload: Option<serde_json::Value>,
    baseline_median: Option<f64>,
    auto_searched: bool,
    from_handoff: bool,
    result_relaxed: bool,
    poeprices_estimate: Option<PoePricesEstimate>,
    poeprices_fetched: bool,
}

#[derive(Clone)]
struct WorkbenchSearchDispatch {
    filters: ActiveFilters,
    is_what_if: bool,
    debounce_ms: u64,
    force: bool,
    allow_auto_relax: bool,
}

/// Builds smart Trade filters for a workbench history `entry`, choosing the
/// default listing currency tier from `price_index` (or `entry.instant_base`
/// only when its unit matches `price_index`'s `base_unit`).
fn build_workbench_smart_filters(
    entry: &PriceHistoryEntry,
    stat_index: &StatIndex,
    roll_tolerance_pct: u8,
    price_index: Option<&PriceIndexLookup>,
) -> ActiveFilters {
    let mut filters = build_smart_filters(&entry.item, stat_index, entry.game, roll_tolerance_pct);
    if entry.item.rarity == ItemRarity::Unique && entry.item.has_flag(ItemFlag::Unidentified) {
        apply_unid_unique_smart_defaults(
            &entry.item,
            entry.game,
            stat_index,
            price_index,
            &mut filters,
        );
    }
    filters
}

/// Applies a user-triggered listing currency change in the workbench inspector.
///
/// Returns `false` when `next_cur` matches the active currency. When What-If is
/// active (`saved_base_filters` is `Some`), updates `saved_base_filters`'s
/// currency and clears any stale `baseline_result` / `baseline_median` captured
/// under the previous currency so exiting What-If refetches cleanly and
/// `WhatIfBar` never compares medians across mismatched currencies.
fn apply_workbench_currency_change(
    filters: &mut ActiveFilters,
    saved_base_filters: &mut Option<ActiveFilters>,
    baseline_result: &mut Option<TradeSearchResult>,
    baseline_median: &mut Option<f64>,
    next_cur: Option<String>,
) -> bool {
    if filters.price_currency == next_cur {
        return false;
    }
    filters.price_currency.clone_from(&next_cur);
    *baseline_median = None;
    if let Some(base_f) = saved_base_filters.as_mut()
        && base_f.price_currency != next_cur
    {
        base_f.price_currency = next_cur;
        *baseline_result = None;
    }
    true
}

impl WorkbenchSeed {
    fn resolve(
        entry: &PriceHistoryEntry,
        league: &str,
        stat_index: &StatIndex,
        roll_tolerance_pct: u8,
        price_index: Option<&PriceIndexLookup>,
        handoff: Option<&OverlayHandoffSnapshot>,
    ) -> Self {
        if let Some(h) = handoff
            && h.entry_id == Some(entry.id)
            && h.game == entry.game
            && (h.league.is_empty() || h.league == league)
        {
            let searched_payload = h
                .searched_filters
                .as_ref()
                .map(|sf| build_trade_search_payload(&h.item, sf, h.game))
                .or_else(|| {
                    h.search_result
                        .as_ref()
                        .map(|_| build_trade_search_payload(&h.item, &h.filters, h.game))
                });
            let baseline_payload = h
                .baseline_searched_filters
                .as_ref()
                .map(|bsf| build_trade_search_payload(&h.item, bsf, h.game))
                .or_else(|| {
                    h.active_preset
                        .is_none()
                        .then(|| searched_payload.clone())
                        .flatten()
                });
            let live_unit = price_index.map(|i| i.response().base_unit.as_str());
            let unit_ok = entry_unit_matches_live(entry, live_unit);
            let is_unid_unique = entry.item.rarity == ItemRarity::Unique
                && entry.item.has_flag(ItemFlag::Unidentified);
            let baseline_median = if h.active_preset == Some(WhatIfPreset::Identified)
                || is_unid_unique
                || h.baseline_result.is_some()
                || h.search_result.is_some()
                || !is_broad_price_currency(h.filters.price_currency.as_deref(), h.game)
                || !unit_ok
            {
                h.baseline_median
            } else {
                h.baseline_median.or(entry.live_median_base)
            };
            let searched_filters = h
                .searched_filters
                .clone()
                .or_else(|| h.search_result.as_ref().map(|_| h.filters.clone()));
            return Self {
                filters: h.filters.clone(),
                auto_searched: h.search_result.is_some(),
                search_result: h.search_result.clone(),
                searched_payload,
                searched_filters,
                active_preset: h.active_preset,
                iron_rune_tier: h.iron_rune_tier,
                saved_base_filters: h.saved_base_filters.clone(),
                baseline_result: h.baseline_result.clone(),
                baseline_payload,
                baseline_median,
                from_handoff: true,
                result_relaxed: h.result_relaxed,
                poeprices_estimate: h.poeprices_estimate.clone(),
                poeprices_fetched: h.poeprices_fetched,
            };
        }
        let filters =
            build_workbench_smart_filters(entry, stat_index, roll_tolerance_pct, price_index);
        let live_unit = price_index.map(|i| i.response().base_unit.as_str());
        let unit_ok = entry_unit_matches_live(entry, live_unit);
        let is_ambiguous_unid_unique = entry.item.rarity == ItemRarity::Unique
            && entry.item.has_flag(ItemFlag::Unidentified)
            && (!stat_index.has_unique_catalog()
                || resolve_unid_unique_candidates(
                    &entry.item,
                    entry.game,
                    stat_index,
                    price_index,
                )
                .len()
                    != 1);
        Self {
            filters,
            search_result: None,
            searched_payload: None,
            searched_filters: None,
            active_preset: None,
            iron_rune_tier: IronRuneTier::default(),
            saved_base_filters: None,
            baseline_result: None,
            baseline_payload: None,
            baseline_median: if is_ambiguous_unid_unique || !unit_ok {
                None
            } else {
                entry.live_median_base
            },
            auto_searched: false,
            from_handoff: false,
            result_relaxed: false,
            poeprices_estimate: None,
            poeprices_fetched: false,
        }
    }
}

/// Resolves the fresh unidentified live median in base currency for the
/// workbench `UnidIdWorthStrip`, requiring exact payload parity so stale
/// baselines or edited bounds never produce bogus EV verdicts.
#[allow(clippy::too_many_arguments)]
fn resolve_workbench_unid_price_base(
    item: &ParsedItem,
    game: Game,
    active_preset: Option<WhatIfPreset>,
    cur_filters: &ActiveFilters,
    saved_base_filters: Option<&ActiveFilters>,
    baseline_payload: Option<&serde_json::Value>,
    baseline_median: Option<f64>,
    searched_payload: Option<&serde_json::Value>,
    live_median: Option<f64>,
) -> Option<f64> {
    if active_preset == Some(WhatIfPreset::Identified) {
        let saved_base = saved_base_filters?;
        let base_pl = baseline_payload?;
        if saved_base.identified != Some(false)
            || saved_base.selected_unique_name != cur_filters.selected_unique_name
        {
            return None;
        }
        if build_trade_search_payload(item, saved_base, game) != *base_pl {
            return None;
        }
        baseline_median
    } else if active_preset.is_none() && cur_filters.identified == Some(false) {
        let searched_pl = searched_payload?;
        if build_trade_search_payload(item, cur_filters, game) != *searched_pl {
            return None;
        }
        live_median
    } else {
        None
    }
}

/// Returns `true` when `WorkbenchInspector` should automatically run a live
/// Trade search for an inspected item.
///
/// Only Currency Exchange matches (`exchange_buy` or `exchange_sell` present)
/// and non-auto-searchable commodities stay instant-only; `poe.ninja`-only
/// stash matches still auto-search live Trade when auto-search is enabled.
fn should_auto_search_workbench(
    auto_search_enabled: bool,
    matched: Option<&PriceIndexEntry>,
    live_median: Option<f64>,
    upgraded_catalog: bool,
    filters: &ActiveFilters,
    already_searched: bool,
) -> bool {
    let is_exchange_matched =
        matched.is_some_and(|m| m.exchange_buy.is_some() || m.exchange_sell.is_some());
    auto_search_enabled
        && !is_exchange_matched
        && (live_median.is_none() || upgraded_catalog)
        && filters.auto_search
        && !already_searched
}

/// Returns `true` when `WorkbenchInspector` should automatically query
/// `poeprices.info` in parallel for an inspected PoE 1 identified rare item.
fn should_fetch_poeprices_workbench(
    cfg: &PriceCheckConfig,
    game: Game,
    league: &str,
    item: &ParsedItem,
    client: Option<&PoePricesClient>,
    already_fetched: bool,
    phase: PresencePhase,
) -> bool {
    !phase.is_exiting()
        && !already_fetched
        && cfg.poeprices_enabled
        && client.is_some()
        && !league.trim().is_empty()
        && is_eligible_for_poeprices(game, item)
}

/// Advances the `WorkbenchInspector` tab transition sequence only when switching
/// to a different tab so clicking the already-active tab never replays the settle animation.
const fn next_inspector_tab_swap_seq(current: InspectorTab, target: InspectorTab, seq: u64) -> u64 {
    match (current, target) {
        (InspectorTab::ModLab, InspectorTab::ModLab)
        | (InspectorTab::MarketCrafts, InspectorTab::MarketCrafts) => seq,
        _ => seq.wrapping_add(1),
    }
}

/// Pure PoE 2 deterministic 3-to-1 Unique Reforge vs. Divine Orb reroll comparison
/// for the Price Check Workbench detail pane.
#[derive(Debug, Clone, Copy, PartialEq)]
struct UniqueReforgeCheck {
    /// Uncorrupted floor price of 1 copy in Divine Orbs.
    floor_divine: f64,
    /// Cost of 2 sacrificed extra uncorrupted copies (`2 * floor_divine`) in Divine Orbs.
    reforge_cost_divine: f64,
    /// Signed Divine Orb delta vs. spending 1 Divine Orb (`1.0 - reforge_cost_divine`).
    /// Positive when 3->1 saves Divines; negative or zero when 1 Divine Orb is cheaper.
    divine_savings: f64,
    /// `true` when `reforge_cost_divine < 1.0`.
    cheaper_than_divine: bool,
    /// `true` when matched uncorrupted poe.ninja listings are missing or `< 5`.
    thin: bool,
}

fn is_non_reforgeable_poe2_unique_class(item_class: &str) -> bool {
    matches!(
        item_class.trim(),
        "Relics" | "Sanctified Relics" | "Sanctum Relics"
    )
}

fn compute_unique_reforge_check(
    game: Game,
    item: &ParsedItem,
    matched: Option<&PriceIndexEntry>,
    fallback_base_price: Option<f64>,
    divine_rate: Option<f64>,
) -> Option<UniqueReforgeCheck> {
    if game != Game::Poe2
        || item.rarity != ItemRarity::Unique
        || item.flags.contains(&ItemFlag::Corrupted)
        || item.flags.contains(&ItemFlag::Mirrored)
        || item.flags.contains(&ItemFlag::Sanctified)
        || item.flags.contains(&ItemFlag::Unidentified)
        || is_non_reforgeable_poe2_unique_class(&item.item_class)
    {
        return None;
    }
    if let Some(m) = matched
        && !avarum_core::conversions::POE2_UNIQUE_REFORGE_OVERVIEWS.contains(&m.category.as_str())
    {
        return None;
    }
    let dr = divine_rate.filter(|&r| r.is_finite() && r > 0.0)?;
    let matched_price = matched.filter(|m| !m.corrupted).and_then(|m| {
        let floor = m
            .base_value
            .filter(|&v| v.is_finite() && v > 0.0)
            .map(|b| b / dr)
            .or_else(|| m.divine_value.filter(|&v| v.is_finite() && v > 0.0))?;
        let thin = m.listings.unwrap_or(0) < avarum_core::conversions::MIN_UNIQUE_REFORGE_LISTINGS;
        Some((floor, thin))
    });
    let (floor_divine, thin) = if let Some(pair) = matched_price {
        pair
    } else {
        let floor = fallback_base_price
            .filter(|&v| v.is_finite() && v > 0.0)
            .map(|b| b / dr)?;
        (floor, true)
    };
    if !floor_divine.is_finite() || floor_divine <= 0.0 {
        return None;
    }
    let reforge_cost_divine = 2.0 * floor_divine;
    let divine_savings = 1.0 - reforge_cost_divine;
    Some(UniqueReforgeCheck {
        floor_divine,
        reforge_cost_divine,
        divine_savings,
        cheaper_than_divine: reforge_cost_divine < 1.0,
        thin,
    })
}

#[component]
fn WorkbenchInspector(
    entry: PriceHistoryEntry,
    #[props(default = PresencePhase::Entered)] phase: PresencePhase,
    client: Option<ApiClient>,
    trade_client: Option<TradeClient>,
    poeprices_client: Option<PoePricesClient>,
    league: String,
    price_index: Option<PtrEqArc<PriceIndexLookup>>,
    mod_level_index: PtrEqArc<ModLevelIndex>,
    #[props(default = false)] mod_levels_loading: bool,
    stat_index: PtrEqArc<StatIndex>,
    catalog_retrying: bool,
    focus_market_tab: bool,
    saved_tab: Option<InspectorTab>,
    on_tab_change: EventHandler<InspectorTab>,
    focus_entry_seq: u64,
    #[props(default = None)] handoff: Option<OverlayHandoffSnapshot>,
    price_check_cfg: PriceCheckConfig,
    on_toggle_star: EventHandler<u64>,
    on_live_median: EventHandler<(u64, Option<f64>, String)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_open_poe2_corruption: EventHandler<Poe2CorruptionPrefill>,
    on_open_settings: EventHandler<()>,
    on_retry_catalog: EventHandler<()>,
    on_close: EventHandler<()>,
) -> Element {
    let notif_bus = use_context::<NotificationBus>();
    let initial_seed = WorkbenchSeed::resolve(
        &entry,
        &league,
        &stat_index,
        price_check_cfg.roll_tolerance_pct,
        price_index.as_deref(),
        handoff.as_ref(),
    );
    let mut loaded_key = use_signal(|| (entry.id, league.clone()));
    let mut swap_seq = use_signal(|| 0u64);
    let mut tab_swap_seq = use_signal(|| 0u64);
    let mut entry_sig = use_signal(|| entry.clone());
    let mut league_sig = use_signal(|| league.clone());
    let mut tab = use_signal(|| {
        if focus_market_tab {
            InspectorTab::MarketCrafts
        } else {
            saved_tab.unwrap_or_else(|| default_tab_for_item(&entry.item))
        }
    });
    let mut last_market_focus_seq = use_signal(|| focus_entry_seq);
    let mut active_preset = use_signal(|| initial_seed.active_preset);
    let mut iron_rune_tier = use_signal(|| initial_seed.iron_rune_tier);
    let mut baseline_median = use_signal(|| initial_seed.baseline_median);
    let mut filters = use_signal(|| initial_seed.filters.clone());
    // Snapshot of the user's pre-What-If filters & baseline result so toggling presets preserves edits.
    let mut saved_base_filters = use_signal(|| initial_seed.saved_base_filters.clone());
    let mut baseline_result = use_signal(|| initial_seed.baseline_result.clone());
    let mut baseline_payload = use_signal(|| initial_seed.baseline_payload.clone());
    let mut hydrated_from_handoff = use_signal(|| initial_seed.from_handoff);

    // Keep reactive signals for latest props so async callbacks never read stale mount snapshots.
    let mut price_index_sig = use_signal(|| price_index.clone());
    if *price_index_sig.peek() != price_index {
        price_index_sig.set(price_index.clone());
    }
    let mut stat_index_sig = use_signal(|| stat_index.clone());
    if *stat_index_sig.peek() != stat_index {
        stat_index_sig.set(stat_index.clone());
    }
    let mut trade_client_sig = use_signal(|| trade_client.clone());
    if *trade_client_sig.peek() != trade_client {
        trade_client_sig.set(trade_client.clone());
    }

    // Rebuild smart filters if stat_index finishes loading after initial mount.
    let mut had_stats = use_signal(|| !stat_index.is_empty());
    let mut search_result = use_signal(|| initial_seed.search_result.clone());
    let mut searched_payload = use_signal(|| initial_seed.searched_payload.clone());
    let mut searched_filters = use_signal(|| initial_seed.searched_filters.clone());
    let mut search_loading = use_signal(|| false);
    let mut search_queued_secs = use_signal(|| Option::<u64>::None);
    let mut pending_debounce = use_signal(|| false);
    let mut pending_dur_ms = use_signal(|| FilterChangeKind::Toggle.debounce_ms().unwrap_or(900));
    let mut search_result_gen = use_signal(|| 0u64);
    let mut glance_baseline_gen = use_signal(|| 0u64);
    let mut loading_more = use_signal(|| false);
    let mut loading_more_queued_secs = use_signal(|| Option::<u64>::None);
    let mut search_error = use_signal(|| Option::<String>::None);
    let mut search_task = use_signal(|| Option::<Task>::None);
    let mut load_more_task = use_signal(|| Option::<Task>::None);
    let mut search_seq = use_signal(|| 0u64);
    let mut auto_searched = use_signal(|| initial_seed.auto_searched);
    let mut result_relaxed = use_signal(|| initial_seed.result_relaxed);
    let mut poeprices_estimate = use_signal(|| initial_seed.poeprices_estimate.clone());
    let mut poeprices_fetched = use_signal(|| initial_seed.poeprices_fetched);
    let mut poeprices_loading = use_signal(|| false);
    let mut poeprices_task = use_signal(|| Option::<Task>::None);
    let mut poeprices_seq = use_signal(|| 0u64);

    if focus_entry_seq != *last_market_focus_seq.peek() {
        last_market_focus_seq.set(focus_entry_seq);
        if focus_market_tab {
            let next_tab_seq = next_inspector_tab_swap_seq(
                *tab.peek(),
                InspectorTab::MarketCrafts,
                *tab_swap_seq.peek(),
            );
            tab_swap_seq.set(next_tab_seq);
            tab.set(InspectorTab::MarketCrafts);
        }
        let warm = WorkbenchSeed::resolve(
            &entry,
            &league,
            &stat_index,
            price_check_cfg.roll_tolerance_pct,
            price_index.as_deref(),
            handoff.as_ref(),
        );
        if warm.from_handoff {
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
            let next_seq = search_seq.peek().wrapping_add(1);
            search_seq.set(next_seq);
            filters.set(warm.filters);
            search_result.set(warm.search_result);
            searched_payload.set(warm.searched_payload);
            searched_filters.set(warm.searched_filters);
            active_preset.set(warm.active_preset);
            iron_rune_tier.set(warm.iron_rune_tier);
            saved_base_filters.set(warm.saved_base_filters);
            baseline_result.set(warm.baseline_result);
            baseline_payload.set(warm.baseline_payload);
            baseline_median.set(warm.baseline_median);
            auto_searched.set(warm.auto_searched);
            result_relaxed.set(warm.result_relaxed);
            poeprices_estimate.set(warm.poeprices_estimate);
            poeprices_fetched.set(warm.poeprices_fetched);
            poeprices_loading.set(false);
            hydrated_from_handoff.set(true);
            search_loading.set(false);
            search_queued_secs.set(None);
            pending_debounce.set(false);
            let next_base = glance_baseline_gen.peek().wrapping_add(1);
            glance_baseline_gen.set(next_base);
            loading_more.set(false);
            loading_more_queued_secs.set(None);
            search_error.set(None);
        }
    }
    let initial_search_cd = trade_client
        .as_ref()
        .map_or(0, TradeClient::search_blocking_secs);
    let initial_fetch_cd = trade_client
        .as_ref()
        .map_or(0, TradeClient::fetch_blocking_secs);
    let mut search_cooldown_secs = use_signal(|| initial_search_cd);
    let mut fetch_cooldown_secs = use_signal(|| initial_fetch_cd);
    let mut cooldown_task = use_signal(|| Option::<Task>::None);

    let sync_cooldowns = use_callback(move |()| {
        if let Some(prev) = cooldown_task.write().take() {
            prev.cancel();
        }
        let (s_cd, f_cd) = trade_client_sig.peek().as_ref().map_or((0, 0), |tc| {
            (tc.search_blocking_secs(), tc.fetch_blocking_secs())
        });
        search_cooldown_secs.set(s_cd);
        fetch_cooldown_secs.set(f_cd);
        if s_cd == 0 && f_cd == 0 {
            return;
        }
        let task = spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let (next_s, next_f) = trade_client_sig.peek().as_ref().map_or((0, 0), |tc| {
                    (tc.search_blocking_secs(), tc.fetch_blocking_secs())
                });
                search_cooldown_secs.set(next_s);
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
        if initial_search_cd > 0 || initial_fetch_cd > 0 {
            sync_cooldowns.call(());
        }
    });

    let mut upgraded_catalog = false;
    let current_key = (entry.id, league.clone());
    if *loaded_key.peek() == current_key {
        let prev_item = entry_sig.peek().item.clone();
        let item_healed = entry.item != prev_item;
        let base_or_flags_changed =
            entry.item.base_type != prev_item.base_type || entry.item.flags != prev_item.flags;
        if item_healed {
            entry_sig.set(entry.clone());
        }
        let stats_just_loaded = !had_stats() && !stat_index.is_empty();
        if (stats_just_loaded && !*hydrated_from_handoff.peek()) || base_or_flags_changed {
            if stats_just_loaded {
                had_stats.set(true);
            }
            if active_preset.peek().is_some() {
                result_relaxed.set(false);
            }
            let prev_f = filters.peek().clone();
            let prev_base = saved_base_filters
                .peek()
                .clone()
                .unwrap_or_else(|| prev_f.clone());
            active_preset.set(None);
            saved_base_filters.set(None);
            baseline_result.set(None);
            let mut rebuilt = build_workbench_smart_filters(
                &entry,
                &stat_index,
                price_check_cfg.roll_tolerance_pct,
                price_index.as_deref(),
            );
            rebuilt.rarity = prev_base.rarity;
            rebuilt.status = prev_base.status;
            rebuilt.price_currency.clone_from(&prev_base.price_currency);
            if entry.item.rarity == ItemRarity::Unique
                && entry.item.has_flag(ItemFlag::Unidentified)
                && entry.item.base_type == prev_item.base_type
                && let Some(ref uname) = prev_base.selected_unique_name
            {
                rebuilt.selected_unique_name = Some(uname.clone());
                rebuilt.identified = prev_base.identified;
                rebuilt.min_ilvl = prev_base.min_ilvl;
                rebuilt.max_ilvl = prev_base.max_ilvl;
                rebuilt.auto_search = prev_base.auto_search;
            }
            let query_changed = build_trade_search_payload(&entry.item, &rebuilt, entry.game)
                != build_trade_search_payload(&prev_item, &prev_base, entry.game);
            filters.set(rebuilt);
            if query_changed {
                baseline_median.set(None);
                baseline_payload.set(None);
                auto_searched.set(false);
                upgraded_catalog = true;
            }
        } else if stats_just_loaded {
            had_stats.set(true);
        }
    } else {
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
        let next_seq = search_seq.peek().wrapping_add(1);
        search_seq.set(next_seq);
        let next_swap = swap_seq.peek().wrapping_add(1);
        swap_seq.set(next_swap);
        tab_swap_seq.set(0);
        loaded_key.set(current_key);
        entry_sig.set(entry.clone());
        league_sig.set(league.clone());
        tab.set(if focus_market_tab {
            InspectorTab::MarketCrafts
        } else {
            saved_tab.unwrap_or_else(|| default_tab_for_item(&entry.item))
        });
        let seed = WorkbenchSeed::resolve(
            &entry,
            &league,
            &stat_index,
            price_check_cfg.roll_tolerance_pct,
            price_index.as_deref(),
            handoff.as_ref(),
        );
        active_preset.set(seed.active_preset);
        iron_rune_tier.set(seed.iron_rune_tier);
        saved_base_filters.set(seed.saved_base_filters);
        baseline_result.set(seed.baseline_result);
        baseline_payload.set(seed.baseline_payload);
        baseline_median.set(seed.baseline_median);
        filters.set(seed.filters);
        had_stats.set(!stat_index.is_empty());
        search_result.set(seed.search_result);
        searched_payload.set(seed.searched_payload);
        searched_filters.set(seed.searched_filters);
        hydrated_from_handoff.set(seed.from_handoff);
        search_loading.set(false);
        search_queued_secs.set(None);
        pending_debounce.set(false);
        search_result_gen.set(0);
        loading_more.set(false);
        loading_more_queued_secs.set(None);
        search_error.set(None);
        auto_searched.set(seed.auto_searched);
        result_relaxed.set(seed.result_relaxed);
        poeprices_estimate.set(seed.poeprices_estimate);
        poeprices_fetched.set(seed.poeprices_fetched);
        poeprices_loading.set(false);
    }

    let matched_entry: Option<PriceIndexEntry> = price_index
        .as_deref()
        .and_then(|idx| idx.lookup(&entry.item).cloned());
    let base_unit = price_index.as_deref().map_or_else(
        || entry.instant_unit.clone(),
        |i| i.response().base_unit.clone(),
    );
    let divine_rate = price_index
        .as_deref()
        .and_then(|i| i.response().divine_rate);
    let market_id = matched_entry
        .as_ref()
        .and_then(|m| m.market_id)
        .or(entry.market_id);

    let mut exiting_sig = use_signal(|| phase.is_exiting());
    if *exiting_sig.peek() != phase.is_exiting() {
        exiting_sig.set(phase.is_exiting());
        if phase.is_exiting() {
            if let Some(prev_pp) = poeprices_task.write().take() {
                prev_pp.cancel();
            }
            let next_pp_seq = poeprices_seq.peek().wrapping_add(1);
            poeprices_seq.set(next_pp_seq);
            if *poeprices_loading.peek() {
                poeprices_loading.set(false);
                poeprices_fetched.set(false);
            }
        }
    }
    if !price_check_cfg.poeprices_enabled && *poeprices_loading.peek() {
        if let Some(prev_pp) = poeprices_task.write().take() {
            prev_pp.cancel();
        }
        let next_pp_seq = poeprices_seq.peek().wrapping_add(1);
        poeprices_seq.set(next_pp_seq);
        poeprices_loading.set(false);
        poeprices_fetched.set(false);
    }

    let entry_id = entry.id;
    let run_search = use_callback(move |dispatch: WorkbenchSearchDispatch| {
        if *exiting_sig.peek() {
            return;
        }
        let WorkbenchSearchDispatch {
            filters: cur_filters,
            is_what_if,
            debounce_ms,
            force,
            allow_auto_relax,
        } = dispatch;
        auto_searched.set(true);
        if let Some(prev) = search_task.write().take() {
            prev.cancel();
        }
        if let Some(prev_more) = load_more_task.write().take() {
            prev_more.cancel();
        }
        search_queued_secs.set(None);
        loading_more.set(false);
        loading_more_queued_secs.set(None);
        if has_invalid_mod_range(&cur_filters) {
            pending_debounce.set(false);
            search_loading.set(false);
            if force {
                focus_first_invalid_mod_well();
            }
            return;
        }
        let Some(tc) = trade_client_sig.peek().clone() else {
            pending_debounce.set(false);
            search_loading.set(false);
            search_error.set(Some(
                "Invalid POESESSID in Settings. Check Price Checker settings.".to_owned(),
            ));
            return;
        };
        let cur_entry = entry_sig.peek().clone();
        let cur_lg = league_sig.peek().clone();
        let payload = build_trade_search_payload(&cur_entry.item, &cur_filters, cur_entry.game);
        if !force
            && search_result.peek().is_some()
            && searched_payload.peek().as_ref() == Some(&payload)
        {
            let seq = search_seq.peek().wrapping_add(1);
            search_seq.set(seq);
            pending_debounce.set(false);
            search_error.set(None);
            search_loading.set(false);
            return;
        }
        let active_cd = tc.search_blocking_secs();
        if active_cd > 0 && (force || !tc.has_cached_search(cur_entry.game, &cur_lg, &payload, 10))
        {
            pending_debounce.set(false);
            search_loading.set(false);
            sync_cooldowns.call(());
            return;
        }
        let seq = search_seq.peek().wrapping_add(1);
        search_seq.set(seq);
        search_error.set(None);
        if debounce_ms == 0 {
            pending_debounce.set(false);
            search_loading.set(true);
        } else {
            pending_dur_ms.set(debounce_ms);
            pending_debounce.set(true);
            search_loading.set(false);
        }

        let req_filters = cur_filters;
        let idx = price_index_sig.peek().clone();
        let stat_idx_now = stat_index_sig.peek().clone();
        let is_ambiguous_unid_unique = cur_entry.item.rarity == ItemRarity::Unique
            && cur_entry.item.has_flag(ItemFlag::Unidentified)
            && (!stat_idx_now.has_unique_catalog()
                || resolve_unid_unique_candidates(
                    &cur_entry.item,
                    cur_entry.game,
                    &stat_idx_now,
                    idx.as_deref(),
                )
                .len()
                    != 1);
        let task = spawn(async move {
            if debounce_ms > 0 {
                tokio::time::sleep(Duration::from_millis(debounce_ms)).await;
                if *search_seq.peek() != seq || *exiting_sig.peek() {
                    return;
                }
                pending_debounce.set(false);
                let cd_after_sleep = tc.search_blocking_secs();
                if cd_after_sleep > 0
                    && (force || !tc.has_cached_search(cur_entry.game, &cur_lg, &payload, 10))
                {
                    search_loading.set(false);
                    search_queued_secs.set(None);
                    sync_cooldowns.call(());
                    return;
                }
                search_loading.set(true);
            }
            match tc
                .search_and_fetch_with_status(
                    cur_entry.game,
                    &cur_lg,
                    &payload,
                    idx.as_deref(),
                    TradeSearchOptions::new(10).with_force_refresh(force),
                    move |status| {
                        if *search_seq.peek() != seq {
                            return;
                        }
                        match status {
                            TradeRequestStatus::Queued { wait_secs } => {
                                search_queued_secs.set(Some(wait_secs));
                                search_loading.set(false);
                            }
                            TradeRequestStatus::Running => {
                                search_queued_secs.set(None);
                                search_loading.set(true);
                            }
                        }
                    },
                )
                .await
            {
                Ok(mut final_res) => {
                    if *search_seq.peek() != seq {
                        return;
                    }
                    let mut final_payload = payload.clone();
                    let mut final_filters = req_filters.clone();
                    let mut was_relaxed = false;
                    if allow_auto_relax
                        && !is_what_if
                        && final_res.summary.listings.is_empty()
                        && tc.can_auto_relax()
                    {
                        let retry_plan =
                            plan_empty_search_retry(&cur_entry.item, &req_filters, cur_entry.game);
                        if let Some((relaxed_f, marks_relaxed)) = retry_plan {
                            let relaxed_payload = build_trade_search_payload(
                                &cur_entry.item,
                                &relaxed_f,
                                cur_entry.game,
                            );
                            if relaxed_payload != payload {
                                let retry = tc
                                    .search_and_fetch_with_status(
                                        cur_entry.game,
                                        &cur_lg,
                                        &relaxed_payload,
                                        idx.as_deref(),
                                        TradeSearchOptions::new(10),
                                        move |status| {
                                            if *search_seq.peek() != seq {
                                                return;
                                            }
                                            match status {
                                                TradeRequestStatus::Queued { wait_secs } => {
                                                    search_queued_secs.set(Some(wait_secs));
                                                    search_loading.set(false);
                                                }
                                                TradeRequestStatus::Running => {
                                                    search_queued_secs.set(None);
                                                    search_loading.set(true);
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
                                    final_payload = relaxed_payload;
                                    final_filters = relaxed_f.clone();
                                    filters.set(relaxed_f);
                                    was_relaxed = marks_relaxed;
                                } else if let Err(TradeClientError::SessionRequired) = retry {
                                    notif_bus.emit(poesessid_expired_alert());
                                }
                            }
                        }
                    }

                    search_queued_secs.set(None);
                    sync_cooldowns.call(());
                    if !is_what_if {
                        result_relaxed.set(was_relaxed);
                        baseline_median.set(final_res.summary.median_base);
                        baseline_payload.set(Some(final_payload.clone()));
                        if should_persist_live_median(
                            &cur_entry.item,
                            &final_filters,
                            cur_entry.game,
                            is_ambiguous_unid_unique,
                            final_res.summary.median_base,
                        ) {
                            let active_unit = idx.as_deref().map_or_else(
                                || default_history_base_unit(cur_entry.game).to_owned(),
                                |i| i.response().base_unit.clone(),
                            );
                            on_live_median.call((
                                cur_entry.id,
                                final_res.summary.median_base,
                                active_unit,
                            ));
                        }
                    }
                    searched_filters.set(Some(final_filters));
                    searched_payload.set(Some(final_payload));
                    search_result.set(Some(final_res));
                    let next_res_gen = search_result_gen.peek().wrapping_add(1);
                    search_result_gen.set(next_res_gen);
                    pending_debounce.set(false);
                    search_loading.set(false);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "workbench trade search failed");
                    if *search_seq.peek() == seq {
                        if matches!(err, TradeClientError::SessionRequired) {
                            notif_bus.emit(poesessid_expired_alert());
                        }
                        search_queued_secs.set(None);
                        sync_cooldowns.call(());
                        search_error.set(Some(err.user_message()));
                        pending_debounce.set(false);
                        search_loading.set(false);
                    }
                }
            }
        });
        search_task.set(Some(task));
    });

    let live_unit_for_entry = price_index
        .as_deref()
        .map(|i| i.response().base_unit.as_str());
    let entry_unit_ok = entry_unit_matches_live(&entry, live_unit_for_entry);
    let gated_entry_live_median = entry_unit_ok.then_some(entry.live_median_base).flatten();
    let gated_entry_instant_base = entry_unit_ok
        .then_some(entry.instant_base)
        .flatten()
        .filter(|v| v.is_finite() && *v > 0.0);

    // Honor `auto_search_rares` once per inspector mount for non-exchange items that do not
    // already carry a live median from the floating overlay (and re-run when the stat catalog
    // upgrades filters mid-view), skipping dispatch during long GGG penalties while marking
    // `auto_searched` consumed so unrelated re-renders never fire unexpected searches.
    let should_auto_search = should_auto_search_workbench(
        price_check_cfg.auto_search_rares,
        matched_entry.as_ref(),
        gated_entry_live_median,
        upgraded_catalog,
        &filters.peek(),
        auto_searched(),
    );
    if should_auto_search && !phase.is_exiting() {
        auto_searched.set(true);
        let cooling_down = trade_client_sig.peek().as_ref().is_some_and(|tc| {
            if tc.search_blocking_secs() == 0 {
                return false;
            }
            let payload = build_trade_search_payload(&entry.item, &filters.peek(), entry.game);
            !tc.has_cached_search(entry.game, &league, &payload, 10)
        });
        if !cooling_down {
            let is_wi = active_preset.peek().is_some();
            run_search.call(WorkbenchSearchDispatch {
                filters: filters.peek().clone(),
                is_what_if: is_wi,
                debounce_ms: WORKBENCH_AUTO_SEARCH_GRACE_MS,
                force: false,
                allow_auto_relax: !is_wi,
            });
        }
    }

    // Fire optional `poeprices.info` instant ML estimate in parallel on every
    // identified PoE 1 rare check, independent of GGG Trade rate limits.
    if should_fetch_poeprices_workbench(
        &price_check_cfg,
        entry.game,
        &league,
        &entry.item,
        poeprices_client.as_ref(),
        poeprices_fetched(),
        phase,
    ) && let Some(pp_client) = poeprices_client.clone()
    {
        if let Some(prev_pp) = poeprices_task.write().take() {
            prev_pp.cancel();
        }
        let pp_seq = poeprices_seq.peek().wrapping_add(1);
        poeprices_seq.set(pp_seq);
        poeprices_fetched.set(true);
        poeprices_loading.set(true);
        let cur_game = entry.game;
        let cur_lg = league.clone();
        let cur_item = entry.item.clone();
        let idx = price_index_sig.peek().clone();
        let task = spawn(async move {
            let est = pp_client
                .estimate(cur_game, &cur_lg, &cur_item, idx.as_deref())
                .await;
            if *poeprices_seq.peek() != pp_seq {
                return;
            }
            poeprices_estimate.set(est);
            poeprices_loading.set(false);
        });
        poeprices_task.set(Some(task));
    }

    let on_load_more = move |()| {
        if *exiting_sig.peek() || *loading_more.peek() || loading_more_queued_secs.peek().is_some()
        {
            return;
        }
        let Some(cur) = search_result.peek().clone() else {
            return;
        };
        let Some(tc) = trade_client_sig.peek().clone() else {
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
        let idx = price_index_sig.peek().clone();
        let cur_entry_more = entry_sig.peek().clone();
        let cur_game = cur_entry_more.game;
        let is_ambiguous_unid_more = cur_entry_more.item.rarity == ItemRarity::Unique
            && cur_entry_more.item.has_flag(ItemFlag::Unidentified)
            && (!stat_index_sig.peek().has_unique_catalog()
                || resolve_unid_unique_candidates(
                    &cur_entry_more.item,
                    cur_game,
                    &stat_index_sig.peek(),
                    idx.as_deref(),
                )
                .len()
                    != 1);
        let seq = *search_seq.peek();
        loading_more.set(true);
        loading_more_queued_secs.set(None);
        let task = spawn(async move {
            match tc
                .fetch_more_with_status(
                    cur_game,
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
                        let fresh_idx = price_index_sig.peek().clone();
                        let currencies = tc.currency_catalog_snapshot(cur_game);
                        let summary = merge_and_renormalize_listings(
                            combined,
                            more,
                            cur_game,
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
                        if active_preset.peek().is_none() {
                            baseline_median.set(updated.summary.median_base);
                            if let Some(ref sf) = *searched_filters.peek()
                                && should_persist_live_median(
                                    &cur_entry_more.item,
                                    sf,
                                    cur_game,
                                    is_ambiguous_unid_more,
                                    updated.summary.median_base,
                                )
                            {
                                let active_unit = fresh_idx.as_deref().map_or_else(
                                    || default_history_base_unit(cur_game).to_owned(),
                                    |i| i.response().base_unit.clone(),
                                );
                                on_live_median.call((
                                    cur_entry_more.id,
                                    updated.summary.median_base,
                                    active_unit,
                                ));
                            }
                        }
                        search_result.set(Some(updated));
                        let next_res_gen = search_result_gen.peek().wrapping_add(1);
                        search_result_gen.set(next_res_gen);
                    }
                    loading_more.set(false);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "workbench trade load-more failed");
                    if *search_seq.peek() == seq {
                        if matches!(err, TradeClientError::SessionRequired) {
                            notif_bus.emit(poesessid_expired_alert());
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
    };

    let exiting = phase.is_exiting();
    let current_filters = filters();
    let cur_res = search_result();
    let cur_swap = *swap_seq.peek();
    let cur_tab_swap = tab_swap_seq();
    let is_unid_unique =
        entry.item.rarity == ItemRarity::Unique && entry.item.has_flag(ItemFlag::Unidentified);
    let unid_candidates = if is_unid_unique {
        resolve_unid_unique_candidates(&entry.item, entry.game, &stat_index, price_index.as_deref())
    } else {
        Vec::new()
    };
    let resolved_unique_name = current_filters.selected_unique_name.clone();
    let resolved_icon = matched_entry
        .as_ref()
        .and_then(|m| m.icon_file.clone())
        .or_else(|| {
            resolved_unique_name.as_deref().and_then(|uname| {
                unid_candidates
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(uname))
                    .and_then(|c| c.icon_file.clone())
            })
        })
        .or_else(|| entry.icon_file.clone());
    let searched_pl_snap = searched_payload();
    let baseline_pl_snap = baseline_payload();
    let saved_base_snap = saved_base_filters();
    let current_payload = build_trade_search_payload(&entry.item, &current_filters, entry.game);
    let what_if_result_fresh = searched_pl_snap.as_ref() == Some(&current_payload);
    let wb_invalid_range = has_invalid_mod_range(&current_filters);
    let wb_filters_stale = is_workbench_filters_stale(
        cur_res.is_some(),
        search_loading() || search_queued_secs().is_some(),
        pending_debounce(),
        searched_pl_snap.as_ref(),
        &current_payload,
    );
    let stale_banner_phase = use_presence(wb_filters_stale && cur_res.is_some(), DEFAULT_EXIT_MS);
    let wb_listings_dimmed = wb_filters_stale
        || pending_debounce()
        || search_loading()
        || search_queued_secs().is_some()
        || (active_preset().is_some() && !what_if_result_fresh);
    let wb_unid_price_base = resolve_workbench_unid_price_base(
        &entry.item,
        entry.game,
        active_preset(),
        &current_filters,
        saved_base_snap.as_ref(),
        baseline_pl_snap.as_ref(),
        baseline_median(),
        searched_pl_snap.as_ref(),
        cur_res.as_ref().and_then(|r| r.summary.median_base),
    );
    let unid_id_assessment = if is_unid_unique {
        resolved_unique_name.as_deref().and_then(|uname| {
            evaluate_unid_unique_id(
                entry.game,
                uname,
                &entry.item,
                wb_unid_price_base,
                price_index.as_deref(),
            )
        })
    } else {
        None
    };
    let what_if_presets: Vec<WhatIfPreset> = eligible_what_if_presets(&entry.item, entry.game)
        .into_iter()
        .filter(|&p| p != WhatIfPreset::Identified || resolved_unique_name.is_some())
        .collect();
    let cur_rune_tier = iron_rune_tier();
    let upgradable_rune_tiers =
        IronRuneTier::ALL.map(|t| poe2_iron_rune_tier_upgrades_item(&entry.item, t));
    let poe2_upgrade_estimate = match (entry.game, active_preset(), price_index.as_deref()) {
        (Game::Poe2, Some(p), Some(idx)) if p.is_poe2_upgrade() => {
            estimate_poe2_what_if_upgrade_cost(&entry.item, p, cur_rune_tier, idx.response())
        }
        _ => None,
    };
    let tol_for_what_if = price_check_cfg.roll_tolerance_pct;
    let header_actions = rsx! {
        LogFlipAction {
            game: entry.game,
            league: league.clone(),
            draft: FlipDraft::from_price_check(&entry, divine_rate),
            label: "Flip".to_owned(),
            class: "btn-ghost btn-sm".to_owned(),
        }
        button {
            r#type: "button",
            disabled: exiting,
            class: "ov-icon-btn",
            title: if entry.starred { "Unstar item" } else { "Star item" },
            aria_label: if entry.starred { "Unstar item" } else { "Star item" },
            aria_pressed: entry.starred.to_string(),
            onclick: move |_| {
                if !exiting {
                    on_toggle_star.call(entry_id);
                }
            },
            Glyph {
                kind: if entry.starred { GlyphKind::StarFilled } else { GlyphKind::Star },
                size: 13,
            }
        }
        crate::ui::primitives::CloseButton {
            disabled: exiting,
            aria_label: "Close inspector".to_owned(),
            onclick: move |_| {
                if !exiting {
                    on_close.call(());
                }
            },
        }
    };

    rsx! {
        DetailPaneShell {
            aria_label: entry.item.name.clone(),
            shell_key: format!("workbench-{league}"),
            swap_seq: cur_swap,
            phase,
            onclose: on_close,
            for seq in [cur_swap] {
                div {
                    key: "{seq}",
                    class: if seq > 0 {
                        "comp-swap-fade flex min-h-0 flex-1 flex-col overflow-hidden"
                    } else {
                        "flex min-h-0 flex-1 flex-col overflow-hidden"
                    },
                    RarityHeader {
                        item: entry.item.clone(),
                        icon_file: resolved_icon.clone(),
                        client: client.clone(),
                        resolved_unique_name: resolved_unique_name.clone(),
                        sheet_top: true,
                        danger_tags: evaluate_map_danger(&entry.item, &price_check_cfg.danger_mods)
                            .tags,
                        actions: Some(header_actions.clone()),
                    }

                    // Glance valuation band + Search Trade CTA
                    GlanceBand {
                        scope_key: format!("{entry_id}-{league}"),
                        matched: matched_entry.clone(),
                        active_preset: active_preset(),
                        stack_current: entry.item.stack_size.map(|s| s.current),
                        offline_instant_base: gated_entry_instant_base,
                        live_median: if active_preset().is_some() {
                            what_if_result_fresh
                                .then(|| cur_res.as_ref().and_then(|r| r.summary.median_base))
                                .flatten()
                        } else if cur_res.is_some() {
                            cur_res.as_ref().and_then(|r| r.summary.median_base)
                        } else if is_unid_unique && unid_candidates.len() > 1 {
                            None
                        } else {
                            gated_entry_live_median
                        },
                        native_live: if active_preset().is_some() && !what_if_result_fresh {
                            None
                        } else {
                            cur_res.as_ref().and_then(|r| {
                                r.summary
                                    .native_median_amount
                                    .zip(r.summary.native_median_currency.clone())
                            })
                        },
                        unique_reforge: compute_unique_reforge_check(
                            entry.game,
                            &entry.item,
                            matched_entry.as_ref(),
                            if active_preset().is_some() {
                                baseline_median().or(gated_entry_live_median)
                            } else if cur_res.is_some() {
                                cur_res.as_ref().and_then(|r| r.summary.median_base)
                            } else {
                                gated_entry_live_median
                            }
                            .or_else(|| {
                                matched_entry
                                    .as_ref()
                                    .and_then(resolve_index_entry_unit_base)
                            })
                            .or(gated_entry_instant_base),
                            divine_rate,
                        ),
                        poeprices_estimate: if price_check_cfg.poeprices_enabled
                            && active_preset().is_none()
                        {
                            poeprices_estimate()
                                .map(|e| e.with_price_index(price_index.as_deref()))
                        } else {
                            None
                        },
                        poeprices_loading: price_check_cfg.poeprices_enabled
                            && active_preset().is_none()
                            && poeprices_loading(),
                        base_unit: base_unit.clone(),
                        divine_rate,
                        live_total: (active_preset().is_none() || what_if_result_fresh)
                            .then(|| cur_res.as_ref().map(|r| r.total))
                            .flatten(),
                        searching: search_loading(),
                        queued_secs: search_queued_secs(),
                        pending_debounce: pending_debounce(),
                        pending_dur_ms: pending_dur_ms(),
                        stale: wb_filters_stale,
                        invalid_range: wb_invalid_range,
                        search_seq: search_seq(),
                        result_gen: search_result_gen(),
                        baseline_gen: glance_baseline_gen(),
                        cooldown_secs: search_cooldown_secs(),
                        rate_limit: trade_client_sig
                            .peek()
                            .as_ref()
                            .map(TradeClient::search_rate_limit)
                            .filter(|rl| rl.limit.is_some())
                            .or_else(|| cur_res.as_ref().map(|r| r.rate_limit)),
                        on_search: move |()| {
                            run_search.call(WorkbenchSearchDispatch {
                                filters: filters.peek().clone(),
                                is_what_if: active_preset().is_some(),
                                debounce_ms: 0,
                                force: true,
                                allow_auto_relax: false,
                            });
                        },
                    }

                    // Segmented Mod Lab | Market & Crafts switcher
                    div { class: "shrink-0 border-b border-line bg-raised px-4 py-2",
                        div { class: "seg w-full", role: "group", aria_label: "Inspector mode",
                            button {
                                r#type: "button",
                                disabled: exiting,
                                class: "seg-btn flex-1 gap-1.5",
                                aria_pressed: (tab() == InspectorTab::ModLab).to_string(),
                                onclick: move |_| {
                                    if !exiting {
                                        let next_seq = next_inspector_tab_swap_seq(
                                            *tab.peek(),
                                            InspectorTab::ModLab,
                                            *tab_swap_seq.peek(),
                                        );
                                        if next_seq != *tab_swap_seq.peek() {
                                            tab_swap_seq.set(next_seq);
                                            tab.set(InspectorTab::ModLab);
                                            on_tab_change.call(InspectorTab::ModLab);
                                        }
                                    }
                                },
                                Glyph { kind: GlyphKind::Sliders, size: 12 }
                                span { "Mod Lab" }
                            }
                            button {
                                r#type: "button",
                                disabled: exiting,
                                class: "seg-btn flex-1 gap-1.5",
                                aria_pressed: (tab() == InspectorTab::MarketCrafts).to_string(),
                                onclick: move |_| {
                                    if !exiting {
                                        let next_seq = next_inspector_tab_swap_seq(
                                            *tab.peek(),
                                            InspectorTab::MarketCrafts,
                                            *tab_swap_seq.peek(),
                                        );
                                        if next_seq != *tab_swap_seq.peek() {
                                            tab_swap_seq.set(next_seq);
                                            tab.set(InspectorTab::MarketCrafts);
                                            on_tab_change.call(InspectorTab::MarketCrafts);
                                        }
                                    }
                                },
                                Glyph { kind: GlyphKind::Chart, size: 12 }
                                span { "Market & Crafts" }
                            }
                        }
                    }

                    // Scrollable tab body
                    div { class: "min-h-0 flex-1 overflow-y-auto bg-canvas p-4",
                        for tseq in [cur_tab_swap] {
                            div {
                                key: "{tseq}",
                                class: if tseq > 0 {
                                    "tab-swap-settle space-y-4"
                                } else {
                                    "space-y-4"
                                },
                                // PoE 2 Unique Vaal / Omen EV crossover readout (scrolls with tab body, visible on both tabs)
                                if entry.game == Game::Poe2 {
                                    {
                                        let effective_unique_price = if active_preset().is_some() {
                                            baseline_median().or(gated_entry_live_median)
                                        } else if cur_res.is_some() {
                                            cur_res.as_ref().and_then(|r| r.summary.median_base)
                                        } else {
                                            gated_entry_live_median
                                        }
                                        .or_else(|| {
                                            matched_entry
                                                .as_ref()
                                                .and_then(resolve_index_entry_unit_base)
                                        })
                                        .or(gated_entry_instant_base);
                                        let live_prices = price_index
                                            .as_deref()
                                            .map(extract_live_prices_from_lookup);
                                        let vaal_hook = effective_unique_price.and_then(|price| {
                                            evaluate_price_check_unique_hook(
                                                &entry.item,
                                                price,
                                                live_prices.as_ref(),
                                                None,
                                                false,
                                            )
                                        });
                                        if let Some(hook) = vaal_hook {
                                            rsx! {
                                                UniqueVaalHookStrip {
                                                    hook,
                                                    base_unit: base_unit.clone(),
                                                    divine_in_base: divine_rate,
                                                    on_open: move |prefill: Poe2CorruptionPrefill| {
                                                        on_open_poe2_corruption.call(prefill);
                                                    },
                                                }
                                            }
                                        } else {
                                            rsx! {}
                                        }
                                    }
                                }
                                match tab() {
                            InspectorTab::ModLab => rsx! {
                                if unid_candidates.len() > 1 {
                                    UnidUniquePickerStrip {
                                        candidates: unid_candidates.clone(),
                                        selected: resolved_unique_name.clone(),
                                        base_unit: base_unit.clone(),
                                        divine_in_base: divine_rate,
                                        client: client.clone(),
                                        on_select: move |unique_name: String| {
                                            let cur_entry = entry_sig.peek().clone();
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
                                            active_preset.set(None);
                                            saved_base_filters.set(None);
                                            baseline_result.set(None);
                                            baseline_payload.set(None);
                                            baseline_median.set(None);
                                            result_relaxed.set(false);
                                            search_result.set(None);
                                            searched_payload.set(None);
                                            next.identified = Some(false);
                                            next.auto_search = true;
                                            let idx_now = price_index_sig.peek().clone();
                                            apply_unid_unique_selection(
                                                &cur_entry.item,
                                                cur_entry.game,
                                                &unique_name,
                                                &mut next,
                                                idx_now.as_deref(),
                                            );
                                            filters.set(next.clone());
                                            run_search.call(WorkbenchSearchDispatch {
                                                filters: next,
                                                is_what_if: false,
                                                debounce_ms: 0,
                                                force: true,
                                                allow_auto_relax: false,
                                            });
                                        },
                                    }
                                }

                                if let Some(assessment) = unid_id_assessment.clone() {
                                    UnidIdWorthStrip {
                                        assessment,
                                        base_unit: base_unit.clone(),
                                        divine_in_base: divine_rate,
                                    }
                                }

                                if entry.game == Game::Poe2
                                    && let Some(triage) = evaluate_tablet_or_relic(&entry.item)
                                {
                                    TabletRelicTriageStrip { triage }
                                }

                                if entry.game == Game::Poe2
                                    && let Some(craft_inspection) = {
                                        let prices = price_index.as_deref().map_or_else(
                                            || CraftCurrencyPrices {
                                                base_unit: base_unit.clone(),
                                                divine_rate,
                                                ..CraftCurrencyPrices::default()
                                            },
                                            CraftCurrencyPrices::from_price_index,
                                        );
                                        inspect_poe2_rare(
                                            entry.game,
                                            &entry.item,
                                            &mod_level_index,
                                            &prices,
                                        )
                                    }
                                {
                                    Poe2CraftInspectorStrip {
                                        inspection: craft_inspection,
                                        base_unit: base_unit.clone(),
                                        divine_rate,
                                        mod_levels_loading,
                                        on_navigate,
                                    }
                                }

                                // What-If presets strip (only eligible presets for this slot/rarity)
                                if !what_if_presets.is_empty() {
                                    WhatIfBar {
                                        presets: what_if_presets.clone(),
                                        active: active_preset(),
                                        rune_tier: cur_rune_tier,
                                        upgradable_tiers: upgradable_rune_tiers,
                                        upgrade_estimate: poe2_upgrade_estimate.clone(),
                                        baseline_median: baseline_median().or_else(|| {
                                            if baseline_result().is_none()
                                                && cur_res.is_none()
                                                && active_preset() != Some(WhatIfPreset::Identified)
                                                && !is_unid_unique
                                                && is_broad_price_currency(
                                                    current_filters.price_currency.as_deref(),
                                                    entry.game,
                                                )
                                            {
                                                matched_entry
                                                    .as_ref()
                                                    .and_then(resolve_index_entry_unit_base)
                                            } else {
                                                None
                                            }
                                        }),
                                        current_median: if what_if_result_fresh {
                                            cur_res.as_ref().and_then(|r| r.summary.median_base)
                                        } else {
                                            None
                                        },
                                        loading: search_loading()
                                            || search_queued_secs().is_some()
                                            || pending_debounce(),
                                        cooldown_secs: search_cooldown_secs(),
                                        divine_rate,
                                        base_unit: base_unit.clone(),
                                        on_pick: move |preset_opt: Option<WhatIfPreset>| {
                                            if preset_opt.is_some() && *search_cooldown_secs.peek() > 0 {
                                                return;
                                            }
                                            if let Some(p) = preset_opt {
                                                let cur_entry = entry_sig.peek().clone();
                                                let existing_base = saved_base_filters.peek().clone();
                                                let base = existing_base.unwrap_or_else(|| {
                                                    let cur = filters.peek().clone();
                                                    saved_base_filters.set(Some(cur.clone()));
                                                    let cur_payload = build_trade_search_payload(
                                                        &cur_entry.item,
                                                        &cur,
                                                        cur_entry.game,
                                                    );
                                                    let sp = searched_payload.peek().clone();
                                                    let payload_matches =
                                                        sp.as_ref() == Some(&cur_payload);
                                                    if payload_matches {
                                                        baseline_result
                                                            .set(search_result.peek().clone());
                                                        baseline_payload.set(sp);
                                                    } else {
                                                        baseline_result.set(None);
                                                        baseline_payload.set(None);
                                                        if sp.is_some() {
                                                            baseline_median.set(None);
                                                        }
                                                    }
                                                    cur
                                                });
                                                active_preset.set(Some(p));
                                                let effective_tier =
                                                    if p == WhatIfPreset::Poe2ArtificerIronRunes {
                                                        let resolved = default_poe2_iron_rune_tier(
                                                            &cur_entry.item,
                                                            *iron_rune_tier.peek(),
                                                        );
                                                        iron_rune_tier.set(resolved);
                                                        resolved
                                                    } else {
                                                        *iron_rune_tier.peek()
                                                    };
                                                let next_f = apply_what_if_for_item(
                                                    &cur_entry.item,
                                                    &base,
                                                    p,
                                                    cur_entry.game,
                                                    tol_for_what_if,
                                                    effective_tier,
                                                );
                                                filters.set(next_f.clone());
                                                run_search.call(WorkbenchSearchDispatch {
                                                    filters: next_f,
                                                    is_what_if: true,
                                                    debounce_ms: 0,
                                                    force: true,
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
                                                pending_debounce.set(false);
                                                search_loading.set(false);
                                                search_queued_secs.set(None);
                                                loading_more.set(false);
                                                loading_more_queued_secs.set(None);
                                                search_error.set(None);

                                                let restored_f = saved_base_filters
                                                    .write()
                                                    .take()
                                                    .unwrap_or_else(|| filters.peek().clone());
                                                let restored_res = baseline_result.write().take();
                                                let restored_payload =
                                                    baseline_payload.write().take();
                                                active_preset.set(None);
                                                filters.set(restored_f.clone());
                                                if let Some(res) = restored_res {
                                                    let cur_entry = entry_sig.peek().clone();
                                                    let payload = restored_payload.unwrap_or_else(
                                                        || {
                                                            build_trade_search_payload(
                                                                &cur_entry.item,
                                                                &restored_f,
                                                                cur_entry.game,
                                                            )
                                                        },
                                                    );
                                                    searched_payload.set(Some(payload));
                                                    searched_filters.set(Some(restored_f));
                                                    search_result.set(Some(res));
                                                    let next_res_gen =
                                                        search_result_gen.peek().wrapping_add(1);
                                                    search_result_gen.set(next_res_gen);
                                                } else {
                                                    search_result.set(None);
                                                    searched_payload.set(None);
                                                    searched_filters.set(None);
                                                    run_search.call(WorkbenchSearchDispatch {
                                                        filters: restored_f,
                                                        is_what_if: false,
                                                        debounce_ms: 0,
                                                        force: true,
                                                        allow_auto_relax: false,
                                                    });
                                                }
                                            }
                                        },
                                        on_select_tier: move |tier: IronRuneTier| {
                                            if *search_cooldown_secs.peek() > 0 {
                                                return;
                                            }
                                            let cur_entry = entry_sig.peek().clone();
                                            if !poe2_iron_rune_tier_upgrades_item(
                                                &cur_entry.item,
                                                tier,
                                            ) {
                                                return;
                                            }
                                            iron_rune_tier.set(tier);
                                            if *active_preset.peek() == Some(WhatIfPreset::Poe2ArtificerIronRunes) {
                                                let base = saved_base_filters
                                                    .peek()
                                                    .clone()
                                                    .unwrap_or_else(|| filters.peek().clone());
                                                let next_f = apply_what_if_for_item(
                                                    &cur_entry.item,
                                                    &base,
                                                    WhatIfPreset::Poe2ArtificerIronRunes,
                                                    cur_entry.game,
                                                    tol_for_what_if,
                                                    tier,
                                                );
                                                filters.set(next_f.clone());
                                                run_search.call(WorkbenchSearchDispatch {
                                                    filters: next_f,
                                                    is_what_if: true,
                                                    debounce_ms: 0,
                                                    force: true,
                                                    allow_auto_relax: false,
                                                });
                                            }
                                        },
                                    }
                                }

                                if let Some(err) = search_error() {
                                    {
                                        let is_auth_err = err.contains("POESESSID");
                                        rsx! {
                                            div {
                                                role: "alert",
                                                class: "flex items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                                                div { class: "flex min-w-0 items-center gap-2",
                                                    Glyph { kind: GlyphKind::Warn, size: 13 }
                                                    span { class: "break-words", "{err}" }
                                                }
                                                if is_auth_err {
                                                    button {
                                                        r#type: "button",
                                                        class: "inline-action-btn shrink-0",
                                                        onclick: move |_| on_open_settings.call(()),
                                                        "Settings"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                {
                                    let stat_for_reset = stat_index.clone();
                                    let tol_for_reset = price_check_cfg.roll_tolerance_pct;
                                    let can_loosen = has_loosable_bounds(&current_filters);
                                    let clear_what_if_for_manual_edit =
                                        EventHandler::new(move |cancel_inflight: bool| {
                                            let was_what_if = active_preset.peek().is_some();
                                            if was_what_if || cancel_inflight {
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
                                                pending_debounce.set(false);
                                                search_loading.set(false);
                                                search_queued_secs.set(None);
                                                loading_more.set(false);
                                                loading_more_queued_secs.set(None);
                                            }
                                            if was_what_if {
                                                search_result.set(None);
                                                searched_payload.set(None);
                                                searched_filters.set(None);
                                                baseline_result.set(None);
                                                result_relaxed.set(false);
                                            }
                                            active_preset.set(None);
                                            saved_base_filters.set(None);
                                            baseline_payload.set(None);
                                            baseline_median.set(None);
                                        });
                                    let wb_loosen = can_loosen.then(|| {
                                        EventHandler::new(move |()| {
                                            clear_what_if_for_manual_edit.call(false);
                                            let next = loosen_filter_bounds(&filters.peek(), 0.10);
                                            filters.set(next.clone());
                                            run_search.call(WorkbenchSearchDispatch {
                                                filters: next,
                                                is_what_if: false,
                                                debounce_ms: 0,
                                                force: true,
                                                allow_auto_relax: false,
                                            });
                                        })
                                    });
                                    rsx! {
                                        ModFilterDeck {
                                            game: entry.game,
                                            item: entry.item.clone(),
                                            filters: current_filters.clone(),
                                            roll_tolerance_pct: price_check_cfg.roll_tolerance_pct,
                                            catalog_loaded: !stat_index.is_empty(),
                                            catalog_retrying,
                                            danger_mods: Some(price_check_cfg.danger_mods.clone()),
                                            on_retry_catalog: Some(on_retry_catalog),
                                            on_submit_search: Some(EventHandler::new(move |()| {
                                                run_search.call(WorkbenchSearchDispatch {
                                                    filters: filters.peek().clone(),
                                                    is_what_if: active_preset().is_some(),
                                                    debounce_ms: 0,
                                                    force: true,
                                                    allow_auto_relax: false,
                                                });
                                            })),
                                            on_reset_smart: Some(EventHandler::new(move |()| {
                                                let cur_entry = entry_sig.peek().clone();
                                                clear_what_if_for_manual_edit.call(true);
                                                let prev_selected =
                                                    filters.peek().selected_unique_name.clone();
                                                let idx_for_reset = price_index_sig.peek().clone();
                                                let mut reset = build_workbench_smart_filters(
                                                    &cur_entry,
                                                    &stat_for_reset,
                                                    tol_for_reset,
                                                    idx_for_reset.as_deref(),
                                                );
                                                if reset.selected_unique_name.is_none()
                                                    && let Some(ref uname) = prev_selected
                                                {
                                                    apply_unid_unique_selection(
                                                        &cur_entry.item,
                                                        cur_entry.game,
                                                        uname,
                                                        &mut reset,
                                                        idx_for_reset.as_deref(),
                                                    );
                                                    reset.auto_search = true;
                                                }
                                                filters.set(reset.clone());
                                                if reset.auto_search {
                                                    run_search.call(WorkbenchSearchDispatch {
                                                        filters: reset,
                                                        is_what_if: false,
                                                        debounce_ms: FilterChangeKind::Immediate
                                                            .debounce_ms()
                                                            .unwrap_or(0),
                                                        force: false,
                                                        allow_auto_relax: false,
                                                    });
                                                }
                                            })),
                                            onchange: move |change: FilterChange| {
                                                let debounce_opt = change.kind.debounce_ms();
                                                clear_what_if_for_manual_edit
                                                    .call(debounce_opt.is_none());
                                                filters.set(change.filters.clone());
                                                if let Some(debounce_ms) = debounce_opt {
                                                    run_search.call(WorkbenchSearchDispatch {
                                                        filters: change.filters,
                                                        is_what_if: false,
                                                        debounce_ms,
                                                        force: false,
                                                        allow_auto_relax: false,
                                                    });
                                                }
                                            },
                                        }

                                        if let Some(res) = cur_res.clone() {
                                            {
                                                let stale_exiting = stale_banner_phase.is_exiting();
                                                let wb_cd = search_cooldown_secs();
                                                rsx! {
                                                    div { class: "rule-taper" }
                                                    div { class: "space-y-1.5",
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
                                                                            disabled: stale_exiting || wb_cd > 0 || wb_invalid_range,
                                                                            "data-cooldown": (wb_cd > 0).to_string(),
                                                                            title: if wb_invalid_range {
                                                                                "Minimum value cannot exceed maximum value."
                                                                            } else if wb_cd > 0 {
                                                                                "Trade site rate limit active"
                                                                            } else {
                                                                                "Search live trade listings with updated filters"
                                                                            },
                                                                            onclick: move |_| {
                                                                                run_search.call(WorkbenchSearchDispatch {
                                                                                    filters: filters.peek().clone(),
                                                                                    is_what_if: active_preset().is_some(),
                                                                                    debounce_ms: 0,
                                                                                    force: true,
                                                                                    allow_auto_relax: false,
                                                                                });
                                                                            },
                                                                            if wb_cd > 0 { "Wait {wb_cd}s" } else { "Search" }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        div {
                                                            class: if wb_listings_dimmed {
                                                                "listings-dim-after"
                                                            } else {
                                                                "listings-dim-wrap"
                                                            },
                                                            ListingsTape {
                                                                result: res,
                                                                base_unit: base_unit.clone(),
                                                                divine_in_base: divine_rate,
                                                                travel_ctx: trade_client_sig().map(|tc| (tc, entry.game)),
                                                                currency_filter: Some((
                                                                    entry.game,
                                                                    filters().price_currency,
                                                                )),
                                                                on_currency_change: Some(EventHandler::new(
                                                                    move |next_cur: Option<String>| {
                                                                        let mut next = filters.peek().clone();
                                                                        if has_invalid_mod_range(&next) {
                                                                            return;
                                                                        }
                                                                        let Some(tc) =
                                                                            trade_client_sig.peek().clone()
                                                                        else {
                                                                            return;
                                                                        };
                                                                        let mut base_f =
                                                                            saved_base_filters.peek().clone();
                                                                        let mut base_res =
                                                                            baseline_result.peek().clone();
                                                                        let mut base_med = *baseline_median.peek();
                                                                        if !apply_workbench_currency_change(
                                                                            &mut next,
                                                                            &mut base_f,
                                                                            &mut base_res,
                                                                            &mut base_med,
                                                                            next_cur,
                                                                        ) {
                                                                            return;
                                                                        }
                                                                        if tc.search_blocking_secs() > 0 {
                                                                            let cur_entry = entry_sig.peek();
                                                                            let cur_lg = league_sig.peek();
                                                                            let next_payload =
                                                                                build_trade_search_payload(
                                                                                    &cur_entry.item,
                                                                                    &next,
                                                                                    cur_entry.game,
                                                                                );
                                                                            if !tc.has_cached_search(
                                                                                cur_entry.game,
                                                                                &cur_lg,
                                                                                &next_payload,
                                                                                10,
                                                                            ) {
                                                                                sync_cooldowns.call(());
                                                                                return;
                                                                            }
                                                                        }
                                                                        saved_base_filters.set(base_f);
                                                                        baseline_result.set(base_res);
                                                                        baseline_payload.set(None);
                                                                        baseline_median.set(base_med);
                                                                        let is_wi = active_preset.peek().is_some();
                                                                        filters.set(next.clone());
                                                                        run_search.call(WorkbenchSearchDispatch {
                                                                            filters: next,
                                                                            is_what_if: is_wi,
                                                                            debounce_ms: 0,
                                                                            force: false,
                                                                            allow_auto_relax: false,
                                                                        });
                                                                    },
                                                                )),
                                                                loading_more: loading_more(),
                                                                loading_more_queued_secs: loading_more_queued_secs(),
                                                                cooldown_secs: search_cooldown_secs()
                                                                    .max(fetch_cooldown_secs()),
                                                                relaxed: result_relaxed() && active_preset().is_none(),
                                                                on_load_more: Some(EventHandler::new(on_load_more)),
                                                                on_loosen_filters: wb_loosen,
                                                                on_error: Some(EventHandler::new(
                                                                    move |err: ListingsTapeError| match err {
                                                                        ListingsTapeError::Clipboard => {
                                                                            notif_bus.emit(clipboard_error_alert());
                                                                        }
                                                                        ListingsTapeError::Browser(msg) => {
                                                                            notif_bus.emit(system_warning(
                                                                                msg, None, true,
                                                                            ));
                                                                        }
                                                                    },
                                                                )),
                                                                on_travel_error: Some(EventHandler::new(
                                                                    move |msg: String| {
                                                                        notif_bus.emit(system_warning(
                                                                            msg, None, true,
                                                                        ));
                                                                    },
                                                                )),
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            InspectorTab::MarketCrafts => rsx! {
                                MarketCraftsTab {
                                    client: client.clone(),
                                    game: entry.game,
                                    league: league.clone(),
                                    market_id,
                                    matched: matched_entry.clone(),
                                    base_unit: base_unit.clone(),
                                    divine_rate,
                                    on_navigate,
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

/// Returns `true` when an updated Workbench Glance median formatted for display
/// differs from the previously displayed figure, warranting a `.changed-tint` pulse.
pub fn glance_median_changed(prev_display: Option<&str>, next_display: Option<&str>) -> bool {
    match (prev_display, next_display) {
        (Some(prev), Some(next)) => prev != next,
        (None, Some(_)) => true,
        (_, None) => false,
    }
}

#[component]
fn GlanceBand(
    scope_key: String,
    matched: Option<PriceIndexEntry>,
    active_preset: Option<WhatIfPreset>,
    stack_current: Option<u32>,
    offline_instant_base: Option<f64>,
    live_median: Option<f64>,
    native_live: Option<(f64, String)>,
    unique_reforge: Option<UniqueReforgeCheck>,
    poeprices_estimate: Option<PoePricesEstimate>,
    poeprices_loading: bool,
    base_unit: String,
    divine_rate: Option<f64>,
    live_total: Option<u64>,
    searching: bool,
    queued_secs: Option<u64>,
    pending_debounce: bool,
    pending_dur_ms: u64,
    #[props(default = false)] stale: bool,
    #[props(default = false)] invalid_range: bool,
    search_seq: u64,
    result_gen: u64,
    #[props(default = 0)] baseline_gen: u64,
    cooldown_secs: u64,
    rate_limit: Option<crate::trade_client::RateLimitSnapshot>,
    on_search: EventHandler<()>,
) -> Element {
    let what_if_active = active_preset.is_some();
    let index_val = if what_if_active {
        None
    } else {
        matched
            .as_ref()
            .and_then(resolve_index_entry_unit_base)
            .or(offline_instant_base)
    };
    let source_lbl = if let Some(preset) = active_preset {
        preset.label()
    } else if live_median.is_some() || native_live.is_some() {
        "Live Median"
    } else if matched.as_ref().is_some_and(is_exchange_index_entry) {
        "Exchange"
    } else if matched.is_some() {
        "Ninja Index"
    } else if offline_instant_base.is_some() {
        "Stored Index"
    } else {
        "Live Search"
    };
    let stack_total = if what_if_active {
        None
    } else {
        stack_current.and_then(|qty| {
            resolve_stack_total(
                live_median,
                native_live
                    .as_ref()
                    .map(|(amt, slug)| (*amt, slug.as_str())),
                index_val,
                qty,
                &base_unit,
                divine_rate,
            )
        })
    };
    let spark_points: Vec<Option<f64>> = matched
        .as_ref()
        .map_or_default(|m| m.sparkline_48h.iter().copied().map(Some).collect());

    let displayed_primary = if let Some(val) = live_median {
        Some(format_dual_price(val, &base_unit, divine_rate).0)
    } else if let Some((amt, ref slug)) = native_live {
        Some(format_native_price(amt, slug))
    } else {
        index_val.map(|val| format_dual_price(val, &base_unit, divine_rate).0)
    };
    let mut last_scope = use_signal(|| scope_key.clone());
    let mut last_result_gen = use_signal(|| result_gen);
    let mut last_baseline_gen = use_signal(|| baseline_gen);
    let mut last_primary = use_signal(|| displayed_primary.clone());
    let mut tint_gen = use_signal(|| 0u64);
    let mut tint_active = use_signal(|| false);

    if *last_scope.peek() != scope_key || *last_baseline_gen.peek() != baseline_gen {
        last_scope.set(scope_key.clone());
        last_baseline_gen.set(baseline_gen);
        last_result_gen.set(result_gen);
        last_primary.set(displayed_primary.clone());
        tint_gen.set(0);
        tint_active.set(false);
    } else if *last_result_gen.peek() != result_gen {
        last_result_gen.set(result_gen);
        let has_live = live_median.is_some() || native_live.is_some();
        if has_live
            && glance_median_changed(last_primary.peek().as_deref(), displayed_primary.as_deref())
        {
            let mut next_tint = tint_gen.peek().wrapping_add(1);
            if next_tint == 0 {
                next_tint = 1;
            }
            tint_gen.set(next_tint);
            tint_active.set(true);
        } else {
            tint_active.set(false);
        }
        last_primary.set(displayed_primary);
    }

    let hero_dim_cls = if pending_debounce || searching || queued_secs.is_some() || stale {
        "glance-hero-dim"
    } else {
        "glance-hero-wrap"
    };
    let hero_tint_cls = changed_tint_class(false, if tint_active() { tint_gen() } else { 0 });
    let progress_phase = if pending_debounce {
        "pending"
    } else if searching || queued_secs.is_some() {
        "active"
    } else {
        "idle"
    };
    let progress_key = if pending_debounce {
        format!("wb-pb-{search_seq}")
    } else {
        "wb-pb-steady".to_owned()
    };

    rsx! {
        div { class: "relative shrink-0 border-b border-line-strong bg-elevated px-4 py-3 space-y-2.5",
            div { class: "flex items-center justify-between gap-3",
                div { class: "min-w-0",
                    div { class: "flex items-center gap-2",
                        span { class: "label-sc", "{source_lbl}" }
                        if let Some(ch) = matched.as_ref().and_then(|m| m.change_24h) {
                            SignedPercent { ratio: ch, size: FigureSize::Cell }
                        }
                    }
                    div { class: "{hero_dim_cls}",
                        if let Some(val) = live_median {
                            {
                                let (primary, sec) = format_dual_price(val, &base_unit, divine_rate);
                                rsx! {
                                    div { class: "nums flex flex-wrap items-baseline gap-2",
                                        span { class: "figure-glance text-value {hero_tint_cls}", "{primary}" }
                                        if let Some(ref s) = sec {
                                            span { class: "text-xs text-muted", "{s}" }
                                        }
                                        if let Some(ref tot) = stack_total {
                                            span { class: "text-xs font-medium text-muted", "{tot}" }
                                        }
                                    }
                                }
                            }
                        } else if let Some((amt, ref slug)) = native_live {
                            div { class: "nums flex flex-wrap items-baseline gap-2",
                                span { class: "figure-glance text-value {hero_tint_cls}",
                                    "{format_native_price(amt, slug)}"
                                }
                                if let Some(ref tot) = stack_total {
                                    span { class: "text-xs font-medium text-muted", "{tot}" }
                                }
                            }
                        } else if let Some(val) = index_val {
                            {
                                let (primary, sec) = format_dual_price(val, &base_unit, divine_rate);
                                rsx! {
                                    div { class: "nums flex flex-wrap items-baseline gap-2",
                                        span { class: "figure-glance text-value", "{primary}" }
                                        if let Some(s) = sec {
                                            span { class: "text-xs text-muted", "{s}" }
                                        }
                                        if let Some(ref tot) = stack_total {
                                            span { class: "text-xs font-medium text-muted", "{tot}" }
                                        }
                                    }
                                }
                            }
                        } else {
                            div { class: "text-sm leading-8 text-muted",
                                "{glance_empty_status(searching, queued_secs, live_total)}"
                            }
                        }
                    }
                }
                div { class: "flex shrink-0 items-center gap-2.5",
                    if !spark_points.is_empty() {
                        SparklineSvg {
                            points: spark_points,
                            change_24h: matched.as_ref().and_then(|m| m.change_24h),
                            unit: base_unit.clone(),
                        }
                    }
                    div { class: "flex flex-col items-end gap-1",
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm nums",
                            "data-cooldown": (queued_secs.is_some() || cooldown_secs > 0).to_string(),
                            title: if invalid_range {
                                "Minimum value cannot exceed maximum value."
                            } else if queued_secs.is_some() {
                                "Queued for next trade API slot"
                            } else if cooldown_secs > 0 {
                                "Trade site rate limit active"
                            } else {
                                "Search live trade listings"
                            },
                            disabled: searching
                                || queued_secs.is_some()
                                || cooldown_secs > 0
                                || invalid_range,
                            onclick: move |_| on_search.call(()),
                            Glyph { kind: GlyphKind::Search, size: 12 }
                            span {
                                if let Some(q) = queued_secs {
                                    "Queued {q}s"
                                } else if searching {
                                    "Searching…"
                                } else if cooldown_secs > 0 {
                                    "Wait {cooldown_secs}s"
                                } else {
                                    "Search"
                                }
                            }
                        }
                        if let Some(rl) = rate_limit
                            && let (Some(rem), Some(lim)) = (rl.remaining, rl.limit)
                        {
                            span { class: "nums text-xs text-muted", "{rem}/{lim} left" }
                        }
                    }
                }
            }

            if let Some(ref m) = matched
                && (m.exchange_buy.is_some() || m.exchange_sell.is_some())
            {
                div { class: "grid grid-cols-2 gap-2",
                    if let Some(buy) = m.exchange_buy {
                        div { class: "step-buy flex items-baseline justify-between px-2.5 py-1.5",
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "nums text-xs font-medium text-value",
                                "{format_amount(buy)} {base_unit}"
                            }
                        }
                    }
                    if let Some(sell) = m.exchange_sell {
                        div { class: "step-sell flex items-baseline justify-between px-2.5 py-1.5",
                            span { class: "label-sc text-sell", "Sell" }
                            span { class: "nums text-xs font-medium text-value",
                                "{format_amount(sell)} {base_unit}"
                            }
                        }
                    }
                }
            }

            if let Some(check) = unique_reforge {
                div { class: "flex flex-wrap items-center justify-between gap-2 rounded-sm border border-line-strong bg-sunken px-2.5 py-1.5",
                    div { class: "flex items-center gap-2 min-w-0",
                        Glyph {
                            kind: GlyphKind::Convert,
                            size: 12,
                            class: if check.cheaper_than_divine && !check.thin {
                                "text-profit shrink-0".to_owned()
                            } else {
                                "text-muted shrink-0".to_owned()
                            },
                        }
                        span { class: "label-sc shrink-0",
                            Tip {
                                label: "3→1 vs. Div".to_owned(),
                                detail: "Sacrifice 2 extra uncorrupted copies in the Reforging Bench to reroll explicit mods vs. spending 1 Divine Orb.".to_owned(),
                            }
                        }
                        span { class: "nums text-xs text-muted whitespace-nowrap",
                            "2× {format_clean_amount(check.floor_divine)} = {format_clean_amount(check.reforge_cost_divine)} div"
                        }
                    }
                    div { class: "flex items-center gap-1.5 shrink-0",
                        SignedFigure {
                            value: check.divine_savings,
                            unit: "div".to_owned(),
                            size: FigureSize::Cell,
                            muted: check.thin && check.cheaper_than_divine,
                        }
                        if check.cheaper_than_divine {
                            if check.thin {
                                span {
                                    class: "tag tag-warn",
                                    title: "Fewer than 5 uncorrupted listings on poe.ninja.",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "Thin"
                                }
                            } else {
                                span { class: "tag tag-profit",
                                    Glyph { kind: GlyphKind::Check, size: 11 }
                                    "Reforge"
                                }
                            }
                        } else {
                            span { class: "tag", "Use Div" }
                        }
                    }
                }
            }

            PoePricesEstimateStrip {
                estimate: poeprices_estimate,
                loading: poeprices_loading,
                base_unit: base_unit.clone(),
                divine_in_base: divine_rate,
            }

            // Continuous 2px debounce/search progress rail along the bottom edge
            div { class: "glance-progress-rail", "aria-hidden": "true",
                for pk in [progress_key] {
                    div {
                        key: "{pk}",
                        class: "glance-progress-bar",
                        "data-phase": "{progress_phase}",
                        style: "--pending-dur: {pending_dur_ms}ms;",
                    }
                }
            }
        }
    }
}

#[component]
fn WhatIfBar(
    presets: Vec<WhatIfPreset>,
    active: Option<WhatIfPreset>,
    rune_tier: IronRuneTier,
    upgradable_tiers: [bool; 3],
    upgrade_estimate: Option<Poe2UpgradeEstimate>,
    baseline_median: Option<f64>,
    current_median: Option<f64>,
    loading: bool,
    cooldown_secs: u64,
    divine_rate: Option<f64>,
    base_unit: String,
    on_pick: EventHandler<Option<WhatIfPreset>>,
    on_select_tier: EventHandler<IronRuneTier>,
) -> Element {
    let is_poe2_upgrade = active.is_some_and(WhatIfPreset::is_poe2_upgrade);
    let delta = if loading || is_poe2_upgrade {
        None
    } else {
        match (active, baseline_median, current_median) {
            (Some(_), Some(base), Some(curr)) => Some((base, curr, curr - base)),
            _ => None,
        }
    };
    let present_delta = use_presence_value(delta, DEFAULT_EXIT_MS);

    rsx! {
        div { class: "space-y-2",
            div { class: "flex flex-wrap items-center gap-1.5",
                span { class: "label-sc mr-1", "What-If" }
                for preset in presets {
                    {
                        let is_on = active == Some(preset);
                        let blocked = cooldown_secs > 0 && !is_on;
                        rsx! {
                            button {
                                r#type: "button",
                                class: "pill-toggle nums",
                                disabled: blocked,
                                "data-cooldown": blocked.to_string(),
                                title: if blocked {
                                    format!("Wait {cooldown_secs}s")
                                } else {
                                    preset.label().to_owned()
                                },
                                aria_pressed: is_on.to_string(),
                                onclick: move |_| {
                                    on_pick.call(if is_on { None } else { Some(preset) });
                                },
                                if blocked {
                                    "{preset.label()} · Wait {cooldown_secs}s"
                                } else {
                                    "{preset.label()}"
                                }
                            }
                        }
                    }
                }
                if active.is_some() {
                    button {
                        r#type: "button",
                        class: "btn-ghost h-[26px] px-2 text-xs",
                        onclick: move |_| on_pick.call(None),
                        "Reset"
                    }
                }
            }
            if let Some(preset) = active.filter(|p| p.is_poe2_upgrade()) {
                Poe2UpgradeStrip {
                    preset,
                    rune_tier,
                    upgradable_tiers,
                    estimate: upgrade_estimate,
                    baseline_median,
                    current_median,
                    loading,
                    cooldown_secs,
                    divine_rate,
                    base_unit: base_unit.clone(),
                    on_select_tier,
                }
            } else if let Some(((base, curr, diff), phase)) = present_delta {
                {
                    let exiting = phase.is_exiting();
                    let (base_lbl, _) = format_dual_price(base, &base_unit, divine_rate);
                    let (curr_lbl, _) = format_dual_price(curr, &base_unit, divine_rate);
                    let (diff_val, diff_unit) =
                        scale_signed_dual_price(diff, &base_unit, divine_rate);
                    rsx! {
                        div {
                            class: "banner-slot",
                            style: "--banner-gap: 0.5rem;",
                            "data-state": phase.data_state(),
                            aria_hidden: if exiting { Some("true") } else { None },
                            div { class: "banner-slot-inner",
                                div {
                                    class: "banner-reveal flex items-center justify-between rounded-sm border border-bronze-edge bg-open px-3 py-1.5 text-xs",
                                    span { class: "nums inline-flex items-center gap-1.5 text-muted",
                                        span { "{base_lbl}" }
                                        Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                        span { "{curr_lbl}" }
                                    }
                                    SignedFigure { value: diff_val, unit: diff_unit, size: FigureSize::Cell }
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
fn MarketCraftsTab(
    client: Option<ApiClient>,
    game: Game,
    league: String,
    market_id: Option<i64>,
    matched: Option<PriceIndexEntry>,
    base_unit: String,
    divine_rate: Option<f64>,
    on_navigate: EventHandler<MarketNavTarget>,
) -> Element {
    let mut range = use_signal(|| ExchangeRange::Hours48);
    let mut detail = use_signal(|| Option::<MarketDetailResponse>::None);
    let mut detail_error = use_signal(|| Option::<String>::None);
    let mut loading = use_signal(|| false);
    let mut detail_task = use_signal(|| Option::<Task>::None);
    let mut detail_reload = use_signal(|| 0u64);
    let mut detail_seq = use_signal(|| 0u64);

    let client_for_retry = client.clone();
    use_effect(use_reactive(
        &(
            client.clone(),
            game,
            league.clone(),
            market_id,
            range(),
            detail_reload(),
        ),
        move |(cur_client, cur_game, cur_league, mid, cur_range, _reload)| {
            if let Some(prev) = detail_task.write().take() {
                prev.cancel();
            }
            let seq = detail_seq.peek().wrapping_add(1);
            detail_seq.set(seq);
            detail.set(None);
            detail_error.set(None);
            let (Some(c), Some(id)) = (cur_client, mid) else {
                loading.set(false);
                return;
            };
            loading.set(true);
            let task = spawn(async move {
                match c.market_detail(cur_game, &cur_league, id, cur_range).await {
                    Ok(resp) => {
                        if *detail_seq.peek() != seq {
                            return;
                        }
                        detail.set(Some(resp));
                        detail_error.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load market detail");
                        if *detail_seq.peek() != seq {
                            return;
                        }
                        detail_error.set(Some(err.user_message()));
                        loading.set(false);
                    }
                }
            });
            detail_task.set(Some(task));
        },
    ));

    let hooks: Vec<ProfitHook> = matched.as_ref().map_or_default(|m| m.profit_hooks.clone());

    rsx! {
        div { class: "space-y-4",
            if let Some(mid) = market_id {
                div { class: "space-y-2.5",
                    div { class: "flex items-center justify-between gap-2",
                        span { class: "label-sc", "Exchange History" }
                        div { class: "flex items-center gap-2",
                            div { class: "seg",
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (range() == ExchangeRange::Hours48).to_string(),
                                    onclick: move |_| range.set(ExchangeRange::Hours48),
                                    "48h"
                                }
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (range() == ExchangeRange::League).to_string(),
                                    onclick: move |_| range.set(ExchangeRange::League),
                                    "League"
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                aria_label: "Open in Exchange",
                                onclick: move |_| {
                                    on_navigate.call(MarketNavTarget {
                                        tool: ToolId::Exchange,
                                        market_id: Some(mid),
                                    });
                                },
                                span { "Exchange" }
                                Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                            }
                        }
                    }
                    if loading() {
                        div { class: "well p-4 space-y-2", aria_busy: "true",
                            div { class: "skeleton-bar w-32" }
                            div { class: "skeleton-bar h-24 w-full" }
                        }
                    } else if let Some(err) = detail_error() {
                        div {
                            class: "pane-content-reveal flex flex-wrap items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                            role: "alert",
                            div { class: "flex min-w-0 flex-1 items-center gap-2",
                                Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0".to_owned() }
                                span { class: "min-w-0", "{err}" }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm shrink-0",
                                onclick: {
                                    let api_retry = client_for_retry.clone();
                                    move |_| {
                                        if let Some(ref api) = api_retry {
                                            api.invalidate_board(BoardEventKind::Exchange);
                                        }
                                        detail_reload.set(detail_reload().wrapping_add(1));
                                    }
                                },
                                "Retry"
                            }
                        }
                    } else if let Some(resp) = detail()
                        && let Some(series) = resp.series
                    {
                        {
                            let chart_unit = resp
                                .market
                                .pricing_unit()
                                .to_owned();
                            rsx! {
                                for r in [range()] {
                                    div {
                                        key: "mc-chart-{mid}-{r:?}",
                                        class: "pane-content-reveal",
                                        ExchangeChart {
                                            series: series.clone(),
                                            pricing_unit: chart_unit.clone(),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !hooks.is_empty() {
                div { class: "space-y-2",
                    span { class: "label-sc block", "Profit Hooks" }
                    for hook in hooks {
                        ProfitHookStrip {
                            hook,
                            base_unit: base_unit.clone(),
                            divine_in_base: divine_rate,
                            on_open: move |h: ProfitHook| {
                                on_navigate.call(profit_hook_target(&h, game));
                            },
                        }
                    }
                }
            }

            if market_id.is_none() && matched.as_ref().is_none_or(|m| m.profit_hooks.is_empty()) {
                div { class: "well px-4 py-6 text-center text-xs text-muted",
                    "No Exchange market or crafting hooks linked to this item."
                }
            }
        }
    }
}

const fn default_base_unit(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "c",
        Game::Poe2 => "ex",
    }
}

/// Returns `true` when `entry` matches a lowercased ledger search query across
/// item name, base type, or PoE 1 3.30 imbued support name.
fn ledger_entry_matches_query(entry: &PriceHistoryEntry, query_lower: &str) -> bool {
    query_lower.is_empty()
        || entry.item.name.to_ascii_lowercase().contains(query_lower)
        || entry
            .item
            .base_type
            .to_ascii_lowercase()
            .contains(query_lower)
        || entry
            .item
            .gem
            .as_ref()
            .and_then(|g| g.imbued_support.as_deref())
            .is_some_and(|s| s.to_ascii_lowercase().contains(query_lower))
}

/// Compact metadata specs for a ledger table row: keeps up to 3 standard specs,
/// preserving `Corrupted` alongside `Imbued: <Support>` on corrupted imbued gems.
fn ledger_row_specs(item: &ParsedItem) -> Vec<(String, &'static str)> {
    let mut specs = item_meta_specs(item);
    let has_imbued = item
        .gem
        .as_ref()
        .is_some_and(|g| g.imbued_support.is_some());
    let limit = if has_imbued && item.has_flag(avarum_core::item_parser::ItemFlag::Corrupted) {
        4
    } else {
        3
    };
    specs.truncate(limit);
    specs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_commodities_and_gems_to_market_crafts_and_gear_to_mod_lab() {
        let currency = parse_item_text(SAMPLE_POE1_CURRENCY).unwrap();
        let rare = parse_item_text(SAMPLE_POE1_RARE).unwrap();
        let gem = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nLightning Arrow\n--------\nLevel: 20\nQuality: +20%\n",
        )
        .unwrap();

        assert_eq!(default_tab_for_item(&currency), InspectorTab::MarketCrafts);
        assert_eq!(default_tab_for_item(&gem), InspectorTab::MarketCrafts);
        assert_eq!(default_tab_for_item(&rare), InspectorTab::ModLab);
    }

    #[test]
    fn workbench_league_prefers_live_falls_back_to_remembered_and_never_uses_standard() {
        assert_eq!(
            resolve_workbench_league(Some("Mirage"), Some("Settlers")),
            (Some("Mirage".to_owned()), false)
        );
        assert_eq!(
            resolve_workbench_league(None, Some("Settlers")),
            (Some("Settlers".to_owned()), true)
        );
        assert_eq!(
            resolve_workbench_league(Some("  "), Some("  Settlers  ")),
            (Some("Settlers".to_owned()), true)
        );
        assert_eq!(resolve_workbench_league(None, Some("   ")), (None, false));
        assert_eq!(resolve_workbench_league(None, None), (None, false));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn workbench_seed_hydrates_warm_overlay_handoff_without_duplicate_query() {
        let item = parse_item_text(SAMPLE_POE1_RARE).unwrap();
        let entry = PriceHistoryEntry {
            id: 42,
            checked_at: 1_700_000_000,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: item.clone(),
            instant_base: None,
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: Some(120.0),
            top_hook: None,
            starred: false,
        };
        let mut tuned = build_smart_filters(&item, &StatIndex::default(), Game::Poe1, 80);
        tuned.min_ilvl = Some(86);
        let cached_res = TradeSearchResult {
            query_id: "q_warm".to_owned(),
            total: 10,
            all_ids: vec!["l1".to_owned()],
            fetched_count: 1,
            listings: Vec::new(),
            summary: avarum_core::trade_query::ListingSummary {
                total: 10,
                query_id: "q_warm".to_owned(),
                trade_url: String::new(),
                remaining_ids: Vec::new(),
                listings: Vec::new(),
                median_base: Some(185.0),
                native_median_amount: None,
                native_median_currency: None,
                min_clean_base: Some(160.0),
                max_clean_base: Some(210.0),
                histogram: Vec::new(),
            },
            trade_url: String::new(),
            rate_limit: crate::trade_client::RateLimitSnapshot::default(),
            fetched_at: std::time::Instant::now(),
            fetched_at_unix: 0,
        };
        let handoff = OverlayHandoffSnapshot {
            entry_id: Some(42),
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: item.clone(),
            filters: tuned.clone(),
            search_result: Some(cached_res),
            searched_filters: Some(tuned.clone()),
            active_preset: Some(WhatIfPreset::BenchCraftLife),
            iron_rune_tier: IronRuneTier::Perfect,
            saved_base_filters: Some(tuned.clone()),
            baseline_result: None,
            baseline_searched_filters: None,
            baseline_median: Some(120.0),
            result_relaxed: true,
            poeprices_estimate: Some(PoePricesEstimate {
                min_raw: 95.0,
                max_raw: 135.0,
                currency: "chaos".to_owned(),
                min_base: Some(95.0),
                max_base: Some(135.0),
                confidence_pct: Some(78.0),
                warning_msg: None,
                explanations: Vec::new(),
            }),
            poeprices_fetched: true,
        };

        // Matching entry + league hydrates warm with auto_searched = true (zero duplicate query).
        let idx = StatIndex::default();
        let warm = WorkbenchSeed::resolve(&entry, "Mirage", &idx, 80, None, Some(&handoff));
        assert!(warm.from_handoff && warm.auto_searched && warm.result_relaxed);
        assert!(warm.poeprices_fetched);
        assert_eq!(
            warm.poeprices_estimate
                .as_ref()
                .and_then(PoePricesEstimate::rounded_confidence),
            Some(78)
        );
        assert_eq!(warm.filters, tuned);
        assert_eq!(warm.search_result.as_ref().unwrap().query_id, "q_warm");
        assert_eq!(warm.active_preset, Some(WhatIfPreset::BenchCraftLife));
        assert_eq!(warm.iron_rune_tier, IronRuneTier::Perfect);
        assert_eq!(warm.baseline_median, Some(120.0));
        assert_eq!(
            warm.searched_payload,
            Some(build_trade_search_payload(&item, &tuned, Game::Poe1))
        );

        // Unrelated entry ignores the handoff and starts fresh.
        let mut other = entry;
        other.id = 99;
        let cold = WorkbenchSeed::resolve(&other, "Mirage", &idx, 80, None, Some(&handoff));
        assert!(!cold.from_handoff && !cold.auto_searched && cold.search_result.is_none());
        assert_eq!(cold.iron_rune_tier, IronRuneTier::default());
        assert_eq!(cold.filters.price_currency.as_deref(), Some("chaos_divine"));

        // Handoff with baseline_result present, search_result present, or narrow currency must NOT
        // resurrect entry.live_median_base when h.baseline_median was explicitly cleared to None.
        let mut with_live = PriceHistoryEntry {
            id: 42,
            checked_at: 1_700_000_000,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: item.clone(),
            instant_base: Some(50.0),
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: Some(95.0),
            top_hook: None,
            starred: false,
        };
        let mut h_cleared = handoff.clone();
        h_cleared.entry_id = Some(42);
        h_cleared.baseline_median = None;
        let seed_sr =
            WorkbenchSeed::resolve(&with_live, "Mirage", &idx, 80, None, Some(&h_cleared));
        assert_eq!(seed_sr.baseline_median, None);

        let mut h_narrow = h_cleared.clone();
        h_narrow.search_result = None;
        h_narrow.baseline_result = None;
        h_narrow.filters.price_currency = Some("divine".to_owned());
        let seed_narrow =
            WorkbenchSeed::resolve(&with_live, "Mirage", &idx, 80, None, Some(&h_narrow));
        assert_eq!(seed_narrow.baseline_median, None);

        // Cold resolve must ignore entry.live_median_base when instant_unit mismatches live base_unit.
        with_live.instant_unit = "ex".to_owned();
        let poe1_idx =
            PriceIndexLookup::from_response(avarum_core::price_check::PriceIndexResponse {
                game: Game::Poe1,
                league: "Mirage".to_owned(),
                base_unit: "c".to_owned(),
                divine_rate: Some(150.0),
                exalted_rate: Some(15.0),
                exchange_updated_at: Some(100),
                ninja_updated_at: Some(100),
                entries: Vec::new(),
            });
        let cold_mismatch =
            WorkbenchSeed::resolve(&with_live, "Mirage", &idx, 80, Some(&poe1_idx), None);
        assert_eq!(cold_mismatch.baseline_median, None);
    }

    #[test]
    fn workbench_seed_and_currency_change_handle_index_tiers_unit_mismatch_and_what_if() {
        let unique = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let poe2_index = PriceIndexLookup::new(std::sync::Arc::new(
            avarum_core::price_check::PriceIndexResponse {
                game: Game::Poe2,
                league: "Dawn of the Hunt".to_owned(),
                base_unit: "ex".to_owned(),
                divine_rate: Some(200.0),
                exalted_rate: Some(1.0),
                exchange_updated_at: Some(100),
                ninja_updated_at: Some(100),
                entries: vec![PriceIndexEntry {
                    lookup_key: "item:chaos orb".to_owned(),
                    display_name: "Chaos Orb".to_owned(),
                    base_type: None,
                    variant: None,
                    category: "Currency".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(20.0),
                    divine_value: Some(0.1),
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: None,
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                }],
            },
        ));
        let entry = PriceHistoryEntry {
            id: 7,
            checked_at: 1_700_000_000,
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            item: unique.clone(),
            instant_base: Some(100.0),
            instant_unit: "ex".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        };
        let seed = WorkbenchSeed::resolve(
            &entry,
            "Dawn of the Hunt",
            &StatIndex::default(),
            80,
            Some(&poe2_index),
            None,
        );
        // PoE 2 defaults to Any (`None`) regardless of indexed price tier so Exalted, Chaos,
        // and Divine listings are never clipped at currency boundaries.
        assert_eq!(seed.filters.price_currency, None);

        // Mismatched cached instant_unit ("c" vs index "ex") also stays on PoE 2's Any (`None`).
        let mut mismatched = entry;
        mismatched.instant_unit = "c".to_owned();
        let mismatch_seed = WorkbenchSeed::resolve(
            &mismatched,
            "Dawn of the Hunt",
            &StatIndex::default(),
            80,
            Some(&poe2_index),
            None,
        );
        assert_eq!(mismatch_seed.filters.price_currency, None);
    }

    #[test]
    fn workbench_currency_change_invalidates_what_if_baseline_on_divergence() {
        let unique = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let mut base = build_smart_filters(&unique, &StatIndex::default(), Game::Poe2, 80);
        base.price_currency = Some("chaos".to_owned());

        let mut active_f = base.clone();
        let mut saved_base = Some(base);
        let mut base_res = Some(TradeSearchResult {
            query_id: "q_base".to_owned(),
            total: 4,
            all_ids: vec!["l1".to_owned()],
            fetched_count: 1,
            listings: Vec::new(),
            summary: avarum_core::trade_query::ListingSummary {
                total: 4,
                query_id: "q_base".to_owned(),
                trade_url: String::new(),
                remaining_ids: Vec::new(),
                listings: Vec::new(),
                median_base: Some(100.0),
                native_median_amount: None,
                native_median_currency: None,
                min_clean_base: Some(90.0),
                max_clean_base: Some(110.0),
                histogram: Vec::new(),
            },
            trade_url: String::new(),
            rate_limit: crate::trade_client::RateLimitSnapshot::default(),
            fetched_at: std::time::Instant::now(),
            fetched_at_unix: 0,
        });
        let mut base_med = Some(100.0);

        assert!(!apply_workbench_currency_change(
            &mut active_f,
            &mut saved_base,
            &mut base_res,
            &mut base_med,
            Some("chaos".to_owned()),
        ));
        assert!(base_res.is_some() && base_med.is_some());

        assert!(apply_workbench_currency_change(
            &mut active_f,
            &mut saved_base,
            &mut base_res,
            &mut base_med,
            Some("divine".to_owned()),
        ));
        assert_eq!(active_f.price_currency.as_deref(), Some("divine"));
        assert_eq!(
            saved_base
                .as_ref()
                .and_then(|f| f.price_currency.as_deref()),
            Some("divine")
        );
        assert!(base_res.is_none());
        assert!(base_med.is_none());

        // Switching currency outside What-If also clears baseline_median.
        let mut no_wi_base = None;
        let mut no_wi_res = None;
        let mut pre_med = Some(210.0);
        assert!(apply_workbench_currency_change(
            &mut active_f,
            &mut no_wi_base,
            &mut no_wi_res,
            &mut pre_med,
            Some("exalted".to_owned()),
        ));
        assert!(pre_med.is_none());
    }

    #[test]
    fn workbench_auto_search_runs_for_ninja_only_items_and_skips_exchange() {
        let unique = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeadhunter\nLeather Belt\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let filters = build_smart_filters(&unique, &StatIndex::default(), Game::Poe2, 80);
        let ninja_only = PriceIndexEntry {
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

        assert!(should_auto_search_workbench(
            true,
            Some(&ninja_only),
            None,
            false,
            &filters,
            false
        ));
        assert!(!should_auto_search_workbench(
            true,
            Some(&ninja_only),
            Some(120.0),
            false,
            &filters,
            false
        ));
        assert!(should_auto_search_workbench(
            true,
            Some(&ninja_only),
            Some(120.0),
            true,
            &filters,
            false
        ));

        let mut exchange_buy = ninja_only.clone();
        exchange_buy.exchange_buy = Some(15_000.0);
        assert!(!should_auto_search_workbench(
            true,
            Some(&exchange_buy),
            None,
            false,
            &filters,
            false
        ));

        let mut exchange_sell = ninja_only;
        exchange_sell.exchange_sell = Some(14_500.0);
        assert!(!should_auto_search_workbench(
            true,
            Some(&exchange_sell),
            None,
            false,
            &filters,
            false
        ));
    }

    #[test]
    fn inspector_tab_swap_seq_advances_only_on_tab_change() {
        assert_eq!(
            next_inspector_tab_swap_seq(InspectorTab::ModLab, InspectorTab::ModLab, 0),
            0
        );
        assert_eq!(
            next_inspector_tab_swap_seq(InspectorTab::ModLab, InspectorTab::MarketCrafts, 0),
            1
        );
        assert_eq!(
            next_inspector_tab_swap_seq(InspectorTab::MarketCrafts, InspectorTab::MarketCrafts, 1),
            1
        );
        assert_eq!(
            next_inspector_tab_swap_seq(InspectorTab::MarketCrafts, InspectorTab::ModLab, 1),
            2
        );
    }

    #[test]
    fn glance_median_changed_compares_formatted_display_values() {
        assert!(!glance_median_changed(None, None));
        assert!(!glance_median_changed(Some("120 c"), None));
        assert!(glance_median_changed(None, Some("120 c")));
        assert!(!glance_median_changed(Some("120 c"), Some("120 c")));
        assert!(glance_median_changed(Some("120 c"), Some("135 c")));
    }

    #[test]
    fn ledger_search_and_row_specs_support_corrupted_imbued_gems() {
        let parsed = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nKinetic Blast\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nSupported by Level 1 Returning Projectiles (enchant)\n--------\nCorrupted",
        )
        .unwrap();
        let entry = PriceHistoryEntry {
            id: 1,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            checked_at: 1_734_100_000,
            starred: false,
            item: parsed.clone(),
            icon_file: None,
            instant_base: Some(4_500.0),
            instant_unit: "c".to_owned(),
            live_median_base: None,
            market_id: None,
            top_hook: None,
        };

        assert!(ledger_entry_matches_query(&entry, ""));
        assert!(ledger_entry_matches_query(&entry, "returning projectiles"));
        assert!(ledger_entry_matches_query(&entry, "kinetic"));
        assert!(!ledger_entry_matches_query(&entry, "empower"));

        let labels: Vec<String> = ledger_row_specs(&parsed)
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        assert_eq!(
            labels,
            vec![
                "Lv20",
                "Q+20%",
                "Imbued: Returning Projectiles",
                "Corrupted"
            ]
        );
    }

    #[test]
    fn undo_banner_formats_bucket_single_and_batch_messages() {
        let item = parse_item_text(SAMPLE_POE1_CURRENCY).unwrap();
        let entry = PriceHistoryEntry {
            id: 1,
            checked_at: 1_700_000_000,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item,
            instant_base: Some(150.0),
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: Some(10),
            live_median_base: None,
            top_hook: None,
            starred: false,
        };

        assert_eq!(
            format_undo_banner(&UndoClearedBatch {
                entries: vec![entry.clone()],
                kind: UndoBatchKind::Removed,
            }),
            "Removed \"Divine Orb\"."
        );
        assert_eq!(
            format_undo_banner(&UndoClearedBatch {
                entries: vec![entry.clone(), entry.clone()],
                kind: UndoBatchKind::Removed,
            }),
            "Removed 2 items."
        );
        assert_eq!(
            format_undo_banner(&UndoClearedBatch {
                entries: vec![entry.clone(), entry.clone()],
                kind: UndoBatchKind::ClearedUnstarred,
            }),
            "Cleared 2 unstarred items."
        );
        assert_eq!(
            format_undo_banner(&UndoClearedBatch {
                entries: vec![entry.clone()],
                kind: UndoBatchKind::ClearedBucket(TriageBucket::BelowFloor),
            }),
            "Cleared 1 unstarred Below Floor item."
        );
        assert_eq!(
            format_undo_banner(&UndoClearedBatch {
                entries: vec![entry.clone(), entry.clone()],
                kind: UndoBatchKind::ClearedBucket(TriageBucket::FaustusInstant),
            }),
            "Cleared 2 unstarred Faustus Instant items."
        );

        let mut second = entry.clone();
        second.id = 2;
        let merged = merge_undo_batch(
            Some(UndoClearedBatch {
                entries: vec![entry.clone()],
                kind: UndoBatchKind::Removed,
            }),
            UndoClearedBatch {
                entries: vec![entry.clone(), second.clone()],
                kind: UndoBatchKind::Removed,
            },
        );
        assert_eq!(merged.entries.len(), 2);
        assert_eq!(merged.kind, UndoBatchKind::Removed);
        assert_eq!(format_undo_banner(&merged), "Removed 2 items.");

        let same_bucket = merge_undo_batch(
            Some(UndoClearedBatch {
                entries: vec![entry.clone()],
                kind: UndoBatchKind::ClearedBucket(TriageBucket::BelowFloor),
            }),
            UndoClearedBatch {
                entries: vec![second.clone()],
                kind: UndoBatchKind::ClearedBucket(TriageBucket::BelowFloor),
            },
        );
        assert_eq!(
            same_bucket.kind,
            UndoBatchKind::ClearedBucket(TriageBucket::BelowFloor)
        );
        assert_eq!(
            format_undo_banner(&same_bucket),
            "Cleared 2 unstarred Below Floor items."
        );

        let mixed = merge_undo_batch(
            Some(UndoClearedBatch {
                entries: vec![entry],
                kind: UndoBatchKind::ClearedBucket(TriageBucket::BelowFloor),
            }),
            UndoClearedBatch {
                entries: vec![second],
                kind: UndoBatchKind::Removed,
            },
        );
        assert_eq!(mixed.kind, UndoBatchKind::Removed);
        assert_eq!(format_undo_banner(&mixed), "Removed 2 items.");
    }

    #[test]
    fn workbench_filters_stale_tracks_payload_divergence_and_in_progress_guards() {
        let item = parse_item_text(SAMPLE_POE1_RARE).unwrap();
        let base_filters = build_smart_filters(&item, &StatIndex::default(), Game::Poe1, 85);
        let base_payload = build_trade_search_payload(&item, &base_filters, Game::Poe1);

        let mut edited_filters = base_filters.clone();
        edited_filters.min_ilvl = Some(86);
        let edited_payload = build_trade_search_payload(&item, &edited_filters, Game::Poe1);
        assert_ne!(base_payload, edited_payload);

        // Matching payload is fresh.
        assert!(!is_workbench_filters_stale(
            true,
            false,
            false,
            Some(&base_payload),
            &base_payload,
        ));
        // Diverged payload with displayed results and idle search is stale.
        assert!(is_workbench_filters_stale(
            true,
            false,
            false,
            Some(&base_payload),
            &edited_payload,
        ));
        // No results, in-flight search, or pending debounce suppress the stale banner.
        assert!(!is_workbench_filters_stale(
            false,
            false,
            false,
            Some(&base_payload),
            &edited_payload,
        ));
        assert!(!is_workbench_filters_stale(
            true,
            true,
            false,
            Some(&base_payload),
            &edited_payload,
        ));
        assert!(!is_workbench_filters_stale(
            true,
            false,
            true,
            Some(&base_payload),
            &edited_payload,
        ));
        assert!(!is_workbench_filters_stale(
            true,
            false,
            false,
            None,
            &edited_payload,
        ));
    }

    #[test]
    fn unique_reforge_check_handles_poe2_uncorrupted_corrupted_and_poe1() {
        let uncorrupted = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let corrupted = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n--------\nCorrupted\n",
        )
        .unwrap();
        let rare = parse_item_text(SAMPLE_POE2_RARE).unwrap();

        let mk_entry = |base_value: f64, listings: Option<i64>| PriceIndexEntry {
            lookup_key: "unique:ingenuity:utility belt:0:u".to_owned(),
            display_name: "Ingenuity".to_owned(),
            base_type: Some("Utility Belt".to_owned()),
            variant: None,
            category: "UniqueAccessories".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(base_value),
            divine_value: Some(base_value / 200.0),
            exchange_buy: None,
            exchange_sell: None,
            listings,
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        // PoE 2 uncorrupted unique cheaper than Divine: 30 ex / 200 = 0.15 div -> 2x = 0.30 div -> +0.70 div
        let cheap = mk_entry(30.0, Some(25));
        let check =
            compute_unique_reforge_check(Game::Poe2, &uncorrupted, Some(&cheap), None, Some(200.0))
                .expect("should compute for uncorrupted PoE 2 unique");
        assert!(check.cheaper_than_divine);
        assert!(!check.thin);
        assert!((check.floor_divine - 0.15).abs() < 1e-9);
        assert!((check.reforge_cost_divine - 0.30).abs() < 1e-9);
        assert!((check.divine_savings - 0.70).abs() < 1e-9);

        // Expensive unique: 140 ex / 200 = 0.70 div -> 2x = 1.40 div -> -0.40 div (Use Div)
        let pricey = mk_entry(140.0, Some(20));
        let check_pricey = compute_unique_reforge_check(
            Game::Poe2,
            &uncorrupted,
            Some(&pricey),
            None,
            Some(200.0),
        )
        .unwrap();
        assert!(!check_pricey.cheaper_than_divine);
        assert!((check_pricey.divine_savings - (-0.40)).abs() < 1e-9);

        // Thin listings (< 5) flagged thin
        let thin_entry = mk_entry(20.0, Some(3));
        let check_thin = compute_unique_reforge_check(
            Game::Poe2,
            &uncorrupted,
            Some(&thin_entry),
            None,
            Some(200.0),
        )
        .unwrap();
        assert!(check_thin.cheaper_than_divine);
        assert!(check_thin.thin);

        assert!(
            compute_unique_reforge_check(Game::Poe2, &corrupted, Some(&cheap), None, Some(200.0))
                .is_none()
        );
        assert!(
            compute_unique_reforge_check(Game::Poe1, &uncorrupted, Some(&cheap), None, Some(200.0))
                .is_none()
        );
        assert!(
            compute_unique_reforge_check(Game::Poe2, &rare, Some(&cheap), None, Some(200.0))
                .is_none()
        );
        assert!(
            compute_unique_reforge_check(Game::Poe2, &uncorrupted, Some(&cheap), None, None)
                .is_none()
        );
    }

    #[test]
    fn unique_reforge_check_excludes_relics_unidentified_and_marks_fallback_thin() {
        let uncorrupted = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let unid = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nUtility Belt\n--------\nItem Level: 80\n--------\nUnidentified\n",
        )
        .unwrap();
        let relic = parse_item_text(
            "Item Class: Relics\nRarity: Unique\nThe Last Flame\nIncense Relic\n--------\nItem Level: 80\n",
        )
        .unwrap();
        let base_entry = PriceIndexEntry {
            lookup_key: "unique:ingenuity:utility belt:0:u".to_owned(),
            display_name: "Ingenuity".to_owned(),
            base_type: Some("Utility Belt".to_owned()),
            variant: None,
            category: "UniqueAccessories".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(30.0),
            divine_value: Some(0.15),
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(25),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };
        let mut relic_entry = base_entry.clone();
        relic_entry.category = "UniqueSanctumRelics".to_owned();
        let mut corrupted_entry = base_entry.clone();
        corrupted_entry.corrupted = true;

        assert!(
            compute_unique_reforge_check(Game::Poe2, &unid, Some(&base_entry), None, Some(200.0))
                .is_none()
        );
        assert!(
            compute_unique_reforge_check(Game::Poe2, &relic, Some(&relic_entry), None, Some(200.0))
                .is_none()
        );
        assert!(
            compute_unique_reforge_check(
                Game::Poe2,
                &uncorrupted,
                Some(&relic_entry),
                Some(30.0),
                Some(200.0),
            )
            .is_none()
        );

        let fallback_check =
            compute_unique_reforge_check(Game::Poe2, &uncorrupted, None, Some(40.0), Some(200.0))
                .expect("fallback price should compute");
        assert!(fallback_check.thin);
        assert!(fallback_check.cheaper_than_divine);
        assert!((fallback_check.floor_divine - 0.20).abs() < 1e-9);

        let corr_fallback = compute_unique_reforge_check(
            Game::Poe2,
            &uncorrupted,
            Some(&corrupted_entry),
            Some(40.0),
            Some(200.0),
        )
        .expect("corrupted matched entry should fall back to baseline and mark thin");
        assert!(corr_fallback.thin);
        assert!((corr_fallback.floor_divine - 0.20).abs() < 1e-9);
    }

    #[test]
    fn workbench_poeprices_trigger_requires_enabled_poe1_identified_rare_and_league() {
        let poe1_rare = parse_item_text(SAMPLE_POE1_RARE).unwrap();
        let poe2_rare = parse_item_text(SAMPLE_POE2_RARE).unwrap();
        let poe1_currency = parse_item_text(SAMPLE_POE1_CURRENCY).unwrap();
        let client = PoePricesClient::with_api_url("http://127.0.0.1:1/api").unwrap();
        let enabled_cfg = PriceCheckConfig::default();
        let disabled_cfg = PriceCheckConfig {
            poeprices_enabled: false,
            ..PriceCheckConfig::default()
        };

        assert!(should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe1,
            "Settlers",
            &poe1_rare,
            Some(&client),
            false,
            PresencePhase::Entered,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &disabled_cfg,
            Game::Poe1,
            "Settlers",
            &poe1_rare,
            Some(&client),
            false,
            PresencePhase::Entered,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe1,
            "   ",
            &poe1_rare,
            Some(&client),
            false,
            PresencePhase::Entered,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe2,
            "Dawn of the Hunt",
            &poe2_rare,
            Some(&client),
            false,
            PresencePhase::Entered,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe1,
            "Settlers",
            &poe1_currency,
            Some(&client),
            false,
            PresencePhase::Entered,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe1,
            "Settlers",
            &poe1_rare,
            Some(&client),
            true,
            PresencePhase::Entered,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe1,
            "Settlers",
            &poe1_rare,
            Some(&client),
            false,
            PresencePhase::Exiting,
        ));
        assert!(!should_fetch_poeprices_workbench(
            &enabled_cfg,
            Game::Poe1,
            "Settlers",
            &poe1_rare,
            None,
            false,
            PresencePhase::Entered,
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn workbench_unid_unique_seed_and_stale_median_guards() {
        let item = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 86\n--------\nUnidentified",
        )
        .unwrap();
        let entry = PriceHistoryEntry {
            id: 77,
            checked_at: 1_700_000_000,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: item.clone(),
            instant_base: None,
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: Some(999.0),
            top_hook: None,
            starred: false,
        };
        let idx = StatIndex::default();

        // Without handoff, an ambiguous/empty-catalog unid unique never seeds a stale history median.
        let cold = WorkbenchSeed::resolve(&entry, "Mirage", &idx, 80, None, None);
        assert_eq!(cold.baseline_median, None);
        assert!(!cold.filters.auto_search);

        // Handoff with intentionally suppressed baseline_median must NOT resurrect entry.live_median_base.
        let mut unid_f = build_smart_filters(&item, &idx, Game::Poe1, 80);
        unid_f.selected_unique_name = Some("Watcher's Eye".to_owned());
        unid_f.identified = Some(false);
        unid_f.min_ilvl = Some(86);
        unid_f.max_ilvl = Some(86);
        let id_f =
            avarum_core::trade_query::apply_what_if(&unid_f, WhatIfPreset::Identified, Game::Poe1);
        let handoff_suppressed = OverlayHandoffSnapshot {
            entry_id: Some(77),
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: item.clone(),
            filters: id_f.clone(),
            search_result: None,
            searched_filters: None,
            active_preset: Some(WhatIfPreset::Identified),
            iron_rune_tier: IronRuneTier::default(),
            saved_base_filters: Some(unid_f.clone()),
            baseline_result: None,
            baseline_searched_filters: None,
            baseline_median: None,
            result_relaxed: false,
            poeprices_estimate: None,
            poeprices_fetched: false,
        };
        let warm_suppressed =
            WorkbenchSeed::resolve(&entry, "Mirage", &idx, 80, None, Some(&handoff_suppressed));
        assert_eq!(warm_suppressed.baseline_median, None);
        assert_eq!(warm_suppressed.baseline_payload, None);

        // `resolve_workbench_unid_price_base` requires exact payload parity for both normal and What-If modes.
        let unid_payload = build_trade_search_payload(&item, &unid_f, Game::Poe1);
        assert_eq!(
            resolve_workbench_unid_price_base(
                &item,
                Game::Poe1,
                None,
                &unid_f,
                None,
                None,
                None,
                Some(&unid_payload),
                Some(600.0),
            ),
            Some(600.0)
        );
        let mut edited_ilvl = unid_f.clone();
        edited_ilvl.min_ilvl = Some(87);
        assert_eq!(
            resolve_workbench_unid_price_base(
                &item,
                Game::Poe1,
                None,
                &edited_ilvl,
                None,
                None,
                None,
                Some(&unid_payload),
                Some(600.0),
            ),
            None
        );
        assert_eq!(
            resolve_workbench_unid_price_base(
                &item,
                Game::Poe1,
                Some(WhatIfPreset::Identified),
                &id_f,
                Some(&unid_f),
                Some(&unid_payload),
                Some(600.0),
                None,
                None,
            ),
            Some(600.0)
        );
        assert_eq!(
            resolve_workbench_unid_price_base(
                &item,
                Game::Poe1,
                Some(WhatIfPreset::Identified),
                &id_f,
                Some(&edited_ilvl),
                Some(&unid_payload),
                Some(600.0),
                None,
                None,
            ),
            None
        );
    }

    #[test]
    fn build_triage_row_neighbors_precomputes_links_and_respects_below_floor_toggle() {
        let make_entry = |id: u64, val: f64| PriceHistoryEntry {
            id,
            checked_at: 1_700_000_000,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: parse_item_text(SAMPLE_POE1_RARE).expect("parse sample"),
            instant_base: Some(val),
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        };
        let entries = vec![
            make_entry(10, 50.0),
            make_entry(20, 20.0),
            make_entry(30, 1.0),
        ];
        let plan = build_triage_plan(&entries, None, 5.0);

        let none_expanded = HashSet::new();
        let closed = build_triage_row_neighbors(&plan, false, &none_expanded);
        assert_eq!(closed.len(), 2);
        assert!(!closed.contains_key(&30));
        assert_eq!(
            closed[&10],
            TriageRowNeighbors {
                prev: None,
                next: Some(20),
                first: Some(10),
                last: Some(20),
            }
        );
        assert_eq!(
            closed[&20],
            TriageRowNeighbors {
                prev: Some(10),
                next: None,
                first: Some(10),
                last: Some(20),
            }
        );

        let open = build_triage_row_neighbors(&plan, true, &none_expanded);
        assert_eq!(open.len(), 3);
        assert_eq!(
            open[&20],
            TriageRowNeighbors {
                prev: Some(10),
                next: Some(30),
                first: Some(10),
                last: Some(30),
            }
        );
        assert_eq!(
            open[&30],
            TriageRowNeighbors {
                prev: Some(20),
                next: None,
                first: Some(10),
                last: Some(30),
            }
        );

        let mut big_entries: Vec<_> = (1..=130).map(|id| make_entry(id, 50.0)).collect();
        big_entries.push(make_entry(999, 1.0));
        let big_plan = build_triage_plan(&big_entries, None, 5.0);
        let trade_ids: Vec<u64> = big_plan
            .buckets
            .iter()
            .find(|g| g.bucket == TriageBucket::TradeSite)
            .expect("trade bucket")
            .items
            .iter()
            .map(|i| i.entry.id)
            .collect();
        let cap_tail_id = trade_ids[TRIAGE_BUCKET_CAP_THRESHOLD - 1];
        let after_cap_id = trade_ids[TRIAGE_BUCKET_CAP_THRESHOLD];
        let final_trade_id = *trade_ids.last().expect("last trade id");

        let capped = build_triage_row_neighbors(&big_plan, true, &none_expanded);
        assert_eq!(capped.len(), TRIAGE_BUCKET_CAP_THRESHOLD + 1);
        assert!(!capped.contains_key(&after_cap_id));
        assert_eq!(capped[&cap_tail_id].next, Some(999));
        assert_eq!(capped[&999].prev, Some(cap_tail_id));

        let mut all_expanded = HashSet::new();
        all_expanded.insert(TriageBucket::TradeSite);
        let uncapped = build_triage_row_neighbors(&big_plan, true, &all_expanded);
        assert_eq!(uncapped.len(), 131);
        assert_eq!(uncapped[&cap_tail_id].next, Some(after_cap_id));
        assert_eq!(uncapped[&final_trade_id].next, Some(999));
        assert_eq!(uncapped[&999].prev, Some(final_trade_id));
    }
}

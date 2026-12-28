//! Realized Flip & Session P&L Ledger view (`ToolId::Ledger`).
//!
//! Tracks open and completed flips/crafts across strategies (`Spreads`, `Orders`,
//! `Positions`, `Best Crafts`, `Price Check`, `Conversions`, `Gems`, `6-Links`,
//! `Cards`, `Loops`, `Whisper`, `Manual`), computes realized Net P&L, Win Rate,
//! ROI, and active hideout Div/hr (separate from mapping time via opt-in
//! `Client.txt` / `LatestClient.txt`), and surfaces 1-click trade whisper logging.

use std::time::Duration;

use avarum_core::flips::{
    FlipEntry, FlipStrategy, ScopeTimeLedger, TradeDirection, TradeWhisperEvent, cmp_opt_f64_asc,
    normalize_to_div,
};
use avarum_core::item_parser::ParsedItem;
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::client_log::ClientLogHandle;
use crate::flips::{FlipDraft, FlipsHandle};
use crate::format::{format_amount, format_clean_amount, format_int};
use crate::routes::{SavedViewState, SettingsTab, ToolId, ViewMemoryHandle};
use crate::trade_client::TradeClient;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardRowAction, BoardSearchInput, BoardSpacerRow, CloseButton, CorruptStoreBanner,
    DEFAULT_EXIT_MS, EmptyState, FigureSize, LeagueUnavailableState, PriceFigure,
    SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SortDir, SortableColHead, Tip, UndoBanner,
    cmp_str_ci, next_sort_state, use_debounced_query, use_presence_value, use_virtual_board,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};
use crate::views::ledger_pane::{FlipDetailPane, NewFlipPane, format_hold_duration};
use crate::views::merchant::MerchantSection;

const DELETE_UNDO_TTL_MS: u64 = 8_000;

#[derive(Debug, Clone, PartialEq)]
enum LedgerUndoAction {
    RemovedFlip(Box<FlipEntry>),
    ResetTimer { hideout_secs: u64, map_secs: u64 },
}

impl LedgerUndoAction {
    fn message(&self) -> String {
        match self {
            Self::RemovedFlip(entry) => format!("Removed {}", entry.item),
            Self::ResetTimer {
                hideout_secs,
                map_secs,
            } => format_timer_reset_undo_message(*hideout_secs, *map_secs),
        }
    }
}

fn format_timer_reset_undo_message(hideout_secs: u64, map_secs: u64) -> String {
    format!(
        "Reset session timers ({} hideout · {} map)",
        format_hold_duration(hideout_secs),
        format_hold_duration(map_secs),
    )
}

fn merge_timer_reset_undo(
    existing: Option<&(Game, String, LedgerUndoAction)>,
    game: Game,
    league: &str,
    prior: ScopeTimeLedger,
) -> LedgerUndoAction {
    if let Some((
        prev_game,
        prev_lg,
        LedgerUndoAction::ResetTimer {
            hideout_secs,
            map_secs,
        },
    )) = existing
        && *prev_game == game
        && prev_lg == league
    {
        return LedgerUndoAction::ResetTimer {
            hideout_secs: hideout_secs.saturating_add(prior.hideout_secs),
            map_secs: map_secs.saturating_add(prior.map_secs),
        };
    }
    LedgerUndoAction::ResetTimer {
        hideout_secs: prior.hideout_secs,
        map_secs: prior.map_secs,
    }
}

#[derive(Clone)]
enum LedgerOpenPane {
    NewFlip {
        draft: Option<Box<FlipDraft>>,
        source_whisper: Option<Box<TradeWhisperEvent>>,
    },
    Entry(Box<FlipEntry>),
}

/// Primary view tab inside `Ledger`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LedgerTab {
    /// Individual flip & craft log with inline close/edit and whisper capture.
    #[default]
    Flips,
    /// Realized performance attribution grouped by strategy.
    Strategies,
    /// Permanent Merchant Tab sales ledger, sell-through analytics, and stale-listing repricer.
    Merchant,
}

impl LedgerTab {
    const ALL: [Self; 3] = [Self::Flips, Self::Strategies, Self::Merchant];

    const fn label(self) -> &'static str {
        match self {
            Self::Flips => "Flips",
            Self::Strategies => "Strategies",
            Self::Merchant => "Merchant",
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::Flips => 0,
            Self::Strategies => 1,
            Self::Merchant => 2,
        }
    }

    const fn from_code(code: Option<u8>) -> Self {
        match code {
            Some(1) => Self::Strategies,
            Some(2) => Self::Merchant,
            _ => Self::Flips,
        }
    }
}

/// Status filter for the `Flips` table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FlipStatusFilter {
    /// Show both open and closed flips.
    #[default]
    All,
    /// Show open flips awaiting exit.
    Open,
    /// Show completed flips with realized P&L.
    Closed,
}

impl FlipStatusFilter {
    const ALL: [Self; 3] = [Self::All, Self::Open, Self::Closed];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Open => "Open",
            Self::Closed => "Closed",
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::All => 0,
            Self::Open => 1,
            Self::Closed => 2,
        }
    }

    const fn from_code(code: Option<u8>) -> Self {
        match code {
            Some(1) => Self::Open,
            Some(2) => Self::Closed,
            _ => Self::All,
        }
    }
}

/// Sortable column selector for the `Flips` table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FlipSortCol {
    /// Item display label.
    Item,
    /// Attributed strategy.
    Strategy,
    /// Cost basis normalized in Divine Orbs.
    Cost,
    /// Realized net P&L normalized in Divine Orbs.
    Net,
    /// Realized ROI ratio.
    Roi,
    /// Hold duration in seconds.
    Hold,
    /// Opened timestamp (default initial order, newest first).
    #[default]
    Opened,
}

impl FlipSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item | Self::Strategy => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum LedgerPaneMode {
    Closed,
    NewFlip {
        draft: Option<Box<FlipDraft>>,
        source_whisper: Option<Box<TradeWhisperEvent>>,
    },
    Entry(u64),
}

/// Filter, sort, and reference clock parameters for [`filter_and_sort_flips`].
#[derive(Debug, Clone, Copy)]
pub struct FlipQuerySpec<'a> {
    /// Open / Closed / All status filter.
    pub status: FlipStatusFilter,
    /// Optional strategy tag filter.
    pub strategy: Option<FlipStrategy>,
    /// Case-insensitive search query.
    pub search: &'a str,
    /// Active sort column.
    pub sort_col: FlipSortCol,
    /// Active sort direction.
    pub sort_dir: SortDir,
    /// Optional live Divine conversion rate for cross-currency sorting.
    pub live_div_rate: Option<f64>,
    /// Current Unix timestamp in seconds for open-flip hold durations.
    pub now_secs: i64,
}

fn entry_cost_div(entry: &FlipEntry, live_div_rate: Option<f64>) -> Option<f64> {
    let eff = entry.divine_rate.or(live_div_rate);
    entry
        .cost_basis_div
        .or_else(|| normalize_to_div(entry.game, entry.cost_basis, &entry.unit, eff))
}

fn entry_net_div(entry: &FlipEntry, live_div_rate: Option<f64>) -> Option<f64> {
    if let Some(n) = entry.net_pnl_div() {
        return Some(n);
    }
    let eff = entry.divine_rate.or(live_div_rate);
    let cost = entry_cost_div(entry, live_div_rate)?;
    let exit = normalize_to_div(entry.game, entry.realized_exit()?, &entry.unit, eff)?;
    Some(exit - cost)
}

/// Filters and sorts flip entries for the `Flips` table.
#[must_use]
pub fn filter_and_sort_flips<'a>(
    entries: &[&'a FlipEntry],
    spec: &FlipQuerySpec<'_>,
) -> Vec<&'a FlipEntry> {
    let needle = spec.search.trim().to_ascii_lowercase();
    let mut out: Vec<&'a FlipEntry> = entries
        .iter()
        .copied()
        .filter(|e| match spec.status {
            FlipStatusFilter::All => true,
            FlipStatusFilter::Open => e.is_open(),
            FlipStatusFilter::Closed => !e.is_open(),
        })
        .filter(|e| spec.strategy.is_none_or(|s| e.strategy == s))
        .filter(|e| {
            needle.is_empty()
                || e.item.to_ascii_lowercase().contains(&needle)
                || e.notes.to_ascii_lowercase().contains(&needle)
                || e.strategy.label().to_ascii_lowercase().contains(&needle)
        })
        .collect();

    out.sort_by(|a, b| {
        let ord = match spec.sort_col {
            FlipSortCol::Item => cmp_str_ci(&a.item, &b.item, spec.sort_dir),
            FlipSortCol::Strategy => {
                cmp_str_ci(a.strategy.label(), b.strategy.label(), spec.sort_dir)
            }
            FlipSortCol::Cost => {
                let ca = entry_cost_div(a, spec.live_div_rate);
                let cb = entry_cost_div(b, spec.live_div_rate);
                match spec.sort_dir {
                    SortDir::Asc => cmp_opt_f64_asc(ca, cb),
                    SortDir::Desc => cmp_opt_f64_asc(cb, ca),
                }
            }
            FlipSortCol::Net => {
                let na = entry_net_div(a, spec.live_div_rate);
                let nb = entry_net_div(b, spec.live_div_rate);
                match spec.sort_dir {
                    SortDir::Asc => cmp_opt_f64_asc(na, nb),
                    SortDir::Desc => cmp_opt_f64_asc(nb, na),
                }
            }
            FlipSortCol::Roi => match spec.sort_dir {
                SortDir::Asc => cmp_opt_f64_asc(a.roi_ratio(), b.roi_ratio()),
                SortDir::Desc => cmp_opt_f64_asc(b.roi_ratio(), a.roi_ratio()),
            },
            FlipSortCol::Hold => spec.sort_dir.apply(
                a.hold_duration_secs(spec.now_secs)
                    .cmp(&b.hold_duration_secs(spec.now_secs)),
            ),
            FlipSortCol::Opened => spec.sort_dir.apply(a.opened_at.cmp(&b.opened_at)),
        };
        ord.then_with(|| b.opened_at.cmp(&a.opened_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

/// Top-level Realized Flip, Session P&L & Merchant Tab Ledger view (`ToolId::Ledger`).
#[component]
pub fn LedgerView(
    game: Game,
    league: Option<String>,
    client_log: ClientLogHandle,
    trade_client: Option<TradeClient>,
    close_detail_seq: u64,
    on_recheck_item: EventHandler<ParsedItem>,
    on_open_settings: EventHandler<SettingsTab>,
    on_retry_leagues: EventHandler<()>,
) -> Element {
    let flips_handle = use_context::<FlipsHandle>();
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Ledger, game)));

    let mut active_tab = use_signal(|| LedgerTab::from_code(init_saved.mode));
    let mut status_filter = use_signal(|| FlipStatusFilter::from_code(init_saved.sub_mode));
    let mut strategy_filter = use_signal(|| Option::<FlipStrategy>::None);
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut sort_col = use_signal(|| FlipSortCol::Opened);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut pane_mode = use_signal(|| LedgerPaneMode::Closed);
    let mut action_err = use_signal(|| Option::<String>::None);
    let mut undo_action = use_signal(|| Option::<(Game, String, LedgerUndoAction)>::None);
    let mut undo_seq = use_signal(|| 0u64);
    let mut undo_task = use_signal(|| Option::<Task>::None);
    let mut last_close_seq = use_signal(|| close_detail_seq);
    let vboard = use_virtual_board("ledger-flips-board");

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close_seq.peek() != seq {
            last_close_seq.set(seq);
            pane_mode.set(LedgerPaneMode::Closed);
        }
    }));

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        mem_save.set_board(
            ToolId::Ledger,
            cur_game,
            SavedViewState {
                search: search.committed_value(),
                mode: Some(active_tab().code()),
                sub_mode: Some(status_filter().code()),
                ..SavedViewState::default()
            },
        );
    }));

    let cur_tab = active_tab();
    let (open_pane, scoped_undo_msg) = match league.as_deref() {
        Some(league_name) if cur_tab != LedgerTab::Merchant => {
            let open_pane = match pane_mode() {
                LedgerPaneMode::NewFlip {
                    draft,
                    source_whisper,
                } => Some(LedgerOpenPane::NewFlip {
                    draft,
                    source_whisper,
                }),
                LedgerPaneMode::Entry(id) => {
                    let guard = flips_handle.store.read();
                    guard
                        .entries_for(game, Realm::Pc, league_name)
                        .into_iter()
                        .find(|e| e.id == id)
                        .cloned()
                        .map(|e| LedgerOpenPane::Entry(Box::new(e)))
                }
                LedgerPaneMode::Closed => None,
            };
            let scoped_undo_msg = undo_action()
                .filter(|(g, lg, _)| *g == game && lg.as_str() == league_name)
                .map(|(_, _, act)| act.message());
            (open_pane, scoped_undo_msg)
        }
        _ => (None, None),
    };
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);

    let Some(league_name) = league else {
        return rsx! {
            div { class: "short-vp-scroll flex h-full min-h-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                h1 { class: "title-page",
                    "Ledger"
                }
                LeagueUnavailableState {
                    game,
                    on_retry: on_retry_leagues,
                    on_open_settings: move |()| on_open_settings.call(SettingsTab::Connection),
                }
            }
        };
    };

    let is_merchant_tab = active_tab() == LedgerTab::Merchant;
    let load_err = flips_handle.load_error.read().clone();
    let save_err = flips_handle.save_error.read().clone();
    let live_div = flips_handle.live_div_rate(game, &league_name);
    let scope_time = flips_handle.scope_time(game, Realm::Pc, &league_name);
    let store_guard = flips_handle.store.read();
    let summary =
        store_guard.summarize_with_time(game, Realm::Pc, &league_name, live_div, scope_time);
    let scoped_entries = store_guard.entries_for(game, Realm::Pc, &league_name);
    let cur_search = search.committed_value();
    let cur_status = status_filter();
    let cur_strategy = strategy_filter();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let now_secs = Utc::now().timestamp();

    let filtered = filter_and_sort_flips(
        &scoped_entries,
        &FlipQuerySpec {
            status: cur_status,
            strategy: cur_strategy,
            search: &cur_search,
            sort_col: cur_sort_col,
            sort_dir: cur_sort_dir,
            live_div_rate: live_div,
            now_secs,
        },
    );
    let vwin = vboard.window(filtered.len());

    let recent_whispers: Vec<TradeWhisperEvent> = {
        let log_snap = client_log.state.read();
        log_snap
            .for_game(game)
            .recent_whispers
            .iter()
            .filter(|w| !flips_handle.is_whisper_dismissed(w))
            .filter(|w| {
                w.league
                    .as_deref()
                    .is_none_or(|wl| wl.eq_ignore_ascii_case(&league_name))
            })
            .take(5)
            .cloned()
            .collect()
    };

    let pane_cls = if !is_merchant_tab && present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Ledger"
                    }
                    if !is_merchant_tab {
                        div { class: "flex items-center gap-2",
                            if summary.hideout_secs > 0 || summary.map_secs > 0 {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    title: "Reset Hideout / Map session timers for this league",
                                    onclick: {
                                        let flips = flips_handle.clone();
                                        let lg = league_name.clone();
                                        move |_| {
                                            let prior =
                                                flips.reset_scope_time(game, Realm::Pc, &lg);
                                            if prior.hideout_secs > 0 || prior.map_secs > 0 {
                                                if let Some(t) = undo_task.write().take() {
                                                    t.cancel();
                                                }
                                                let merged = merge_timer_reset_undo(
                                                    undo_action.peek().as_ref(),
                                                    game,
                                                    &lg,
                                                    prior,
                                                );
                                                let seq = undo_seq.peek().wrapping_add(1);
                                                undo_seq.set(seq);
                                                undo_action.set(Some((game, lg.clone(), merged)));
                                                let task = spawn(async move {
                                                    tokio::time::sleep(Duration::from_millis(
                                                        DELETE_UNDO_TTL_MS,
                                                    ))
                                                    .await;
                                                    if *undo_seq.peek() == seq {
                                                        undo_action.set(None);
                                                    }
                                                });
                                                undo_task.set(Some(task));
                                            }
                                        }
                                    },
                                    "Reset Timer"
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                onclick: move |_| pane_mode.set(LedgerPaneMode::NewFlip {
                                    draft: None,
                                    source_whisper: None,
                                }),
                                Glyph { kind: GlyphKind::Ledger, size: 13 }
                                span { "Log Flip" }
                            }
                        }
                    }
                }

                // Persistent section tablist toolbar mounted above all three Ledger tabs
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    SegmentedTablist {
                        id_prefix: "ledger-section".to_owned(),
                        aria_label: "Ledger section".to_owned(),
                        tabs: LedgerTab::ALL
                            .into_iter()
                            .map(|t| TabItem::new(t.label().to_ascii_lowercase(), t.label()))
                            .collect(),
                        active_key: active_tab().label().to_ascii_lowercase(),
                        on_select: move |key: String| {
                            if let Some(target) = LedgerTab::ALL
                                .into_iter()
                                .find(|t| t.label().eq_ignore_ascii_case(&key))
                            {
                                active_tab.set(target);
                            }
                        },
                    }
                }

                if is_merchant_tab {
                    MerchantSection {
                        game,
                        league: league_name.clone(),
                        trade_client,
                        close_detail_seq,
                        on_recheck_item,
                    }
                } else {

                // Load / save / action error banners
                {
                    let flips_retry = flips_handle.clone();
                    let flips_reset = flips_handle.clone();
                    rsx! {
                        CorruptStoreBanner {
                            error: load_err,
                            on_retry: move |()| flips_retry.retry_load(),
                            on_reset: move |()| flips_reset.reset_corrupt_store(),
                        }
                    }
                }
                if let Some(err) = save_err {
                    div {
                        class: "flex items-center gap-1.5 rounded-well border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                        role: "alert",
                        Glyph { kind: GlyphKind::Warn, size: 13 }
                        span { "{err}" }
                    }
                }
                if let Some(err) = action_err() {
                    div {
                        class: "flex items-center justify-between gap-2 rounded-well border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                        role: "alert",
                        div { class: "inline-flex items-center gap-1.5",
                            Glyph { kind: GlyphKind::Warn, size: 13 }
                            span { "{err}" }
                        }
                        CloseButton {
                            aria_label: "Dismiss error".to_owned(),
                            title: Some("Dismiss".to_owned()),
                            onclick: move |_| action_err.set(None),
                        }
                    }
                }

                // Undo delete or timer-reset bar
                {
                    let flips_undo = flips_handle.clone();
                    rsx! {
                        UndoBanner {
                            message: scoped_undo_msg,
                            on_undo: move |()| {
                                if let Some(t) = undo_task.write().take() {
                                    t.cancel();
                                }
                                let next_seq = undo_seq.peek().wrapping_add(1);
                                undo_seq.set(next_seq);
                                if let Some((undo_game, undo_lg, act)) = undo_action.write().take() {
                                    match act {
                                        LedgerUndoAction::RemovedFlip(entry) => {
                                            flips_undo.restore_flip(*entry);
                                        }
                                        LedgerUndoAction::ResetTimer {
                                            hideout_secs,
                                            map_secs,
                                        } => {
                                            flips_undo.restore_scope_time(
                                                undo_game,
                                                Realm::Pc,
                                                &undo_lg,
                                                ScopeTimeLedger {
                                                    hideout_secs,
                                                    map_secs,
                                                },
                                            );
                                        }
                                    }
                                }
                            },
                            on_dismiss: move |()| {
                                if let Some(t) = undo_task.write().take() {
                                    t.cancel();
                                }
                                let next_seq = undo_seq.peek().wrapping_add(1);
                                undo_seq.set(next_seq);
                                undo_action.set(None);
                            },
                        }
                    }
                }

                // Anodized summary strip
                div { class: "well grid grid-cols-2 gap-3 px-4 py-3 sm:grid-cols-3 lg:grid-cols-6",
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Realized Net" }
                        SignedFigure {
                            value: summary.realized_net_div,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block",
                            Tip {
                                label: "Hideout Div/hr".to_owned(),
                                detail: format!(
                                    "Active Hideout: {} · Mapping: {} (AFK excluded via Client Log Watcher)",
                                    format_hold_duration(summary.hideout_secs),
                                    format_hold_duration(summary.map_secs),
                                ),
                            }
                        }
                        if let Some(dph) = summary.realized_div_per_hr {
                            SignedFigure { value: dph, unit: "div/hr".to_owned() }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Win Rate" }
                        if let Some(wr) = summary.win_rate {
                            span { class: "nums text-sm text-value",
                                "{summary.win_count}/{summary.closed_count} ({wr * 100.0:.0}%)"
                            }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Realized ROI" }
                        if let Some(roi) = summary.realized_roi {
                            SignedPercent { ratio: roi }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Open Capital" }
                        div { class: "flex items-baseline gap-1.5",
                            PriceFigure {
                                value: summary.open_cost_div,
                                unit: "div".to_owned(),
                            }
                            span { class: "nums text-xs text-muted", "({summary.open_count})" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Hideout / Map" }
                        span { class: "nums text-sm text-body",
                            "{format_hold_duration(summary.hideout_secs)} / {format_hold_duration(summary.map_secs)}"
                        }
                    }
                }

                // Opt-in live trade whisper shortcuts
                if !recent_whispers.is_empty() {
                    div { class: "well flex flex-wrap items-center gap-2 px-3 py-2",
                        span { class: "label-sc shrink-0", "Trade Whispers" }
                        for w in recent_whispers {
                            {
                                let dir_cls = match w.direction {
                                    TradeDirection::IncomingSale => "text-sell",
                                    TradeDirection::OutgoingBuy => "text-buy",
                                };
                                let w_log = w.clone();
                                let w_dismiss = w.clone();
                                let lg_w = league_name.clone();
                                rsx! {
                                    div {
                                        key: "{w.direction:?}-{w.player}-{w.item}-{w.quantity.to_bits()}-{w.price.to_bits()}-{w.unit}-{w.observed_at}",
                                        class: "inline-flex items-center gap-1.5 rounded-sm border border-line bg-raised px-2 py-1 text-xs",
                                        span { class: "font-medium {dir_cls}", "{w.direction.label()}" }
                                        span { class: "text-value max-w-[160px] truncate", "{w.item}" }
                                        span { class: "nums text-currency-text",
                                            "{format_amount(w.price)} {w.unit}"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-steel btn-sm",
                                            onclick: {
                                                let flips = flips_handle.clone();
                                                move |_| {
                                                    let draft = FlipDraft::from_whisper(&w_log, live_div);
                                                    match w_log.direction {
                                                        TradeDirection::OutgoingBuy => {
                                                            match flips.add_flip(
                                                                draft.into_input(game, Realm::Pc, lg_w.clone()),
                                                            ) {
                                                                Ok(id) => {
                                                                    action_err.set(None);
                                                                    flips.dismiss_whisper(&w_log);
                                                                    pane_mode.set(LedgerPaneMode::Entry(id));
                                                                }
                                                                Err(e) => action_err.set(Some(e)),
                                                            }
                                                        }
                                                        TradeDirection::IncomingSale => {
                                                            // Prefill NewFlipPane with the sale proceeds so the player
                                                            // enters actual cost basis before recording realized P&L.
                                                            action_err.set(None);
                                                            pane_mode.set(LedgerPaneMode::NewFlip {
                                                                draft: Some(Box::new(draft)),
                                                                source_whisper: Some(Box::new(w_log.clone())),
                                                            });
                                                        }
                                                    }
                                                }
                                            },
                                            "Log"
                                        }
                                        CloseButton {
                                            aria_label: "Dismiss whisper".to_owned(),
                                            title: Some("Dismiss".to_owned()),
                                            onclick: {
                                                let flips = flips_handle.clone();
                                                move |_| flips.dismiss_whisper(&w_dismiss)
                                            },
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                if active_tab() == LedgerTab::Strategies {
                    if summary.by_strategy.is_empty() {
                        EmptyState {
                            title: "No flips logged in this league yet".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-bronze",
                                onclick: move |_| pane_mode.set(LedgerPaneMode::NewFlip {
                                    draft: None,
                                    source_whisper: None,
                                }),
                                "Log Flip"
                            }
                        }
                    } else {
                        div { class: "board-card short-vp-board board-enter min-h-[200px] min-[1120px]:min-h-0 flex-1 overflow-auto",
                            table { class: "board",
                                thead {
                                    tr {
                                        th { class: "text-left", "Strategy" }
                                        th { class: "text-right", "Open" }
                                        th { class: "text-right", "Closed" }
                                        th { class: "text-right", "Win %" }
                                        th { class: "text-right", "Invested" }
                                        th { class: "text-right", "Net P&L" }
                                        th { class: "text-right", "ROI" }
                                        th { class: "board-detail text-right", "/ 10k g" }
                                    }
                                }
                                tbody {
                                    for row in &summary.by_strategy {
                                        {
                                            let strat = row.strategy;
                                            rsx! {
                                                tr {
                                                    key: "{strat.as_str()}",
                                                    tabindex: "0",
                                                    onclick: move |_| {
                                                        strategy_filter.set(Some(strat));
                                                        active_tab.set(LedgerTab::Flips);
                                                    },
                                                    onkeydown: move |ev| {
                                                        if matches!(ev.key(), Key::Enter)
                                                            || ev.key().to_string() == " "
                                                        {
                                                            ev.prevent_default();
                                                            strategy_filter.set(Some(strat));
                                                            active_tab.set(LedgerTab::Flips);
                                                        }
                                                    },
                                                    td { class: "text-sm text-value font-medium", "{strat.label()}" }
                                                    td { class: "nums text-right text-sm text-muted", "{row.open_count}" }
                                                    td { class: "nums text-right text-sm text-body", "{row.closed_count}" }
                                                    td { class: "nums text-right text-sm text-body",
                                                        if let Some(wr) = row.win_rate {
                                                            "{wr * 100.0:.0}%"
                                                        } else {
                                                            "—"
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        PriceFigure {
                                                            value: row.closed_cost_div,
                                                            unit: "div".to_owned(),
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        SignedFigure {
                                                            value: row.net_pnl_div,
                                                            unit: "div".to_owned(),
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        if let Some(roi) = row.roi_ratio {
                                                            SignedPercent { ratio: roi }
                                                        } else {
                                                            span { class: "nums text-xs text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "board-detail text-right",
                                                        if let Some(dpg) = row.div_per_10k_gold {
                                                            SignedFigure {
                                                                value: dpg,
                                                                unit: "div".to_owned(),
                                                            }
                                                        } else {
                                                            span { class: "nums text-xs text-faint", "—" }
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
                } else {
                    // Flips toolbar
                    div { class: "flex shrink-0 flex-wrap items-center gap-3",
                        BoardSearchInput {
                            id: "ledger-search".to_owned(),
                            value: search.draft_value(),
                            placeholder: "Filter items, strategies, notes…".to_owned(),
                            aria_label: "Search logged flips".to_owned(),
                            oninput: move |v| {
                                search.set(v);
                                vboard.reset();
                            },
                            onclear: move |()| {
                                search.clear();
                                vboard.reset();
                            },
                        }

                        div { class: "seg", role: "group", aria_label: "Flip status",
                            for st in FlipStatusFilter::ALL {
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (cur_status == st).to_string(),
                                    onclick: move |_| {
                                        status_filter.set(st);
                                        vboard.reset();
                                    },
                                    "{st.label()}"
                                }
                            }
                        }

                        if let Some(strat) = cur_strategy {
                            button {
                                r#type: "button",
                                class: "chip",
                                aria_pressed: "true",
                                onclick: move |_| {
                                    strategy_filter.set(None);
                                    vboard.reset();
                                },
                                span { "{strat.label()}" }
                                Glyph { kind: GlyphKind::Close, size: 11 }
                            }
                        }
                    }

                    if filtered.is_empty() {
                        EmptyState {
                            title: if scoped_entries.is_empty() {
                                "No flips logged yet".to_owned()
                            } else {
                                "No flips match current filters".to_owned()
                            },
                            note: None,
                            if scoped_entries.is_empty() {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze",
                                    onclick: move |_| pane_mode.set(LedgerPaneMode::NewFlip {
                                        draft: None,
                                        source_whisper: None,
                                    }),
                                    "Log Flip"
                                }
                            } else {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        search.clear();
                                        status_filter.set(FlipStatusFilter::All);
                                        strategy_filter.set(None);
                                        vboard.reset();
                                    },
                                    "Reset filters"
                                }
                            }
                        }
                    } else {
                        div {
                            class: "board-card short-vp-board board-enter min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (filtered.len() + 1).to_string(),
                                thead {
                                    tr {
                                        SortableColHead {
                                            label: "Item".to_owned(),
                                            align_right: false,
                                            active: cur_sort_col == FlipSortCol::Item,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (c, d) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    FlipSortCol::Item,
                                                    FlipSortCol::Item.default_dir(),
                                                );
                                                sort_col.set(c);
                                                sort_dir.set(d);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Strategy".to_owned(),
                                            align_right: false,
                                            active: cur_sort_col == FlipSortCol::Strategy,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (c, d) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    FlipSortCol::Strategy,
                                                    FlipSortCol::Strategy.default_dir(),
                                                );
                                                sort_col.set(c);
                                                sort_dir.set(d);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Cost".to_owned(),
                                            active: cur_sort_col == FlipSortCol::Cost,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (c, d) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    FlipSortCol::Cost,
                                                    FlipSortCol::Cost.default_dir(),
                                                );
                                                sort_col.set(c);
                                                sort_dir.set(d);
                                                vboard.reset();
                                            },
                                        }
                                        th { class: "text-right", "Exit" }
                                        SortableColHead {
                                            label: "Net P&L".to_owned(),
                                            active: cur_sort_col == FlipSortCol::Net,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (c, d) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    FlipSortCol::Net,
                                                    FlipSortCol::Net.default_dir(),
                                                );
                                                sort_col.set(c);
                                                sort_dir.set(d);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "ROI".to_owned(),
                                            active: cur_sort_col == FlipSortCol::Roi,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (c, d) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    FlipSortCol::Roi,
                                                    FlipSortCol::Roi.default_dir(),
                                                );
                                                sort_col.set(c);
                                                sort_dir.set(d);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Hold".to_owned(),
                                            active: cur_sort_col == FlipSortCol::Hold,
                                            sort_dir: cur_sort_dir,
                                            detail_col: true,
                                            onclick: move |()| {
                                                let (c, d) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    FlipSortCol::Hold,
                                                    FlipSortCol::Hold.default_dir(),
                                                );
                                                sort_col.set(c);
                                                sort_dir.set(d);
                                                vboard.reset();
                                            },
                                        }
                                    }
                                }
                                tbody {
                                    if vwin.top_spacer_px > 0 {
                                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                                    }
                                    for (offset, entry) in filtered[vwin.start..vwin.end].iter().copied().enumerate() {
                                        {
                                            let row_idx = vwin.start + offset;
                                            let total_len = filtered.len();
                                            let id = entry.id;
                                            let is_open_pane = pane_mode() == LedgerPaneMode::Entry(id);
                                            let hold = format_hold_duration(entry.hold_duration_secs(now_secs));
                                            rsx! {
                                                tr {
                                                    id: "ledger-row-{row_idx}",
                                                    key: "{id}",
                                                    tabindex: "0",
                                                    aria_rowindex: (row_idx + 2).to_string(),
                                                    aria_current: is_open_pane.then_some("true"),
                                                    "data-lit": is_open_pane.to_string(),
                                                    onclick: move |_| {
                                                        if *pane_mode.peek() == LedgerPaneMode::Entry(id) {
                                                            pane_mode.set(LedgerPaneMode::Closed);
                                                        } else {
                                                            pane_mode.set(LedgerPaneMode::Entry(id));
                                                        }
                                                    },
                                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                                        &ev,
                                                        row_idx,
                                                        total_len,
                                                        "ledger-row",
                                                    ) {
                                                        Some(BoardRowAction::Activate) => {
                                                            if *pane_mode.peek() == LedgerPaneMode::Entry(id) {
                                                                pane_mode.set(LedgerPaneMode::Closed);
                                                            } else {
                                                                pane_mode.set(LedgerPaneMode::Entry(id));
                                                            }
                                                        }
                                                        Some(BoardRowAction::Close) => pane_mode.set(LedgerPaneMode::Closed),
                                                        None => {}
                                                    },
                                                    td { class: "max-w-[280px]",
                                                        div { class: "flex items-center gap-2 min-w-0",
                                                            span { class: "truncate text-sm text-value",
                                                                "{entry.item}"
                                                            }
                                                            if (entry.quantity - 1.0).abs() > 1e-6 {
                                                                span { class: "nums text-xs text-muted shrink-0",
                                                                    "×{format_clean_amount(entry.quantity)}"
                                                                }
                                                            }
                                                            if entry.is_open() {
                                                                span { class: "tag shrink-0", "Open" }
                                                            }
                                                            if let Some(gold) = entry.gold_spent {
                                                                span { class: "nums text-xs text-faint shrink-0",
                                                                    "{format_int(gold)}g"
                                                                }
                                                            }
                                                        }
                                                    }
                                                    td { class: "text-xs text-muted",
                                                        "{entry.strategy.label()}"
                                                    }
                                                    td { class: "text-right",
                                                        PriceFigure {
                                                            value: entry.cost_basis,
                                                            unit: entry.unit.clone(),
                                                            class: "text-buy".to_owned(),
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        if let Some(exit) = entry.realized_exit() {
                                                            PriceFigure {
                                                                value: exit,
                                                                unit: entry.unit.clone(),
                                                                class: "text-sell".to_owned(),
                                                            }
                                                        } else {
                                                            span { class: "nums text-xs text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        if let Some(net) = entry.net_pnl_unit() {
                                                            SignedFigure {
                                                                value: net,
                                                                unit: entry.unit.clone(),
                                                            }
                                                        } else {
                                                            span { class: "nums text-xs text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        if let Some(roi) = entry.roi_ratio() {
                                                            SignedPercent { ratio: roi }
                                                        } else {
                                                            span { class: "nums text-xs text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "board-detail nums text-right text-xs text-muted",
                                                        "{hold}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if vwin.bottom_spacer_px > 0 {
                                        BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                    }
                                }
                            }
                        }
                    }
                }
                }
            }

            // Docked NewFlip or FlipDetail Pane (retained across parent-initiated closures)
            if !is_merchant_tab && let Some((pane, pane_phase)) = present_pane {
                match pane {
                    LedgerOpenPane::NewFlip {
                        draft,
                        source_whisper,
                    } => rsx! {
                        NewFlipPane {
                            game,
                            league: league_name.clone(),
                            live_div_rate: live_div,
                            initial_draft: draft.map(|d| *d),
                            phase: Some(pane_phase),
                            on_created: {
                                let flips = flips_handle.clone();
                                move |id| {
                                    if let Some(ref w) = source_whisper {
                                        flips.dismiss_whisper(w);
                                    }
                                    pane_mode.set(LedgerPaneMode::Entry(id));
                                }
                            },
                            on_close: move |()| pane_mode.set(LedgerPaneMode::Closed),
                        }
                    },
                    LedgerOpenPane::Entry(entry) => {
                        let lg_rm = league_name.clone();
                        rsx! {
                            FlipDetailPane {
                                entry: *entry,
                                live_div_rate: live_div,
                                phase: Some(pane_phase),
                                on_removed: move |removed| {
                                    pane_mode.set(LedgerPaneMode::Closed);
                                    if let Some(t) = undo_task.write().take() {
                                        t.cancel();
                                    }
                                    let seq = undo_seq.peek().wrapping_add(1);
                                    undo_seq.set(seq);
                                    undo_action.set(Some((
                                        game,
                                        lg_rm.clone(),
                                        LedgerUndoAction::RemovedFlip(Box::new(removed)),
                                    )));
                                    let task = spawn(async move {
                                        tokio::time::sleep(Duration::from_millis(DELETE_UNDO_TTL_MS)).await;
                                        if *undo_seq.peek() == seq {
                                            undo_action.set(None);
                                        }
                                    });
                                    undo_task.set(Some(task));
                                },
                                on_close: move |()| pane_mode.set(LedgerPaneMode::Closed),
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
    use avarum_core::flips::{FlipStatus, NewFlipInput};

    use super::*;

    #[test]
    fn filter_and_sort_flips_filters_by_status_strategy_and_search() {
        let mut store = avarum_core::flips::FlipsStore::default();
        let id1 = store
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::BestCrafts,
                    item: "Awakened Multistrike".to_owned(),
                    quantity: 1.0,
                    cost_basis: 10.0,
                    unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: None,
                    realized_exit: Some(14.0),
                    notes: String::new(),
                },
                1_000,
            )
            .unwrap();
        let id2 = store
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::Spreads,
                    item: "Divine Orb".to_owned(),
                    quantity: 5.0,
                    cost_basis: 700.0,
                    unit: "c".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: None,
                    realized_exit: None,
                    notes: "open order".to_owned(),
                },
                2_000,
            )
            .unwrap();
        assert_ne!(id1, id2);
        let entries = store.entries_for(Game::Poe1, Realm::Pc, "Covens");

        let open_only = filter_and_sort_flips(
            &entries,
            &FlipQuerySpec {
                status: FlipStatusFilter::Open,
                strategy: None,
                search: "",
                sort_col: FlipSortCol::Opened,
                sort_dir: SortDir::Desc,
                live_div_rate: Some(150.0),
                now_secs: 3_000,
            },
        );
        assert_eq!(open_only.len(), 1);
        assert!(matches!(open_only[0].status, FlipStatus::Open));

        let closed_only = filter_and_sort_flips(
            &entries,
            &FlipQuerySpec {
                status: FlipStatusFilter::Closed,
                strategy: Some(FlipStrategy::BestCrafts),
                search: "multi",
                sort_col: FlipSortCol::Net,
                sort_dir: SortDir::Desc,
                live_div_rate: Some(150.0),
                now_secs: 3_000,
            },
        );
        assert_eq!(closed_only.len(), 1);
        assert_eq!(closed_only[0].id, id1);

        // Cost sort normalizes Chaos vs Divine (10 div = 1500c > 700c = 4.67 div).
        let by_cost_desc = filter_and_sort_flips(
            &entries,
            &FlipQuerySpec {
                status: FlipStatusFilter::All,
                strategy: None,
                search: "",
                sort_col: FlipSortCol::Cost,
                sort_dir: SortDir::Desc,
                live_div_rate: Some(150.0),
                now_secs: 3_000,
            },
        );
        assert_eq!(by_cost_desc[0].id, id1);
        assert_eq!(by_cost_desc[1].id, id2);

        // Hold sort compares actual hold duration (id2 open 1000s > id1 closed immediately 0s).
        let by_hold_desc = filter_and_sort_flips(
            &entries,
            &FlipQuerySpec {
                status: FlipStatusFilter::All,
                strategy: None,
                search: "",
                sort_col: FlipSortCol::Hold,
                sort_dir: SortDir::Desc,
                live_div_rate: Some(150.0),
                now_secs: 3_000,
            },
        );
        assert_eq!(by_hold_desc[0].id, id2);
        assert_eq!(by_hold_desc[1].id, id1);
    }

    #[test]
    fn timer_reset_undo_message_formats_hideout_and_map_durations() {
        let msg = format_timer_reset_undo_message(3_660, 180);
        assert!(msg.starts_with("Reset session timers ("));
        assert!(msg.contains("hideout"));
        assert!(msg.contains("map"));
    }

    #[test]
    fn consecutive_timer_resets_accumulate_prior_session_time_for_same_scope() {
        let first = merge_timer_reset_undo(
            None,
            Game::Poe1,
            "Covens",
            ScopeTimeLedger {
                hideout_secs: 600,
                map_secs: 1_200,
            },
        );
        assert_eq!(
            first,
            LedgerUndoAction::ResetTimer {
                hideout_secs: 600,
                map_secs: 1_200,
            }
        );

        let existing_same = (Game::Poe1, "Covens".to_owned(), first);
        let second = merge_timer_reset_undo(
            Some(&existing_same),
            Game::Poe1,
            "Covens",
            ScopeTimeLedger {
                hideout_secs: 3,
                map_secs: 1,
            },
        );
        assert_eq!(
            second,
            LedgerUndoAction::ResetTimer {
                hideout_secs: 603,
                map_secs: 1_201,
            }
        );

        // A reset in a different league starts fresh instead of mixing scopes.
        let other_league = merge_timer_reset_undo(
            Some(&existing_same),
            Game::Poe1,
            "Standard",
            ScopeTimeLedger {
                hideout_secs: 15,
                map_secs: 30,
            },
        );
        assert_eq!(
            other_league,
            LedgerUndoAction::ResetTimer {
                hideout_secs: 15,
                map_secs: 30,
            }
        );
    }
}

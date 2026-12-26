//! Merchant Tab sales ledger, sell-through analytics, and stale-listing
//! repricer section mounted inside `ToolId::Ledger` (`Flips | Strategies | Merchant`).

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::flips::cmp_opt_f64_asc;
use avarum_core::item_parser::ParsedItem;
use avarum_core::merchant::{MerchantEntry, MerchantStatus, RepriceCue, evaluate_listing_repricer};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::format::{format_clean_amount, format_signed_percent};
use crate::merchant::{
    MerchantDraft, MerchantHandle, lookup_listing_floor_base, read_clipboard_merchant_draft,
};
use crate::trade_client::TradeClient;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardRowAction, BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, EmptyState, FigureSize,
    PriceFigure, SEARCH_DEBOUNCE_MS, SortDir, SortableColHead, Tip, cmp_str_ci, next_sort_state,
    use_debounced_query, use_presence_value, use_virtual_board,
};
use crate::views::ledger_pane::format_hold_duration;
use crate::views::merchant_pane::{ImportHistoryPane, MerchantDetailPane, NewMerchantPane};

const DELETE_UNDO_TTL_MS: u64 = 8_000;
const STALE_PRESETS_HOURS: [u64; 4] = [12, 24, 48, 72];

#[derive(Clone)]
enum MerchantOpenPane {
    NewListing(Option<Box<MerchantDraft>>),
    Import,
    Entry(Box<MerchantEntry>, RepriceCue),
}

/// Sub-view inside the `Merchant` tab (`Listings` table vs `Analytics` breakdown).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MerchantSubView {
    /// Active listings, stale/over-floor cues, and completed sales log.
    #[default]
    Listings,
    /// Daily realized earnings, category sell-through, and craft-tag attribution.
    Analytics,
}

/// Status filter for the Merchant listings table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MerchantFilter {
    /// Show all listings (listed, sold, pulled).
    #[default]
    All,
    /// Currently listed for sale.
    Listed,
    /// Active listings flagged stale or priced above market floor.
    Reprice,
    /// Completed sales.
    Sold,
}

impl MerchantFilter {
    const ALL: [Self; 4] = [Self::All, Self::Listed, Self::Reprice, Self::Sold];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Listed => "Listed",
            Self::Reprice => "Reprice",
            Self::Sold => "Sold",
        }
    }
}

/// Sortable columns for the Merchant listings table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MerchantSortCol {
    /// Item display name.
    Item,
    /// Category / craft tag.
    Category,
    /// Asking price normalized in Divine Orbs.
    Ask,
    /// Over-floor relative drift percentage.
    Drift,
    /// Realized sale price normalized in Divine Orbs.
    Sold,
    /// Listing age or time-to-sell duration.
    Age,
    /// Most recently listed (default initial order).
    #[default]
    ListedAt,
}

impl MerchantSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item | Self::Category => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Filter, sort, and reference clock parameters for [`filter_and_sort_merchant`].
#[derive(Debug, Clone, Copy)]
pub struct MerchantQuerySpec<'a> {
    /// Status filter (`All`, `Listed`, `Reprice`, `Sold`).
    pub filter: MerchantFilter,
    /// Case-insensitive search query.
    pub search: &'a str,
    /// Active sort column.
    pub sort_col: MerchantSortCol,
    /// Active sort direction.
    pub sort_dir: SortDir,
    /// Optional live Divine conversion rate.
    pub live_div_rate: Option<f64>,
    /// Current Unix timestamp in seconds.
    pub now_secs: i64,
}

/// Filters and sorts [`MerchantEntry`] rows using live repricing cues.
#[must_use]
pub fn filter_and_sort_merchant<'a>(
    entries: &[&'a MerchantEntry],
    cues: &HashMap<u64, RepriceCue>,
    spec: &MerchantQuerySpec<'_>,
) -> Vec<&'a MerchantEntry> {
    let needle = spec.search.trim().to_ascii_lowercase();
    let mut out: Vec<&'a MerchantEntry> = entries
        .iter()
        .copied()
        .filter(|e| match spec.filter {
            MerchantFilter::All => true,
            MerchantFilter::Listed => e.is_listed(),
            MerchantFilter::Reprice => cues.get(&e.id).is_some_and(|c| c.needs_reprice),
            MerchantFilter::Sold => e.is_sold(),
        })
        .filter(|e| {
            needle.is_empty()
                || e.item_name.to_ascii_lowercase().contains(&needle)
                || e.base_type.to_ascii_lowercase().contains(&needle)
                || e.category.label().to_ascii_lowercase().contains(&needle)
                || e.craft_tag.to_ascii_lowercase().contains(&needle)
                || e.tab_name.to_ascii_lowercase().contains(&needle)
                || e.notes.to_ascii_lowercase().contains(&needle)
        })
        .collect();

    out.sort_by(|a, b| {
        let ord = match spec.sort_col {
            MerchantSortCol::Item => cmp_str_ci(&a.item_name, &b.item_name, spec.sort_dir),
            MerchantSortCol::Category => {
                cmp_str_ci(a.category.label(), b.category.label(), spec.sort_dir)
            }
            MerchantSortCol::Ask => {
                let da = a.listed_div(spec.live_div_rate);
                let db = b.listed_div(spec.live_div_rate);
                match spec.sort_dir {
                    SortDir::Asc => cmp_opt_f64_asc(da, db),
                    SortDir::Desc => cmp_opt_f64_asc(db, da),
                }
            }
            MerchantSortCol::Drift => {
                let da = cues.get(&a.id).and_then(|c| c.drift_pct);
                let db = cues.get(&b.id).and_then(|c| c.drift_pct);
                match spec.sort_dir {
                    SortDir::Asc => cmp_opt_f64_asc(da, db),
                    SortDir::Desc => cmp_opt_f64_asc(db, da),
                }
            }
            MerchantSortCol::Sold => {
                let sa = a.sold_div(spec.live_div_rate);
                let sb = b.sold_div(spec.live_div_rate);
                match spec.sort_dir {
                    SortDir::Asc => cmp_opt_f64_asc(sa, sb),
                    SortDir::Desc => cmp_opt_f64_asc(sb, sa),
                }
            }
            MerchantSortCol::Age => spec
                .sort_dir
                .apply(a.age_secs(spec.now_secs).cmp(&b.age_secs(spec.now_secs))),
            MerchantSortCol::ListedAt => spec.sort_dir.apply(a.listed_at.cmp(&b.listed_at)),
        };
        ord.then_with(|| b.listed_at.cmp(&a.listed_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

#[derive(Debug, Clone, PartialEq)]
enum MerchantPaneMode {
    Closed,
    NewListing(Option<Box<MerchantDraft>>),
    Entry(u64),
    Import,
}

/// Merchant Tab workspace rendered inside `ToolId::Ledger` when `LedgerTab::Merchant` is active.
#[component]
pub fn MerchantSection(
    game: Game,
    league: String,
    trade_client: Option<TradeClient>,
    close_detail_seq: u64,
    on_recheck_item: EventHandler<ParsedItem>,
    header_tabs: Element,
) -> Element {
    let merchant = use_context::<MerchantHandle>();
    let mut sub_view = use_signal(|| MerchantSubView::Listings);
    let mut filter = use_signal(|| MerchantFilter::All);
    let mut search = use_debounced_query(String::new, SEARCH_DEBOUNCE_MS);
    let mut sort_col = use_signal(|| MerchantSortCol::ListedAt);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut pane_mode = use_signal(|| MerchantPaneMode::Closed);
    let mut confirm_reset = use_signal(|| false);
    let mut action_err = use_signal(|| Option::<String>::None);
    let mut undo_entry = use_signal(|| Option::<(Game, String, MerchantEntry)>::None);
    let mut undo_task = use_signal(|| Option::<Task>::None);
    let mut last_close_seq = use_signal(|| close_detail_seq);
    let vboard = use_virtual_board("ledger-merchant-board");

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close_seq.peek() != seq {
            last_close_seq.set(seq);
            pane_mode.set(MerchantPaneMode::Closed);
        }
    }));

    let load_err = merchant.load_error.read().clone();
    let has_load_err = load_err.is_some();
    let save_err = merchant.save_error.read().clone();
    let live_div = merchant.live_div_rate(game, &league);
    let price_index_guard = merchant.price_index.read();
    let lookup_ref = price_index_guard.as_ref().map(|c| c.0.as_ref());
    let store_guard = merchant.store.read();
    let stale_hours = store_guard.stale_threshold_hours;
    let floor_drift_pct = store_guard.floor_drift_pct;
    let scoped_entries = store_guard.entries_for(game, Realm::Pc, &league);
    let now_secs = Utc::now().timestamp();

    let mut cues: HashMap<u64, RepriceCue> = HashMap::with_capacity(scoped_entries.len());
    for entry in &scoped_entries {
        let floor_base = lookup_listing_floor_base(entry, lookup_ref);
        let cue = evaluate_listing_repricer(
            entry,
            now_secs,
            stale_hours,
            floor_base,
            floor_drift_pct,
            live_div,
        );
        cues.insert(entry.id, cue);
    }

    let summary = store_guard.summarize(game, Realm::Pc, &league, live_div, now_secs, &cues);
    let cur_search = search.committed_value();
    let cur_filter = filter();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();

    let filtered = filter_and_sort_merchant(
        &scoped_entries,
        &cues,
        &MerchantQuerySpec {
            filter: cur_filter,
            search: &cur_search,
            sort_col: cur_sort_col,
            sort_dir: cur_sort_dir,
            live_div_rate: live_div,
            now_secs,
        },
    );
    let vwin = vboard.window(filtered.len());

    let open_pane = match pane_mode() {
        MerchantPaneMode::NewListing(draft) => Some(MerchantOpenPane::NewListing(draft)),
        MerchantPaneMode::Import => Some(MerchantOpenPane::Import),
        MerchantPaneMode::Entry(id) => scoped_entries
            .iter()
            .copied()
            .find(|e| e.id == id)
            .cloned()
            .map(|entry| {
                let cue = cues.get(&entry.id).copied().unwrap_or_default();
                MerchantOpenPane::Entry(Box::new(entry), cue)
            }),
        MerchantPaneMode::Closed => None,
    };
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let present_undo = use_presence_value(
        undo_entry()
            .filter(|(g, lg, _)| *g == game && *lg == league)
            .map(|(_, _, e)| e),
        DEFAULT_EXIT_MS,
    );

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    {header_tabs}
                    div { class: "flex flex-wrap items-center gap-2",
                        button {
                            r#type: "button",
                            class: "btn-steel btn-sm",
                            title: "Read copied PoE item (Ctrl+C) and capture its permanent snapshot + ~b/o price",
                            onclick: move |_| match read_clipboard_merchant_draft(game) {
                                Ok(draft) => {
                                    action_err.set(None);
                                    pane_mode.set(MerchantPaneMode::NewListing(Some(Box::new(draft))));
                                }
                                Err(e) => action_err.set(Some(e)),
                            },
                            Glyph { kind: GlyphKind::Paste, size: 13 }
                            span { "Paste Item" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| pane_mode.set(MerchantPaneMode::Import),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Sync / Import" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            onclick: move |_| pane_mode.set(MerchantPaneMode::NewListing(None)),
                            Glyph { kind: GlyphKind::Ledger, size: 13 }
                            span { "Log Listing" }
                        }
                    }
                }

                // Error banners
                if let Some(err) = load_err {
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
                                onclick: {
                                    let mh = merchant.clone();
                                    move |_| {
                                        confirm_reset.set(false);
                                        mh.retry_load();
                                    }
                                },
                                "Retry"
                            }
                            if confirm_reset() {
                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm text-danger-text",
                                    onclick: {
                                        let mh = merchant.clone();
                                        move |_| {
                                            confirm_reset.set(false);
                                            mh.reset_corrupt_store();
                                        }
                                    },
                                    "Confirm Reset"
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| confirm_reset.set(false),
                                    "Cancel"
                                }
                            } else {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm text-danger-text",
                                    onclick: move |_| confirm_reset.set(true),
                                    "Reset File"
                                }
                            }
                        }
                    }
                }
                if let Some(err) = save_err {
                    div {
                        class: "flex items-center gap-1.5 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                        role: "alert",
                        Glyph { kind: GlyphKind::Warn, size: 13 }
                        span { "{err}" }
                    }
                }
                if let Some(err) = action_err() {
                    div {
                        class: "flex items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                        role: "alert",
                        div { class: "inline-flex items-center gap-1.5",
                            Glyph { kind: GlyphKind::Warn, size: 13 }
                            span { "{err}" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-close-quiet",
                            aria_label: "Dismiss error",
                            onclick: move |_| action_err.set(None),
                            Glyph { kind: GlyphKind::Close, size: 11 }
                        }
                    }
                }

                // Undo delete bar
                if let Some((deleted, undo_phase)) = present_undo {
                    {
                        let undo_exiting = undo_phase.is_exiting();
                        let mh = merchant.clone();
                        let restored = deleted.clone();
                        rsx! {
                            div {
                                class: "banner-slot shrink-0",
                                style: "--banner-gap: 1rem;",
                                "data-state": undo_phase.data_state(),
                                aria_hidden: if undo_exiting { Some("true") } else { None },
                                div { class: "banner-slot-inner",
                                    div {
                                        role: if undo_exiting { None } else { Some("status") },
                                        class: "banner-reveal well flex items-center justify-between gap-3 px-3 py-2 text-xs",
                                        span { class: "text-body", "Removed {deleted.item_name}" }
                                        div { class: "flex items-center gap-2",
                                            button {
                                                r#type: "button",
                                                disabled: undo_exiting,
                                                class: "btn-steel btn-sm",
                                                onclick: move |_| {
                                                    if undo_exiting {
                                                        return;
                                                    }
                                                    if let Some(t) = undo_task.write().take() {
                                                        t.cancel();
                                                    }
                                                    mh.restore_entry(restored.clone());
                                                    undo_entry.set(None);
                                                },
                                                "Undo"
                                            }
                                            button {
                                                r#type: "button",
                                                disabled: undo_exiting,
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| {
                                                    if undo_exiting {
                                                        return;
                                                    }
                                                    if let Some(t) = undo_task.write().take() {
                                                        t.cancel();
                                                    }
                                                    undo_entry.set(None);
                                                },
                                                "Dismiss"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Summary strip (Total Revenue at Glance size)
                div { class: "well grid grid-cols-2 gap-3 px-4 py-3 sm:grid-cols-3 lg:grid-cols-6",
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Merchant Revenue" }
                        PriceFigure {
                            value: summary.total_revenue_div,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Sell-Through" }
                        if let Some(st) = summary.sell_through_rate {
                            span { class: "nums text-sm text-value",
                                "{summary.sold_count} sold ({st * 100.0:.0}%)"
                            }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Median TTS" }
                        if let Some(tts) = summary.median_tts_secs {
                            span { class: "nums text-sm text-body", "{format_hold_duration(tts)}" }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Listed Ask" }
                        div { class: "flex items-baseline gap-1.5",
                            PriceFigure {
                                value: summary.listed_value_div,
                                unit: "div".to_owned(),
                            }
                            span { class: "nums text-xs text-muted", "({summary.listed_count})" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block",
                            Tip {
                                label: "Needs Reprice".to_owned(),
                                detail: format!(
                                    "Stale (>= {stale_hours}h): {} · Above live floor (+{:.0}%): {}",
                                    summary.stale_count,
                                    floor_drift_pct * 100.0,
                                    summary.above_floor_count
                                ),
                            }
                        }
                        if summary.needs_reprice_count > 0 {
                            button {
                                r#type: "button",
                                class: "inline-flex items-center gap-1 nums text-sm font-medium text-warn hover:underline",
                                onclick: move |_| {
                                    sub_view.set(MerchantSubView::Listings);
                                    filter.set(MerchantFilter::Reprice);
                                    vboard.reset();
                                },
                                Glyph { kind: GlyphKind::Warn, size: 12 }
                                span { "{summary.needs_reprice_count}" }
                            }
                        } else {
                            span { class: "nums text-sm text-faint", "0" }
                        }
                    }
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Velocity" }
                        if let Some(spd) = summary.sales_per_day {
                            span { class: "nums text-sm text-body", "{spd:.1}/day" }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                }

                // Toolbar
                div { class: "flex shrink-0 flex-wrap items-center justify-between gap-3",
                    div { class: "flex flex-wrap items-center gap-3",
                        div { class: "seg", role: "group", aria_label: "Merchant section",
                            button {
                                r#type: "button",
                                class: "seg-btn",
                                aria_pressed: (sub_view() == MerchantSubView::Listings).to_string(),
                                onclick: move |_| sub_view.set(MerchantSubView::Listings),
                                "Listings"
                            }
                            button {
                                r#type: "button",
                                class: "seg-btn",
                                aria_pressed: (sub_view() == MerchantSubView::Analytics).to_string(),
                                onclick: move |_| sub_view.set(MerchantSubView::Analytics),
                                "Analytics"
                            }
                        }

                        if sub_view() == MerchantSubView::Listings {
                            BoardSearchInput {
                                id: "merchant-search".to_owned(),
                                value: search.draft_value(),
                                placeholder: "Filter items, categories, tags, tabs…".to_owned(),
                                aria_label: "Search merchant listings".to_owned(),
                                oninput: move |v| {
                                    search.set(v);
                                    vboard.reset();
                                },
                                onclear: move |()| {
                                    search.clear();
                                    vboard.reset();
                                },
                            }

                            div { class: "seg", role: "group", aria_label: "Listing status",
                                for f in MerchantFilter::ALL {
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (cur_filter == f).to_string(),
                                        onclick: move |_| {
                                            filter.set(f);
                                            vboard.reset();
                                        },
                                        "{f.label()}"
                                    }
                                }
                            }
                        }
                    }

                    // Stale threshold selector
                    div { class: "flex items-center gap-2",
                        span { class: "label-sc", "Stale >" }
                        div { class: "seg", role: "group", aria_label: "Stale listing threshold",
                            for hrs in STALE_PRESETS_HOURS {
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    disabled: has_load_err,
                                    aria_pressed: (stale_hours == hrs).to_string(),
                                    onclick: {
                                        let mh = merchant.clone();
                                        move |_| mh.set_stale_threshold_hours(hrs)
                                    },
                                    "{hrs}h"
                                }
                            }
                        }
                    }
                }

                if sub_view() == MerchantSubView::Analytics {
                    if scoped_entries.is_empty() {
                        EmptyState {
                            title: "No merchant listings recorded in this league yet".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-bronze",
                                onclick: move |_| pane_mode.set(MerchantPaneMode::NewListing(None)),
                                "Log Listing"
                            }
                        }
                    } else {
                        div { class: "min-h-0 flex-1 overflow-auto space-y-4",
                            // Realized Earnings Over Time (UTC days)
                            if !summary.earnings_by_day.is_empty() {
                                div { class: "board-card",
                                    table { class: "board",
                                        thead {
                                            tr {
                                                th { class: "text-left", "UTC Day" }
                                                th { class: "text-right", "Sales" }
                                                th { class: "text-right", "Revenue" }
                                            }
                                        }
                                        tbody {
                                            for pt in summary.earnings_by_day.iter().rev() {
                                                tr { key: "{pt.day_label}",
                                                    td { class: "nums text-sm text-body", "{pt.day_label}" }
                                                    td { class: "nums text-right text-sm text-muted", "{pt.sold_count}" }
                                                    td { class: "text-right",
                                                        PriceFigure {
                                                            value: pt.revenue_div,
                                                            unit: "div".to_owned(),
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // Category Sell-Through Breakdown
                            div { class: "board-card",
                                table { class: "board",
                                    thead {
                                        tr {
                                            th { class: "text-left", "Category" }
                                            th { class: "text-right", "Listed" }
                                            th { class: "text-right", "Sold" }
                                            th { class: "text-right", "Sell-Through" }
                                            th { class: "text-right", "Revenue" }
                                            th { class: "board-detail text-right", "Median TTS" }
                                        }
                                    }
                                    tbody {
                                        for row in &summary.by_category {
                                            tr { key: "cat-{row.label}",
                                                td { class: "text-sm font-medium text-value", "{row.label}" }
                                                td { class: "nums text-right text-sm text-muted", "{row.listed_count}" }
                                                td { class: "nums text-right text-sm text-body", "{row.sold_count}" }
                                                td { class: "nums text-right text-sm text-body",
                                                    if let Some(st) = row.sell_through {
                                                        "{st * 100.0:.0}%"
                                                    } else {
                                                        "—"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure {
                                                        value: row.revenue_div,
                                                        unit: "div".to_owned(),
                                                    }
                                                }
                                                td { class: "board-detail nums text-right text-xs text-muted",
                                                    if let Some(tts) = row.median_tts_secs {
                                                        "{format_hold_duration(tts)}"
                                                    } else {
                                                        "—"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // Craft Tag Breakdown (when user has tagged crafted projects)
                            if !summary.by_craft_tag.is_empty() {
                                div { class: "board-card",
                                    table { class: "board",
                                        thead {
                                            tr {
                                                th { class: "text-left", "Craft / Source Tag" }
                                                th { class: "text-right", "Listed" }
                                                th { class: "text-right", "Sold" }
                                                th { class: "text-right", "Sell-Through" }
                                                th { class: "text-right", "Revenue" }
                                                th { class: "board-detail text-right", "Median TTS" }
                                            }
                                        }
                                        tbody {
                                            for row in &summary.by_craft_tag {
                                                tr { key: "tag-{row.label}",
                                                    td { class: "text-sm font-medium text-value", "{row.label}" }
                                                    td { class: "nums text-right text-sm text-muted", "{row.listed_count}" }
                                                    td { class: "nums text-right text-sm text-body", "{row.sold_count}" }
                                                    td { class: "nums text-right text-sm text-body",
                                                        if let Some(st) = row.sell_through {
                                                            "{st * 100.0:.0}%"
                                                        } else {
                                                            "—"
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        PriceFigure {
                                                            value: row.revenue_div,
                                                            unit: "div".to_owned(),
                                                        }
                                                    }
                                                    td { class: "board-detail nums text-right text-xs text-muted",
                                                        if let Some(tts) = row.median_tts_secs {
                                                            "{format_hold_duration(tts)}"
                                                        } else {
                                                            "—"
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
                } else if filtered.is_empty() {
                    EmptyState {
                        title: if scoped_entries.is_empty() {
                            "No merchant listings tracked yet".to_owned()
                        } else {
                            "No merchant listings match current filters".to_owned()
                        },
                        note: None,
                        if scoped_entries.is_empty() {
                            div { class: "flex items-center gap-2",
                                button {
                                    r#type: "button",
                                    class: "btn-bronze",
                                    onclick: move |_| pane_mode.set(MerchantPaneMode::NewListing(None)),
                                    "Log Listing"
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-steel",
                                    onclick: move |_| pane_mode.set(MerchantPaneMode::Import),
                                    "Sync / Import"
                                }
                            }
                        } else {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    search.clear();
                                    filter.set(MerchantFilter::All);
                                    vboard.reset();
                                },
                                "Reset filters"
                            }
                        }
                    }
                } else {
                    div {
                        class: "board-card board-enter min-h-0 flex-1",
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
                                        active: cur_sort_col == MerchantSortCol::Item,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (c, d) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                MerchantSortCol::Item,
                                                MerchantSortCol::Item.default_dir(),
                                            );
                                            sort_col.set(c);
                                            sort_dir.set(d);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Category".to_owned(),
                                        align_right: false,
                                        active: cur_sort_col == MerchantSortCol::Category,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (c, d) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                MerchantSortCol::Category,
                                                MerchantSortCol::Category.default_dir(),
                                            );
                                            sort_col.set(c);
                                            sort_dir.set(d);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Ask".to_owned(),
                                        active: cur_sort_col == MerchantSortCol::Ask,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (c, d) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                MerchantSortCol::Ask,
                                                MerchantSortCol::Ask.default_dir(),
                                            );
                                            sort_col.set(c);
                                            sort_dir.set(d);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "vs Floor".to_owned(),
                                        active: cur_sort_col == MerchantSortCol::Drift,
                                        sort_dir: cur_sort_dir,
                                        detail_col: true,
                                        onclick: move |()| {
                                            let (c, d) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                MerchantSortCol::Drift,
                                                MerchantSortCol::Drift.default_dir(),
                                            );
                                            sort_col.set(c);
                                            sort_dir.set(d);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Sold".to_owned(),
                                        active: cur_sort_col == MerchantSortCol::Sold,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (c, d) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                MerchantSortCol::Sold,
                                                MerchantSortCol::Sold.default_dir(),
                                            );
                                            sort_col.set(c);
                                            sort_dir.set(d);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Age / TTS".to_owned(),
                                        active: cur_sort_col == MerchantSortCol::Age,
                                        sort_dir: cur_sort_dir,
                                        detail_col: true,
                                        onclick: move |()| {
                                            let (c, d) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                MerchantSortCol::Age,
                                                MerchantSortCol::Age.default_dir(),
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
                                        let is_open_pane = pane_mode() == MerchantPaneMode::Entry(id);
                                        let cue = cues.get(&id).copied().unwrap_or_default();
                                        let age_str = format_hold_duration(entry.age_secs(now_secs));
                                        let cat_display = if entry.craft_tag.is_empty() {
                                            entry.category.label().to_owned()
                                        } else {
                                            format!("{} · {}", entry.category.label(), entry.craft_tag)
                                        };
                                        rsx! {
                                            tr {
                                                id: "merchant-row-{row_idx}",
                                                key: "{id}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open_pane.then_some("true"),
                                                "data-lit": is_open_pane.to_string(),
                                                onclick: move |_| {
                                                    if *pane_mode.peek() == MerchantPaneMode::Entry(id) {
                                                        pane_mode.set(MerchantPaneMode::Closed);
                                                    } else {
                                                        pane_mode.set(MerchantPaneMode::Entry(id));
                                                    }
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "merchant-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        if *pane_mode.peek() == MerchantPaneMode::Entry(id) {
                                                            pane_mode.set(MerchantPaneMode::Closed);
                                                        } else {
                                                            pane_mode.set(MerchantPaneMode::Entry(id));
                                                        }
                                                    }
                                                    Some(BoardRowAction::Close) => pane_mode.set(MerchantPaneMode::Closed),
                                                    None => {}
                                                },
                                                td { class: "max-w-[300px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        span { class: "truncate text-sm text-value",
                                                            "{entry.item_name}"
                                                        }
                                                        if (entry.quantity - 1.0).abs() > 1e-6 {
                                                            span { class: "nums text-xs text-muted shrink-0",
                                                                "×{format_clean_amount(entry.quantity)}"
                                                            }
                                                        }
                                                        if cue.is_stale {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                                                "Stale"
                                                            }
                                                        } else if cue.is_above_floor {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Reprice"
                                                            }
                                                        } else if matches!(entry.status, MerchantStatus::Pulled { .. }) {
                                                            span { class: "tag shrink-0", "Pulled" }
                                                        }
                                                    }
                                                }
                                                td { class: "text-xs text-muted max-w-[160px] truncate",
                                                    "{cat_display}"
                                                }
                                                td { class: "text-right",
                                                    PriceFigure {
                                                        value: entry.listed_price,
                                                        unit: entry.listed_unit.clone(),
                                                    }
                                                }
                                                td { class: "board-detail text-right",
                                                    if let Some(drift) = cue.drift_pct {
                                                        span {
                                                            class: if cue.is_above_floor {
                                                                "nums text-xs font-medium text-warn"
                                                            } else {
                                                                "nums text-xs text-muted"
                                                            },
                                                            "{format_signed_percent(drift)}"
                                                        }
                                                    } else {
                                                        span { class: "nums text-xs text-faint", "—" }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    match &entry.status {
                                                        MerchantStatus::Sold { sold_price, sold_unit, .. } => rsx! {
                                                            PriceFigure {
                                                                value: *sold_price,
                                                                unit: sold_unit.clone(),
                                                                class: "text-profit".to_owned(),
                                                            }
                                                        },
                                                        MerchantStatus::Listed => rsx! {
                                                            span { class: "nums text-xs text-faint", "Listed" }
                                                        },
                                                        MerchantStatus::Pulled { .. } => rsx! {
                                                            span { class: "nums text-xs text-faint", "Pulled" }
                                                        },
                                                    }
                                                }
                                                td { class: "board-detail nums text-right text-xs text-muted",
                                                    "{age_str}"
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

            // Docked NewListing / Detail / Import Pane (retained across parent-initiated closures)
            if let Some((pane, pane_phase)) = present_pane {
                match pane {
                    MerchantOpenPane::NewListing(draft) => rsx! {
                        NewMerchantPane {
                            game,
                            league: league.clone(),
                            live_div_rate: live_div,
                            initial_draft: draft.map(|d| *d),
                            phase: Some(pane_phase),
                            on_created: move |id| pane_mode.set(MerchantPaneMode::Entry(id)),
                            on_close: move |()| pane_mode.set(MerchantPaneMode::Closed),
                        }
                    },
                    MerchantOpenPane::Import => rsx! {
                        ImportHistoryPane {
                            game,
                            league: league.clone(),
                            live_div_rate: live_div,
                            trade_client: trade_client.clone(),
                            phase: Some(pane_phase),
                            on_close: move |()| pane_mode.set(MerchantPaneMode::Closed),
                        }
                    },
                    MerchantOpenPane::Entry(entry, cue) => {
                        let lg_rm = league.clone();
                        rsx! {
                            MerchantDetailPane {
                                entry: *entry,
                                cue,
                                live_div_rate: live_div,
                                phase: Some(pane_phase),
                                on_recheck_item,
                                on_removed: move |removed| {
                                    pane_mode.set(MerchantPaneMode::Closed);
                                    if let Some(t) = undo_task.write().take() {
                                        t.cancel();
                                    }
                                    undo_entry.set(Some((game, lg_rm.clone(), removed)));
                                    let task = spawn(async move {
                                        tokio::time::sleep(Duration::from_millis(DELETE_UNDO_TTL_MS)).await;
                                        undo_entry.set(None);
                                    });
                                    undo_task.set(Some(task));
                                },
                                on_close: move |()| pane_mode.set(MerchantPaneMode::Closed),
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
    use avarum_core::merchant::{MerchantCategory, MerchantStore, NewMerchantInput};

    use super::*;

    #[test]
    fn filter_and_sort_merchant_filters_reprice_and_sorts_by_drift_and_age() {
        let mut store = MerchantStore::default();
        let id1 = store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Ashes of the Stars".to_owned(),
                    base_type: "Onyx Amulet".to_owned(),
                    category: MerchantCategory::Unique,
                    craft_tag: String::new(),
                    quantity: 1.0,
                    listed_price: 20.0,
                    listed_unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    listed_at: Some(1_700_000_000),
                    tab_name: "Sales".to_owned(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_000_000,
            )
            .unwrap();
        let id2 = store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Nimis".to_owned(),
                    base_type: "Topaz Ring".to_owned(),
                    category: MerchantCategory::Unique,
                    craft_tag: String::new(),
                    quantity: 1.0,
                    listed_price: 45.0,
                    listed_unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    listed_at: Some(1_700_095_000),
                    tab_name: "Sales".to_owned(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_095_000,
            )
            .unwrap();

        let now = 1_700_100_000;
        let entries = store.entries_for(Game::Poe1, Realm::Pc, "Covens");
        let mut cues = HashMap::new();
        for e in &entries {
            cues.insert(
                e.id,
                evaluate_listing_repricer(e, now, 24, None, 0.15, Some(150.0)),
            );
        }

        let reprice_only = filter_and_sort_merchant(
            &entries,
            &cues,
            &MerchantQuerySpec {
                filter: MerchantFilter::Reprice,
                search: "",
                sort_col: MerchantSortCol::Age,
                sort_dir: SortDir::Desc,
                live_div_rate: Some(150.0),
                now_secs: now,
            },
        );
        assert_eq!(reprice_only.len(), 1);
        assert_eq!(reprice_only[0].id, id1);

        let by_ask_desc = filter_and_sort_merchant(
            &entries,
            &cues,
            &MerchantQuerySpec {
                filter: MerchantFilter::All,
                search: "",
                sort_col: MerchantSortCol::Ask,
                sort_dir: SortDir::Desc,
                live_div_rate: Some(150.0),
                now_secs: now,
            },
        );
        assert_eq!(by_ask_desc[0].id, id2);
        assert_eq!(by_ask_desc[1].id, id1);
    }
}

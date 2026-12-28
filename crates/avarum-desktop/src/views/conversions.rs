//! PoE 1 Conversions & Harvest board and PoE 2 Reforge board views.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::conversions::{
    ConversionRow, ConversionsBoard, POE2_UNIQUE_REFORGE_OVERVIEWS, ReforgeBoard, RerollRow,
    UniqueReforgeRow,
};
use avarum_core::instill_anoint::{AnointCostRow, WaystoneEmotionRow};
use avarum_core::pricing::{DivineWorth, PricingCurrency};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_divine_equiv, format_freshness, format_int, format_probability,
    format_signed, format_signed_percent, venue_label,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::faustus_ratio::{FaustusRatioSection, conversion_ratios, reroll_ratios};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::primitives::{
    AlternateLeagueButton, BOARD_TALL_ROW_HEIGHT_PX, BoardErrorState, BoardRefreshErrorBanner,
    BoardRowAction, BoardSearchInput, BoardSpacerRow, BudgetErrorStrip, BudgetWell,
    DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize, FreshnessNote, ItemIcon, ItemLabel,
    LeagueUnavailableState, PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS, SignedFigure,
    SignedPercent, SkeletonBoard, SortDir, SortableColHead, SwitchToggle, Tip, VirtualBoard,
    VirtualWindow, WindowStat, cmp_f64, cmp_opt_u64, cmp_str_ci, handle_board_row_keydown,
    market_jargon_tip, next_sort_state, use_budget_state, use_debounced_query, use_presence_value,
    use_virtual_board, use_virtual_board_with_row_height,
};
use crate::ui::tablist::{GroupedTabSelector, SegmentedTablist, TabGroup, TabItem};
use crate::views::instill_anoint::{
    AnointCostTable, AnointDetailPane, AnointSortCol, InstillAnointSubMode,
    WaystoneEmotionDetailPane, WaystoneInstillTable, WaystoneSortCol, filter_and_sort_anoints,
    filter_and_sort_waystone_emotions,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DetSortCol {
    Conversion,
    Cost,
    Value,
    Margin,
    #[default]
    Pass,
    Profit,
}

impl DetSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Conversion => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum RerollSortCol {
    Name,
    Cost,
    Ev,
    Margin,
    PayChance,
    #[default]
    Profit,
}

impl RerollSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Name => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum UniqueReforgeSortCol {
    Unique,
    Floor,
    ReforgeCost,
    SavedPct,
    Listings,
    #[default]
    VsDivine,
}

impl UniqueReforgeSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Unique => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct DisplayCurrency {
    scale: f64,
    unit: &'static str,
    divine_worth: Option<DivineWorth>,
}

impl DisplayCurrency {
    fn from_divine_worth(dw: Option<DivineWorth>) -> Self {
        if let Some(d) = dw
            && d.rate.is_finite()
            && d.rate > 0.0
            && d.currency != PricingCurrency::Unknown
        {
            Self {
                scale: d.rate,
                unit: d.currency.unit(),
                divine_worth: Some(d),
            }
        } else {
            Self {
                scale: 1.0,
                unit: "div",
                divine_worth: None,
            }
        }
    }

    fn amount(self, divs: f64) -> f64 {
        divs * self.scale
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Poe1Tab {
    Upgrades,
    Splinters,
    Shards,
    Vendor,
    Swaps,
    Harvest,
}

impl Poe1Tab {
    const ALL: [Self; 6] = [
        Self::Upgrades,
        Self::Splinters,
        Self::Shards,
        Self::Vendor,
        Self::Swaps,
        Self::Harvest,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Upgrades => "upgrades",
            Self::Splinters => "splinters",
            Self::Shards => "shards",
            Self::Vendor => "vendor",
            Self::Swaps => "swaps",
            Self::Harvest => "harvest",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Upgrades => "Upgrades",
            Self::Splinters => "Splinters",
            Self::Shards => "Shards",
            Self::Vendor => "Vendor",
            Self::Swaps => "Swaps",
            Self::Harvest => "Harvest",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Poe2Tab {
    Emotions,
    InstillAnoint,
    Runes,
    Splinters,
    Shards,
    Verisium,
    SoulCores,
    UniqueReforge,
}

impl Poe2Tab {
    const ALL: [Self; 8] = [
        Self::Emotions,
        Self::InstillAnoint,
        Self::Runes,
        Self::Splinters,
        Self::Shards,
        Self::Verisium,
        Self::SoulCores,
        Self::UniqueReforge,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Emotions => "emotions",
            Self::InstillAnoint => "instill-anoint",
            Self::Runes => "runes",
            Self::Splinters => "splinters",
            Self::Shards => "shards",
            Self::Verisium => "verisium",
            Self::SoulCores => "soul-cores",
            Self::UniqueReforge => "unique-reforge",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Emotions => "Emotions",
            Self::InstillAnoint => "Instill & Anoint",
            Self::Runes => "Runes",
            Self::Splinters => "Splinters",
            Self::Shards => "Shards",
            Self::Verisium => "Verisium",
            Self::SoulCores => "Soul Cores",
            Self::UniqueReforge => "3→1 Uniques",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key)
    }
}

/// Semantic groupings for the 8 PoE 2 Reforge boards.
const POE2_REFORGE_TAB_GROUPS: &[(&str, &[Poe2Tab])] = &[
    (
        "Delirium & Anoints",
        &[Poe2Tab::Emotions, Poe2Tab::InstillAnoint],
    ),
    ("Runes & Socketables", &[Poe2Tab::Runes, Poe2Tab::SoulCores]),
    (
        "Currency & Shards",
        &[Poe2Tab::Splinters, Poe2Tab::Shards, Poe2Tab::Verisium],
    ),
    ("Uniques", &[Poe2Tab::UniqueReforge]),
];

fn poe2_reforge_tab_groups() -> Vec<TabGroup> {
    POE2_REFORGE_TAB_GROUPS
        .iter()
        .map(|(heading, items)| TabGroup {
            heading: (*heading).to_owned(),
            items: items
                .iter()
                .map(|t| TabItem::new(t.key(), t.label()))
                .collect(),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum OpenCraft {
    Deterministic(Box<ConversionRow>),
    Reroll(Box<RerollRow>),
    UniqueReforge(Box<UniqueReforgeRow>),
    WaystoneEmotion(Box<WaystoneEmotionRow>),
    Anoint(Box<AnointCostRow>),
}

fn unique_category_label(overview_type: &str) -> &str {
    match overview_type {
        "UniqueArmours" => "Armours",
        "UniqueWeapons" => "Weapons",
        "UniqueAccessories" => "Accessories",
        "UniqueFlasks" => "Flasks",
        "UniqueCharms" => "Charms",
        "UniqueJewels" => "Jewels",
        "UniqueTablets" => "Tablets",
        other => other,
    }
}

fn insert_det_figures(
    map: &mut HashMap<String, String>,
    prefix: &str,
    rows: &[ConversionRow],
    currency: DisplayCurrency,
) {
    for row in rows {
        let id = format!("{prefix}:{}", row.id);
        map.insert(
            figure_key(&id, "cost"),
            format_amount(currency.amount(row.cost)),
        );
        map.insert(
            figure_key(&id, "value"),
            format_amount(currency.amount(row.value)),
        );
        map.insert(figure_key(&id, "margin"), format_signed_percent(row.margin));
        map.insert(
            figure_key(&id, "pass"),
            row.pass_profit
                .map_or_else(String::new, |pp| format_signed(currency.amount(pp))),
        );
        map.insert(
            figure_key(&id, "profit"),
            format_signed(currency.amount(row.profit)),
        );
    }
}

fn insert_reroll_figures(
    map: &mut HashMap<String, String>,
    prefix: &str,
    rows: &[RerollRow],
    currency: DisplayCurrency,
) {
    for row in rows {
        let id = format!("{prefix}:{}", row.id);
        map.insert(
            figure_key(&id, "cost"),
            format_amount(currency.amount(row.cost)),
        );
        map.insert(
            figure_key(&id, "value"),
            format_amount(currency.amount(row.value)),
        );
        map.insert(figure_key(&id, "margin"), format_signed_percent(row.margin));
        map.insert(figure_key(&id, "pay"), format_probability(row.pays));
        map.insert(
            figure_key(&id, "profit"),
            format_signed(currency.amount(row.profit)),
        );
    }
}

fn conversions_figure_snapshot(board: &ConversionsBoard) -> HashMap<String, String> {
    let currency = DisplayCurrency::from_divine_worth(board.divine_worth);
    let mut map = HashMap::new();
    insert_det_figures(&mut map, "up", &board.upgrades, currency);
    insert_det_figures(&mut map, "sp", &board.splinters, currency);
    insert_det_figures(&mut map, "sh", &board.shards, currency);
    insert_det_figures(&mut map, "vn", &board.vendor, currency);
    insert_det_figures(&mut map, "sw", &board.swaps, currency);
    insert_reroll_figures(&mut map, "hrv", &board.harvest, currency);
    insert_reroll_figures(&mut map, "inf", &board.influence_swaps, currency);
    map
}

fn insert_unique_reforge_figures(
    map: &mut HashMap<String, String>,
    prefix: &str,
    rows: &[UniqueReforgeRow],
) {
    for row in rows {
        let id = format!("{prefix}:{}", row.id);
        map.insert(figure_key(&id, "floor"), format_amount(row.floor_divine));
        map.insert(
            figure_key(&id, "reforge"),
            format_amount(row.reforge_cost_divine),
        );
        map.insert(
            figure_key(&id, "pct"),
            format_signed_percent(row.savings_pct / 100.0),
        );
        map.insert(
            figure_key(&id, "savings"),
            format_signed(row.divine_savings),
        );
    }
}

fn reforge_figure_snapshot(board: &ReforgeBoard) -> HashMap<String, String> {
    let currency = DisplayCurrency::from_divine_worth(board.divine_worth);
    let mut map = HashMap::new();
    insert_det_figures(&mut map, "em", &board.upgrades, currency);
    insert_det_figures(&mut map, "rn", &board.rune_upgrades, currency);
    insert_det_figures(&mut map, "rn", &board.masterwork_runes, currency);
    insert_det_figures(&mut map, "sp", &board.splinters, currency);
    insert_det_figures(&mut map, "sh", &board.shards, currency);
    insert_det_figures(&mut map, "vr", &board.verisium, currency);
    insert_reroll_figures(&mut map, "sc", &board.rerolls, currency);
    insert_unique_reforge_figures(&mut map, "uq", &board.unique_reforge);
    map
}

fn sort_det_rows(rows: &mut [ConversionRow], sort_col: DetSortCol, sort_dir: SortDir) {
    rows.sort_by(|a, b| {
        let a_unprof = a.profit <= 0.0;
        let b_unprof = b.profit <= 0.0;
        let ord = match sort_col {
            DetSortCol::Conversion => cmp_str_ci(&a.from_name, &b.from_name, sort_dir)
                .then_with(|| cmp_str_ci(&a.to_name, &b.to_name, sort_dir)),
            DetSortCol::Cost => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.cost, b.cost, sort_dir)),
            DetSortCol::Value => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.value, b.value, sort_dir)),
            DetSortCol::Margin => a
                .thin
                .cmp(&b.thin)
                .then_with(|| a_unprof.cmp(&b_unprof))
                .then_with(|| cmp_f64(a.margin, b.margin, sort_dir)),
            DetSortCol::Pass => {
                let score = |r: &ConversionRow| {
                    if r.profit > 0.0 {
                        r.pass_profit.unwrap_or(r.profit)
                    } else {
                        r.profit
                    }
                };
                a.thin
                    .cmp(&b.thin)
                    .then_with(|| a_unprof.cmp(&b_unprof))
                    .then_with(|| a.pass_profit.is_none().cmp(&b.pass_profit.is_none()))
                    .then_with(|| cmp_f64(score(a), score(b), sort_dir))
            }
            DetSortCol::Profit => a
                .thin
                .cmp(&b.thin)
                .then_with(|| a_unprof.cmp(&b_unprof))
                .then_with(|| cmp_f64(a.profit, b.profit, sort_dir)),
        };
        ord.then_with(|| b.margin.total_cmp(&a.margin))
            .then_with(|| a.steps.cmp(&b.steps))
            .then_with(|| a.from_tier.cmp(&b.from_tier))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn sort_reroll_rows(rows: &mut [RerollRow], sort_col: RerollSortCol, sort_dir: SortDir) {
    rows.sort_by(|a, b| {
        let a_unprof = a.profit <= 0.0;
        let b_unprof = b.profit <= 0.0;
        let a_lottery = a.profit > 0.0 && a.lottery;
        let b_lottery = b.profit > 0.0 && b.lottery;
        let ord = match sort_col {
            RerollSortCol::Name => cmp_str_ci(&a.from_name, &b.from_name, sort_dir),
            RerollSortCol::Cost => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.cost, b.cost, sort_dir)),
            RerollSortCol::Ev => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.value, b.value, sort_dir)),
            RerollSortCol::Margin => a
                .thin
                .cmp(&b.thin)
                .then_with(|| a_unprof.cmp(&b_unprof))
                .then_with(|| cmp_f64(a.margin, b.margin, sort_dir)),
            RerollSortCol::PayChance => a
                .thin
                .cmp(&b.thin)
                .then_with(|| a_unprof.cmp(&b_unprof))
                .then_with(|| cmp_f64(a.pays, b.pays, sort_dir)),
            RerollSortCol::Profit => a
                .thin
                .cmp(&b.thin)
                .then_with(|| a_unprof.cmp(&b_unprof))
                .then_with(|| a_lottery.cmp(&b_lottery))
                .then_with(|| cmp_f64(a.profit, b.profit, sort_dir)),
        };
        ord.then_with(|| b.profit.total_cmp(&a.profit))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn sort_unique_reforge_rows(
    rows: &mut [UniqueReforgeRow],
    sort_col: UniqueReforgeSortCol,
    sort_dir: SortDir,
) {
    rows.sort_by(|a, b| {
        let ord = match sort_col {
            UniqueReforgeSortCol::Unique => cmp_str_ci(&a.name, &b.name, sort_dir),
            UniqueReforgeSortCol::Floor => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.floor_divine, b.floor_divine, sort_dir)),
            UniqueReforgeSortCol::ReforgeCost => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.reforge_cost_divine, b.reforge_cost_divine, sort_dir)),
            UniqueReforgeSortCol::SavedPct => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.savings_pct, b.savings_pct, sort_dir)),
            UniqueReforgeSortCol::Listings => cmp_opt_u64(
                a.listings.and_then(|v| u64::try_from(v).ok()),
                b.listings.and_then(|v| u64::try_from(v).ok()),
                sort_dir,
            ),
            UniqueReforgeSortCol::VsDivine => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.divine_savings, b.divine_savings, sort_dir)),
        };
        ord.then_with(|| b.divine_savings.total_cmp(&a.divine_savings))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// PoE 1 Conversions & Harvest view.
#[component]
pub fn ConversionsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    initial_budget: Option<String>,
    close_detail_seq: u64,
    on_budget_change: EventHandler<(Game, Option<String>)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Conversions, game)));

    let mut tab = use_signal(|| match init_saved.mode {
        Some(1) => Poe1Tab::Splinters,
        Some(2) => Poe1Tab::Swaps,
        Some(3) => Poe1Tab::Harvest,
        Some(4) => Poe1Tab::Shards,
        Some(5) => Poe1Tab::Vendor,
        _ => Poe1Tab::Upgrades,
    });
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);
    let vboard = use_virtual_board("conversions-board");
    let influence_vboard = use_virtual_board("conversions-influence-board");
    let mut selected_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<ConversionsBoard>>::None);
    let det_sort_col = use_signal(|| DetSortCol::Pass);
    let det_sort_dir = use_signal(|| SortDir::Desc);
    let reroll_sort_col = use_signal(|| RerollSortCol::Profit);
    let reroll_sort_dir = use_signal(|| SortDir::Desc);
    let inf_sort_col = use_signal(|| RerollSortCol::Profit);
    let inf_sort_dir = use_signal(|| SortDir::Desc);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut tab_swapped = use_signal(|| false);
    let mut last_close = use_signal(|| close_detail_seq);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let mode_code = match tab() {
            Poe1Tab::Upgrades => 0,
            Poe1Tab::Splinters => 1,
            Poe1Tab::Swaps => 2,
            Poe1Tab::Harvest => 3,
            Poe1Tab::Shards => 4,
            Poe1Tab::Vendor => 5,
        };
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Conversions,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(mode_code),
                flag: Some(include_thin()),
                selected: selected_id(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_id.set(None);
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let scope_key = format!(
        "{game}:{}:{:?}",
        league.as_deref().unwrap_or(""),
        budget.applied()
    );

    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            budget.applied(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, cur_budget, _rev, manual)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            if cur_game != Game::Poe1 {
                last_scope.set(String::new());
                diff_tracker.write().reset();
                tab_swapped.set(false);
                board_state.set(None);
                selected_id.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            }
            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                tab_swapped.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Conversions);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            let league_prefix = format!("{cur_game}:{league_name}:");
            let same_league = prev_scope.starts_with(&league_prefix);
            if !same_scope {
                last_scope.set(scope_now.clone());
                if !same_league {
                    board_state.set(None);
                    if scope_changed {
                        selected_id.set(None);
                    }
                }
                diff_tracker.write().reset();
                tab_swapped.set(false);
                if scope_changed {
                    vboard.reset();
                    influence_vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.conversions(cur_game, &league_name, cur_budget).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            conversions_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load conversions board");
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        error_msg.set(Some(err.user_message()));
                        loading.set(false);
                    }
                }
            });
            inflight.set(Some(task));
        },
    ));

    let det_rows_memo: Memo<Arc<[ConversionRow]>> = use_memo(move || {
        let cur_tab = tab();
        if cur_tab == Poe1Tab::Harvest {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(b) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let src = match cur_tab {
            Poe1Tab::Upgrades => &b.upgrades,
            Poe1Tab::Splinters => &b.splinters,
            Poe1Tab::Shards => &b.shards,
            Poe1Tab::Vendor => &b.vendor,
            Poe1Tab::Swaps => &b.swaps,
            Poe1Tab::Harvest => return Arc::from([]),
        };
        let mut rows: Vec<ConversionRow> = src
            .iter()
            .filter(|r| show_thin || !r.thin)
            .filter(|r| {
                needle.is_empty()
                    || r.from_name.to_ascii_lowercase().contains(&needle)
                    || r.to_name.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        sort_det_rows(&mut rows, det_sort_col(), det_sort_dir());
        Arc::from(rows)
    });

    let reroll_rows_memo: Memo<Arc<[RerollRow]>> = use_memo(move || {
        if tab() != Poe1Tab::Harvest {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(b) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let mut rows: Vec<RerollRow> = b
            .harvest
            .iter()
            .filter(|r| show_thin || !r.thin)
            .filter(|r| {
                needle.is_empty()
                    || r.from_name.to_ascii_lowercase().contains(&needle)
                    || r.pool_label.to_ascii_lowercase().contains(&needle)
                    || r.target_name.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        sort_reroll_rows(&mut rows, reroll_sort_col(), reroll_sort_dir());
        Arc::from(rows)
    });

    let influence_swap_rows_memo: Memo<Arc<[RerollRow]>> = use_memo(move || {
        if tab() != Poe1Tab::Harvest {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(b) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let mut rows: Vec<RerollRow> = b
            .influence_swaps
            .iter()
            .filter(|r| show_thin || !r.thin)
            .filter(|r| {
                needle.is_empty()
                    || r.from_name.to_ascii_lowercase().contains(&needle)
                    || r.pool_label.to_ascii_lowercase().contains(&needle)
                    || r.target_name.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        sort_reroll_rows(&mut rows, inf_sort_col(), inf_sort_dir());
        Arc::from(rows)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let currency = DisplayCurrency::from_divine_worth(snap.as_ref().and_then(|b| b.divine_worth));
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let show_thin = include_thin();
    let cur_tab = tab();
    let has_filters = !needle.is_empty() || !show_thin;
    let has_budget = budget.applied().is_some();

    let det_rows = det_rows_memo();
    let reroll_rows = reroll_rows_memo();
    let influence_swap_rows = influence_swap_rows_memo();

    let main_vwin = match cur_tab {
        Poe1Tab::Harvest => VirtualWindow::all(reroll_rows.len()),
        _ => vboard.window(det_rows.len()),
    };
    let inf_vwin = if cur_tab == Poe1Tab::Harvest {
        VirtualWindow::all(influence_swap_rows.len())
    } else {
        VirtualWindow::all(0)
    };
    let sort_key = match cur_tab {
        Poe1Tab::Harvest => format!(
            "{:?}:{:?}|{:?}:{:?}",
            reroll_sort_col(),
            reroll_sort_dir(),
            inf_sort_col(),
            inf_sort_dir()
        ),
        _ => format!("{:?}:{:?}", det_sort_col(), det_sort_dir()),
    };
    let view_key = format!(
        "{cur_tab:?}|{sort_key}|{show_thin}|{needle}|{}..{}|{}..{}",
        main_vwin.start, main_vwin.end, inf_vwin.start, inf_vwin.end
    );
    use_effect(use_reactive(&view_key, move |vk| {
        if *latest_view_key.peek() != vk {
            latest_view_key.set(vk.clone());
        }
        if diff_tracker.peek().needs_view_sync(&vk) {
            diff_tracker.write().sync_view(&vk);
        }
    }));
    let diff_prefix = match cur_tab {
        Poe1Tab::Upgrades => "up",
        Poe1Tab::Splinters => "sp",
        Poe1Tab::Shards => "sh",
        Poe1Tab::Vendor => "vn",
        Poe1Tab::Swaps => "sw",
        Poe1Tab::Harvest => "hrv",
    };

    let open_craft = selected_id().and_then(|id| match cur_tab {
        Poe1Tab::Harvest => reroll_rows
            .iter()
            .chain(influence_swap_rows.iter())
            .find(|r| r.id == id)
            .cloned()
            .map(|r| OpenCraft::Reroll(Box::new(r))),
        _ => det_rows
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .map(|r| OpenCraft::Deterministic(Box::new(r))),
    });
    let present_craft = use_presence_value(open_craft, DEFAULT_EXIT_MS);
    let pane_cls = if present_craft.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let on_clear_filters = move |()| {
        search.clear();
        include_thin.set(true);
        vboard.reset();
        influence_vboard.reset();
    };
    let on_clear_budget = move |()| {
        budget.clear();
        vboard.reset();
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Conversions"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: loading() || !has_client,
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "conversions-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter conversions…".to_owned(),
                        aria_label: "Search conversions".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                            influence_vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                            influence_vboard.reset();
                        },
                    }
                    BudgetWell {
                        id: "conv-budget".to_owned(),
                        state: budget,
                    }
                    SegmentedTablist {
                        id_prefix: "conversions-category".to_owned(),
                        aria_label: "Conversion category".to_owned(),
                        wrap: true,
                        tabs: Poe1Tab::ALL
                            .into_iter()
                            .map(|t| TabItem::new(t.key(), t.label()))
                            .collect(),
                        active_key: tab().key().to_owned(),
                        on_select: move |key: String| {
                            if let Some(t) = Poe1Tab::from_key(&key) {
                                if *tab.peek() != t {
                                    tab.set(t);
                                    tab_swapped.set(true);
                                }
                                selected_id.set(None);
                                vboard.reset();
                                influence_vboard.reset();
                            }
                        },
                    }
                    SwitchToggle {
                        label: "Thin".to_owned(),
                        checked: include_thin(),
                        onchange: move |v| {
                            include_thin.set(v);
                            vboard.reset();
                            influence_vboard.reset();
                        },
                    }
                }

                BudgetErrorStrip {
                    id: "conv-budget".to_owned(),
                    state: budget,
                }

                BoardRefreshErrorBanner {
                    error: if has_client && snap.is_some() {
                        error_msg()
                    } else {
                        None
                    },
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Conversions.".to_owned()),
                        button {
                            r#type: "button",
                            class: "btn-bronze",
                            onclick: move |_| on_open_settings.call(()),
                            "Open Settings"
                        }
                    }
                } else if league.is_none() {
                    LeagueUnavailableState {
                        game,
                        title: Some("No active PoE 1 league".to_owned()),
                        on_retry: on_retry_leagues,
                        on_open_settings,
                    }
                } else if snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Conversions".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if cur_tab == Poe1Tab::Harvest {
                    if reroll_rows.is_empty() && influence_swap_rows.is_empty() {
                        if has_filters {
                            EmptyState {
                                title: "No Harvest crafts match".to_owned(),
                                note: None,
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| {
                                        search.clear();
                                        include_thin.set(true);
                                        vboard.reset();
                                        influence_vboard.reset();
                                    },
                                    "Clear filters"
                                }
                            }
                        } else {
                            EmptyState {
                                title: "No Harvest data for this league yet".to_owned(),
                                note: None,
                                AlternateLeagueButton { game, current_league: league.clone() }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                                    "Refresh"
                                }
                            }
                        }
                    } else {
                        div {
                            class: if loading() && snap.is_some() {
                                "refetch-dim-wrap refetch-dim min-h-0 flex-1 overflow-y-auto space-y-6 pr-1"
                            } else {
                                "refetch-dim-wrap min-h-0 flex-1 overflow-y-auto space-y-6 pr-1"
                            },
                            aria_busy: (loading() && snap.is_some()).to_string(),
                            if !reroll_rows.is_empty() {
                                section { class: "space-y-2",
                                    div { class: "space-y-1",
                                        h2 { class: "label-sc", "Rerolls" }
                                        div { class: "rule-taper" }
                                    }
                                    RerollTable {
                                        rows: reroll_rows,
                                        currency,
                                        is_stale,
                                        has_filters,
                                        vboard,
                                        selected_id: selected_id(),
                                        client: client.clone(),
                                        tab_key: format!("conv-{cur_tab:?}-rerolls"),
                                        tab_swapped: tab_swapped(),
                                        diff_prefix: diff_prefix.to_owned(),
                                        diff_tracker,
                                        view_key: view_key.clone(),
                                        first_col_label: "Reroll",
                                        row_id_prefix: "reforge-row",
                                        scrollable_parent: true,
                                        sort_col: reroll_sort_col,
                                        sort_dir: reroll_sort_dir,
                                        on_select: move |id| selected_id.set(id),
                                        on_clear: on_clear_filters,
                                        game,
                                        league: league.clone(),
                                        on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                                    }
                                }
                            }
                            if !influence_swap_rows.is_empty() {
                                section { class: "space-y-2",
                                    div { class: "space-y-1",
                                        h2 { class: "label-sc", "Influence Swaps" }
                                        div { class: "rule-taper" }
                                    }
                                    RerollTable {
                                        rows: influence_swap_rows,
                                        currency,
                                        is_stale,
                                        has_filters,
                                        vboard: influence_vboard,
                                        selected_id: selected_id(),
                                        client: client.clone(),
                                        tab_key: format!("conv-{cur_tab:?}-influence"),
                                        tab_swapped: tab_swapped(),
                                        diff_prefix: "inf".to_owned(),
                                        diff_tracker,
                                        view_key: view_key.clone(),
                                        first_col_label: "Base",
                                        row_id_prefix: "influence-row",
                                        scrollable_parent: true,
                                        sort_col: inf_sort_col,
                                        sort_dir: inf_sort_dir,
                                        on_select: move |id| selected_id.set(id),
                                        on_clear: on_clear_filters,
                                        game,
                                        league: league.clone(),
                                        on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                                    }
                                }
                            }
                        }
                    }
                } else {
                    DeterministicTable {
                        rows: det_rows,
                        currency,
                        is_stale,
                        refetching: loading() && snap.is_some(),
                        has_filters,
                        has_budget,
                        vboard,
                        selected_id: selected_id(),
                        client: client.clone(),
                        tab_key: format!("conv-{cur_tab:?}"),
                        tab_swapped: tab_swapped(),
                        diff_prefix: diff_prefix.to_owned(),
                        diff_tracker,
                        view_key: view_key.clone(),
                        sort_col: det_sort_col,
                        sort_dir: det_sort_dir,
                        on_select: move |id| selected_id.set(id),
                        on_clear: on_clear_filters,
                        on_clear_budget,
                        game,
                        league: league.clone(),
                        on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    }
                }
            }

            if let Some((craft, pane_phase)) = present_craft {
                match craft {
                    OpenCraft::Deterministic(row) => rsx! {
                        ConversionDetailPane {
                            row: *row,
                            currency,
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    OpenCraft::Reroll(row) => rsx! {
                        RerollDetailPane {
                            row: *row,
                            currency,
                            budget: budget.applied(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    OpenCraft::UniqueReforge(_)
                    | OpenCraft::WaystoneEmotion(_)
                    | OpenCraft::Anoint(_) => rsx! {},
                }
            }
        }
    }
}

/// PoE 2 Reforge Bench & Splinters view.
#[component]
pub fn ReforgeView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    initial_budget: Option<String>,
    close_detail_seq: u64,
    on_budget_change: EventHandler<(Game, Option<String>)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Reforge, game)));

    let mut tab = use_signal(|| match init_saved.mode {
        Some(1) => Poe2Tab::Runes,
        Some(2) => Poe2Tab::Splinters,
        Some(3) => Poe2Tab::SoulCores,
        Some(4) => Poe2Tab::Shards,
        Some(5) => Poe2Tab::Verisium,
        Some(6) => Poe2Tab::UniqueReforge,
        Some(7) => Poe2Tab::InstillAnoint,
        _ => Poe2Tab::Emotions,
    });
    let mut instill_sub_mode =
        use_signal(|| InstillAnointSubMode::from_u8(init_saved.sub_mode.unwrap_or(0)));
    let mut instill_layers = use_signal(|| 3_u8);
    let mut only_reforge_saves = use_signal(|| false);
    let mut only_anointment_only = use_signal(|| false);
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut unique_category = use_signal(|| init_saved.tags_a.first().cloned());
    let mut budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);
    let vboard = use_virtual_board("reforge-board");
    let unique_vboard =
        use_virtual_board_with_row_height("reforge-unique-board", BOARD_TALL_ROW_HEIGHT_PX);
    let anoint_vboard =
        use_virtual_board_with_row_height("reforge-anoint-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut selected_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<ReforgeBoard>>::None);
    let det_sort_col = use_signal(|| DetSortCol::Pass);
    let det_sort_dir = use_signal(|| SortDir::Desc);
    let reroll_sort_col = use_signal(|| RerollSortCol::Profit);
    let reroll_sort_dir = use_signal(|| SortDir::Desc);
    let unique_sort_col = use_signal(|| UniqueReforgeSortCol::VsDivine);
    let unique_sort_dir = use_signal(|| SortDir::Desc);
    let waystone_sort_col = use_signal(|| WaystoneSortCol::Tier);
    let waystone_sort_dir = use_signal(|| WaystoneSortCol::Tier.default_dir());
    let anoint_sort_col = use_signal(|| AnointSortCol::BestCost);
    let anoint_sort_dir = use_signal(|| AnointSortCol::BestCost.default_dir());
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut tab_swapped = use_signal(|| false);
    let mut last_close = use_signal(|| close_detail_seq);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let mode_code = match tab() {
            Poe2Tab::Emotions => 0,
            Poe2Tab::Runes => 1,
            Poe2Tab::Splinters => 2,
            Poe2Tab::SoulCores => 3,
            Poe2Tab::Shards => 4,
            Poe2Tab::Verisium => 5,
            Poe2Tab::UniqueReforge => 6,
            Poe2Tab::InstillAnoint => 7,
        };
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Reforge,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(mode_code),
                sub_mode: Some(instill_sub_mode().to_u8()),
                flag: Some(include_thin()),
                tags_a: unique_category().into_iter().collect(),
                selected: selected_id(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_id.set(None);
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let scope_key = format!(
        "{game}:{}:{:?}",
        league.as_deref().unwrap_or(""),
        budget.applied()
    );

    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            budget.applied(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, cur_budget, _rev, manual)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            if cur_game != Game::Poe2 {
                last_scope.set(String::new());
                diff_tracker.write().reset();
                tab_swapped.set(false);
                board_state.set(None);
                selected_id.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            }
            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                tab_swapped.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Reforge);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if !same_scope {
                last_scope.set(scope_now.clone());
                board_state.set(None);
                diff_tracker.write().reset();
                tab_swapped.set(false);
                if scope_changed {
                    selected_id.set(None);
                    unique_category.set(None);
                    vboard.reset();
                    unique_vboard.reset();
                    anoint_vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.reforge(cur_game, &league_name, cur_budget).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            reforge_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load reforge board");
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        error_msg.set(Some(err.user_message()));
                        loading.set(false);
                    }
                }
            });
            inflight.set(Some(task));
        },
    ));

    let det_rows_memo: Memo<Arc<[ConversionRow]>> = use_memo(move || {
        let cur_tab = tab();
        if matches!(
            cur_tab,
            Poe2Tab::SoulCores | Poe2Tab::UniqueReforge | Poe2Tab::InstillAnoint
        ) {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(b) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let mut combined: Vec<ConversionRow> = match cur_tab {
            Poe2Tab::Emotions => b.upgrades.clone(),
            Poe2Tab::Runes => {
                let mut rows = b.rune_upgrades.clone();
                rows.extend(b.masterwork_runes.iter().cloned());
                avarum_core::conversions::sort_conversions(&mut rows);
                rows
            }
            Poe2Tab::Splinters => b.splinters.clone(),
            Poe2Tab::Shards => b.shards.clone(),
            Poe2Tab::Verisium => b.verisium.clone(),
            Poe2Tab::SoulCores | Poe2Tab::UniqueReforge | Poe2Tab::InstillAnoint => {
                return Arc::from([]);
            }
        };
        combined.retain(|r| {
            (show_thin || !r.thin)
                && (needle.is_empty()
                    || r.from_name.to_ascii_lowercase().contains(&needle)
                    || r.to_name.to_ascii_lowercase().contains(&needle))
        });
        sort_det_rows(&mut combined, det_sort_col(), det_sort_dir());
        Arc::from(combined)
    });

    let reroll_rows_memo: Memo<Arc<[RerollRow]>> = use_memo(move || {
        if tab() != Poe2Tab::SoulCores {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(b) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let mut rows: Vec<RerollRow> = b
            .rerolls
            .iter()
            .filter(|r| show_thin || !r.thin)
            .filter(|r| {
                needle.is_empty()
                    || r.from_name.to_ascii_lowercase().contains(&needle)
                    || r.pool_label.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        sort_reroll_rows(&mut rows, reroll_sort_col(), reroll_sort_dir());
        Arc::from(rows)
    });

    let unique_rows_memo: Memo<Arc<[UniqueReforgeRow]>> = use_memo(move || {
        if tab() != Poe2Tab::UniqueReforge {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(b) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let active_unique_cat = unique_category();
        let effective_unique_cat = active_unique_cat.as_deref().filter(|&cat| {
            POE2_UNIQUE_REFORGE_OVERVIEWS.contains(&cat)
                && b.unique_reforge.iter().any(|r| r.category == cat)
        });
        let mut rows: Vec<UniqueReforgeRow> = b
            .unique_reforge
            .iter()
            .filter(|r| show_thin || !r.thin)
            .filter(|r| effective_unique_cat.is_none_or(|cat| r.category == cat))
            .filter(|r| {
                needle.is_empty()
                    || r.name.to_ascii_lowercase().contains(&needle)
                    || r.base_type
                        .as_deref()
                        .is_some_and(|bt| bt.to_ascii_lowercase().contains(&needle))
                    || unique_category_label(&r.category)
                        .to_ascii_lowercase()
                        .contains(&needle)
            })
            .cloned()
            .collect();
        sort_unique_reforge_rows(&mut rows, unique_sort_col(), unique_sort_dir());
        Arc::from(rows)
    });

    let waystone_rows_memo: Memo<Arc<[WaystoneEmotionRow]>> = use_memo(move || {
        if tab() != Poe2Tab::InstillAnoint || instill_sub_mode() != InstillAnointSubMode::Waystones
        {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(sec) = board_ref.as_ref().and_then(|b| b.instill_anoint.as_ref()) else {
            return Arc::from([]);
        };
        let rows = filter_and_sort_waystone_emotions(
            &sec.waystone_emotions,
            include_thin(),
            &search.committed_value(),
            waystone_sort_col(),
            waystone_sort_dir(),
        );
        Arc::from(rows)
    });

    let anoint_rows_memo: Memo<Arc<[AnointCostRow]>> = use_memo(move || {
        if tab() != Poe2Tab::InstillAnoint || instill_sub_mode() != InstillAnointSubMode::Anoints {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(sec) = board_ref.as_ref().and_then(|b| b.instill_anoint.as_ref()) else {
            return Arc::from([]);
        };
        let rows = filter_and_sort_anoints(
            &sec.anoints,
            include_thin(),
            only_reforge_saves(),
            only_anointment_only(),
            &search.committed_value(),
            anoint_sort_col(),
            anoint_sort_dir(),
        );
        Arc::from(rows)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let currency = DisplayCurrency::from_divine_worth(snap.as_ref().and_then(|b| b.divine_worth));
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let show_thin = include_thin();
    let cur_tab = tab();
    let active_unique_cat = unique_category();
    let unique_categories: Vec<&'static str> = snap.as_ref().map_or_else(Vec::new, |b| {
        POE2_UNIQUE_REFORGE_OVERVIEWS
            .iter()
            .copied()
            .filter(|&cat| b.unique_reforge.iter().any(|r| r.category == cat))
            .collect()
    });
    let effective_unique_cat = active_unique_cat
        .as_deref()
        .filter(|cat| unique_categories.contains(cat));
    let has_filters = !needle.is_empty()
        || !show_thin
        || (cur_tab == Poe2Tab::UniqueReforge && effective_unique_cat.is_some())
        || (cur_tab == Poe2Tab::InstillAnoint
            && instill_sub_mode() == InstillAnointSubMode::Anoints
            && (only_reforge_saves() || only_anointment_only()));
    let has_budget = budget.applied().is_some();

    let det_rows = det_rows_memo();
    let reroll_rows = reroll_rows_memo();
    let unique_rows = unique_rows_memo();
    let waystone_rows = waystone_rows_memo();
    let anoint_rows = anoint_rows_memo();
    let total_anoint_recipes = snap
        .as_ref()
        .and_then(|b| b.instill_anoint.as_ref())
        .map_or(0, |s| s.total_recipes);
    let poe2_divine_rate = snap
        .as_ref()
        .and_then(|b| b.divine_worth)
        .filter(|dw| {
            dw.currency == PricingCurrency::Exalted && dw.rate.is_finite() && dw.rate > 0.0
        })
        .map(|dw| dw.rate);

    let vwin = match cur_tab {
        Poe2Tab::SoulCores => vboard.window(reroll_rows.len()),
        Poe2Tab::UniqueReforge => unique_vboard.window(unique_rows.len()),
        Poe2Tab::InstillAnoint => anoint_vboard.window(anoint_rows.len()),
        _ => vboard.window(det_rows.len()),
    };
    let sort_key = match cur_tab {
        Poe2Tab::SoulCores => format!("{:?}:{:?}", reroll_sort_col(), reroll_sort_dir()),
        Poe2Tab::UniqueReforge => format!("{:?}:{:?}", unique_sort_col(), unique_sort_dir()),
        Poe2Tab::InstillAnoint => format!(
            "{:?}:{:?}:{:?}",
            instill_sub_mode(),
            anoint_sort_col(),
            anoint_sort_dir()
        ),
        _ => format!("{:?}:{:?}", det_sort_col(), det_sort_dir()),
    };
    let view_key = format!(
        "{cur_tab:?}|{sort_key}|{show_thin}|{effective_unique_cat:?}|{needle}|{}..{}",
        vwin.start, vwin.end
    );
    use_effect(use_reactive(&view_key, move |vk| {
        if *latest_view_key.peek() != vk {
            latest_view_key.set(vk.clone());
        }
        if diff_tracker.peek().needs_view_sync(&vk) {
            diff_tracker.write().sync_view(&vk);
        }
    }));
    let diff_prefix = match cur_tab {
        Poe2Tab::Emotions => "em",
        Poe2Tab::InstillAnoint => "ia",
        Poe2Tab::Runes => "rn",
        Poe2Tab::Splinters => "sp",
        Poe2Tab::Shards => "sh",
        Poe2Tab::Verisium => "vr",
        Poe2Tab::SoulCores => "sc",
        Poe2Tab::UniqueReforge => "uq",
    };

    let open_craft = selected_id().and_then(|id| match cur_tab {
        Poe2Tab::SoulCores => reroll_rows
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .map(|r| OpenCraft::Reroll(Box::new(r))),
        Poe2Tab::UniqueReforge => unique_rows
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .map(|r| OpenCraft::UniqueReforge(Box::new(r))),
        Poe2Tab::InstillAnoint => match instill_sub_mode() {
            InstillAnointSubMode::Waystones => waystone_rows
                .iter()
                .find(|r| r.metadata_id == id)
                .cloned()
                .map(|r| OpenCraft::WaystoneEmotion(Box::new(r))),
            InstillAnointSubMode::Anoints => anoint_rows
                .iter()
                .find(|r| r.recipe_key == id)
                .cloned()
                .map(|r| OpenCraft::Anoint(Box::new(r))),
        },
        _ => det_rows
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .map(|r| OpenCraft::Deterministic(Box::new(r))),
    });
    let present_craft = use_presence_value(open_craft, DEFAULT_EXIT_MS);
    let pane_cls = if present_craft.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let on_clear_filters = move |()| {
        search.clear();
        include_thin.set(true);
        unique_category.set(None);
        only_reforge_saves.set(false);
        only_anointment_only.set(false);
        vboard.reset();
        unique_vboard.reset();
        anoint_vboard.reset();
    };
    let on_clear_budget = move |()| {
        budget.clear();
        vboard.reset();
        unique_vboard.reset();
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Reforge"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: loading() || !has_client,
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "reforge-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter reforge…".to_owned(),
                        aria_label: "Search reforge".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                            unique_vboard.reset();
                            anoint_vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                            unique_vboard.reset();
                            anoint_vboard.reset();
                        },
                    }
                    if cur_tab != Poe2Tab::InstillAnoint {
                        BudgetWell {
                            id: "reforge-budget".to_owned(),
                            state: budget,
                        }
                    }
                    GroupedTabSelector {
                        id_prefix: "reforge-category".to_owned(),
                        aria_label: "Reforge category".to_owned(),
                        groups: poe2_reforge_tab_groups(),
                        active_key: cur_tab.key().to_owned(),
                        on_select: move |key: String| {
                            if let Some(t) = Poe2Tab::from_key(&key) {
                                if *tab.peek() != t {
                                    tab.set(t);
                                    tab_swapped.set(true);
                                }
                                selected_id.set(None);
                                vboard.reset();
                                unique_vboard.reset();
                                anoint_vboard.reset();
                            }
                        },
                    }
                    SwitchToggle {
                        label: "Thin".to_owned(),
                        checked: include_thin(),
                        onchange: move |v| {
                            include_thin.set(v);
                            vboard.reset();
                            unique_vboard.reset();
                            anoint_vboard.reset();
                        },
                    }
                }

                if cur_tab != Poe2Tab::InstillAnoint {
                    BudgetErrorStrip {
                        id: "reforge-budget".to_owned(),
                        state: budget,
                    }
                }

                if cur_tab == Poe2Tab::InstillAnoint {
                    div { class: "flex shrink-0 flex-wrap items-center gap-3",
                        SegmentedTablist {
                            id_prefix: "reforge-instill-mode".to_owned(),
                            aria_label: "Instill or Anoint mode".to_owned(),
                            tabs: vec![
                                TabItem::new("waystones", "Waystone Instilling"),
                                TabItem::new("anoints", "Amulet Anoints"),
                            ],
                            active_key: match instill_sub_mode() {
                                InstillAnointSubMode::Waystones => "waystones",
                                InstillAnointSubMode::Anoints => "anoints",
                            }
                            .to_owned(),
                            on_select: move |key: String| {
                                let target = match key.as_str() {
                                    "anoints" => InstillAnointSubMode::Anoints,
                                    _ => InstillAnointSubMode::Waystones,
                                };
                                instill_sub_mode.set(target);
                                selected_id.set(None);
                                if target == InstillAnointSubMode::Anoints {
                                    anoint_vboard.reset();
                                }
                            },
                        }

                        if instill_sub_mode() == InstillAnointSubMode::Waystones {
                            div { class: "seg", role: "group", aria_label: "Waystone layers",
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (instill_layers() == 1).to_string(),
                                    onclick: move |_| instill_layers.set(1),
                                    "1× Layer"
                                }
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (instill_layers() == 3).to_string(),
                                    onclick: move |_| instill_layers.set(3),
                                    "3× Waystone"
                                }
                            }
                        } else {
                            SwitchToggle {
                                label: "Reforge saves".to_owned(),
                                checked: only_reforge_saves(),
                                onchange: move |v| {
                                    only_reforge_saves.set(v);
                                    anoint_vboard.reset();
                                },
                            }
                            SwitchToggle {
                                label: "Anoint-only".to_owned(),
                                checked: only_anointment_only(),
                                onchange: move |v| {
                                    only_anointment_only.set(v);
                                    anoint_vboard.reset();
                                },
                            }
                        }
                    }
                }

                if cur_tab == Poe2Tab::UniqueReforge && !unique_categories.is_empty() {
                    div {
                        class: "flex shrink-0 flex-wrap gap-1.5",
                        role: "group",
                        aria_label: "Unique category",
                        button {
                            r#type: "button",
                            class: "pill-toggle",
                            aria_pressed: effective_unique_cat.is_none().to_string(),
                            onclick: move |_| {
                                unique_category.set(None);
                                unique_vboard.reset();
                            },
                            "All"
                        }
                        for cat in unique_categories {
                            {
                                let active = effective_unique_cat == Some(cat);
                                let label = unique_category_label(cat);
                                rsx! {
                                    button {
                                        key: "{cat}",
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            unique_category.set(Some(cat.to_owned()));
                                            unique_vboard.reset();
                                        },
                                        "{label}"
                                    }
                                }
                            }
                        }
                    }
                }

                BoardRefreshErrorBanner {
                    error: if has_client && snap.is_some() {
                        error_msg()
                    } else {
                        None
                    },
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Reforge.".to_owned()),
                        button {
                            r#type: "button",
                            class: "btn-bronze",
                            onclick: move |_| on_open_settings.call(()),
                            "Open Settings"
                        }
                    }
                } else if league.is_none() {
                    LeagueUnavailableState {
                        game,
                        title: Some("No active PoE 2 league".to_owned()),
                        on_retry: on_retry_leagues,
                        on_open_settings,
                    }
                } else if snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Reforge".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if cur_tab == Poe2Tab::SoulCores {
                    RerollTable {
                        rows: reroll_rows,
                        currency,
                        is_stale,
                        has_filters,
                        vboard,
                        selected_id: selected_id(),
                        client: client.clone(),
                        tab_key: format!("reforge-{cur_tab:?}"),
                        tab_swapped: tab_swapped(),
                        diff_prefix: diff_prefix.to_owned(),
                        diff_tracker,
                        view_key: view_key.clone(),
                        first_col_label: "Reroll",
                        row_id_prefix: "reforge-row",
                        scrollable_parent: false,
                        sort_col: reroll_sort_col,
                        sort_dir: reroll_sort_dir,
                        on_select: move |id| selected_id.set(id),
                        on_clear: on_clear_filters,
                        game,
                        league: league.clone(),
                        on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    }
                } else if cur_tab == Poe2Tab::UniqueReforge {
                    UniqueReforgeTable {
                        rows: unique_rows,
                        is_stale,
                        refetching: loading() && snap.is_some(),
                        has_filters,
                        vboard: unique_vboard,
                        selected_id: selected_id(),
                        client: client.clone(),
                        tab_key: format!("reforge-{cur_tab:?}"),
                        tab_swapped: tab_swapped(),
                        diff_prefix: diff_prefix.to_owned(),
                        diff_tracker,
                        view_key: view_key.clone(),
                        sort_col: unique_sort_col,
                        sort_dir: unique_sort_dir,
                        on_select: move |id| selected_id.set(id),
                        on_clear: on_clear_filters,
                        game,
                        league: league.clone(),
                        on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    }
                } else if cur_tab == Poe2Tab::InstillAnoint {
                    if instill_sub_mode() == InstillAnointSubMode::Waystones {
                        WaystoneInstillTable {
                            rows: waystone_rows,
                            layers: instill_layers(),
                            divine_rate: poe2_divine_rate,
                            is_stale,
                            refetching: loading() && snap.is_some(),
                            has_filters,
                            selected_id: selected_id(),
                            client: client.clone(),
                            sort_col: waystone_sort_col,
                            sort_dir: waystone_sort_dir,
                            on_select: move |id| selected_id.set(id),
                            on_clear: on_clear_filters,
                            game,
                            league: league.clone(),
                            on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        }
                    } else {
                        AnointCostTable {
                            rows: anoint_rows,
                            total_recipes: total_anoint_recipes,
                            divine_rate: poe2_divine_rate,
                            is_stale,
                            refetching: loading() && snap.is_some(),
                            has_filters,
                            vboard: anoint_vboard,
                            selected_id: selected_id(),
                            client: client.clone(),
                            sort_col: anoint_sort_col,
                            sort_dir: anoint_sort_dir,
                            on_select: move |id| selected_id.set(id),
                            on_clear: on_clear_filters,
                            game,
                            league: league.clone(),
                            on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        }
                    }
                } else {
                    DeterministicTable {
                        rows: det_rows,
                        currency,
                        is_stale,
                        refetching: loading() && snap.is_some(),
                        has_filters,
                        has_budget,
                        vboard,
                        selected_id: selected_id(),
                        client: client.clone(),
                        tab_key: format!("reforge-{cur_tab:?}"),
                        tab_swapped: tab_swapped(),
                        diff_prefix: diff_prefix.to_owned(),
                        diff_tracker,
                        view_key: view_key.clone(),
                        sort_col: det_sort_col,
                        sort_dir: det_sort_dir,
                        on_select: move |id| selected_id.set(id),
                        on_clear: on_clear_filters,
                        on_clear_budget,
                        game,
                        league: league.clone(),
                        on_refresh: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    }
                }
            }

            if let Some((craft, pane_phase)) = present_craft {
                match craft {
                    OpenCraft::Deterministic(row) => rsx! {
                        ConversionDetailPane {
                            row: *row,
                            currency,
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    OpenCraft::Reroll(row) => rsx! {
                        RerollDetailPane {
                            row: *row,
                            currency,
                            budget: budget.applied(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    OpenCraft::UniqueReforge(row) => rsx! {
                        UniqueReforgeDetailPane {
                            row: *row,
                            currency,
                            phase: Some(pane_phase),
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    OpenCraft::WaystoneEmotion(row) => rsx! {
                        WaystoneEmotionDetailPane {
                            row: *row,
                            layers: instill_layers(),
                            divine_rate: poe2_divine_rate,
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    OpenCraft::Anoint(row) => rsx! {
                        AnointDetailPane {
                            row: *row,
                            divine_rate: poe2_divine_rate,
                            client: client.clone(),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn DeterministicTable(
    rows: Arc<[ConversionRow]>,
    currency: DisplayCurrency,
    is_stale: bool,
    #[props(default = false)] refetching: bool,
    has_filters: bool,
    has_budget: bool,
    vboard: VirtualBoard,
    selected_id: Option<String>,
    client: Option<ApiClient>,
    tab_key: String,
    tab_swapped: bool,
    diff_prefix: String,
    diff_tracker: Signal<LiveDiffTracker>,
    view_key: String,
    mut sort_col: Signal<DetSortCol>,
    mut sort_dir: Signal<SortDir>,
    on_select: EventHandler<Option<String>>,
    on_clear: EventHandler<()>,
    on_clear_budget: EventHandler<()>,
    game: Game,
    league: Option<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        return if has_filters || has_budget {
            rsx! {
                EmptyState {
                    title: "No conversions match".to_owned(),
                    note: None,
                    if has_filters {
                        button {
                            r#type: "button",
                            class: "btn-ghost",
                            onclick: move |_| on_clear.call(()),
                            "Clear filters"
                        }
                    }
                    if has_budget {
                        button {
                            r#type: "button",
                            class: "btn-ghost",
                            onclick: move |_| on_clear_budget.call(()),
                            "Clear budget"
                        }
                    }
                }
            }
        } else {
            rsx! {
                EmptyState {
                    title: "No conversion data for this league yet".to_owned(),
                    note: None,
                    AlternateLeagueButton { game, current_league: league }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_refresh.call(()),
                        "Refresh"
                    }
                }
            }
        };
    }

    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();

    let unit = currency.unit.to_owned();
    let diff_snap = diff_tracker.read();
    let vwin = vboard.window(rows.len());
    let enter_cls = if tab_swapped {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    rsx! {
        for tk in [tab_key] {
            div {
                key: "{tk}",
                class: if refetching {
                    "board-card short-vp-board refetch-dim-wrap refetch-dim {enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1"
                } else {
                    "board-card short-vp-board refetch-dim-wrap {enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1"
                },
                aria_busy: refetching.to_string(),
                "data-vboard": vboard.id(),
                onmounted: move |_| vboard.measure(),
                table {
                    class: "board",
                    aria_rowcount: (rows.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: "Conversion".to_owned(),
                            active: cur_sort_col == DetSortCol::Conversion,
                            sort_dir: cur_sort_dir,
                            align_right: false,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DetSortCol::Conversion,
                                    DetSortCol::Conversion.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Cost".to_owned(),
                            active: cur_sort_col == DetSortCol::Cost,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DetSortCol::Cost,
                                    DetSortCol::Cost.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Value".to_owned(),
                            active: cur_sort_col == DetSortCol::Value,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DetSortCol::Value,
                                    DetSortCol::Value.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Margin".to_owned(),
                            active: cur_sort_col == DetSortCol::Margin,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DetSortCol::Margin,
                                    DetSortCol::Margin.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Pass".to_owned(),
                            active: cur_sort_col == DetSortCol::Pass,
                            sort_dir: cur_sort_dir,
                            detail_col: cur_sort_col != DetSortCol::Pass,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DetSortCol::Pass,
                                    DetSortCol::Pass.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Profit".to_owned(),
                            active: cur_sort_col == DetSortCol::Profit,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DetSortCol::Profit,
                                    DetSortCol::Profit.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                    }
                }
                tbody {
                    if vwin.top_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                    }
                    for (offset, row) in rows[vwin.start..vwin.end].iter().cloned().enumerate() {
                        {
                            let row_idx = vwin.start + offset;
                            let total_len = rows.len();
                            let id = row.id.clone();
                            let id_key = row.id.clone();
                            let diff_row_key = format!("{diff_prefix}:{id}");
                            let is_open = selected_id.as_deref() == Some(id.as_str());
                            let is_muted = row.thin || row.profit <= 0.0;
                            let cost_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "cost"));
                            let value_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "value"));
                            let margin_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "margin"));
                            let pass_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "pass"));
                            let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "profit"));

                            rsx! {
                                tr {
                                    id: "conv-row-{row_idx}",
                                    key: "{id}",
                                    tabindex: "0",
                                    aria_rowindex: (row_idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    "data-muted": is_muted.to_string(),
                                    "data-stale": is_stale.to_string(),
                                    onclick: move |_| {
                                        on_select.call(if is_open { None } else { Some(id.clone()) });
                                    },
                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                        &ev,
                                        row_idx,
                                        total_len,
                                        "conv-row",
                                    ) {
                                        Some(BoardRowAction::Activate) => {
                                            on_select.call(if is_open { None } else { Some(id_key.clone()) });
                                        }
                                        Some(BoardRowAction::Close) => on_select.call(None),
                                        None => {}
                                    },
                                    td { class: "max-w-[360px]",
                                        div { class: "flex items-center gap-2 min-w-0",
                                            span { class: "nums text-xs text-muted shrink-0", "{row.ratio}×" }
                                            ItemLabel {
                                                name: row.from_name.clone(),
                                                icon: row.from_icon.clone(),
                                                client: client.clone(),
                                            }
                                            Glyph { kind: GlyphKind::ArrowRight, size: 12, class: "text-faint".to_owned() }
                                            if row.out_qty > 1 {
                                                span { class: "nums text-xs text-muted shrink-0", "{row.out_qty}×" }
                                            }
                                            ItemLabel {
                                                name: row.to_name.clone(),
                                                icon: row.to_icon.clone(),
                                                client: client.clone(),
                                            }
                                            if row.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "Low 24h market depth on input, output, or auxiliary currency.",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            }
                                            if is_stale {
                                                span { class: "sr-only", " (stale)" }
                                            }
                                        }
                                    }
                                    td { class: "text-right",
                                        PriceFigure { value: currency.amount(row.cost), unit: unit.clone(), change_gen: cost_gen, muted: is_muted }
                                    }
                                    td { class: "text-right",
                                        PriceFigure { value: currency.amount(row.value), unit: unit.clone(), change_gen: value_gen, muted: is_muted }
                                    }
                                    td { class: "text-right",
                                        SignedPercent { ratio: row.margin, change_gen: margin_gen, muted: is_muted }
                                    }
                                    td { class: if cur_sort_col == DetSortCol::Pass { "text-right" } else { "board-detail text-right" },
                                        if let Some(pp) = row.pass_profit {
                                            SignedFigure { value: currency.amount(pp), unit: unit.clone(), change_gen: pass_gen, muted: is_muted }
                                        } else {
                                            span { class: "nums text-sm text-faint", "—" }
                                        }
                                    }
                                    td { class: "text-right",
                                        SignedFigure { value: currency.amount(row.profit), unit: unit.clone(), change_gen: profit_gen, muted: is_muted }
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

#[component]
fn RerollTable(
    rows: Arc<[RerollRow]>,
    currency: DisplayCurrency,
    is_stale: bool,
    has_filters: bool,
    vboard: VirtualBoard,
    selected_id: Option<String>,
    client: Option<ApiClient>,
    tab_key: String,
    tab_swapped: bool,
    diff_prefix: String,
    diff_tracker: Signal<LiveDiffTracker>,
    view_key: String,
    first_col_label: &'static str,
    row_id_prefix: &'static str,
    scrollable_parent: bool,
    mut sort_col: Signal<RerollSortCol>,
    mut sort_dir: Signal<SortDir>,
    on_select: EventHandler<Option<String>>,
    on_clear: EventHandler<()>,
    game: Game,
    league: Option<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        return if has_filters {
            rsx! {
                EmptyState {
                    title: "No rerolls match".to_owned(),
                    note: None,
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_clear.call(()),
                        "Clear filters"
                    }
                }
            }
        } else {
            rsx! {
                EmptyState {
                    title: "No reroll data for this league yet".to_owned(),
                    note: None,
                    AlternateLeagueButton { game, current_league: league }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_refresh.call(()),
                        "Refresh"
                    }
                }
            }
        };
    }

    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();

    let unit = currency.unit.to_owned();
    let diff_snap = diff_tracker.read();
    let vwin = if scrollable_parent {
        VirtualWindow::all(rows.len())
    } else {
        vboard.window(rows.len())
    };
    let enter_cls = if tab_swapped {
        "board-tab-settle"
    } else {
        "board-enter"
    };
    let card_cls = if scrollable_parent {
        format!("board-card {enter_cls} overflow-x-auto overflow-y-visible")
    } else {
        format!("board-card {enter_cls} min-h-0 flex-1")
    };

    rsx! {
        for tk in [tab_key] {
            div {
                key: "{tk}",
                class: "{card_cls}",
                "data-vboard": (!scrollable_parent).then(|| vboard.id()),
                onmounted: move |_| {
                    if !scrollable_parent {
                        vboard.measure();
                    }
                },
                table {
                    class: "board",
                    aria_rowcount: (rows.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: first_col_label.to_owned(),
                            active: cur_sort_col == RerollSortCol::Name,
                            sort_dir: cur_sort_dir,
                            align_right: false,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    RerollSortCol::Name,
                                    RerollSortCol::Name.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Cost".to_owned(),
                            active: cur_sort_col == RerollSortCol::Cost,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    RerollSortCol::Cost,
                                    RerollSortCol::Cost.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "EV".to_owned(),
                            active: cur_sort_col == RerollSortCol::Ev,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    RerollSortCol::Ev,
                                    RerollSortCol::Ev.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Margin".to_owned(),
                            active: cur_sort_col == RerollSortCol::Margin,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    RerollSortCol::Margin,
                                    RerollSortCol::Margin.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Pay %".to_owned(),
                            active: cur_sort_col == RerollSortCol::PayChance,
                            sort_dir: cur_sort_dir,
                            detail_col: cur_sort_col != RerollSortCol::PayChance,
                            tip: Some("Share of pool outcomes that individually beat total roll cost.".to_owned()),
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    RerollSortCol::PayChance,
                                    RerollSortCol::PayChance.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Profit".to_owned(),
                            active: cur_sort_col == RerollSortCol::Profit,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    RerollSortCol::Profit,
                                    RerollSortCol::Profit.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                    }
                }
                tbody {
                    if vwin.top_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                    }
                    for (offset, row) in rows[vwin.start..vwin.end].iter().cloned().enumerate() {
                        {
                            let row_idx = vwin.start + offset;
                            let total_len = rows.len();
                            let id = row.id.clone();
                            let id_key = row.id.clone();
                            let diff_row_key = format!("{diff_prefix}:{id}");
                            let is_open = selected_id.as_deref() == Some(id.as_str());
                            let is_muted = row.thin || row.profit <= 0.0;
                            let cost_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "cost"));
                            let value_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "value"));
                            let margin_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "margin"));
                            let pay_tint = diff_snap.tint_class(&view_key, &figure_key(&diff_row_key, "pay"));
                            let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "profit"));

                            rsx! {
                                tr {
                                    id: "{row_id_prefix}-{row_idx}",
                                    key: "{id}",
                                    tabindex: "0",
                                    aria_rowindex: (row_idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    "data-muted": is_muted.to_string(),
                                    "data-stale": is_stale.to_string(),
                                    onclick: move |_| {
                                        on_select.call(if is_open { None } else { Some(id.clone()) });
                                    },
                                    onkeydown: move |ev| {
                                        let action = if scrollable_parent {
                                            handle_board_row_keydown(
                                                &ev,
                                                row_idx,
                                                total_len,
                                                row_id_prefix,
                                            )
                                        } else {
                                            vboard.handle_row_keydown(
                                                &ev,
                                                row_idx,
                                                total_len,
                                                row_id_prefix,
                                            )
                                        };
                                        match action {
                                            Some(BoardRowAction::Activate) => {
                                                on_select.call(if is_open { None } else { Some(id_key.clone()) });
                                            }
                                            Some(BoardRowAction::Close) => on_select.call(None),
                                            None => {}
                                        }
                                    },
                                    td { class: "max-w-[360px]",
                                        div { class: "flex items-center gap-2 min-w-0",
                                            ItemLabel {
                                                name: row.from_name.clone(),
                                                icon: row.from_icon.clone(),
                                                client: client.clone(),
                                            }
                                            span { class: "tag shrink-0", "{row.pool_label}" }
                                            if let Some(badge) = &row.chain_label {
                                                span { class: "tag shrink-0", "{badge}" }
                                            }
                                            if row.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "Low 24h market depth or >= 25% of EV from thin outcomes.",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            } else if row.lottery {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "More than half of expected value comes from one jackpot outcome.",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Lottery"
                                                }
                                            }
                                            if is_stale {
                                                span { class: "sr-only", " (stale)" }
                                            }
                                        }
                                    }
                                    td { class: "text-right",
                                        PriceFigure { value: currency.amount(row.cost), unit: unit.clone(), change_gen: cost_gen, muted: is_muted }
                                    }
                                    td { class: "text-right",
                                        PriceFigure { value: currency.amount(row.value), unit: unit.clone(), change_gen: value_gen, muted: is_muted }
                                    }
                                    td { class: "text-right",
                                        SignedPercent { ratio: row.margin, change_gen: margin_gen, muted: is_muted }
                                    }
                                    td {
                                        class: if cur_sort_col == RerollSortCol::PayChance {
                                            "nums text-right text-sm text-muted"
                                        } else {
                                            "board-detail nums text-right text-sm text-muted"
                                        },
                                        span { class: "{pay_tint}", "{format_probability(row.pays)}" }
                                    }
                                    td { class: "text-right",
                                        SignedFigure { value: currency.amount(row.profit), unit: unit.clone(), change_gen: profit_gen, muted: is_muted }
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

#[component]
fn UniqueReforgeTable(
    rows: Arc<[UniqueReforgeRow]>,
    is_stale: bool,
    #[props(default = false)] refetching: bool,
    has_filters: bool,
    vboard: VirtualBoard,
    selected_id: Option<String>,
    client: Option<ApiClient>,
    tab_key: String,
    tab_swapped: bool,
    diff_prefix: String,
    diff_tracker: Signal<LiveDiffTracker>,
    view_key: String,
    mut sort_col: Signal<UniqueReforgeSortCol>,
    mut sort_dir: Signal<SortDir>,
    on_select: EventHandler<Option<String>>,
    on_clear: EventHandler<()>,
    game: Game,
    league: Option<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        return if has_filters {
            rsx! {
                EmptyState {
                    title: "No 3→1 unique savings match".to_owned(),
                    note: None,
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_clear.call(()),
                        "Clear filters"
                    }
                }
            }
        } else {
            rsx! {
                EmptyState {
                    title: "No 3→1 unique data for this league yet".to_owned(),
                    note: None,
                    AlternateLeagueButton { game, current_league: league }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_refresh.call(()),
                        "Refresh"
                    }
                }
            }
        };
    }

    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();

    let diff_snap = diff_tracker.read();
    let vwin = vboard.window(rows.len());
    let enter_cls = if tab_swapped {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    rsx! {
        for tk in [tab_key] {
            div {
                key: "{tk}",
                class: if refetching {
                    "board-card short-vp-board refetch-dim-wrap refetch-dim {enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1"
                } else {
                    "board-card short-vp-board refetch-dim-wrap {enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1"
                },
                aria_busy: refetching.to_string(),
                "data-vboard": vboard.id(),
                "data-vboard-row-h": "48",
                onmounted: move |_| vboard.measure(),
                table {
                    class: "board",
                    aria_rowcount: (rows.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: "Unique".to_owned(),
                            active: cur_sort_col == UniqueReforgeSortCol::Unique,
                            sort_dir: cur_sort_dir,
                            align_right: false,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    UniqueReforgeSortCol::Unique,
                                    UniqueReforgeSortCol::Unique.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Floor".to_owned(),
                            active: cur_sort_col == UniqueReforgeSortCol::Floor,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    UniqueReforgeSortCol::Floor,
                                    UniqueReforgeSortCol::Floor.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "2× Reforge".to_owned(),
                            active: cur_sort_col == UniqueReforgeSortCol::ReforgeCost,
                            sort_dir: cur_sort_dir,
                            tip: Some("Cost of 2 extra uncorrupted copies sacrificed in the Reforging Bench to reroll explicit mods.".to_owned()),
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    UniqueReforgeSortCol::ReforgeCost,
                                    UniqueReforgeSortCol::ReforgeCost.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Saved %".to_owned(),
                            active: cur_sort_col == UniqueReforgeSortCol::SavedPct,
                            sort_dir: cur_sort_dir,
                            detail_col: cur_sort_col != UniqueReforgeSortCol::SavedPct,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    UniqueReforgeSortCol::SavedPct,
                                    UniqueReforgeSortCol::SavedPct.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Listings".to_owned(),
                            active: cur_sort_col == UniqueReforgeSortCol::Listings,
                            sort_dir: cur_sort_dir,
                            detail_col: cur_sort_col != UniqueReforgeSortCol::Listings,
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    UniqueReforgeSortCol::Listings,
                                    UniqueReforgeSortCol::Listings.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "vs. 1 Div".to_owned(),
                            active: cur_sort_col == UniqueReforgeSortCol::VsDivine,
                            sort_dir: cur_sort_dir,
                            tip: Some("Divine Orb saved per reroll compared to spending 1 Divine Orb (1.00 div − 2× floor).".to_owned()),
                            onclick: move |()| {
                                let (col, dir) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    UniqueReforgeSortCol::VsDivine,
                                    UniqueReforgeSortCol::VsDivine.default_dir(),
                                );
                                sort_col.set(col);
                                sort_dir.set(dir);
                                vboard.reset();
                            },
                        }
                    }
                }
                tbody {
                    if vwin.top_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                    }
                    for (offset, row) in rows[vwin.start..vwin.end].iter().cloned().enumerate() {
                        {
                            let row_idx = vwin.start + offset;
                            let total_len = rows.len();
                            let id = row.id.clone();
                            let id_key = row.id.clone();
                            let diff_row_key = format!("{diff_prefix}:{id}");
                            let is_open = selected_id.as_deref() == Some(id.as_str());
                            let is_muted = row.thin;
                            let icon_src = match (row.icon.as_deref(), client.as_ref()) {
                                (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
                                _ => None,
                            };
                            let show_base = row
                                .base_type
                                .as_deref()
                                .is_some_and(|bt| !bt.is_empty() && bt != row.name);
                            let cat_lbl = unique_category_label(&row.category);
                            let name_cls = if is_muted {
                                "row-primary truncate text-faint"
                            } else {
                                "row-primary truncate text-unique-text"
                            };

                            rsx! {
                                tr {
                                    id: "unique-reforge-row-{row_idx}",
                                    key: "{id}",
                                    tabindex: "0",
                                    aria_rowindex: (row_idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    "data-muted": is_muted.to_string(),
                                    "data-stale": is_stale.to_string(),
                                    onclick: move |_| {
                                        on_select.call(if is_open { None } else { Some(id.clone()) });
                                    },
                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                        &ev,
                                        row_idx,
                                        total_len,
                                        "unique-reforge-row",
                                    ) {
                                        Some(BoardRowAction::Activate) => {
                                            on_select.call(if is_open { None } else { Some(id_key.clone()) });
                                        }
                                        Some(BoardRowAction::Close) => on_select.call(None),
                                        None => {}
                                    },
                                    td { class: "max-w-[380px]",
                                        div { class: "flex items-center gap-2 min-w-0",
                                            if let Some(src) = icon_src {
                                                ItemIcon {
                                                    src,
                                                    size: 20,
                                                    lazy: true,
                                                    class: "h-5 w-5".to_owned(),
                                                }
                                            }
                                            div { class: "min-w-0 flex-1",
                                                div { class: "flex items-center gap-2 min-w-0",
                                                    span { class: "{name_cls}", title: "{row.name}", "{row.name}" }
                                                    span { class: "tag shrink-0", "{cat_lbl}" }
                                                    if row.thin {
                                                        span {
                                                            class: "tag tag-warn shrink-0",
                                                            title: "Fewer than 5 uncorrupted listings on poe.ninja.",
                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                            "Thin"
                                                        }
                                                    }
                                                }
                                                if show_base && let Some(ref bt) = row.base_type {
                                                    div {
                                                        class: if is_muted {
                                                            "truncate text-xs text-faint"
                                                        } else {
                                                            "truncate text-xs text-muted"
                                                        },
                                                        "{bt}"
                                                    }
                                                }
                                            }
                                            if is_stale {
                                                span { class: "sr-only", " (stale)" }
                                            }
                                        }
                                    }
                                    td { class: "text-right",
                                        PriceFigure {
                                            value: row.floor_divine,
                                            unit: "div".to_owned(),
                                            muted: is_muted,
                                            change_gen: diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "floor")),
                                        }
                                    }
                                    td { class: "text-right",
                                        PriceFigure {
                                            value: row.reforge_cost_divine,
                                            unit: "div".to_owned(),
                                            muted: is_muted,
                                            change_gen: diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "reforge")),
                                        }
                                    }
                                    td { class: if cur_sort_col == UniqueReforgeSortCol::SavedPct { "text-right" } else { "board-detail text-right" },
                                        SignedPercent {
                                            ratio: row.savings_pct / 100.0,
                                            muted: is_muted,
                                            change_gen: diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "pct")),
                                        }
                                    }
                                    td {
                                        class: if cur_sort_col == UniqueReforgeSortCol::Listings {
                                            "nums text-right text-sm"
                                        } else {
                                            "board-detail nums text-right text-sm"
                                        },
                                        if let Some(count) = row.listings {
                                            span {
                                                class: if is_muted { "text-faint" } else { "text-muted" },
                                                "{format_int(u64::try_from(count).unwrap_or(0))}"
                                            }
                                        } else {
                                            span { class: "text-faint", "—" }
                                        }
                                    }
                                    td { class: "text-right",
                                        SignedFigure {
                                            value: row.divine_savings,
                                            unit: "div".to_owned(),
                                            muted: is_muted,
                                            change_gen: diff_snap.gen_for(&view_key, &figure_key(&diff_row_key, "savings")),
                                        }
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

#[component]
fn UniqueReforgeDetailPane(
    row: UniqueReforgeRow,
    currency: DisplayCurrency,
    #[props(default = None)] phase: Option<PresencePhase>,
    onclose: EventHandler<()>,
) -> Element {
    let has_base_unit = currency.divine_worth.is_some() && currency.unit != "div";
    let cat_lbl = unique_category_label(&row.category).to_owned();
    let listings_str = row.listings.map_or_else(
        || "—".to_owned(),
        |n| format_int(u64::try_from(n).unwrap_or(0)),
    );
    let stats = vec![
        WindowStat {
            label: "Category".to_owned(),
            value: cat_lbl,
        },
        WindowStat {
            label: "Base".to_owned(),
            value: row.base_type.clone().unwrap_or_else(|| "—".to_owned()),
        },
        WindowStat {
            label: "Listings".to_owned(),
            value: listings_str.clone(),
        },
    ];

    rsx! {
        DetailPane {
            title: row.name.clone(),
            swap_key: Some(row.id.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Reroll vs. Divine" }
                    if row.thin {
                        span {
                            class: "tag tag-warn",
                            title: "Fewer than 5 uncorrupted listings on poe.ninja.",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            "Thin"
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Savings / Reroll" }
                    div { class: "text-right",
                        SignedFigure {
                            value: row.divine_savings,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                            muted: row.thin,
                        }
                        if has_base_unit {
                            div { class: "nums text-xs text-muted",
                                "{format_signed(currency.amount(row.divine_savings))} {currency.unit}"
                            }
                        }
                    }
                }
                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-buy", "1" }
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "truncate text-sm text-value", "2× {row.name}" }
                        }
                        PriceFigure {
                            value: row.reforge_cost_divine,
                            unit: "div".to_owned(),
                            size: FigureSize::Base,
                        }
                    }
                    li { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-muted", "2" }
                            span { class: "label-sc", "Reforge" }
                            span { class: "truncate text-sm text-body", "3× uncorrupted → 1× rerolled" }
                        }
                        span { class: "nums text-xs text-muted shrink-0", "3→1" }
                    }
                    li { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-muted", "3" }
                            span { class: "label-sc", "Compare" }
                            span { class: "truncate text-sm text-body", "1× Divine Orb" }
                        }
                        PriceFigure {
                            value: 1.0,
                            unit: "div".to_owned(),
                            size: FigureSize::Base,
                        }
                    }
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Floor (1×)" }
                        dd {
                            PriceFigure {
                                value: row.floor_divine,
                                unit: "div".to_owned(),
                                size: FigureSize::Base,
                                muted: row.thin,
                            }
                            if has_base_unit {
                                div { class: "nums text-xs text-muted",
                                    "{format_amount(currency.amount(row.floor_divine))} {currency.unit}"
                                }
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "2× Reforge" }
                        dd {
                            PriceFigure {
                                value: row.reforge_cost_divine,
                                unit: "div".to_owned(),
                                size: FigureSize::Base,
                                muted: row.thin,
                            }
                            if has_base_unit {
                                div { class: "nums text-xs text-muted",
                                    "{format_amount(currency.amount(row.reforge_cost_divine))} {currency.unit}"
                                }
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Saved %" }
                        dd {
                            SignedPercent {
                                ratio: row.savings_pct / 100.0,
                                size: FigureSize::Base,
                                muted: row.thin,
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Listings" }
                        dd { class: "nums text-sm text-value", "{listings_str}" }
                    }
                }
            }
        }
    }
}

#[component]
fn ConversionDetailPane(
    row: ConversionRow,
    currency: DisplayCurrency,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = currency.unit.to_owned();
    let profit_base = currency.amount(row.profit);
    let div_equiv = currency
        .divine_worth
        .and_then(|dw| format_divine_equiv(profit_base, dw.currency, Some(dw)));
    let stats = vec![
        WindowStat {
            label: "Venue".to_owned(),
            value: venue_label(row.venue).to_owned(),
        },
        WindowStat {
            label: "Steps".to_owned(),
            value: row.steps.to_string(),
        },
        WindowStat {
            label: if row.out_qty > 1 {
                "Batches".to_owned()
            } else {
                "Outputs".to_owned()
            },
            value: format_int(row.outputs),
        },
    ];

    let craft_step_num = 2 + row.aux.len();
    let sell_step_num = craft_step_num + 1;

    let title = if row.out_qty > 1 {
        format!(
            "{}× {} → {}× {}",
            row.ratio, row.from_name, row.out_qty, row.to_name
        )
    } else {
        format!("{}× {} → {}", row.ratio, row.from_name, row.to_name)
    };
    let sell_label = if row.out_qty > 1 {
        format!("{}× {}", row.out_qty, row.to_name)
    } else {
        row.to_name.clone()
    };
    let faustus_data = conversion_ratios(&row);

    rsx! {
        DetailPane {
            title,
            swap_key: Some(row.id.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Do this" }
                    if row.thin {
                        span { class: "tag tag-warn",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            "Thin"
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc",
                        if row.out_qty > 1 { "Profit / Batch" } else { "Profit / Output" }
                    }
                    div { class: "text-right",
                        SignedFigure {
                            value: profit_base,
                            unit: unit.clone(),
                            size: FigureSize::Glance,
                            muted: row.thin || row.profit <= 0.0,
                        }
                        if let Some(div_txt) = div_equiv {
                            div { class: "nums text-xs text-muted", "{div_txt}" }
                        }
                    }
                }
                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-buy", "1" }
                                span { class: "label-sc text-buy", "Buy" }
                                span { class: "truncate text-sm text-value", "{row.ratio}× {row.from_name}" }
                            }
                            if row.buy.market_id > 0 {
                                {
                                    let mid = row.buy.market_id;
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "link mt-0.5 text-xs",
                                            onclick: move |_| {
                                                on_navigate.call(MarketNavTarget {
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
                        PriceFigure { value: currency.amount(row.input_cost), unit: unit.clone(), size: FigureSize::Base }
                    }
                    for (idx, aux) in row.aux.iter().enumerate() {
                        li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                            div { class: "min-w-0",
                                div { class: "flex items-center gap-2 min-w-0",
                                    span { class: "nums text-xs font-medium text-buy", "{idx + 2}" }
                                    span { class: "label-sc text-buy", "Buy" }
                                    span { class: "truncate text-sm text-value", "{aux.qty}× {aux.name}" }
                                }
                                if aux.quote.market_id > 0 {
                                    {
                                        let mid = aux.quote.market_id;
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                class: "link mt-0.5 text-xs",
                                                onclick: move |_| {
                                                    on_navigate.call(MarketNavTarget {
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
                            PriceFigure { value: currency.amount(aux.cost), unit: unit.clone(), size: FigureSize::Base }
                        }
                    }
                    li { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-muted", "{craft_step_num}" }
                            span { class: "label-sc", "{venue_label(row.venue)}" }
                            span { class: "truncate text-sm text-body", "{row.from_name} → {row.to_name}" }
                        }
                        span { class: "nums text-xs text-muted shrink-0", "{row.steps}×" }
                    }
                    li { class: "step-sell flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-sell", "{sell_step_num}" }
                                span { class: "label-sc text-sell", "Sell" }
                                span { class: "truncate text-sm text-value", "{sell_label}" }
                            }
                            if row.sell.market_id > 0 {
                                {
                                    let mid = row.sell.market_id;
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "link mt-0.5 text-xs",
                                            onclick: move |_| {
                                                on_navigate.call(MarketNavTarget {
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
                        PriceFigure { value: currency.amount(row.value), unit: unit.clone(), size: FigureSize::Base }
                    }
                }
            }

            if let Some(ratios) = faustus_data {
                FaustusRatioSection {
                    data: ratios,
                    muted: row.thin || row.profit <= 0.0,
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Pass Cost" }
                        dd { PriceFigure { value: currency.amount(row.pass_cost), unit: unit.clone(), size: FigureSize::Base } }
                    }
                    if let Some(pp) = row.pass_profit {
                        div {
                            dt { class: "label-sc",
                                Tip {
                                    label: "Pass Profit".to_owned(),
                                    detail: market_jargon_tip("Pass Profit")
                                        .unwrap_or_default()
                                        .to_owned(),
                                }
                            }
                            dd { SignedFigure { value: currency.amount(pp), unit: unit.clone(), size: FigureSize::Base, muted: row.thin || pp <= 0.0 } }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Buy Cap" }
                        dd { PriceFigure { value: currency.amount(row.buy_cap), unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Sell Cap" }
                        dd { PriceFigure { value: currency.amount(row.sell_cap), unit: unit.clone(), size: FigureSize::Base } }
                    }
                    if let Some(gold_spent) = row.gold.gold {
                        div {
                            dt { class: "label-sc", "Gold" }
                            dd { class: "nums text-sm text-value", "{format_int(gold_spent)} g" }
                        }
                        if let Some(p10k) = row.gold.profit_per_10k_gold {
                            div {
                                dt { class: "label-sc",
                                    Tip {
                                        label: "Profit / 10k Gold".to_owned(),
                                        detail: market_jargon_tip("Profit / 10k Gold")
                                            .unwrap_or_default()
                                            .to_owned(),
                                    }
                                }
                                dd { SignedFigure { value: currency.amount(p10k), unit: unit.clone(), size: FigureSize::Base, muted: row.thin || p10k <= 0.0 } }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn RerollDetailPane(
    row: RerollRow,
    currency: DisplayCurrency,
    budget: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = currency.unit.to_owned();
    let faustus_data = reroll_ratios(&row, budget);
    let profit_base = currency.amount(row.profit);
    let div_equiv = currency
        .divine_worth
        .and_then(|dw| format_divine_equiv(profit_base, dw.currency, Some(dw)));
    let stats = vec![
        WindowStat {
            label: "Pool".to_owned(),
            value: format!("{} outcomes", row.pool_size),
        },
        WindowStat {
            label: "Pay %".to_owned(),
            value: format_probability(row.pays),
        },
        WindowStat {
            label: "Venue".to_owned(),
            value: venue_label(row.venue).to_owned(),
        },
    ];

    let mut step_num = 1usize;
    let first_num = step_num;
    step_num += 1;
    let chain_step_num = if row.chained {
        let n = step_num;
        step_num += 1;
        Some(n)
    } else {
        None
    };
    let aux_start = step_num;
    step_num += row.aux.len();
    let roll_step_num = step_num;

    rsx! {
        DetailPane {
            title: format!("{} ({})", row.from_name, row.pool_label),
            swap_key: Some(row.id.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "flex items-center gap-1.5",
                        if row.thin {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Thin"
                            }
                        } else if row.lottery {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Lottery"
                            }
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Expected Profit" }
                    div { class: "text-right",
                        SignedFigure {
                            value: profit_base,
                            unit: unit.clone(),
                            size: FigureSize::Glance,
                            muted: row.thin || row.profit <= 0.0,
                        }
                        if let Some(div_txt) = div_equiv {
                            div { class: "nums text-xs text-muted", "{div_txt}" }
                        }
                    }
                }
                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-buy", "{first_num}" }
                                span { class: "label-sc text-buy", "Buy" }
                                span { class: "truncate text-sm text-value", "{row.ratio}× {row.from_name}" }
                            }
                            if row.buy.market_id > 0 {
                                {
                                    let mid = row.buy.market_id;
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "link mt-0.5 text-xs",
                                            onclick: move |_| {
                                                on_navigate.call(MarketNavTarget {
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
                        PriceFigure { value: currency.amount(row.input_cost), unit: unit.clone(), size: FigureSize::Base }
                    }
                    if let Some(n) = chain_step_num {
                        li { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-muted", "{n}" }
                                span { class: "label-sc", "Upgrade" }
                                span { class: "truncate text-sm text-body", "→ {row.target_name}" }
                            }
                        }
                    }
                    for (idx, aux) in row.aux.iter().enumerate() {
                        li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                            div { class: "min-w-0",
                                div { class: "flex items-center gap-2 min-w-0",
                                    span { class: "nums text-xs font-medium text-buy", "{aux_start + idx}" }
                                    span { class: "label-sc text-buy", "Buy" }
                                    span { class: "truncate text-sm text-value", "{aux.qty}× {aux.name}" }
                                }
                                if aux.quote.market_id > 0 {
                                    {
                                        let mid = aux.quote.market_id;
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                class: "link mt-0.5 text-xs",
                                                onclick: move |_| {
                                                    on_navigate.call(MarketNavTarget {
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
                            PriceFigure { value: currency.amount(aux.cost), unit: unit.clone(), size: FigureSize::Base }
                        }
                    }
                    li { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-muted", "{roll_step_num}" }
                            span { class: "label-sc", "Roll EV" }
                            span { class: "truncate text-sm text-value", "{row.pool_label}" }
                        }
                        PriceFigure { value: currency.amount(row.value), unit: unit.clone(), size: FigureSize::Base }
                    }
                }
            }

            if let Some(ratios) = faustus_data {
                FaustusRatioSection {
                    data: ratios,
                    muted: row.thin || row.profit <= 0.0,
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Margin" }
                        dd { SignedPercent { ratio: row.margin, size: FigureSize::Base, muted: row.thin || row.profit <= 0.0 } }
                    }
                    div {
                        dt { class: "label-sc", "Unpriced" }
                        dd { class: "nums text-sm text-value", "{row.unpriced}/{row.pool_size}" }
                    }
                    if let Some(gold_spent) = row.gold.gold {
                        div {
                            dt { class: "label-sc", "Gold" }
                            dd { class: "nums text-sm text-value", "{format_int(gold_spent)} g" }
                        }
                        if let Some(p10k) = row.gold.profit_per_10k_gold {
                            div {
                                dt { class: "label-sc",
                                    Tip {
                                        label: "Profit / 10k Gold".to_owned(),
                                        detail: market_jargon_tip("Profit / 10k Gold")
                                            .unwrap_or_default()
                                            .to_owned(),
                                    }
                                }
                                dd { SignedFigure { value: currency.amount(p10k), unit: unit.clone(), size: FigureSize::Base, muted: row.thin || p10k <= 0.0 } }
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
    fn display_currency_scales_by_divine_worth_and_falls_back_to_div() {
        let chaos = DisplayCurrency::from_divine_worth(Some(DivineWorth {
            currency: PricingCurrency::Chaos,
            rate: 150.0,
        }));
        assert_eq!(chaos.unit, "c");
        assert!((chaos.amount(0.1) - 15.0).abs() < 1.0e-9);

        let ex = DisplayCurrency::from_divine_worth(Some(DivineWorth {
            currency: PricingCurrency::Exalted,
            rate: 80.0,
        }));
        assert_eq!(ex.unit, "ex");
        assert!((ex.amount(0.5) - 40.0).abs() < 1.0e-9);

        let fallback = DisplayCurrency::from_divine_worth(None);
        assert_eq!(fallback.unit, "div");
        assert!((fallback.amount(2.5) - 2.5).abs() < 1.0e-9);

        let unknown = DisplayCurrency::from_divine_worth(Some(DivineWorth {
            currency: PricingCurrency::Unknown,
            rate: 120.0,
        }));
        assert_eq!(unknown.unit, "div");
        assert_eq!(unknown.divine_worth, None);
        assert!((unknown.amount(2.5) - 2.5).abs() < 1.0e-9);
    }

    #[test]
    fn unique_category_labels_map_all_poe2_unique_overviews() {
        assert_eq!(unique_category_label("UniqueArmours"), "Armours");
        assert_eq!(unique_category_label("UniqueWeapons"), "Weapons");
        assert_eq!(unique_category_label("UniqueAccessories"), "Accessories");
        assert_eq!(unique_category_label("UniqueFlasks"), "Flasks");
        assert_eq!(unique_category_label("UniqueCharms"), "Charms");
        assert_eq!(unique_category_label("UniqueJewels"), "Jewels");
        assert_eq!(unique_category_label("UniqueTablets"), "Tablets");
    }

    #[test]
    fn poe2_reforge_tab_groups_cover_every_tab_exactly_once() {
        let mut seen = Vec::new();
        for (heading, items) in POE2_REFORGE_TAB_GROUPS {
            assert_ne!(*heading, "");
            assert_ne!(*items, []);
            for &tab in *items {
                assert!(
                    !seen.contains(&tab),
                    "duplicate PoE 2 reforge tab {tab:?} in POE2_REFORGE_TAB_GROUPS"
                );
                assert_eq!(Poe2Tab::from_key(tab.key()), Some(tab));
                seen.push(tab);
            }
        }
        assert_eq!(seen.len(), Poe2Tab::ALL.len());
        for tab in Poe2Tab::ALL {
            assert!(
                seen.contains(&tab),
                "missing PoE 2 reforge tab {tab:?} from POE2_REFORGE_TAB_GROUPS"
            );
        }
    }
}

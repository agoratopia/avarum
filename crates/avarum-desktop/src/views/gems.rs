//! PoE 1 Gems crafting & EV views (Best, Vaal, Doryani, Quality, Vendor Flip,
//! Levelling, Divine Font by colour & pick, and Wild Brambleback).

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::api::BoardEventKind;
use avarum_core::gems::{
    CorruptOutcome, CorruptResult, CorruptState, DoryaniKind, GemCorruptKind, GemPrice, GemWayKind,
    GemWaySummary, GemsBoards,
};
use avarum_core::trade_query::CraftTradeTarget;
use avarum_core::{Game, GemColour};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::floor_verify::{FloorHeadlineMode, FloorLegRole, FloorLegSpec};
use crate::format::{
    format_amount, format_exact_probability, format_gem_xp, format_probability, format_signed,
    format_signed_int, format_timestamp_freshness,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::floor_verify_panel::FloorVerifySection;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize,
    FreshnessNote, LeagueUnavailableState, PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS,
    SignedFigure, SkeletonBoard, SocketColor, SocketRing, SortDir, SortableColHead, SwitchToggle,
    WindowStat, cmp_f64, cmp_opt_f64, cmp_str_ci, next_sort_state, use_debounced_query,
    use_presence_value, use_virtual_board,
};
use crate::ui::tablist::{GroupedTabSelector, SegmentedTablist, TabGroup, TabItem};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum GemsSortCol {
    Gem,
    Method,
    Cost,
    Rate,
    #[default]
    Profit,
}

impl GemsSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Gem | Self::Method => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GemTab {
    Rollup,
    Vaal,
    Doryani,
    Quality,
    VendorFlip,
    Level,
    FontColour,
    FontPick,
    Brambleback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopGemTab {
    Rollup,
    Vaal,
    Doryani,
    Quality,
    VendorFlip,
    Level,
    Font,
    Brambleback,
}

impl TopGemTab {
    const ALL: [Self; 8] = [
        Self::Rollup,
        Self::Vaal,
        Self::Doryani,
        Self::Quality,
        Self::VendorFlip,
        Self::Level,
        Self::Font,
        Self::Brambleback,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Rollup => "rollup",
            Self::Vaal => "vaal",
            Self::Doryani => "doryani",
            Self::Quality => "quality",
            Self::VendorFlip => "vendor-flip",
            Self::Level => "level",
            Self::Font => "font",
            Self::Brambleback => "brambleback",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Rollup => "Best",
            Self::Vaal => "Vaal",
            Self::Doryani => "Doryani",
            Self::Quality => "Quality",
            Self::VendorFlip => "Vendor Flip",
            Self::Level => "Levelling",
            Self::Font => "Divine Font",
            Self::Brambleback => "Brambleback",
        }
    }
}

/// Semantic groupings for the 8 PoE 1 gem boards so the toolbar avoids an
/// overflowing flat pill wall.
const GEM_TAB_GROUPS: &[(&str, &[TopGemTab])] = &[
    ("Overview", &[TopGemTab::Rollup]),
    ("Corruption", &[TopGemTab::Vaal, TopGemTab::Doryani]),
    (
        "Quality & Levelling",
        &[TopGemTab::Quality, TopGemTab::Level, TopGemTab::VendorFlip],
    ),
    (
        "Labyrinth & Beasts",
        &[TopGemTab::Font, TopGemTab::Brambleback],
    ),
];

fn gem_tab_groups() -> Vec<TabGroup> {
    GEM_TAB_GROUPS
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontSubTab {
    Colour,
    Pick,
}

#[derive(Clone, PartialEq)]
struct GemDisplayRow {
    row_key: String,
    name: String,
    subtitle: String,
    cost: f64,
    rate: Option<f64>,
    profit: f64,
    thin: bool,
    lottery: bool,
    colour: Option<GemColour>,
}

fn resolve_gem_index(board: &GemsBoards, tab: GemTab, key: &str) -> Option<usize> {
    match tab {
        GemTab::Rollup => board.gem.iter().position(|r| r.base == key),
        GemTab::Vaal => board
            .vaal
            .iter()
            .position(|r| format!("{}:{}", r.gem, r.start.variant) == key),
        GemTab::Doryani => board
            .doryani
            .iter()
            .position(|r| format!("{:?}:{}:{}", r.kind, r.gem, r.start.variant) == key),
        GemTab::Quality => board
            .quality
            .iter()
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
        GemTab::VendorFlip => board
            .vendor_flip
            .iter()
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
        GemTab::Level => board
            .level
            .iter()
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
        GemTab::FontColour => board
            .colour
            .iter()
            .position(|r| format!("{}:{}/{}", r.colour.as_str(), r.level, r.quality) == key),
        GemTab::FontPick => board
            .pick
            .iter()
            .position(|r| format!("{}:{}", r.base.gem, r.base.variant) == key),
        GemTab::Brambleback => board
            .brambleback
            .iter()
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
    }
}

const fn socket_color(colour: GemColour) -> SocketColor {
    match colour {
        GemColour::Red => SocketColor::Red,
        GemColour::Green => SocketColor::Green,
        GemColour::Blue => SocketColor::Blue,
    }
}

const fn way_label(kind: GemWayKind) -> &'static str {
    match kind {
        GemWayKind::Vaal => "Vaal",
        GemWayKind::Level => "Level",
        GemWayKind::Quality => "20% Quality",
        GemWayKind::VendorFlip => "Vendor Flip",
        GemWayKind::Pick => "Font Pick",
        GemWayKind::Brambleback => "Brambleback",
        GemWayKind::Doryani => "Doryani",
        GemWayKind::Unknown => "Other",
    }
}

fn near_eq(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1.0e-5
}

fn match_way_row<T>(
    rows: &[T],
    gem_matches: impl Fn(&T) -> bool,
    label_matches: impl Fn(&T) -> bool,
    figures_match: impl Fn(&T) -> bool,
) -> Option<&T> {
    rows.iter()
        .find(|r| gem_matches(r) && label_matches(r) && figures_match(r))
        .or_else(|| rows.iter().find(|r| gem_matches(r) && label_matches(r)))
        .or_else(|| rows.iter().find(|r| gem_matches(r)))
}

fn find_gem_way_target(
    board: &GemsBoards,
    way: &GemWaySummary,
) -> (TopGemTab, Option<FontSubTab>, Option<String>) {
    match way.kind {
        GemWayKind::Vaal => {
            let key = match_way_row(
                &board.vaal,
                |r| r.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.cost, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{}:{}", r.gem, r.start.variant));
            (TopGemTab::Vaal, None, key)
        }
        GemWayKind::Doryani => {
            let key = match_way_row(
                &board.doryani,
                |r| r.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.cost, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{:?}:{}:{}", r.kind, r.gem, r.start.variant));
            (TopGemTab::Doryani, None, key)
        }
        GemWayKind::Quality => {
            let key = match_way_row(
                &board.quality,
                |r| r.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.cost, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant));
            (TopGemTab::Quality, None, key)
        }
        GemWayKind::VendorFlip => {
            let key = match_way_row(
                &board.vendor_flip,
                |r| r.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.cost, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant));
            (TopGemTab::VendorFlip, None, key)
        }
        GemWayKind::Level => {
            let key = match_way_row(
                &board.level,
                |r| r.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.from.chaos, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant));
            (TopGemTab::Level, None, key)
        }
        GemWayKind::Pick => {
            let key = match_way_row(
                &board.pick,
                |r| r.best.gem == way.gem || r.base.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.base.chaos, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{}:{}", r.base.gem, r.base.variant));
            (TopGemTab::Font, Some(FontSubTab::Pick), key)
        }
        GemWayKind::Brambleback => {
            let key = match_way_row(
                &board.brambleback,
                |r| r.gem == way.gem,
                |r| r.way_label() == way.label,
                |r| near_eq(r.cost, way.cost) && near_eq(r.profit, way.profit),
            )
            .map(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant));
            (TopGemTab::Brambleback, None, key)
        }
        GemWayKind::Unknown => (TopGemTab::Rollup, None, None),
    }
}

fn visible_position_in_gem_tab(
    board: &GemsBoards,
    tab: GemTab,
    key: &str,
    show_thin: bool,
) -> Option<usize> {
    match tab {
        GemTab::Rollup => board
            .gem
            .iter()
            .filter(|r| show_thin || !r.best.thin)
            .position(|r| r.base == key),
        GemTab::Vaal => board
            .vaal
            .iter()
            .filter(|r| show_thin || !r.result.thin)
            .position(|r| format!("{}:{}", r.gem, r.start.variant) == key),
        GemTab::Doryani => board
            .doryani
            .iter()
            .filter(|r| show_thin || !r.result.thin)
            .position(|r| format!("{:?}:{}:{}", r.kind, r.gem, r.start.variant) == key),
        GemTab::Quality => board
            .quality
            .iter()
            .filter(|r| show_thin || !r.thin)
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
        GemTab::VendorFlip => board
            .vendor_flip
            .iter()
            .filter(|r| show_thin || !r.thin)
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
        GemTab::Level => board
            .level
            .iter()
            .filter(|r| show_thin || !r.thin)
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
        GemTab::FontColour => board
            .colour
            .iter()
            .filter(|r| show_thin || !r.thin)
            .position(|r| format!("{}:{}/{}", r.colour.as_str(), r.level, r.quality) == key),
        GemTab::FontPick => board
            .pick
            .iter()
            .filter(|r| show_thin || !r.thin)
            .position(|r| format!("{}:{}", r.base.gem, r.base.variant) == key),
        GemTab::Brambleback => board
            .brambleback
            .iter()
            .filter(|r| show_thin || !r.thin)
            .position(|r| format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant) == key),
    }
}

fn visible_count_in_gem_tab(board: &GemsBoards, tab: GemTab, show_thin: bool) -> usize {
    match tab {
        GemTab::Rollup => board
            .gem
            .iter()
            .filter(|r| show_thin || !r.best.thin)
            .count(),
        GemTab::Vaal => board
            .vaal
            .iter()
            .filter(|r| show_thin || !r.result.thin)
            .count(),
        GemTab::Doryani => board
            .doryani
            .iter()
            .filter(|r| show_thin || !r.result.thin)
            .count(),
        GemTab::Quality => board
            .quality
            .iter()
            .filter(|r| show_thin || !r.thin)
            .count(),
        GemTab::VendorFlip => board
            .vendor_flip
            .iter()
            .filter(|r| show_thin || !r.thin)
            .count(),
        GemTab::Level => board.level.iter().filter(|r| show_thin || !r.thin).count(),
        GemTab::FontColour => board.colour.iter().filter(|r| show_thin || !r.thin).count(),
        GemTab::FontPick => board.pick.iter().filter(|r| show_thin || !r.thin).count(),
        GemTab::Brambleback => board
            .brambleback
            .iter()
            .filter(|r| show_thin || !r.thin)
            .count(),
    }
}

const fn doryani_label(kind: DoryaniKind) -> &'static str {
    match kind {
        DoryaniKind::VaalThenDoryani => "Vaal → Doryani",
        DoryaniKind::QualityVaalDoryani => "20 GCP → Vaal → Doryani",
    }
}

fn format_corrupt_state(state: CorruptState) -> String {
    match state {
        CorruptState::Destroyed => "Destroyed".to_owned(),
        CorruptState::Gem {
            vaal,
            level,
            quality,
        } => {
            if vaal {
                format!("Vaal {level}/{quality}c")
            } else {
                format!("{level}/{quality}c")
            }
        }
    }
}

fn format_listings_suffix(listings: Option<i64>) -> String {
    listings.map_or_else(String::new, |l| {
        format!(" · {} listed", format_signed_int(l))
    })
}

fn gems_figure_snapshot(board: &GemsBoards) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut push = |tab: GemTab, key: String, cost: f64, rate: Option<f64>, profit: f64| {
        let id = format!("{tab:?}:{key}");
        map.insert(figure_key(&id, "cost"), format_amount(cost));
        if let Some(r) = rate {
            map.insert(figure_key(&id, "rate"), format_signed(r));
        } else if tab == GemTab::Level {
            map.insert(figure_key(&id, "rate"), String::new());
        }
        map.insert(figure_key(&id, "profit"), format_signed(profit));
    };
    for r in &board.gem {
        push(
            GemTab::Rollup,
            r.base.clone(),
            r.best.cost,
            None,
            r.best.profit,
        );
    }
    for r in &board.vaal {
        push(
            GemTab::Vaal,
            format!("{}:{}", r.gem, r.start.variant),
            r.cost,
            None,
            r.profit,
        );
    }
    for r in &board.doryani {
        push(
            GemTab::Doryani,
            format!("{:?}:{}:{}", r.kind, r.gem, r.start.variant),
            r.cost,
            None,
            r.profit,
        );
    }
    for r in &board.quality {
        push(
            GemTab::Quality,
            format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
            r.cost,
            None,
            r.profit,
        );
    }
    for r in &board.vendor_flip {
        push(
            GemTab::VendorFlip,
            format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
            r.cost,
            None,
            r.profit,
        );
    }
    for r in &board.level {
        push(
            GemTab::Level,
            format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
            r.from.chaos,
            r.rate,
            r.profit,
        );
    }
    for r in &board.colour {
        push(
            GemTab::FontColour,
            format!("{}:{}/{}", r.colour.as_str(), r.level, r.quality),
            r.input.chaos,
            None,
            r.profit,
        );
    }
    for r in &board.pick {
        push(
            GemTab::FontPick,
            format!("{}:{}", r.base.gem, r.base.variant),
            r.base.chaos,
            None,
            r.profit,
        );
    }
    for r in &board.brambleback {
        push(
            GemTab::Brambleback,
            format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
            r.cost,
            None,
            r.profit,
        );
    }
    map
}

/// PoE 1 Gems crafting & EV view.
#[component]
pub fn GemsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    close_detail_seq: u64,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Gems, game)));

    let mut top_tab = use_signal(|| match init_saved.mode {
        Some(1) => TopGemTab::Vaal,
        Some(2) => TopGemTab::Doryani,
        Some(3) => TopGemTab::Quality,
        Some(4) => TopGemTab::Level,
        Some(5) => TopGemTab::Font,
        Some(6) => TopGemTab::Brambleback,
        Some(7) => TopGemTab::VendorFlip,
        _ => TopGemTab::Rollup,
    });
    let mut font_sub = use_signal(|| {
        if init_saved.sub_mode == Some(1) {
            FontSubTab::Pick
        } else {
            FontSubTab::Colour
        }
    });
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let vboard = use_virtual_board("gems-board");
    let mut selected_key = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<GemsBoards>>::None);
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
        let mode_code = match top_tab() {
            TopGemTab::Rollup => 0,
            TopGemTab::Vaal => 1,
            TopGemTab::Doryani => 2,
            TopGemTab::Quality => 3,
            TopGemTab::Level => 4,
            TopGemTab::Font => 5,
            TopGemTab::Brambleback => 6,
            TopGemTab::VendorFlip => 7,
        };
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Gems,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(mode_code),
                sub_mode: Some(u8::from(font_sub() == FontSubTab::Pick)),
                flag: Some(include_thin()),
                selected: selected_key(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_key.set(None);
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let scope_key = format!("{game}:{}", league.as_deref().unwrap_or(""));

    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, _rev, manual)| {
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
                selected_key.set(None);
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
                api.invalidate_board(BoardEventKind::Gems);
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
                    selected_key.set(None);
                    vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.gems(cur_game, &league_name).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            gems_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load gems board");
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

    let cur_tab = match top_tab() {
        TopGemTab::Rollup => GemTab::Rollup,
        TopGemTab::Vaal => GemTab::Vaal,
        TopGemTab::Doryani => GemTab::Doryani,
        TopGemTab::Quality => GemTab::Quality,
        TopGemTab::VendorFlip => GemTab::VendorFlip,
        TopGemTab::Level => GemTab::Level,
        TopGemTab::Font => match font_sub() {
            FontSubTab::Colour => GemTab::FontColour,
            FontSubTab::Pick => GemTab::FontPick,
        },
        TopGemTab::Brambleback => GemTab::Brambleback,
    };

    let mut sort_col = use_signal(|| {
        if cur_tab == GemTab::Level {
            GemsSortCol::Rate
        } else {
            GemsSortCol::Profit
        }
    });
    let mut sort_dir = use_signal(|| SortDir::Desc);

    let display_rows_memo: Memo<Arc<[GemDisplayRow]>> = use_memo(move || {
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        let tab = match top_tab() {
            TopGemTab::Rollup => GemTab::Rollup,
            TopGemTab::Vaal => GemTab::Vaal,
            TopGemTab::Doryani => GemTab::Doryani,
            TopGemTab::Quality => GemTab::Quality,
            TopGemTab::VendorFlip => GemTab::VendorFlip,
            TopGemTab::Level => GemTab::Level,
            TopGemTab::Font => match font_sub() {
                FontSubTab::Colour => GemTab::FontColour,
                FontSubTab::Pick => GemTab::FontPick,
            },
            TopGemTab::Brambleback => GemTab::Brambleback,
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();

        let mut rows: Vec<GemDisplayRow> = Vec::new();
        match tab {
            GemTab::Rollup => {
                for r in &b.gem {
                    if (!show_thin && r.best.thin)
                        || (!needle.is_empty()
                            && !r.base.to_ascii_lowercase().contains(&needle)
                            && !r.best.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: r.base.clone(),
                        name: r.base.clone(),
                        subtitle: format!("{} · {}", way_label(r.best.kind), r.best.label),
                        cost: r.best.cost,
                        rate: None,
                        profit: r.best.profit,
                        thin: r.best.thin,
                        lottery: r.best.lottery,
                        colour: None,
                    });
                }
            }
            GemTab::Vaal => {
                for r in &b.vaal {
                    if (!show_thin && r.result.thin)
                        || (!needle.is_empty() && !r.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}", r.gem, r.start.variant),
                        name: r.gem.clone(),
                        subtitle: r.start.variant.clone(),
                        cost: r.cost,
                        rate: None,
                        profit: r.profit,
                        thin: r.result.thin,
                        lottery: r.result.lottery,
                        colour: None,
                    });
                }
            }
            GemTab::Doryani => {
                for r in &b.doryani {
                    if (!show_thin && r.result.thin)
                        || (!needle.is_empty() && !r.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{:?}:{}:{}", r.kind, r.gem, r.start.variant),
                        name: r.gem.clone(),
                        subtitle: format!("{} ({})", doryani_label(r.kind), r.start.variant),
                        cost: r.cost,
                        rate: None,
                        profit: r.profit,
                        thin: r.result.thin,
                        lottery: r.result.lottery,
                        colour: None,
                    });
                }
            }
            GemTab::Quality => {
                for r in &b.quality {
                    if (!show_thin && r.thin)
                        || (!needle.is_empty() && !r.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
                        name: r.gem.clone(),
                        subtitle: format!("{} → {}", r.from.variant, r.to.variant),
                        cost: r.cost,
                        rate: None,
                        profit: r.profit,
                        thin: r.thin,
                        lottery: false,
                        colour: None,
                    });
                }
            }
            GemTab::VendorFlip => {
                for r in &b.vendor_flip {
                    if (!show_thin && r.thin)
                        || (!needle.is_empty() && !r.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
                        name: r.gem.clone(),
                        subtitle: format!("{} + 1× GCP → {}", r.from.variant, r.to.variant),
                        cost: r.cost,
                        rate: None,
                        profit: r.profit,
                        thin: r.thin,
                        lottery: false,
                        colour: None,
                    });
                }
            }
            GemTab::Level => {
                for r in &b.level {
                    if (!show_thin && r.thin)
                        || (!needle.is_empty() && !r.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
                        name: r.gem.clone(),
                        subtitle: format!("{} → {}", r.from.variant, r.to.variant),
                        cost: r.from.chaos,
                        rate: r.rate,
                        profit: r.profit,
                        thin: r.thin,
                        lottery: false,
                        colour: None,
                    });
                }
            }
            GemTab::FontColour => {
                for r in &b.colour {
                    let title = format!(
                        "{} {}/{}",
                        r.colour.as_str().to_uppercase(),
                        r.level,
                        r.quality
                    );
                    if (!show_thin && r.thin)
                        || (!needle.is_empty()
                            && !title.to_ascii_lowercase().contains(&needle)
                            && !r.input.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}/{}", r.colour.as_str(), r.level, r.quality),
                        name: title,
                        subtitle: format!(
                            "from {} · {} gems · {} beat",
                            r.input.gem,
                            r.pool,
                            format_probability(r.beat)
                        ),
                        cost: r.input.chaos,
                        rate: None,
                        profit: r.profit,
                        thin: r.thin,
                        lottery: false,
                        colour: Some(r.colour),
                    });
                }
            }
            GemTab::FontPick => {
                for r in &b.pick {
                    if (!show_thin && r.thin)
                        || (!needle.is_empty()
                            && !r.base.gem.to_ascii_lowercase().contains(&needle)
                            && !r.best.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}", r.base.gem, r.base.variant),
                        name: r.base.gem.clone(),
                        subtitle: format!("→ {} ({})", r.best.gem, r.base.variant),
                        cost: r.base.chaos,
                        rate: None,
                        profit: r.profit,
                        thin: r.thin,
                        lottery: false,
                        colour: Some(r.colour),
                    });
                }
            }
            GemTab::Brambleback => {
                for r in &b.brambleback {
                    if (!show_thin && r.thin)
                        || (!needle.is_empty() && !r.gem.to_ascii_lowercase().contains(&needle))
                    {
                        continue;
                    }
                    rows.push(GemDisplayRow {
                        row_key: format!("{}:{}:{}", r.gem, r.from.variant, r.to.variant),
                        name: r.gem.clone(),
                        subtitle: format!(
                            "{} → {} ({}× beast)",
                            r.from.variant, r.to.variant, r.beasts
                        ),
                        cost: r.cost,
                        rate: None,
                        profit: r.profit,
                        thin: r.thin,
                        lottery: false,
                        colour: None,
                    });
                }
            }
        }

        let is_default_sort = cur_sort_dir == SortDir::Desc
            && ((tab == GemTab::Level && cur_sort_col == GemsSortCol::Rate)
                || (tab != GemTab::Level && cur_sort_col == GemsSortCol::Profit));
        if !is_default_sort {
            rows.sort_by(|a, b| {
                let a_unprof = a.profit <= 0.0;
                let b_unprof = b.profit <= 0.0;
                let a_lottery = a.profit > 0.0 && a.lottery;
                let b_lottery = b.profit > 0.0 && b.lottery;
                let ord = match cur_sort_col {
                    GemsSortCol::Gem => cmp_str_ci(&a.name, &b.name, cur_sort_dir),
                    GemsSortCol::Method => cmp_str_ci(&a.subtitle, &b.subtitle, cur_sort_dir),
                    GemsSortCol::Cost => a
                        .thin
                        .cmp(&b.thin)
                        .then_with(|| cmp_f64(a.cost, b.cost, cur_sort_dir)),
                    GemsSortCol::Rate => a
                        .rate
                        .is_none()
                        .cmp(&b.rate.is_none())
                        .then_with(|| a.thin.cmp(&b.thin))
                        .then_with(|| a_unprof.cmp(&b_unprof))
                        .then_with(|| cmp_opt_f64(a.rate, b.rate, cur_sort_dir)),
                    GemsSortCol::Profit => a
                        .thin
                        .cmp(&b.thin)
                        .then_with(|| a_unprof.cmp(&b_unprof))
                        .then_with(|| a_lottery.cmp(&b_lottery))
                        .then_with(|| cmp_f64(a.profit, b.profit, cur_sort_dir)),
                };
                ord.then_with(|| b.profit.total_cmp(&a.profit))
                    .then_with(|| a.row_key.cmp(&b.row_key))
            });
        }
        Arc::from(rows)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_timestamp_freshness(b.fetched_at, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let show_thin = include_thin();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let display_rows = display_rows_memo();

    let vwin = vboard.window(display_rows.len());
    let view_key = format!(
        "{cur_tab:?}|{cur_sort_col:?}|{cur_sort_dir:?}|{show_thin}|{needle}|{}..{}",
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
    let diff_snap = diff_tracker.read();
    let board_enter_cls = if tab_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    let resolved_idx = match (selected_key(), snap.as_ref()) {
        (Some(ref k), Some(b)) => resolve_gem_index(b, cur_tab, k),
        _ => None,
    };
    let present_gem = use_presence_value(
        resolved_idx.and_then(|idx| snap.clone().map(|board| (cur_tab, idx, board))),
        DEFAULT_EXIT_MS,
    );
    let pane_cls = if present_gem.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let client_for_refresh = client.clone();
    let client_for_retry = client.clone();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Gems"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "poe.ninja".to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: loading() || !has_client,
                            onclick: move |_| {
                                if let Some(ref api) = client_for_refresh {
                                    api.invalidate_board(BoardEventKind::Gems);
                                }
                                manual_reload.set(manual_reload().wrapping_add(1));
                            },
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                // Toolbar: grouped gem board selector + Divine Font sub-mode + Search + Thin
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    GroupedTabSelector {
                        id_prefix: "gems-board".to_owned(),
                        aria_label: "Gem boards".to_owned(),
                        groups: gem_tab_groups(),
                        active_key: top_tab().key().to_owned(),
                        on_select: move |key: String| {
                            if let Some(t) = TopGemTab::from_key(&key) {
                                if *top_tab.peek() != t {
                                    top_tab.set(t);
                                    tab_swapped.set(true);
                                    sort_col.set(if t == TopGemTab::Level {
                                        GemsSortCol::Rate
                                    } else {
                                        GemsSortCol::Profit
                                    });
                                    sort_dir.set(SortDir::Desc);
                                }
                                selected_key.set(None);
                                vboard.reset();
                            }
                        },
                    }
                    if top_tab() == TopGemTab::Font {
                        SegmentedTablist {
                            id_prefix: "gems-font-sub".to_owned(),
                            aria_label: "Divine Font craft".to_owned(),
                            class: "toolbar-reveal".to_owned(),
                            tab_class: "whitespace-nowrap".to_owned(),
                            tabs: vec![
                                TabItem::new("colour", "By Colour"),
                                TabItem::new("pick", "By Gem"),
                            ],
                            active_key: match font_sub() {
                                FontSubTab::Colour => "colour",
                                FontSubTab::Pick => "pick",
                            }
                            .to_owned(),
                            on_select: move |key: String| {
                                let target = match key.as_str() {
                                    "pick" => FontSubTab::Pick,
                                    _ => FontSubTab::Colour,
                                };
                                if *font_sub.peek() != target {
                                    font_sub.set(target);
                                    tab_swapped.set(true);
                                    sort_col.set(GemsSortCol::Profit);
                                    sort_dir.set(SortDir::Desc);
                                }
                                selected_key.set(None);
                                vboard.reset();
                            },
                        }
                    }
                    BoardSearchInput {
                        id: "gems-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter gems…".to_owned(),
                        aria_label: "Filter gems".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }
                    SwitchToggle {
                        label: "Thin".to_owned(),
                        checked: include_thin(),
                        onchange: move |v| {
                            include_thin.set(v);
                            vboard.reset();
                        },
                    }
                }

                BoardRefreshErrorBanner {
                    error: if has_client && snap.is_some() {
                        error_msg()
                    } else {
                        None
                    },
                    on_retry: {
                        let client_retry = client.clone();
                        move |()| {
                            if let Some(ref api) = client_retry {
                                api.invalidate_board(BoardEventKind::Gems);
                            }
                            manual_reload.set(manual_reload().wrapping_add(1));
                        }
                    },
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Gems.".to_owned()),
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
                        title: "Could not load Gems".to_owned(),
                        error: err,
                        on_retry: move |()| {
                            if let Some(ref api) = client_for_retry {
                                api.invalidate_board(BoardEventKind::Gems);
                            }
                            manual_reload.set(manual_reload().wrapping_add(1));
                        },
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if display_rows.is_empty() {
                    if !needle.is_empty() || !include_thin() {
                        EmptyState {
                            title: "No gem crafts match".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    search.clear();
                                    include_thin.set(true);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No gem data for this league yet".to_owned(),
                            note: None,
                            AlternateLeagueButton { game, current_league: league.clone() }
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: {
                                    let client_empty_retry = client.clone();
                                    move |_| {
                                        if let Some(ref api) = client_empty_retry {
                                            api.invalidate_board(BoardEventKind::Gems);
                                        }
                                        manual_reload.set(manual_reload().wrapping_add(1));
                                    }
                                },
                                "Refresh"
                            }
                        }
                    }
                } else {
                    for tab_k in [cur_tab] {
                        div {
                            key: "gems-{tab_k:?}",
                            class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (display_rows.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Gem".to_owned(),
                                        active: cur_sort_col == GemsSortCol::Gem,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                GemsSortCol::Gem,
                                                GemsSortCol::Gem.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Method".to_owned(),
                                        active: cur_sort_col == GemsSortCol::Method,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        detail_col: cur_sort_col != GemsSortCol::Method,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                GemsSortCol::Method,
                                                GemsSortCol::Method.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Cost".to_owned(),
                                        active: cur_sort_col == GemsSortCol::Cost,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                GemsSortCol::Cost,
                                                GemsSortCol::Cost.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    if cur_tab == GemTab::Level {
                                        SortableColHead {
                                            label: "Per 100M XP".to_owned(),
                                            active: cur_sort_col == GemsSortCol::Rate,
                                            sort_dir: cur_sort_dir,
                                            tip: Some("Chaos profit per 100 million gem experience earned.".to_owned()),
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    GemsSortCol::Rate,
                                                    GemsSortCol::Rate.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Profit".to_owned(),
                                            active: cur_sort_col == GemsSortCol::Profit,
                                            sort_dir: cur_sort_dir,
                                            detail_col: cur_sort_col != GemsSortCol::Profit,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    GemsSortCol::Profit,
                                                    GemsSortCol::Profit.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                    } else {
                                        SortableColHead {
                                            label: "Profit".to_owned(),
                                            active: cur_sort_col == GemsSortCol::Profit,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    GemsSortCol::Profit,
                                                    GemsSortCol::Profit.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                    }
                                }
                            }
                            tbody {
                                if vwin.top_spacer_px > 0 {
                                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                                }
                                for (offset, GemDisplayRow {
                                    row_key,
                                    name,
                                    subtitle,
                                    cost,
                                    rate,
                                    profit,
                                    thin,
                                    lottery,
                                    colour,
                                }) in display_rows[vwin.start..vwin.end].iter().cloned().enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        let total_len = display_rows.len();
                                        let key_click = row_key.clone();
                                        let key_kbd = row_key.clone();
                                        let diff_id = format!("{cur_tab:?}:{row_key}");
                                        let is_open = selected_key().as_deref() == Some(row_key.as_str());
                                        let is_muted = thin || profit <= 0.0;
                                        let cost_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_id, "cost"));
                                        let rate_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_id, "rate"));
                                        let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_id, "profit"));
                                        let name_cls = if is_muted || is_stale {
                                            "row-primary truncate text-muted"
                                        } else {
                                            "row-primary truncate text-gem-text"
                                        };

                                        rsx! {
                                            tr {
                                                id: "gems-row-{row_idx}",
                                                key: "{cur_tab:?}-{row_key}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": is_muted.to_string(),
                                                "data-stale": is_stale.to_string(),
                                                onclick: move |_| {
                                                    selected_key.set(if is_open { None } else { Some(key_click.clone()) });
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "gems-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_key.set(if is_open { None } else { Some(key_kbd.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_key.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[300px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        if let Some(c) = colour {
                                                            SocketRing { color: socket_color(c), small: true }
                                                        }
                                                        span { class: "{name_cls}", title: "{name}", "{name}" }
                                                        if thin {
                                                            span {
                                                                class: "tag tag-warn shrink-0",
                                                                title: "Fewer than 5 listings on poe.ninja.",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Thin"
                                                            }
                                                        } else if lottery {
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
                                                td {
                                                    class: if cur_sort_col == GemsSortCol::Method {
                                                        "text-sm text-muted"
                                                    } else {
                                                        "board-detail text-sm text-muted"
                                                    },
                                                    div { class: "max-w-[260px] truncate", title: "{subtitle}",
                                                        "{subtitle}"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure { value: cost, unit: "c".to_owned(), change_gen: cost_gen, muted: is_muted }
                                                }
                                                if cur_tab == GemTab::Level {
                                                    td { class: "text-right",
                                                        if let Some(r) = rate {
                                                            SignedFigure { value: r, unit: "c".to_owned(), change_gen: rate_gen, muted: is_muted }
                                                        } else {
                                                            span { class: "nums text-sm text-faint", "—" }
                                                        }
                                                    }
                                                    td {
                                                        class: if cur_sort_col == GemsSortCol::Profit {
                                                            "text-right"
                                                        } else {
                                                            "board-detail text-right"
                                                        },
                                                        SignedFigure { value: profit, unit: "c".to_owned(), change_gen: profit_gen, muted: is_muted }
                                                    }
                                                } else {
                                                    td { class: "text-right",
                                                        SignedFigure { value: profit, unit: "c".to_owned(), change_gen: profit_gen, muted: is_muted }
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

            if let Some(((pane_tab, idx, board), pane_phase)) = present_gem {
                GemDetailPane {
                    client: client.clone(),
                    game,
                    league: league.clone(),
                    board_rev: board_rev.wrapping_add(manual_reload()),
                    tab: pane_tab,
                    index: idx,
                    board,
                    phase: Some(pane_phase),
                    on_navigate,
                    on_open_way: move |way: GemWaySummary| {
                        if let Some(ref b) = *board_state.peek() {
                            let (next_top, next_font, next_key) = find_gem_way_target(b, &way);
                            let next_thin = *include_thin.peek() || way.thin;
                            let dest_tab = match next_top {
                                TopGemTab::Rollup => GemTab::Rollup,
                                TopGemTab::Vaal => GemTab::Vaal,
                                TopGemTab::Doryani => GemTab::Doryani,
                                TopGemTab::Quality => GemTab::Quality,
                                TopGemTab::VendorFlip => GemTab::VendorFlip,
                                TopGemTab::Level => GemTab::Level,
                                TopGemTab::Font => match next_font.unwrap_or(*font_sub.peek()) {
                                    FontSubTab::Colour => GemTab::FontColour,
                                    FontSubTab::Pick => GemTab::FontPick,
                                },
                                TopGemTab::Brambleback => GemTab::Brambleback,
                            };
                            let target_pos = next_key
                                .as_deref()
                                .and_then(|k| visible_position_in_gem_tab(b, dest_tab, k, next_thin));
                            let dest_total = visible_count_in_gem_tab(b, dest_tab, next_thin);
                            top_tab.set(next_top);
                            if let Some(fs) = next_font {
                                font_sub.set(fs);
                            }
                            if way.thin {
                                include_thin.set(true);
                            }
                            search.clear();
                            if let Some(pos) = target_pos {
                                vboard.scroll_to_row(pos, dest_total, dest_tab != cur_tab);
                            } else {
                                vboard.reset();
                            }
                            selected_key.set(next_key);
                        }
                    },
                    onclose: move |()| selected_key.set(None),
                }
            }
        }
    }
}

#[component]
fn GemDetailPane(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    tab: GemTab,
    index: usize,
    board: Arc<GemsBoards>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_open_way: EventHandler<GemWaySummary>,
    onclose: EventHandler<()>,
) -> Element {
    match tab {
        GemTab::Rollup => {
            let Some(row) = board.gem.get(index).cloned() else {
                return rsx! {};
            };
            rsx! {
                DetailPane {
                    title: row.base.clone(),
                    swap_key: Some(format!("gem-rollup:{}", row.base)),
                    phase,
                    stats: vec![
                        WindowStat {
                            label: "Best Way".to_owned(),
                            value: way_label(row.best.kind).to_owned(),
                        },
                        WindowStat {
                            label: "Cost".to_owned(),
                            value: format!("{} c", format_amount(row.best.cost)),
                        },
                    ],
                    onclose,
                    section { class: "space-y-3",
                        div { class: "flex items-center justify-between gap-2",
                            h3 { class: "label-sc", "Best Craft" }
                            if row.best.thin {
                                span { class: "tag tag-warn",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "Thin"
                                }
                            } else if row.best.lottery {
                                span { class: "tag tag-warn",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "Lottery"
                                }
                            }
                        }
                        div { class: "rule-taper" }
                        div { class: "flex items-baseline justify-between gap-3",
                            span { class: "label-sc", "Expected Profit" }
                            SignedFigure {
                                value: row.best.profit,
                                unit: "c".to_owned(),
                                size: FigureSize::Glance,
                                muted: row.best.thin || row.best.profit <= 0.0,
                            }
                        }
                    }
                    section { class: "space-y-3",
                        div { class: "space-y-1",
                            h3 { class: "label-sc", "All Craft Ways" }
                            div { class: "rule-taper" }
                        }
                        div { class: "space-y-2",
                            for way in row.ways {
                                {
                                    let way_click = way.clone();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "step-neutral flex w-full cursor-pointer items-center justify-between gap-2 px-3 py-2 text-left transition-colors hover:bg-hover",
                                            onclick: move |_| {
                                                on_open_way.call(way_click.clone());
                                            },
                                            div { class: "min-w-0",
                                                div { class: "flex items-center gap-1.5",
                                                    span { class: "text-sm text-value truncate", "{way_label(way.kind)} · {way.gem}" }
                                                    if way.thin {
                                                        span { class: "tag tag-warn shrink-0",
                                                            Glyph { kind: GlyphKind::Warn, size: 10 }
                                                            "Thin"
                                                        }
                                                    }
                                                }
                                                div { class: "text-xs text-muted", "{way.label}" }
                                            }
                                            div { class: "flex shrink-0 items-center gap-2",
                                                SignedFigure { value: way.profit, unit: "c".to_owned(), muted: way.thin || way.profit <= 0.0 }
                                                Glyph { kind: GlyphKind::ArrowRight, size: 12, class: "text-muted".to_owned() }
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
        GemTab::Vaal => {
            let Some(row) = board.vaal.get(index).cloned() else {
                return rsx! {};
            };
            let extra_cost = (row.cost - row.start.chaos).max(0.0);
            rsx! {
                CorruptDetailPane {
                    client,
                    game,
                    league,
                    board_rev,
                    outcome_kind: GemCorruptKind::Vaal,
                    gem_name: row.gem.clone(),
                    start_variant: row.start.variant.clone(),
                    start_level: row.start.level,
                    start_quality: row.start.quality,
                    title: format!("{} ({})", row.gem, row.start.variant),
                    start_label: format!(
                        "{} {}{}",
                        row.gem,
                        row.start.variant,
                        format_listings_suffix(row.start.listings)
                    ),
                    gem_cost: row.start.chaos,
                    extra_label: "Vaal Orb".to_owned(),
                    extra_cost,
                    expected_temples: None,
                    cost: row.cost,
                    profit: row.profit,
                    result: row.result,
                    phase,
                    on_navigate,
                    onclose,
                }
            }
        }
        GemTab::Doryani => {
            let Some(row) = board.doryani.get(index).cloned() else {
                return rsx! {};
            };
            let extra_cost = (row.cost - row.start.chaos).max(0.0);
            rsx! {
                CorruptDetailPane {
                    client,
                    game,
                    league,
                    board_rev,
                    outcome_kind: GemCorruptKind::from_doryani(row.kind),
                    gem_name: row.gem.clone(),
                    start_variant: row.start.variant.clone(),
                    start_level: row.start.level,
                    start_quality: row.start.quality,
                    title: format!("{} · {}", row.gem, doryani_label(row.kind)),
                    start_label: format!(
                        "{} {}{}",
                        row.gem,
                        row.start.variant,
                        format_listings_suffix(row.start.listings)
                    ),
                    gem_cost: row.start.chaos,
                    extra_label: doryani_label(row.kind).to_owned(),
                    extra_cost,
                    expected_temples: Some(row.expected_temples),
                    cost: row.cost,
                    profit: row.profit,
                    result: row.result,
                    phase,
                    on_navigate,
                    onclose,
                }
            }
        }
        GemTab::Quality => {
            let Some(row) = board.quality.get(index).cloned() else {
                return rsx! {};
            };
            rsx! {
                PrismGemDetailPane {
                    game,
                    league,
                    title: format!("{} 20% Quality", row.gem),
                    gem: row.gem,
                    from: row.from,
                    to: row.to,
                    cost: row.cost,
                    profit: row.profit,
                    thin: row.thin,
                    prism_qty: avarum_core::gems::QUALITY_PRISMS,
                    scope_prefix: "gem-qual".to_owned(),
                    phase,
                    on_navigate,
                    onclose,
                }
            }
        }
        GemTab::VendorFlip => {
            let Some(row) = board.vendor_flip.get(index).cloned() else {
                return rsx! {};
            };
            rsx! {
                PrismGemDetailPane {
                    game,
                    league,
                    title: format!("{} Vendor Flip", row.gem),
                    gem: row.gem,
                    from: row.from,
                    to: row.to,
                    cost: row.cost,
                    profit: row.profit,
                    thin: row.thin,
                    prism_qty: avarum_core::gems::VENDOR_FLIP_PRISMS,
                    scope_prefix: "gem-vflip".to_owned(),
                    phase,
                    on_navigate,
                    onclose,
                }
            }
        }
        GemTab::Level => {
            let Some(row) = board.level.get(index).cloned() else {
                return rsx! {};
            };
            let mut stats = vec![WindowStat {
                label: "Range".to_owned(),
                value: format!("{} → {}", row.from.variant, row.to.variant),
            }];
            if let Some(xp) = row.experience {
                stats.push(WindowStat {
                    label: "Experience".to_owned(),
                    value: format_gem_xp(xp),
                });
            }
            if let Some(rate) = row.rate {
                stats.push(WindowStat {
                    label: "Per 100M XP".to_owned(),
                    value: format!("{} c", format_amount(rate)),
                });
            }
            let verify_legs = vec![
                FloorLegSpec {
                    id: "buy-from".to_owned(),
                    role: FloorLegRole::Buy,
                    label: format!("{} {}", row.gem, row.from.variant),
                    target: CraftTradeTarget::gem_input(
                        &row.gem,
                        row.from.level,
                        row.from.quality,
                        row.from.corrupted,
                    ),
                    estimate_base: Some(row.from.chaos),
                    qty: 1.0,
                    primary: true,
                },
                FloorLegSpec {
                    id: "sell-to".to_owned(),
                    role: FloorLegRole::Sell,
                    label: format!("{} {}", row.gem, row.to.variant),
                    target: CraftTradeTarget::gem_exact(
                        &row.gem,
                        row.to.level,
                        row.to.quality,
                        row.to.corrupted,
                    ),
                    estimate_base: Some(row.to.chaos),
                    qty: 1.0,
                    primary: true,
                },
            ];
            let verify_scope = format!(
                "gem-lvl:{}:{}:{}",
                row.gem, row.from.variant, row.to.variant
            );
            let verify_headline = FloorHeadlineMode::Profit {
                estimate: row.profit,
                unit: "c".to_owned(),
                delta_scale: 1.0,
            };
            rsx! {
                DetailPane {
                    title: format!("{} ({} → {})", row.gem, row.from.variant, row.to.variant),
                    swap_key: Some(verify_scope.clone()),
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
                        div { class: "flex items-baseline justify-between",
                            span { class: "label-sc", "Profit" }
                            SignedFigure { value: row.profit, unit: "c".to_owned(), size: FigureSize::Glance, muted: row.thin || row.profit <= 0.0 }
                        }
                        ol { class: "space-y-2",
                            li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5",
                                div { class: "min-w-0",
                                    div { class: "flex items-center gap-2",
                                        span { class: "nums text-xs font-medium text-buy", "1" }
                                        span { class: "label-sc text-buy", "Buy" }
                                        span { class: "truncate text-sm text-value", "{row.from.variant}" }
                                    }
                                    if let Some(l) = row.from.listings {
                                        div { class: "nums text-xs text-muted", "{format_signed_int(l)} listed" }
                                    }
                                }
                                PriceFigure { value: row.from.chaos, unit: "c".to_owned(), size: FigureSize::Base }
                            }
                            li { class: "step-sell flex items-center justify-between gap-2 px-3 py-2.5",
                                div { class: "min-w-0",
                                    div { class: "flex items-center gap-2",
                                        span { class: "nums text-xs font-medium text-sell", "2" }
                                        span { class: "label-sc text-sell", "Sell" }
                                        span { class: "truncate text-sm text-value", "{row.to.variant}" }
                                    }
                                    if let Some(l) = row.to.listings {
                                        div { class: "nums text-xs text-muted", "{format_signed_int(l)} listed" }
                                    }
                                }
                                PriceFigure { value: row.to.chaos, unit: "c".to_owned(), size: FigureSize::Base }
                            }
                        }
                    }
                    FloorVerifySection {
                        row_scope_key: verify_scope,
                        game,
                        league,
                        base_unit: "c".to_owned(),
                        headline: verify_headline,
                        legs: verify_legs,
                    }
                }
            }
        }
        GemTab::FontColour => {
            let Some(row) = board.colour.get(index).cloned() else {
                return rsx! {};
            };
            let mut verify_legs = vec![FloorLegSpec {
                id: "buy-input".to_owned(),
                role: FloorLegRole::Buy,
                label: format!("{} ({})", row.input.gem, row.input.variant),
                target: CraftTradeTarget::gem_input(
                    &row.input.gem,
                    row.input.level,
                    row.input.quality,
                    row.input.corrupted,
                ),
                estimate_base: Some(row.input.chaos),
                qty: 1.0,
                primary: true,
            }];
            for (rank, offer) in row
                .offers
                .iter()
                .filter(|o| o.chaos.is_some())
                .take(4)
                .enumerate()
            {
                let role = match offer.chance.filter(|&ch| ch > 0.0) {
                    Some(ch) => FloorLegRole::Outcome { chance: ch },
                    None => FloorLegRole::Reference,
                };
                verify_legs.push(FloorLegSpec {
                    id: format!("offer-{rank}"),
                    role,
                    label: format!("{} {}/{}", offer.gem, row.level, row.quality),
                    target: CraftTradeTarget::gem_exact(&offer.gem, row.level, row.quality, false),
                    estimate_base: offer.chaos,
                    qty: 1.0,
                    primary: rank == 0,
                });
            }
            let verify_scope = format!(
                "gem-font-colour:{}:{}/{}",
                row.colour.as_str(),
                row.level,
                row.quality
            );
            let verify_headline = FloorHeadlineMode::Profit {
                estimate: row.profit,
                unit: "c".to_owned(),
                delta_scale: 1.0,
            };
            rsx! {
                DetailPane {
                    title: format!("Divine Font · {} {}/{}", row.colour.as_str().to_uppercase(), row.level, row.quality),
                    swap_key: Some(verify_scope.clone()),
                    phase,
                    stats: vec![
                        WindowStat { label: "Pool".to_owned(), value: format!("{} gems", row.pool) },
                        WindowStat { label: "Beat Input".to_owned(), value: format_probability(row.beat) },
                        WindowStat { label: "Median".to_owned(), value: format!("{} c", format_amount(row.median)) },
                    ],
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
                        div { class: "flex items-baseline justify-between",
                            span { class: "label-sc", "Expected Gain" }
                            SignedFigure { value: row.profit, unit: "c".to_owned(), size: FigureSize::Glance, muted: row.thin || row.profit <= 0.0 }
                        }
                        ol { class: "space-y-2",
                            li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5",
                                div { class: "min-w-0",
                                    div { class: "flex items-center gap-2",
                                        span { class: "nums text-xs font-medium text-buy", "1" }
                                        span { class: "label-sc text-buy", "Buy" }
                                        span { class: "truncate text-sm text-value", "{row.input.gem} ({row.input.variant})" }
                                    }
                                    if let Some(l) = row.input.listings {
                                        div { class: "nums text-xs text-muted", "{format_signed_int(l)} listed" }
                                    }
                                }
                                PriceFigure { value: row.input.chaos, unit: "c".to_owned(), size: FigureSize::Base }
                            }
                        }
                        div { class: "flex items-center justify-between gap-2 pt-1",
                            h3 { class: "label-sc", "Top Offers" }
                            if row.unpriced > 0 {
                                span { class: "nums text-xs text-faint", "{row.unpriced} unpriced" }
                            }
                        }
                        div { class: "rule-taper" }
                        div { class: "space-y-1.5",
                            for offer in row.offers {
                                div { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2 text-sm",
                                    div { class: "flex items-center gap-2 min-w-0",
                                        if let Some(ch) = offer.chance {
                                            span { class: "nums text-right text-xs text-muted w-12 shrink-0",
                                                "{format_exact_probability(ch)}"
                                            }
                                        }
                                        span { class: "truncate text-value", "{offer.gem}" }
                                    }
                                    if let Some(c) = offer.chaos {
                                        PriceFigure { value: c, unit: "c".to_owned() }
                                    } else {
                                        span { class: "nums text-xs text-faint", "unpriced" }
                                    }
                                }
                            }
                        }
                    }
                    FloorVerifySection {
                        row_scope_key: verify_scope,
                        game,
                        league,
                        base_unit: "c".to_owned(),
                        headline: verify_headline,
                        legs: verify_legs,
                    }
                }
            }
        }
        GemTab::FontPick => {
            let Some(row) = board.pick.get(index).cloned() else {
                return rsx! {};
            };
            let verify_legs = vec![
                FloorLegSpec {
                    id: "buy-base".to_owned(),
                    role: FloorLegRole::Buy,
                    label: format!("{} {}", row.base.gem, row.base.variant),
                    target: CraftTradeTarget::gem_input(
                        &row.base.gem,
                        row.base.level,
                        row.base.quality,
                        row.base.corrupted,
                    ),
                    estimate_base: Some(row.base.chaos),
                    qty: 1.0,
                    primary: true,
                },
                FloorLegSpec {
                    id: "sell-best".to_owned(),
                    role: FloorLegRole::Sell,
                    label: format!("{} {}", row.best.gem, row.best.variant),
                    target: CraftTradeTarget::gem_exact(
                        &row.best.gem,
                        row.best.level,
                        row.best.quality,
                        row.best.corrupted,
                    ),
                    estimate_base: Some(row.best.chaos),
                    qty: 1.0,
                    primary: true,
                },
            ];
            let verify_scope = format!("gem-font-pick:{}:{}", row.base.gem, row.base.variant);
            let verify_headline = FloorHeadlineMode::Profit {
                estimate: row.profit,
                unit: "c".to_owned(),
                delta_scale: 1.0,
            };
            rsx! {
                DetailPane {
                    title: format!("{} ({})", row.base.gem, row.base.variant),
                    swap_key: Some(verify_scope.clone()),
                    phase,
                    stats: vec![
                        WindowStat { label: "Input".to_owned(), value: format!("{} c", format_amount(row.base.chaos)) },
                        WindowStat { label: "Best Target".to_owned(), value: row.best.gem.clone() },
                    ],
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
                        div { class: "flex items-baseline justify-between",
                            span { class: "label-sc", "Best Gain" }
                            SignedFigure { value: row.profit, unit: "c".to_owned(), size: FigureSize::Glance, muted: row.thin || row.profit <= 0.0 }
                        }
                        div { class: "space-y-1.5",
                            for ver in row.versions {
                                div { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2 text-sm",
                                    span { class: "truncate text-value", "{ver.gem}" }
                                    if let Some(c) = ver.chaos {
                                        PriceFigure { value: c, unit: "c".to_owned() }
                                    } else {
                                        span { class: "nums text-xs text-faint", "unpriced" }
                                    }
                                }
                            }
                        }
                    }
                    FloorVerifySection {
                        row_scope_key: verify_scope,
                        game,
                        league,
                        base_unit: "c".to_owned(),
                        headline: verify_headline,
                        legs: verify_legs,
                    }
                }
            }
        }
        GemTab::Brambleback => {
            let Some(row) = board.brambleback.get(index).cloned() else {
                return rsx! {};
            };
            let beast_unit_est = (row.beasts > 0)
                .then(|| (row.cost - row.from.chaos).max(0.0) / f64::from(row.beasts));
            let verify_legs = vec![
                FloorLegSpec {
                    id: "buy-from".to_owned(),
                    role: FloorLegRole::Buy,
                    label: format!("{} {}", row.gem, row.from.variant),
                    target: CraftTradeTarget::gem_input(
                        &row.gem,
                        row.from.level,
                        row.from.quality,
                        row.from.corrupted,
                    ),
                    estimate_base: Some(row.from.chaos),
                    qty: 1.0,
                    primary: true,
                },
                FloorLegSpec {
                    id: "sell-to".to_owned(),
                    role: FloorLegRole::Sell,
                    label: format!("{} {}", row.gem, row.to.variant),
                    target: CraftTradeTarget::gem_exact(
                        &row.gem,
                        row.to.level,
                        row.to.quality,
                        row.to.corrupted,
                    ),
                    estimate_base: Some(row.to.chaos),
                    qty: 1.0,
                    primary: true,
                },
                FloorLegSpec {
                    id: "buy-brambleback".to_owned(),
                    role: FloorLegRole::Buy,
                    label: format!("{}× Wild Brambleback", row.beasts),
                    target: CraftTradeTarget::Beast {
                        name: "Wild Brambleback".to_owned(),
                    },
                    estimate_base: beast_unit_est,
                    qty: f64::from(row.beasts),
                    primary: false,
                },
            ];
            let verify_scope = format!(
                "gem-bramble:{}:{}:{}",
                row.gem, row.from.variant, row.to.variant
            );
            let verify_headline = FloorHeadlineMode::Profit {
                estimate: row.profit,
                unit: "c".to_owned(),
                delta_scale: 1.0,
            };
            rsx! {
                DetailPane {
                    title: format!("{} ({} → {})", row.gem, row.from.variant, row.to.variant),
                    swap_key: Some(verify_scope.clone()),
                    phase,
                    stats: vec![WindowStat {
                        label: "Beasts".to_owned(),
                        value: format!("{}× Wild Brambleback", row.beasts),
                    }],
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
                        div { class: "flex items-baseline justify-between",
                            span { class: "label-sc", "Profit" }
                            SignedFigure { value: row.profit, unit: "c".to_owned(), size: FigureSize::Glance, muted: row.thin || row.profit <= 0.0 }
                        }
                        ol { class: "space-y-2",
                            li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5",
                                div { class: "flex items-center gap-2 min-w-0",
                                    span { class: "nums text-xs font-medium text-buy", "1" }
                                    span { class: "label-sc text-buy", "Buy" }
                                    span { class: "truncate text-sm text-value", "{row.from.variant} + {row.beasts}× beast" }
                                }
                                PriceFigure { value: row.cost, unit: "c".to_owned(), size: FigureSize::Base }
                            }
                            li { class: "step-sell flex items-center justify-between gap-2 px-3 py-2.5",
                                div { class: "flex items-center gap-2 min-w-0",
                                    span { class: "nums text-xs font-medium text-sell", "2" }
                                    span { class: "label-sc text-sell", "Sell" }
                                    span { class: "truncate text-sm text-value", "{row.to.variant}" }
                                }
                                PriceFigure { value: row.to.chaos, unit: "c".to_owned(), size: FigureSize::Base }
                            }
                        }
                    }
                    FloorVerifySection {
                        row_scope_key: verify_scope,
                        game,
                        league,
                        base_unit: "c".to_owned(),
                        headline: verify_headline,
                        legs: verify_legs,
                    }
                }
            }
        }
    }
}

#[component]
fn PrismGemDetailPane(
    game: Game,
    league: Option<String>,
    title: String,
    gem: String,
    from: GemPrice,
    to: GemPrice,
    cost: f64,
    profit: f64,
    thin: bool,
    prism_qty: u32,
    scope_prefix: String,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let verify_legs = vec![
        FloorLegSpec {
            id: "buy-from".to_owned(),
            role: FloorLegRole::Buy,
            label: format!("{gem} {}", from.variant),
            target: CraftTradeTarget::gem_input(&gem, from.level, from.quality, from.corrupted),
            estimate_base: Some(from.chaos),
            qty: 1.0,
            primary: true,
        },
        FloorLegSpec {
            id: "sell-to".to_owned(),
            role: FloorLegRole::Sell,
            label: format!("{gem} {}", to.variant),
            target: CraftTradeTarget::gem_exact(&gem, to.level, to.quality, to.corrupted),
            estimate_base: Some(to.chaos),
            qty: 1.0,
            primary: true,
        },
    ];
    let verify_scope = format!("{scope_prefix}:{gem}:{}:{}", from.variant, to.variant);
    let verify_headline = FloorHeadlineMode::Profit {
        estimate: profit,
        unit: "c".to_owned(),
        delta_scale: 1.0,
    };
    rsx! {
        DetailPane {
            title,
            swap_key: Some(verify_scope.clone()),
            phase,
            stats: vec![
                WindowStat { label: "From".to_owned(), value: from.variant.clone() },
                WindowStat { label: "To".to_owned(), value: to.variant.clone() },
            ],
            onclose,
            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Do this" }
                    if thin {
                        span { class: "tag tag-warn",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            "Thin"
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between",
                    span { class: "label-sc", "Profit" }
                    SignedFigure { value: profit, unit: "c".to_owned(), size: FigureSize::Glance, muted: thin || profit <= 0.0 }
                }
                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-buy", "1" }
                                span { class: "label-sc text-buy", "Buy" }
                                span { class: "truncate text-sm text-value", "{from.variant} + {prism_qty}× GCP" }
                            }
                            div { class: "flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted",
                                if let Some(l) = from.listings {
                                    span { class: "nums", "{format_signed_int(l)} listed" }
                                }
                                button {
                                    r#type: "button",
                                    class: "link",
                                    onclick: move |_| {
                                        on_navigate.call(MarketNavTarget {
                                            tool: ToolId::Exchange,
                                            market_id: None,
                                        });
                                    },
                                    span { "Exchange" }
                                    Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                }
                            }
                        }
                        PriceFigure { value: cost, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                    li { class: "step-sell flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-sell", "2" }
                                span { class: "label-sc text-sell", "Sell" }
                                span { class: "truncate text-sm text-value", "{to.variant}" }
                            }
                            if let Some(l) = to.listings {
                                div { class: "nums text-xs text-muted", "{format_signed_int(l)} listed" }
                            }
                        }
                        PriceFigure { value: to.chaos, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                }
            }
            FloorVerifySection {
                row_scope_key: verify_scope,
                game,
                league,
                base_unit: "c".to_owned(),
                headline: verify_headline,
                legs: verify_legs,
            }
        }
    }
}

type OutcomesTarget = (Game, String, GemCorruptKind, String, String);

#[component]
fn CorruptDetailPane(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    outcome_kind: GemCorruptKind,
    gem_name: String,
    start_variant: String,
    start_level: u8,
    start_quality: u8,
    title: String,
    start_label: String,
    gem_cost: f64,
    extra_label: String,
    extra_cost: f64,
    expected_temples: Option<f64>,
    cost: f64,
    profit: f64,
    result: CorruptResult,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let league_for_verify = league.clone();
    let gem_name_for_verify = gem_name.clone();
    let start_variant_for_verify = start_variant.clone();
    let current_target: Option<OutcomesTarget> = league.as_ref().map(|lg| {
        (
            game,
            lg.clone(),
            outcome_kind,
            gem_name.clone(),
            start_variant.clone(),
        )
    });
    let has_fetch_target = client.is_some() && current_target.is_some();
    let inline_outcomes = result.outcomes;
    let has_inline = !inline_outcomes.is_empty();
    let mut fetched_outcomes = use_signal(|| Option::<(OutcomesTarget, Vec<CorruptOutcome>)>::None);
    let mut outcomes_error = use_signal(|| Option::<(OutcomesTarget, String)>::None);
    let mut retry_seq = use_signal(|| 0u64);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);

    use_effect(use_reactive(
        &(
            client,
            game,
            league,
            board_rev,
            outcome_kind,
            gem_name,
            start_variant,
            has_inline,
            retry_seq(),
        ),
        move |(cur_client, cur_game, cur_league, _rev, kind, gem, variant, inline, _retry)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            if inline {
                fetched_outcomes.set(None);
                outcomes_error.set(None);
                return;
            }
            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                fetched_outcomes.set(None);
                outcomes_error.set(None);
                return;
            };

            let target: OutcomesTarget = (
                cur_game,
                league_name.clone(),
                kind,
                gem.clone(),
                variant.clone(),
            );
            if fetched_outcomes
                .peek()
                .as_ref()
                .is_some_and(|(t, _)| *t != target)
            {
                fetched_outcomes.set(None);
            }
            outcomes_error.set(None);

            let task = spawn(async move {
                match api
                    .gem_outcomes(cur_game, &league_name, kind, &gem, &variant)
                    .await
                {
                    Ok(resp) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        fetched_outcomes.set(Some((target, resp.outcomes)));
                        outcomes_error.set(None);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load gem outcomes");
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        outcomes_error.set(Some((target, err.user_message())));
                    }
                }
            });
            inflight.set(Some(task));
        },
    ));

    let matched_outcomes = fetched_outcomes().and_then(|(t, rows)| {
        current_target
            .as_ref()
            .is_some_and(|cur| *cur == t)
            .then_some(rows)
    });
    let matched_error = outcomes_error().and_then(|(t, msg)| {
        current_target
            .as_ref()
            .is_some_and(|cur| *cur == t)
            .then_some(msg)
    });
    let show_loading =
        !has_inline && has_fetch_target && matched_outcomes.is_none() && matched_error.is_none();
    let displayed_outcomes: Vec<CorruptOutcome> = if has_inline {
        inline_outcomes
    } else {
        matched_outcomes.unwrap_or_default()
    };

    let mut stats = vec![
        WindowStat {
            label: "Pay %".to_owned(),
            value: format_probability(result.pay_chance),
        },
        WindowStat {
            label: "Total Cost".to_owned(),
            value: format!("{} c", format_amount(cost)),
        },
    ];
    if let Some(temples) = expected_temples {
        stats.push(WindowStat {
            label: "Temple Use".to_owned(),
            value: format_probability(temples),
        });
    }

    let mut verify_legs = vec![FloorLegSpec {
        id: "buy-start".to_owned(),
        role: FloorLegRole::Buy,
        label: format!("{gem_name_for_verify} {start_variant_for_verify}"),
        target: CraftTradeTarget::gem_input(
            &gem_name_for_verify,
            start_level,
            start_quality,
            false,
        ),
        estimate_base: Some(gem_cost),
        qty: 1.0,
        primary: true,
    }];
    if outcome_kind != GemCorruptKind::Vaal {
        verify_legs.push(FloorLegSpec {
            id: "ref-temple".to_owned(),
            role: FloorLegRole::Reference,
            label: "Doryani's Institute (Tier 3)".to_owned(),
            target: CraftTradeTarget::IncursionTemple {
                room_name: "Doryani's Institute (Tier 3)".to_owned(),
            },
            estimate_base: None,
            qty: 1.0,
            primary: false,
        });
    }
    let mut ranked_outcomes: Vec<(CorruptOutcome, f64)> = displayed_outcomes
        .iter()
        .copied()
        .filter_map(|o| {
            if matches!(o.state, CorruptState::Gem { .. }) {
                let ev_share = o.chance * o.chaos?;
                Some((o, ev_share))
            } else {
                None
            }
        })
        .collect();
    ranked_outcomes.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (rank, (outcome, _)) in ranked_outcomes.into_iter().take(4).enumerate() {
        if let CorruptState::Gem {
            vaal,
            level,
            quality,
        } = outcome.state
        {
            let out_name = if vaal {
                format!("Vaal {gem_name_for_verify}")
            } else {
                gem_name_for_verify.clone()
            };
            verify_legs.push(FloorLegSpec {
                id: format!("out-{vaal}-{level}-{quality}"),
                role: FloorLegRole::Outcome {
                    chance: outcome.chance,
                },
                label: format!(
                    "{} ({})",
                    format_corrupt_state(outcome.state),
                    format_exact_probability(outcome.chance)
                ),
                target: CraftTradeTarget::gem_exact(out_name, level, quality, true),
                estimate_base: outcome.chaos,
                qty: 1.0,
                primary: rank == 0,
            });
        }
    }
    let verify_scope =
        format!("gem-corrupt:{outcome_kind:?}:{gem_name_for_verify}:{start_variant_for_verify}");
    let verify_headline = FloorHeadlineMode::Profit {
        estimate: profit,
        unit: "c".to_owned(),
        delta_scale: 1.0,
    };

    rsx! {
        DetailPane {
            title,
            swap_key: Some(format!(
                "gem-corrupt-{outcome_kind:?}-{gem_name_for_verify}-{start_variant_for_verify}"
            )),
            phase,
            stats,
            onclose,
            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "flex items-center gap-1.5",
                        if result.thin {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Thin"
                            }
                        } else if result.lottery {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Lottery"
                            }
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between",
                    span { class: "label-sc", "Expected Profit" }
                    SignedFigure {
                        value: profit,
                        unit: "c".to_owned(),
                        size: FigureSize::Glance,
                        muted: result.thin || profit <= 0.0,
                    }
                }
                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5 text-sm",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-buy", "1" }
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "truncate text-value", "{start_label}" }
                        }
                        PriceFigure { value: gem_cost, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                    if extra_cost > 0.005 {
                        li { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2.5 text-sm",
                            div { class: "min-w-0",
                                div { class: "flex items-center gap-2 min-w-0",
                                    span { class: "nums text-xs font-medium text-muted", "2" }
                                    span { class: "label-sc", "Use" }
                                    span { class: "truncate text-value", "{extra_label}" }
                                }
                                if outcome_kind == GemCorruptKind::Vaal {
                                    button {
                                        r#type: "button",
                                        class: "link mt-0.5 text-xs",
                                        onclick: move |_| {
                                            on_navigate.call(MarketNavTarget {
                                                tool: ToolId::Exchange,
                                                market_id: None,
                                            });
                                        },
                                        span { "Exchange" }
                                        Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                    }
                                }
                            }
                            PriceFigure { value: extra_cost, unit: "c".to_owned(), size: FigureSize::Base }
                        }
                    }
                }
                div { class: "space-y-1 pt-1",
                    h3 { class: "label-sc", "Outcomes" }
                    div { class: "rule-taper" }
                }
                if show_loading {
                    div { class: "space-y-1.5", aria_busy: "true",
                        for _ in 0..4 {
                            div { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                                div { class: "skeleton-bar w-36" }
                                div { class: "skeleton-bar w-14" }
                            }
                        }
                    }
                } else if let Some(err) = matched_error {
                    div {
                        class: "pane-content-reveal step-neutral flex items-center justify-between gap-2 px-3 py-2 text-xs text-muted",
                        span { class: "truncate", "{err}" }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm shrink-0",
                            onclick: move |_| retry_seq.set(retry_seq().wrapping_add(1)),
                            "Retry"
                        }
                    }
                } else {
                    div {
                        class: if has_inline {
                            "space-y-1.5"
                        } else {
                            "space-y-1.5 pane-content-reveal"
                        },
                        for outcome in displayed_outcomes {
                            div { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2 text-sm",
                                div { class: "flex items-center gap-2 min-w-0",
                                    span { class: "nums text-right text-xs text-muted w-12 shrink-0",
                                        "{format_exact_probability(outcome.chance)}"
                                    }
                                    span { class: "truncate text-value", "{format_corrupt_state(outcome.state)}" }
                                }
                                if let Some(chaos) = outcome.chaos {
                                    PriceFigure { value: chaos, unit: "c".to_owned() }
                                } else if outcome.state == CorruptState::Destroyed {
                                    span { class: "text-xs text-corrupted-text", "Destroyed" }
                                } else {
                                    span { class: "nums text-xs text-faint", "unpriced" }
                                }
                            }
                        }
                    }
                }
            }
            FloorVerifySection {
                row_scope_key: verify_scope,
                game,
                league: league_for_verify,
                base_unit: "c".to_owned(),
                headline: verify_headline,
                legs: verify_legs,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::gems::{
        BramblebackRow, DoryaniRow, FontPickRow, GemPrice, GemRollupRow, LevelRow, QualityRow,
        VaalRow, VendorFlipRow,
    };

    use super::*;

    fn gem_price(gem: &str, level: u8, quality: u8, chaos: f64) -> GemPrice {
        GemPrice {
            gem: gem.to_owned(),
            details_id: format!("{gem}-{level}-{quality}"),
            variant: format!("{level}/{quality}"),
            level,
            quality,
            corrupted: false,
            chaos,
            listings: Some(20),
            capped_by: None,
            asked: None,
        }
    }

    fn empty_corrupt(value: f64) -> CorruptResult {
        CorruptResult {
            outcomes: Vec::new(),
            value,
            pay_chance: 0.25,
            lottery: false,
            thin: false,
            listings: Some(20),
        }
    }

    fn way_summary(
        kind: GemWayKind,
        gem: &str,
        label: &str,
        cost: f64,
        profit: f64,
    ) -> GemWaySummary {
        GemWaySummary {
            kind,
            gem: gem.to_owned(),
            label: label.to_owned(),
            cost,
            profit,
            lottery: false,
            thin: false,
        }
    }

    fn sample_corrupt_rows() -> (Vec<VaalRow>, Vec<DoryaniRow>) {
        let vaal = vec![
            VaalRow {
                gem: "Spark".to_owned(),
                start: gem_price("Spark", 20, 0, 5.0),
                cost: 6.0,
                value: 9.0,
                profit: 3.0,
                result: empty_corrupt(9.0),
            },
            VaalRow {
                gem: "Spark".to_owned(),
                start: gem_price("Spark", 20, 20, 15.0),
                cost: 16.0,
                value: 28.0,
                profit: 12.0,
                result: empty_corrupt(28.0),
            },
        ];
        let doryani = vec![
            DoryaniRow {
                kind: DoryaniKind::VaalThenDoryani,
                gem: "Spark".to_owned(),
                start: gem_price("Spark", 20, 20, 15.0),
                cost: 90.0,
                value: 110.0,
                profit: 20.0,
                expected_temples: 0.625,
                result: empty_corrupt(110.0),
            },
            DoryaniRow {
                kind: DoryaniKind::QualityVaalDoryani,
                gem: "Spark".to_owned(),
                start: gem_price("Spark", 20, 20, 15.0),
                cost: 110.0,
                value: 165.0,
                profit: 55.0,
                expected_temples: 0.625,
                result: empty_corrupt(165.0),
            },
        ];
        (vaal, doryani)
    }

    fn sample_gems_board() -> GemsBoards {
        let (vaal, doryani) = sample_corrupt_rows();
        GemsBoards {
            fetched_at: Some(1_700_000_000),
            gem: Vec::new(),
            vaal,
            level: vec![
                LevelRow {
                    gem: "Spark".to_owned(),
                    from: gem_price("Spark", 1, 0, 1.0),
                    to: gem_price("Spark", 20, 0, 5.0),
                    profit: 4.0,
                    experience: Some(342_000_000),
                    rate: Some(1.17),
                    thin: false,
                },
                LevelRow {
                    gem: "Spark".to_owned(),
                    from: gem_price("Spark", 1, 20, 8.0),
                    to: gem_price("Spark", 20, 20, 20.0),
                    profit: 12.0,
                    experience: Some(342_000_000),
                    rate: Some(3.5),
                    thin: false,
                },
            ],
            quality: vec![
                QualityRow {
                    gem: "Spark".to_owned(),
                    from: gem_price("Spark", 1, 0, 1.0),
                    to: gem_price("Spark", 1, 20, 15.0),
                    cost: 11.0,
                    profit: 4.0,
                    thin: false,
                },
                QualityRow {
                    gem: "Spark".to_owned(),
                    from: gem_price("Spark", 20, 0, 5.0),
                    to: gem_price("Spark", 20, 20, 25.0),
                    cost: 15.0,
                    profit: 10.0,
                    thin: false,
                },
            ],
            vendor_flip: vec![VendorFlipRow {
                gem: "Faster Attacks Support".to_owned(),
                from: gem_price("Faster Attacks Support", 20, 0, 6.0),
                to: gem_price("Faster Attacks Support", 1, 20, 25.0),
                cost: 8.4,
                profit: 16.6,
                thin: false,
            }],
            colour: Vec::new(),
            pick: vec![
                FontPickRow {
                    colour: GemColour::Blue,
                    base: gem_price("Spark", 1, 0, 1.0),
                    best: gem_price("Spark of the Nova", 1, 0, 30.0),
                    profit: 29.0,
                    thin: false,
                    versions: Vec::new(),
                },
                FontPickRow {
                    colour: GemColour::Blue,
                    base: gem_price("Spark", 20, 20, 15.0),
                    best: gem_price("Spark of the Nova", 20, 20, 80.0),
                    profit: 65.0,
                    thin: false,
                    versions: Vec::new(),
                },
            ],
            brambleback: vec![BramblebackRow {
                gem: "Awakened Multistrike Support".to_owned(),
                from: gem_price("Awakened Multistrike Support", 1, 20, 500.0),
                to: gem_price("Awakened Multistrike Support", 5, 20, 900.0),
                beasts: 4,
                cost: 700.0,
                profit: 200.0,
                thin: false,
            }],
            doryani,
        }
    }

    #[test]
    fn find_gem_way_target_disambiguates_engine_rollup_variants() {
        let board = sample_gems_board();
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(GemWayKind::Vaal, "Spark", "Vaal 20/20", 16.0, 12.0)
            ),
            (TopGemTab::Vaal, None, Some("Spark:20/20".to_owned()))
        );
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(GemWayKind::Level, "Spark", "Level 1→20", 8.0, 12.0)
            ),
            (TopGemTab::Level, None, Some("Spark:1/20:20/20".to_owned()))
        );
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(GemWayKind::Quality, "Spark", "Quality 20 0→20%", 15.0, 10.0)
            ),
            (
                TopGemTab::Quality,
                None,
                Some("Spark:20/0:20/20".to_owned())
            )
        );
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(
                    GemWayKind::VendorFlip,
                    "Faster Attacks Support",
                    "Vendor Flip 20/0→1/20",
                    8.4,
                    16.6
                )
            ),
            (
                TopGemTab::VendorFlip,
                None,
                Some("Faster Attacks Support:20/0:1/20".to_owned())
            )
        );
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(
                    GemWayKind::Pick,
                    "Spark of the Nova",
                    "Font Pick 20/20",
                    15.0,
                    65.0
                )
            ),
            (
                TopGemTab::Font,
                Some(FontSubTab::Pick),
                Some("Spark:20/20".to_owned())
            )
        );
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(GemWayKind::Doryani, "Spark", "Doryani 20/20", 110.0, 55.0)
            ),
            (
                TopGemTab::Doryani,
                None,
                Some("QualityVaalDoryani:Spark:20/20".to_owned())
            )
        );
        assert_eq!(
            find_gem_way_target(
                &board,
                &way_summary(
                    GemWayKind::Brambleback,
                    "Awakened Multistrike Support",
                    "Brambleback 1→5",
                    700.0,
                    200.0
                )
            ),
            (
                TopGemTab::Brambleback,
                None,
                Some("Awakened Multistrike Support:1/20:5/20".to_owned())
            )
        );
    }

    #[test]
    fn find_gem_way_target_resolves_all_rollup_ways() {
        let mut boards = sample_gems_board();
        let spark_ways = vec![
            way_summary(GemWayKind::Doryani, "Spark", "Doryani 20/20", 110.0, 55.0),
            way_summary(GemWayKind::Vaal, "Spark", "Vaal 20/20", 16.0, 12.0),
            way_summary(GemWayKind::Level, "Spark", "Level 1→20", 8.0, 12.0),
            way_summary(GemWayKind::Quality, "Spark", "Quality 20 0→20%", 15.0, 10.0),
            way_summary(
                GemWayKind::Pick,
                "Spark of the Nova",
                "Font Pick 20/20",
                15.0,
                65.0,
            ),
        ];
        let support_ways = vec![way_summary(
            GemWayKind::VendorFlip,
            "Faster Attacks Support",
            "Vendor Flip 20/0→1/20",
            8.4,
            16.6,
        )];
        boards.gem = vec![
            GemRollupRow {
                base: "Spark".to_owned(),
                best: spark_ways[0].clone(),
                ways: spark_ways,
            },
            GemRollupRow {
                base: "Faster Attacks Support".to_owned(),
                best: support_ways[0].clone(),
                ways: support_ways,
            },
        ];

        let spark_rollup = boards
            .gem
            .iter()
            .find(|r| r.base == "Spark")
            .expect("Spark rollup row");
        assert!(spark_rollup.ways.len() >= 3);

        let support_rollup = boards
            .gem
            .iter()
            .find(|r| r.base == "Faster Attacks Support")
            .expect("Faster Attacks Support rollup row");
        assert!(
            support_rollup
                .ways
                .iter()
                .any(|w| w.kind == GemWayKind::VendorFlip),
            "expected VendorFlip way in rollup"
        );

        for way in spark_rollup.ways.iter().chain(&support_rollup.ways) {
            let (tab, font, key) = find_gem_way_target(&boards, way);
            let resolved_tab = match tab {
                TopGemTab::Vaal => GemTab::Vaal,
                TopGemTab::Doryani => GemTab::Doryani,
                TopGemTab::Quality => GemTab::Quality,
                TopGemTab::VendorFlip => GemTab::VendorFlip,
                TopGemTab::Level => GemTab::Level,
                TopGemTab::Font => match font.unwrap_or(FontSubTab::Colour) {
                    FontSubTab::Colour => GemTab::FontColour,
                    FontSubTab::Pick => GemTab::FontPick,
                },
                TopGemTab::Brambleback => GemTab::Brambleback,
                TopGemTab::Rollup => GemTab::Rollup,
            };
            let k = key.expect("resolved way key");
            assert!(
                resolve_gem_index(&boards, resolved_tab, &k).is_some(),
                "way {way:?} resolved to missing key {k}"
            );
            assert!(
                visible_position_in_gem_tab(&boards, resolved_tab, &k, false).is_some(),
                "way {way:?} missing from visible tab {resolved_tab:?}"
            );
        }
    }

    #[test]
    fn gem_tab_groups_cover_every_top_gem_tab_exactly_once() {
        let mut seen = Vec::new();
        for (heading, items) in GEM_TAB_GROUPS {
            assert_ne!(*heading, "");
            assert_ne!(*items, []);
            for &tab in *items {
                assert!(
                    !seen.contains(&tab),
                    "duplicate gem tab {tab:?} in GEM_TAB_GROUPS"
                );
                assert_eq!(TopGemTab::from_key(tab.key()), Some(tab));
                seen.push(tab);
            }
        }
        assert_eq!(seen.len(), TopGemTab::ALL.len());
        for tab in TopGemTab::ALL {
            assert!(
                seen.contains(&tab),
                "missing gem tab {tab:?} from GEM_TAB_GROUPS"
            );
        }
    }
}

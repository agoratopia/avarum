//! Boss & Encounter EV view (PoE 1 & PoE 2 Boss EV + auto drop logging,
//! plus PoE 2 Trial of the Sekhemas Unique Relics & Trial of Chaos).

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::encounters::{
    BossEncounterRow, BossEvMetrics, ChaosQuoteRow, DropRateMode, EncounterCategory,
    EncountersBoard, SekhemaRelicRow, SekhemaRunMetrics,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::boss_tracker::{BossTrackerHandle, build_boss_prompt_notification, format_run_duration};
use crate::format::{
    DecimalParseError, format_int, format_probability, format_timestamp_freshness,
    parse_decimal_input,
};
use crate::notifications::NotificationBus;
use crate::notifications::hud::BossDropPickerSection;
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::{format_dual_price_parts, scale_signed_dual_price};
use crate::ui::primitives::{
    BOARD_TALL_ROW_HEIGHT_PX, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FieldErrorBanner,
    FigureSize, FreshnessNote, ItemArtWell, ItemIcon, LeagueUnavailableState, PriceFigure,
    SignedFigure, SignedPercent, SkeletonBoard, SortDir, SortableColHead, SwitchToggle, WindowStat,
    cmp_f64, handle_board_row_keydown, next_sort_state, use_presence_value,
    use_virtual_board_with_row_height,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};
use crate::views::encounters_boss_pane::BossDetailPane;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum EncountersTab {
    #[default]
    Bosses,
    Sekhemas,
    TrialOfChaos,
}

impl EncountersTab {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Bosses => 0,
            Self::Sekhemas => 1,
            Self::TrialOfChaos => 2,
        }
    }

    const fn from_u8(v: u8, game: Game) -> Self {
        if !matches!(game, Game::Poe2) {
            return Self::Bosses;
        }
        match v {
            1 => Self::Sekhemas,
            2 => Self::TrialOfChaos,
            _ => Self::Bosses,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum BossSort {
    #[default]
    NetProfit,
    Roi,
    Entry,
    GrossEv,
    Breakeven,
    Loss25,
    Logged,
}

impl BossSort {
    const fn to_u8(self) -> u8 {
        match self {
            Self::NetProfit => 0,
            Self::Roi => 1,
            Self::Entry => 2,
            Self::GrossEv => 3,
            Self::Breakeven => 4,
            Self::Loss25 => 5,
            Self::Logged => 6,
        }
    }

    const fn default_dir(self) -> SortDir {
        match self {
            Self::Entry | Self::Breakeven | Self::Loss25 => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Roi,
            2 => Self::Entry,
            3 => Self::GrossEv,
            4 => Self::Breakeven,
            5 => Self::Loss25,
            6 => Self::Logged,
            _ => Self::NetProfit,
        }
    }
}

/// Returns the active boss drop-rate mode, pinning unauthenticated views to
/// curated priors until authenticated drop submissions are available.
#[must_use]
pub(crate) const fn effective_boss_rate_mode(
    authenticated: bool,
    selected: DropRateMode,
) -> DropRateMode {
    if authenticated {
        selected
    } else {
        DropRateMode::Priors
    }
}

/// Returns the active boss sort column and direction, falling back from the
/// hidden `Runs` column when unauthenticated.
const fn effective_boss_sort(
    authenticated: bool,
    sort: BossSort,
    dir: SortDir,
) -> (BossSort, SortDir) {
    if !authenticated && matches!(sort, BossSort::Logged) {
        (BossSort::NetProfit, BossSort::NetProfit.default_dir())
    } else {
        (sort, dir)
    }
}

/// Returns the boss table column count for empty-state `colspan`.
const fn boss_table_colspan(authenticated: bool) -> u8 {
    if authenticated { 8 } else { 7 }
}

/// Formats a losing-streak probability with semantic color and warning-glyph flag
/// (`The Never Alone Rule`).
#[must_use]
pub fn format_loss_prob_parts(prob: f64) -> (String, &'static str, bool) {
    if !prob.is_finite() {
        return ("—".to_owned(), "text-faint", false);
    }
    let clamped = prob.clamp(0.0, 1.0);
    if clamped >= 0.60 {
        (format_probability(clamped), "text-loss", true)
    } else if clamped >= 0.35 {
        (format_probability(clamped), "text-warn", true)
    } else if clamped <= 0.20 {
        (format_probability(clamped), "text-profit", false)
    } else {
        (format_probability(clamped), "text-value", false)
    }
}

fn filter_and_sort_boss_rows(
    rows: &[BossEncounterRow],
    category_filter: Option<EncounterCategory>,
    rate_mode: DropRateMode,
    needle: &str,
    sort: BossSort,
    dir: SortDir,
) -> Vec<(BossEncounterRow, Option<BossEvMetrics>)> {
    let q = needle.trim().to_ascii_lowercase();
    let mut out: Vec<(BossEncounterRow, Option<BossEvMetrics>)> = rows
        .iter()
        .filter(|r| category_filter.is_none_or(|c| r.category == c))
        .filter(|r| {
            q.is_empty()
                || r.name.to_ascii_lowercase().contains(&q)
                || r.drops
                    .iter()
                    .any(|d| d.name.to_ascii_lowercase().contains(&q))
                || r.entry_items
                    .iter()
                    .any(|e| e.name.to_ascii_lowercase().contains(&q))
        })
        .map(|r| (r.clone(), r.metrics_for(rate_mode)))
        .collect();

    out.sort_by(|(a, ma), (b, mb)| {
        let a_priced = ma.is_some();
        let b_priced = mb.is_some();
        b_priced
            .cmp(&a_priced)
            .then_with(|| a.thin.cmp(&b.thin))
            .then_with(|| match sort {
                BossSort::NetProfit => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.net_profit),
                    mb.map_or(f64::NAN, |m| m.net_profit),
                    dir,
                ),
                BossSort::Roi => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.roi),
                    mb.map_or(f64::NAN, |m| m.roi),
                    dir,
                ),
                BossSort::Entry => cmp_f64(
                    a.entry_cost.unwrap_or(f64::NAN),
                    b.entry_cost.unwrap_or(f64::NAN),
                    dir,
                ),
                BossSort::GrossEv => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.gross_ev),
                    mb.map_or(f64::NAN, |m| m.gross_ev),
                    dir,
                ),
                BossSort::Breakeven => {
                    let av = ma
                        .and_then(|m| m.breakeven_runs)
                        .map_or(f64::NAN, f64::from);
                    let bv = mb
                        .and_then(|m| m.breakeven_runs)
                        .map_or(f64::NAN, f64::from);
                    cmp_f64(av, bv, dir)
                }
                BossSort::Loss25 => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.loss_prob_25),
                    mb.map_or(f64::NAN, |m| m.loss_prob_25),
                    dir,
                ),
                BossSort::Logged => dir.apply(a.logged_runs.cmp(&b.logged_runs)),
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SekhemaSort {
    #[default]
    Profit,
    Roi,
    MinClear,
    RelicCost,
    DropFloor,
}

impl SekhemaSort {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Profit => 0,
            Self::Roi => 1,
            Self::MinClear => 2,
            Self::RelicCost => 3,
            Self::DropFloor => 4,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Roi,
            2 => Self::MinClear,
            3 => Self::RelicCost,
            4 => Self::DropFloor,
            _ => Self::Profit,
        }
    }

    const fn default_dir(self) -> SortDir {
        match self {
            Self::MinClear => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SoulCoreSort {
    #[default]
    Liquidation,
    Volume,
    Name,
}

impl SoulCoreSort {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Name => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Parses a non-negative editable entry cost (`ex`, blank treated as `0.0`).
///
/// # Errors
/// Returns a plain-sentence validation message when `raw` is not a valid non-negative number.
pub fn parse_entry_cost_input(raw: &str, label: &str) -> Result<f64, String> {
    match parse_decimal_input(raw) {
        Ok(val) if val >= 0.0 => Ok(val),
        Ok(_) => Err(format!("{label} cost must be zero or greater.")),
        Err(DecimalParseError::Empty) => Ok(0.0),
        Err(DecimalParseError::AmbiguousComma) => {
            Err("Remove commas for thousands, or use a dot for decimals.".to_owned())
        }
        Err(DecimalParseError::Invalid) => Err(format!("{label} cost must be a number.")),
    }
}

fn format_entry_cost_default(val: Option<f64>) -> String {
    match val {
        Some(v) if v.is_finite() && v > 0.0 => {
            let rounded = (v * 100.0).round() / 100.0;
            if (rounded - rounded.round()).abs() < 1.0e-6 {
                format!("{:.0}", rounded.round())
            } else {
                format!("{rounded:.2}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            }
        }
        _ => "0".to_owned(),
    }
}

fn format_listings_opt(count: Option<i64>) -> String {
    count.map_or_else(
        || "—".to_owned(),
        |c| format_int(u64::try_from(c).unwrap_or(0)),
    )
}

fn format_min_clear_rate(rate: f64) -> (String, &'static str, bool) {
    if !rate.is_finite() {
        return ("—".to_owned(), "text-faint", false);
    }
    if rate > 1.0 {
        return (">100%".to_owned(), "text-loss", true);
    }
    if rate <= 0.75 {
        (format_probability(rate), "text-profit", false)
    } else if rate <= 0.90 {
        (format_probability(rate), "text-value", false)
    } else {
        (format_probability(rate), "text-warn", true)
    }
}

fn sort_sekhema_rows(
    rows: &[SekhemaRelicRow],
    entry_cost: f64,
    include_thin: bool,
    sort: SekhemaSort,
    dir: SortDir,
) -> Vec<(SekhemaRelicRow, Option<SekhemaRunMetrics>)> {
    let mut out: Vec<(SekhemaRelicRow, Option<SekhemaRunMetrics>)> = rows
        .iter()
        .filter(|r| include_thin || !r.thin)
        .map(|r| {
            let metrics = match (r.relic_cost, r.drop_value) {
                (Some(rc), Some(dv)) => SekhemaRunMetrics::compute(rc, entry_cost, dv),
                _ => None,
            };
            (r.clone(), metrics)
        })
        .collect();

    out.sort_by(|(a, ma), (b, mb)| {
        let a_priced = ma.is_some();
        let b_priced = mb.is_some();
        b_priced
            .cmp(&a_priced)
            .then_with(|| a.thin.cmp(&b.thin))
            .then_with(|| match sort {
                SekhemaSort::Profit => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.net_profit),
                    mb.map_or(f64::NAN, |m| m.net_profit),
                    dir,
                ),
                SekhemaSort::Roi => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.roi),
                    mb.map_or(f64::NAN, |m| m.roi),
                    dir,
                ),
                SekhemaSort::MinClear => cmp_f64(
                    ma.map_or(f64::NAN, |m| m.min_clear_rate),
                    mb.map_or(f64::NAN, |m| m.min_clear_rate),
                    dir,
                ),
                SekhemaSort::RelicCost => cmp_f64(
                    a.relic_cost.unwrap_or(f64::NAN),
                    b.relic_cost.unwrap_or(f64::NAN),
                    dir,
                ),
                SekhemaSort::DropFloor => cmp_f64(
                    a.drop_value.unwrap_or(f64::NAN),
                    b.drop_value.unwrap_or(f64::NAN),
                    dir,
                ),
            })
            .then_with(|| a.relic_name.cmp(&b.relic_name))
    });
    out
}

fn filter_and_sort_soul_cores(
    rows: &[ChaosQuoteRow],
    include_thin: bool,
    needle: &str,
    sort: SoulCoreSort,
    dir: SortDir,
) -> Vec<ChaosQuoteRow> {
    let q = needle.trim().to_ascii_lowercase();
    let mut out: Vec<ChaosQuoteRow> = rows
        .iter()
        .filter(|r| include_thin || !r.thin)
        .filter(|r| q.is_empty() || r.name.to_ascii_lowercase().contains(&q))
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        a.thin
            .cmp(&b.thin)
            .then_with(|| match sort {
                SoulCoreSort::Liquidation => cmp_f64(a.sell_value, b.sell_value, dir),
                SoulCoreSort::Volume => cmp_f64(
                    a.volume_24h.unwrap_or(f64::NAN),
                    b.volume_24h.unwrap_or(f64::NAN),
                    dir,
                ),
                SoulCoreSort::Name => dir.apply(
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase()),
                ),
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Boss & Encounter EV view (PoE 1 & PoE 2 Boss EV + PoE 2 Sekhemas & Trial of Chaos).
#[allow(clippy::too_many_lines)]
#[component]
pub fn EncountersView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    #[props(default = 0)] close_detail_seq: u64,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let boss_tracker = try_use_context::<BossTrackerHandle>();
    let notif_bus = try_use_context::<NotificationBus>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Encounters, game)));

    let is_authenticated = client.as_ref().is_some_and(ApiClient::is_authenticated);
    let init_tab = EncountersTab::from_u8(init_saved.mode.unwrap_or(0), game);
    let mut active_tab = use_signal(move || init_tab);
    let (init_boss_sort, init_boss_dir) = {
        let raw = if init_tab == EncountersTab::Bosses {
            BossSort::from_u8(init_saved.sort.unwrap_or(0))
        } else {
            BossSort::NetProfit
        };
        effective_boss_sort(is_authenticated, raw, raw.default_dir())
    };
    let mut boss_sort = use_signal(move || init_boss_sort);
    let mut boss_dir = use_signal(move || init_boss_dir);
    let mut boss_category = use_signal(|| Option::<EncounterCategory>::None);
    let mut rate_mode = use_signal(|| DropRateMode::Blended);
    let mut boss_search = use_signal(|| {
        if init_tab == EncountersTab::TrialOfChaos {
            String::new()
        } else {
            init_saved.search.clone()
        }
    });
    let mut sekhema_sort = use_signal(|| {
        if init_tab == EncountersTab::Sekhemas {
            SekhemaSort::from_u8(init_saved.sort.unwrap_or(0))
        } else {
            SekhemaSort::Profit
        }
    });
    let mut sekhema_dir = use_signal(|| sekhema_sort.peek().default_dir());
    let mut core_sort = use_signal(|| SoulCoreSort::Liquidation);
    let mut core_dir = use_signal(|| SortDir::Desc);
    let mut core_search = use_signal(|| {
        if init_tab == EncountersTab::TrialOfChaos {
            init_saved.search.clone()
        } else {
            String::new()
        }
    });
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(false));
    let mut selected_id = use_signal(|| init_saved.selected.clone());

    let mut barya_input = use_signal(|| "0".to_owned());
    let mut barya_user_edited = use_signal(|| false);
    let mut ultimatum_input = use_signal(|| "0".to_owned());
    let mut ultimatum_user_edited = use_signal(|| false);

    let mut last_close_seq = use_signal(|| close_detail_seq);
    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close_seq.peek() != seq {
            last_close_seq.set(seq);
            selected_id.set(None);
        }
    }));

    let mut board_state = use_signal(|| Option::<EncountersBoard>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());

    let vboard =
        use_virtual_board_with_row_height("encounters-cores-board", BOARD_TALL_ROW_HEIGHT_PX);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        let tab = if cur_game == Game::Poe2 {
            active_tab()
        } else {
            EncountersTab::Bosses
        };
        let saved_search = match tab {
            EncountersTab::TrialOfChaos => core_search(),
            EncountersTab::Bosses | EncountersTab::Sekhemas => boss_search(),
        };
        let saved_sort = match tab {
            EncountersTab::Sekhemas => Some(sekhema_sort().to_u8()),
            EncountersTab::Bosses | EncountersTab::TrialOfChaos => Some(boss_sort().to_u8()),
        };
        mem_save.set_board(
            ToolId::Encounters,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: saved_search,
                mode: Some(tab.to_u8()),
                sort: saved_sort,
                flag: Some(include_thin()),
                selected: selected_id(),
                ..SavedViewState::default()
            },
        );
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

            if cur_game != Game::Poe2 && *active_tab.peek() != EncountersTab::Bosses {
                active_tab.set(EncountersTab::Bosses);
            }

            let is_manual = manual != *last_manual.peek();
            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };

            if is_manual {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Encounters);
            }

            let prev_scope = last_scope.peek().clone();
            if should_reset_on_scope_change(&prev_scope, &scope_key) {
                board_state.set(None);
                selected_id.set(None);
                boss_category.set(None);
                barya_user_edited.set(false);
                barya_input.set("0".to_owned());
                ultimatum_user_edited.set(false);
                ultimatum_input.set("0".to_owned());
                vboard.reset();
                loading.set(true);
            } else if board_state.peek().is_none() || is_manual {
                loading.set(true);
            }
            last_scope.set(scope_key.clone());
            error_msg.set(None);

            let task = spawn(async move {
                match api.encounters(cur_game, &league_name).await {
                    Ok(resp) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        if !*barya_user_edited.peek() {
                            barya_input.set(format_entry_cost_default(resp.default_barya_cost));
                        }
                        if !*ultimatum_user_edited.peek() {
                            ultimatum_input
                                .set(format_entry_cost_default(resp.chaos.default_ultimatum_cost));
                        }
                        board_state.set(Some(resp));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load encounters board");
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

    let cur_tab = if game == Game::Poe2 {
        active_tab()
    } else {
        EncountersTab::Bosses
    };
    let barya_parsed = parse_entry_cost_input(&barya_input(), "Djinn Barya");
    let ultimatum_parsed = parse_entry_cost_input(&ultimatum_input(), "Inscribed Ultimatum");
    let active_validation_err = match cur_tab {
        EncountersTab::Bosses => None,
        EncountersTab::Sekhemas => barya_parsed.as_ref().err().cloned(),
        EncountersTab::TrialOfChaos => ultimatum_parsed.as_ref().err().cloned(),
    };
    let effective_barya = barya_parsed.as_ref().copied().unwrap_or(0.0);
    let effective_ultimatum = ultimatum_parsed.as_ref().copied().unwrap_or(0.0);

    let board = board_state();
    let freshness = board
        .as_ref()
        .and_then(|b| b.fetched_at)
        .map(|ts| format_timestamp_freshness(Some(ts), Utc::now().timestamp()));

    let cur_rate_mode = effective_boss_rate_mode(is_authenticated, rate_mode());
    let (cur_boss_sort, cur_boss_dir) =
        effective_boss_sort(is_authenticated, boss_sort(), boss_dir());
    let boss_colspan = boss_table_colspan(is_authenticated);
    let boss_rows = board.as_ref().map_or_else(Vec::new, |b| {
        filter_and_sort_boss_rows(
            &b.bosses,
            if game == Game::Poe1 {
                boss_category()
            } else {
                None
            },
            cur_rate_mode,
            &boss_search(),
            cur_boss_sort,
            cur_boss_dir,
        )
    });
    let open_boss = if cur_tab == EncountersTab::Bosses {
        selected_id().and_then(|sid| {
            boss_rows
                .iter()
                .find(|(r, _)| r.id == sid)
                .map(|(r, _)| r.clone())
        })
    } else {
        None
    };
    let present_boss = use_presence_value(open_boss, DEFAULT_EXIT_MS);

    let sekhema_rows = board.as_ref().map_or_else(Vec::new, |b| {
        sort_sekhema_rows(
            &b.sekhemas,
            effective_barya,
            include_thin(),
            sekhema_sort(),
            sekhema_dir(),
        )
    });
    let open_sekhema = if cur_tab == EncountersTab::Sekhemas {
        selected_id().and_then(|sid| sekhema_rows.iter().find(|(r, _)| r.id == sid).cloned())
    } else {
        None
    };
    let present_sekhema = use_presence_value(open_sekhema, DEFAULT_EXIT_MS);
    let pane_cls = if present_boss.is_some() || present_sekhema.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let pane_base_unit = board.as_ref().map_or_else(
        || match game {
            Game::Poe1 => "c".to_owned(),
            Game::Poe2 => "ex".to_owned(),
        },
        |b| b.base_unit.clone(),
    );
    let pane_divine_rate = board.as_ref().and_then(|b| b.divine_rate);

    let active_boss_run = boss_tracker.and_then(|h| h.active_for(game));
    let pending_boss_prompts = boss_tracker.map_or_default(|h| h.pending_all_for(game));
    let pending_boss_prompt = pending_boss_prompts.first().cloned();
    let pending_boss_count = pending_boss_prompts.len();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
            div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                div { class: "flex flex-wrap items-center gap-3",
                    h1 { class: "title-page", "{ToolId::Encounters.label()}" }
                }
                div { class: "flex items-center gap-3",
                    if let Some(fresh) = freshness {
                        FreshnessNote {
                            freshness: fresh,
                            source: "Exchange · poe.ninja".to_owned(),
                        }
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

            if let Some(ref run) = active_boss_run {
                {
                    let boss_label = board
                        .as_ref()
                        .and_then(|b| {
                            b.bosses
                                .iter()
                                .find(|r| r.id == run.detection.primary_encounter_id)
                        })
                        .map_or(run.detection.primary_encounter_id, |r| r.name.as_str());
                    let tracking_text = match run.area_level {
                        Some(lvl) => format!("Tracking · {boss_label} · L{lvl}"),
                        None => format!("Tracking · {boss_label}"),
                    };
                    rsx! {
                        div { class: "flex shrink-0 flex-wrap items-center gap-2",
                            span { class: "tag tag-profit shrink-0",
                                Glyph { kind: GlyphKind::Encounter, size: 11 }
                                "{tracking_text}"
                            }
                        }
                    }
                }
            }

            if !has_client {
                EmptyState {
                    title: "Server not connected".to_owned(),
                    note: None,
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
                    on_retry: on_retry_leagues,
                    on_open_settings,
                }
            } else if board.is_none() && let Some(err) = error_msg() {
                BoardErrorState {
                    title: "Could not load encounter margins".to_owned(),
                    error: err,
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_open_settings,
                }
            } else if loading() && board.is_none() {
                SkeletonBoard {}
            } else if let Some(b) = board {
                {
                    let base_unit = b.base_unit.clone();
                    let divine_rate = b.divine_rate;
                    let core_rows = filter_and_sort_soul_cores(
                        &b.chaos.soul_cores,
                        include_thin(),
                        &core_search(),
                        core_sort(),
                        core_dir(),
                    );
                    let vwin = vboard.window(core_rows.len());

                    rsx! {
                        BoardRefreshErrorBanner {
                            error: error_msg(),
                            on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                            on_dismiss: move |()| error_msg.set(None),
                            on_open_settings: Some(on_open_settings),
                        }

                        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-3",
                            div { class: "flex flex-wrap items-center gap-3",
                                if game == Game::Poe2 {
                                    SegmentedTablist {
                                        id_prefix: "encounters-category".to_owned(),
                                        aria_label: "Encounter category".to_owned(),
                                        tabs: vec![
                                            TabItem::new("bosses", "Bosses"),
                                            TabItem::new("sekhemas", "Sekhemas"),
                                            TabItem::new("trial-of-chaos", "Trial of Chaos"),
                                        ],
                                        active_key: match cur_tab {
                                            EncountersTab::Bosses => "bosses",
                                            EncountersTab::Sekhemas => "sekhemas",
                                            EncountersTab::TrialOfChaos => "trial-of-chaos",
                                        }
                                        .to_owned(),
                                        on_select: move |key: String| {
                                            let target = match key.as_str() {
                                                "sekhemas" => EncountersTab::Sekhemas,
                                                "trial-of-chaos" => EncountersTab::TrialOfChaos,
                                                _ => EncountersTab::Bosses,
                                            };
                                            active_tab.set(target);
                                            selected_id.set(None);
                                            if target == EncountersTab::TrialOfChaos {
                                                vboard.reset();
                                            }
                                        },
                                    }
                                }

                                if cur_tab == EncountersTab::Bosses {
                                    if game == Game::Poe1 {
                                        div { class: "seg", role: "group", aria_label: "Boss tier filter",
                                            button {
                                                r#type: "button",
                                                class: "seg-btn",
                                                aria_pressed: boss_category().is_none().to_string(),
                                                onclick: move |_| boss_category.set(None),
                                                "All"
                                            }
                                            for cat in [
                                                EncounterCategory::Uber,
                                                EncounterCategory::Pinnacle,
                                                EncounterCategory::Invitation,
                                            ] {
                                                button {
                                                    key: "{cat.label()}",
                                                    r#type: "button",
                                                    class: "seg-btn",
                                                    aria_pressed: (boss_category() == Some(cat)).to_string(),
                                                    onclick: move |_| boss_category.set(Some(cat)),
                                                    "{cat.label()}"
                                                }
                                            }
                                        }
                                    }

                                    if is_authenticated {
                                        div { class: "seg", role: "group", aria_label: "Drop rate source",
                                            for mode in [
                                                DropRateMode::Blended,
                                                DropRateMode::Priors,
                                                DropRateMode::Logged,
                                            ] {
                                                button {
                                                    key: "{mode.label()}",
                                                    r#type: "button",
                                                    class: "seg-btn",
                                                    aria_pressed: (cur_rate_mode == mode).to_string(),
                                                    onclick: move |_| rate_mode.set(mode),
                                                    "{mode.label()}"
                                                }
                                            }
                                        }
                                    }

                                    BoardSearchInput {
                                        id: "enc-boss-search".to_owned(),
                                        value: boss_search(),
                                        placeholder: "Filter bosses or drops".to_owned(),
                                        aria_label: "Filter bosses or drops".to_owned(),
                                        oninput: move |v| boss_search.set(v),
                                        onclear: move |()| boss_search.set(String::new()),
                                    }
                                } else if cur_tab == EncountersTab::Sekhemas {
                                    div { class: "flex items-center gap-2",
                                        label { r#for: "enc-barya-cost", class: "label-sc", "Djinn Barya" }
                                        input {
                                            id: "enc-barya-cost",
                                            r#type: "text",
                                            inputmode: "decimal",
                                            class: if barya_parsed.is_err() {
                                                "field field-error nums w-24 text-right"
                                            } else {
                                                "field nums w-24 text-right"
                                            },
                                            aria_invalid: barya_parsed.is_err().to_string(),
                                            aria_describedby: if barya_parsed.is_err() {
                                                Some("enc-validation-err")
                                            } else {
                                                None
                                            },
                                            value: "{barya_input}",
                                            oninput: move |ev| {
                                                barya_user_edited.set(true);
                                                barya_input.set(ev.value());
                                            },
                                        }
                                        span { class: "nums text-xs text-muted", "{base_unit}" }
                                        if barya_user_edited() {
                                            {
                                                let reset_val = format_entry_cost_default(b.default_barya_cost);
                                                rsx! {
                                                    button {
                                                        r#type: "button",
                                                        class: "inline-action-btn",
                                                        onclick: move |_| {
                                                            barya_user_edited.set(false);
                                                            barya_input.set(reset_val.clone());
                                                        },
                                                        "Reset"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    div { class: "flex items-center gap-2",
                                        label { r#for: "enc-ultimatum-cost", class: "label-sc", "Ultimatum" }
                                        input {
                                            id: "enc-ultimatum-cost",
                                            r#type: "text",
                                            inputmode: "decimal",
                                            class: if ultimatum_parsed.is_err() {
                                                "field field-error nums w-24 text-right"
                                            } else {
                                                "field nums w-24 text-right"
                                            },
                                            aria_invalid: ultimatum_parsed.is_err().to_string(),
                                            aria_describedby: if ultimatum_parsed.is_err() {
                                                Some("enc-validation-err")
                                            } else {
                                                None
                                            },
                                            value: "{ultimatum_input}",
                                            oninput: move |ev| {
                                                ultimatum_user_edited.set(true);
                                                ultimatum_input.set(ev.value());
                                            },
                                        }
                                        span { class: "nums text-xs text-muted", "{base_unit}" }
                                        if ultimatum_user_edited() {
                                            {
                                                let reset_val = format_entry_cost_default(b.chaos.default_ultimatum_cost);
                                                rsx! {
                                                    button {
                                                        r#type: "button",
                                                        class: "inline-action-btn",
                                                        onclick: move |_| {
                                                            ultimatum_user_edited.set(false);
                                                            ultimatum_input.set(reset_val.clone());
                                                        },
                                                        "Reset"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    BoardSearchInput {
                                        id: "enc-cores-search".to_owned(),
                                        value: core_search(),
                                        placeholder: "Filter Soul Cores".to_owned(),
                                        aria_label: "Filter Soul Cores".to_owned(),
                                        oninput: move |v| {
                                            core_search.set(v);
                                            vboard.reset();
                                        },
                                        onclear: move |()| {
                                            core_search.set(String::new());
                                            vboard.reset();
                                        },
                                    }
                                }
                            }

                            if cur_tab != EncountersTab::Bosses {
                                SwitchToggle {
                                    label: "Thin".to_owned(),
                                    checked: include_thin(),
                                    onchange: move |next| {
                                        include_thin.set(next);
                                        vboard.reset();
                                    },
                                }
                            }
                        }

                        FieldErrorBanner {
                            id: Some("enc-validation-err".to_owned()),
                            error: active_validation_err,
                        }

                        if cur_tab == EncountersTab::Bosses {
                            if is_authenticated
                                && let (Some(prompt), Some(bus)) =
                                    (pending_boss_prompt.as_ref(), notif_bus)
                                && let Some(lg) =
                                    prompt.league.as_deref().or(league.as_deref())
                                && let Some(req) = {
                                    let cached_idx = try_use_context::<crate::sessions::SessionsHandle>()
                                        .and_then(|s| s.price_index.read().clone())
                                        .filter(|c| {
                                            let r = c.response();
                                            r.game == game && r.league == lg
                                        });
                                    build_boss_prompt_notification(
                                        prompt,
                                        lg,
                                        Some(&b),
                                        cached_idx
                                            .as_ref()
                                            .map(crate::sessions::CachedPriceIndex::lookup),
                                        prompt.league.as_deref().is_none()
                                            || prompt.league.as_deref() == league.as_deref(),
                                    )
                                }
                                && let Some(picker_payload) = req.boss_picker
                            {
                                {
                                    let hud_picker = picker_payload.to_hud(|file| {
                                        client
                                            .as_ref()
                                            .filter(|_| !file.is_empty())
                                            .map(|api| api.icon_url(file))
                                    });
                                    let boss_crest_src = req.icon.as_deref().and_then(|file| {
                                        client
                                            .as_ref()
                                            .filter(|_| !file.is_empty())
                                            .map(|api| api.icon_url(file))
                                    });
                                    let title = req.title.clone();
                                    let mut meta_parts = Vec::new();
                                    if let Some(lvl) = prompt.area_level {
                                        meta_parts.push(format!("L{lvl}"));
                                    }
                                    if prompt.duration_secs > 0 {
                                        meta_parts.push(format_run_duration(prompt.duration_secs));
                                    }
                                    if pending_boss_count > 1 {
                                        meta_parts.push(format!("1/{pending_boss_count}"));
                                    }
                                    let meta_tag = (!meta_parts.is_empty())
                                        .then(|| meta_parts.join(" · "));
                                    let prompt_key = prompt.prompt_dedupe_key.clone();
                                    let prompt_gen = prompt.prompt_gen;
                                    let dedupe_dismiss = prompt.prompt_dedupe_key.clone();
                                    let tracker_opt = boss_tracker;
                                    let prompt_submitting = tracker_opt
                                        .is_some_and(|h| h.is_submitting(&prompt_key));
                                    rsx! {
                                        div {
                                            key: "{prompt_key}:{prompt_gen}",
                                            class: "panel-card shrink-0 border-bronze-edge bg-open px-4 py-3",
                                            div { class: "flex items-center justify-between gap-2",
                                                div { class: "flex min-w-0 items-center gap-2.5",
                                                    ItemArtWell {
                                                        src: boss_crest_src,
                                                        size: 36,
                                                        unique: false,
                                                        lazy: false,
                                                    }
                                                    span { class: "font-nums truncate text-sm font-semibold text-title", "{title}" }
                                                }
                                                if let Some(meta) = meta_tag {
                                                    span { class: "nums shrink-0 text-xs text-muted", "{meta}" }
                                                }
                                            }
                                            BossDropPickerSection {
                                                notification_id: 0,
                                                picker: hud_picker,
                                                disabled: prompt_submitting,
                                                wide: true,
                                                onaction: move |(nid, act)| {
                                                    bus.invoke_action(nid, act);
                                                },
                                                ondismiss: move |_| {
                                                    bus.dismiss_by_dedupe_key(dedupe_dismiss.clone());
                                                    if let Some(h) = tracker_opt {
                                                        h.clear_pending_for(
                                                            game,
                                                            &dedupe_dismiss,
                                                            prompt_gen,
                                                        );
                                                    }
                                                },
                                            }
                                        }
                                    }
                                }
                            }

                            div { class: "board-card min-h-[240px] flex-1 overflow-y-auto",
                                table {
                                    class: "board",
                                    aria_rowcount: (boss_rows.len() + 1).to_string(),
                                    thead {
                                        tr {
                                            th { scope: "col", "Encounter" }
                                            SortableColHead {
                                                label: "Entry".to_owned(),
                                                active: cur_boss_sort == BossSort::Entry,
                                                sort_dir: cur_boss_dir,
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        cur_boss_sort,
                                                        cur_boss_dir,
                                                        BossSort::Entry,
                                                        BossSort::Entry.default_dir(),
                                                    );
                                                    boss_sort.set(s);
                                                    boss_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Gross EV".to_owned(),
                                                active: cur_boss_sort == BossSort::GrossEv,
                                                sort_dir: cur_boss_dir,
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        cur_boss_sort,
                                                        cur_boss_dir,
                                                        BossSort::GrossEv,
                                                        BossSort::GrossEv.default_dir(),
                                                    );
                                                    boss_sort.set(s);
                                                    boss_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Net / Run".to_owned(),
                                                active: cur_boss_sort == BossSort::NetProfit,
                                                sort_dir: cur_boss_dir,
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        cur_boss_sort,
                                                        cur_boss_dir,
                                                        BossSort::NetProfit,
                                                        BossSort::NetProfit.default_dir(),
                                                    );
                                                    boss_sort.set(s);
                                                    boss_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "ROI".to_owned(),
                                                active: cur_boss_sort == BossSort::Roi,
                                                sort_dir: cur_boss_dir,
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        cur_boss_sort,
                                                        cur_boss_dir,
                                                        BossSort::Roi,
                                                        BossSort::Roi.default_dir(),
                                                    );
                                                    boss_sort.set(s);
                                                    boss_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Break-Even".to_owned(),
                                                active: cur_boss_sort == BossSort::Breakeven,
                                                sort_dir: cur_boss_dir,
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        cur_boss_sort,
                                                        cur_boss_dir,
                                                        BossSort::Breakeven,
                                                        BossSort::Breakeven.default_dir(),
                                                    );
                                                    boss_sort.set(s);
                                                    boss_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Loss (25r)".to_owned(),
                                                active: cur_boss_sort == BossSort::Loss25,
                                                sort_dir: cur_boss_dir,
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        cur_boss_sort,
                                                        cur_boss_dir,
                                                        BossSort::Loss25,
                                                        BossSort::Loss25.default_dir(),
                                                    );
                                                    boss_sort.set(s);
                                                    boss_dir.set(d);
                                                },
                                            }
                                            if is_authenticated {
                                                SortableColHead {
                                                    label: "Runs".to_owned(),
                                                    active: cur_boss_sort == BossSort::Logged,
                                                    sort_dir: cur_boss_dir,
                                                    onclick: move |()| {
                                                        let (s, d) = next_sort_state(
                                                            cur_boss_sort,
                                                            cur_boss_dir,
                                                            BossSort::Logged,
                                                            BossSort::Logged.default_dir(),
                                                        );
                                                        boss_sort.set(s);
                                                        boss_dir.set(d);
                                                    },
                                                }
                                            }
                                        }
                                    }
                                    tbody {
                                        if boss_rows.is_empty() {
                                            tr {
                                                td { colspan: "{boss_colspan}", class: "py-8 text-center text-sm text-muted",
                                                    "No matching boss encounters."
                                                }
                                            }
                                        } else {
                                            for (idx, (row, metrics)) in boss_rows.iter().enumerate() {
                                                {
                                                    let total_len = boss_rows.len();
                                                    let rid_click = row.id.clone();
                                                    let rid_key = row.id.clone();
                                                    let is_open = selected_id().as_deref() == Some(row.id.as_str());
                                                    let entry_price = row.entry_cost.map(|v| {
                                                        format_dual_price_parts(v, &base_unit, divine_rate)
                                                    });
                                                    let gross_price = metrics.map(|m| {
                                                        format_dual_price_parts(m.gross_ev, &base_unit, divine_rate)
                                                    });
                                                    let profit_parts = metrics.map(|m| {
                                                        scale_signed_dual_price(m.net_profit, &base_unit, divine_rate)
                                                    });
                                                    let (loss_lbl, loss_cls, loss_warn) = metrics.map_or_else(
                                                        || ("—".to_owned(), "text-faint", false),
                                                        |m| format_loss_prob_parts(m.loss_prob_25),
                                                    );
                                                    let top_drop = row.drops.first().map_or("", |d| d.name.as_str());
                                                    let icon = row
                                                        .entry_items
                                                        .first()
                                                        .and_then(|e| e.icon_file.as_deref())
                                                        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                                    rsx! {
                                                        tr {
                                                            id: "enc-boss-{idx}",
                                                            key: "{row.id}",
                                                            tabindex: "0",
                                                            aria_rowindex: (idx + 2).to_string(),
                                                            aria_current: if is_open { Some("true") } else { None },
                                                            "data-lit": is_open.to_string(),
                                                            "data-muted": row.thin.to_string(),
                                                            onclick: move |_| {
                                                                if selected_id().as_deref() == Some(rid_click.as_str()) {
                                                                    selected_id.set(None);
                                                                } else {
                                                                    selected_id.set(Some(rid_click.clone()));
                                                                }
                                                            },
                                                            onkeydown: move |ev| {
                                                                match handle_board_row_keydown(
                                                                    &ev,
                                                                    idx,
                                                                    total_len,
                                                                    "enc-boss",
                                                                ) {
                                                                    Some(BoardRowAction::Activate) => {
                                                                        if selected_id().as_deref() == Some(rid_key.as_str()) {
                                                                            selected_id.set(None);
                                                                        } else {
                                                                            selected_id.set(Some(rid_key.clone()));
                                                                        }
                                                                    }
                                                                    Some(BoardRowAction::Close) => {
                                                                        selected_id.set(None);
                                                                    }
                                                                    None => {}
                                                                }
                                                            },
                                                            td {
                                                                div { class: "flex items-center gap-2.5",
                                                                    if let Some(src) = icon {
                                                                        ItemIcon { src, size: 22, lazy: true }
                                                                    }
                                                                    div { class: "min-w-0",
                                                                        div { class: "flex items-center gap-1.5",
                                                                            span { class: "row-primary truncate", "{row.name}" }
                                                                            if row.category == EncounterCategory::Uber {
                                                                                span { class: "tag shrink-0", "Uber" }
                                                                            }
                                                                            if row.thin {
                                                                                span { class: "tag tag-warn shrink-0",
                                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                                    "Thin"
                                                                                }
                                                                            }
                                                                        }
                                                                        if !top_drop.is_empty() {
                                                                            div { class: "truncate text-xs text-muted",
                                                                                "{top_drop}"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some((num, unit, sec)) = entry_price {
                                                                    div { class: "flex flex-col items-end",
                                                                        span { class: "text-sm text-body", "{num} {unit}" }
                                                                        if let Some(s) = sec {
                                                                            span { class: "text-xs text-faint", "{s}" }
                                                                        }
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some((num, unit, sec)) = gross_price {
                                                                    div { class: "flex flex-col items-end",
                                                                        span { class: "text-sm font-medium text-value", "{num} {unit}" }
                                                                        if let Some(s) = sec {
                                                                            span { class: "text-xs text-faint", "{s}" }
                                                                        }
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some((val, unit)) = profit_parts {
                                                                    SignedFigure {
                                                                        value: val,
                                                                        unit,
                                                                        size: FigureSize::Cell,
                                                                        muted: row.thin,
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some(m) = metrics {
                                                                    SignedPercent {
                                                                        ratio: m.roi,
                                                                        muted: row.thin,
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap text-xs",
                                                                if let Some(runs) = metrics.and_then(|m| m.breakeven_runs) {
                                                                    span { class: "text-value", "{runs}r" }
                                                                } else if metrics.is_some() {
                                                                    span { class: "text-loss", "Neg" }
                                                                } else {
                                                                    span { class: "text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                span { class: "inline-flex items-center justify-end gap-1 text-xs font-medium {loss_cls}",
                                                                    if loss_warn {
                                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    }
                                                                    "{loss_lbl}"
                                                                }
                                                            }
                                                            if is_authenticated {
                                                                td { class: "nums text-right whitespace-nowrap text-xs text-muted",
                                                                    if row.logged_runs > 0 {
                                                                        "{format_int(row.logged_runs)}"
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
                            }
                        } else if cur_tab == EncountersTab::Sekhemas {
                            div { class: "board-card min-h-[240px] flex-1 overflow-y-auto",
                                table {
                                    class: "board",
                                    aria_rowcount: (sekhema_rows.len() + 1).to_string(),
                                    thead {
                                        tr {
                                            th { scope: "col", "Unique Relic" }
                                            th { scope: "col", "Guaranteed Drop" }
                                            SortableColHead {
                                                label: "Relic".to_owned(),
                                                active: sekhema_sort() == SekhemaSort::RelicCost,
                                                sort_dir: sekhema_dir(),
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        sekhema_sort(),
                                                        sekhema_dir(),
                                                        SekhemaSort::RelicCost,
                                                        SekhemaSort::RelicCost.default_dir(),
                                                    );
                                                    sekhema_sort.set(s);
                                                    sekhema_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Drop Floor".to_owned(),
                                                active: sekhema_sort() == SekhemaSort::DropFloor,
                                                sort_dir: sekhema_dir(),
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        sekhema_sort(),
                                                        sekhema_dir(),
                                                        SekhemaSort::DropFloor,
                                                        SekhemaSort::DropFloor.default_dir(),
                                                    );
                                                    sekhema_sort.set(s);
                                                    sekhema_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Net Profit".to_owned(),
                                                active: sekhema_sort() == SekhemaSort::Profit,
                                                sort_dir: sekhema_dir(),
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        sekhema_sort(),
                                                        sekhema_dir(),
                                                        SekhemaSort::Profit,
                                                        SekhemaSort::Profit.default_dir(),
                                                    );
                                                    sekhema_sort.set(s);
                                                    sekhema_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "ROI".to_owned(),
                                                active: sekhema_sort() == SekhemaSort::Roi,
                                                sort_dir: sekhema_dir(),
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        sekhema_sort(),
                                                        sekhema_dir(),
                                                        SekhemaSort::Roi,
                                                        SekhemaSort::Roi.default_dir(),
                                                    );
                                                    sekhema_sort.set(s);
                                                    sekhema_dir.set(d);
                                                },
                                            }
                                            SortableColHead {
                                                label: "Min Clear".to_owned(),
                                                active: sekhema_sort() == SekhemaSort::MinClear,
                                                sort_dir: sekhema_dir(),
                                                onclick: move |()| {
                                                    let (s, d) = next_sort_state(
                                                        sekhema_sort(),
                                                        sekhema_dir(),
                                                        SekhemaSort::MinClear,
                                                        SekhemaSort::MinClear.default_dir(),
                                                    );
                                                    sekhema_sort.set(s);
                                                    sekhema_dir.set(d);
                                                },
                                            }
                                        }
                                    }
                                    tbody {
                                        if sekhema_rows.is_empty() {
                                            tr {
                                                td { colspan: "7", class: "py-8 text-center text-sm text-muted",
                                                    "No liquid Sekhema relics priced yet."
                                                }
                                            }
                                        } else {
                                            for (idx, (row, metrics)) in sekhema_rows.iter().enumerate() {
                                                {
                                                    let total_len = sekhema_rows.len();
                                                    let rid_click = row.id.clone();
                                                    let rid_key = row.id.clone();
                                                    let is_open = selected_id().as_deref() == Some(row.id.as_str());
                                                    let relic_icon = row
                                                        .relic_icon_file
                                                        .as_deref()
                                                        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                                    let drop_icon = row
                                                        .drop_icon_file
                                                        .as_deref()
                                                        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                                    let relic_price = row.relic_cost.map(|v| {
                                                        format_dual_price_parts(v, &base_unit, divine_rate)
                                                    });
                                                    let drop_price = row.drop_value.map(|v| {
                                                        format_dual_price_parts(v, &base_unit, divine_rate)
                                                    });
                                                    let profit_parts = metrics.map(|m| {
                                                        scale_signed_dual_price(
                                                            m.net_profit,
                                                            &base_unit,
                                                            divine_rate,
                                                        )
                                                    });
                                                    let (clear_lbl, clear_cls, clear_warn) = metrics.map_or_else(
                                                        || ("—".to_owned(), "text-faint", false),
                                                        |m| format_min_clear_rate(m.min_clear_rate),
                                                    );
                                                    let name_cls = if row.thin {
                                                        "truncate text-sm font-medium text-muted"
                                                    } else {
                                                        "truncate text-sm font-medium text-unique-text"
                                                    };
                                                    rsx! {
                                                        tr {
                                                            id: "enc-sekhema-{idx}",
                                                            key: "{row.id}",
                                                            tabindex: "0",
                                                            aria_rowindex: (idx + 2).to_string(),
                                                            aria_current: if is_open { Some("true") } else { None },
                                                            "data-lit": is_open.to_string(),
                                                            "data-muted": row.thin.to_string(),
                                                            onclick: move |_| {
                                                                if selected_id().as_deref() == Some(rid_click.as_str()) {
                                                                    selected_id.set(None);
                                                                } else {
                                                                    selected_id.set(Some(rid_click.clone()));
                                                                }
                                                            },
                                                            onkeydown: move |ev| {
                                                                match handle_board_row_keydown(
                                                                    &ev,
                                                                    idx,
                                                                    total_len,
                                                                    "enc-sekhema",
                                                                ) {
                                                                    Some(BoardRowAction::Activate) => {
                                                                        if selected_id().as_deref() == Some(rid_key.as_str()) {
                                                                            selected_id.set(None);
                                                                        } else {
                                                                            selected_id.set(Some(rid_key.clone()));
                                                                        }
                                                                    }
                                                                    Some(BoardRowAction::Close) => {
                                                                        selected_id.set(None);
                                                                    }
                                                                    None => {}
                                                                }
                                                            },
                                                            td {
                                                                div { class: "flex items-center gap-2.5",
                                                                    if let Some(src) = relic_icon {
                                                                        ItemIcon { src, size: 24, lazy: true }
                                                                    }
                                                                    div { class: "min-w-0",
                                                                        div { class: "flex items-center gap-1.5",
                                                                            span { class: "{name_cls}", "{row.relic_name}" }
                                                                            if row.thin {
                                                                                span { class: "tag tag-warn shrink-0",
                                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                                    "Thin"
                                                                                }
                                                                            }
                                                                        }
                                                                        div { class: "nums text-xs text-muted",
                                                                            "{row.relic_base} · {row.run_condition}"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td {
                                                                div { class: "flex items-center gap-2.5",
                                                                    if let Some(src) = drop_icon {
                                                                        ItemIcon { src, size: 24, lazy: true }
                                                                    }
                                                                    div { class: "min-w-0",
                                                                        div { class: "{name_cls}", "{row.drop_name}" }
                                                                        div { class: "nums text-xs text-muted", "{row.drop_base}" }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some((num, unit, sec)) = relic_price {
                                                                    div { class: "flex flex-col items-end",
                                                                        span { class: "text-sm text-body", "{num} {unit}" }
                                                                        if let Some(s) = sec {
                                                                            span { class: "text-xs text-faint", "{s}" }
                                                                        }
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some((num, unit, sec)) = drop_price {
                                                                    div { class: "flex flex-col items-end",
                                                                        span { class: "text-sm font-medium text-value", "{num} {unit}" }
                                                                        if let Some(s) = sec {
                                                                            span { class: "text-xs text-faint", "{s}" }
                                                                        }
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some((val, unit)) = profit_parts {
                                                                    SignedFigure {
                                                                        value: val,
                                                                        unit,
                                                                        size: FigureSize::Cell,
                                                                        muted: row.thin,
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                if let Some(m) = metrics {
                                                                    SignedPercent {
                                                                        ratio: m.roi,
                                                                        muted: row.thin,
                                                                    }
                                                                } else {
                                                                    span { class: "text-xs text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "nums text-right whitespace-nowrap",
                                                                span { class: "inline-flex items-center justify-end gap-1 text-sm font-medium {clear_cls}",
                                                                    if clear_warn {
                                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    }
                                                                    "{clear_lbl}"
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
                            // Trial of Chaos tab: 10th-room Trialmaster Fates + live SoulCores liquidation
                            div { class: "flex min-h-0 flex-1 flex-col space-y-3",
                                div { class: "panel-card shrink-0 space-y-3 p-4",
                                    div { class: "flex flex-wrap items-center justify-between gap-3",
                                        span { class: "label-sc", "10th-Room Trialmaster Fates" }
                                        div { class: "flex flex-wrap items-center gap-4",
                                            if let Some(avg) = b.chaos.avg_fate_payout {
                                                {
                                                    let (a_num, a_unit, _) = format_dual_price_parts(avg, &base_unit, divine_rate);
                                                    let net = avg - effective_ultimatum;
                                                    let (n_val, n_unit) = scale_signed_dual_price(net, &base_unit, divine_rate);
                                                    rsx! {
                                                        div { class: "flex items-center gap-1.5",
                                                            span { class: "label-sc", "1/3 Avg" }
                                                            span { class: "nums text-sm font-medium text-value", "{a_num} {a_unit}" }
                                                        }
                                                        div { class: "flex items-center gap-1.5",
                                                            span { class: "label-sc", "Fate Net" }
                                                            SignedFigure {
                                                                value: n_val,
                                                                unit: n_unit,
                                                                size: FigureSize::Cell,
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            if let Some(set_cost) = b.chaos.full_key_set_cost {
                                                {
                                                    let (s_num, s_unit, _) = format_dual_price_parts(set_cost, &base_unit, divine_rate);
                                                    rsx! {
                                                        div { class: "flex items-center gap-1.5",
                                                            span { class: "label-sc", "3-Fate Set" }
                                                            span { class: "nums text-sm text-body", "{s_num} {s_unit}" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if b.chaos.fates.is_empty() {
                                        div { class: "text-xs text-muted", "No Trialmaster Fate quotes priced yet." }
                                    } else {
                                        div { class: "grid grid-cols-1 gap-2 sm:grid-cols-3",
                                            for fate in &b.chaos.fates {
                                                {
                                                    let (p_num, p_unit, _) = format_dual_price_parts(fate.sell_value, &base_unit, divine_rate);
                                                    let icon = fate
                                                        .icon_file
                                                        .as_deref()
                                                        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                                    let mid = fate.market_id;
                                                    rsx! {
                                                        button {
                                                            key: "{fate.name}",
                                                            r#type: "button",
                                                            disabled: mid.is_none(),
                                                            class: "well flex items-center justify-between gap-2 px-3 py-2 text-left enabled:cursor-pointer enabled:hover:bg-hover",
                                                            onclick: move |_| {
                                                                if let Some(id) = mid {
                                                                    on_navigate.call(MarketNavTarget {
                                                                        tool: ToolId::Exchange,
                                                                        market_id: Some(id),
                                                                    });
                                                                }
                                                            },
                                                            div { class: "flex min-w-0 items-center gap-2",
                                                                if let Some(src) = icon {
                                                                    ItemIcon { src, size: 20, lazy: true }
                                                                }
                                                                span { class: "truncate text-xs font-medium text-value", "{fate.name}" }
                                                            }
                                                            div { class: "flex shrink-0 items-center gap-1.5",
                                                                if fate.thin {
                                                                    span { class: "tag tag-warn shrink-0",
                                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                        "Thin"
                                                                    }
                                                                }
                                                                span { class: "nums text-sm font-medium text-value", "{p_num} {p_unit}" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                div {
                                    class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                    "data-vboard": vboard.id(),
                                    onmounted: move |_| vboard.measure(),
                                    table {
                                        class: "board",
                                        aria_rowcount: (core_rows.len() + 1).to_string(),
                                        thead {
                                            tr {
                                                SortableColHead {
                                                    label: "Soul Core".to_owned(),
                                                    align_right: false,
                                                    active: core_sort() == SoulCoreSort::Name,
                                                    sort_dir: core_dir(),
                                                    onclick: move |()| {
                                                        let (s, d) = next_sort_state(
                                                            core_sort(),
                                                            core_dir(),
                                                            SoulCoreSort::Name,
                                                            SoulCoreSort::Name.default_dir(),
                                                        );
                                                        core_sort.set(s);
                                                        core_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Liquidation".to_owned(),
                                                    active: core_sort() == SoulCoreSort::Liquidation,
                                                    sort_dir: core_dir(),
                                                    onclick: move |()| {
                                                        let (s, d) = next_sort_state(
                                                            core_sort(),
                                                            core_dir(),
                                                            SoulCoreSort::Liquidation,
                                                            SoulCoreSort::Liquidation.default_dir(),
                                                        );
                                                        core_sort.set(s);
                                                        core_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "24h Vol".to_owned(),
                                                    active: core_sort() == SoulCoreSort::Volume,
                                                    sort_dir: core_dir(),
                                                    onclick: move |()| {
                                                        let (s, d) = next_sort_state(
                                                            core_sort(),
                                                            core_dir(),
                                                            SoulCoreSort::Volume,
                                                            SoulCoreSort::Volume.default_dir(),
                                                        );
                                                        core_sort.set(s);
                                                        core_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                th { scope: "col", class: "board-detail text-right", "Source" }
                                            }
                                        }
                                        tbody {
                                            if core_rows.is_empty() {
                                                tr {
                                                    td { colspan: "4", class: "py-8 text-center text-sm text-muted",
                                                        "No matching Soul Core quotes."
                                                    }
                                                }
                                            } else {
                                                if vwin.top_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                                                }
                                                for (offset, row) in core_rows[vwin.start..vwin.end].iter().enumerate() {
                                                    {
                                                        let idx = vwin.start + offset;
                                                        let total_len = core_rows.len();
                                                        let mid = row.market_id;
                                                        let icon = row
                                                            .icon_file
                                                            .as_deref()
                                                            .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                                        let (p_num, p_unit, p_sec) = format_dual_price_parts(
                                                            row.sell_value,
                                                            &base_unit,
                                                            divine_rate,
                                                        );
                                                        rsx! {
                                                            tr {
                                                                id: "enc-core-{idx}",
                                                                key: "{row.name}",
                                                                tabindex: "0",
                                                                aria_rowindex: (idx + 2).to_string(),
                                                                "data-muted": row.thin.to_string(),
                                                                onclick: move |_| {
                                                                    if let Some(id) = mid {
                                                                        on_navigate.call(MarketNavTarget {
                                                                            tool: ToolId::Exchange,
                                                                            market_id: Some(id),
                                                                        });
                                                                    }
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if let Some(BoardRowAction::Activate) =
                                                                        vboard.handle_row_keydown(&ev, idx, total_len, "enc-core")
                                                                        && let Some(id) = mid
                                                                    {
                                                                        on_navigate.call(MarketNavTarget {
                                                                            tool: ToolId::Exchange,
                                                                            market_id: Some(id),
                                                                        });
                                                                    }
                                                                },
                                                                td {
                                                                    div { class: "flex items-center gap-2.5",
                                                                        if let Some(src) = icon {
                                                                            ItemIcon { src, size: 22, lazy: true }
                                                                        }
                                                                        span { class: "row-primary truncate", "{row.name}" }
                                                                        if row.thin {
                                                                            span { class: "tag tag-warn shrink-0",
                                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                                "Thin"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "nums text-right whitespace-nowrap",
                                                                    div { class: "flex flex-col items-end",
                                                                        span { class: "text-sm font-medium text-value", "{p_num} {p_unit}" }
                                                                        if let Some(s) = p_sec {
                                                                            span { class: "text-xs text-faint", "{s}" }
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "nums text-right whitespace-nowrap",
                                                                    if let Some(vol) = row.volume_24h {
                                                                        PriceFigure {
                                                                            value: vol,
                                                                            unit: "div".to_owned(),
                                                                            muted: row.thin,
                                                                        }
                                                                    } else {
                                                                        span { class: "text-xs text-faint", "—" }
                                                                    }
                                                                }
                                                                td { class: "board-detail text-right text-xs text-muted whitespace-nowrap",
                                                                    if row.from_exchange { "Exchange" } else { "Ninja" }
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
                }
            }
            }

            if let Some((boss_row, pane_phase)) = present_boss {
                BossDetailPane {
                    row: boss_row,
                    phase: pane_phase,
                    game,
                    league: league.clone(),
                    client: client.clone(),
                    base_unit: pane_base_unit.clone(),
                    divine_rate: pane_divine_rate,
                    rate_mode: cur_rate_mode,
                    board_rev,
                    on_navigate,
                    on_submission_changed: move |()| {
                        manual_reload.set(manual_reload().wrapping_add(1));
                    },
                    on_close: move |()| selected_id.set(None),
                }
            } else if let Some(((row, metrics), pane_phase)) = present_sekhema {
                {
                    let stats = vec![
                        WindowStat {
                            label: "Relic Listings".to_owned(),
                            value: format_listings_opt(row.relic_listings),
                        },
                        WindowStat {
                            label: "Drop Listings".to_owned(),
                            value: format_listings_opt(row.drop_listings),
                        },
                        WindowStat {
                            label: "Condition".to_owned(),
                            value: row.run_condition.clone(),
                        },
                    ];
                    rsx! {
                        DetailPane {
                            title: row.relic_name.clone(),
                            swap_key: Some(row.id.clone()),
                            phase: Some(pane_phase),
                            stats,
                            onclose: move |()| selected_id.set(None),
                            if let (Some(rc), Some(dv), Some(m)) = (row.relic_cost, row.drop_value, metrics) {
                                {
                                    let (tc_num, tc_unit, _) = format_dual_price_parts(
                                        m.total_cost,
                                        &pane_base_unit,
                                        pane_divine_rate,
                                    );
                                    let (clear_lbl, clear_cls, clear_warn) =
                                        format_min_clear_rate(m.min_clear_rate);
                                    rsx! {
                                        div { class: "space-y-4",
                                            div { class: "flex items-baseline justify-between gap-2",
                                                span { class: "label-sc", "Total Cost" }
                                                span { class: "nums text-sm font-medium text-value", "{tc_num} {tc_unit}" }
                                            }
                                            div { class: "flex items-baseline justify-between gap-2",
                                                span { class: "label-sc", "Break-Even Clear" }
                                                span { class: "inline-flex items-center gap-1 nums text-sm font-medium {clear_cls}",
                                                    if clear_warn {
                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    }
                                                    "{clear_lbl}"
                                                }
                                            }
                                            div { class: "well space-y-2 p-3",
                                                span { class: "label-sc block", "EV by Clear Rate" }
                                                for rate in [1.0_f64, 0.90, 0.75] {
                                                    if let Some(ev) = SekhemaRunMetrics::ev_at_clear_rate(rc, effective_barya, dv, rate) {
                                                        {
                                                            let (ev_val, ev_unit) = scale_signed_dual_price(
                                                                ev,
                                                                &pane_base_unit,
                                                                pane_divine_rate,
                                                            );
                                                            rsx! {
                                                                div {
                                                                    key: "{rate}",
                                                                    class: "flex items-center justify-between text-xs",
                                                                    span { class: "nums text-muted", "{format_probability(rate)}" }
                                                                    SignedFigure {
                                                                        value: ev_val,
                                                                        unit: ev_unit,
                                                                        size: FigureSize::Cell,
                                                                        muted: row.thin,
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
    fn entry_cost_parser_and_default_formatter_validate_cleanly() {
        assert_eq!(parse_entry_cost_input("", "Djinn Barya"), Ok(0.0));
        assert_eq!(parse_entry_cost_input("12.5", "Djinn Barya"), Ok(12.5));
        assert_eq!(parse_entry_cost_input("2,5", "Djinn Barya"), Ok(2.5));
        assert!(parse_entry_cost_input("-1", "Djinn Barya").is_err());
        assert!(parse_entry_cost_input("abc", "Djinn Barya").is_err());

        assert_eq!(format_entry_cost_default(None), "0");
        assert_eq!(format_entry_cost_default(Some(50.0)), "50");
        assert_eq!(format_entry_cost_default(Some(12.5)), "12.5");
    }

    #[test]
    fn sekhema_sort_recomputes_margins_with_live_entry_cost_and_ranks_liquid_first() {
        let rows = vec![
            SekhemaRelicRow {
                id: "a".to_owned(),
                relic_name: "Thin Relic".to_owned(),
                relic_base: "Seal Relic".to_owned(),
                run_condition: "Zarokh".to_owned(),
                relic_icon_file: None,
                relic_cost: Some(100.0),
                relic_listings: Some(2),
                drop_name: "Drop A".to_owned(),
                drop_base: "Base A".to_owned(),
                drop_icon_file: None,
                drop_value: Some(500.0),
                drop_listings: Some(10),
                baseline: None,
                thin: true,
            },
            SekhemaRelicRow {
                id: "b".to_owned(),
                relic_name: "Liquid Relic".to_owned(),
                relic_base: "Incense Relic".to_owned(),
                run_condition: "1-Honour".to_owned(),
                relic_icon_file: None,
                relic_cost: Some(200.0),
                relic_listings: Some(20),
                drop_name: "Drop B".to_owned(),
                drop_base: "Base B".to_owned(),
                drop_icon_file: None,
                drop_value: Some(300.0),
                drop_listings: Some(20),
                baseline: None,
                thin: false,
            },
        ];

        let sorted = sort_sekhema_rows(&rows, 25.0, true, SekhemaSort::Profit, SortDir::Desc);
        assert_eq!(sorted[0].0.id, "b");
        let m = sorted[0].1.expect("liquid metrics");
        assert!((m.total_cost - 225.0).abs() < 1.0e-6);
        assert!((m.net_profit - 75.0).abs() < 1.0e-6);
        assert!((m.min_clear_rate - 0.75).abs() < 1.0e-6);

        let liquid_only = sort_sekhema_rows(&rows, 25.0, false, SekhemaSort::Profit, SortDir::Desc);
        assert_eq!(liquid_only.len(), 1);
        assert_eq!(liquid_only[0].0.id, "b");

        // MinClear default_dir is Asc; unpriced rows stay last in both directions.
        assert_eq!(SekhemaSort::MinClear.default_dir(), SortDir::Asc);
        let mut with_unpriced = rows.clone();
        with_unpriced.push(SekhemaRelicRow {
            id: "c".to_owned(),
            relic_name: "Unpriced Relic".to_owned(),
            relic_base: "Urn Relic".to_owned(),
            run_condition: "Zarokh".to_owned(),
            relic_icon_file: None,
            relic_cost: None,
            relic_listings: None,
            drop_name: "Drop C".to_owned(),
            drop_base: "Base C".to_owned(),
            drop_icon_file: None,
            drop_value: None,
            drop_listings: None,
            baseline: None,
            thin: false,
        });
        let by_clear_asc = sort_sekhema_rows(
            &with_unpriced,
            0.0,
            true,
            SekhemaSort::MinClear,
            SortDir::Asc,
        );
        assert_eq!(by_clear_asc[2].0.id, "c");
        let by_clear_desc = sort_sekhema_rows(
            &with_unpriced,
            0.0,
            true,
            SekhemaSort::MinClear,
            SortDir::Desc,
        );
        assert_eq!(by_clear_desc[2].0.id, "c");
    }

    #[test]
    fn soul_core_filter_and_sort_keeps_missing_volume_last_and_applies_search_and_thin() {
        let cores = vec![
            ChaosQuoteRow {
                name: "Soul Core of Azcapa".to_owned(),
                icon_file: None,
                sell_value: 150.0,
                buy_cost: None,
                from_exchange: true,
                volume_24h: Some(80.0),
                thin: false,
                market_id: Some(1),
            },
            ChaosQuoteRow {
                name: "Soul Core of Zalatl".to_owned(),
                icon_file: None,
                sell_value: 40.0,
                buy_cost: None,
                from_exchange: false,
                volume_24h: None,
                thin: false,
                market_id: None,
            },
            ChaosQuoteRow {
                name: "Soul Core of Thin".to_owned(),
                icon_file: None,
                sell_value: 300.0,
                buy_cost: None,
                from_exchange: false,
                volume_24h: Some(0.5),
                thin: true,
                market_id: None,
            },
        ];

        let liquid =
            filter_and_sort_soul_cores(&cores, false, "", SoulCoreSort::Volume, SortDir::Asc);
        assert_eq!(liquid.len(), 2);
        // None volume_24h stays last even on ascending sort.
        assert_eq!(liquid[0].name, "Soul Core of Azcapa");
        assert_eq!(liquid[1].name, "Soul Core of Zalatl");

        let searched =
            filter_and_sort_soul_cores(&cores, true, "zalatl", SoulCoreSort::Name, SortDir::Asc);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].name, "Soul Core of Zalatl");
    }

    #[test]
    fn loss_prob_formatting_and_boss_sorting_respect_rate_mode_and_search() {
        let (lbl_low, cls_low, warn_low) = format_loss_prob_parts(0.15);
        assert_eq!(lbl_low, "15%");
        assert_eq!(cls_low, "text-profit");
        assert!(!warn_low);

        let (lbl_hi, cls_hi, warn_hi) = format_loss_prob_parts(0.72);
        assert_eq!(lbl_hi, "72%");
        assert_eq!(cls_hi, "text-loss");
        assert!(warn_hi);

        let boss = BossEncounterRow {
            id: "poe1-uber-eater".to_owned(),
            name: "Uber Eater of Worlds".to_owned(),
            category: EncounterCategory::Uber,
            prompt_mode: avarum_core::encounters::DropPromptMode::SinglePick,
            entry_items: Vec::new(),
            entry_cost: Some(120.0),
            drops: vec![avarum_core::encounters::BossDropRow {
                name: "Nimis".to_owned(),
                icon_file: None,
                unit_value: Some(7500.0),
                listings: Some(25),
                prior_rate: 0.02,
                logged_hits: 0,
                logged_qty: 0,
                logged_rate: None,
                blended_rate: 0.02,
                from_exchange: false,
                market_id: None,
                thin: false,
            }],
            logged_runs: 0,
            metrics_priors: Some(BossEvMetrics {
                entry_cost: 120.0,
                gross_ev: 150.0,
                net_profit: 30.0,
                roi: 0.25,
                std_dev: 1050.0,
                loss_prob_10: 0.82,
                loss_prob_25: 0.60,
                loss_prob_50: 0.36,
                breakeven_runs: Some(35),
            }),
            metrics_logged: None,
            metrics_blended: Some(BossEvMetrics {
                entry_cost: 120.0,
                gross_ev: 150.0,
                net_profit: 30.0,
                roi: 0.25,
                std_dev: 1050.0,
                loss_prob_10: 0.82,
                loss_prob_25: 0.60,
                loss_prob_50: 0.36,
                breakeven_runs: Some(35),
            }),
            thin: false,
        };

        let found_by_drop = filter_and_sort_boss_rows(
            std::slice::from_ref(&boss),
            Some(EncounterCategory::Uber),
            DropRateMode::Blended,
            "nimis",
            BossSort::NetProfit,
            SortDir::Desc,
        );
        assert_eq!(found_by_drop.len(), 1);
        assert!(found_by_drop[0].1.is_some());

        let logged_only = filter_and_sort_boss_rows(
            std::slice::from_ref(&boss),
            None,
            DropRateMode::Logged,
            "",
            BossSort::NetProfit,
            SortDir::Desc,
        );
        assert_eq!(logged_only.len(), 1);
        assert!(logged_only[0].1.is_none());
    }

    #[test]
    fn unauthenticated_boss_view_pins_priors_and_falls_back_from_logged_sort() {
        assert_eq!(
            effective_boss_rate_mode(false, DropRateMode::Blended),
            DropRateMode::Priors
        );
        assert_eq!(
            effective_boss_rate_mode(false, DropRateMode::Logged),
            DropRateMode::Priors
        );
        assert_eq!(
            effective_boss_rate_mode(true, DropRateMode::Blended),
            DropRateMode::Blended
        );
        assert_eq!(
            effective_boss_rate_mode(true, DropRateMode::Logged),
            DropRateMode::Logged
        );

        assert_eq!(
            effective_boss_sort(false, BossSort::Logged, SortDir::Asc),
            (BossSort::NetProfit, SortDir::Desc)
        );
        assert_eq!(
            effective_boss_sort(false, BossSort::Roi, SortDir::Asc),
            (BossSort::Roi, SortDir::Asc)
        );
        assert_eq!(
            effective_boss_sort(true, BossSort::Logged, SortDir::Asc),
            (BossSort::Logged, SortDir::Asc)
        );

        assert_eq!(boss_table_colspan(false), 7);
        assert_eq!(boss_table_colspan(true), 8);
    }
}

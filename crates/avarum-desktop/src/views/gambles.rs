//! Break-even hit-rate board for PoE 2 `Orb of Chance` and PoE 1
//! `Tainted Mythic Orb` gambles with local base-cost and optional assumed
//! hit-rate (`1 in X`) EV/ROI previews.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::gambles::{GambleBaseRow, GamblesBoard, break_even_attempts, implied_ev_and_roi};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    DecimalParseError, format_amount, format_clean_amount, format_int, format_signed,
    format_signed_percent, format_timestamp_freshness, parse_decimal_input,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, changed_tint_class, figure_key};
use crate::ui::price_check_parts::{format_dual_price_parts, scale_signed_dual_price};
use crate::ui::primitives::{
    AlternateLeagueButton, BOARD_TALL_ROW_HEIGHT_PX, BoardErrorState, BoardRefreshErrorBanner,
    BoardRowAction, BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState,
    FieldErrorBanner, FigureSize, FreshnessNote, ItemIcon, LeagueUnavailableState, PresencePhase,
    PriceFigure, SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, SortDir,
    SortableColHead, SwitchToggle, WindowStat, cmp_f64, cmp_opt_u64, cmp_str_ci,
    is_transient_decimal_draft, next_sort_state, select_visible_calc_error, use_debounced_query,
    use_deferred_validation, use_presence_value, use_virtual_board_with_row_height,
};

/// Pool-size filter for the break-even gamble board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PoolFilter {
    /// Show both single-unique and multi-unique bases.
    #[default]
    All,
    /// Show only bases with a single chanceable unique (`pool_size == 1`).
    Single,
    /// Show only bases with multiple chanceable uniques (`pool_size > 1`).
    Multi,
}

impl PoolFilter {
    const ALL: [Self; 3] = [Self::All, Self::Single, Self::Multi];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Single => "Single",
            Self::Multi => "Multi",
        }
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::All => 0,
            Self::Single => 1,
            Self::Multi => 2,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Single,
            2 => Self::Multi,
            _ => Self::All,
        }
    }

    const fn matches(self, pool_size: usize) -> bool {
        match self {
            Self::All => true,
            Self::Single => pool_size == 1,
            Self::Multi => pool_size > 1,
        }
    }
}

/// Active sort column for the break-even gamble board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GamblesSort {
    /// Highest break-even `1 in N` first (default; liquid rows ranked before thin).
    #[default]
    BreakEven,
    /// Highest top unique price first.
    TargetPrice,
    /// Deepest top unique listing count first.
    Listings,
    /// Alphabetical base type name.
    Base,
    /// Highest implied EV per attempt (when local assumed `1 in X` is set).
    ImpliedEv,
    /// Highest implied ROI (when local assumed `1 in X` is set).
    ImpliedRoi,
}

impl GamblesSort {
    const fn to_u8(self) -> u8 {
        match self {
            Self::BreakEven => 0,
            Self::TargetPrice => 1,
            Self::Listings => 2,
            Self::Base => 3,
            Self::ImpliedEv => 4,
            Self::ImpliedRoi => 5,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::TargetPrice,
            2 => Self::Listings,
            3 => Self::Base,
            4 => Self::ImpliedEv,
            5 => Self::ImpliedRoi,
            _ => Self::BreakEven,
        }
    }
}

/// Parses an optional local base-item cost (`>= 0`, unambiguous decimal comma supported).
///
/// Empty input returns `Ok(0.0)`.
///
/// # Errors
/// Returns a plain-sentence validation message when the value is non-numeric, negative,
/// or uses an ambiguous comma thousands separator.
pub fn parse_base_cost(raw: &str) -> Result<f64, String> {
    match parse_decimal_input(raw) {
        Ok(v) if v >= 0.0 => Ok(v),
        Ok(_) | Err(DecimalParseError::Invalid) => {
            Err("Enter a base cost of 0 or greater.".to_owned())
        }
        Err(DecimalParseError::Empty) => Ok(0.0),
        Err(DecimalParseError::AmbiguousComma) => {
            Err("Remove commas from thousands, or use a dot for decimals.".to_owned())
        }
    }
}

/// Parses an optional local assumed hit-rate divisor `X` representing `1 in X` (`>= 1`).
///
/// Empty input returns `Ok(None)` so the board stays strictly odds-free.
///
/// # Errors
/// Returns a plain-sentence validation message when the value is below 1, non-numeric,
/// or uses an ambiguous comma thousands separator.
pub fn parse_assumed_odds(raw: &str) -> Result<Option<f64>, String> {
    match parse_decimal_input(raw) {
        Ok(v) if v >= 1.0 => Ok(Some(v)),
        Ok(_) => Err("Assumed odds must be at least 1 in 1.".to_owned()),
        Err(DecimalParseError::Empty) => Ok(None),
        Err(DecimalParseError::AmbiguousComma) => {
            Err("Remove commas from thousands, or use a dot for decimals.".to_owned())
        }
        Err(DecimalParseError::Invalid) => {
            Err("Enter a number of attempts of at least 1.".to_owned())
        }
    }
}

/// Formats a break-even attempt count as `1 in N` with clean precision.
///
/// Values below `1.0` (target sells below attempt cost) display as `"< 1 in 1"`.
#[must_use]
pub fn format_one_in(attempts: f64) -> String {
    if !attempts.is_finite() || attempts <= 0.0 {
        return "—".to_owned();
    }
    if attempts < 1.0 {
        return "< 1 in 1".to_owned();
    }
    if attempts >= 100.0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rounded = attempts.round() as u64;
        format!("1 in {}", format_int(rounded))
    } else if attempts >= 10.0 {
        format!("1 in {}", format_clean_amount(attempts))
    } else {
        format!("1 in {attempts:.2}")
    }
}

fn format_listing_count(count: i64) -> String {
    format_int(u64::try_from(count).unwrap_or(0))
}

fn dual_price(
    amount_base: f64,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> (f64, String, Option<String>) {
    let (_, primary_unit, sec) = format_dual_price_parts(amount_base, base_unit, divine_rate);
    let primary_val = if primary_unit == "div" {
        divine_rate
            .filter(|&dr| dr.is_finite() && dr > 0.0)
            .map_or(amount_base, |dr| amount_base / dr)
    } else {
        amount_base
    };
    (primary_val, primary_unit, sec)
}

fn signed_dual_price(
    amount_base: f64,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> (f64, String, Option<String>) {
    let (primary_val, primary_unit) = scale_signed_dual_price(amount_base, base_unit, divine_rate);
    let sec =
        (primary_unit == "div").then(|| format!("{} {base_unit}", format_signed(amount_base)));
    (primary_val, primary_unit, sec)
}

/// Derived live row metrics combining server break-even row with local base cost & optional assumed odds.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedGambleRow {
    /// Underlying server row.
    pub row: GambleBaseRow,
    /// Effective top target break-even `1 in N` at `orb_cost + base_cost`.
    pub effective_break_even: f64,
    /// Optional implied EV per attempt when local `assumed_one_in` is provided.
    pub implied_ev: Option<f64>,
    /// Optional implied ROI ratio when local `assumed_one_in` is provided.
    pub implied_roi: Option<f64>,
}

/// Filter, local assumption, and sort parameters for [`filter_and_sort_rows_dir`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GamblesQuery<'a> {
    /// Live gamble orb buy cost in league base currency.
    pub orb_cost: f64,
    /// Optional local base-item cost (`>= 0`).
    pub base_cost: f64,
    /// Optional local assumed hit-rate divisor (`1 in X`).
    pub assumed_one_in: Option<f64>,
    /// Pool-size filter (`All`, `Single`, `Multi`).
    pub pool_filter: PoolFilter,
    /// Whether thin-liquidity rows are included.
    pub include_thin: bool,
    /// Substring filter matching base type, item class, or any unique in the pool.
    pub needle: &'a str,
    /// Active sort column.
    pub sort: GamblesSort,
    /// Active sort direction.
    pub sort_dir: SortDir,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ComputedGambleIndex {
    idx: usize,
    effective_break_even: f64,
    implied_ev: Option<f64>,
    implied_roi: Option<f64>,
}

fn filter_and_sort_row_indices(
    rows: &[GambleBaseRow],
    query: GamblesQuery<'_>,
) -> Vec<ComputedGambleIndex> {
    let GamblesQuery {
        orb_cost,
        base_cost,
        assumed_one_in,
        pool_filter,
        include_thin,
        needle,
        sort,
        sort_dir,
    } = query;
    let q = needle.trim().to_ascii_lowercase();
    let effective_sort = match (sort, assumed_one_in) {
        (GamblesSort::ImpliedEv | GamblesSort::ImpliedRoi, None) => GamblesSort::BreakEven,
        (s, _) => s,
    };

    let mut out: Vec<ComputedGambleIndex> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| pool_filter.matches(r.pool_size))
        .filter(|(_, r)| include_thin || !r.thin)
        .filter(|(_, r)| {
            q.is_empty()
                || r.base_type.to_ascii_lowercase().contains(&q)
                || r.top_unique_name.to_ascii_lowercase().contains(&q)
                || r.item_class
                    .as_deref()
                    .is_some_and(|c| c.to_ascii_lowercase().contains(&q))
                || r.outcomes
                    .iter()
                    .any(|o| o.unique_name.to_ascii_lowercase().contains(&q))
                || r.unpriced_uniques
                    .iter()
                    .any(|u| u.to_ascii_lowercase().contains(&q))
        })
        .map(|(idx, r)| {
            let effective_break_even =
                break_even_attempts(r.top_price, orb_cost, base_cost).unwrap_or(0.0);
            let (implied_ev, implied_roi) = assumed_one_in
                .and_then(|x| implied_ev_and_roi(r.top_price, orb_cost, base_cost, x))
                .map_or((None, None), |(ev, roi)| (Some(ev), Some(roi)));
            ComputedGambleIndex {
                idx,
                effective_break_even,
                implied_ev,
                implied_roi,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        let ra = &rows[a.idx];
        let rb = &rows[b.idx];
        ra.thin
            .cmp(&rb.thin)
            .then_with(|| match effective_sort {
                GamblesSort::BreakEven => {
                    cmp_f64(a.effective_break_even, b.effective_break_even, sort_dir)
                }
                GamblesSort::TargetPrice => cmp_f64(ra.top_price, rb.top_price, sort_dir),
                GamblesSort::Listings => {
                    let a_l = ra.top_listings.and_then(|v| u64::try_from(v).ok());
                    let b_l = rb.top_listings.and_then(|v| u64::try_from(v).ok());
                    cmp_opt_u64(a_l, b_l, sort_dir)
                }
                GamblesSort::Base => cmp_str_ci(&ra.base_type, &rb.base_type, sort_dir),
                GamblesSort::ImpliedEv => cmp_f64(
                    a.implied_ev.unwrap_or(f64::NEG_INFINITY),
                    b.implied_ev.unwrap_or(f64::NEG_INFINITY),
                    sort_dir,
                ),
                GamblesSort::ImpliedRoi => cmp_f64(
                    a.implied_roi.unwrap_or(f64::NEG_INFINITY),
                    b.implied_roi.unwrap_or(f64::NEG_INFINITY),
                    sort_dir,
                ),
            })
            .then_with(|| b.effective_break_even.total_cmp(&a.effective_break_even))
            .then_with(|| rb.top_price.total_cmp(&ra.top_price))
            .then_with(|| ra.base_type.cmp(&rb.base_type))
    });
    out
}

/// Pure filter, local recalculation, and bidirectional sort helper applied to [`GamblesBoard::rows`].
#[cfg(test)]
#[must_use]
pub fn filter_and_sort_rows_dir(
    rows: &[GambleBaseRow],
    query: GamblesQuery<'_>,
) -> Vec<ComputedGambleRow> {
    filter_and_sort_row_indices(rows, query)
        .into_iter()
        .map(|entry| ComputedGambleRow {
            row: rows[entry.idx].clone(),
            effective_break_even: entry.effective_break_even,
            implied_ev: entry.implied_ev,
            implied_roi: entry.implied_roi,
        })
        .collect()
}

fn gambles_figure_snapshot(
    board: &GamblesBoard,
    base_cost: f64,
    assumed_one_in: Option<f64>,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let orb_cost = board.orb.as_ref().map_or(0.0, |o| o.unit_cost);
    for row in &board.rows {
        let (price_val, price_unit, _) =
            dual_price(row.top_price, &board.base_unit, board.divine_rate);
        let be = break_even_attempts(row.top_price, orb_cost, base_cost).unwrap_or(0.0);
        map.insert(
            figure_key(&row.base_key, "price"),
            format!("{} {price_unit}", format_amount(price_val)),
        );
        map.insert(figure_key(&row.base_key, "be"), format_one_in(be));
        if let Some((ev, roi)) =
            assumed_one_in.and_then(|x| implied_ev_and_roi(row.top_price, orb_cost, base_cost, x))
        {
            let (ev_val, ev_unit, _) = signed_dual_price(ev, &board.base_unit, board.divine_rate);
            map.insert(
                figure_key(&row.base_key, "ev"),
                format!("{} {ev_unit}", format_signed(ev_val)),
            );
            map.insert(figure_key(&row.base_key, "roi"), format_signed_percent(roi));
        }
    }
    map
}

/// Break-even hit-rate board view for PoE 2 `Orb of Chance` and PoE 1 `Tainted Mythic Orb`.
#[allow(clippy::too_many_lines)]
#[component]
pub fn GamblesView(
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
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Gambles, game)));

    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut pool_filter = use_signal(|| PoolFilter::from_u8(init_saved.mode.unwrap_or(0)));
    let mut sort_by = use_signal(|| GamblesSort::from_u8(init_saved.sort.unwrap_or(0)));
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut base_cost_raw = use_signal(|| init_saved.tags_a.first().cloned().unwrap_or_default());
    let mut assumed_odds_raw = use_signal(|| init_saved.tags_a.get(1).cloned().unwrap_or_default());
    let mut calc_val = use_deferred_validation();

    let vboard = use_virtual_board_with_row_height("gambles-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut selected_key = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<GamblesBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut last_close = use_signal(|| close_detail_seq);
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);

    let base_cost_draft = base_cost_raw();
    let assumed_odds_draft = assumed_odds_raw();
    let parsed_base_cost = parse_base_cost(&base_cost_draft);
    let effective_base_cost = parsed_base_cost.as_ref().copied().unwrap_or(0.0);
    let parsed_assumed_odds = parse_assumed_odds(&assumed_odds_draft);
    let effective_assumed_odds = parsed_assumed_odds.as_ref().copied().ok().flatten();

    let base_cost_err = select_visible_calc_error(
        &[(
            parsed_base_cost.as_ref().err().map(String::as_str),
            is_transient_decimal_draft(&base_cost_draft),
        )],
        calc_val.is_revealed(),
    )
    .map(str::to_owned);
    let assumed_odds_err = select_visible_calc_error(
        &[(
            parsed_assumed_odds.as_ref().err().map(String::as_str),
            is_transient_decimal_draft(&assumed_odds_draft),
        )],
        calc_val.is_revealed(),
    )
    .map(str::to_owned);
    let calc_err = select_visible_calc_error(
        &[
            (
                parsed_base_cost.as_ref().err().map(String::as_str),
                is_transient_decimal_draft(&base_cost_draft),
            ),
            (
                parsed_assumed_odds.as_ref().err().map(String::as_str),
                is_transient_decimal_draft(&assumed_odds_draft),
            ),
        ],
        calc_val.is_revealed(),
    )
    .map(str::to_owned);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        let bc = base_cost_raw();
        let ao = assumed_odds_raw();
        let tags_a = if bc.trim().is_empty() && ao.trim().is_empty() {
            Vec::new()
        } else {
            vec![bc, ao]
        };
        mem_save.set_board(
            ToolId::Gambles,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(pool_filter().to_u8()),
                sort: Some(sort_by().to_u8()),
                flag: Some(include_thin()),
                tags_a,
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

            let is_manual = manual != *last_manual.peek();
            if is_manual {
                last_manual.set(manual);
            }

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                board_state.set(None);
                loading.set(false);
                error_msg.set(None);
                return;
            };

            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_key;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_key);
            let scope_now = scope_key.clone();
            if !same_scope {
                last_scope.set(scope_now.clone());
                diff_tracker.write().reset();
                board_state.set(None);
                if scope_changed {
                    selected_key.set(None);
                    vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() || is_manual {
                loading.set(true);
            }

            if is_manual {
                api.invalidate_board(BoardEventKind::Gambles);
            }
            error_msg.set(None);

            let bc_snapshot = parse_base_cost(&base_cost_raw.peek()).unwrap_or(0.0);
            let ao_snapshot = parse_assumed_odds(&assumed_odds_raw.peek()).ok().flatten();

            let task = spawn(async move {
                match api.gambles(cur_game, &league_name).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            gambles_figure_snapshot(&board, bc_snapshot, ao_snapshot),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load gambles board");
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

    let row_indices_memo: Memo<Arc<[ComputedGambleIndex]>> = use_memo(move || {
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let orb_cost = board.orb.as_ref().map_or(0.0, |o| o.unit_cost);
        let base_cost = parse_base_cost(&base_cost_raw()).unwrap_or(0.0);
        let assumed_one_in = parse_assumed_odds(&assumed_odds_raw()).ok().flatten();
        let cur_search = search.committed_value();
        Arc::from(filter_and_sort_row_indices(
            &board.rows,
            GamblesQuery {
                orb_cost,
                base_cost,
                assumed_one_in,
                pool_filter: pool_filter(),
                include_thin: include_thin(),
                needle: &cur_search,
                sort: sort_by(),
                sort_dir: sort_dir(),
            },
        ))
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_timestamp_freshness(b.fetched_at, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let cur_pool = pool_filter();
    let cur_sort = sort_by();
    let cur_sort_dir = sort_dir();
    let show_thin = include_thin();
    let cur_search = search.committed_value();

    let orb_quote = snap.as_ref().and_then(|b| b.orb.clone());
    let base_unit = snap.as_ref().map_or_else(
        || if game == Game::Poe1 { "c" } else { "ex" }.to_owned(),
        |b| b.base_unit.clone(),
    );
    let divine_rate = snap.as_ref().and_then(|b| b.divine_rate);
    let heading = ToolId::Gambles.label_for(game);
    let effective_sort = match (cur_sort, effective_assumed_odds) {
        (GamblesSort::ImpliedEv | GamblesSort::ImpliedRoi, None) => GamblesSort::BreakEven,
        (s, _) => s,
    };

    let row_indices = row_indices_memo();

    let open_row = selected_key().and_then(|key| {
        snap.as_ref()
            .and_then(|b| b.rows.iter().find(|r| r.base_key == key).cloned())
    });
    let present_row = use_presence_value(open_row, DEFAULT_EXIT_MS);
    let pane_cls = if present_row.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let has_filters = !cur_search.trim().is_empty() || cur_pool != PoolFilter::All || !show_thin;
    let has_local_assumptions =
        !base_cost_raw().trim().is_empty() || !assumed_odds_raw().trim().is_empty();
    let show_implied = effective_assumed_odds.is_some();

    let vwin = vboard.window(row_indices.len());
    let view_key = format!(
        "{cur_pool:?}|{cur_sort:?}|{cur_sort_dir:?}|{show_thin}|{cur_search}|{effective_base_cost:.4}|{effective_assumed_odds:?}|{}..{}",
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

    let orb_icon_url = orb_quote
        .as_ref()
        .and_then(|o| o.icon_file.as_deref())
        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
    let orb_market_id = orb_quote.as_ref().and_then(|o| o.market_id);

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "{heading}"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Exchange + poe.ninja".to_owned() }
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

                // Compact live orb strip + local base cost & assumed odds inputs
                if let Some(ref orb) = orb_quote {
                    div { class: "flex shrink-0 flex-wrap items-center gap-x-4 gap-y-2 rounded-sm border border-line bg-raised px-4 py-2 text-xs",
                        div { class: "inline-flex items-center gap-2",
                            if let Some(url) = orb_icon_url {
                                ItemIcon {
                                    src: url,
                                    size: 18,
                                    lazy: false,
                                    class: "h-[18px] w-[18px]".to_owned(),
                                }
                            }
                            span { class: "text-muted", "{orb.name}:" }
                            strong { class: "nums font-normal text-value",
                                "{format_clean_amount(orb.unit_cost)} {base_unit}"
                            }
                            if let Some(gold) = orb.gold {
                                span { class: "nums text-faint", "· {format_int(gold)}g" }
                            }
                            if orb.thin {
                                span {
                                    class: "tag tag-warn shrink-0",
                                    title: "Thin market liquidity on this orb.",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "Thin"
                                }
                            }
                            if let Some(mkt_id) = orb_market_id {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    title: "Open in Exchange",
                                    onclick: move |_| {
                                        on_navigate.call(MarketNavTarget {
                                            tool: ToolId::Exchange,
                                            market_id: Some(mkt_id),
                                        });
                                    },
                                    Glyph { kind: GlyphKind::Chart, size: 12 }
                                    span { "Exchange" }
                                }
                            }
                        }

                        div { class: "hidden h-4 w-px bg-line sm:block", aria_hidden: "true" }

                        label {
                            r#for: "gambles-base-cost",
                            class: "inline-flex items-center gap-1.5 text-muted",
                            span { "Base" }
                            input {
                                id: "gambles-base-cost",
                                r#type: "text",
                                inputmode: "decimal",
                                class: if base_cost_err.is_some() {
                                    "field field-sm field-error w-20 nums text-right text-xs"
                                } else {
                                    "field field-sm w-20 nums text-right text-xs"
                                },
                                placeholder: "0",
                                value: "{base_cost_raw}",
                                aria_label: "Base item cost in {base_unit}",
                                aria_invalid: base_cost_err.is_some().to_string(),
                                aria_describedby: base_cost_err.as_ref().map(|_| "gambles-calc-error"),
                                oninput: move |ev| {
                                    let val = ev.value();
                                    let has_err = parse_base_cost(&val).is_err()
                                        || parse_assumed_odds(&assumed_odds_raw.peek()).is_err();
                                    base_cost_raw.set(val);
                                    calc_val.note_edit(has_err);
                                    vboard.reset();
                                },
                                onblur: move |_| calc_val.reveal_now(),
                            }
                            span { class: "text-faint", "{base_unit}" }
                        }

                        label {
                            r#for: "gambles-assumed-odds",
                            class: "inline-flex items-center gap-1.5 text-muted",
                            span { "Assumed 1 in" }
                            input {
                                id: "gambles-assumed-odds",
                                r#type: "text",
                                inputmode: "decimal",
                                class: if assumed_odds_err.is_some() {
                                    "field field-sm field-error w-24 nums text-right text-xs"
                                } else {
                                    "field field-sm w-24 nums text-right text-xs"
                                },
                                placeholder: "—",
                                value: "{assumed_odds_raw}",
                                aria_label: "Assumed hit rate divisor (1 in X attempts)",
                                aria_invalid: assumed_odds_err.is_some().to_string(),
                                aria_describedby: assumed_odds_err.as_ref().map(|_| "gambles-calc-error"),
                                oninput: move |ev| {
                                    let val = ev.value();
                                    let has_err = parse_base_cost(&base_cost_raw.peek()).is_err()
                                        || parse_assumed_odds(&val).is_err();
                                    assumed_odds_raw.set(val);
                                    calc_val.note_edit(has_err);
                                    vboard.reset();
                                },
                                onblur: move |_| calc_val.reveal_now(),
                            }
                        }

                        if has_local_assumptions {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    base_cost_raw.set(String::new());
                                    assumed_odds_raw.set(String::new());
                                    calc_val.clear_pending();
                                    vboard.reset();
                                },
                                "Reset"
                            }
                        }
                    }
                }

                FieldErrorBanner {
                    id: Some("gambles-calc-error".to_owned()),
                    error: calc_err,
                }

                // Toolbar: search, pool filter, Thin toggle
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "gambles-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter base, unique, or class…".to_owned(),
                        aria_label: "Filter chanceable bases and uniques".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    div {
                        class: "seg",
                        role: "group",
                        aria_label: "Filter by unique pool size",
                        for opt in PoolFilter::ALL {
                            {
                                let active = cur_pool == opt;
                                rsx! {
                                    button {
                                        key: "{opt.label()}",
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            pool_filter.set(opt);
                                            vboard.reset();
                                        },
                                        "{opt.label()}"
                                    }
                                }
                            }
                        }
                    }

                    SwitchToggle {
                        label: "Thin".to_owned(),
                        checked: show_thin,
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
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Configure your Avarum server URL and API token to load break-even rates.".to_owned()),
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
                        title: None,
                        on_retry: on_retry_leagues,
                        on_open_settings,
                    }
                } else if snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: format!("Could not load {heading}"),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if row_indices.is_empty() {
                    if has_filters {
                        EmptyState {
                            title: "No bases match".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    search.clear();
                                    pool_filter.set(PoolFilter::All);
                                    include_thin.set(true);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else {
                        EmptyState {
                            title: format!("No {heading} data for this league yet"),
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
                        class: "board-card short-vp-board board-enter min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        "data-vboard": vboard.id(),
                        "data-vboard-row-h": "48",
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
                            aria_rowcount: (row_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Base".to_owned(),
                                        align_right: false,
                                        active: cur_sort == GamblesSort::Base,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                GamblesSort::Base,
                                                SortDir::Asc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    th { scope: "col", "Top Target" }
                                    SortableColHead {
                                        label: "Listings".to_owned(),
                                        active: cur_sort == GamblesSort::Listings,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort != GamblesSort::Listings,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                GamblesSort::Listings,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Target Price".to_owned(),
                                        active: cur_sort == GamblesSort::TargetPrice,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                GamblesSort::TargetPrice,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Break-Even".to_owned(),
                                        active: effective_sort == GamblesSort::BreakEven,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let cur = match (
                                                *sort_by.peek(),
                                                parse_assumed_odds(&assumed_odds_raw.peek())
                                                    .ok()
                                                    .flatten(),
                                            ) {
                                                (
                                                    GamblesSort::ImpliedEv
                                                    | GamblesSort::ImpliedRoi,
                                                    None,
                                                ) => GamblesSort::BreakEven,
                                                (s, _) => s,
                                            };
                                            let (col, dir) = next_sort_state(
                                                cur,
                                                *sort_dir.peek(),
                                                GamblesSort::BreakEven,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    if show_implied {
                                        SortableColHead {
                                            label: "Implied EV".to_owned(),
                                            active: cur_sort == GamblesSort::ImpliedEv,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_by.peek(),
                                                    *sort_dir.peek(),
                                                    GamblesSort::ImpliedEv,
                                                    SortDir::Desc,
                                                );
                                                sort_by.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "ROI".to_owned(),
                                            active: cur_sort == GamblesSort::ImpliedRoi,
                                            sort_dir: cur_sort_dir,
                                            detail_col: cur_sort != GamblesSort::ImpliedRoi,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_by.peek(),
                                                    *sort_dir.peek(),
                                                    GamblesSort::ImpliedRoi,
                                                    SortDir::Desc,
                                                );
                                                sort_by.set(col);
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
                                if let Some(board) = snap.as_ref() {
                                    for (offset, &comp) in row_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row_idx = vwin.start + offset;
                                            let total_len = row_indices.len();
                                            let row = &board.rows[comp.idx];
                                        let key_click = row.base_key.clone();
                                        let key_kbd = row.base_key.clone();
                                        let is_open = selected_key().as_deref() == Some(row.base_key.as_str());
                                        let is_muted = row.thin || comp.effective_break_even < 1.0;
                                        let base_cls = if is_muted || is_stale {
                                            "row-primary truncate text-muted"
                                        } else {
                                            "row-primary truncate text-value"
                                        };
                                        let unique_cls = if is_muted || is_stale {
                                            "truncate text-sm text-muted"
                                        } else {
                                            "truncate text-sm text-unique-text"
                                        };
                                        let icon_url = row.icon_file.as_deref().and_then(|f| {
                                            client.as_ref().map(|c| c.icon_url(f))
                                        });
                                        let (price_val, price_unit, price_sec) =
                                            dual_price(row.top_price, &base_unit, divine_rate);
                                        let price_gen = diff_snap
                                            .gen_for(&view_key, &figure_key(&row.base_key, "price"));
                                        let be_gen = diff_snap
                                            .gen_for(&view_key, &figure_key(&row.base_key, "be"));
                                        let be_label = format_one_in(comp.effective_break_even);
                                        let extra_pool = row.pool_size.saturating_sub(1);

                                        rsx! {
                                            tr {
                                                id: "gambles-row-{row_idx}",
                                                key: "{row.base_key}",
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
                                                    "gambles-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_key.set(if is_open { None } else { Some(key_kbd.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_key.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[260px]",
                                                    div { class: "flex min-w-0 items-center gap-2",
                                                        if let Some(url) = icon_url {
                                                            ItemIcon {
                                                                src: url,
                                                                size: 20,
                                                                lazy: true,
                                                                class: "h-5 w-5".to_owned(),
                                                            }
                                                        }
                                                        span { class: "{base_cls}", title: "{row.base_type}", "{row.base_type}" }
                                                        if let Some(ref cls_name) = row.item_class {
                                                            span { class: "tag shrink-0", "{cls_name}" }
                                                        }
                                                        if row.thin {
                                                            span {
                                                                class: "tag tag-warn shrink-0",
                                                                title: "Thin liquidity on top unique or orb.",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Thin"
                                                            }
                                                        }
                                                        if is_stale {
                                                            span { class: "sr-only", " (stale)" }
                                                        }
                                                    }
                                                }
                                                td { class: "max-w-[280px]",
                                                    div { class: "flex min-w-0 items-center gap-1.5",
                                                        span {
                                                            class: "{unique_cls}",
                                                            title: "{row.top_unique_name}",
                                                            "{row.top_unique_name}"
                                                        }
                                                        if row.top_price_is_corrupted {
                                                            span {
                                                                class: "tag shrink-0 text-corrupted-text",
                                                                title: "Priced from corrupted listings.",
                                                                "Corrupted"
                                                            }
                                                        }
                                                        if extra_pool > 0 {
                                                            span {
                                                                class: "tag nums shrink-0",
                                                                title: "{row.pool_size} chanceable uniques on this base.",
                                                                "+{extra_pool}"
                                                            }
                                                        }
                                                    }
                                                }
                                                td {
                                                    class: if cur_sort == GamblesSort::Listings {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    },
                                                    span {
                                                        class: if is_muted {
                                                            "nums text-xs text-faint"
                                                        } else {
                                                            "nums text-xs text-muted"
                                                        },
                                                        "{row.top_listings.map_or_else(|| \"—\".to_owned(), format_listing_count)}"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    div { class: "flex flex-col items-end",
                                                        PriceFigure {
                                                            value: price_val,
                                                            unit: price_unit,
                                                            change_gen: price_gen,
                                                            muted: is_muted,
                                                        }
                                                        if let Some(sec) = price_sec {
                                                            span { class: "nums text-xs text-faint", "{sec}" }
                                                        }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    {
                                                        let tint_cls =
                                                            changed_tint_class(false, be_gen);
                                                        let tone_cls = if is_muted {
                                                            "text-faint"
                                                        } else {
                                                            "font-medium text-value"
                                                        };
                                                        rsx! {
                                                            span {
                                                                class: "nums text-sm {tone_cls} {tint_cls}",
                                                                title: if comp.effective_break_even < 1.0 {
                                                                    Some("Target sells below attempt cost.")
                                                                } else {
                                                                    None
                                                                },
                                                                "{be_label}"
                                                            }
                                                        }
                                                    }
                                                }
                                                if show_implied {
                                                    td { class: "text-right",
                                                        if let Some(ev) = comp.implied_ev {
                                                            {
                                                                let (ev_val, ev_unit, ev_sec) =
                                                                    signed_dual_price(ev, &base_unit, divine_rate);
                                                                let ev_gen = diff_snap.gen_for(
                                                                    &view_key,
                                                                    &figure_key(&row.base_key, "ev"),
                                                                );
                                                                rsx! {
                                                                    div { class: "flex flex-col items-end",
                                                                        SignedFigure {
                                                                            value: ev_val,
                                                                            unit: ev_unit,
                                                                            change_gen: ev_gen,
                                                                            muted: row.thin,
                                                                        }
                                                                        if let Some(sec) = ev_sec {
                                                                            span { class: "nums text-xs text-faint", "{sec}" }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                    td {
                                                        class: if cur_sort == GamblesSort::ImpliedRoi {
                                                            "text-right"
                                                        } else {
                                                            "board-detail text-right"
                                                        },
                                                        if let Some(roi) = comp.implied_roi {
                                                            {
                                                                let roi_gen = diff_snap.gen_for(
                                                                    &view_key,
                                                                    &figure_key(&row.base_key, "roi"),
                                                                );
                                                                rsx! {
                                                                    SignedPercent {
                                                                        ratio: roi,
                                                                        change_gen: roi_gen,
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
                                if vwin.bottom_spacer_px > 0 {
                                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                }
                            }
                        }
                    }
                }
            }

            if let Some((row, pane_phase)) = present_row {
                GamblesDetailPane {
                    row,
                    orb: orb_quote,
                    base_unit,
                    divine_rate,
                    base_cost: effective_base_cost,
                    assumed_one_in: effective_assumed_odds,
                    phase: Some(pane_phase),
                    on_navigate,
                    onclose: move |()| selected_key.set(None),
                }
            }
        }
    }
}

#[component]
fn GamblesDetailPane(
    row: GambleBaseRow,
    orb: Option<avarum_core::gambles::GambleOrbQuote>,
    base_unit: String,
    divine_rate: Option<f64>,
    base_cost: f64,
    assumed_one_in: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let orb_cost = orb.as_ref().map_or(0.0, |o| o.unit_cost);
    let orb_name = orb.as_ref().map_or("Orb", |o| o.name.as_str()).to_owned();
    let attempt_cost = orb_cost + base_cost;
    let top_be = break_even_attempts(row.top_price, orb_cost, base_cost).unwrap_or(0.0);
    let is_muted = row.thin || top_be < 1.0;

    let mut stats = Vec::new();
    if let Some(ref cls) = row.item_class {
        stats.push(WindowStat {
            label: "Class".to_owned(),
            value: cls.clone(),
        });
    }
    stats.push(WindowStat {
        label: "Orb".to_owned(),
        value: orb_name.clone(),
    });
    stats.push(WindowStat {
        label: "Pool".to_owned(),
        value: if row.priced_pool_size == row.pool_size {
            format!("{}", row.pool_size)
        } else {
            format!("{}/{} priced", row.priced_pool_size, row.pool_size)
        },
    });

    let (att_val, att_unit, att_sec) = dual_price(attempt_cost, &base_unit, divine_rate);
    let implied =
        assumed_one_in.and_then(|x| implied_ev_and_roi(row.top_price, orb_cost, base_cost, x));

    rsx! {
        DetailPane {
            title: row.base_type.clone(),
            swap_key: Some(row.base_key.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Break-Even" }
                    div { class: "flex items-center gap-1.5",
                        if row.thin {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Thin"
                            }
                        }
                        if let Some(mkt_id) = orb.as_ref().and_then(|o| o.market_id) {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    on_navigate.call(MarketNavTarget {
                                        tool: ToolId::Exchange,
                                        market_id: Some(mkt_id),
                                    });
                                },
                                Glyph { kind: GlyphKind::Chart, size: 12 }
                                span { "{orb_name}" }
                            }
                        }
                    }
                }
                div { class: "rule-taper" }

                div { class: "flex items-baseline justify-between gap-2",
                    span { class: "label-sc", "Top Target" }
                    span {
                        class: if is_muted {
                            "figure-glance text-muted"
                        } else {
                            "figure-glance text-value"
                        },
                        "{format_one_in(top_be)}"
                    }
                }

                div { class: "flex items-baseline justify-between text-xs",
                    span { class: "label-sc", "Attempt Cost" }
                    div { class: "text-right",
                        PriceFigure { value: att_val, unit: att_unit, size: FigureSize::Base }
                        if let Some(sec) = att_sec {
                            span { class: "nums ml-1.5 text-faint", "({sec})" }
                        }
                    }
                }

                if let Some((ev, roi)) = implied {
                    {
                        let (ev_val, ev_unit, ev_sec) = signed_dual_price(ev, &base_unit, divine_rate);
                        rsx! {
                            div { class: "flex items-baseline justify-between text-xs",
                                span { class: "label-sc", "Implied EV" }
                                div { class: "text-right",
                                    SignedFigure { value: ev_val, unit: ev_unit, muted: row.thin }
                                    if let Some(sec) = ev_sec {
                                        span { class: "nums ml-1.5 text-faint", "({sec})" }
                                    }
                                }
                            }
                            div { class: "flex items-baseline justify-between text-xs",
                                span { class: "label-sc", "Implied ROI" }
                                SignedPercent { ratio: roi, muted: row.thin }
                            }
                        }
                    }
                }
            }

            section { class: "space-y-2.5",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Chanceable Pool" }
                    span { class: "nums text-xs text-faint", "{row.pool_size}" }
                }
                div { class: "rule-taper" }

                ol { class: "space-y-2",
                    for outcome in row.outcomes {
                        {
                            let (p_val, p_unit, p_sec) =
                                dual_price(outcome.price, &base_unit, divine_rate);
                            let out_be = break_even_attempts(outcome.price, orb_cost, base_cost)
                                .unwrap_or(0.0);
                            let out_ev = assumed_one_in.and_then(|x| {
                                implied_ev_and_roi(outcome.price, orb_cost, base_cost, x)
                            });
                            rsx! {
                                li {
                                    key: "{outcome.details_id}",
                                    class: "step-neutral flex items-center justify-between gap-2 px-3 py-2.5",
                                    div { class: "min-w-0",
                                        div { class: "flex items-center gap-1.5",
                                            span {
                                                class: if outcome.thin {
                                                    "truncate text-sm text-muted"
                                                } else {
                                                    "truncate text-sm text-unique-text"
                                                },
                                                "{outcome.unique_name}"
                                            }
                                            if outcome.price_is_corrupted {
                                                span { class: "tag shrink-0 text-corrupted-text", "Corrupted" }
                                            }
                                            if outcome.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            }
                                        }
                                        div { class: "flex items-center gap-2 text-xs text-muted",
                                            span { class: "nums", "{format_one_in(out_be)}" }
                                            if let Some(l) = outcome.listings {
                                                span { class: "nums text-faint", "· {format_listing_count(l)} listed" }
                                            }
                                            if let Some((ev, _)) = out_ev {
                                                {
                                                    let (ev_v, ev_u, _) =
                                                        signed_dual_price(ev, &base_unit, divine_rate);
                                                    rsx! {
                                                        span { class: "nums text-faint", "· {format_signed(ev_v)} {ev_u}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    div { class: "text-right shrink-0",
                                        PriceFigure {
                                            value: p_val,
                                            unit: p_unit,
                                            size: FigureSize::Base,
                                            muted: outcome.thin,
                                        }
                                        if let Some(sec) = p_sec {
                                            div { class: "nums text-xs text-faint", "{sec}" }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    for name in row.unpriced_uniques {
                        li {
                            key: "unpriced-{name}",
                            class: "step-neutral flex items-center justify-between gap-2 px-3 py-2",
                            span { class: "truncate text-sm text-muted", "{name}" }
                            span { class: "tag shrink-0", "Unpriced" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::gambles::GambleOutcome;

    use super::*;

    fn mk_row(
        base_type: &str,
        item_class: &str,
        top_unique: &str,
        top_price: f64,
        pool_size: usize,
        thin: bool,
    ) -> GambleBaseRow {
        GambleBaseRow {
            base_key: base_type.to_ascii_lowercase(),
            base_type: base_type.to_owned(),
            item_class: Some(item_class.to_owned()),
            icon_file: None,
            top_unique_name: top_unique.to_owned(),
            top_price,
            top_price_is_corrupted: false,
            top_listings: Some(if thin { 2 } else { 30 }),
            top_break_even_attempts: top_price / 5.0,
            min_break_even_attempts: top_price / 5.0,
            pool_size,
            priced_pool_size: 1,
            unpriced_uniques: Vec::new(),
            outcomes: vec![GambleOutcome {
                unique_name: top_unique.to_owned(),
                details_id: top_unique.to_ascii_lowercase(),
                price: top_price,
                price_is_corrupted: false,
                listings: Some(if thin { 2 } else { 30 }),
                thin,
                break_even_attempts: top_price / 5.0,
            }],
            thin,
        }
    }

    #[test]
    fn parse_base_cost_and_assumed_odds_accept_commas_and_reject_invalid() {
        assert_eq!(parse_base_cost("").unwrap(), 0.0);
        assert_eq!(parse_base_cost("0").unwrap(), 0.0);
        assert!((parse_base_cost("12,5").unwrap() - 12.5).abs() < 1e-9);
        assert!(parse_base_cost("1,000").is_err());
        assert!(parse_base_cost("-3").is_err());
        assert!(parse_base_cost("abc").is_err());

        assert_eq!(parse_assumed_odds("").unwrap(), None);
        assert_eq!(parse_assumed_odds("500").unwrap(), Some(500.0));
        assert_eq!(parse_assumed_odds("12,5").unwrap(), Some(12.5));
        assert!(parse_assumed_odds("1,000").is_err());
        assert!(parse_assumed_odds("2,500").is_err());
        assert!(parse_assumed_odds("0").is_err());
        assert!(parse_assumed_odds("0.5").is_err());
        assert!(parse_assumed_odds("nope").is_err());
    }

    #[test]
    fn filter_and_sort_recalculates_break_even_and_implied_ev_live() {
        let rows = vec![
            mk_row("Heavy Belt", "Belts", "Headhunter", 2000.0, 2, false),
            mk_row("Stellar Amulet", "Amulets", "Astramentis", 3000.0, 1, false),
            mk_row("Sapphire Ring", "Rings", "Dream Fragments", 4000.0, 2, true),
        ];

        // With orb=5, base=15 -> attempt=20: Stellar=150, Heavy=100; thin Sapphire ranks last.
        let sorted = filter_and_sort_rows_dir(
            &rows,
            GamblesQuery {
                orb_cost: 5.0,
                base_cost: 15.0,
                assumed_one_in: Some(100.0),
                pool_filter: PoolFilter::All,
                include_thin: true,
                needle: "",
                sort: GamblesSort::BreakEven,
                sort_dir: SortDir::Desc,
            },
        );
        assert_eq!(sorted.len(), 3);
        assert_eq!(sorted[0].row.base_type, "Stellar Amulet");
        assert!((sorted[0].effective_break_even - 150.0).abs() < 1e-9);
        // Implied EV at 1 in 100: 3000/100 - 20 = +10, ROI = +50%
        assert!((sorted[0].implied_ev.unwrap() - 10.0).abs() < 1e-9);
        assert!((sorted[0].implied_roi.unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(sorted[2].row.base_type, "Sapphire Ring");

        // Single-pool filter keeps only Stellar Amulet.
        let singles = filter_and_sort_rows_dir(
            &rows,
            GamblesQuery {
                orb_cost: 5.0,
                base_cost: 0.0,
                assumed_one_in: None,
                pool_filter: PoolFilter::Single,
                include_thin: true,
                needle: "",
                sort: GamblesSort::BreakEven,
                sort_dir: SortDir::Desc,
            },
        );
        assert_eq!(singles.len(), 1);
        assert_eq!(singles[0].row.base_type, "Stellar Amulet");

        // Excluding thin hides Sapphire Ring.
        let solid = filter_and_sort_rows_dir(
            &rows,
            GamblesQuery {
                orb_cost: 5.0,
                base_cost: 0.0,
                assumed_one_in: None,
                pool_filter: PoolFilter::All,
                include_thin: false,
                needle: "ring",
                sort: GamblesSort::BreakEven,
                sort_dir: SortDir::Desc,
            },
        );
        assert_eq!(solid.len(), 0);
    }

    #[test]
    fn format_one_in_scales_precision_cleanly() {
        assert_eq!(format_one_in(600.4), "1 in 600");
        assert_eq!(format_one_in(42.5), "1 in 42.5");
        assert_eq!(format_one_in(2.5), "1 in 2.50");
        assert_eq!(format_one_in(0.4), "< 1 in 1");
        assert_eq!(format_one_in(0.0), "—");
    }
}

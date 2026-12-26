//! Faustus best-execution conversion path router (1 to 3 legs) for PoE 1 & PoE 2.

use std::sync::Arc;
use std::time::Duration;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::pricing::{CHAOS_PATH, DIVINE_PATH, DivineWorth, EXALTED_PATH, PricingCurrency};
use avarum_core::router::{
    MAX_ROUTE_LEGS, RouteLeg, RouteLegSide, RouteOption, RouteRateMode, RouteSort, RouterItem,
    RouterItemsResponse, RouterResponse,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_freshness, format_int, format_signed, format_signed_percent,
    is_unnamed_path, short_metadata_path,
};
use crate::routes::{
    MarketNavTarget, SavedRouterState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardErrorState, BoardRefreshErrorBanner, BoardRowAction, DEFAULT_EXIT_MS, DetailPane,
    EmptyState, FieldErrorBanner, FigureSize, FreshnessNote, ItemIcon, ItemLabel,
    LeagueUnavailableState, PresencePhase, PriceFigure, SignedFigure, SignedPercent, SkeletonBoard,
    SortDir, SortableColHead, Tip, WindowStat, cmp_f64, handle_board_row_keydown, next_modal_uid,
    next_sort_state, parse_gold_input, use_presence, use_presence_value,
};

const DEFAULT_AMOUNT: u64 = 10;
const AMOUNT_DEBOUNCE_MS: u64 = 200;
const MAX_PICKER_RESULTS: usize = 60;

/// Parses a positive whole-number amount input (accepting optional commas for thousands).
///
/// # Errors
/// Returns a concise user-facing validation sentence when empty, zero, or non-integer.
pub fn parse_amount_input(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a whole number greater than zero.".to_owned());
    }
    let cleaned = trimmed.replace(',', "");
    if !cleaned.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Amount must be a positive whole number.".to_owned());
    }
    let val = cleaned
        .parse::<u64>()
        .map_err(|_| "Amount is too large.".to_owned())?;
    if val == 0 {
        return Err("Amount must be at least 1.".to_owned());
    }
    Ok(val)
}

/// Picks a sensible initial `(from, to)` pair for `game` from the league's item catalog.
pub fn default_router_pair(game: Game, items: &[RouterItem]) -> Option<(String, String)> {
    let has = |path: &str| items.iter().any(|i| i.path == path);
    let preferred: &[(&str, &str)] = match game {
        Game::Poe1 => &[(DIVINE_PATH, CHAOS_PATH)],
        Game::Poe2 => &[(DIVINE_PATH, EXALTED_PATH), (DIVINE_PATH, CHAOS_PATH)],
    };
    for &(from, to) in preferred {
        if has(from) && has(to) {
            return Some((from.to_owned(), to.to_owned()));
        }
    }
    if items.len() >= 2 {
        return Some((items[0].path.clone(), items[1].path.clone()));
    }
    None
}

/// Filters and ranks `items` by `query` (prefix name matches first, then substring matches).
pub fn filter_router_items<'a>(
    items: &'a [RouterItem],
    query: &str,
    limit: usize,
) -> Vec<&'a RouterItem> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return items.iter().take(limit).collect();
    }
    let mut prefix: Vec<&'a RouterItem> = Vec::new();
    let mut contains: Vec<&'a RouterItem> = Vec::new();
    for item in items {
        let lower_name = item.name.to_ascii_lowercase();
        if lower_name.starts_with(&needle) {
            prefix.push(item);
        } else if lower_name.contains(&needle) || item.path.to_ascii_lowercase().contains(&needle) {
            contains.push(item);
        }
    }
    prefix.extend(contains);
    prefix.truncate(limit);
    prefix
}

/// Formats a concise hop summary (`"Divine Orb -> Ancient Orb -> Chaos Orb"`).
pub fn route_path_summary(route: &RouteOption) -> String {
    if route.legs.is_empty() {
        return route.id.clone();
    }
    let mut parts = Vec::with_capacity(route.legs.len() + 1);
    parts.push(display_item_name(&route.legs[0].from_name));
    for leg in &route.legs {
        parts.push(display_item_name(&leg.to_name));
    }
    parts.join(" → ")
}

/// Formats an exchange rate cleanly in whichever direction reads `>= 1` (`"1 Div = 150 c"`
/// or `"152 c = 1 Div"`).
pub fn format_rate_pair(rate: f64, from_name: &str, to_name: &str) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        return "—".to_owned();
    }
    let from = display_item_name(from_name);
    let to = display_item_name(to_name);
    if rate >= 1.0 {
        format!("1 {from} = {} {to}", format_amount(rate))
    } else {
        format!("{} {from} = 1 {to}", format_amount(1.0 / rate))
    }
}

fn display_item_name(name: &str) -> String {
    if is_unnamed_path(name) {
        short_metadata_path(name)
    } else {
        name.to_owned()
    }
}

fn base_currency_unit(game: Game, divine_worth: Option<DivineWorth>) -> &'static str {
    let default_unit = match game {
        Game::Poe1 => PricingCurrency::Chaos.unit(),
        Game::Poe2 => PricingCurrency::Exalted.unit(),
    };
    divine_worth
        .filter(|dw| dw.currency != PricingCurrency::Unknown)
        .map_or(default_unit, |dw| dw.currency.unit())
}

fn format_item_worth(item: &RouterItem, base_unit: &str) -> Option<String> {
    if let Some(div) = item.worth_div
        && div >= 0.9
    {
        return Some(format!("{} div", format_amount(div)));
    }
    item.worth_base
        .map(|base| format!("{} {base_unit}", format_amount(base)))
        .or_else(|| {
            item.worth_div
                .map(|div| format!("{} div", format_amount(div)))
        })
}

const fn encode_mode(mode: RouteRateMode) -> u8 {
    match mode {
        RouteRateMode::Instant => 0,
        RouteRateMode::Maker => 1,
    }
}

const fn decode_mode(val: u8) -> RouteRateMode {
    match val {
        1 => RouteRateMode::Maker,
        _ => RouteRateMode::Instant,
    }
}

const fn default_route_sort_dir(sort: RouteSort) -> SortDir {
    match sort {
        RouteSort::Output => SortDir::Desc,
        RouteSort::Gold => SortDir::Asc,
    }
}

/// Returns indices into `routes` ordered by `(col, dir)`.
///
/// When `dir` matches the server's default direction for `col`, delegates to
/// `avarum_core::router::cmp_route_by` so server tie-break order is preserved
/// identically and switching columns sorts immediately before the refetch lands.
/// When reversed, re-sorts client-side while pinning unexecutable (`out_amount == 0`)
/// and missing-gold routes last under `Gold` descending.
#[allow(clippy::cast_precision_loss)]
fn sort_route_indices(routes: &[RouteOption], col: RouteSort, dir: SortDir) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..routes.len()).collect();
    if dir == default_route_sort_dir(col) {
        indices
            .sort_by(|&ai, &bi| avarum_core::router::cmp_route_by(&routes[ai], &routes[bi], col));
        return indices;
    }
    indices.sort_by(|&ai, &bi| {
        let a = &routes[ai];
        let b = &routes[bi];
        match col {
            RouteSort::Output => a
                .out_amount
                .cmp(&b.out_amount)
                .then_with(|| cmp_f64(a.continuous_out, b.continuous_out, SortDir::Asc))
                .then_with(|| a.legs.len().cmp(&b.legs.len()))
                .then_with(|| a.id.cmp(&b.id)),
            RouteSort::Gold => {
                let metric = |r: &RouteOption| -> Option<f64> {
                    let g = r.gold?;
                    (r.out_amount > 0).then_some((g as f64) / (r.out_amount as f64))
                };
                match (metric(a), metric(b)) {
                    (Some(av), Some(bv)) => cmp_f64(av, bv, SortDir::Desc)
                        .then_with(|| a.out_amount.cmp(&b.out_amount))
                        .then_with(|| a.id.cmp(&b.id)),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.id.cmp(&b.id),
                }
            }
        }
    });
    indices
}

const fn encode_sort(sort: RouteSort) -> u8 {
    match sort {
        RouteSort::Output => 0,
        RouteSort::Gold => 1,
    }
}

const fn decode_sort(val: u8) -> RouteSort {
    match val {
        1 => RouteSort::Gold,
        _ => RouteSort::Output,
    }
}

/// Computes cumulative clockwise rotation angle (`deg`) for the Have <-> Want swap glyph.
pub const fn router_swap_rotation_deg(swap_count: u64) -> u64 {
    swap_count.wrapping_mul(180)
}

/// Returns alternating one-shot horizontal cross-nudge CSS classes for the `(Have, Want)`
/// currency picker wrappers when `swap_count > 0` (empty strings before the first swap).
pub const fn router_slot_nudge_classes(swap_count: u64) -> (&'static str, &'static str) {
    if swap_count == 0 {
        ("", "")
    } else if swap_count.is_multiple_of(2) {
        ("router-slot-nudge-from-b", "router-slot-nudge-to-b")
    } else {
        ("router-slot-nudge-from-a", "router-slot-nudge-to-a")
    }
}

/// Faustus best-execution router view.
#[allow(clippy::too_many_lines)]
#[component]
pub fn RouterView(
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
    let init_saved = use_hook(|| view_mem.get_router(game).map(std::rc::Rc::new));
    let league_scope = format!("{game}:{}", league.as_deref().unwrap_or(""));
    let reuse_saved = init_saved
        .as_ref()
        .is_some_and(|s| s.scope_key.as_deref() == Some(league_scope.as_str()));

    let mut from_path = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            s.from_path.clone()
        } else {
            String::new()
        }
    });
    let mut to_path = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            s.to_path.clone()
        } else {
            String::new()
        }
    });
    let mut swap_count = use_signal(|| 0u64);
    let mut amount_input = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            s.amount_input.clone()
        } else {
            DEFAULT_AMOUNT.to_string()
        }
    });
    let mut applied_amount = use_signal(|| {
        if reuse_saved
            && let Some(ref s) = init_saved
            && let Ok(v) = parse_amount_input(&s.amount_input)
        {
            v
        } else {
            DEFAULT_AMOUNT
        }
    });
    let mut amount_error = use_signal(|| Option::<String>::None);
    let mut amount_timer = use_signal(|| Option::<Task>::None);
    let mut amount_gen = use_signal(|| 0u64);

    let mut mode = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            decode_mode(s.mode)
        } else {
            RouteRateMode::Instant
        }
    });
    let mut max_legs = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            s.max_legs.clamp(1, MAX_ROUTE_LEGS)
        } else {
            MAX_ROUTE_LEGS
        }
    });
    let init_max_gold_str = if reuse_saved && let Some(ref s) = init_saved {
        s.max_gold_input.clone()
    } else {
        String::new()
    };
    let (init_max_gold_applied, init_max_gold_err) = match parse_gold_input(&init_max_gold_str) {
        Ok(v) => (v, None),
        Err(e) => (None, Some(e)),
    };
    let mut max_gold_input = use_signal(|| init_max_gold_str);
    let mut applied_max_gold = use_signal(move || init_max_gold_applied);
    let mut max_gold_error = use_signal(|| init_max_gold_err);
    let mut max_gold_timer = use_signal(|| Option::<Task>::None);
    let mut max_gold_gen = use_signal(|| 0u64);
    let mut sort = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            decode_sort(s.sort)
        } else {
            RouteSort::Output
        }
    });
    let mut sort_dir = use_signal(|| default_route_sort_dir(*sort.peek()));
    let mut selected_route_id = use_signal(|| {
        if reuse_saved && let Some(ref s) = init_saved {
            s.selected_route_id.clone()
        } else {
            None
        }
    });

    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);
    let mut catalog = use_signal(|| Option::<Arc<RouterItemsResponse>>::None);
    let mut catalog_loading = use_signal(|| false);
    let mut catalog_error = use_signal(|| Option::<String>::None);
    let mut catalog_seq = use_signal(|| 0u64);
    let mut catalog_task = use_signal(|| Option::<Task>::None);

    let mut route_state = use_signal(|| Option::<RouterResponse>::None);
    let mut route_loading = use_signal(|| false);
    let mut route_error = use_signal(|| Option::<String>::None);
    let mut route_seq = use_signal(|| 0u64);
    let mut route_task = use_signal(|| Option::<Task>::None);

    let mut last_scope = use_signal(|| {
        if reuse_saved {
            league_scope.clone()
        } else {
            String::new()
        }
    });
    let mut last_close = use_signal(|| close_detail_seq);

    // Persist interactive state into ViewMemoryHandle for seamless tool switching
    // (only when a league is active so mounting during initial league load never clobbers memory).
    let mem_save = view_mem.clone();
    let scope_for_save = league_scope.clone();
    let has_league = league.is_some();
    use_effect(use_reactive(
        &(game, scope_for_save, has_league),
        move |(cur_game, cur_scope, league_ready)| {
            if !league_ready {
                return;
            }
            mem_save.set_router(
                cur_game,
                SavedRouterState {
                    scope_key: (!cur_scope.is_empty()).then_some(cur_scope),
                    from_path: from_path(),
                    to_path: to_path(),
                    amount_input: amount_input(),
                    mode: encode_mode(mode()),
                    max_legs: max_legs(),
                    max_gold_input: max_gold_input(),
                    sort: encode_sort(sort()),
                    selected_route_id: selected_route_id(),
                },
            );
        },
    ));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_route_id.set(None);
        }
    }));

    use_drop(move || {
        if let Ok(mut t) = amount_timer.try_write()
            && let Some(prev) = t.take()
        {
            prev.cancel();
        }
        if let Ok(mut t) = max_gold_timer.try_write()
            && let Some(prev) = t.take()
        {
            prev.cancel();
        }
        if let Ok(mut t) = catalog_task.try_write()
            && let Some(prev) = t.take()
        {
            prev.cancel();
        }
        if let Ok(mut t) = route_task.try_write()
            && let Some(prev) = t.take()
        {
            prev.cancel();
        }
    });

    // Load routable item directory on game/league/refresh change.
    let has_client = client.is_some();
    let client_for_items = client.clone();
    let scope_for_items = league_scope.clone();
    use_effect(use_reactive(
        &(
            client_for_items,
            game,
            league.clone(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, _rev, manual)| {
            if let Some(prev) = catalog_task.write().take() {
                prev.cancel();
            }
            let seq = catalog_seq.peek().wrapping_add(1);
            catalog_seq.set(seq);

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                if let Some(prev) = amount_timer.write().take() {
                    prev.cancel();
                }
                let next_gen = amount_gen.peek().wrapping_add(1);
                amount_gen.set(next_gen);
                if let Some(prev) = max_gold_timer.write().take() {
                    prev.cancel();
                }
                let next_gold_gen = max_gold_gen.peek().wrapping_add(1);
                max_gold_gen.set(next_gold_gen);
                catalog.set(None);
                catalog_error.set(None);
                catalog_loading.set(false);
                route_state.set(None);
                route_error.set(None);
                route_loading.set(false);
                return;
            };

            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Router);
            }

            let prev_scope = last_scope.peek().clone();
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_for_items);
            if prev_scope != scope_for_items {
                last_scope.set(scope_for_items.clone());
                catalog.set(None);
                route_state.set(None);
                if scope_changed {
                    if let Some(prev) = amount_timer.write().take() {
                        prev.cancel();
                    }
                    let next_gen = amount_gen.peek().wrapping_add(1);
                    amount_gen.set(next_gen);
                    if let Some(prev) = max_gold_timer.write().take() {
                        prev.cancel();
                    }
                    let next_gold_gen = max_gold_gen.peek().wrapping_add(1);
                    max_gold_gen.set(next_gold_gen);
                    from_path.set(String::new());
                    to_path.set(String::new());
                    amount_input.set(DEFAULT_AMOUNT.to_string());
                    applied_amount.set(DEFAULT_AMOUNT);
                    amount_error.set(None);
                    max_gold_input.set(String::new());
                    applied_max_gold.set(None);
                    max_gold_error.set(None);
                    mode.set(RouteRateMode::Instant);
                    max_legs.set(MAX_ROUTE_LEGS);
                    sort.set(RouteSort::Output);
                    sort_dir.set(default_route_sort_dir(RouteSort::Output));
                    selected_route_id.set(None);
                }
                catalog_loading.set(true);
            } else if catalog.peek().is_none() {
                catalog_loading.set(true);
            }
            catalog_error.set(None);

            let task = spawn(async move {
                match api.router_items(cur_game, &league_name).await {
                    Ok(resp) => {
                        if *catalog_seq.peek() != seq {
                            return;
                        }
                        let cur_from = from_path.peek().clone();
                        let cur_to = to_path.peek().clone();
                        let valid_from = resp.items.iter().any(|i| i.path == cur_from);
                        let valid_to = resp.items.iter().any(|i| i.path == cur_to);
                        if !valid_from || !valid_to || cur_from == cur_to {
                            if let Some((def_from, def_to)) =
                                default_router_pair(cur_game, &resp.items)
                            {
                                from_path.set(def_from);
                                to_path.set(def_to);
                                selected_route_id.set(None);
                            } else {
                                from_path.set(String::new());
                                to_path.set(String::new());
                            }
                        }
                        catalog.set(Some(resp));
                        catalog_error.set(None);
                        catalog_loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load router item catalog");
                        if *catalog_seq.peek() != seq {
                            return;
                        }
                        catalog_error.set(Some(err.user_message()));
                        catalog_loading.set(false);
                    }
                }
            });
            catalog_task.set(Some(task));
        },
    ));

    // Query best routes whenever parameters, catalog readiness, or board revision change.
    let mut last_route_query = use_signal(|| {
        Option::<(
            String,
            String,
            String,
            u64,
            RouteRateMode,
            usize,
            Option<u64>,
            RouteSort,
        )>::None
    });
    let client_for_route = client.clone();
    let scope_for_route = league_scope.clone();
    let catalog_ready = catalog().is_some();
    use_effect(use_reactive(
        &(
            client_for_route,
            (game, league.clone(), scope_for_route, catalog_ready),
            (from_path(), to_path(), applied_amount()),
            (mode(), max_legs(), applied_max_gold(), sort()),
            (board_rev, manual_reload()),
        ),
        move |(
            cur_client,
            (cur_game, cur_league, cur_scope, is_catalog_ready),
            (cur_from, cur_to, cur_amt),
            (cur_mode, cur_legs, cur_max_gold, cur_sort),
            (_rev, _manual),
        )| {
            if let Some(prev) = route_task.write().take() {
                prev.cancel();
            }
            let seq = route_seq.peek().wrapping_add(1);
            route_seq.set(seq);

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                last_route_query.set(None);
                route_state.set(None);
                route_error.set(None);
                route_loading.set(false);
                return;
            };
            if !is_catalog_ready || last_scope.peek().as_str() != cur_scope.as_str() {
                return;
            }
            if cur_from.is_empty() || cur_to.is_empty() || cur_from == cur_to || cur_amt == 0 {
                last_route_query.set(None);
                route_state.set(None);
                route_error.set(None);
                route_loading.set(false);
                return;
            }

            let query_key = (
                cur_scope.clone(),
                cur_from.clone(),
                cur_to.clone(),
                cur_amt,
                cur_mode,
                cur_legs,
                cur_max_gold,
                cur_sort,
            );
            let same_query = last_route_query.peek().as_ref() == Some(&query_key);
            route_loading.set(true);
            route_error.set(None);

            let task = spawn(async move {
                match api
                    .router(
                        cur_game,
                        &league_name,
                        &cur_from,
                        &cur_to,
                        cur_amt,
                        cur_mode,
                        cur_legs,
                        cur_max_gold,
                        cur_sort,
                    )
                    .await
                {
                    Ok(resp) => {
                        if *route_seq.peek() != seq {
                            return;
                        }
                        // Clear selected detail route if it no longer exists in the updated result.
                        let cur_sel = selected_route_id.peek().clone();
                        if let Some(sel) = cur_sel
                            && !resp.routes.iter().any(|r| r.id == sel)
                        {
                            selected_route_id.set(None);
                        }
                        last_route_query.set(Some(query_key));
                        route_state.set(Some(resp));
                        route_error.set(None);
                        route_loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load router paths");
                        if *route_seq.peek() != seq {
                            return;
                        }
                        if !same_query {
                            last_route_query.set(None);
                            route_state.set(None);
                            selected_route_id.set(None);
                        }
                        route_error.set(Some(err.user_message()));
                        route_loading.set(false);
                    }
                }
            });
            route_task.set(Some(task));
        },
    ));

    let cur_catalog = catalog();
    let cur_routes = route_state();
    let newest_hour = cur_routes
        .as_ref()
        .and_then(|r| r.newest_hour)
        .or_else(|| cur_catalog.as_ref().and_then(|c| c.newest_hour));
    let divine_worth = cur_routes
        .as_ref()
        .and_then(|r| r.divine_worth)
        .or_else(|| cur_catalog.as_ref().and_then(|c| c.divine_worth));
    let base_unit = base_currency_unit(game, divine_worth);
    let freshness = cur_catalog
        .as_ref()
        .map(|_| format_freshness(newest_hour, Utc::now().timestamp()));

    let items_slice: Vec<RouterItem> = cur_catalog.as_ref().map_or_default(|c| c.items.clone());
    let cur_from = from_path();
    let cur_to = to_path();
    let selected_from = items_slice.iter().find(|i| i.path == cur_from).cloned();
    let selected_to = items_slice.iter().find(|i| i.path == cur_to).cloned();

    let open_route = selected_route_id().and_then(|id| {
        cur_routes
            .as_ref()
            .and_then(|r| r.routes.iter().find(|opt| opt.id == id).cloned())
    });
    let open_route_payload = open_route.and_then(|route| {
        cur_routes
            .as_ref()
            .map(|resp| (route, resp.from.clone(), resp.to.clone(), resp.mode))
    });
    let present_route = use_presence_value(open_route_payload, DEFAULT_EXIT_MS);
    let pane_cls = if present_route.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let mut on_amount_input = move |raw: String| {
        amount_input.set(raw.clone());
        if let Some(prev) = amount_timer.write().take() {
            prev.cancel();
        }
        let next_gen = amount_gen.peek().wrapping_add(1);
        amount_gen.set(next_gen);
        match parse_amount_input(&raw) {
            Ok(parsed) => {
                amount_error.set(None);
                let task = spawn(async move {
                    tokio::time::sleep(Duration::from_millis(AMOUNT_DEBOUNCE_MS)).await;
                    if *amount_gen.peek() != next_gen {
                        return;
                    }
                    amount_timer.set(None);
                    if *applied_amount.peek() != parsed {
                        applied_amount.set(parsed);
                    }
                });
                amount_timer.set(Some(task));
            }
            Err(msg) => {
                amount_error.set(Some(msg));
            }
        }
    };

    let mut flush_amount = move || {
        if let Some(prev) = amount_timer.write().take() {
            prev.cancel();
        }
        let next_gen = amount_gen.peek().wrapping_add(1);
        amount_gen.set(next_gen);
        let raw = amount_input.peek().clone();
        match parse_amount_input(&raw) {
            Ok(parsed) => {
                amount_error.set(None);
                if *applied_amount.peek() != parsed {
                    applied_amount.set(parsed);
                }
            }
            Err(msg) => {
                amount_error.set(Some(msg));
            }
        }
    };

    let mut on_max_gold_input = move |raw: String| {
        max_gold_input.set(raw.clone());
        if let Some(prev) = max_gold_timer.write().take() {
            prev.cancel();
        }
        let next_gen = max_gold_gen.peek().wrapping_add(1);
        max_gold_gen.set(next_gen);
        match parse_gold_input(&raw) {
            Ok(parsed) => {
                max_gold_error.set(None);
                if parsed.is_none() {
                    if applied_max_gold.peek().is_some() {
                        applied_max_gold.set(None);
                    }
                } else {
                    let task = spawn(async move {
                        tokio::time::sleep(Duration::from_millis(AMOUNT_DEBOUNCE_MS)).await;
                        if *max_gold_gen.peek() != next_gen {
                            return;
                        }
                        max_gold_timer.set(None);
                        if *applied_max_gold.peek() != parsed {
                            applied_max_gold.set(parsed);
                        }
                    });
                    max_gold_timer.set(Some(task));
                }
            }
            Err(msg) => {
                max_gold_error.set(Some(msg));
            }
        }
    };

    let mut flush_max_gold = move || {
        if let Some(prev) = max_gold_timer.write().take() {
            prev.cancel();
        }
        let next_gen = max_gold_gen.peek().wrapping_add(1);
        max_gold_gen.set(next_gen);
        let raw = max_gold_input.peek().clone();
        match parse_gold_input(&raw) {
            Ok(parsed) => {
                max_gold_error.set(None);
                if *applied_max_gold.peek() != parsed {
                    applied_max_gold.set(parsed);
                }
            }
            Err(msg) => {
                max_gold_error.set(Some(msg));
            }
        }
    };

    let primary_error = catalog_error().or(route_error());
    let has_loaded_routes = cur_catalog.is_some() && cur_routes.is_some();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Router"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Exchange".to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: catalog_loading() || route_loading() || !has_client,
                            onclick: {
                                let client_ref = client.clone();
                                move |_| {
                                    if let Some(ref api) = client_ref {
                                        api.invalidate_board(BoardEventKind::Router);
                                    }
                                    manual_reload.set(manual_reload().wrapping_add(1));
                                }
                            },
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                // Query workbench plate: aligned Have/Swap/Want row paired with parameters sub-row
                if has_client && league.is_some() && !items_slice.is_empty() {
                    div { class: "panel-card shrink-0 px-4 py-3 space-y-3",
                        // Row 1: Have / Swap / Want aligned grid
                        {
                            let swaps = swap_count();
                            let swap_deg = router_swap_rotation_deg(swaps);
                            let (from_nudge_cls, to_nudge_cls) = router_slot_nudge_classes(swaps);
                            rsx! {
                                div { class: "grid grid-cols-1 items-end gap-2 sm:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)]",
                                    // Have picker
                                    div { class: "min-w-0 space-y-1",
                                        span { class: "label-sc block", "Have" }
                                        RouterItemPicker {
                                            id: "router-from".to_owned(),
                                            aria_label: "Item you have".to_owned(),
                                            selected: selected_from.clone(),
                                            items: items_slice.clone(),
                                            base_unit: base_unit.to_owned(),
                                            client: client.clone(),
                                            nudge_class: from_nudge_cls,
                                            onselect: move |picked: String| {
                                                let cur_t = to_path.peek().clone();
                                                let prev_f = from_path.peek().clone();
                                                if picked == cur_t {
                                                    from_path.set(picked);
                                                    to_path.set(prev_f);
                                                    let next_swap =
                                                        swap_count.peek().wrapping_add(1);
                                                    swap_count.set(next_swap);
                                                } else {
                                                    from_path.set(picked);
                                                }
                                                route_state.set(None);
                                                selected_route_id.set(None);
                                            },
                                        }
                                    }

                                    // Instant Have <-> Want swap button
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost h-9 w-9 shrink-0 justify-self-center px-0",
                                        title: "Swap Have and Want",
                                        aria_label: "Swap Have and Want",
                                        disabled: cur_from.is_empty() || cur_to.is_empty(),
                                        onclick: move |_| {
                                            let f = from_path.peek().clone();
                                            let t = to_path.peek().clone();
                                            from_path.set(t);
                                            to_path.set(f);
                                            let next_swap =
                                                swap_count.peek().wrapping_add(1);
                                            swap_count.set(next_swap);
                                            route_state.set(None);
                                            selected_route_id.set(None);
                                        },
                                        span {
                                            class: "router-swap-glyph",
                                            style: "transform: rotate({swap_deg}deg);",
                                            Glyph { kind: GlyphKind::Spread, size: 15 }
                                        }
                                    }

                                    // Want picker
                                    div { class: "min-w-0 space-y-1",
                                        span { class: "label-sc block", "Want" }
                                        RouterItemPicker {
                                            id: "router-to".to_owned(),
                                            aria_label: "Item you want".to_owned(),
                                            selected: selected_to.clone(),
                                            items: items_slice.clone(),
                                            base_unit: base_unit.to_owned(),
                                            client: client.clone(),
                                            nudge_class: to_nudge_cls,
                                            onselect: move |picked: String| {
                                                let cur_f = from_path.peek().clone();
                                                let prev_t = to_path.peek().clone();
                                                if picked == cur_f {
                                                    to_path.set(picked);
                                                    from_path.set(prev_t);
                                                    let next_swap =
                                                        swap_count.peek().wrapping_add(1);
                                                    swap_count.set(next_swap);
                                                } else {
                                                    to_path.set(picked);
                                                }
                                                route_state.set(None);
                                                selected_route_id.set(None);
                                            },
                                        }
                                    }
                                }
                            }
                        }

                        // Row 2: aligned parameters sub-row (Amount, Rate, Legs, Max Gold, Rank)
                        div { class: "flex flex-wrap items-end gap-3 border-t border-line pt-3",
                                // Amount input
                                div { class: "relative w-28 shrink-0 space-y-1",
                                    label { r#for: "router-amount", class: "label-sc block", "Amount" }
                                    input {
                                        id: "router-amount",
                                        r#type: "text",
                                        inputmode: "numeric",
                                        class: if amount_error().is_some() {
                                            "field field-error nums w-full text-right"
                                        } else {
                                            "field nums w-full text-right"
                                        },
                                        aria_label: "Amount of Have item",
                                        aria_invalid: amount_error().is_some().to_string(),
                                        aria_describedby: if amount_error().is_some() {
                                            Some("router-amount-err")
                                        } else {
                                            None
                                        },
                                        value: "{amount_input()}",
                                        oninput: move |ev| on_amount_input(ev.value()),
                                        onblur: move |_| flush_amount(),
                                        onkeydown: move |ev| match ev.key() {
                                            Key::Enter => flush_amount(),
                                            Key::Escape => {
                                                let committed = applied_amount.peek().to_string();
                                                if amount_input.peek().as_str() != committed.as_str()
                                                    || amount_error.peek().is_some()
                                                {
                                                    ev.prevent_default();
                                                    ev.stop_propagation();
                                                    if let Some(prev) = amount_timer.write().take() {
                                                        prev.cancel();
                                                    }
                                                    let next_gen = amount_gen.peek().wrapping_add(1);
                                                    amount_gen.set(next_gen);
                                                    amount_input.set(committed);
                                                    amount_error.set(None);
                                                }
                                            }
                                            _ => {}
                                        },
                                    }
                                }

                                // Rate mode toggle (Instant | Maker)
                                div { class: "shrink-0 space-y-1",
                                    div { class: "label-sc flex items-center gap-1",
                                        Tip {
                                            label: "Rate".to_owned(),
                                            detail: "Instant uses live taker ask/bid rates. Maker uses the midpoint between ask and bid.".to_owned(),
                                        }
                                    }
                                    div { class: "seg", role: "group", aria_label: "Execution rate mode",
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: (mode() == RouteRateMode::Instant).to_string(),
                                            onclick: move |_| mode.set(RouteRateMode::Instant),
                                            "Instant"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: (mode() == RouteRateMode::Maker).to_string(),
                                            onclick: move |_| mode.set(RouteRateMode::Maker),
                                            "Maker"
                                        }
                                    }
                                }

                                // Max legs segmented control
                                div { class: "shrink-0 space-y-1",
                                    span { class: "label-sc block", "Legs" }
                                    div { class: "seg", role: "group", aria_label: "Maximum legs",
                                        for n in [1usize, 2, 3] {
                                            {
                                                let active = max_legs() == n;
                                                let lbl = if n == 1 { "1".to_owned() } else { format!("≤{n}") };
                                                rsx! {
                                                    button {
                                                        r#type: "button",
                                                        class: "seg-btn nums",
                                                        aria_pressed: active.to_string(),
                                                        onclick: move |_| max_legs.set(n),
                                                        "{lbl}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                // Max Gold cap well
                                div { class: "w-28 shrink-0 space-y-1",
                                    label {
                                        r#for: "router-max-gold",
                                        class: "label-sc block",
                                        title: "Maximum total Currency Exchange gold fee (supports 50k shorthand)",
                                        "Max Gold"
                                    }
                                    div { class: "relative w-full",
                                        input {
                                            id: "router-max-gold",
                                            r#type: "text",
                                            inputmode: "text",
                                            class: if max_gold_error().is_some() {
                                                "field field-error nums w-full pr-7 text-right"
                                            } else {
                                                "field nums w-full pr-7 text-right"
                                            },
                                            aria_label: "Maximum total gold fee",
                                            aria_invalid: max_gold_error().is_some().to_string(),
                                            aria_describedby: if max_gold_error().is_some() {
                                                Some("router-max-gold-err")
                                            } else {
                                                None
                                            },
                                            placeholder: "Any",
                                            value: "{max_gold_input()}",
                                            oninput: move |ev| on_max_gold_input(ev.value()),
                                            onblur: move |_| flush_max_gold(),
                                            onkeydown: move |ev| match ev.key() {
                                                Key::Enter => flush_max_gold(),
                                                Key::Escape => {
                                                    let committed = applied_max_gold
                                                        .peek()
                                                        .map_or_else(String::new, |v| v.to_string());
                                                    if max_gold_input.peek().as_str() != committed.as_str()
                                                        || max_gold_error.peek().is_some()
                                                    {
                                                        ev.prevent_default();
                                                        ev.stop_propagation();
                                                        if let Some(prev) = max_gold_timer.write().take() {
                                                            prev.cancel();
                                                        }
                                                        let next_gen = max_gold_gen.peek().wrapping_add(1);
                                                        max_gold_gen.set(next_gen);
                                                        max_gold_input.set(committed);
                                                        max_gold_error.set(None);
                                                    }
                                                }
                                                _ => {}
                                            },
                                        }
                                        span {
                                            class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-xs text-muted",
                                            aria_hidden: "true",
                                            "g"
                                        }
                                    }
                                }

                                // Rank objective toggle (Output | Gold)
                                div { class: "shrink-0 space-y-1",
                                    span { class: "label-sc block", "Rank" }
                                    div { class: "seg", role: "group", aria_label: "Route ranking objective",
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: (sort() == RouteSort::Output).to_string(),
                                            onclick: move |_| {
                                                sort.set(RouteSort::Output);
                                                sort_dir.set(default_route_sort_dir(RouteSort::Output));
                                            },
                                            "Output"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            title: "Lowest gold fee per output unit",
                                            aria_pressed: (sort() == RouteSort::Gold).to_string(),
                                            onclick: move |_| {
                                                sort.set(RouteSort::Gold);
                                                sort_dir.set(default_route_sort_dir(RouteSort::Gold));
                                            },
                                            "Gold"
                                        }
                                    }
                                }
                        }
                        FieldErrorBanner {
                            id: Some("router-amount-err".to_owned()),
                            error: amount_error(),
                        }
                        FieldErrorBanner {
                            id: Some("router-max-gold-err".to_owned()),
                            error: max_gold_error(),
                        }
                    }
                }

                // Stale-safe inline refresh error banner when prior routes are loaded
                BoardRefreshErrorBanner {
                    error: (has_client && has_loaded_routes)
                        .then(|| primary_error.clone())
                        .flatten(),
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| {
                        catalog_error.set(None);
                        route_error.set(None);
                    },
                    on_open_settings: Some(on_open_settings),
                }

                // Main content states
                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Configure your Avarum server URL and API token to use the Router.".to_owned()),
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
                } else if !has_loaded_routes && let Some(err) = primary_error {
                    BoardErrorState {
                        title: "Could not load Router".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if (catalog_loading() && cur_catalog.is_none())
                    || (route_loading() && cur_routes.is_none())
                    || (cur_routes.is_none()
                        && items_slice.len() >= 2
                        && !cur_from.is_empty()
                        && !cur_to.is_empty())
                {
                    SkeletonBoard {}
                } else if items_slice.len() < 2 {
                    EmptyState {
                        title: "No Currency Exchange markets yet".to_owned(),
                        note: None,
                        button {
                            r#type: "button",
                            class: "btn-ghost",
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            "Refresh"
                        }
                    }
                } else if let Some(resp) = cur_routes.as_ref() {
                    if resp.routes.is_empty() {
                        EmptyState {
                            title: format!(
                                "No path from {} to {}",
                                display_item_name(&resp.from.name),
                                display_item_name(&resp.to.name)
                            ),
                            note: None,
                            if applied_max_gold().is_some() {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze",
                                    onclick: move |_| {
                                        if let Some(prev) = max_gold_timer.write().take() {
                                            prev.cancel();
                                        }
                                        let next_gen = max_gold_gen.peek().wrapping_add(1);
                                        max_gold_gen.set(next_gen);
                                        max_gold_input.set(String::new());
                                        applied_max_gold.set(None);
                                        max_gold_error.set(None);
                                    },
                                    "Clear max gold"
                                }
                            }
                            if max_legs() < MAX_ROUTE_LEGS {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze",
                                    onclick: move |_| max_legs.set(MAX_ROUTE_LEGS),
                                    "Allow up to 3 legs"
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    let f = from_path.peek().clone();
                                    let t = to_path.peek().clone();
                                    from_path.set(t);
                                    to_path.set(f);
                                    let next_swap = swap_count.peek().wrapping_add(1);
                                    swap_count.set(next_swap);
                                },
                                "Swap items"
                            }
                        }
                    } else {
                        // Best-route Glance summary strip (One Glance Rule: single 28px figure)
                        {
                            let best = &resp.routes[0];
                            let best_id = best.id.clone();
                            let to_icon_src = match (resp.to.icon.as_deref(), client.as_ref()) {
                                (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
                                _ => None,
                            };
                            let to_name = display_item_name(&resp.to.name);
                            let from_name = display_item_name(&resp.from.name);
                            let rate_text = format_rate_pair(
                                if best.out_amount > 0 { best.effective_rate } else { best.continuous_rate },
                                &resp.from.name,
                                &resp.to.name,
                            );
                            let dim_cls =
                                if route_loading() || amount_error().is_some() || max_gold_error().is_some() {
                                    "opacity-70 transition-opacity"
                                } else {
                                    "transition-opacity"
                                };

                            rsx! {
                                div { class: "shrink-0 rounded-[5px] border border-line-strong bg-elevated px-4 py-3 space-y-2.5 {dim_cls}",
                                    div { class: "flex flex-wrap items-center justify-between gap-4",
                                        // Headline output figure (Glance)
                                        div { class: "flex flex-wrap items-baseline gap-3 min-w-0",
                                            div { class: "flex items-center gap-2.5",
                                                if let Some(src) = to_icon_src {
                                                    ItemIcon {
                                                        src,
                                                        size: 24,
                                                        lazy: false,
                                                        class: "h-6 w-6".to_owned(),
                                                    }
                                                }
                                                span {
                                                    class: if best.out_amount > 0 {
                                                        "figure-glance text-value"
                                                    } else {
                                                        "figure-glance text-faint"
                                                    },
                                                    "{format_int(best.out_amount)}"
                                                }
                                                span { class: "text-sm text-muted truncate", "{to_name}" }
                                            }

                                            // Savings vs direct badge
                                            if let Some(pct) = best.savings_pct {
                                                if best.legs.len() == 1 {
                                                    span { class: "tag", "Direct best" }
                                                } else {
                                                    div { class: "flex items-center gap-2",
                                                        SignedPercent { ratio: pct, size: FigureSize::Base }
                                                        if let Some(s_base) = best.savings_base
                                                            && s_base.abs() >= 0.01
                                                        {
                                                            span { class: "nums text-xs text-muted",
                                                                "{format_signed(s_base)} {base_unit}"
                                                                if let Some(s_div) = best.savings_div
                                                                    && s_div.abs() >= 0.05
                                                                {
                                                                    " · {format_signed(s_div)} div"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            } else {
                                                span { class: "tag", "No direct pair" }
                                            }

                                            if best.out_amount == 0 && best.min_input_units > 0 {
                                                span { class: "tag tag-warn nums",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Min {format_int(best.min_input_units)} {from_name}"
                                                }
                                            }
                                        }

                                        // Secondary execution figures + warnings
                                        div { class: "flex flex-wrap items-center gap-3 text-xs",
                                            span { class: "nums text-muted", "{rate_text}" }
                                            if best.exceeds_cap {
                                                span { class: "tag tag-warn",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Exceeds cap"
                                                }
                                            } else if let Some(cap_div) = best.bottleneck_cap_div {
                                                span { class: "nums text-muted",
                                                    "Cap {format_amount(cap_div)} div"
                                                }
                                            }
                                            if best.thin {
                                                span { class: "tag tag-warn",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            }
                                            if best.stale {
                                                span { class: "tag tag-stale",
                                                    Glyph { kind: GlyphKind::Clock, size: 11 }
                                                    "Stale"
                                                }
                                            }
                                            if let Some(g) = best.gold {
                                                span { class: "nums text-muted", "{format_int(g)} g" }
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| selected_route_id.set(Some(best_id.clone())),
                                                "Details"
                                                Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                            }
                                        }
                                    }

                                    // Compact best-route hop strip with 1-click Exchange chart links
                                    div { class: "flex flex-wrap items-center gap-2 border-t border-line pt-2.5",
                                        for (idx, leg) in best.legs.iter().enumerate() {
                                            {
                                                let is_buy = leg.side == RouteLegSide::Buy;
                                                let side_cls = if is_buy { "text-buy" } else { "text-sell" };
                                                let side_word = if is_buy { "Buy" } else { "Sell" };
                                                let mid = leg.market_id;
                                                let f_name = display_item_name(&leg.from_name);
                                                let t_name = display_item_name(&leg.to_name);
                                                let to_leg_icon = match (leg.to_icon.as_deref(), client.as_ref()) {
                                                    (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
                                                    _ => None,
                                                };
                                                rsx! {
                                                    if idx > 0 {
                                                        Glyph { kind: GlyphKind::ArrowRight, size: 12, class: "text-faint".to_owned() }
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-ghost btn-sm h-7 gap-1.5 px-2.5",
                                                        title: "Open {f_name} / {t_name} chart in Exchange",
                                                        onclick: move |_| on_navigate.call(MarketNavTarget {
                                                            tool: ToolId::Exchange,
                                                            market_id: Some(mid),
                                                        }),
                                                        span { class: "label-sc {side_cls}", "{side_word}" }
                                                        span { class: "nums text-xs text-value",
                                                            "{format_int(leg.in_amount)} {f_name} → {format_int(leg.out_amount)} {t_name}"
                                                        }
                                                        if let Some(src) = to_leg_icon {
                                                            ItemIcon {
                                                                src,
                                                                size: 16,
                                                                lazy: false,
                                                                class: "h-4 w-4".to_owned(),
                                                            }
                                                        }
                                                        if leg.exceeds_cap {
                                                            span { class: "inline-flex items-center gap-0.5 text-xs text-warn",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Cap"
                                                            }
                                                        }
                                                        Glyph { kind: GlyphKind::Chart, size: 12, class: "text-muted".to_owned() }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // Comparison board (Direct vs 2-leg vs 3-leg)
                        // Ranked figure (`Output`) sits in the rightmost column with descending sort semantics.
                        {
                            let cur_sort = sort();
                            let gold_prominent =
                                cur_sort == RouteSort::Gold || applied_max_gold().is_some();
                            let gold_col_cls = if gold_prominent {
                                "text-right"
                            } else {
                                "board-detail text-right"
                            };
                            let board_dim_cls = if route_loading() {
                                "refetch-dim"
                            } else if amount_error().is_some() || max_gold_error().is_some() {
                                "calc-stale-muted"
                            } else {
                                ""
                            };
                            rsx! {
                                div {
                                    class: "board-card short-vp-board refetch-dim-wrap min-h-[200px] min-[1120px]:min-h-0 flex-1 {board_dim_cls}",
                                    aria_busy: route_loading().to_string(),
                                    table { class: "board",
                                        thead {
                                            tr {
                                                th { scope: "col", "Route" }
                                                th { scope: "col", class: "board-detail text-right", "Rate" }
                                                th { scope: "col", class: "text-right", "vs Direct" }
                                                th { scope: "col", class: "board-detail text-right", "Cap" }
                                                SortableColHead {
                                                    label: "Gold".to_owned(),
                                                    active: cur_sort == RouteSort::Gold,
                                                    sort_dir: sort_dir(),
                                                    detail_col: !gold_prominent,
                                                    tip: Some("Lowest gold fee per output unit.".to_owned()),
                                                    onclick: move |()| {
                                                        let (next_col, next_dir) = next_sort_state(
                                                            *sort.peek(),
                                                            *sort_dir.peek(),
                                                            RouteSort::Gold,
                                                            default_route_sort_dir(RouteSort::Gold),
                                                        );
                                                        sort.set(next_col);
                                                        sort_dir.set(next_dir);
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Output".to_owned(),
                                                    active: cur_sort == RouteSort::Output,
                                                    sort_dir: sort_dir(),
                                                    onclick: move |()| {
                                                        let (next_col, next_dir) = next_sort_state(
                                                            *sort.peek(),
                                                            *sort_dir.peek(),
                                                            RouteSort::Output,
                                                            default_route_sort_dir(RouteSort::Output),
                                                        );
                                                        sort.set(next_col);
                                                        sort_dir.set(next_dir);
                                                    },
                                                }
                                            }
                                        }
                                        tbody {
                                            for (row_idx, route_idx) in sort_route_indices(&resp.routes, cur_sort, sort_dir()).into_iter().enumerate() {
                                                {
                                                    let route = &resp.routes[route_idx];
                                                    let total_rows = resp.routes.len();
                                                    let id = route.id.clone();
                                                    let id_key = route.id.clone();
                                                    let is_open = selected_route_id().as_deref() == Some(id.as_str());
                                                    let is_direct = route.legs.len() == 1;
                                                    let is_muted = route.out_amount == 0 || route.exceeds_cap || route.thin;
                                                    let path_label = route_path_summary(route);
                                                    let hops_lbl = if is_direct {
                                                        "Direct".to_owned()
                                                    } else {
                                                        format!("{} legs", route.legs.len())
                                                    };
                                                    let eff_rate = if route.out_amount > 0 {
                                                        route.effective_rate
                                                    } else {
                                                        route.continuous_rate
                                                    };

                                                    rsx! {
                                                        tr {
                                                            id: "router-row-{row_idx}",
                                                            key: "{id}",
                                                            tabindex: "0",
                                                            aria_current: is_open.then_some("true"),
                                                            "data-lit": is_open.to_string(),
                                                            "data-muted": is_muted.to_string(),
                                                            "data-stale": route.stale.to_string(),
                                                            onclick: move |_| {
                                                                if selected_route_id().as_deref() == Some(id.as_str()) {
                                                                    selected_route_id.set(None);
                                                                } else {
                                                                    selected_route_id.set(Some(id.clone()));
                                                                }
                                                            },
                                                            onkeydown: move |ev| match handle_board_row_keydown(
                                                                &ev,
                                                                row_idx,
                                                                total_rows,
                                                                "router-row",
                                                            ) {
                                                                Some(BoardRowAction::Activate) => {
                                                                    if selected_route_id().as_deref() == Some(id_key.as_str()) {
                                                                        selected_route_id.set(None);
                                                                    } else {
                                                                        selected_route_id.set(Some(id_key.clone()));
                                                                    }
                                                                }
                                                                Some(BoardRowAction::Close) => selected_route_id.set(None),
                                                                None => {}
                                                            },
                                                            td { class: "max-w-[400px]",
                                                                div { class: "flex items-center gap-2 min-w-0",
                                                                    span { class: "row-primary truncate text-sm", title: "{path_label}", "{path_label}" }
                                                                    span { class: "tag nums shrink-0", "{hops_lbl}" }
                                                                    if route.exceeds_cap {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            "Cap"
                                                                        }
                                                                    }
                                                                    if route.thin {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            "Thin"
                                                                        }
                                                                    }
                                                                    if route.stale {
                                                                        span { class: "tag tag-stale shrink-0",
                                                                            Glyph { kind: GlyphKind::Clock, size: 11 }
                                                                            "Stale"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "board-detail nums text-right text-sm text-muted whitespace-nowrap",
                                                                "{format_amount(eff_rate)}"
                                                            }
                                                            td { class: "text-right whitespace-nowrap",
                                                                if is_direct {
                                                                    span { class: "text-xs text-muted", "Baseline" }
                                                                } else if let Some(pct) = route.savings_pct {
                                                                    div { class: "inline-flex items-baseline justify-end gap-2",
                                                                        SignedPercent { ratio: pct, muted: is_muted }
                                                                        if let Some(s_base) = route.savings_base
                                                                            && s_base.abs() >= 0.01
                                                                        {
                                                                            span { class: "nums text-xs text-muted hidden xl:inline",
                                                                                "{format_signed(s_base)} {base_unit}"
                                                                            }
                                                                        }
                                                                    }
                                                                } else {
                                                                    span { class: "nums text-sm text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "board-detail text-right whitespace-nowrap",
                                                                if let Some(cap_div) = route.bottleneck_cap_div {
                                                                    span {
                                                                        class: if route.exceeds_cap {
                                                                            "inline-flex items-center justify-end gap-1 text-warn"
                                                                        } else {
                                                                            "inline-flex items-center justify-end gap-1"
                                                                        },
                                                                        if route.exceeds_cap {
                                                                            Glyph { kind: GlyphKind::Warn, size: 12 }
                                                                        }
                                                                        PriceFigure {
                                                                            value: cap_div,
                                                                            unit: "div".to_owned(),
                                                                            class: if route.exceeds_cap { "text-warn".to_owned() } else { String::new() },
                                                                        }
                                                                    }
                                                                } else {
                                                                    span {
                                                                        class: if route.exceeds_cap {
                                                                            "inline-flex items-center justify-end gap-1 nums text-sm text-warn"
                                                                        } else {
                                                                            "nums text-sm text-muted"
                                                                        },
                                                                        if route.exceeds_cap {
                                                                            Glyph { kind: GlyphKind::Warn, size: 12 }
                                                                        }
                                                                        "{format_amount(route.bottleneck_cap_units)}"
                                                                    }
                                                                }
                                                            }
                                                            td { class: "{gold_col_cls} nums text-sm text-muted whitespace-nowrap",
                                                                if let Some(g) = route.gold {
                                                                    "{format_int(g)} g"
                                                                } else {
                                                                    "—"
                                                                }
                                                            }
                                                            td { class: "nums text-right text-sm font-medium text-value whitespace-nowrap",
                                                                "{format_int(route.out_amount)}"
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

            if let Some(((route, from_item, to_item, mode), pane_phase)) = present_route {
                RouteDetailPane {
                    route,
                    from_item,
                    to_item,
                    mode,
                    base_unit: base_unit.to_owned(),
                    client: client.clone(),
                    phase: Some(pane_phase),
                    on_navigate,
                    onclose: move |()| selected_route_id.set(None),
                }
            }
        }
    }
}

/// Searchable combobox picker for routable Currency Exchange items with viewport-clamped popover.
#[allow(clippy::too_many_lines)]
#[component]
fn RouterItemPicker(
    id: String,
    aria_label: String,
    selected: Option<RouterItem>,
    items: Vec<RouterItem>,
    base_unit: String,
    client: Option<ApiClient>,
    #[props(default = "")] nudge_class: &'static str,
    onselect: EventHandler<String>,
) -> Element {
    let uid = use_hook(next_modal_uid);
    let trigger_id = format!("{id}-btn-{uid}");
    let menu_id = format!("{id}-menu-{uid}");
    let search_id = format!("{id}-search-{uid}");

    let mut open = use_signal(|| false);
    let mut query = use_signal(String::new);
    let mut active_idx = use_signal(|| 0usize);
    let menu_phase = use_presence(open(), DEFAULT_EXIT_MS);
    let menu_mounted = menu_phase.is_mounted();
    let menu_exiting = menu_phase.is_exiting();

    let query_val = query();
    let filtered: Vec<RouterItem> = filter_router_items(&items, &query_val, MAX_PICKER_RESULTS)
        .into_iter()
        .cloned()
        .collect();
    let match_announcement = format_picker_match_announcement(&query_val, filtered.len());

    let selected_path = selected.as_ref().map(|i| i.path.clone());
    let menu_id_effect = menu_id.clone();
    let trig_id_effect = trigger_id.clone();
    let search_id_effect = search_id.clone();
    let trig_for_backdrop = trigger_id.clone();
    let trig_for_key = trigger_id.clone();
    let trig_for_menu = trigger_id.clone();
    let menu_for_backdrop = menu_id.clone();
    let menu_for_menu = menu_id.clone();
    let listbox_id = format!("{menu_id}-listbox");

    let mut was_open = use_signal(|| false);
    use_effect(use_reactive(&open(), move |is_open| {
        let prev = *was_open.peek();
        if is_open == prev {
            return;
        }
        was_open.set(is_open);
        if is_open {
            setup_picker_menu(&trig_id_effect, &menu_id_effect, &search_id_effect);
        } else {
            cleanup_picker_listeners(&menu_id_effect);
        }
    }));

    let menu_id_drop = menu_id.clone();
    use_drop(move || {
        cleanup_picker_listeners(&menu_id_drop);
    });

    rsx! {
        div { class: "relative w-full",
            button {
                id: "{trigger_id}",
                r#type: "button",
                class: "router-picker-trigger {nudge_class}",
                aria_label: "{aria_label}",
                aria_expanded: open().to_string(),
                aria_haspopup: "listbox",
                onclick: move |_| {
                    let next = !*open.peek();
                    if next {
                        open.set(true);
                        query.set(String::new());
                        active_idx.set(0);
                    } else {
                        close_picker_menu(open, &menu_id, &trigger_id, false);
                    }
                },
                onkeydown: move |ev| {
                    if ev.key() == Key::ArrowDown && !*open.peek() {
                        ev.prevent_default();
                        open.set(true);
                        query.set(String::new());
                        active_idx.set(0);
                    }
                },
                div { class: "min-w-0 flex-1",
                    if let Some(ref item) = selected {
                        ItemLabel {
                            name: item.name.clone(),
                            icon: item.icon.clone(),
                            client: client.clone(),
                        }
                    } else {
                        span { class: "text-faint", "Select item…" }
                    }
                }
                Glyph { kind: GlyphKind::ChevronDown, size: 13, class: "text-muted shrink-0".to_owned() }
            }

            if open() {
                // Transparent click-outside backdrop so WebView2 never fights focus/blur order.
                // Unmounted immediately on close so clicks are never swallowed during exit.
                div {
                    class: "fixed inset-0 z-[var(--z-modal)]",
                    aria_hidden: "true",
                    onclick: move |_| {
                        close_picker_menu(open, &menu_for_backdrop, &trig_for_backdrop, false);
                    },
                }
            }

            if menu_mounted {
                div {
                    id: "{menu_id}",
                    class: "router-picker-menu",
                    "data-state": menu_phase.data_state(),
                    aria_hidden: if menu_exiting { Some("true") } else { None },
                    style: "visibility: hidden; top: 0; left: 0; width: 280px;",
                    onkeydown: move |ev: KeyboardEvent| {
                        if menu_exiting {
                            return;
                        }
                        match ev.key() {
                            Key::Escape => {
                                ev.prevent_default();
                                ev.stop_propagation();
                                if query.peek().is_empty() {
                                    close_picker_menu(
                                        open,
                                        &menu_for_menu,
                                        &trig_for_menu,
                                        true,
                                    );
                                } else {
                                    query.set(String::new());
                                    active_idx.set(0);
                                }
                            }
                            Key::Tab => {
                                ev.prevent_default();
                                ev.stop_propagation();
                                close_picker_menu(
                                    open,
                                    &menu_for_menu,
                                    &trig_for_menu,
                                    true,
                                );
                            }
                            _ => {}
                        }
                    },
                    div { class: "border-b border-line p-2",
                        div { class: "relative",
                            span { class: "pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-faint",
                                Glyph { kind: GlyphKind::Search, size: 13 }
                            }
                            input {
                                id: "{search_id}",
                                r#type: "search",
                                disabled: menu_exiting,
                                role: "combobox",
                                class: "field field-sm w-full pl-8 pr-7",
                                placeholder: "Filter items…",
                                aria_label: "Search {aria_label}",
                                aria_expanded: (!filtered.is_empty()).to_string(),
                                aria_controls: (!filtered.is_empty()).then_some(listbox_id.as_str()),
                                aria_autocomplete: "list",
                                aria_activedescendant: if filtered.is_empty() {
                                    None
                                } else {
                                    Some(format!("{menu_id}-opt-{}", active_idx().min(filtered.len() - 1)))
                                },
                                value: "{query_val}",
                                oninput: move |ev| {
                                    query.set(ev.value());
                                    active_idx.set(0);
                                },
                                onkeydown: {
                                    let all_items = items.clone();
                                    let trig_key = trig_for_key.clone();
                                    let menu_for_scroll = menu_id.clone();
                                    move |ev: KeyboardEvent| {
                                        if menu_exiting {
                                            return;
                                        }
                                        match ev.key() {
                                            Key::ArrowDown => {
                                                ev.prevent_default();
                                                let live = filter_router_items(
                                                    &all_items,
                                                    &query.peek(),
                                                    MAX_PICKER_RESULTS,
                                                );
                                                if !live.is_empty() {
                                                    let next = (*active_idx.peek() + 1)
                                                        .min(live.len() - 1);
                                                    active_idx.set(next);
                                                    let opt_id = format!("{menu_for_scroll}-opt-{next}");
                                                    let id_json = serde_json::to_string(&opt_id)
                                                        .unwrap_or_else(|_| "\"\"".to_owned());
                                                    let _ = dioxus::document::eval(&format!(
                                                        "document.getElementById({id_json})?.scrollIntoView({{ block: 'nearest' }});"
                                                    ));
                                                }
                                            }
                                            Key::ArrowUp => {
                                                ev.prevent_default();
                                                let next = active_idx.peek().saturating_sub(1);
                                                active_idx.set(next);
                                                let opt_id = format!("{menu_for_scroll}-opt-{next}");
                                                let id_json = serde_json::to_string(&opt_id)
                                                    .unwrap_or_else(|_| "\"\"".to_owned());
                                                let _ = dioxus::document::eval(&format!(
                                                    "document.getElementById({id_json})?.scrollIntoView({{ block: 'nearest' }});"
                                                ));
                                            }
                                            Key::Enter => {
                                                ev.prevent_default();
                                                let live = filter_router_items(
                                                    &all_items,
                                                    &query.peek(),
                                                    MAX_PICKER_RESULTS,
                                                );
                                                let idx = (*active_idx.peek())
                                                    .min(live.len().saturating_sub(1));
                                                if let Some(item) = live.get(idx) {
                                                    onselect.call(item.path.clone());
                                                    close_picker_menu(
                                                        open,
                                                        &menu_for_scroll,
                                                        &trig_key,
                                                        true,
                                                    );
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                },
                            }
                            if !query_val.is_empty() {
                                {
                                    let search_for_clear = search_id.clone();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            tabindex: "-1",
                                            disabled: menu_exiting,
                                            class: "icon-btn absolute top-1/2 right-1 h-6 w-6 -translate-y-1/2",
                                            aria_label: "Clear item search",
                                            onclick: move |_| {
                                                if menu_exiting {
                                                    return;
                                                }
                                                query.set(String::new());
                                                active_idx.set(0);
                                                let id_json = serde_json::to_string(&search_for_clear)
                                                    .unwrap_or_else(|_| "\"\"".to_owned());
                                                let _ = dioxus::document::eval(&format!(
                                                    "document.getElementById({id_json})?.focus();"
                                                ));
                                            },
                                            Glyph { kind: GlyphKind::Close, size: 11 }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    span {
                        class: "sr-only",
                        role: "status",
                        aria_live: "polite",
                        "{match_announcement}"
                    }

                    if filtered.is_empty() {
                        div { class: "px-3 py-4 text-center text-xs text-muted",
                            "No matching items"
                        }
                    } else {
                        div {
                            id: "{listbox_id}",
                            role: "listbox",
                            aria_label: "{aria_label}",
                            class: "max-h-72 overflow-y-auto",
                            for (idx, item) in filtered.iter().enumerate() {
                                {
                                    let path = item.path.clone();
                                    let is_selected = selected_path.as_deref() == Some(path.as_str());
                                    let is_highlighted = active_idx() == idx;
                                    let worth_txt = format_item_worth(item, &base_unit);
                                    let trig_opt = trigger_id.clone();
                                    let menu_opt = menu_id.clone();
                                    rsx! {
                                        button {
                                            id: "{menu_id}-opt-{idx}",
                                            key: "{path}",
                                            r#type: "button",
                                            tabindex: "-1",
                                            disabled: menu_exiting,
                                            role: "option",
                                            class: "router-picker-opt",
                                            aria_selected: is_selected.to_string(),
                                            "data-highlighted": is_highlighted.to_string(),
                                            onmouseenter: move |_| active_idx.set(idx),
                                            onclick: move |_| {
                                                if menu_exiting {
                                                    return;
                                                }
                                                onselect.call(path.clone());
                                                close_picker_menu(open, &menu_opt, &trig_opt, true);
                                            },
                                            div { class: "min-w-0 flex-1",
                                                ItemLabel {
                                                    name: item.name.clone(),
                                                    icon: item.icon.clone(),
                                                    client: client.clone(),
                                                }
                                            }
                                            if let Some(wt) = worth_txt {
                                                span { class: "nums shrink-0 text-xs text-muted", "{wt}" }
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

/// Formats the polite `aria-live` match count announcement for [`RouterItemPicker`].
fn format_picker_match_announcement(query: &str, count: usize) -> String {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        String::new()
    } else if count == 0 {
        format!("No matching items for {trimmed}")
    } else if count == 1 {
        "1 matching item".to_owned()
    } else {
        format!("{count} matching items")
    }
}

/// Positions the floating [`RouterItemPicker`] popover, attaches viewport resize/scroll
/// listeners, and moves focus to its combobox search input (retrying on animation frames
/// so newly mounted and mid-exit reopened popovers both initialize reliably).
fn setup_picker_menu(trigger_id: &str, menu_id: &str, search_id: &str) {
    let t_json = serde_json::to_string(trigger_id).unwrap_or_else(|_| "\"\"".to_owned());
    let m_json = serde_json::to_string(menu_id).unwrap_or_else(|_| "\"\"".to_owned());
    let s_json = serde_json::to_string(search_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(tid, mid, sid) {{
            window.__poePickerCleanup = window.__poePickerCleanup || {{}};
            if (window.__poePickerCleanup[mid]) window.__poePickerCleanup[mid]();
            var cancelled = false;
            var rafId = 0;
            var ro = null;
            var attached = false;
            var place = function() {{
                if (cancelled) return;
                var t = document.getElementById(tid);
                var m = document.getElementById(mid);
                if (!t || !m || m.dataset.state === 'closing') return;
                var tr = t.getBoundingClientRect();
                var pad = 8;
                var width = Math.max(280, Math.round(tr.width));
                width = Math.min(width, window.innerWidth - pad * 2);
                m.style.width = width + 'px';
                var mh = m.getBoundingClientRect().height || 320;
                var left = Math.max(pad, Math.min(tr.left, window.innerWidth - width - pad));
                var top = tr.bottom + 4;
                if (top + mh + pad > window.innerHeight && tr.top - mh - 4 >= pad) {{
                    top = tr.top - mh - 4;
                }}
                top = Math.max(pad, Math.min(top, Math.max(pad, window.innerHeight - mh - pad)));
                m.style.left = Math.round(left) + 'px';
                m.style.top = Math.round(top) + 'px';
                m.style.visibility = 'visible';
                m.dataset.placed = 'true';
            }};
            window.__poePickerCleanup[mid] = function() {{
                cancelled = true;
                if (rafId) {{ cancelAnimationFrame(rafId); rafId = 0; }}
                if (attached) {{
                    window.removeEventListener('resize', place);
                    window.removeEventListener('scroll', place, true);
                    attached = false;
                }}
                if (ro) {{ ro.disconnect(); ro = null; }}
            }};
            function init(tries) {{
                rafId = 0;
                if (cancelled) return;
                var trig = document.getElementById(tid);
                var menu = document.getElementById(mid);
                if (!trig || !menu) {{
                    if (tries > 0) rafId = requestAnimationFrame(function() {{ init(tries - 1); }});
                    return;
                }}
                if (menu.dataset.state === 'closing') return;
                place();
                var search = document.getElementById(sid);
                if (search) search.focus();
                ro = (typeof ResizeObserver !== 'undefined') ? new ResizeObserver(place) : null;
                if (ro) ro.observe(menu);
                window.addEventListener('resize', place);
                window.addEventListener('scroll', place, true);
                attached = true;
            }}
            init(4);
        }})({t_json}, {m_json}, {s_json});"
    ));
}

fn cleanup_picker_listeners(menu_id: &str) {
    let m_json = serde_json::to_string(menu_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(mid) {{
            var map = window.__poePickerCleanup;
            if (map && map[mid]) {{ map[mid](); delete map[mid]; }}
        }})({m_json});"
    ));
}

fn close_picker_menu(mut open: Signal<bool>, menu_id: &str, trigger_id: &str, restore_focus: bool) {
    cleanup_picker_listeners(menu_id);
    open.set(false);
    if restore_focus {
        let id_json = serde_json::to_string(trigger_id).unwrap_or_else(|_| "\"\"".to_owned());
        let _ = dioxus::document::eval(&format!("document.getElementById({id_json})?.focus();"));
    }
}

/// Docked leg-by-leg route breakdown pane with liquidity caps, gold fees, and 1-click chart links.
#[allow(clippy::too_many_lines)]
#[component]
fn RouteDetailPane(
    route: RouteOption,
    from_item: RouterItem,
    to_item: RouterItem,
    mode: RouteRateMode,
    base_unit: String,
    client: Option<ApiClient>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let mode_lbl = match mode {
        RouteRateMode::Instant => "Instant",
        RouteRateMode::Maker => "Maker",
    };
    let stats = vec![
        WindowStat {
            label: "Legs".to_owned(),
            value: route.legs.len().to_string(),
        },
        WindowStat {
            label: "Mode".to_owned(),
            value: mode_lbl.to_owned(),
        },
        WindowStat {
            label: "vs Direct".to_owned(),
            value: if route.legs.len() == 1 {
                "Baseline".to_owned()
            } else {
                route
                    .savings_pct
                    .map_or_else(|| "No direct".to_owned(), format_signed_percent)
            },
        },
    ];

    let to_name = display_item_name(&to_item.name);
    let from_name = display_item_name(&from_item.name);
    let eff_rate_text = format_rate_pair(
        if route.out_amount > 0 {
            route.effective_rate
        } else {
            route.continuous_rate
        },
        &from_item.name,
        &to_item.name,
    );

    rsx! {
        DetailPane {
            title: route_path_summary(&route),
            swap_key: Some(route.id.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Execute" }
                    div { class: "rule-taper" }
                }

                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Output" }
                    div { class: "flex items-baseline gap-2",
                        span {
                            class: if route.out_amount > 0 {
                                "figure-glance text-value"
                            } else {
                                "figure-glance text-faint"
                            },
                            "{format_int(route.out_amount)}"
                        }
                        span { class: "text-xs text-muted", "{to_name}" }
                    }
                }

                if route.exceeds_cap || route.thin || route.stale || route.coarse {
                    div { class: "flex flex-wrap items-center gap-1.5",
                        if route.exceeds_cap {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Amount exceeds leg cap"
                            }
                        }
                        if route.thin {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Thin liquidity"
                            }
                        }
                        if route.coarse {
                            span { class: "tag",
                                "Coarse ratio"
                            }
                        }
                        if route.stale {
                            span { class: "tag tag-stale",
                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                "Stale hour"
                            }
                        }
                    }
                }

                ol { class: "space-y-2",
                    for (idx, leg) in route.legs.iter().enumerate() {
                        RouteLegCard {
                            index: idx + 1,
                            leg: leg.clone(),
                            client: client.clone(),
                            on_navigate,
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
                        dt { class: "label-sc", "Effective Rate" }
                        dd { class: "nums text-sm text-value",
                            "{eff_rate_text}"
                        }
                    }
                    div {
                        dt { class: "label-sc", "Min Input" }
                        dd { class: "nums text-sm text-value",
                            "{format_int(route.min_input_units)} {from_name}"
                        }
                    }
                    if let Some(s_base) = route.savings_base
                        && route.legs.len() > 1
                    {
                        div {
                            dt { class: "label-sc", "Savings ({base_unit})" }
                            dd {
                                SignedFigure {
                                    value: s_base,
                                    unit: base_unit.clone(),
                                    size: FigureSize::Base,
                                }
                            }
                        }
                    }
                    if let Some(s_div) = route.savings_div
                        && route.legs.len() > 1
                    {
                        div {
                            dt { class: "label-sc", "Savings (div)" }
                            dd {
                                SignedFigure {
                                    value: s_div,
                                    unit: "div".to_owned(),
                                    size: FigureSize::Base,
                                }
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Bottleneck Cap" }
                        dd {
                            if let Some(cap_div) = route.bottleneck_cap_div {
                                PriceFigure {
                                    value: cap_div,
                                    unit: "div".to_owned(),
                                    size: FigureSize::Base,
                                    class: if route.exceeds_cap { "text-warn".to_owned() } else { String::new() },
                                }
                            } else {
                                span { class: "nums text-sm text-value",
                                    "{format_amount(route.bottleneck_cap_units)} {from_name}"
                                }
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Items Moved" }
                        dd { class: "nums text-sm text-value", "{format_int(route.items_moved)}" }
                    }
                    if let Some(g) = route.gold {
                        div {
                            dt { class: "label-sc", "Est. Gold Fee" }
                            dd { class: "nums text-sm text-value", "{format_int(g)} g" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn RouteLegCard(
    index: usize,
    leg: RouteLeg,
    client: Option<ApiClient>,
    on_navigate: EventHandler<MarketNavTarget>,
) -> Element {
    let (step_cls, action_lbl, action_cls) = match leg.side {
        RouteLegSide::Buy => ("step-buy", "Buy", "text-buy"),
        RouteLegSide::Sell => ("step-sell", "Sell", "text-sell"),
        RouteLegSide::Unknown => ("step-neutral", "Step", "text-label"),
    };
    let mid = leg.market_id;
    let f_name = display_item_name(&leg.from_name);
    let t_name = display_item_name(&leg.to_name);
    let from_icon_src = match (leg.from_icon.as_deref(), client.as_ref()) {
        (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
        _ => None,
    };
    let to_icon_src = match (leg.to_icon.as_deref(), client.as_ref()) {
        (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
        _ => None,
    };

    rsx! {
        li { class: "{step_cls} space-y-1.5 px-3 py-2.5",
            div { class: "flex items-center justify-between gap-2",
                div { class: "flex items-center gap-1.5 min-w-0",
                    span { class: "nums text-xs font-medium {action_cls}", "{index}" }
                    span { class: "label-sc {action_cls}", "{action_lbl}" }
                    if let Some(src) = from_icon_src {
                        ItemIcon {
                            src,
                            size: 16,
                            lazy: false,
                            class: "h-4 w-4".to_owned(),
                        }
                    }
                    span { class: "truncate text-sm text-value", "{f_name}" }
                    Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "text-faint shrink-0".to_owned() }
                    if let Some(src) = to_icon_src {
                        ItemIcon {
                            src,
                            size: 16,
                            lazy: false,
                            class: "h-4 w-4".to_owned(),
                        }
                    }
                    span { class: "truncate text-sm text-value", "{t_name}" }
                }
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm shrink-0",
                    onclick: move |_| on_navigate.call(MarketNavTarget {
                        tool: ToolId::Exchange,
                        market_id: Some(mid),
                    }),
                    "Chart"
                    Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                }
            }

            div { class: "flex flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs",
                span { class: "nums text-value",
                    "{format_int(leg.in_amount)} → {format_int(leg.out_amount)}"
                }
                span { class: "nums text-muted",
                    "{format_rate_pair(leg.rate, &leg.from_name, &leg.to_name)}"
                }
            }

            div { class: "flex flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs text-muted",
                span {
                    class: if leg.exceeds_cap {
                        "inline-flex items-center gap-1 nums text-warn"
                    } else {
                        "inline-flex items-center gap-1 nums"
                    },
                    if leg.exceeds_cap {
                        Glyph { kind: GlyphKind::Warn, size: 11 }
                        "Exceeds cap · "
                    }
                    if let Some(cap_div) = leg.cap_div {
                        "Cap {format_amount(cap_div)} div ({format_amount(leg.cap_units)} {f_name})"
                    } else {
                        "Cap {format_amount(leg.cap_units)} {f_name}"
                    }
                }
                if let Some(g) = leg.gold {
                    span { class: "nums", "{format_int(g)} g" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, name: &str) -> RouterItem {
        RouterItem {
            path: path.to_owned(),
            name: name.to_owned(),
            icon: None,
            worth_div: None,
            worth_base: None,
            turnover_div: 10.0,
            market_count: 2,
            is_currency: false,
        }
    }

    #[test]
    fn parse_amount_input_validates_positive_whole_numbers() {
        assert_eq!(parse_amount_input("10"), Ok(10));
        assert_eq!(parse_amount_input(" 1,500 "), Ok(1_500));
        assert!(parse_amount_input("").is_err());
        assert!(parse_amount_input("0").is_err());
        assert!(parse_amount_input("-5").is_err());
        assert!(parse_amount_input("1.5").is_err());
        assert!(parse_amount_input("abc").is_err());
    }

    #[test]
    fn default_router_pair_picks_game_appropriate_currencies() {
        let poe1_items = vec![
            item(CHAOS_PATH, "Chaos Orb"),
            item(DIVINE_PATH, "Divine Orb"),
        ];
        assert_eq!(
            default_router_pair(Game::Poe1, &poe1_items),
            Some((DIVINE_PATH.to_owned(), CHAOS_PATH.to_owned()))
        );

        let poe2_items = vec![
            item(EXALTED_PATH, "Exalted Orb"),
            item(CHAOS_PATH, "Chaos Orb"),
            item(DIVINE_PATH, "Divine Orb"),
        ];
        assert_eq!(
            default_router_pair(Game::Poe2, &poe2_items),
            Some((DIVINE_PATH.to_owned(), EXALTED_PATH.to_owned()))
        );
    }

    #[test]
    fn filter_router_items_ranks_prefix_matches_ahead_of_substrings() {
        let items = vec![
            item("m/1", "Orb of Chaos"),
            item("m/2", "Chaos Orb"),
            item("m/3", "Divine Orb"),
        ];
        let res = filter_router_items(&items, "chaos", 10);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].name, "Chaos Orb");
        assert_eq!(res[1].name, "Orb of Chaos");
    }

    #[test]
    fn format_rate_pair_orients_to_readable_direction() {
        assert_eq!(
            format_rate_pair(150.0, "Divine Orb", "Chaos Orb"),
            "1 Divine Orb = 150 Chaos Orb"
        );
        assert_eq!(
            format_rate_pair(1.0 / 150.0, "Chaos Orb", "Divine Orb"),
            "150 Chaos Orb = 1 Divine Orb"
        );
    }

    #[test]
    fn picker_match_announcement_handles_empty_singular_and_plural() {
        assert_eq!(format_picker_match_announcement("   ", 5), "");
        assert_eq!(
            format_picker_match_announcement("divine", 0),
            "No matching items for divine"
        );
        assert_eq!(
            format_picker_match_announcement("divine", 1),
            "1 matching item"
        );
        assert_eq!(
            format_picker_match_announcement("orb", 12),
            "12 matching items"
        );
    }

    #[test]
    fn router_swap_rotation_and_slot_nudge_alternate_cleanly() {
        assert_eq!(router_swap_rotation_deg(0), 0);
        assert_eq!(router_swap_rotation_deg(1), 180);
        assert_eq!(router_swap_rotation_deg(2), 360);
        assert_eq!(router_slot_nudge_classes(0), ("", ""));
        assert_eq!(
            router_slot_nudge_classes(1),
            ("router-slot-nudge-from-a", "router-slot-nudge-to-a")
        );
        assert_eq!(
            router_slot_nudge_classes(2),
            ("router-slot-nudge-from-b", "router-slot-nudge-to-b")
        );
        assert_eq!(
            router_slot_nudge_classes(3),
            ("router-slot-nudge-from-a", "router-slot-nudge-to-a")
        );
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn sort_route_indices_supports_bidirectional_output_and_gold_sorting() {
        let mk = |id: &str, out_amount: u64, gold: Option<u64>| RouteOption {
            id: id.to_owned(),
            legs: Vec::new(),
            in_amount: 10,
            out_amount,
            continuous_out: out_amount as f64,
            continuous_rate: (out_amount as f64) / 10.0,
            effective_rate: (out_amount as f64) / 10.0,
            min_input_units: 1,
            savings_units: None,
            savings_pct: None,
            savings_div: None,
            savings_base: None,
            bottleneck_cap_units: 100.0,
            bottleneck_cap_div: None,
            exceeds_cap: false,
            thin: false,
            coarse: false,
            stale: false,
            items_moved: out_amount,
            gold,
        };
        let routes = vec![
            mk("high-out", 100, Some(5_000)),
            mk("mid-out", 80, Some(800)),
            mk("no-gold", 50, None),
        ];

        assert_eq!(
            sort_route_indices(&routes, RouteSort::Output, SortDir::Desc),
            vec![0, 1, 2]
        );
        let unsorted_out = vec![
            mk("mid-out", 80, Some(800)),
            mk("no-gold", 50, None),
            mk("high-out", 100, Some(5_000)),
        ];
        assert_eq!(
            sort_route_indices(&unsorted_out, RouteSort::Output, SortDir::Desc),
            vec![2, 0, 1]
        );
        assert_eq!(
            sort_route_indices(&routes, RouteSort::Output, SortDir::Asc),
            vec![2, 1, 0]
        );
        // Gold Asc sorts lowest gold/output first (800/80=10 < 5000/100=50) and pins None last
        assert_eq!(
            sort_route_indices(&routes, RouteSort::Gold, SortDir::Asc),
            vec![1, 0, 2]
        );
        // Gold Desc sorts highest gold/output first (5000/100=50 > 800/80=10) and pins None last
        assert_eq!(
            sort_route_indices(&routes, RouteSort::Gold, SortDir::Desc),
            vec![0, 1, 2]
        );
        let reversed_gold = vec![
            mk("cheap-gold", 100, Some(1_000)),
            mk("expensive-gold", 100, Some(9_000)),
            mk("no-gold", 100, None),
        ];
        assert_eq!(
            sort_route_indices(&reversed_gold, RouteSort::Gold, SortDir::Desc),
            vec![1, 0, 2]
        );

        // Unexecutable routes (out_amount == 0) must stay pinned after executable
        // routes in both Gold Asc and Gold Desc, whether continuous_out is 0 or > 0.
        let mut zero_out_zero_cont = mk("zero-out-a", 0, Some(5_000));
        zero_out_zero_cont.continuous_out = 0.0;
        let mut zero_out_pos_cont = mk("zero-out-b", 0, Some(5_000));
        zero_out_pos_cont.continuous_out = 0.25;
        let with_unexecutable = vec![
            zero_out_zero_cont,
            zero_out_pos_cont,
            mk("exec-high-gpo", 100, Some(5_000)),
            mk("exec-low-gpo", 80, Some(800)),
        ];
        assert_eq!(
            sort_route_indices(&with_unexecutable, RouteSort::Gold, SortDir::Asc),
            vec![3, 2, 1, 0]
        );
        assert_eq!(
            sort_route_indices(&with_unexecutable, RouteSort::Gold, SortDir::Desc),
            vec![2, 3, 0, 1]
        );
    }
}

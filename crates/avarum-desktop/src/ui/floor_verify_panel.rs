//! Shared Live Trade Floor verification panel rendered inside
//! crafting board detail panes (`Best Crafts`, `6-Links`, `Gems`, `Cards`, and `Runeforging`).

use std::collections::{HashMap, HashSet};

use avarum_core::Game;
use avarum_core::trade_query::{
    TradeListing, TradeStatus, craft_trade_browser_url, format_listing_age,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::floor_verify::{
    FloorEvaluation, FloorHeadlineMode, FloorLegRole, FloorLegSpec, FloorVerifyHandle,
    VerifiedFloorQuote, evaluate_live_floor,
};
use crate::format::{format_amount, format_int, format_signed};
use crate::notifications::NotificationBus;
use crate::notifications::system::clipboard_error_alert;
use crate::trade_client::{TradeClient, TradeRequestStatus};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::price_check_parts::{
    HideoutTravelState, copy_to_clipboard, format_native_price, hideout_button_meta,
    open_trade_url, spawn_hideout_travel,
};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, FigureSize, PriceFigure, SignedFigure, use_collapsible_presence,
};

const MAX_TAPE_ROWS: usize = 5;
const THIN_CLEAN_LISTINGS: usize = 5;
const FLOOR_COPY_TTL_MS: u64 = 1_400;

/// Per-leg live verification runtime status tracked inside [`FloorVerifySection`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum LegRunState {
    Queued { wait_secs: u64 },
    Running,
    Error(String),
}

const fn leg_step_class(role: FloorLegRole) -> &'static str {
    match role {
        FloorLegRole::Buy => "step-buy",
        FloorLegRole::Sell => "step-sell",
        FloorLegRole::Outcome { .. } | FloorLegRole::Reference => "step-neutral",
    }
}

const fn leg_role_tag(role: FloorLegRole) -> (&'static str, &'static str) {
    match role {
        FloorLegRole::Buy => ("Buy", "text-buy"),
        FloorLegRole::Sell => ("Sell", "text-sell"),
        FloorLegRole::Outcome { .. } => ("EV", "text-label"),
        FloorLegRole::Reference => ("Ref", "text-muted"),
    }
}

fn format_cache_age(fetched_at_unix: i64, now_unix: i64) -> String {
    let delta = now_unix.saturating_sub(fetched_at_unix);
    if delta < 10 {
        "Just now".to_owned()
    } else {
        format!("{} ago", format_listing_age(delta))
    }
}

fn floor_verify_figure_snapshot(
    legs: &[FloorLegSpec],
    verified_map: &HashMap<String, VerifiedFloorQuote>,
    evaluation: Option<&FloorEvaluation>,
) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(legs.len() * 2 + 2);
    match evaluation {
        Some(FloorEvaluation::Profit {
            verified, delta, ..
        }) => {
            map.insert("headline:verified".to_owned(), format_signed(*verified));
            map.insert("headline:delta".to_owned(), format_signed(*delta));
        }
        None => {
            map.insert("headline:verified".to_owned(), String::new());
            map.insert("headline:delta".to_owned(), String::new());
        }
    }
    for leg in legs {
        let quote = verified_map.get(&leg.id);
        let price_str = quote.map_or_else(String::new, |q| {
            if q.summary.total == 0 {
                "none".to_owned()
            } else if let Some(med) = q.live_price_base() {
                format_amount(med)
            } else if let (Some(amt), Some(cur)) = (
                q.summary.native_median_amount,
                &q.summary.native_median_currency,
            ) {
                format_native_price(amt, cur)
            } else {
                String::new()
            }
        });
        let min_str = quote
            .and_then(VerifiedFloorQuote::min_clean_base)
            .map_or_else(String::new, format_amount);
        map.insert(figure_key(&leg.id, "price"), price_str);
        map.insert(figure_key(&leg.id, "min"), min_str);
    }
    map
}

/// Reusable live GGG Trade floor verification section for crafting detail panes.
///
/// Never auto-fires on row selection: users explicitly trigger either the
/// one-click `"Verify Live Floor"` button (querying primary legs sequentially)
/// or any individual leg's `"Verify"` button. Fresh quotes cached within the
/// 3-minute TTL across boards appear immediately without extra network calls.
#[component]
pub fn FloorVerifySection(
    /// Stable identity key for the currently inspected row (cancels in-flight work on change).
    row_scope_key: String,
    /// Active game (`PoE 1` or `PoE 2`).
    game: Game,
    /// Active league name (`None` disables verification cleanly).
    league: Option<String>,
    /// Base currency display unit (`"c"` or `"ex"`).
    base_unit: String,
    /// Headline comparison mode (`Profit`).
    headline: FloorHeadlineMode,
    /// Verifiable trade-site legs for this row.
    legs: Vec<FloorLegSpec>,
) -> Element {
    if try_use_context::<FloorVerifyHandle>().is_none() || legs.is_empty() {
        return rsx! {};
    }
    let full_scope = format!("{game}:{}:{row_scope_key}", league.as_deref().unwrap_or(""));
    rsx! {
        FloorVerifySectionInner {
            key: "{full_scope}",
            full_scope,
            game,
            league,
            base_unit,
            headline,
            legs,
        }
    }
}

#[component]
fn FloorVerifySectionInner(
    full_scope: String,
    game: Game,
    league: Option<String>,
    base_unit: String,
    headline: FloorHeadlineMode,
    legs: Vec<FloorLegSpec>,
) -> Element {
    let handle = use_context::<FloorVerifyHandle>();
    let notif_bus = try_use_context::<NotificationBus>();
    let status = TradeStatus::InstantBuyout;
    let mut leg_states = use_signal(HashMap::<String, LegRunState>::new);
    let mut local_quotes = use_signal(HashMap::<String, (VerifiedFloorQuote, Option<u64>)>::new);
    let mut expanded_tapes = use_signal(HashSet::<String>::new);
    let mut batch_running = use_signal(|| false);
    let mut batch_status = use_signal(|| Option::<TradeRequestStatus>::None);
    let mut run_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut copied_listing = use_signal(|| Option::<(String, String)>::None);
    let mut copied_listing_seq = use_signal(|| 0u64);
    let mut browser_err = use_signal(|| Option::<String>::None);
    let mut travel_err = use_signal(|| Option::<String>::None);
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut last_scope = use_signal(|| full_scope.clone());

    use_effect(use_reactive(&full_scope, move |scope_now| {
        if *last_scope.peek() != scope_now {
            last_scope.set(scope_now);
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let next_seq = run_seq.peek().wrapping_add(1);
            run_seq.set(next_seq);
            diff_tracker.write().reset();
            leg_states.set(HashMap::new());
            local_quotes.set(HashMap::new());
            expanded_tapes.set(HashSet::new());
            batch_running.set(false);
            batch_status.set(None);
            let next_copy_seq = copied_listing_seq.peek().wrapping_add(1);
            copied_listing_seq.set(next_copy_seq);
            copied_listing.set(None);
            browser_err.set(None);
            travel_err.set(None);
        }
    }));

    use_drop(move || {
        if let Some(prev) = inflight.write().take() {
            prev.cancel();
        }
    });

    // Subscribe to cross-board quote cache and SSE price-index updates.
    let _cache_rev = handle.cache_revision();
    let price_index_rev = handle.price_index_revision();
    let handle_refresh = handle.clone();
    use_effect(use_reactive(
        &(game, league.clone(), price_index_rev),
        move |(g, lg_opt, _rev)| {
            if let Some(lg) = lg_opt
                && handle_refresh.cached_price_index_rev(g, &lg).is_none()
            {
                let h = handle_refresh.clone();
                spawn(async move {
                    let _ = h.ensure_price_index(g, &lg).await;
                });
            }
        },
    ));
    let now_unix = Utc::now().timestamp();
    let stat_index = handle.stat_index(game);
    let scope_matches = *last_scope.peek() == full_scope;

    let mut verified_map: HashMap<String, VerifiedFloorQuote> = HashMap::new();
    if scope_matches {
        for (id, (quote, captured_rev)) in local_quotes.read().iter() {
            let resolved = match league.as_deref() {
                Some(lg) => handle.resolve_local_quote(game, lg, quote.clone(), *captured_rev),
                None => quote
                    .is_fresh(std::time::Instant::now())
                    .then(|| quote.clone()),
            };
            if let Some(refreshed) = resolved {
                verified_map.insert(id.clone(), refreshed);
            }
        }
    }
    if let Some(ref lg) = league {
        for leg in &legs {
            if let Some(quote) = handle.get_cached(game, lg, status, &leg.target) {
                verified_map.insert(leg.id.clone(), quote);
            }
        }
    }

    let evaluation = evaluate_live_floor(&headline, &legs, &verified_map);
    let figure_snapshot = floor_verify_figure_snapshot(&legs, &verified_map, evaluation.as_ref());
    use_effect(use_reactive(
        &(full_scope.clone(), figure_snapshot),
        move |(scope_now, snap)| {
            diff_tracker
                .write()
                .apply_snapshot(&scope_now, "floor", snap);
        },
    ));
    let diff_snap = diff_tracker.read();
    let headline_gen = diff_snap.gen_for("floor", "headline:verified");
    let delta_tint = diff_snap.tint_class("floor", "headline:delta");
    let primary_legs: Vec<FloorLegSpec> = legs.iter().filter(|l| l.primary).cloned().collect();
    let has_primary = !primary_legs.is_empty();
    let all_primary_cached = has_primary
        && primary_legs
            .iter()
            .all(|l| verified_map.contains_key(&l.id));
    let any_running = scope_matches
        && (batch_running()
            || leg_states
                .read()
                .values()
                .any(|s| matches!(s, LegRunState::Running | LegRunState::Queued { .. })));
    let can_verify = league.is_some() && handle.has_trade_client();
    let single_leg_auto_tape = legs.len() == 1;

    let handle_batch = handle.clone();
    let league_batch = league.clone();
    let primary_for_batch = primary_legs;
    let mut start_batch = move |force_refresh: bool| {
        let Some(league_name) = league_batch.clone() else {
            return;
        };
        if primary_for_batch.is_empty() {
            return;
        }
        if let Some(prev) = inflight.write().take() {
            prev.cancel();
        }
        let seq = run_seq.peek().wrapping_add(1);
        run_seq.set(seq);
        batch_running.set(true);
        batch_status.set(Some(TradeRequestStatus::Running));
        browser_err.set(None);

        let batch_legs = primary_for_batch.clone();
        let verifier = handle_batch.clone();
        let task = spawn(async move {
            for leg in batch_legs {
                if *run_seq.peek() != seq {
                    return;
                }
                let leg_id = leg.id.clone();
                leg_states
                    .write()
                    .insert(leg_id.clone(), LegRunState::Running);
                let leg_id_cb = leg_id.clone();
                let res = verifier
                    .verify_target(
                        game,
                        &league_name,
                        status,
                        &leg.target,
                        force_refresh,
                        move |st| {
                            if *run_seq.peek() != seq {
                                return;
                            }
                            batch_status.set(Some(st));
                            let next = match st {
                                TradeRequestStatus::Queued { wait_secs } => {
                                    LegRunState::Queued { wait_secs }
                                }
                                TradeRequestStatus::Running => LegRunState::Running,
                            };
                            leg_states.write().insert(leg_id_cb.clone(), next);
                        },
                    )
                    .await;
                if *run_seq.peek() != seq {
                    return;
                }
                match res {
                    Ok(quote) => {
                        let captured_rev = verifier.cached_price_index_rev(game, &league_name);
                        local_quotes
                            .write()
                            .insert(leg_id.clone(), (quote, captured_rev));
                        leg_states.write().remove(&leg_id);
                    }
                    Err(err) => {
                        leg_states.write().insert(leg_id, LegRunState::Error(err));
                    }
                }
            }
            if *run_seq.peek() == seq {
                batch_running.set(false);
                batch_status.set(None);
            }
        });
        inflight.set(Some(task));
    };

    let primary_btn_label = if batch_running() {
        match batch_status() {
            Some(TradeRequestStatus::Queued { wait_secs }) => format!("Queued {wait_secs}s"),
            _ => "Verifying…".to_owned(),
        }
    } else if all_primary_cached {
        "Re-verify".to_owned()
    } else {
        "Verify Live Floor".to_owned()
    };

    rsx! {
        section { class: "space-y-3",
            div { class: "flex items-center justify-between gap-2",
                h3 { class: "label-sc", "Live Floor" }
                if has_primary {
                    button {
                        r#type: "button",
                        class: if all_primary_cached { "btn-ghost btn-sm" } else { "btn-bronze btn-sm" },
                        disabled: !can_verify || any_running,
                        aria_busy: batch_running().to_string(),
                        onclick: move |_| start_batch(all_primary_cached),
                        Glyph {
                            kind: if all_primary_cached { GlyphKind::Refresh } else { GlyphKind::Search },
                            size: 12,
                        }
                        span { "{primary_btn_label}" }
                    }
                }
            }
            div { class: "rule-taper" }

            for err in browser_err().into_iter().chain(travel_err()) {
                div { class: "flex items-center gap-1.5 text-xs text-danger-text",
                    role: "alert",
                    Glyph { kind: GlyphKind::Warn, size: 12 }
                    span { "{err}" }
                }
            }

            // Headline verified comparison strip (keeps One Glance Rule: Base figures only).
            if let Some(eval) = evaluation {
                match eval {
                    FloorEvaluation::Profit {
                        estimate,
                        verified,
                        delta,
                        unit,
                        all_primary_verified,
                    } => rsx! {
                        div { class: "well grid grid-cols-2 gap-3 px-3 py-2.5",
                            div { class: "space-y-0.5",
                                span { class: "label-sc block", "poe.ninja" }
                                SignedFigure {
                                    value: estimate,
                                    unit: unit.clone(),
                                    size: FigureSize::Base,
                                    muted: true,
                                }
                            }
                            div { class: "space-y-0.5 text-right",
                                span { class: "label-sc block",
                                    if all_primary_verified { "Live Floor" } else { "Live (Partial)" }
                                }
                                div { class: "flex items-baseline justify-end gap-2",
                                    SignedFigure {
                                        value: verified,
                                        unit: unit.clone(),
                                        size: FigureSize::Base,
                                        change_gen: headline_gen,
                                        muted: false,
                                    }
                                }
                                if delta.abs() >= 0.05 {
                                    div { class: "nums text-xs text-muted",
                                        span { class: "{delta_tint}", "{format_signed(delta)} {unit}" }
                                    }
                                }
                            }
                        }
                    },
                }
            }

            // Single live region for trade whisper copy confirmations across all expanded legs.
            span {
                class: "sr-only",
                role: "status",
                aria_live: "polite",
                if copied_listing().is_some() { "Copied trade whisper." } else { "" }
            }

            // Individual trade-site legs with per-leg verify, open-on-trade, and listing tape.
            div { class: "space-y-2",
                for leg in legs {
                    {
                        let leg_id = leg.id.clone();
                        let leg_id_verify = leg.id.clone();
                        let leg_id_tape = leg.id.clone();
                        let leg_id_copy = leg.id.clone();
                        let step_cls = leg_step_class(leg.role);
                        let (role_lbl, role_cls) = leg_role_tag(leg.role);
                        let run_state = if scope_matches {
                            leg_states.read().get(&leg_id).cloned()
                        } else {
                            None
                        };
                        let quote = verified_map.get(&leg_id).cloned();
                        let leg_busy = matches!(
                            run_state,
                            Some(LegRunState::Running | LegRunState::Queued { .. })
                        );

                        let pre_url = league.as_deref().and_then(|lg| {
                            craft_trade_browser_url(&leg.target, game, lg, status, stat_index.as_deref())
                        });
                        let trade_url = quote
                            .as_ref()
                            .map(|q| q.summary.trade_url.clone())
                            .or(pre_url);

                        let tape_toggled = scope_matches && expanded_tapes.read().contains(&leg_id);
                        let tape_open = if single_leg_auto_tape {
                            quote.is_some() && !tape_toggled
                        } else {
                            tape_toggled
                        };

                        let verifier_one = handle.clone();
                        let league_one = league.clone();
                        let target_one = leg.target.clone();
                        let trigger_single = move |force_refresh: bool| {
                            let Some(league_name) = league_one.clone() else {
                                return;
                            };
                            if let Some(prev) = inflight.write().take() {
                                prev.cancel();
                            }
                            let seq = run_seq.peek().wrapping_add(1);
                            run_seq.set(seq);
                            batch_running.set(false);
                            batch_status.set(None);
                            browser_err.set(None);

                            let id_run = leg_id_verify.clone();
                            let id_cb = leg_id_verify.clone();
                            let verifier = verifier_one.clone();
                            let target = target_one.clone();
                            leg_states.write().insert(id_run.clone(), LegRunState::Running);

                            let task = spawn(async move {
                                let res = verifier
                                    .verify_target(
                                        game,
                                        &league_name,
                                        status,
                                        &target,
                                        force_refresh,
                                        move |st| {
                                            if *run_seq.peek() != seq {
                                                return;
                                            }
                                            let next = match st {
                                                TradeRequestStatus::Queued { wait_secs } => {
                                                    LegRunState::Queued { wait_secs }
                                                }
                                                TradeRequestStatus::Running => LegRunState::Running,
                                            };
                                            leg_states.write().insert(id_cb.clone(), next);
                                        },
                                    )
                                    .await;
                                if *run_seq.peek() != seq {
                                    return;
                                }
                                match res {
                                    Ok(quote) => {
                                        let captured_rev =
                                            verifier.cached_price_index_rev(game, &league_name);
                                        local_quotes
                                            .write()
                                            .insert(id_run.clone(), (quote, captured_rev));
                                        leg_states.write().remove(&id_run);
                                    }
                                    Err(err) => {
                                        leg_states
                                            .write()
                                            .insert(id_run, LegRunState::Error(err));
                                    }
                                }
                            });
                            inflight.set(Some(task));
                        };

                        let quote_clean_count = quote.as_ref().map_or(0, VerifiedFloorQuote::clean_listing_count);
                        let quote_outliers = quote.as_ref().map_or(0, VerifiedFloorQuote::outlier_count);
                        let is_thin_live = quote.as_ref().is_some_and(|q| {
                            q.summary.total == 0 || quote_clean_count < THIN_CLEAN_LISTINGS
                        });
                        let leg_price_gen = diff_snap.gen_for("floor", &figure_key(&leg_id, "price"));
                        let leg_price_tint = diff_snap.tint_class("floor", &figure_key(&leg_id, "price"));
                        let leg_min_tint = diff_snap.tint_class("floor", &figure_key(&leg_id, "min"));

                        rsx! {
                            div { key: "{leg_id}", class: "{step_cls} space-y-2 px-3 py-2.5",
                                div { class: "flex items-center justify-between gap-2",
                                    div { class: "min-w-0 space-y-0.5",
                                        div { class: "flex items-center gap-2 min-w-0",
                                            span { class: "label-sc shrink-0 {role_cls}", "{role_lbl}" }
                                            span { class: "truncate text-sm text-value", title: "{leg.label}", "{leg.label}" }
                                        }
                                        if leg.estimate_base.is_some()
                                            || quote.as_ref().and_then(VerifiedFloorQuote::min_clean_base).is_some()
                                        {
                                            div { class: "flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted",
                                                if let Some(est) = leg.estimate_base {
                                                    span { class: "nums", "Est {format_amount(est)} {base_unit}" }
                                                }
                                                if let Some(min_c) = quote.as_ref().and_then(VerifiedFloorQuote::min_clean_base) {
                                                    span { class: "nums text-faint {leg_min_tint}",
                                                        if leg.estimate_base.is_some() {
                                                            "· Min {format_amount(min_c)} {base_unit}"
                                                        } else {
                                                            "Min {format_amount(min_c)} {base_unit}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "flex shrink-0 items-center gap-1.5",
                                        if let Some(LegRunState::Queued { wait_secs }) = &run_state {
                                            span { class: "nums text-xs text-muted inline-flex items-center gap-1",
                                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                                "{wait_secs}s"
                                            }
                                        } else if matches!(run_state, Some(LegRunState::Running)) {
                                            span { class: "text-xs text-muted", "Checking…" }
                                        } else if let Some(ref q) = quote {
                                            if q.summary.total == 0 {
                                                span { class: "tag tag-warn",
                                                    Glyph { kind: GlyphKind::Warn, size: 10 }
                                                    "No listings"
                                                }
                                            } else if let Some(med) = q.live_price_base() {
                                                PriceFigure {
                                                    value: med,
                                                    unit: base_unit.clone(),
                                                    size: FigureSize::Base,
                                                    change_gen: leg_price_gen,
                                                    muted: is_thin_live,
                                                }
                                            } else if let (Some(amt), Some(cur)) = (
                                                q.summary.native_median_amount,
                                                &q.summary.native_median_currency,
                                            ) {
                                                span { class: "nums text-sm text-value {leg_price_tint}",
                                                    "{format_native_price(amt, cur)}"
                                                }
                                            } else {
                                                span { class: "nums text-xs text-faint", "—" }
                                            }
                                        } else {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                disabled: !can_verify || any_running,
                                                onclick: {
                                                    let mut f = trigger_single.clone();
                                                    move |_| f(false)
                                                },
                                                "Verify"
                                            }
                                        }

                                        if quote.is_some() && !leg_busy {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                disabled: !can_verify || any_running,
                                                title: "Re-verify this leg",
                                                aria_label: format!("Re-verify {}", leg.label),
                                                onclick: {
                                                    let mut f = trigger_single.clone();
                                                    move |_| f(true)
                                                },
                                                Glyph { kind: GlyphKind::Refresh, size: 11 }
                                            }
                                        }

                                        if let Some(url) = trade_url {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                title: "Open on Trade",
                                                aria_label: format!("Open {} on Trade", leg.label),
                                                onclick: move |_| {
                                                    match open_trade_url(&url) {
                                                        Ok(()) => browser_err.set(None),
                                                        Err(msg) => browser_err.set(Some(msg)),
                                                    }
                                                },
                                                Glyph { kind: GlyphKind::External, size: 11 }
                                            }
                                        }
                                    }
                                }

                                if let Some(LegRunState::Error(ref err)) = run_state {
                                    div { class: "flex items-center justify-between gap-2 text-xs text-danger-text",
                                        span { class: "inline-flex items-center gap-1 min-w-0",
                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                            span { class: "truncate", title: "{err}", "{err}" }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm shrink-0",
                                            disabled: !can_verify || any_running,
                                            onclick: {
                                                let mut f = trigger_single;
                                                move |_| f(true)
                                            },
                                            "Retry"
                                        }
                                    }
                                }

                                if let Some(ref q) = quote {
                                    div {
                                        div { class: "flex flex-wrap items-center justify-between gap-2 text-xs text-muted",
                                            div { class: "flex flex-wrap items-center gap-x-2 gap-y-1",
                                                span { class: "nums",
                                                    "{format_int(q.summary.total)} matched"
                                                }
                                                if is_thin_live && q.summary.total > 0 {
                                                    span {
                                                        class: "tag tag-warn",
                                                        title: "Fewer than 5 clean listings fetched.",
                                                        Glyph { kind: GlyphKind::Warn, size: 10 }
                                                        "Thin"
                                                    }
                                                }
                                                if quote_outliers > 0 {
                                                    span {
                                                        class: "tag tag-warn",
                                                        title: "Stale listings >48h old priced below 50% of median were excluded.",
                                                        Glyph { kind: GlyphKind::Warn, size: 10 }
                                                        if quote_outliers == 1 {
                                                            "1 outlier"
                                                        } else {
                                                            "{quote_outliers} outliers"
                                                        }
                                                    }
                                                }
                                                span { class: "inline-flex items-center gap-1 text-faint",
                                                    Glyph { kind: GlyphKind::Clock, size: 10 }
                                                    "{format_cache_age(q.fetched_at_unix, now_unix)}"
                                                }
                                            }

                                            if !q.summary.listings.is_empty() {
                                                button {
                                                    r#type: "button",
                                                    class: "btn-ghost btn-sm",
                                                    aria_expanded: tape_open.to_string(),
                                                    onclick: move |_| {
                                                        let mut set = expanded_tapes.write();
                                                        if set.contains(&leg_id_tape) {
                                                            set.remove(&leg_id_tape);
                                                        } else {
                                                            set.insert(leg_id_tape.clone());
                                                        }
                                                    },
                                                    span {
                                                        if tape_open { "Hide tape" } else { "Tape" }
                                                    }
                                                    Glyph {
                                                        kind: GlyphKind::ChevronRight,
                                                        size: 11,
                                                        class: if tape_open {
                                                            "rotate-90 transition-transform motion-reduce:transition-none"
                                                                .to_owned()
                                                        } else {
                                                            "transition-transform motion-reduce:transition-none"
                                                                .to_owned()
                                                        },
                                                    }
                                                }
                                            }
                                        }

                                        if !q.summary.listings.is_empty() {
                                            CompactListingTape {
                                                open: tape_open,
                                                quote_key: format!("{}:{}", q.summary.query_id, q.fetched_at_unix),
                                                listings: q.summary.listings.iter().take(MAX_TAPE_ROWS).cloned().collect(),
                                                base_unit: base_unit.clone(),
                                                travel_ctx: handle.trade_client().map(|tc| (tc, game)),
                                                copied_id: copied_listing()
                                                    .and_then(|(copied_leg, id)| {
                                                        (copied_leg == leg_id).then_some(id)
                                                    }),
                                                on_copy_whisper: move |(id, whisper): (String, String)| {
                                                    if copy_to_clipboard(&whisper) {
                                                        let seq = copied_listing_seq.peek().wrapping_add(1);
                                                        copied_listing_seq.set(seq);
                                                        copied_listing.set(Some((leg_id_copy.clone(), id)));
                                                        spawn(async move {
                                                            tokio::time::sleep(
                                                                std::time::Duration::from_millis(
                                                                    FLOOR_COPY_TTL_MS,
                                                                ),
                                                            )
                                                            .await;
                                                            if *copied_listing_seq.peek() == seq {
                                                                copied_listing.set(None);
                                                            }
                                                        });
                                                    } else if let Some(bus) = notif_bus {
                                                        bus.emit(clipboard_error_alert());
                                                    }
                                                },
                                                on_error: move |msg: String| {
                                                    travel_err.set(Some(msg));
                                                },
                                                on_travel_success: move |()| {
                                                    travel_err.set(None);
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
        }
    }
}

#[component]
fn CompactListingTape(
    open: bool,
    quote_key: String,
    listings: Vec<TradeListing>,
    base_unit: String,
    travel_ctx: Option<(TradeClient, Game)>,
    copied_id: Option<String>,
    on_copy_whisper: EventHandler<(String, String)>,
    on_error: EventHandler<String>,
    on_travel_success: EventHandler<()>,
) -> Element {
    let mut hideout_state = use_signal(HideoutTravelState::default);
    let mut last_quote_key = use_signal(|| quote_key.clone());
    let mut last_travel_ctx = use_signal(|| travel_ctx.clone());
    if *last_quote_key.peek() != quote_key || *last_travel_ctx.peek() != travel_ctx {
        last_quote_key.set(quote_key);
        last_travel_ctx.set(travel_ctx.clone());
        hideout_state.write().reset();
    }
    let (phase, animate_enter) = use_collapsible_presence(open, DEFAULT_EXIT_MS);
    if !phase.is_mounted() || listings.is_empty() {
        return rsx! {};
    }
    let hideout_snap = hideout_state();
    let exiting = phase.is_exiting();
    rsx! {
        div {
            class: "collapse-slot",
            "data-state": phase.data_state(),
            "data-enter": if animate_enter { "animated" } else { "settled" },
            aria_hidden: if exiting { Some("true") } else { None },
            "inert": exiting.then_some(""),
            div { class: "collapse-slot-inner",
                div { class: "collapse-reveal pt-2",
        div { class: "well divide-y divide-line",
            for listing in listings {
                {
                    let is_outlier = listing.suspect_outlier;
                    let price_txt = format_native_price(listing.price_amount, &listing.price_currency);
                    let is_base_currency = (base_unit == "c"
                        && listing.price_currency.eq_ignore_ascii_case("chaos"))
                        || (base_unit == "ex"
                            && listing.price_currency.eq_ignore_ascii_case("exalted"));
                    let show_base_equiv = listing.normalized_base.is_some() && !is_base_currency;
                    let is_copied = copied_id.as_deref() == Some(listing.id.as_str());
                    let prefer_hideout = listing.hideout_token.is_some()
                        && travel_ctx.as_ref().is_some_and(|(tc, _)| {
                            tc.has_session() || listing.whisper.is_none()
                        });
                    let row_cls = if is_outlier {
                        "flex items-center justify-between gap-2 px-2.5 py-1.5 text-xs text-faint"
                    } else {
                        "flex items-center justify-between gap-2 px-2.5 py-1.5 text-xs text-body"
                    };

                    rsx! {
                        div { key: "{listing.id}", class: "{row_cls}",
                            div { class: "flex items-center gap-2 min-w-0",
                                if is_outlier {
                                    Glyph {
                                        kind: GlyphKind::Warn,
                                        size: 10,
                                        class: "text-warn".to_owned(),
                                    }
                                }
                                span {
                                    class: if is_outlier { "nums line-through shrink-0" } else { "nums font-medium text-value shrink-0" },
                                    "{price_txt}"
                                }
                                if show_base_equiv
                                    && let Some(base_v) = listing.normalized_base
                                {
                                    span { class: "nums text-faint shrink-0",
                                        "({format_amount(base_v)} {base_unit})"
                                    }
                                }
                                span { class: "truncate text-muted", title: "{listing.seller_account}",
                                    "{listing.seller_account}"
                                }
                                if listing.seller_listing_count > 1 {
                                    span {
                                        class: "nums inline-flex items-center gap-0.5 text-faint shrink-0",
                                        title: "Multiple listings collapsed from this seller",
                                        Glyph { kind: GlyphKind::Layers, size: 10 }
                                        "×{listing.seller_listing_count}"
                                    }
                                }
                            }
                            div { class: "flex shrink-0 items-center gap-2",
                                span { class: "nums text-faint", "{listing.age_label}" }
                                if prefer_hideout
                                    && let (Some(token), Some((tc, game))) =
                                        (listing.hideout_token, travel_ctx.clone())
                                {
                                    {
                                        let lid = listing.id.clone();
                                        let meta = hideout_button_meta(
                                            &hideout_snap,
                                            &lid,
                                            tc.has_session(),
                                        );
                                        let btn_cls = if meta.sent {
                                            "btn-ghost btn-sm text-profit"
                                        } else if meta.error.is_some() {
                                            "btn-ghost btn-sm text-loss"
                                        } else if meta.sending {
                                            "btn-ghost btn-sm text-bronze-hi"
                                        } else {
                                            "btn-ghost btn-sm"
                                        };
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                class: "{btn_cls}",
                                                disabled: meta.sending,
                                                "aria-busy": meta.sending.to_string(),
                                                title: "{meta.tooltip}",
                                                aria_label: "{meta.tooltip}",
                                                onclick: move |_| {
                                                    spawn_hideout_travel(
                                                        hideout_state,
                                                        tc.clone(),
                                                        game,
                                                        lid.clone(),
                                                        token.clone(),
                                                        Some(on_travel_success),
                                                        Some(on_error),
                                                    );
                                                },
                                                Glyph {
                                                    kind: meta.glyph,
                                                    size: 11,
                                                }
                                            }
                                        }
                                    }
                                } else if let Some(whisper) = listing.whisper {
                                    {
                                        let lid = listing.id.clone();
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                class: "comp-action-btn min-w-[74px]",
                                                "data-copied": is_copied.to_string(),
                                                title: if is_copied { "Copied trade whisper" } else { "Copy trade whisper" },
                                                aria_label: if is_copied { "Copied trade whisper" } else { "Copy trade whisper" },
                                                onclick: move |_| on_copy_whisper.call((lid.clone(), whisper.clone())),
                                                crate::ui::primitives::CopyStateGlyph {
                                                    copied: is_copied,
                                                    size: 11,
                                                }
                                                span {
                                                    if is_copied { "Copied" } else { "Whisper" }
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

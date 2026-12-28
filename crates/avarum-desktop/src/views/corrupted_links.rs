//! Pure local PoE 1 Corrupted 6-Link Markov optimizer (`avarum_core::tainted_fusing`).

use std::collections::HashMap;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::tainted_fusing::{
    Policy, Prices as TaintedPrices, Recommendation, StartLinks, all_starts, bench_4l_cost,
    bench_6l_cost,
};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_amount, format_signed};
use crate::notifications::NotificationBus;
use crate::notifications::system::{ephemeral_info, system_warning};
use crate::routes::{SavedCorruptedState, ToolId, ViewMemoryHandle};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, changed_tint_class, figure_key};
use crate::ui::primitives::{
    BoardRowAction, DEFAULT_EXIT_MS, DetailPane, FigureSize, PriceFigure, SignedFigure, Tip,
    WindowStat, handle_board_row_keydown, is_transient_decimal_draft, select_visible_calc_error,
    should_show_calc_error, use_deferred_validation, use_presence_value,
};

const DEFAULT_TAINTED_CHAOS: f64 = 18.0;
const DEFAULT_FUSING_CHAOS: f64 = 0.25;
const DEFAULT_VAAL_CHAOS: f64 = 0.5;

/// Parses a non-negative finite Chaos price with sentence-form validation errors,
/// accepting dot decimals (`"0.5"`) and single comma decimals (`"0,5"`).
pub fn parse_chaos_price(raw: &str, label: &str) -> Result<f64, String> {
    let val = crate::format::parse_decimal_input(raw).map_err(|err| match err {
        crate::format::DecimalParseError::Empty => format!("{label} price is required."),
        crate::format::DecimalParseError::AmbiguousComma => {
            format!("{label} price must be a plain number without thousands commas.")
        }
        crate::format::DecimalParseError::Invalid => format!("{label} price must be a number."),
    })?;
    if val < 0.0 {
        return Err(format!("{label} price must be zero or greater."));
    }
    Ok(val)
}

/// Short human label for a corrupted 6-linking [`Policy`].
pub const fn policy_label(policy: Policy) -> &'static str {
    match policy {
        Policy::Reset3 => "Bench 4L at ≤ 3L",
        Policy::Reset2 => "Bench 4L at ≤ 2L",
        Policy::Reset0 => "Bench 4L at Unlinked",
        Policy::TaintedOnly => "Tainted Fusing only",
        Policy::Bench6L => "Bench 6-Link",
    }
}

/// Short human label for a starting link state [`StartLinks`].
pub const fn start_links_label(start: StartLinks) -> &'static str {
    match start {
        StartLinks::Unlinked => "Unlinked",
        StartLinks::Two => "2-Link",
        StartLinks::Three => "3-Link",
        StartLinks::Four => "4-Link",
        StartLinks::Five => "5-Link",
    }
}

/// Formats a numeric Chaos price into an editable text input without rounding
/// small non-zero fractions (e.g. `0.004 c`) down to `"0"`.
pub fn format_price_input(val: f64) -> String {
    if !val.is_finite() || val == 0.0 {
        return "0".to_owned();
    }
    if (val - val.round()).abs() < 1.0e-9 {
        return format!("{val:.0}");
    }
    let raw = if val.abs() < 0.01 {
        format!("{val:.4}")
    } else {
        format!("{val:.2}")
    };
    raw.trim_end_matches('0').trim_end_matches('.').to_owned()
}

const fn encode_start_links(start: StartLinks) -> &'static str {
    match start {
        StartLinks::Unlinked => "0",
        StartLinks::Two => "2",
        StartLinks::Three => "3",
        StartLinks::Four => "4",
        StartLinks::Five => "5",
    }
}

fn decode_start_links(raw: &str) -> Option<StartLinks> {
    match raw {
        "0" => Some(StartLinks::Unlinked),
        "2" => Some(StartLinks::Two),
        "3" => Some(StartLinks::Three),
        "4" => Some(StartLinks::Four),
        "5" => Some(StartLinks::Five),
        _ => None,
    }
}

/// Rounds reloaded server prices through the exact input formatter/parser used by
/// the form fields so live-reload diffs match the figures actually displayed.
fn normalize_reloaded_prices(p: TaintedPrices) -> TaintedPrices {
    TaintedPrices {
        tainted_fusing: parse_chaos_price(&format_price_input(p.tainted_fusing), "Tainted Fusing")
            .unwrap_or(p.tainted_fusing),
        fusing: parse_chaos_price(&format_price_input(p.fusing), "Orb of Fusing")
            .unwrap_or(p.fusing),
        vaal: parse_chaos_price(&format_price_input(p.vaal), "Vaal Orb").unwrap_or(p.vaal),
    }
}

fn corrupted_figure_snapshot(prices: TaintedPrices) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(2 + StartLinks::ALL.len() * 4);
    map.insert("bench:4l".to_owned(), format_amount(bench_4l_cost(prices)));
    map.insert("bench:6l".to_owned(), format_amount(bench_6l_cost(prices)));
    let recs = all_starts(prices);
    for start in StartLinks::ALL {
        if let Some(rec) = recs.get(&start) {
            let id = start.as_u8().to_string();
            map.insert(
                figure_key(&id, "tainted"),
                format_amount(rec.best.expected_tainted),
            );
            map.insert(
                figure_key(&id, "bench4l"),
                format_amount(rec.best.expected_bench_4l),
            );
            map.insert(
                figure_key(&id, "cost"),
                format_amount(rec.best.expected_chaos),
            );
            map.insert(
                figure_key(&id, "savings"),
                format_signed(rec.savings_vs_bench_6l),
            );
        }
    }
    map
}

const fn start_links_slot(start: StartLinks) -> usize {
    match start {
        StartLinks::Unlinked => 0,
        StartLinks::Two => 1,
        StartLinks::Three => 2,
        StartLinks::Four => 3,
        StartLinks::Five => 4,
    }
}

/// Formatted snapshot of recalculated Corrupted 6-Link headline and table figures
/// used to pulse `.changed-tint` only on values whose displayed text actually changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptedCostSnapshot {
    /// Formatted `Bench 4L` Chaos cost.
    pub bench_4l: String,
    /// Formatted `Bench 6L` Chaos cost.
    pub bench_6l: String,
    /// Per-[`StartLinks`] `(expected_chaos, savings_vs_bench_6l)` formatted strings.
    pub rows: [(String, String); 5],
}

impl CorruptedCostSnapshot {
    /// Captures the formatted display values for `prices` and `recs`.
    pub fn from_recs(prices: TaintedPrices, recs: &[Recommendation]) -> Self {
        let mut rows: [(String, String); 5] =
            std::array::from_fn(|_| (String::new(), String::new()));
        for rec in recs {
            let idx = start_links_slot(rec.start_links);
            rows[idx] = (
                format_amount(rec.best.expected_chaos),
                format_signed(rec.savings_vs_bench_6l),
            );
        }
        Self {
            bench_4l: format_amount(bench_4l_cost(prices)),
            bench_6l: format_amount(bench_6l_cost(prices)),
            rows,
        }
    }
}

/// Per-figure monotonic `.changed-tint` generations (`0` = untouched on mount).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CorruptedCostTintGens {
    /// Tint generation for the `Bench 4L` headline cost.
    pub bench_4l: u64,
    /// Tint generation for the `Bench 6L` headline cost.
    pub bench_6l: u64,
    /// Per-[`StartLinks`] tint generation for `Exp. Cost`.
    pub row_cost: [u64; 5],
    /// Per-[`StartLinks`] tint generation for `Savings vs 6L`.
    pub row_savings: [u64; 5],
}

/// Compares `prev` and `next` snapshots and increments only the generations in `gens`
/// whose formatted display strings changed. Returns `true` if any figure changed.
pub fn diff_corrupted_cost_snapshots(
    prev: &CorruptedCostSnapshot,
    next: &CorruptedCostSnapshot,
    gens: &mut CorruptedCostTintGens,
) -> bool {
    let mut any = false;
    if prev.bench_4l != next.bench_4l {
        gens.bench_4l = gens.bench_4l.wrapping_add(1);
        any = true;
    }
    if prev.bench_6l != next.bench_6l {
        gens.bench_6l = gens.bench_6l.wrapping_add(1);
        any = true;
    }
    for i in 0..5 {
        if prev.rows[i].0 != next.rows[i].0 {
            gens.row_cost[i] = gens.row_cost[i].wrapping_add(1);
            any = true;
        }
        if prev.rows[i].1 != next.rows[i].1 {
            gens.row_savings[i] = gens.row_savings[i].wrapping_add(1);
            any = true;
        }
    }
    any
}

/// Pure local Corrupted 6-Link Markov optimizer (`avarum_core::tainted_fusing`).
#[component]
pub fn CorruptedLinksView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    prefill_prices: Option<TaintedPrices>,
    prefill_seq: u64,
    close_detail_seq: u64,
    on_open_links: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let notif_bus = use_context::<NotificationBus>();
    let saved = use_hook(|| view_mem.get_corrupted().map(std::rc::Rc::new));
    let initial = prefill_prices.unwrap_or(TaintedPrices {
        tainted_fusing: DEFAULT_TAINTED_CHAOS,
        fusing: DEFAULT_FUSING_CHAOS,
        vaal: DEFAULT_VAAL_CHAOS,
    });
    let apply_prefill_on_mount = prefill_prices.is_some()
        && saved
            .as_ref()
            .is_none_or(|s| prefill_seq > s.applied_prefill_seq);
    let use_saved = !apply_prefill_on_mount;
    let init_applied_seq = if apply_prefill_on_mount {
        prefill_seq
    } else {
        saved
            .as_ref()
            .map_or(prefill_seq, |s| s.applied_prefill_seq)
    };

    let mut tainted_input = use_signal(|| {
        if use_saved && let Some(ref s) = saved {
            s.tainted_input.clone()
        } else {
            format_price_input(initial.tainted_fusing)
        }
    });
    let mut fusing_input = use_signal(|| {
        if use_saved && let Some(ref s) = saved {
            s.fusing_input.clone()
        } else {
            format_price_input(initial.fusing)
        }
    });
    let mut vaal_input = use_signal(|| {
        if use_saved && let Some(ref s) = saved {
            s.vaal_input.clone()
        } else {
            format_price_input(initial.vaal)
        }
    });
    let mut from_live_board = use_signal(|| {
        if use_saved && let Some(ref s) = saved {
            s.from_live_board
        } else {
            apply_prefill_on_mount
        }
    });
    let mut selected_start = use_signal(|| {
        saved
            .as_ref()
            .and_then(|s| s.selected_start.as_deref())
            .and_then(decode_start_links)
    });

    let mut last_prefill_seq = use_signal(move || init_applied_seq);
    let mut last_close = use_signal(|| close_detail_seq);
    let mut reloading_prices = use_signal(|| false);
    let mut reload_seq = use_signal(|| 0u64);
    let mut reload_task = use_signal(|| Option::<Task>::None);
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut last_league_seen = use_signal(|| league.clone());

    let mut cancel_price_reload = move || {
        if let Some(prev) = reload_task.write().take() {
            prev.cancel();
        }
        let next_seq = reload_seq.peek().wrapping_add(1);
        reload_seq.set(next_seq);
        reloading_prices.set(false);
    };

    use_drop(move || {
        if let Some(prev) = reload_task.write().take() {
            prev.cancel();
        }
    });

    let mut last_cost_snapshot = use_signal(|| Option::<CorruptedCostSnapshot>::None);
    let mut cost_tint_gens = use_signal(CorruptedCostTintGens::default);
    let mut validation = use_deferred_validation();
    let mut last_valid = use_signal(|| Option::<(TaintedPrices, Vec<Recommendation>)>::None);

    use_effect(use_reactive(&league, move |cur_league| {
        if *last_league_seen.peek() != cur_league {
            last_league_seen.set(cur_league);
            cancel_price_reload();
            diff_tracker.write().clear_active();
            last_cost_snapshot.set(None);
            cost_tint_gens.set(CorruptedCostTintGens::default());
            if *from_live_board.peek() {
                tainted_input.set(format_price_input(DEFAULT_TAINTED_CHAOS));
                fusing_input.set(format_price_input(DEFAULT_FUSING_CHAOS));
                vaal_input.set(format_price_input(DEFAULT_VAAL_CHAOS));
                from_live_board.set(false);
            }
        }
    }));

    let mem_save = view_mem.clone();
    use_effect(move || {
        mem_save.set_corrupted(SavedCorruptedState {
            tainted_input: tainted_input(),
            fusing_input: fusing_input(),
            vaal_input: vaal_input(),
            from_live_board: from_live_board(),
            selected_start: selected_start().map(|s| encode_start_links(s).to_owned()),
            applied_prefill_seq: last_prefill_seq(),
        });
    });

    use_effect(use_reactive(
        &(prefill_prices, prefill_seq),
        move |(prices, seq)| {
            if *last_prefill_seq.peek() != seq {
                last_prefill_seq.set(seq);
                if let Some(p) = prices {
                    cancel_price_reload();
                    diff_tracker.write().clear_active();
                    last_cost_snapshot.set(None);
                    cost_tint_gens.set(CorruptedCostTintGens::default());
                    tainted_input.set(format_price_input(p.tainted_fusing));
                    fusing_input.set(format_price_input(p.fusing));
                    vaal_input.set(format_price_input(p.vaal));
                    from_live_board.set(true);
                }
            }
        },
    ));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_start.set(None);
        }
    }));

    let tainted_raw = tainted_input();
    let fusing_raw = fusing_input();
    let vaal_raw = vaal_input();
    let tainted_res = parse_chaos_price(&tainted_raw, "Tainted Fusing");
    let fusing_res = parse_chaos_price(&fusing_raw, "Orb of Fusing");
    let vaal_res = parse_chaos_price(&vaal_raw, "Vaal Orb");

    let parsed: Result<(TaintedPrices, Vec<Recommendation>), String> = (|| {
        let tainted_fusing = tainted_res.clone()?;
        let fusing = fusing_res.clone()?;
        let vaal = vaal_res.clone()?;
        let prices = TaintedPrices {
            tainted_fusing,
            fusing,
            vaal,
        };
        let map = all_starts(prices);
        let recs: Vec<Recommendation> = StartLinks::ALL
            .into_iter()
            .filter_map(|s| map.get(&s).cloned())
            .collect();
        Ok((prices, recs))
    })();

    let has_any_err = parsed.is_err();
    use_effect(use_reactive(&has_any_err, move |err| {
        if !err {
            validation.clear_pending();
        }
    }));

    if let Ok(ref valid) = parsed
        && last_valid.peek().as_ref() != Some(valid)
    {
        last_valid.set(Some(valid.clone()));
    }
    let effective_results = parsed
        .as_ref()
        .ok()
        .cloned()
        .or_else(|| last_valid.peek().clone());
    let results_stale = parsed.is_err();

    let revealed = validation.is_revealed();
    let tainted_deferrable = is_transient_decimal_draft(&tainted_raw);
    let fusing_deferrable = is_transient_decimal_draft(&fusing_raw);
    let vaal_deferrable = is_transient_decimal_draft(&vaal_raw);
    let tainted_show_err =
        should_show_calc_error(tainted_res.is_err(), tainted_deferrable, revealed);
    let fusing_show_err = should_show_calc_error(fusing_res.is_err(), fusing_deferrable, revealed);
    let vaal_show_err = should_show_calc_error(vaal_res.is_err(), vaal_deferrable, revealed);
    let visible_err = select_visible_calc_error(
        &[
            (
                tainted_res.as_ref().err().map(String::as_str),
                tainted_deferrable,
            ),
            (
                fusing_res.as_ref().err().map(String::as_str),
                fusing_deferrable,
            ),
            (vaal_res.as_ref().err().map(String::as_str), vaal_deferrable),
        ],
        revealed,
    )
    .map(str::to_owned);
    let results_locked = visible_err.is_some();

    let cur_snapshot = parsed
        .as_ref()
        .ok()
        .map(|(prices, recs)| CorruptedCostSnapshot::from_recs(*prices, recs));
    if let Some(ref next_snap) = cur_snapshot {
        let prev_opt = last_cost_snapshot.peek().clone();
        if let Some(ref prev_snap) = prev_opt {
            if prev_snap != next_snap {
                let mut next_gens = *cost_tint_gens.peek();
                if diff_corrupted_cost_snapshots(prev_snap, next_snap, &mut next_gens) {
                    cost_tint_gens.set(next_gens);
                }
                last_cost_snapshot.set(Some(next_snap.clone()));
            }
        } else {
            last_cost_snapshot.set(Some(next_snap.clone()));
        }
    }
    let cur_tints = cost_tint_gens();
    let cur_selected_start = selected_start();
    let mut last_detail_start = use_signal(|| cur_selected_start);
    let mut detail_opened_savings_gen =
        use_signal(|| cur_selected_start.map_or(0, |s| cur_tints.row_savings[start_links_slot(s)]));
    if *last_detail_start.peek() != cur_selected_start {
        last_detail_start.set(cur_selected_start);
        detail_opened_savings_gen
            .set(cur_selected_start.map_or(0, |s| cur_tints.row_savings[start_links_slot(s)]));
    }

    let open_rec = cur_selected_start.and_then(|start| {
        effective_results
            .as_ref()
            .and_then(|(_, recs)| recs.iter().find(|r| r.start_links == start).cloned())
    });
    let present_rec = use_presence_value(open_rec, DEFAULT_EXIT_MS);
    let pane_cls = if present_rec.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let present_err = use_presence_value(visible_err.clone(), DEFAULT_EXIT_MS);

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "{ToolId::CorruptedLinks.label()}"
                    }
                    div { class: "flex flex-wrap items-center gap-2",
                        if game == Game::Poe1 {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| on_open_links.call(()),
                                span { "6-Links" }
                                Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                            }
                        }
                        if game == Game::Poe1
                            && let (Some(api), Some(lg)) = (client.clone(), league.clone())
                        {
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                disabled: reloading_prices(),
                                onclick: move |_| {
                                    if *reloading_prices.peek() {
                                        return;
                                    }
                                    if let Some(prev) = reload_task.write().take() {
                                        prev.cancel();
                                    }
                                    let seq = reload_seq.peek().wrapping_add(1);
                                    reload_seq.set(seq);
                                    let api_c = api.clone();
                                    let lg_c = lg.clone();
                                    let pre_prices = parse_chaos_price(
                                        &tainted_input.peek(),
                                        "Tainted Fusing",
                                    )
                                    .ok()
                                    .and_then(|tf| {
                                        Some(TaintedPrices {
                                            tainted_fusing: tf,
                                            fusing: parse_chaos_price(
                                                &fusing_input.peek(),
                                                "Orb of Fusing",
                                            )
                                            .ok()?,
                                            vaal: parse_chaos_price(
                                                &vaal_input.peek(),
                                                "Vaal Orb",
                                            )
                                            .ok()?,
                                        })
                                    });
                                    reloading_prices.set(true);
                                    let task = spawn(async move {
                                        api_c.invalidate_board(BoardEventKind::Links);
                                        match api_c.links(Game::Poe1, &lg_c).await {
                                            Ok(board) => {
                                                if *reload_seq.peek() != seq {
                                                    return;
                                                }
                                                if let Some(corrupted) = board.corrupted {
                                                    let p = corrupted.prices;
                                                    let display_p = normalize_reloaded_prices(p);
                                                    if let Some(prev_p) = pre_prices {
                                                        let scope = format!("corrupted:{lg_c}");
                                                        let mut tracker = diff_tracker.write();
                                                        tracker.seed_baseline(
                                                            &scope,
                                                            corrupted_figure_snapshot(prev_p),
                                                        );
                                                        tracker.apply_snapshot(
                                                            &scope,
                                                            "corrupted",
                                                            corrupted_figure_snapshot(display_p),
                                                        );
                                                    } else {
                                                        diff_tracker.write().clear_active();
                                                    }
                                                    tainted_input.set(format_price_input(p.tainted_fusing));
                                                    fusing_input.set(format_price_input(p.fusing));
                                                    vaal_input.set(format_price_input(p.vaal));
                                                    from_live_board.set(true);
                                                    notif_bus.emit(ephemeral_info(format!(
                                                        "Loaded {lg_c} currency prices."
                                                    )));
                                                } else {
                                                    notif_bus.emit(system_warning(
                                                        format!(
                                                            "No live currency prices available for {lg_c}."
                                                        ),
                                                        None,
                                                        true,
                                                    ));
                                                }
                                            }
                                            Err(err) => {
                                                tracing::warn!(error = %err, "failed to load corrupted links currency prices");
                                                if *reload_seq.peek() != seq {
                                                    return;
                                                }
                                                notif_bus.emit(system_warning(
                                                    "Could not load currency prices",
                                                    Some(err.user_message()),
                                                    true,
                                                ));
                                            }
                                        }
                                        if *reload_seq.peek() == seq {
                                            reloading_prices.set(false);
                                        }
                                    });
                                    reload_task.set(Some(task));
                                },
                                Glyph { kind: GlyphKind::Refresh, size: 13 }
                                span { if reloading_prices() { "Loading…" } else { "Reload prices" } }
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                cancel_price_reload();
                                validation.clear_pending();
                                diff_tracker.write().clear_active();
                                tainted_input.set(format_price_input(DEFAULT_TAINTED_CHAOS));
                                fusing_input.set(format_price_input(DEFAULT_FUSING_CHAOS));
                                vaal_input.set(format_price_input(DEFAULT_VAAL_CHAOS));
                                from_live_board.set(false);
                            },
                            "Reset defaults"
                        }
                    }
                }

                // Price source status slot below the page heading
                div { class: "flex shrink-0 flex-wrap items-center gap-2",
                    if from_live_board() {
                        span { class: "tag tag-profit",
                            Glyph { kind: GlyphKind::Check, size: 11 }
                            "League prices"
                        }
                    } else {
                        span { class: "tag tag-warn",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            "Default prices"
                        }
                    }
                }

                // Editable currency price plate
                div { class: "panel-card shrink-0 p-4",
                    div { class: "grid grid-cols-1 gap-3 sm:grid-cols-3",
                        div { class: "space-y-1",
                            label { r#for: "tf-tainted", class: "label-sc block",
                                "Tainted Fusing (c)"
                            }
                            input {
                                id: "tf-tainted",
                                r#type: "text",
                                inputmode: "decimal",
                                class: if tainted_show_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: tainted_show_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("tf-error") } else { None },
                                value: "{tainted_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    cancel_price_reload();
                                    validation.note_edit(
                                        parse_chaos_price(&next, "Tainted Fusing").is_err(),
                                    );
                                    diff_tracker.write().clear_active();
                                    tainted_input.set(next);
                                    from_live_board.set(false);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "tf-fusing", class: "label-sc block",
                                "Orb of Fusing (c)"
                            }
                            input {
                                id: "tf-fusing",
                                r#type: "text",
                                inputmode: "decimal",
                                class: if fusing_show_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: fusing_show_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("tf-error") } else { None },
                                value: "{fusing_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    cancel_price_reload();
                                    validation.note_edit(
                                        parse_chaos_price(&next, "Orb of Fusing").is_err(),
                                    );
                                    diff_tracker.write().clear_active();
                                    fusing_input.set(next);
                                    from_live_board.set(false);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "tf-vaal", class: "label-sc block",
                                "Vaal Orb (c)"
                            }
                            input {
                                id: "tf-vaal",
                                r#type: "text",
                                inputmode: "decimal",
                                class: if vaal_show_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: vaal_show_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("tf-error") } else { None },
                                value: "{vaal_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    cancel_price_reload();
                                    validation.note_edit(
                                        parse_chaos_price(&next, "Vaal Orb").is_err(),
                                    );
                                    diff_tracker.write().clear_active();
                                    vaal_input.set(next);
                                    from_live_board.set(false);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                    }
                }

                // Validation banner (smooth drop-fade in and collapse-fade out)
                if let Some((msg, err_phase)) = present_err {
                    div {
                        class: "banner-slot shrink-0",
                        style: "--banner-gap: 1rem;",
                        "data-state": err_phase.data_state(),
                        aria_hidden: if err_phase.is_exiting() { Some("true") } else { None },
                        div { class: "banner-slot-inner",
                            div {
                                id: "tf-error",
                                role: if err_phase.is_exiting() { None } else { Some("alert") },
                                class: "banner-reveal flex items-center gap-2 rounded-sm border border-danger-edge bg-raised px-4 py-3 text-sm text-danger-text",
                                Glyph { kind: GlyphKind::Warn, size: 15 }
                                span { "{msg}" }
                            }
                        }
                    }
                }

                if let Some((prices, recs)) = &effective_results {
                    {
                        let b4 = bench_4l_cost(*prices);
                        let b6 = bench_6l_cost(*prices);
                        let diff_snap = diff_tracker.read();
                        let b4_gen = cur_tints
                            .bench_4l
                            .max(diff_snap.gen_for("corrupted", "bench:4l"));
                        let b6_gen = cur_tints
                            .bench_6l
                            .max(diff_snap.gen_for("corrupted", "bench:6l"));
                        let b4_tint = changed_tint_class(false, b4_gen);
                        let b6_tint = changed_tint_class(false, b6_gen);
                        let results_cls = if results_locked {
                            "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted pointer-events-none transition-opacity duration-fast"
                        } else if results_stale {
                            "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted transition-opacity duration-fast"
                        } else {
                            "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 transition-opacity duration-fast"
                        };
                        rsx! {
                            div {
                                class: "{results_cls}",
                                aria_busy: results_stale.to_string(),
                                aria_disabled: if results_locked { Some("true") } else { None },
                                aria_describedby: if results_locked { Some("tf-error") } else { None },
                                if results_stale {
                                    span { class: "sr-only",
                                        "Showing previous valid results while input is incomplete or invalid."
                                    }
                                }
                            // Bench baseline strip
                            div { class: "flex shrink-0 flex-wrap items-center gap-x-6 gap-y-1.5 rounded-sm border border-line bg-raised px-4 py-2 text-xs",
                                span { class: "text-muted",
                                    "Bench 4L (5 Fus + 5 Vaal): "
                                    strong { class: "nums font-normal text-value {b4_tint}", "{format_amount(b4)} c" }
                                }
                                span { class: "text-muted",
                                    "Bench 6L (1,500 Fus + 1,500 Vaal): "
                                    strong { class: "nums font-normal text-value {b6_tint}", "{format_amount(b6)} c" }
                                }
                            }

                            div { class: "board-card board-enter short-vp-calc-board overflow-x-auto overflow-y-visible flex-none min-[1120px]:overflow-auto min-[1120px]:min-h-0 min-[1120px]:flex-1",
                                table { class: "board",
                                    thead {
                                        tr {
                                            th { scope: "col", aria_sort: "ascending", "Start" }
                                            th { scope: "col",
                                                Tip {
                                                    label: "Optimal Policy".to_owned(),
                                                    detail: "Exact closed-form Markov policy minimizing expected Chaos cost to reach 6-Link.".to_owned(),
                                                }
                                            }
                                            th { scope: "col", class: "text-right board-detail", "Exp. Tainted" }
                                            th { scope: "col", class: "text-right board-detail", "Exp. Bench 4L" }
                                            th { scope: "col", class: "text-right", "Exp. Cost" }
                                            th { scope: "col", class: "text-right", "Savings vs 6L" }
                                        }
                                    }
                                    tbody {
                                        for (row_idx, rec) in recs.iter().cloned().enumerate() {
                                            {
                                                let shown_len = recs.len();
                                                let start = rec.start_links;
                                                let row_id = start.as_u8().to_string();
                                                let slot = start_links_slot(start);
                                                let is_selected = cur_selected_start == Some(start);
                                                let tainted_tint = diff_snap.tint_class("corrupted", &figure_key(&row_id, "tainted"));
                                                let bench4l_tint = diff_snap.tint_class("corrupted", &figure_key(&row_id, "bench4l"));
                                                let cost_gen = cur_tints.row_cost[slot]
                                                    .max(diff_snap.gen_for("corrupted", &figure_key(&row_id, "cost")));
                                                let savings_gen = cur_tints.row_savings[slot]
                                                    .max(diff_snap.gen_for("corrupted", &figure_key(&row_id, "savings")));
                                                rsx! {
                                                    tr {
                                                        id: "corrupt-row-{row_idx}",
                                                        key: "{start.as_u8()}",
                                                        tabindex: if results_locked { None } else { Some("0") },
                                                        aria_current: is_selected.then_some("true"),
                                                        "data-lit": is_selected.to_string(),
                                                        onclick: move |_| {
                                                            if !results_locked {
                                                                selected_start.set(if is_selected { None } else { Some(start) });
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if results_locked {
                                                                return;
                                                            }
                                                            match handle_board_row_keydown(
                                                                &ev,
                                                                row_idx,
                                                                shown_len,
                                                                "corrupt-row",
                                                            ) {
                                                                Some(BoardRowAction::Activate) => {
                                                                    selected_start.set(if is_selected { None } else { Some(start) });
                                                                }
                                                                Some(BoardRowAction::Close) => selected_start.set(None),
                                                                None => {}
                                                            }
                                                        },
                                                        td { class: "row-primary font-medium",
                                                            "{start_links_label(start)}"
                                                        }
                                                        td { class: "text-body",
                                                            "{policy_label(rec.best.policy)}"
                                                        }
                                                        td { class: "text-right board-detail nums text-body",
                                                            span { class: "{tainted_tint}", "{format_amount(rec.best.expected_tainted)} orbs" }
                                                        }
                                                        td { class: "text-right board-detail nums text-body",
                                                            span { class: "{bench4l_tint}", "{format_amount(rec.best.expected_bench_4l)} crafts" }
                                                        }
                                                        td { class: "text-right",
                                                            PriceFigure { value: rec.best.expected_chaos, unit: "c".to_owned(), change_gen: cost_gen }
                                                        }
                                                        td { class: "text-right",
                                                            SignedFigure {
                                                                value: rec.savings_vs_bench_6l,
                                                                unit: "c".to_owned(),
                                                                size: FigureSize::Cell,
                                                                change_gen: savings_gen,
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

            if let Some((rec, pane_phase)) = present_rec {
                {
                    let stats = vec![
                        WindowStat {
                            label: "Optimal".to_owned(),
                            value: policy_label(rec.best.policy).to_owned(),
                        },
                        WindowStat {
                            label: "Expected Cost".to_owned(),
                            value: format!("{} c", format_amount(rec.best.expected_chaos)),
                        },
                        WindowStat {
                            label: "Materials".to_owned(),
                            value: format!(
                                "{} tainted · {}× 4L",
                                format_amount(rec.best.expected_tainted),
                                format_amount(rec.best.expected_bench_4l)
                            ),
                        },
                    ];
                    rsx! {
                        DetailPane {
                            title: format!("From {}", start_links_label(rec.start_links)),
                            swap_key: Some(format!("cl-{:?}", rec.start_links)),
                            phase: Some(pane_phase),
                            stats,
                            onclose: move |()| selected_start.set(None),
                            div {
                                class: if results_stale {
                                    "space-y-4 calc-stale-muted transition-opacity duration-fast"
                                } else {
                                    "space-y-4 transition-opacity duration-fast"
                                },
                                aria_busy: results_stale.to_string(),
                            div { class: "flex flex-wrap items-baseline justify-between gap-3",
                                div { class: "space-y-1",
                                    div { class: "label-sc", "Savings vs Bench 6L" }
                                    {
                                        let slot = start_links_slot(rec.start_links);
                                        let sav_gen = cur_tints.row_savings[slot];
                                        let detail_gen = if sav_gen > detail_opened_savings_gen() {
                                            sav_gen
                                        } else {
                                            0
                                        };
                                        rsx! {
                                            SignedFigure {
                                                value: rec.savings_vs_bench_6l,
                                                unit: "c".to_owned(),
                                                size: FigureSize::Glance,
                                                change_gen: detail_gen,
                                            }
                                        }
                                    }
                                }
                                div { class: "flex gap-4 text-xs text-muted",
                                    span {
                                        "Fusings: "
                                        span { class: "nums text-value", "{format_amount(rec.best.expected_fusings)}" }
                                    }
                                    span {
                                        "Vaal: "
                                        span { class: "nums text-value", "{format_amount(rec.best.expected_vaal)}" }
                                    }
                                }
                            }

                            div { class: "rule-taper" }

                            div { class: "space-y-2",
                                h3 { class: "label-sc", "All Policies" }
                                div { class: "overflow-x-auto",
                                    table { class: "board-static",
                                        thead {
                                            tr {
                                                th { scope: "col", "Policy" }
                                                th { scope: "col", class: "text-right", "Tainted" }
                                                th { scope: "col", class: "text-right", "4L" }
                                                th { scope: "col", class: "text-right", "Cost" }
                                            }
                                        }
                                        tbody {
                                            for (i, strat) in rec.strategies.iter().enumerate() {
                                                tr { key: "{policy_label(strat.policy)}",
                                                    td {
                                                        div { class: "flex items-center gap-1.5",
                                                            span { class: if i == 0 { "font-medium text-value" } else { "text-body" },
                                                                "{policy_label(strat.policy)}"
                                                            }
                                                            if i == 0 {
                                                                span { class: "tag tag-profit",
                                                                    Glyph { kind: GlyphKind::Check, size: 10 }
                                                                    "Optimal"
                                                                }
                                                            }
                                                        }
                                                    }
                                                    td { class: "text-right nums text-xs text-muted",
                                                        "{format_amount(strat.expected_tainted)}"
                                                    }
                                                    td { class: "text-right nums text-xs text-muted",
                                                        "{format_amount(strat.expected_bench_4l)}"
                                                    }
                                                    td { class: "text-right",
                                                        PriceFigure { value: strat.expected_chaos, unit: "c".to_owned() }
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
    fn parses_chaos_prices_and_formats_sub_cent_values() {
        assert_eq!(parse_chaos_price("18.5", "Tainted Fusing"), Ok(18.5));
        assert_eq!(parse_chaos_price("18,5", "Tainted Fusing"), Ok(18.5));
        assert_eq!(parse_chaos_price("0,25", "Orb of Fusing"), Ok(0.25));
        assert_eq!(parse_chaos_price("0", "Vaal Orb"), Ok(0.0));
        assert!(parse_chaos_price("1,000", "Tainted Fusing").is_err());
        assert!(parse_chaos_price("", "Vaal Orb").is_err());
        assert!(parse_chaos_price("-1", "Vaal Orb").is_err());
        assert!(parse_chaos_price("NaN", "Vaal Orb").is_err());

        assert_eq!(format_price_input(0.0), "0");
        assert_eq!(format_price_input(18.0), "18");
        assert_eq!(format_price_input(0.25), "0.25");
        assert_eq!(format_price_input(0.004), "0.004");
        assert_eq!(policy_label(Policy::Reset3), "Bench 4L at ≤ 3L");
        assert_eq!(start_links_label(StartLinks::Unlinked), "Unlinked");
        for start in StartLinks::ALL {
            assert_eq!(decode_start_links(encode_start_links(start)), Some(start));
        }
        assert_eq!(decode_start_links("99"), None);
    }

    #[test]
    fn corrupted_reload_diff_tints_only_changed_figures_and_retriggers_on_consecutive_reloads() {
        let p1 = TaintedPrices {
            tainted_fusing: 18.0,
            fusing: 0.25,
            vaal: 0.5,
        };
        let p2 = TaintedPrices {
            tainted_fusing: 24.0,
            fusing: 0.25,
            vaal: 0.5,
        };
        let p3 = TaintedPrices {
            tainted_fusing: 30.0,
            fusing: 0.30,
            vaal: 0.5,
        };

        let mut tracker = LiveDiffTracker::new();
        let scope = "corrupted:Mirage";

        // Reload 1: tainted_fusing moves; bench 4L/6L stay unchanged while start-4 cost changes.
        tracker.seed_baseline(scope, corrupted_figure_snapshot(p1));
        assert!(tracker.apply_snapshot(scope, "corrupted", corrupted_figure_snapshot(p2)) > 0);
        assert_eq!(tracker.gen_for("corrupted", "bench:4l"), 0);
        assert_eq!(tracker.gen_for("corrupted", "bench:6l"), 0);
        assert_eq!(tracker.gen_for("corrupted", &figure_key("4", "cost")), 1);

        // Consecutive reload 2: fusing also moves -> bench 4L/6L tint at gen 1, start-4 cost bumps to gen 2.
        tracker.seed_baseline(scope, corrupted_figure_snapshot(p2));
        assert!(tracker.apply_snapshot(scope, "corrupted", corrupted_figure_snapshot(p3)) > 0);
        assert_eq!(tracker.gen_for("corrupted", "bench:4l"), 1);
        assert_eq!(tracker.gen_for("corrupted", &figure_key("4", "cost")), 2);

        // Manual input edit clears active tints immediately.
        tracker.clear_active();
        assert_eq!(tracker.gen_for("corrupted", &figure_key("4", "cost")), 0);

        // Server prices with extra decimal precision that round identically to displayed
        // inputs must produce zero false tints on reload.
        let unrounded_same = TaintedPrices {
            tainted_fusing: 18.004,
            fusing: 0.254,
            vaal: 0.504,
        };
        let normalized = normalize_reloaded_prices(unrounded_same);
        tracker.seed_baseline(scope, corrupted_figure_snapshot(p1));
        assert_eq!(
            tracker.apply_snapshot(scope, "corrupted", corrupted_figure_snapshot(normalized)),
            0
        );
        assert_eq!(tracker.gen_for("corrupted", "bench:6l"), 0);
        assert_eq!(tracker.gen_for("corrupted", &figure_key("4", "cost")), 0);
    }

    #[test]
    fn diff_corrupted_cost_snapshots_bumps_only_changed_displayed_figures() {
        let base_prices = TaintedPrices {
            tainted_fusing: 18.0,
            fusing: 0.25,
            vaal: 0.5,
        };
        let recs_for = |p: TaintedPrices| -> Vec<Recommendation> {
            let map = all_starts(p);
            StartLinks::ALL
                .into_iter()
                .filter_map(|s| map.get(&s).cloned())
                .collect()
        };
        let snap_a = CorruptedCostSnapshot::from_recs(base_prices, &recs_for(base_prices));
        let mut gens = CorruptedCostTintGens::default();

        // Identical snapshot produces zero tint bumps.
        assert!(!diff_corrupted_cost_snapshots(&snap_a, &snap_a, &mut gens));
        assert_eq!(gens, CorruptedCostTintGens::default());

        // Changing Tainted Fusing bumps row costs/savings while leaving Bench 4L/6L untouched.
        let tainted_prices = TaintedPrices {
            tainted_fusing: 32.0,
            ..base_prices
        };
        let snap_b = CorruptedCostSnapshot::from_recs(tainted_prices, &recs_for(tainted_prices));
        assert!(diff_corrupted_cost_snapshots(&snap_a, &snap_b, &mut gens));
        assert_eq!(gens.bench_4l, 0);
        assert_eq!(gens.bench_6l, 0);
        assert!(gens.row_cost.iter().any(|&g| g > 0));
        assert!(gens.row_savings.iter().any(|&g| g > 0));

        // Changing Vaal Orb bumps Bench 4L and Bench 6L as well.
        let vaal_prices = TaintedPrices {
            vaal: 2.0,
            ..tainted_prices
        };
        let snap_c = CorruptedCostSnapshot::from_recs(vaal_prices, &recs_for(vaal_prices));
        assert!(diff_corrupted_cost_snapshots(&snap_b, &snap_c, &mut gens));
        assert_eq!(gens.bench_4l, 1);
        assert_eq!(gens.bench_6l, 1);
    }
}

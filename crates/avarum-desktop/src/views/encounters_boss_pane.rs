//! Boss EV detail pane: entry cost override, losing-streak variance horizon,
//! fast 1-click run logger, separate Priors vs. Logged drop table, and recent
//! logged runs with 1-click Undo.

use avarum_core::Game;
use avarum_core::encounters::{
    BossDropRow, BossEncounterRow, CreateDropSubmissionRequest, DropPromptMode, DropRateMode,
    DropSubmissionItem, DropSubmissionRecord, effective_drop_rate, losing_streak_probability,
};
use avarum_core::price_check::PriceIndexLookup;
use chrono::{DateTime, Utc};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::boss_tracker::format_run_duration;
use crate::format::format_int;
use crate::notifications::ui::format_relative_age;
use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::{format_dual_price_parts, scale_signed_dual_price};
use crate::ui::primitives::{
    DetailPane, FieldErrorBanner, FigureSize, ItemArtTile, ItemArtWell, ItemIcon, PresencePhase,
    SignedFigure, WindowStat,
};
use crate::views::encounters::{
    effective_boss_rate_mode, format_loss_prob_parts, parse_entry_cost_input,
};

const HORIZON_OPTIONS: [u32; 4] = [10, 25, 50, 100];
const MAX_RECENT_RUN_THUMBS: usize = 3;

fn format_cost_input_val(val: Option<f64>) -> String {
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

fn format_rate_pct(rate: f64) -> String {
    if !rate.is_finite() || rate < 0.0 {
        return "—".to_owned();
    }
    let pct = rate * 100.0;
    if pct >= 10.0 {
        format!("{pct:.0}%")
    } else if pct >= 1.0 {
        format!("{pct:.1}%")
    } else if pct > 0.0 {
        format!("{pct:.2}%")
    } else {
        "0%".to_owned()
    }
}

fn can_use_boss_submissions(client: Option<&ApiClient>, league: Option<&str>) -> bool {
    client.is_some_and(ApiClient::is_authenticated) && league.is_some()
}

fn boss_net_run_label(authenticated: bool, mode: DropRateMode) -> String {
    if authenticated {
        format!("Net / Run ({})", mode.label())
    } else {
        "Net / Run".to_owned()
    }
}

const fn boss_prior_col_label(authenticated: bool) -> &'static str {
    if authenticated { "Prior" } else { "Rate" }
}

/// Resolves a boss drop's cached `icon_file`, checking the direct row field,
/// matching encounter drops (used by Recent Runs), and finally the cached
/// league [`PriceIndexLookup`].
fn resolve_boss_drop_icon_file<'a>(
    direct: Option<&'a str>,
    item_name: &str,
    drops: &'a [BossDropRow],
    price_index: Option<&'a PriceIndexLookup>,
) -> Option<&'a str> {
    direct
        .filter(|s| !s.is_empty())
        .or_else(|| {
            drops
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(item_name))
                .and_then(|d| d.icon_file.as_deref().filter(|s| !s.is_empty()))
        })
        .or_else(|| price_index.and_then(|idx| idx.lookup_icon_by_name(item_name)))
}

/// Right-hand detail pane for a selected [`BossEncounterRow`].
#[allow(clippy::too_many_lines)]
#[component]
pub fn BossDetailPane(
    row: BossEncounterRow,
    phase: PresencePhase,
    game: Game,
    league: Option<String>,
    client: Option<ApiClient>,
    base_unit: String,
    divine_rate: Option<f64>,
    rate_mode: DropRateMode,
    board_rev: u64,
    on_navigate: EventHandler<MarketNavTarget>,
    on_submission_changed: EventHandler<()>,
    on_close: EventHandler<()>,
) -> Element {
    let mut horizon = use_signal(|| 25_u32);
    let mut selected_drops = use_signal(Vec::<String>::new);
    let mut submitting = use_signal(|| false);
    let mut submit_err = use_signal(|| Option::<String>::None);
    let sessions_ctx = try_use_context::<crate::sessions::SessionsHandle>();
    let cached_price_index = sessions_ctx.and_then(|s| {
        let cur = s.price_index.read().clone()?;
        let r = cur.response();
        (r.game == game && league.as_deref() == Some(r.league.as_str())).then_some(cur)
    });
    let price_index_ref = cached_price_index
        .as_ref()
        .map(crate::sessions::CachedPriceIndex::lookup);

    let mut cost_override_input = use_signal(|| format_cost_input_val(row.entry_cost));
    let mut cost_user_edited = use_signal(|| false);
    let pane_scope = (game, league.clone(), row.id.clone());
    let mut last_pane_scope = use_signal(|| pane_scope.clone());
    let mut pane_gen = use_signal(|| 0_u64);
    let mut submit_req_seq = use_signal(|| 0_u64);

    let mut recent_runs = use_signal(Vec::<DropSubmissionRecord>::new);
    let mut runs_loading = use_signal(|| false);
    let mut runs_rev = use_signal(|| 0_u64);
    let mut runs_inflight = use_signal(|| Option::<Task>::None);

    if *last_pane_scope.peek() != pane_scope {
        last_pane_scope.set(pane_scope);
        let next_gen = pane_gen.peek().wrapping_add(1);
        pane_gen.set(next_gen);
        selected_drops.set(Vec::new());
        recent_runs.set(Vec::new());
        submitting.set(false);
        submit_err.set(None);
        cost_user_edited.set(false);
        cost_override_input.set(format_cost_input_val(row.entry_cost));
    } else if !*cost_user_edited.peek() {
        let desired = format_cost_input_val(row.entry_cost);
        if *cost_override_input.peek() != desired {
            cost_override_input.set(desired);
        }
    }

    // Load recent logged runs for this boss whenever selection, scope, or board_rev updates.
    let client_for_runs = client.clone();
    let league_for_runs = league.clone();
    let enc_id_for_runs = row.id.clone();
    use_effect(use_reactive(
        &(
            client_for_runs,
            game,
            league_for_runs,
            enc_id_for_runs,
            board_rev,
            runs_rev(),
        ),
        move |(cur_client, cur_game, cur_league, enc_id, _brev, _rrev)| {
            if let Some(prev) = runs_inflight.write().take() {
                prev.cancel();
            }
            let (Some(api), Some(league_name)) =
                (cur_client.filter(ApiClient::is_authenticated), cur_league)
            else {
                recent_runs.set(Vec::new());
                runs_loading.set(false);
                return;
            };
            runs_loading.set(true);
            let task = spawn(async move {
                match api
                    .list_drop_submissions(cur_game, &league_name, Some(&enc_id), Some(15))
                    .await
                {
                    Ok(resp) => {
                        recent_runs.set(resp.submissions);
                        runs_loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load recent boss submissions");
                        runs_loading.set(false);
                    }
                }
            });
            runs_inflight.set(Some(task));
        },
    ));

    let is_authenticated = client.as_ref().is_some_and(ApiClient::is_authenticated);
    let effective_rate_mode = effective_boss_rate_mode(is_authenticated, rate_mode);

    let cost_parsed = parse_entry_cost_input(&cost_override_input(), "Entry");
    let effective_entry_cost = if cost_user_edited() {
        cost_parsed.as_ref().copied().ok()
    } else {
        row.entry_cost
    };
    let active_metrics = if cost_user_edited() {
        effective_entry_cost.and_then(|c| row.recompute_metrics(effective_rate_mode, c))
    } else {
        row.metrics_for(effective_rate_mode)
    };

    let priced_inputs = row.priced_drop_inputs(effective_rate_mode);
    let cur_horizon = horizon();
    let horizon_loss_prob = effective_entry_cost
        .filter(|_| active_metrics.is_some())
        .map(|c| losing_streak_probability(c, row.prompt_mode, &priced_inputs, cur_horizon));

    let entry_stat = effective_entry_cost.map_or_else(
        || "—".to_owned(),
        |c| {
            let (n, u, _) = format_dual_price_parts(c, &base_unit, divine_rate);
            format!("{n} {u}")
        },
    );
    let gross_stat = active_metrics.map_or_else(
        || "—".to_owned(),
        |m| {
            let (n, u, _) = format_dual_price_parts(m.gross_ev, &base_unit, divine_rate);
            format!("{n} {u}")
        },
    );
    let std_stat = active_metrics.map_or_else(
        || "—".to_owned(),
        |m| {
            let (n, u, _) = format_dual_price_parts(m.std_dev, &base_unit, divine_rate);
            format!("{n} {u}")
        },
    );
    let mut stats = vec![
        WindowStat {
            label: "Entry".to_owned(),
            value: entry_stat,
        },
        WindowStat {
            label: "Gross EV".to_owned(),
            value: gross_stat,
        },
        WindowStat {
            label: "σ / Run".to_owned(),
            value: std_stat,
        },
    ];
    if is_authenticated {
        stats.push(WindowStat {
            label: "Logged".to_owned(),
            value: format_int(row.logged_runs),
        });
    }

    let is_single = row.prompt_mode == DropPromptMode::SinglePick;
    let exiting = phase.is_exiting();
    let can_submit =
        !exiting && can_use_boss_submissions(client.as_ref(), league.as_deref()) && !submitting();

    let cost_override_res = cost_parsed.clone();
    let submit_drops = {
        let client_sub = client.clone();
        let league_sub = league.clone();
        let enc_sub = row.id.clone();
        move |drop_names: Vec<String>| {
            if exiting || *submitting.peek() {
                return;
            }
            let (Some(api), Some(league_name)) = (
                client_sub.clone().filter(ApiClient::is_authenticated),
                league_sub.clone(),
            ) else {
                submit_err.set(Some(
                    "Boss run logging is unavailable on public connections.".to_owned(),
                ));
                return;
            };
            let entry_cost_override = if *cost_user_edited.peek() {
                match &cost_override_res {
                    Ok(v) => Some(*v),
                    Err(msg) => {
                        submit_err.set(Some(msg.clone()));
                        return;
                    }
                }
            } else {
                None
            };
            let expected_gen = *pane_gen.peek();
            let req_seq = submit_req_seq.peek().wrapping_add(1);
            submit_req_seq.set(req_seq);
            submitting.set(true);
            submit_err.set(None);
            let req = CreateDropSubmissionRequest {
                encounter_id: enc_sub.clone(),
                drops: drop_names
                    .into_iter()
                    .map(|item_name| DropSubmissionItem {
                        item_name,
                        quantity: 1,
                    })
                    .collect(),
                instance_key: None,
                area_level: None,
                duration_secs: None,
                entry_cost_override,
                notes: None,
            };
            spawn(async move {
                match api.create_drop_submission(game, &league_name, &req).await {
                    Ok(_) => {
                        if *pane_gen.peek() == expected_gen && *submit_req_seq.peek() == req_seq {
                            selected_drops.set(Vec::new());
                            submitting.set(false);
                            let next_rev = runs_rev.peek().wrapping_add(1);
                            runs_rev.set(next_rev);
                        }
                        on_submission_changed.call(());
                    }
                    Err(err) => {
                        if *pane_gen.peek() == expected_gen && *submit_req_seq.peek() == req_seq {
                            submitting.set(false);
                            submit_err.set(Some(err.user_message()));
                        }
                    }
                }
            });
        }
    };

    let now = Utc::now();
    let sel_count = selected_drops.read().len();

    rsx! {
        DetailPane {
            title: row.name.clone(),
            swap_key: Some(row.id.clone()),
            phase: Some(phase),
            stats,
            onclose: move |()| on_close.call(()),
            div { class: "space-y-4",
                // Net EV + Variance horizon card
                div { class: "well space-y-2.5 p-3",
                    div { class: "flex items-baseline justify-between gap-2",
                        span { class: "label-sc", "{boss_net_run_label(is_authenticated, effective_rate_mode)}" }
                        if let Some(m) = active_metrics {
                            {
                                let (val, unit) = scale_signed_dual_price(
                                    m.net_profit,
                                    &base_unit,
                                    divine_rate,
                                );
                                rsx! {
                                    SignedFigure {
                                        value: val,
                                        unit,
                                        size: FigureSize::Glance,
                                        muted: row.thin,
                                    }
                                }
                            }
                        } else {
                            span { class: "nums text-sm text-faint",
                                if effective_rate_mode == DropRateMode::Logged && row.logged_runs == 0 {
                                    "No runs logged"
                                } else {
                                    "—"
                                }
                            }
                        }
                    }

                    div { class: "flex flex-wrap items-center justify-between gap-2 border-t border-line pt-2.5",
                        span { class: "label-sc", "Loss Risk" }
                        div { class: "seg", role: "group", aria_label: "Run count horizon",
                            for n in HORIZON_OPTIONS {
                                button {
                                    key: "{n}",
                                    r#type: "button",
                                    class: "seg-btn nums px-2 text-xs",
                                    aria_pressed: (cur_horizon == n).to_string(),
                                    onclick: move |_| horizon.set(n),
                                    "{n}r"
                                }
                            }
                        }
                    }

                    div { class: "grid grid-cols-2 gap-2 text-xs",
                        div { class: "flex items-center justify-between gap-2",
                            span { class: "text-muted", "P(Loss in {cur_horizon}r)" }
                            if let Some(p) = horizon_loss_prob {
                                {
                                    let (lbl, cls, warn) = format_loss_prob_parts(p);
                                    rsx! {
                                        span { class: "nums inline-flex items-center gap-1 font-medium {cls}",
                                            if warn {
                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                            }
                                            "{lbl}"
                                        }
                                    }
                                }
                            } else {
                                span { class: "nums text-faint", "—" }
                            }
                        }
                        div { class: "flex items-center justify-between gap-2",
                            span { class: "text-muted", "Break-Even" }
                            if let Some(runs) = active_metrics.and_then(|m| m.breakeven_runs) {
                                span { class: "nums font-medium text-value", "{runs} runs" }
                            } else if active_metrics.is_some() {
                                span { class: "nums font-medium text-loss", "Neg EV" }
                            } else {
                                span { class: "nums text-faint", "—" }
                            }
                        }
                    }
                }

                // Entry items + custom entry cost override
                div { class: "space-y-2",
                    div { class: "flex flex-wrap items-center justify-between gap-2",
                        span { class: "label-sc", "Entry Cost" }
                        div { class: "flex items-center gap-1.5",
                            input {
                                id: "boss-entry-override",
                                r#type: "text",
                                inputmode: "decimal",
                                aria_label: "Custom entry cost",
                                class: if cost_parsed.is_err() {
                                    "field field-error nums h-7 w-24 text-right text-xs"
                                } else {
                                    "field nums h-7 w-24 text-right text-xs"
                                },
                                value: "{cost_override_input}",
                                oninput: move |ev| {
                                    cost_user_edited.set(true);
                                    cost_override_input.set(ev.value());
                                },
                            }
                            span { class: "nums text-xs text-muted", "{base_unit}" }
                            if cost_user_edited() {
                                {
                                    let reset_val = format_cost_input_val(row.entry_cost);
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "inline-action-btn",
                                            onclick: move |_| {
                                                cost_user_edited.set(false);
                                                cost_override_input.set(reset_val.clone());
                                            },
                                            "Reset"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    FieldErrorBanner {
                        id: Some("boss-entry-override-err".to_owned()),
                        error: cost_parsed.as_ref().err().cloned(),
                    }
                    div { class: "flex flex-wrap gap-1.5",
                        for ing in &row.entry_items {
                            {
                                let icon = ing
                                    .icon_file
                                    .as_deref()
                                    .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                let price_str = ing.total_cost.map(|tc| {
                                    let (n, u, _) = format_dual_price_parts(tc, &base_unit, divine_rate);
                                    format!("{n} {u}")
                                });
                                let mid = ing.market_id;
                                rsx! {
                                    button {
                                        key: "{ing.name}",
                                        r#type: "button",
                                        disabled: mid.is_none(),
                                        class: "inline-flex items-center gap-1.5 rounded-sm border border-line bg-sunken px-2 py-1 text-xs text-body enabled:cursor-pointer enabled:hover:border-line-strong enabled:hover:bg-hover",
                                        onclick: move |_| {
                                            if let Some(id) = mid {
                                                on_navigate.call(MarketNavTarget {
                                                    tool: ToolId::Exchange,
                                                    market_id: Some(id),
                                                });
                                            }
                                        },
                                        if let Some(src) = icon {
                                            ItemIcon { src, size: 16, lazy: true }
                                        }
                                        span { class: "nums text-muted", "{ing.qty}×" }
                                        span { class: "text-value", "{ing.name}" }
                                        if let Some(p) = price_str {
                                            span { class: "nums text-muted", "{p}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Fast 1-click run logger (authenticated server writes only)
                if is_authenticated {
                    div { class: "well space-y-2 p-3",
                    div { class: "flex items-center justify-between gap-2",
                        span { class: "label-sc", "Log Run" }
                        span { class: "nums text-xs text-faint",
                            if is_single { "1-click" } else { "Multi-select" }
                        }
                    }

                    FieldErrorBanner {
                        id: Some("boss-log-err".to_owned()),
                        error: submit_err(),
                    }

                    div { class: "grid grid-cols-2 gap-1.5",
                        for drop in &row.drops {
                            {
                                let name = drop.name.clone();
                                let icon = resolve_boss_drop_icon_file(
                                    drop.icon_file.as_deref(),
                                    &name,
                                    &row.drops,
                                    price_index_ref,
                                )
                                .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                let price_hint = drop.unit_value.map(|v| {
                                    let (n, u, _) = format_dual_price_parts(v, &base_unit, divine_rate);
                                    format!("{n}{u}")
                                });
                                let is_sel = !is_single
                                    && selected_drops
                                        .read()
                                        .iter()
                                        .any(|s| s.eq_ignore_ascii_case(&name));
                                let mut submit_one = submit_drops.clone();
                                let click_name = name.clone();
                                rsx! {
                                    ItemArtTile {
                                        key: "{name}",
                                        name: name.clone(),
                                        price_label: price_hint,
                                        icon_src: icon,
                                        art_size: 40,
                                        selected: is_sel,
                                        multi_select: !is_single,
                                        disabled: !can_submit,
                                        onclick: move |()| {
                                            if is_single {
                                                submit_one(vec![click_name.clone()]);
                                            } else {
                                                let mut cur = selected_drops.write();
                                                if let Some(pos) = cur
                                                    .iter()
                                                    .position(|s| s.eq_ignore_ascii_case(&click_name))
                                                {
                                                    cur.remove(pos);
                                                } else {
                                                    cur.push(click_name.clone());
                                                }
                                            }
                                        },
                                    }
                                }
                            }
                        }
                    }

                    div { class: "flex items-center justify-between gap-2 pt-0.5",
                        if !is_single {
                            {
                                let mut submit_multi = submit_drops.clone();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        disabled: !can_submit,
                                        class: "btn-bronze btn-sm",
                                        onclick: move |_| {
                                            let chosen = selected_drops.peek().clone();
                                            submit_multi(chosen);
                                        },
                                        if sel_count > 0 {
                                            "Log Run ({sel_count})"
                                        } else {
                                            "Log Nothing"
                                        }
                                    }
                                }
                            }
                        } else {
                            {
                                let mut submit_empty = submit_drops.clone();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        disabled: !can_submit,
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| submit_empty(Vec::new()),
                                        "Log Nothing"
                                    }
                                }
                            }
                        }
                        if !is_single && sel_count > 0 {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| selected_drops.set(Vec::new()),
                                "Clear"
                            }
                        }
                    }
                    }
                }

                // Drop table (Priors vs. Logged kept strictly separate)
                div { class: "space-y-1.5",
                    span { class: "label-sc block", "Drop Table" }
                    div { class: "well overflow-hidden",
                        table { class: "w-full border-collapse text-left text-xs",
                            thead {
                                tr { class: "border-b border-line bg-raised text-label",
                                    th { class: "px-2.5 py-1.5 font-medium", "Drop" }
                                    th { class: "px-2 py-1.5 text-right font-medium", "Floor" }
                                    th { class: "px-2 py-1.5 text-right font-medium", "{boss_prior_col_label(is_authenticated)}" }
                                    if is_authenticated {
                                        th { class: "px-2 py-1.5 text-right font-medium", "Logged" }
                                    }
                                    th { class: "px-2.5 py-1.5 text-right font-medium", "EV" }
                                }
                            }
                            tbody { class: "divide-y divide-hairline-row",
                                for drop in &row.drops {
                                    {
                                        let icon = resolve_boss_drop_icon_file(
                                            drop.icon_file.as_deref(),
                                            &drop.name,
                                            &row.drops,
                                            price_index_ref,
                                        )
                                        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                        let floor_lbl = drop.unit_value.map_or_else(
                                            || "—".to_owned(),
                                            |v| {
                                                let (n, u, _) = format_dual_price_parts(v, &base_unit, divine_rate);
                                                format!("{n} {u}")
                                            },
                                        );
                                        let eff_rate = effective_drop_rate(
                                            effective_rate_mode,
                                            drop.prior_rate,
                                            row.logged_runs,
                                            drop.logged_qty,
                                        );
                                        let ev_lbl = match (drop.unit_value, eff_rate) {
                                            (Some(v), Some(r)) if r > 0.0 => {
                                                let (n, u, _) = format_dual_price_parts(v * r, &base_unit, divine_rate);
                                                format!("{n} {u}")
                                            }
                                            _ => "—".to_owned(),
                                        };
                                        let logged_cell = if row.logged_runs > 0 {
                                            format!(
                                                "{} ({}/{})",
                                                drop.logged_rate
                                                    .map_or_else(|| "0%".to_owned(), format_rate_pct),
                                                drop.logged_hits,
                                                row.logged_runs,
                                            )
                                        } else {
                                            "—".to_owned()
                                        };
                                        rsx! {
                                            tr { key: "{drop.name}", class: "h-10",
                                                td { class: "max-w-[164px] px-2.5 py-1.5",
                                                    div { class: "flex items-center gap-2",
                                                        ItemArtWell {
                                                            src: icon,
                                                            size: 28,
                                                            unique: true,
                                                            lazy: true,
                                                        }
                                                        span { class: "truncate text-value", title: "{drop.name}", "{drop.name}" }
                                                    }
                                                }
                                                td { class: "nums px-2 py-1 text-right text-body whitespace-nowrap", "{floor_lbl}" }
                                                td { class: "nums px-2 py-1 text-right text-muted whitespace-nowrap", "{format_rate_pct(drop.prior_rate)}" }
                                                if is_authenticated {
                                                    td { class: "nums px-2 py-1 text-right text-muted whitespace-nowrap", "{logged_cell}" }
                                                }
                                                td { class: "nums px-2.5 py-1 text-right font-medium text-value whitespace-nowrap", "{ev_lbl}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Recent logged runs with 1-click Undo (authenticated server reads/writes only)
                if is_authenticated {
                    div { class: "space-y-1.5",
                    div { class: "flex items-center justify-between gap-2",
                        span { class: "label-sc", "Recent Runs" }
                        if runs_loading() {
                            span { class: "text-xs text-faint", "Loading…" }
                        }
                    }
                    if recent_runs().is_empty() {
                        div { class: "well px-3 py-3 text-center text-xs text-muted",
                            "No runs logged for this encounter yet."
                        }
                    } else {
                        div { class: "well divide-y divide-hairline-row overflow-hidden",
                            for rec in recent_runs() {
                                {
                                    let rec_id = rec.id;
                                    let drops_lbl = if rec.drops.is_empty() {
                                        "Nothing".to_owned()
                                    } else {
                                        rec.drops
                                            .iter()
                                            .map(|d| {
                                                if d.quantity > 1 {
                                                    format!("{}× {}", d.quantity, d.item_name)
                                                } else {
                                                    d.item_name.clone()
                                                }
                                            })
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    };
                                    let age = DateTime::from_timestamp(rec.submitted_at, 0)
                                        .map_or_else(|| "—".to_owned(), |dt| format_relative_age(dt, now));
                                    let mut run_meta = vec![age];
                                    if let Some(lvl) = rec.area_level {
                                        run_meta.push(format!("L{lvl}"));
                                    }
                                    if let Some(d) = rec.duration_secs.map(format_run_duration) {
                                        run_meta.push(d);
                                    }
                                    let run_meta_lbl = run_meta.join(" · ");
                                    let run_thumbs: Vec<(String, Option<String>, Option<String>)> = rec
                                        .drops
                                        .iter()
                                        .map(|d| {
                                            let src = resolve_boss_drop_icon_file(
                                                None,
                                                &d.item_name,
                                                &row.drops,
                                                price_index_ref,
                                            )
                                            .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                            let badge = (d.quantity > 1)
                                                .then(|| format!("×{}", d.quantity));
                                            (d.item_name.clone(), src, badge)
                                        })
                                        .collect();
                                    let overflow_thumbs =
                                        run_thumbs.len().saturating_sub(MAX_RECENT_RUN_THUMBS);
                                    let visible_thumbs: Vec<(String, Option<String>, Option<String>)> =
                                        run_thumbs
                                            .into_iter()
                                            .take(MAX_RECENT_RUN_THUMBS)
                                            .collect();
                                    let has_drops = !rec.drops.is_empty();
                                    let client_undo = client.clone();
                                    let league_undo = league.clone();
                                    rsx! {
                                        div {
                                            key: "{rec_id}",
                                            class: "flex items-center justify-between gap-2.5 px-3 py-2 text-xs",
                                            div { class: "flex min-w-0 flex-1 items-center gap-2.5",
                                                if has_drops {
                                                    div { class: "flex shrink-0 items-center gap-1",
                                                        for (idx, (item_name, thumb_src, qty_badge)) in visible_thumbs.into_iter().enumerate() {
                                                            ItemArtWell {
                                                                key: "{rec_id}-{idx}-{item_name}",
                                                                src: thumb_src,
                                                                size: 26,
                                                                unique: true,
                                                                lazy: true,
                                                                badge: qty_badge,
                                                            }
                                                        }
                                                        if overflow_thumbs > 0 {
                                                            span {
                                                                class: "nums flex h-[26px] min-w-[26px] shrink-0 items-center justify-center rounded-well border border-line bg-sunken px-1 text-xs font-medium text-muted",
                                                                title: "{overflow_thumbs} more drops",
                                                                "+{overflow_thumbs}"
                                                            }
                                                        }
                                                    }
                                                } else {
                                                    span {
                                                        class: "flex h-[26px] w-[26px] shrink-0 items-center justify-center rounded-well border border-line bg-sunken text-xs text-faint",
                                                        aria_hidden: "true",
                                                        "—"
                                                    }
                                                }
                                                div { class: "min-w-0 flex-1",
                                                    div {
                                                        class: if has_drops {
                                                            "truncate font-medium text-value"
                                                        } else {
                                                            "truncate font-medium text-faint"
                                                        },
                                                        "{drops_lbl}"
                                                    }
                                                    div { class: "nums text-xs text-faint", "{run_meta_lbl}" }
                                                }
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm shrink-0",
                                                disabled: exiting || submitting(),
                                                onclick: move |_| {
                                                    if exiting || *submitting.peek() {
                                                        return;
                                                    }
                                                    let (Some(api), Some(lg)) = (
                                                        client_undo.clone().filter(ApiClient::is_authenticated),
                                                        league_undo.clone(),
                                                    ) else {
                                                        return;
                                                    };
                                                    let expected_gen = *pane_gen.peek();
                                                    let req_seq = submit_req_seq.peek().wrapping_add(1);
                                                    submit_req_seq.set(req_seq);
                                                    submitting.set(true);
                                                    spawn(async move {
                                                        match api.retract_drop_submission(game, &lg, rec_id, Some("undo")).await {
                                                            Ok(()) => {
                                                                if *pane_gen.peek() == expected_gen
                                                                    && *submit_req_seq.peek() == req_seq
                                                                {
                                                                    submitting.set(false);
                                                                    let next_rev = runs_rev.peek().wrapping_add(1);
                                                                    runs_rev.set(next_rev);
                                                                }
                                                                on_submission_changed.call(());
                                                            }
                                                            Err(err) => {
                                                                if *pane_gen.peek() == expected_gen
                                                                    && *submit_req_seq.peek() == req_seq
                                                                {
                                                                    submitting.set(false);
                                                                    submit_err.set(Some(err.user_message()));
                                                                }
                                                            }
                                                        }
                                                    });
                                                },
                                                "Undo"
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
    use super::{
        boss_net_run_label, boss_prior_col_label, can_use_boss_submissions,
        resolve_boss_drop_icon_file,
    };
    use crate::api::ApiClient;
    use avarum_core::Game;
    use avarum_core::encounters::{BossDropRow, DropRateMode};
    use avarum_core::price_check::{
        PriceIndexEntry, PriceIndexLookup, PriceIndexResponse, unique_base_lookup_key,
    };

    #[test]
    fn boss_submissions_stay_disabled_for_public_client() {
        let public_client = ApiClient::for_test("http://127.0.0.1:4000").unwrap();

        assert!(!can_use_boss_submissions(None, Some("Keepers")));
        assert!(!can_use_boss_submissions(
            Some(&public_client),
            Some("Keepers")
        ));
        assert!(!can_use_boss_submissions(Some(&public_client), None));
    }

    #[test]
    fn boss_pane_labels_omit_logged_mode_details_when_unauthenticated() {
        assert_eq!(boss_net_run_label(false, DropRateMode::Priors), "Net / Run");
        assert_eq!(
            boss_net_run_label(true, DropRateMode::Blended),
            "Net / Run (Blended)"
        );
        assert_eq!(
            boss_net_run_label(true, DropRateMode::Logged),
            "Net / Run (Logged)"
        );
        assert_eq!(boss_prior_col_label(false), "Rate");
        assert_eq!(boss_prior_col_label(true), "Prior");
    }

    #[test]
    fn boss_drop_icon_resolution_prefers_direct_then_encounter_drops_then_price_index() {
        let drops = vec![BossDropRow {
            name: "Nimis".to_owned(),
            icon_file: Some("nimis_direct.png".to_owned()),
            unit_value: Some(7200.0),
            listings: Some(40),
            prior_rate: 0.02,
            logged_hits: 0,
            logged_qty: 0,
            logged_rate: None,
            blended_rate: 0.02,
            from_exchange: false,
            market_id: None,
            thin: false,
        }];
        let idx = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Keepers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![PriceIndexEntry {
                lookup_key: unique_base_lookup_key("Ashes of the Stars", "Onyx Amulet", 0, false),
                display_name: "Ashes of the Stars".to_owned(),
                base_type: Some("Onyx Amulet".to_owned()),
                variant: None,
                category: "UniqueAccessory".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: Some("ashes_index.png".to_owned()),
                base_value: Some(2100.0),
                divine_value: Some(14.0),
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(120),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            }],
        });

        assert_eq!(
            resolve_boss_drop_icon_file(Some("explicit.png"), "Nimis", &drops, Some(&idx)),
            Some("explicit.png")
        );
        assert_eq!(
            resolve_boss_drop_icon_file(None, "nimis", &drops, Some(&idx)),
            Some("nimis_direct.png")
        );
        assert_eq!(
            resolve_boss_drop_icon_file(None, "Ashes of the Stars", &drops, Some(&idx)),
            Some("ashes_index.png")
        );
        assert_eq!(
            resolve_boss_drop_icon_file(None, "Unknown Relic", &drops, Some(&idx)),
            None
        );
    }
}

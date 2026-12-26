//! Combined PoE 2 Corruption EV calculator (`avarum_core::poe2_corruption`):
//! Skill Gems (5-Socket & Level 21) and Unique Equipment (Vaal vs. Omen EV)
//! with live league `PriceIndexResponse` prefill and Price Check handoff.

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::poe2_corruption::{
    FiveSocketRoute, FiveSocketRouteId, GemFiveSocketInput, GemFiveSocketResult, GemLevel21Input,
    GemLevel21Result, Level21Route, Level21RouteId, LiveCorruptionPrices, POE2_PRISMS_FOR_20Q,
    UniqueCorruptionInput, UniqueCorruptionMethod, UniqueCorruptionPool, UniqueCorruptionResult,
    evaluate_gem_five_socket, evaluate_gem_level_21, evaluate_unique_corruption,
    extract_live_prices,
};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_amount, format_int};
use crate::notifications::NotificationBus;
use crate::notifications::system::{ephemeral_info, system_warning};
use crate::routes::{
    CurrencyPriceSource, Poe2CorruptionPrefill, SavedPoe2CorruptionState, ToolId, ViewMemoryHandle,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::format_dual_price;
use crate::ui::primitives::{
    BoardRefreshErrorBanner, BoardRowAction, DEFAULT_EXIT_MS, DetailPane, FigureSize,
    PresencePhase, PriceFigure, SignedFigure, SignedPercent, Tip, WindowStat,
    handle_board_row_keydown, is_transient_decimal_draft, select_visible_calc_error,
    should_show_calc_error, use_deferred_validation, use_presence_value,
};
use crate::views::corrupted_links::format_price_input;

const DEFAULT_BASE_UNIT: &str = "ex";
const DEFAULT_BASE_GEM: f64 = 0.0;
const DEFAULT_GREATER_JEWELLER: f64 = 15.0;
const DEFAULT_PERFECT_JEWELLER: f64 = 250.0;
const DEFAULT_VAAL_ORB: f64 = 2.0;
const DEFAULT_OMEN_CORRUPTION: f64 = 40.0;
const DEFAULT_GEMCUTTER_PRISM: f64 = 5.0;
const DEFAULT_UNCUT_LV20: f64 = 180.0;
const DEFAULT_SALVAGE: f64 = 0.0;
const DEFAULT_UNIQUE_BASE: f64 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CorruptionTab {
    SkillGems,
    Uniques,
}

impl CorruptionTab {
    const fn to_u8(self) -> u8 {
        match self {
            Self::SkillGems => 0,
            Self::Uniques => 1,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Uniques,
            _ => Self::SkillGems,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GemSubMode {
    FiveSocket,
    Level21,
}

impl GemSubMode {
    const fn to_u8(self) -> u8 {
        match self {
            Self::FiveSocket => 0,
            Self::Level21 => 1,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Level21,
            _ => Self::FiveSocket,
        }
    }
}

const fn encode_pool(pool: UniqueCorruptionPool) -> u8 {
    match pool {
        UniqueCorruptionPool::FourWay => 0,
        UniqueCorruptionPool::ThreeWayJewellery => 1,
    }
}

const fn decode_pool(v: u8) -> UniqueCorruptionPool {
    match v {
        1 => UniqueCorruptionPool::ThreeWayJewellery,
        _ => UniqueCorruptionPool::FourWay,
    }
}

/// Parses a required non-negative finite price input with sentence-form errors,
/// accepting dot decimals (`"0.5"`) and single comma decimals (`"0,5"`).
pub fn parse_required_price(raw: &str, label: &str) -> Result<f64, String> {
    let val = crate::format::parse_decimal_input(raw).map_err(|err| match err {
        crate::format::DecimalParseError::Empty => format!("{label} price is required."),
        crate::format::DecimalParseError::AmbiguousComma => {
            format!("{label} must be a plain number without thousands commas.")
        }
        crate::format::DecimalParseError::Invalid => format!("{label} must be a number."),
    })?;
    if val < 0.0 {
        return Err(format!("{label} must be zero or greater."));
    }
    Ok(val)
}

/// Parses an optional non-negative finite price input where blank means `0.0`,
/// accepting dot decimals (`"0.5"`) and single comma decimals (`"0,5"`).
pub fn parse_zero_default_price(raw: &str, label: &str) -> Result<f64, String> {
    let val = match crate::format::parse_decimal_input(raw) {
        Ok(val) => val,
        Err(crate::format::DecimalParseError::Empty) => return Ok(0.0),
        Err(crate::format::DecimalParseError::AmbiguousComma) => {
            return Err(format!(
                "{label} must be a plain number without thousands commas."
            ));
        }
        Err(crate::format::DecimalParseError::Invalid) => {
            return Err(format!("{label} must be a number."));
        }
    };
    if val < 0.0 {
        return Err(format!("{label} must be zero or greater."));
    }
    Ok(val)
}

/// Parses an optional non-negative finite price input where blank means `None`,
/// accepting dot decimals (`"0.5"`) and single comma decimals (`"0,5"`).
pub fn parse_optional_price(raw: &str, label: &str) -> Result<Option<f64>, String> {
    let val = match crate::format::parse_decimal_input(raw) {
        Ok(val) => val,
        Err(crate::format::DecimalParseError::Empty) => return Ok(None),
        Err(crate::format::DecimalParseError::AmbiguousComma) => {
            return Err(format!(
                "{label} must be a plain number without thousands commas."
            ));
        }
        Err(crate::format::DecimalParseError::Invalid) => {
            return Err(format!("{label} must be a number."));
        }
    };
    if val < 0.0 {
        return Err(format!("{label} must be zero or greater."));
    }
    Ok(Some(val))
}

/// Short display label for a 5-socket gem route.
pub const fn five_socket_route_label(id: FiveSocketRouteId) -> &'static str {
    match id {
        FiveSocketRouteId::PerfectJeweller => "Perfect Jeweller's Orb",
        FiveSocketRouteId::VaalFourSocket => "Vaal 4-Socket Gem",
        FiveSocketRouteId::VaalFourSocketOmen => "Vaal 4-Socket + Omen",
    }
}

/// Short display label for a Level 21 gem route.
pub const fn level21_route_label(id: Level21RouteId) -> &'static str {
    match id {
        Level21RouteId::EarlyVaal => "Early-Vaal 5S + 1× Uncut Lv 20",
        Level21RouteId::EarlyVaalOmen => "Early-Vaal 5S + Omen + 1× Uncut Lv 20",
        Level21RouteId::DirectLv20 => "Direct-Vaal Lv 20 5S",
        Level21RouteId::DirectLv20Omen => "Direct-Vaal Lv 20 5S + Omen",
    }
}

const fn five_socket_row_key(id: FiveSocketRouteId) -> &'static str {
    match id {
        FiveSocketRouteId::PerfectJeweller => "5s:perfect",
        FiveSocketRouteId::VaalFourSocket => "5s:vaal",
        FiveSocketRouteId::VaalFourSocketOmen => "5s:vaal_omen",
    }
}

const fn level21_row_key(id: Level21RouteId) -> &'static str {
    match id {
        Level21RouteId::EarlyVaal => "21:early",
        Level21RouteId::EarlyVaalOmen => "21:early_omen",
        Level21RouteId::DirectLv20 => "21:direct",
        Level21RouteId::DirectLv20Omen => "21:direct_omen",
    }
}

const fn unique_row_key(uses_omen: bool) -> &'static str {
    if uses_omen { "u:omen" } else { "u:raw" }
}

fn format_hit_pct(prob: f64) -> String {
    let pct = (prob * 100.0).clamp(0.0, 100.0);
    if (pct - pct.round()).abs() < 0.05 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// Combined PoE 2 Skill Gem & Unique Corruption EV calculator view (`ToolId::Poe2Corruption`).
#[allow(clippy::too_many_lines)]
#[component]
pub fn Poe2CorruptionView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    price_index_rev: u64,
    prefill: Option<Poe2CorruptionPrefill>,
    prefill_seq: u64,
    close_detail_seq: u64,
    #[props(default = None)] on_open_price_check: Option<EventHandler<()>>,
    #[props(default = None)] on_open_settings: Option<EventHandler<()>>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let notif_bus = use_context::<NotificationBus>();
    let saved = use_hook(|| view_mem.get_poe2_corruption().map(std::rc::Rc::new));

    let apply_prefill_on_mount = prefill.is_some()
        && saved
            .as_ref()
            .is_none_or(|s| prefill_seq > s.applied_prefill_seq);
    let init_applied_seq = if apply_prefill_on_mount {
        prefill_seq
    } else {
        saved
            .as_ref()
            .map_or(prefill_seq, |s| s.applied_prefill_seq)
    };

    let mut tab = use_signal(|| {
        if apply_prefill_on_mount {
            CorruptionTab::Uniques
        } else {
            saved
                .as_ref()
                .map_or(CorruptionTab::SkillGems, |s| CorruptionTab::from_u8(s.tab))
        }
    });
    let mut gem_mode = use_signal(|| {
        saved
            .as_ref()
            .map_or(GemSubMode::FiveSocket, |s| GemSubMode::from_u8(s.gem_mode))
    });
    let mut gem_5s_quality = use_signal(|| saved.as_ref().is_some_and(|s| s.gem_5s_quality));
    let mut gem_21_quality = use_signal(|| saved.as_ref().is_none_or(|s| s.gem_21_quality));

    let mut base_gem_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_BASE_GEM),
            |s| s.base_gem_input.clone(),
        )
    });
    let mut greater_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_GREATER_JEWELLER),
            |s| s.greater_input.clone(),
        )
    });
    let mut perfect_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_PERFECT_JEWELLER),
            |s| s.perfect_input.clone(),
        )
    });
    let mut vaal_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_VAAL_ORB),
            |s| s.vaal_input.clone(),
        )
    });
    let mut omen_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_OMEN_CORRUPTION),
            |s| s.omen_input.clone(),
        )
    });
    let mut prism_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_GEMCUTTER_PRISM),
            |s| s.prism_input.clone(),
        )
    });
    let mut uncut_20_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_UNCUT_LV20),
            |s| s.uncut_20_input.clone(),
        )
    });
    let mut gem_salvage_input = use_signal(|| {
        saved.as_ref().map_or_else(
            || format_price_input(DEFAULT_SALVAGE),
            |s| s.gem_salvage_input.clone(),
        )
    });

    let mut unique_pool = use_signal(|| {
        if apply_prefill_on_mount && let Some(ref p) = prefill {
            p.pool
        } else {
            saved.as_ref().map_or(UniqueCorruptionPool::FourWay, |s| {
                decode_pool(s.unique_pool)
            })
        }
    });
    let mut unique_targets = use_signal(|| {
        let pool = *unique_pool.peek();
        if apply_prefill_on_mount {
            1u8
        } else {
            saved
                .as_ref()
                .map_or(1u8, |s| s.unique_targets.clamp(1, pool.max_targets()))
        }
    });
    let mut unique_base_input = use_signal(|| {
        if apply_prefill_on_mount && let Some(ref p) = prefill {
            format_price_input(p.base_price)
        } else {
            saved.as_ref().map_or_else(
                || format_price_input(DEFAULT_UNIQUE_BASE),
                |s| s.unique_base_input.clone(),
            )
        }
    });
    let mut unique_salvage_input = use_signal(|| {
        if apply_prefill_on_mount {
            format_price_input(DEFAULT_SALVAGE)
        } else {
            saved.as_ref().map_or_else(
                || format_price_input(DEFAULT_SALVAGE),
                |s| s.unique_salvage_input.clone(),
            )
        }
    });
    let mut unique_sale_input = use_signal(|| {
        if apply_prefill_on_mount {
            String::new()
        } else {
            saved
                .as_ref()
                .map_or_else(String::new, |s| s.unique_sale_input.clone())
        }
    });
    let mut unique_item_name = use_signal(|| {
        if apply_prefill_on_mount && let Some(ref p) = prefill {
            Some(p.item_name.clone())
        } else {
            saved.as_ref().and_then(|s| s.unique_item_name.clone())
        }
    });

    let mut base_unit = use_signal(|| {
        if apply_prefill_on_mount
            && let Some(ref p) = prefill
            && let Some(ref u) = p.base_unit
            && !u.is_empty()
        {
            u.clone()
        } else {
            saved
                .as_ref()
                .map_or_else(|| DEFAULT_BASE_UNIT.to_owned(), |s| s.base_unit.clone())
        }
    });
    let mut divine_rate = use_signal(|| Option::<f64>::None);
    let mut from_live_index = use_signal(|| {
        saved
            .as_ref()
            .is_some_and(|s| s.currency_source == CurrencyPriceSource::LiveLeague)
    });
    let mut live_league = use_signal(|| saved.as_ref().and_then(|s| s.live_league.clone()));
    let mut live_snapshot = use_signal(|| Option::<LiveCorruptionPrices>::None);
    let mut user_edited_currencies = use_signal(|| {
        saved
            .as_ref()
            .is_some_and(|s| s.currency_source == CurrencyPriceSource::UserEdited)
    });
    let mut selected_row = use_signal(|| {
        if apply_prefill_on_mount {
            None
        } else {
            saved.as_ref().and_then(|s| s.selected_row.clone())
        }
    });

    let mut last_prefill_seq = use_signal(move || init_applied_seq);
    let mut last_close = use_signal(|| close_detail_seq);
    let mut loading_live = use_signal(|| false);
    let mut live_load_error = use_signal(|| Option::<String>::None);
    let mut live_retry_seq = use_signal(|| 0u64);
    let mut last_live_retry = use_signal(|| 0u64);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut fetch_task = use_signal(|| Option::<Task>::None);
    let mut last_idx_rev = use_signal(|| price_index_rev);
    let mut last_league_seen = use_signal(|| league.clone());
    let mut validation = use_deferred_validation();
    let mut last_valid_5s = use_signal(|| Option::<(GemFiveSocketResult, String)>::None);
    let mut last_valid_21 = use_signal(|| Option::<(GemLevel21Result, String)>::None);
    let mut last_valid_unique = use_signal(|| Option::<(UniqueCorruptionResult, String)>::None);

    let mut apply_live_prices = move |live: &LiveCorruptionPrices, lg_name: &str| {
        if !live.base_unit.is_empty() {
            base_unit.set(live.base_unit.clone());
        }
        divine_rate.set(live.divine_rate);
        if let Some(v) = live.greater_jeweller {
            greater_input.set(format_price_input(v));
        }
        if let Some(v) = live.perfect_jeweller {
            perfect_input.set(format_price_input(v));
        }
        if let Some(v) = live.vaal_orb {
            vaal_input.set(format_price_input(v));
        }
        if let Some(v) = live.omen_of_corruption {
            omen_input.set(format_price_input(v));
        }
        if let Some(v) = live.gemcutter_prism {
            prism_input.set(format_price_input(v));
        }
        if let Some(v) = live.uncut_skill_gem_20 {
            uncut_20_input.set(format_price_input(v));
        }
        if live.has_any_price() {
            from_live_index.set(true);
            live_league.set(Some(lg_name.to_owned()));
            user_edited_currencies.set(false);
        }
    };

    use_drop(move || {
        if let Some(prev) = fetch_task.write().take() {
            prev.cancel();
        }
    });

    let mut cancel_fetch = move || {
        if let Some(prev) = fetch_task.write().take() {
            prev.cancel();
        }
        let next_seq = fetch_seq.peek().wrapping_add(1);
        fetch_seq.set(next_seq);
        loading_live.set(false);
    };

    // Fetch live league currency & uncut gem prices from PriceIndexResponse.
    use_effect(use_reactive(
        &(
            client.clone(),
            game,
            league.clone(),
            price_index_rev,
            live_retry_seq(),
        ),
        move |(cur_client, cur_game, cur_league, rev, retry_seq)| {
            if *last_league_seen.peek() != cur_league {
                last_league_seen.set(cur_league.clone());
                live_snapshot.set(None);
                live_load_error.set(None);
                divine_rate.set(None);
                live_league.set(None);
                if *from_live_index.peek() || !*user_edited_currencies.peek() {
                    greater_input.set(format_price_input(DEFAULT_GREATER_JEWELLER));
                    perfect_input.set(format_price_input(DEFAULT_PERFECT_JEWELLER));
                    vaal_input.set(format_price_input(DEFAULT_VAAL_ORB));
                    omen_input.set(format_price_input(DEFAULT_OMEN_CORRUPTION));
                    prism_input.set(format_price_input(DEFAULT_GEMCUTTER_PRISM));
                    uncut_20_input.set(format_price_input(DEFAULT_UNCUT_LV20));
                    user_edited_currencies.set(false);
                    from_live_index.set(false);
                }
            }
            cancel_fetch();
            let (Some(api), Some(lg)) = (cur_client, cur_league) else {
                live_load_error.set(None);
                return;
            };
            if cur_game != Game::Poe2 {
                live_load_error.set(None);
                return;
            }
            if rev != *last_idx_rev.peek() {
                last_idx_rev.set(rev);
                api.invalidate_board(BoardEventKind::PriceIndex);
            }
            if retry_seq != *last_live_retry.peek() {
                last_live_retry.set(retry_seq);
                api.invalidate_board(BoardEventKind::PriceIndex);
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);
            live_load_error.set(None);
            loading_live.set(true);
            let task = spawn(async move {
                match api.price_index(Game::Poe2, &lg).await {
                    Ok(resp) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let live = extract_live_prices(&resp);
                        divine_rate.set(live.divine_rate);
                        if !live.base_unit.is_empty() {
                            base_unit.set(live.base_unit.clone());
                        }
                        live_snapshot.set(Some(live.clone()));
                        live_load_error.set(None);
                        if !*user_edited_currencies.peek() {
                            apply_live_prices(&live, &lg);
                        }
                    }
                    Err(err) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        tracing::warn!(error = %err, "failed to load PoE 2 corruption prices");
                        live_load_error.set(Some(err.user_message()));
                    }
                }
                if *fetch_seq.peek() == seq {
                    loading_live.set(false);
                }
            });
            fetch_task.set(Some(task));
        },
    ));

    // Apply subsequent Price Check -> Uniques prefill handoffs.
    use_effect(use_reactive(
        &(prefill, prefill_seq),
        move |(next_prefill, seq)| {
            if *last_prefill_seq.peek() != seq {
                last_prefill_seq.set(seq);
                if let Some(p) = next_prefill {
                    tab.set(CorruptionTab::Uniques);
                    unique_pool.set(p.pool);
                    unique_targets.set(1u8);
                    unique_base_input.set(format_price_input(p.base_price));
                    unique_salvage_input.set(format_price_input(DEFAULT_SALVAGE));
                    unique_sale_input.set(String::new());
                    unique_item_name.set(Some(p.item_name));
                    if let Some(u) = p.base_unit
                        && !u.is_empty()
                    {
                        base_unit.set(u);
                    }
                    selected_row.set(None);
                }
            }
        },
    ));

    // Persist state into non-reactive ViewMemoryHandle across tool switches.
    let mem_save = view_mem.clone();
    use_effect(move || {
        mem_save.set_poe2_corruption(SavedPoe2CorruptionState {
            tab: tab().to_u8(),
            gem_mode: gem_mode().to_u8(),
            gem_5s_quality: gem_5s_quality(),
            gem_21_quality: gem_21_quality(),
            base_gem_input: base_gem_input(),
            greater_input: greater_input(),
            perfect_input: perfect_input(),
            vaal_input: vaal_input(),
            omen_input: omen_input(),
            prism_input: prism_input(),
            uncut_20_input: uncut_20_input(),
            gem_salvage_input: gem_salvage_input(),
            unique_pool: encode_pool(unique_pool()),
            unique_targets: unique_targets(),
            unique_base_input: unique_base_input(),
            unique_salvage_input: unique_salvage_input(),
            unique_sale_input: unique_sale_input(),
            unique_item_name: unique_item_name(),
            base_unit: base_unit(),
            currency_source: if from_live_index() {
                CurrencyPriceSource::LiveLeague
            } else if user_edited_currencies() {
                CurrencyPriceSource::UserEdited
            } else {
                CurrencyPriceSource::Default
            },
            live_league: live_league(),
            selected_row: selected_row(),
            applied_prefill_seq: last_prefill_seq(),
        });
    });

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_row.set(None);
        }
    }));

    let unit = base_unit();
    let div_rate = divine_rate();
    let active_tab = tab();
    let active_gem_mode = gem_mode();
    let cur_pool = unique_pool();
    let cur_targets = unique_targets().clamp(1, cur_pool.max_targets());
    let include_quality = match active_gem_mode {
        GemSubMode::FiveSocket => gem_5s_quality(),
        GemSubMode::Level21 => gem_21_quality(),
    };

    // Parse inputs per active tab so errors only highlight relevant fields.
    let base_gem_raw = base_gem_input();
    let greater_raw = greater_input();
    let perfect_raw = perfect_input();
    let vaal_raw = vaal_input();
    let omen_raw = omen_input();
    let prism_raw = prism_input();
    let uncut_20_raw = uncut_20_input();
    let gem_salvage_raw = gem_salvage_input();

    let unique_base_raw = unique_base_input();
    let unique_salvage_raw = unique_salvage_input();
    let unique_sale_raw = unique_sale_input();

    let base_gem_res = parse_zero_default_price(&base_gem_raw, "Base gem");
    let greater_res = parse_required_price(&greater_raw, "Greater Jeweller's");
    let perfect_res = parse_required_price(&perfect_raw, "Perfect Jeweller's");
    let vaal_res = parse_required_price(&vaal_raw, "Vaal Orb");
    let omen_res = parse_required_price(&omen_raw, "Omen of Corruption");
    let prism_res = parse_zero_default_price(&prism_raw, "Gemcutter's Prism");
    let uncut_20_res = parse_required_price(&uncut_20_raw, "Uncut Lv 20");
    let gem_salvage_res = parse_zero_default_price(&gem_salvage_raw, "Miss salvage");

    let unique_base_res = parse_required_price(&unique_base_raw, "Base unique");
    let unique_salvage_res = parse_zero_default_price(&unique_salvage_raw, "Miss salvage");
    let unique_sale_res = parse_optional_price(&unique_sale_raw, "Expected hit sale");

    let five_socket_eval: Result<GemFiveSocketResult, String> = (|| {
        let input = GemFiveSocketInput {
            base_gem: base_gem_res.clone()?,
            greater_jeweller: greater_res.clone()?,
            perfect_jeweller: perfect_res.clone()?,
            vaal_orb: vaal_res.clone()?,
            omen_of_corruption: omen_res.clone()?,
            gemcutter_prism: prism_res.clone()?,
            include_quality,
            salvage_miss: gem_salvage_res.clone()?,
        };
        Ok(evaluate_gem_five_socket(input))
    })();

    let level21_eval: Result<GemLevel21Result, String> = (|| {
        let input = GemLevel21Input {
            base_gem: base_gem_res.clone()?,
            uncut_lv20: uncut_20_res.clone()?,
            greater_jeweller: 0.0,
            perfect_jeweller: perfect_res.clone()?,
            vaal_orb: vaal_res.clone()?,
            omen_of_corruption: omen_res.clone()?,
            gemcutter_prism: prism_res.clone()?,
            include_quality,
            salvage_miss: gem_salvage_res.clone()?,
            salvage_miss_direct: None,
        };
        Ok(evaluate_gem_level_21(input))
    })();

    let unique_eval: Result<UniqueCorruptionResult, String> = (|| {
        let input = UniqueCorruptionInput {
            pool: cur_pool,
            target_outcomes: cur_targets,
            base_unique: unique_base_res.clone()?,
            vaal_orb: vaal_res.clone()?,
            omen_of_corruption: omen_res.clone()?,
            salvage_miss: unique_salvage_res.clone()?,
            expected_hit_sale: unique_sale_res.clone()?,
        };
        Ok(evaluate_unique_corruption(input))
    })();

    if let Ok(ref valid) = five_socket_eval {
        let entry = (valid.clone(), unit.clone());
        if last_valid_5s.peek().as_ref() != Some(&entry) {
            last_valid_5s.set(Some(entry));
        }
    }
    if let Ok(ref valid) = level21_eval {
        let entry = (valid.clone(), unit.clone());
        if last_valid_21.peek().as_ref() != Some(&entry) {
            last_valid_21.set(Some(entry));
        }
    }
    if let Ok(ref valid) = unique_eval {
        let entry = (valid.clone(), unit.clone());
        if last_valid_unique.peek().as_ref() != Some(&entry) {
            last_valid_unique.set(Some(entry));
        }
    }
    let effective_5s = five_socket_eval
        .as_ref()
        .ok()
        .map(|r| (r.clone(), unit.clone()))
        .or_else(|| last_valid_5s.peek().clone());
    let effective_21 = level21_eval
        .as_ref()
        .ok()
        .map(|r| (r.clone(), unit.clone()))
        .or_else(|| last_valid_21.peek().clone());
    let effective_unique = unique_eval
        .as_ref()
        .ok()
        .map(|r| (r.clone(), unit.clone()))
        .or_else(|| last_valid_unique.peek().clone());

    let active_has_err = match active_tab {
        CorruptionTab::SkillGems => match active_gem_mode {
            GemSubMode::FiveSocket => five_socket_eval.is_err(),
            GemSubMode::Level21 => level21_eval.is_err(),
        },
        CorruptionTab::Uniques => unique_eval.is_err(),
    };
    use_effect(use_reactive(&active_has_err, move |err| {
        if !err {
            validation.clear_pending();
        }
    }));

    let revealed = validation.is_revealed();
    let base_gem_def = is_transient_decimal_draft(&base_gem_raw);
    let uncut_20_def = is_transient_decimal_draft(&uncut_20_raw);
    let greater_def = is_transient_decimal_draft(&greater_raw);
    let perfect_def = is_transient_decimal_draft(&perfect_raw);
    let vaal_def = is_transient_decimal_draft(&vaal_raw);
    let omen_def = is_transient_decimal_draft(&omen_raw);
    let prism_def = is_transient_decimal_draft(&prism_raw);
    let gem_salvage_def = is_transient_decimal_draft(&gem_salvage_raw);
    let unique_base_def = is_transient_decimal_draft(&unique_base_raw);
    let unique_salvage_def = is_transient_decimal_draft(&unique_salvage_raw);
    let unique_sale_def = is_transient_decimal_draft(&unique_sale_raw);

    let base_gem_show_err = should_show_calc_error(base_gem_res.is_err(), base_gem_def, revealed);
    let uncut_20_show_err = should_show_calc_error(uncut_20_res.is_err(), uncut_20_def, revealed);
    let greater_show_err = should_show_calc_error(greater_res.is_err(), greater_def, revealed);
    let perfect_show_err = should_show_calc_error(perfect_res.is_err(), perfect_def, revealed);
    let vaal_show_err = should_show_calc_error(vaal_res.is_err(), vaal_def, revealed);
    let omen_show_err = should_show_calc_error(omen_res.is_err(), omen_def, revealed);
    let prism_show_err = should_show_calc_error(prism_res.is_err(), prism_def, revealed);
    let gem_salvage_show_err =
        should_show_calc_error(gem_salvage_res.is_err(), gem_salvage_def, revealed);
    let unique_base_show_err =
        should_show_calc_error(unique_base_res.is_err(), unique_base_def, revealed);
    let unique_salvage_show_err =
        should_show_calc_error(unique_salvage_res.is_err(), unique_salvage_def, revealed);
    let unique_sale_show_err =
        should_show_calc_error(unique_sale_res.is_err(), unique_sale_def, revealed);

    let active_err: Option<String> = match active_tab {
        CorruptionTab::SkillGems => match active_gem_mode {
            GemSubMode::FiveSocket => select_visible_calc_error(
                &[
                    (
                        base_gem_res.as_ref().err().map(String::as_str),
                        base_gem_def,
                    ),
                    (greater_res.as_ref().err().map(String::as_str), greater_def),
                    (perfect_res.as_ref().err().map(String::as_str), perfect_def),
                    (vaal_res.as_ref().err().map(String::as_str), vaal_def),
                    (omen_res.as_ref().err().map(String::as_str), omen_def),
                    (prism_res.as_ref().err().map(String::as_str), prism_def),
                    (
                        gem_salvage_res.as_ref().err().map(String::as_str),
                        gem_salvage_def,
                    ),
                ],
                revealed,
            ),
            GemSubMode::Level21 => select_visible_calc_error(
                &[
                    (
                        base_gem_res.as_ref().err().map(String::as_str),
                        base_gem_def,
                    ),
                    (
                        uncut_20_res.as_ref().err().map(String::as_str),
                        uncut_20_def,
                    ),
                    (perfect_res.as_ref().err().map(String::as_str), perfect_def),
                    (vaal_res.as_ref().err().map(String::as_str), vaal_def),
                    (omen_res.as_ref().err().map(String::as_str), omen_def),
                    (prism_res.as_ref().err().map(String::as_str), prism_def),
                    (
                        gem_salvage_res.as_ref().err().map(String::as_str),
                        gem_salvage_def,
                    ),
                ],
                revealed,
            ),
        },
        CorruptionTab::Uniques => select_visible_calc_error(
            &[
                (
                    unique_base_res.as_ref().err().map(String::as_str),
                    unique_base_def,
                ),
                (vaal_res.as_ref().err().map(String::as_str), vaal_def),
                (omen_res.as_ref().err().map(String::as_str), omen_def),
                (
                    unique_salvage_res.as_ref().err().map(String::as_str),
                    unique_salvage_def,
                ),
                (
                    unique_sale_res.as_ref().err().map(String::as_str),
                    unique_sale_def,
                ),
            ],
            revealed,
        ),
    }
    .map(str::to_owned);
    let results_locked = active_err.is_some();
    let present_err = use_presence_value(active_err.clone(), DEFAULT_EXIT_MS);

    let open_detail = selected_row().and_then(|key| match active_tab {
        CorruptionTab::SkillGems => match active_gem_mode {
            GemSubMode::FiveSocket => effective_5s.as_ref().and_then(|(res, res_unit)| {
                res.routes
                    .iter()
                    .find(|r| five_socket_row_key(r.id) == key)
                    .cloned()
                    .map(|route| {
                        (
                            OpenCorruptionDetail::FiveSocket {
                                route,
                                res: res.clone(),
                            },
                            res_unit.clone(),
                            five_socket_eval.is_err(),
                        )
                    })
            }),
            GemSubMode::Level21 => effective_21.as_ref().and_then(|(res, res_unit)| {
                res.routes
                    .iter()
                    .find(|r| level21_row_key(r.id) == key)
                    .cloned()
                    .map(|route| {
                        (
                            OpenCorruptionDetail::Level21 {
                                route,
                                res: res.clone(),
                            },
                            res_unit.clone(),
                            level21_eval.is_err(),
                        )
                    })
            }),
        },
        CorruptionTab::Uniques => {
            effective_unique
                .as_ref()
                .and_then(|(res, res_unit)| match key.as_str() {
                    "u:omen" => Some((
                        OpenCorruptionDetail::Unique {
                            method: res.with_omen.clone(),
                            res: res.clone(),
                        },
                        res_unit.clone(),
                        unique_eval.is_err(),
                    )),
                    "u:raw" => Some((
                        OpenCorruptionDetail::Unique {
                            method: res.without_omen.clone(),
                            res: res.clone(),
                        },
                        res_unit.clone(),
                        unique_eval.is_err(),
                    )),
                    _ => None,
                })
        }
    });
    let present_detail = use_presence_value(open_detail, DEFAULT_EXIT_MS);
    let pane_cls = if present_detail.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let mut mark_currency_edited = move || {
        cancel_fetch();
        from_live_index.set(false);
        user_edited_currencies.set(true);
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header + top segmented Skill Gems | Uniques tabs + live reload controls
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    div { class: "flex flex-wrap items-center gap-3",
                        h1 { class: "title-page",
                            "{ToolId::Poe2Corruption.label()}"
                        }
                        div { class: "seg", role: "group", aria_label: "Corruption calculator mode",
                            button {
                                r#type: "button",
                                class: "seg-btn gap-1.5",
                                aria_pressed: (active_tab == CorruptionTab::SkillGems).to_string(),
                                onclick: move |_| {
                                    validation.reveal_now();
                                    tab.set(CorruptionTab::SkillGems);
                                    selected_row.set(None);
                                },
                                Glyph { kind: GlyphKind::Gem, size: 12 }
                                span { "Skill Gems" }
                            }
                            button {
                                r#type: "button",
                                class: "seg-btn gap-1.5",
                                aria_pressed: (active_tab == CorruptionTab::Uniques).to_string(),
                                onclick: move |_| {
                                    validation.reveal_now();
                                    tab.set(CorruptionTab::Uniques);
                                    selected_row.set(None);
                                },
                                Glyph { kind: GlyphKind::Corrupt, size: 12 }
                                span { "Uniques" }
                            }
                        }
                        if from_live_index() {
                            span { class: "tag tag-profit",
                                Glyph { kind: GlyphKind::Check, size: 11 }
                                "League prices"
                            }
                        } else if live_snapshot().is_some() {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Edited"
                            }
                        } else {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Default prices"
                            }
                        }
                    }

                    div { class: "flex flex-wrap items-center gap-2",
                        if let (Some(api), Some(lg)) = (client.clone(), league.clone()) {
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                disabled: loading_live(),
                                onclick: move |_| {
                                    if *loading_live.peek() {
                                        return;
                                    }
                                    if let Some(prev) = fetch_task.write().take() {
                                        prev.cancel();
                                    }
                                    let seq = fetch_seq.peek().wrapping_add(1);
                                    fetch_seq.set(seq);
                                    let api_c = api.clone();
                                    let lg_c = lg.clone();
                                    live_load_error.set(None);
                                    loading_live.set(true);
                                    let task = spawn(async move {
                                        api_c.invalidate_board(BoardEventKind::PriceIndex);
                                        match api_c.price_index(Game::Poe2, &lg_c).await {
                                            Ok(resp) => {
                                                if *fetch_seq.peek() != seq {
                                                    return;
                                                }
                                                let live = extract_live_prices(&resp);
                                                live_snapshot.set(Some(live.clone()));
                                                live_load_error.set(None);
                                                if live.has_any_price() {
                                                    apply_live_prices(&live, &lg_c);
                                                    notif_bus.emit(ephemeral_info(format!(
                                                        "Loaded {lg_c} currency prices."
                                                    )));
                                                } else {
                                                    notif_bus.emit(system_warning(
                                                        format!(
                                                            "No live corruption currency prices found for {lg_c}."
                                                        ),
                                                        None,
                                                        true,
                                                    ));
                                                }
                                            }
                                            Err(err) => {
                                                tracing::warn!(error = %err, "failed to load PoE 2 corruption league prices");
                                                if *fetch_seq.peek() != seq {
                                                    return;
                                                }
                                                let msg = err.user_message();
                                                live_load_error.set(Some(msg.clone()));
                                                notif_bus.emit(system_warning(
                                                    "Could not load league prices",
                                                    Some(msg),
                                                    true,
                                                ));
                                            }
                                        }
                                        if *fetch_seq.peek() == seq {
                                            loading_live.set(false);
                                        }
                                    });
                                    fetch_task.set(Some(task));
                                },
                                Glyph { kind: GlyphKind::Refresh, size: 13 }
                                span { if loading_live() { "Loading…" } else { "Reset to live" } }
                            }
                        } else if let Some(cached) = live_snapshot() {
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                onclick: move |_| {
                                    let lg_name = live_league
                                        .peek()
                                        .clone()
                                        .unwrap_or_else(|| "league".to_owned());
                                    apply_live_prices(&cached, &lg_name);
                                },
                                Glyph { kind: GlyphKind::Refresh, size: 13 }
                                span { "Reset to live" }
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                cancel_fetch();
                                validation.clear_pending();
                                base_gem_input.set(format_price_input(DEFAULT_BASE_GEM));
                                greater_input.set(format_price_input(DEFAULT_GREATER_JEWELLER));
                                perfect_input.set(format_price_input(DEFAULT_PERFECT_JEWELLER));
                                vaal_input.set(format_price_input(DEFAULT_VAAL_ORB));
                                omen_input.set(format_price_input(DEFAULT_OMEN_CORRUPTION));
                                prism_input.set(format_price_input(DEFAULT_GEMCUTTER_PRISM));
                                uncut_20_input.set(format_price_input(DEFAULT_UNCUT_LV20));
                                gem_salvage_input.set(format_price_input(DEFAULT_SALVAGE));
                                unique_base_input.set(format_price_input(DEFAULT_UNIQUE_BASE));
                                unique_salvage_input.set(format_price_input(DEFAULT_SALVAGE));
                                unique_sale_input.set(String::new());
                                unique_item_name.set(None);
                                from_live_index.set(false);
                                user_edited_currencies.set(true);
                            },
                            "Reset defaults"
                        }
                    }
                }

                BoardRefreshErrorBanner {
                    error: if game == Game::Poe2 && client.is_some() && league.is_some() {
                        live_load_error()
                    } else {
                        None
                    },
                    on_retry: move |()| {
                        let next = live_retry_seq.peek().wrapping_add(1);
                        live_retry_seq.set(next);
                    },
                    on_dismiss: move |()| live_load_error.set(None),
                    on_open_settings,
                }

                // Tab-specific controls + editable inputs plate
                match active_tab {
                    CorruptionTab::SkillGems => rsx! {
                        div { class: "shrink-0 flex flex-wrap items-center justify-between gap-3",
                            div { class: "flex flex-wrap items-center gap-3",
                                div { class: "seg", role: "group", aria_label: "Skill gem target",
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (active_gem_mode == GemSubMode::FiveSocket).to_string(),
                                        onclick: move |_| {
                                            validation.reveal_now();
                                            gem_mode.set(GemSubMode::FiveSocket);
                                            selected_row.set(None);
                                        },
                                        "5-Socket"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (active_gem_mode == GemSubMode::Level21).to_string(),
                                        onclick: move |_| {
                                            validation.reveal_now();
                                            gem_mode.set(GemSubMode::Level21);
                                            selected_row.set(None);
                                        },
                                        "Level 21"
                                    }
                                }
                                button {
                                    r#type: "button",
                                    class: "pill-toggle nums",
                                    aria_pressed: include_quality.to_string(),
                                    title: "Include 4× Gemcutter's Prism (+20% quality) on every gem before corrupting",
                                    onclick: move |_| {
                                        match active_gem_mode {
                                            GemSubMode::FiveSocket => gem_5s_quality.toggle(),
                                            GemSubMode::Level21 => gem_21_quality.toggle(),
                                        }
                                    },
                                    if include_quality {
                                        Glyph { kind: GlyphKind::Check, size: 11 }
                                    }
                                    span { "20% Quality ({POE2_PRISMS_FOR_20Q}× Prism)" }
                                }
                            }
                            if let Some(dr) = div_rate {
                                span { class: "nums text-xs text-muted",
                                    "1 div = {format_amount(dr)} {unit}"
                                }
                            }
                        }

                        div { class: "panel-card shrink-0 p-4",
                            div { class: "grid grid-cols-2 gap-3 sm:grid-cols-4",
                                PriceField {
                                    id: "p2c-base-gem".to_owned(),
                                    label: format!("Base Gem ({unit})"),
                                    value: base_gem_raw.clone(),
                                    has_error: base_gem_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_zero_default_price(&v, "Base gem").is_err(),
                                        );
                                        base_gem_input.set(v);
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                if active_gem_mode == GemSubMode::Level21 {
                                    PriceField {
                                        id: "p2c-uncut-20".to_owned(),
                                        label: format!("Uncut Lv 20 ({unit})"),
                                        value: uncut_20_raw.clone(),
                                        has_error: uncut_20_show_err,
                                        error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                        oninput: move |v: String| {
                                            validation.note_edit(
                                                parse_required_price(&v, "Uncut Lv 20").is_err(),
                                            );
                                            uncut_20_input.set(v);
                                            mark_currency_edited();
                                        },
                                        onblur: move |()| validation.reveal_now(),
                                    }
                                }
                                if active_gem_mode == GemSubMode::FiveSocket {
                                    PriceField {
                                        id: "p2c-greater".to_owned(),
                                        label: format!("Greater Jeweller's ({unit})"),
                                        value: greater_raw.clone(),
                                        has_error: greater_show_err,
                                        error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                        oninput: move |v: String| {
                                            validation.note_edit(
                                                parse_required_price(&v, "Greater Jeweller's").is_err(),
                                            );
                                            greater_input.set(v);
                                            mark_currency_edited();
                                        },
                                        onblur: move |()| validation.reveal_now(),
                                    }
                                }
                                PriceField {
                                    id: "p2c-perfect".to_owned(),
                                    label: format!("Perfect Jeweller's ({unit})"),
                                    value: perfect_raw.clone(),
                                    has_error: perfect_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_required_price(&v, "Perfect Jeweller's").is_err(),
                                        );
                                        perfect_input.set(v);
                                        mark_currency_edited();
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-vaal".to_owned(),
                                    label: format!("Vaal Orb ({unit})"),
                                    value: vaal_raw.clone(),
                                    has_error: vaal_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_required_price(&v, "Vaal Orb").is_err(),
                                        );
                                        vaal_input.set(v);
                                        mark_currency_edited();
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-omen".to_owned(),
                                    label: format!("Omen of Corruption ({unit})"),
                                    value: omen_raw.clone(),
                                    has_error: omen_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_required_price(&v, "Omen of Corruption").is_err(),
                                        );
                                        omen_input.set(v);
                                        mark_currency_edited();
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-prism".to_owned(),
                                    label: format!("Gemcutter's Prism ({unit})"),
                                    value: prism_raw.clone(),
                                    has_error: prism_show_err,
                                    muted: !include_quality,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_zero_default_price(&v, "Gemcutter's Prism")
                                                .is_err(),
                                        );
                                        prism_input.set(v);
                                        mark_currency_edited();
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-gem-salvage".to_owned(),
                                    label: format!("Miss Salvage ({unit})"),
                                    value: gem_salvage_raw.clone(),
                                    has_error: gem_salvage_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_zero_default_price(&v, "Miss salvage").is_err(),
                                        );
                                        gem_salvage_input.set(v);
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                if active_gem_mode == GemSubMode::FiveSocket {
                                    div { class: "space-y-1",
                                        span { class: "label-sc block truncate",
                                            "4S Attempt (No Omen)"
                                        }
                                        div {
                                            class: if five_socket_eval.is_err() {
                                                "well flex h-9 items-center justify-end px-2.5 nums text-sm text-value calc-stale-muted transition-opacity duration-fast"
                                            } else {
                                                "well flex h-9 items-center justify-end px-2.5 nums text-sm text-value transition-opacity duration-fast"
                                            },
                                            aria_busy: five_socket_eval.is_err().to_string(),
                                            if let Some((ref res, ref res_unit)) = effective_5s {
                                                "{format_amount(res.attempt_cost_no_omen)} {res_unit}"
                                            } else {
                                                "—"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    CorruptionTab::Uniques => rsx! {
                        div { class: "shrink-0 flex flex-wrap items-center justify-between gap-3",
                            div { class: "flex flex-wrap items-center gap-3",
                                div { class: "seg", role: "group", aria_label: "Unique slot pool",
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (cur_pool == UniqueCorruptionPool::FourWay).to_string(),
                                        onclick: move |_| {
                                            unique_pool.set(UniqueCorruptionPool::FourWay);
                                            selected_row.set(None);
                                        },
                                        "4-Way · Armour / Weapon"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (cur_pool == UniqueCorruptionPool::ThreeWayJewellery).to_string(),
                                        onclick: move |_| {
                                            unique_pool.set(UniqueCorruptionPool::ThreeWayJewellery);
                                            let t = *unique_targets.peek();
                                            if t > UniqueCorruptionPool::ThreeWayJewellery.max_targets() {
                                                unique_targets.set(UniqueCorruptionPool::ThreeWayJewellery.max_targets());
                                            }
                                            selected_row.set(None);
                                        },
                                        "3-Way · Jewellery"
                                    }
                                }
                                div { class: "flex items-center gap-2",
                                    span { class: "label-sc",
                                        Tip {
                                            label: "Targets".to_owned(),
                                            detail: "Number of active Vaal outcomes counted as a hit (excludes No Change).".to_owned(),
                                        }
                                    }
                                    div { class: "seg", role: "group", aria_label: "Target outcomes",
                                        for k in 1u8..=cur_pool.max_targets() {
                                            button {
                                                key: "{k}",
                                                r#type: "button",
                                                class: "seg-btn min-w-8 px-2 nums",
                                                aria_pressed: (cur_targets == k).to_string(),
                                                onclick: move |_| unique_targets.set(k),
                                                "{k} / {cur_pool.base_outcomes()}"
                                            }
                                        }
                                    }
                                }
                                if let Some(ref item_lbl) = unique_item_name() {
                                    div { class: "flex flex-wrap items-center gap-1.5",
                                        span {
                                            class: "filter-chip filter-chip-unique",
                                            Glyph { kind: GlyphKind::Corrupt, size: 11 }
                                            span { class: "max-w-[200px] truncate", title: "{item_lbl}", "{item_lbl}" }
                                            crate::ui::primitives::CloseButton {
                                                class: "h-4 w-4 p-0".to_owned(),
                                                aria_label: "Clear prefilled unique name".to_owned(),
                                                title: Some("Clear prefill".to_owned()),
                                                onclick: move |_| unique_item_name.set(None),
                                            }
                                        }
                                        if let Some(open_pc) = on_open_price_check {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| open_pc.call(()),
                                                Glyph { kind: GlyphKind::ChevronLeft, size: 12 }
                                                span { "Price Check" }
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(dr) = div_rate {
                                span { class: "nums text-xs text-muted",
                                    "1 div = {format_amount(dr)} {unit}"
                                }
                            }
                        }

                        div { class: "panel-card shrink-0 p-4",
                            div { class: "grid grid-cols-2 gap-3 sm:grid-cols-3",
                                PriceField {
                                    id: "p2c-u-base".to_owned(),
                                    label: format!("Base Unique ({unit})"),
                                    value: unique_base_raw.clone(),
                                    has_error: unique_base_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_required_price(&v, "Base unique").is_err(),
                                        );
                                        unique_base_input.set(v);
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-u-vaal".to_owned(),
                                    label: format!("Vaal Orb ({unit})"),
                                    value: vaal_raw.clone(),
                                    has_error: vaal_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_required_price(&v, "Vaal Orb").is_err(),
                                        );
                                        vaal_input.set(v);
                                        mark_currency_edited();
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-u-omen".to_owned(),
                                    label: format!("Omen of Corruption ({unit})"),
                                    value: omen_raw.clone(),
                                    has_error: omen_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_required_price(&v, "Omen of Corruption").is_err(),
                                        );
                                        omen_input.set(v);
                                        mark_currency_edited();
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-u-salvage".to_owned(),
                                    label: format!("Miss Salvage ({unit})"),
                                    value: unique_salvage_raw.clone(),
                                    has_error: unique_salvage_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_zero_default_price(&v, "Miss salvage").is_err(),
                                        );
                                        unique_salvage_input.set(v);
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                PriceField {
                                    id: "p2c-u-sale".to_owned(),
                                    label: format!("Hit Sale ({unit}, opt.)"),
                                    value: unique_sale_raw.clone(),
                                    placeholder: Some("Break-even".to_owned()),
                                    has_error: unique_sale_show_err,
                                    error_id: active_err.as_ref().map(|_| "p2c-error".to_owned()),
                                    oninput: move |v: String| {
                                        validation.note_edit(
                                            parse_optional_price(&v, "Expected hit sale").is_err(),
                                        );
                                        unique_sale_input.set(v);
                                    },
                                    onblur: move |()| validation.reveal_now(),
                                }
                                div { class: "space-y-1",
                                    span { class: "label-sc block truncate",
                                        "Attempt (Raw Vaal)"
                                    }
                                    div {
                                        class: if unique_eval.is_err() {
                                            "well flex h-9 items-center justify-end px-2.5 nums text-sm text-value calc-stale-muted transition-opacity duration-fast"
                                        } else {
                                            "well flex h-9 items-center justify-end px-2.5 nums text-sm text-value transition-opacity duration-fast"
                                        },
                                        aria_busy: unique_eval.is_err().to_string(),
                                        if let Some((ref res, ref res_unit)) = effective_unique {
                                            "{format_amount(res.without_omen.cost_per_attempt)} {res_unit}"
                                        } else {
                                            "—"
                                        }
                                    }
                                }
                            }
                        }
                    },
                }

                // Validation banner
                if let Some((msg, err_phase)) = present_err {
                    div {
                        class: "banner-slot shrink-0",
                        style: "--banner-gap: 1rem;",
                        "data-state": err_phase.data_state(),
                        aria_hidden: if err_phase.is_exiting() { Some("true") } else { None },
                        div { class: "banner-slot-inner",
                            div {
                                id: "p2c-error",
                                role: if err_phase.is_exiting() { None } else { Some("alert") },
                                class: "banner-reveal flex items-center gap-2 rounded-sm border border-danger-edge bg-raised px-4 py-3 text-sm text-danger-text",
                                Glyph { kind: GlyphKind::Warn, size: 15 }
                                span { "{msg}" }
                            }
                        }
                    }
                }

                // Results: One Glance KPI decision strip + interactive comparison board
                match active_tab {
                    CorruptionTab::SkillGems => match active_gem_mode {
                        GemSubMode::FiveSocket => {
                            if let Some((res, res_unit)) = &effective_5s {
                                {
                                    let is_stale = five_socket_eval.is_err();
                                    let unit = res_unit.clone();
                                    let results_cls = if results_locked {
                                        "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted pointer-events-none transition-opacity duration-fast"
                                    } else if is_stale {
                                        "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted transition-opacity duration-fast"
                                    } else {
                                        "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 transition-opacity duration-fast"
                                    };
                                    let (best_primary, best_sec) =
                                        format_dual_price(res.best.expected_cost, &unit, div_rate);
                                    let (cross_primary, _) =
                                        format_dual_price(res.omen_crossover, &unit, div_rate);
                                    rsx! {
                                        div {
                                            class: "{results_cls}",
                                            aria_busy: is_stale.to_string(),
                                            aria_disabled: if results_locked { Some("true") } else { None },
                                            aria_describedby: if results_locked { Some("p2c-error") } else { None },
                                            if is_stale {
                                                span { class: "sr-only",
                                                    "Showing previous valid results while input is incomplete or invalid."
                                                }
                                            }
                                        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-sm border border-line bg-elevated px-4 py-3",
                                            div { class: "space-y-0.5",
                                                div { class: "flex flex-wrap items-center gap-2",
                                                    span { class: "label-sc", "{five_socket_route_label(res.best.id)}" }
                                                    span { class: "tag tag-profit",
                                                        Glyph { kind: GlyphKind::Check, size: 10 }
                                                        "Cheapest"
                                                    }
                                                }
                                                div { class: "nums flex flex-wrap items-baseline gap-2.5",
                                                    span { class: "figure-glance text-value",
                                                        "{best_primary}"
                                                    }
                                                    if let Some(sec) = best_sec {
                                                        span { class: "text-xs text-muted", "{sec}" }
                                                    }
                                                    if res.savings_vs_perfect > 0.0 {
                                                        span { class: "inline-flex items-baseline gap-1 text-xs text-muted",
                                                            "saves"
                                                            SignedFigure {
                                                                value: res.savings_vs_perfect,
                                                                unit: unit.clone(),
                                                                size: FigureSize::Cell,
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            div { class: "flex flex-wrap items-center gap-x-6 gap-y-2 text-xs",
                                                div { class: "space-y-0.5",
                                                    div { class: "label-sc",
                                                        Tip {
                                                            label: "Omen Crossover".to_owned(),
                                                            detail: "Use Omen of Corruption when Omen < (Attempt − Salvage) / 3.".to_owned(),
                                                        }
                                                    }
                                                    div { class: "flex items-center gap-2 nums",
                                                        if res.omen_recommended {
                                                            span { class: "inline-flex items-center gap-1 font-medium text-profit",
                                                                Glyph { kind: GlyphKind::Check, size: 11 }
                                                                "Use Omen"
                                                            }
                                                        } else {
                                                            span { class: "inline-flex items-center gap-1 font-medium text-muted",
                                                                Glyph { kind: GlyphKind::Close, size: 11 }
                                                                "Skip Omen"
                                                            }
                                                        }
                                                        span { class: "text-muted", "max {cross_primary}" }
                                                    }
                                                }
                                                div { class: "space-y-0.5",
                                                    div { class: "label-sc", "Best P95 Budget" }
                                                    div { class: "nums font-medium text-value",
                                                        "{format_amount(res.best.p95_budget)} {unit} "
                                                        span { class: "font-normal text-muted", "({format_int(res.best.p95_attempts)}×)" }
                                                    }
                                                }
                                            }
                                        }

                                        div { class: "board-card short-vp-calc-board overflow-x-auto overflow-y-visible flex-none min-[1120px]:overflow-auto min-[1120px]:min-h-0 min-[1120px]:flex-1",
                                            table { class: "board",
                                                thead {
                                                    tr {
                                                        th { scope: "col", "Route" }
                                                        th { scope: "col", class: "text-right", "Hit Rate" }
                                                        th { scope: "col", class: "text-right board-detail", "Exp. Tries" }
                                                        th { scope: "col", class: "text-right", aria_sort: "ascending", "Exp. Cost" }
                                                        th { scope: "col", class: "text-right board-detail",
                                                            Tip {
                                                                label: "P95 Tries".to_owned(),
                                                                detail: "Attempts required for 95% cumulative hit probability.".to_owned(),
                                                            }
                                                        }
                                                        th { scope: "col", class: "text-right",
                                                            Tip {
                                                                label: "P95 Budget".to_owned(),
                                                                detail: "Net streak cost at the 95th-percentile attempt count.".to_owned(),
                                                            }
                                                        }
                                                        th { scope: "col", class: "text-right", "vs Perfect" }
                                                    }
                                                }
                                                tbody {
                                                    for (row_idx, route) in res.routes.iter().cloned().enumerate() {
                                                        {
                                                            let shown_len = res.routes.len();
                                                            let key = five_socket_row_key(route.id);
                                                            let is_selected = selected_row().as_deref() == Some(key);
                                                            let is_best = row_idx == 0;
                                                            rsx! {
                                                                tr {
                                                                    id: "p2c-row-{row_idx}",
                                                                    key: "{key}",
                                                                    tabindex: if results_locked { None } else { Some("0") },
                                                                    aria_current: is_selected.then_some("true"),
                                                                    "data-lit": is_selected.to_string(),
                                                                    onclick: move |_| {
                                                                        if !results_locked {
                                                                            selected_row.set(if is_selected { None } else { Some(key.to_owned()) });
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
                                                                            "p2c-row",
                                                                        ) {
                                                                            Some(BoardRowAction::Activate) => {
                                                                                selected_row.set(if is_selected { None } else { Some(key.to_owned()) });
                                                                            }
                                                                            Some(BoardRowAction::Close) => selected_row.set(None),
                                                                            None => {}
                                                                        }
                                                                    },
                                                                    td {
                                                                        div { class: "flex flex-wrap items-center gap-2",
                                                                            span { class: if is_best { "row-primary font-medium" } else { "row-primary" },
                                                                                "{five_socket_route_label(route.id)}"
                                                                            }
                                                                            if is_best {
                                                                                span { class: "tag tag-profit",
                                                                                    Glyph { kind: GlyphKind::Check, size: 10 }
                                                                                    "Cheapest"
                                                                                }
                                                                            }
                                                                            if !route.corrupted_result {
                                                                                span { class: "tag tag-buy", "Uncorrupted" }
                                                                            }
                                                                        }
                                                                    }
                                                                    td { class: "text-right nums text-body", "{format_hit_pct(route.hit_probability)}" }
                                                                    td { class: "text-right board-detail nums text-body", "{format_amount(route.expected_attempts)}" }
                                                                    td { class: "text-right",
                                                                        PriceFigure { value: route.expected_cost, unit: unit.clone() }
                                                                    }
                                                                    td { class: "text-right board-detail nums text-muted", "{format_int(route.p95_attempts)}" }
                                                                    td { class: "text-right",
                                                                        PriceFigure { value: route.p95_budget, unit: unit.clone() }
                                                                    }
                                                                    td { class: "text-right",
                                                                        if route.id == FiveSocketRouteId::PerfectJeweller {
                                                                            span { class: "nums text-xs text-muted", "Baseline" }
                                                                        } else {
                                                                            SignedFigure {
                                                                                value: route.savings_vs_perfect,
                                                                                unit: unit.clone(),
                                                                                size: FigureSize::Cell,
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
                            } else {
                                rsx! {}
                            }
                        }
                        GemSubMode::Level21 => {
                            if let Some((res, res_unit)) = &effective_21 {
                                {
                                    let is_stale = level21_eval.is_err();
                                    let unit = res_unit.clone();
                                    let results_cls = if results_locked {
                                        "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted pointer-events-none transition-opacity duration-fast"
                                    } else if is_stale {
                                        "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted transition-opacity duration-fast"
                                    } else {
                                        "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 transition-opacity duration-fast"
                                    };
                                    let (best_primary, best_sec) =
                                        format_dual_price(res.best.expected_cost, &unit, div_rate);
                                    let (cross_primary, _) =
                                        format_dual_price(res.early_omen_crossover, &unit, div_rate);
                                    rsx! {
                                        div {
                                            class: "{results_cls}",
                                            aria_busy: is_stale.to_string(),
                                            aria_disabled: if results_locked { Some("true") } else { None },
                                            aria_describedby: if results_locked { Some("p2c-error") } else { None },
                                            if is_stale {
                                                span { class: "sr-only",
                                                    "Showing previous valid results while input is incomplete or invalid."
                                                }
                                            }
                                        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-sm border border-line bg-elevated px-4 py-3",
                                            div { class: "space-y-0.5",
                                                div { class: "flex flex-wrap items-center gap-2",
                                                    span { class: "label-sc", "{level21_route_label(res.best.id)}" }
                                                    span { class: "tag tag-profit",
                                                        Glyph { kind: GlyphKind::Check, size: 10 }
                                                        "Cheapest"
                                                    }
                                                }
                                                div { class: "nums flex flex-wrap items-baseline gap-2.5",
                                                    span { class: "figure-glance text-value",
                                                        "{best_primary}"
                                                    }
                                                    if let Some(sec) = best_sec {
                                                        span { class: "text-xs text-muted", "{sec}" }
                                                    }
                                                    if res.savings_vs_direct > 0.0 {
                                                        span { class: "inline-flex items-baseline gap-1 text-xs text-muted",
                                                            "saves"
                                                            SignedFigure {
                                                                value: res.savings_vs_direct,
                                                                unit: unit.clone(),
                                                                size: FigureSize::Cell,
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            div { class: "flex flex-wrap items-center gap-x-6 gap-y-2 text-xs",
                                                div { class: "space-y-0.5",
                                                    div { class: "label-sc",
                                                        Tip {
                                                            label: "Early-Vaal Omen Crossover".to_owned(),
                                                            detail: "Use Omen of Corruption when Omen < (Early 5S Attempt − Salvage) / 3.".to_owned(),
                                                        }
                                                    }
                                                    div { class: "flex items-center gap-2 nums",
                                                        if res.early_omen_recommended {
                                                            span { class: "inline-flex items-center gap-1 font-medium text-profit",
                                                                Glyph { kind: GlyphKind::Check, size: 11 }
                                                                "Use Omen"
                                                            }
                                                        } else {
                                                            span { class: "inline-flex items-center gap-1 font-medium text-muted",
                                                                Glyph { kind: GlyphKind::Close, size: 11 }
                                                                "Skip Omen"
                                                            }
                                                        }
                                                        span { class: "text-muted", "max {cross_primary}" }
                                                    }
                                                }
                                                div { class: "space-y-0.5",
                                                    div { class: "label-sc", "Best P95 Budget" }
                                                    div { class: "nums font-medium text-value",
                                                        "{format_amount(res.best.p95_budget)} {unit} "
                                                        span { class: "font-normal text-muted", "({format_int(res.best.p95_attempts)}×)" }
                                                    }
                                                }
                                            }
                                        }

                                        div { class: "board-card short-vp-calc-board overflow-x-auto overflow-y-visible flex-none min-[1120px]:overflow-auto min-[1120px]:min-h-0 min-[1120px]:flex-1",
                                            table { class: "board",
                                                thead {
                                                    tr {
                                                        th { scope: "col", "Route" }
                                                        th { scope: "col", class: "text-right", "Hit Rate" }
                                                        th { scope: "col", class: "text-right board-detail", "Exp. Tries" }
                                                        th { scope: "col", class: "text-right", aria_sort: "ascending", "Exp. Cost" }
                                                        th { scope: "col", class: "text-right board-detail",
                                                            Tip {
                                                                label: "P95 Tries".to_owned(),
                                                                detail: "Attempts required for 95% cumulative hit probability.".to_owned(),
                                                            }
                                                        }
                                                        th { scope: "col", class: "text-right",
                                                            Tip {
                                                                label: "P95 Budget".to_owned(),
                                                                detail: "Net streak cost at the 95th-percentile attempt count plus 1× Uncut Lv 20 for early-Vaal.".to_owned(),
                                                            }
                                                        }
                                                        th { scope: "col", class: "text-right", "vs Direct Lv 20" }
                                                    }
                                                }
                                                tbody {
                                                    for (row_idx, route) in res.routes.iter().cloned().enumerate() {
                                                        {
                                                            let shown_len = res.routes.len();
                                                            let key = level21_row_key(route.id);
                                                            let is_selected = selected_row().as_deref() == Some(key);
                                                            let is_best = row_idx == 0;
                                                            rsx! {
                                                                tr {
                                                                    id: "p2c-row-{row_idx}",
                                                                    key: "{key}",
                                                                    tabindex: if results_locked { None } else { Some("0") },
                                                                    aria_current: is_selected.then_some("true"),
                                                                    "data-lit": is_selected.to_string(),
                                                                    onclick: move |_| {
                                                                        if !results_locked {
                                                                            selected_row.set(if is_selected { None } else { Some(key.to_owned()) });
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
                                                                            "p2c-row",
                                                                        ) {
                                                                            Some(BoardRowAction::Activate) => {
                                                                                selected_row.set(if is_selected { None } else { Some(key.to_owned()) });
                                                                            }
                                                                            Some(BoardRowAction::Close) => selected_row.set(None),
                                                                            None => {}
                                                                        }
                                                                    },
                                                                    td {
                                                                        div { class: "flex flex-wrap items-center gap-2",
                                                                            span { class: if is_best { "row-primary font-medium" } else { "row-primary" },
                                                                                "{level21_route_label(route.id)}"
                                                                            }
                                                                            if is_best {
                                                                                span { class: "tag tag-profit",
                                                                                    Glyph { kind: GlyphKind::Check, size: 10 }
                                                                                    "Cheapest"
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                    td { class: "text-right nums text-body", "{format_hit_pct(route.hit_probability)}" }
                                                                    td { class: "text-right board-detail nums text-body", "{format_amount(route.expected_attempts)}" }
                                                                    td { class: "text-right",
                                                                        PriceFigure { value: route.expected_cost, unit: unit.clone() }
                                                                    }
                                                                    td { class: "text-right board-detail nums text-muted", "{format_int(route.p95_attempts)}" }
                                                                    td { class: "text-right",
                                                                        PriceFigure { value: route.p95_budget, unit: unit.clone() }
                                                                    }
                                                                    td { class: "text-right",
                                                                        if route.id == res.best_direct.id {
                                                                            span { class: "nums text-xs text-muted", "Direct Best" }
                                                                        } else {
                                                                            SignedFigure {
                                                                                value: route.savings_vs_direct,
                                                                                unit: unit.clone(),
                                                                                size: FigureSize::Cell,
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
                            } else {
                                rsx! {}
                            }
                        }
                    },
                    CorruptionTab::Uniques => {
                        if let Some((res, res_unit)) = &effective_unique {
                            {
                                let is_stale = unique_eval.is_err();
                                let unit = res_unit.clone();
                                let results_cls = if results_locked {
                                    "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted pointer-events-none transition-opacity duration-fast"
                                } else if is_stale {
                                    "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted transition-opacity duration-fast"
                                } else {
                                    "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 transition-opacity duration-fast"
                                };
                                let best = res.best();
                                let (be_primary, be_sec) =
                                    format_dual_price(best.expected_cost_per_hit, &unit, div_rate);
                                let (cross_primary, _) =
                                    format_dual_price(res.omen_crossover, &unit, div_rate);
                                let rows: Vec<UniqueCorruptionMethod> = if res.omen_recommended {
                                    vec![res.with_omen.clone(), res.without_omen.clone()]
                                } else {
                                    vec![res.without_omen.clone(), res.with_omen.clone()]
                                };
                                rsx! {
                                    div {
                                        class: "{results_cls}",
                                        aria_busy: is_stale.to_string(),
                                        aria_disabled: if results_locked { Some("true") } else { None },
                                        aria_describedby: if results_locked { Some("p2c-error") } else { None },
                                        if is_stale {
                                            span { class: "sr-only",
                                                "Showing previous valid results while input is incomplete or invalid."
                                            }
                                        }
                                    div { class: "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-sm border border-line bg-elevated px-4 py-3",
                                        div { class: "space-y-0.5",
                                            div { class: "flex flex-wrap items-center gap-2",
                                                span { class: "label-sc",
                                                    if best.ev_profit_per_hit.is_some() {
                                                        "Best EV Profit / Hit"
                                                    } else {
                                                        "Best Break-Even Sale"
                                                    }
                                                }
                                                if res.omen_recommended {
                                                    span { class: "tag tag-profit",
                                                        Glyph { kind: GlyphKind::Check, size: 10 }
                                                        "Use Omen"
                                                    }
                                                } else {
                                                    span { class: "tag tag-buy",
                                                        Glyph { kind: GlyphKind::Check, size: 10 }
                                                        "Raw Vaal"
                                                    }
                                                }
                                            }
                                            if let Some(ev_hit) = best.ev_profit_per_hit {
                                                div { class: "nums flex flex-wrap items-baseline gap-2.5",
                                                    SignedFigure {
                                                        value: ev_hit,
                                                        unit: unit.clone(),
                                                        size: FigureSize::Glance,
                                                    }
                                                    if let Some(roi) = best.roi {
                                                        SignedPercent { ratio: roi, size: FigureSize::Cell }
                                                    }
                                                    span { class: "text-xs text-muted",
                                                        "Break-even {be_primary}"
                                                    }
                                                }
                                            } else {
                                                div { class: "nums flex flex-wrap items-baseline gap-2.5",
                                                    span { class: "figure-glance text-value",
                                                        "{be_primary}"
                                                    }
                                                    if let Some(sec) = be_sec {
                                                        span { class: "text-xs text-muted", "{sec}" }
                                                    }
                                                }
                                            }
                                        }

                                        div { class: "flex flex-wrap items-center gap-x-6 gap-y-2 text-xs",
                                            div { class: "space-y-0.5",
                                                div { class: "label-sc",
                                                    Tip {
                                                        label: "Omen Crossover".to_owned(),
                                                        detail: format!(
                                                            "Use Omen when Omen < (Base + Vaal − Salvage) / {}. Independent of target count.",
                                                            res.pool.omen_outcomes()
                                                        ),
                                                    }
                                                }
                                                div { class: "nums font-medium text-value",
                                                    "< {cross_primary}"
                                                }
                                            }
                                            div { class: "space-y-0.5",
                                                div { class: "label-sc", "Omen Savings / Hit" }
                                                div {
                                                    SignedFigure {
                                                        value: res.omen_savings_per_hit,
                                                        unit: unit.clone(),
                                                        size: FigureSize::Cell,
                                                    }
                                                }
                                            }
                                            div { class: "space-y-0.5",
                                                div { class: "label-sc", "Hit-Rate Lift" }
                                                div { class: "nums font-medium text-value",
                                                    "{res.omen_hit_multiplier:.2}×"
                                                }
                                            }
                                        }
                                    }

                                    div { class: "board-card short-vp-calc-board overflow-x-auto overflow-y-visible flex-none min-[1120px]:overflow-auto min-[1120px]:min-h-0 min-[1120px]:flex-1",
                                        table { class: "board",
                                            thead {
                                                tr {
                                                    th { scope: "col", "Method" }
                                                    th { scope: "col", class: "text-right", "Hit Rate" }
                                                    th { scope: "col", class: "text-right board-detail", "Exp. Tries" }
                                                    th { scope: "col", class: "text-right board-detail", "Cost / Try" }
                                                    th { scope: "col", class: "text-right", aria_sort: "ascending", "Break-Even" }
                                                    th { scope: "col", class: "text-right board-detail",
                                                        Tip {
                                                            label: "P95 Tries".to_owned(),
                                                            detail: "Attempts required for 95% cumulative hit probability.".to_owned(),
                                                        }
                                                    }
                                                    th { scope: "col", class: "text-right",
                                                        Tip {
                                                            label: "P95 Streak".to_owned(),
                                                            detail: "Net streak cost at the 95th-percentile attempt count.".to_owned(),
                                                        }
                                                    }
                                                    th { scope: "col", class: "text-right", "EV Profit / Hit" }
                                                }
                                            }
                                            tbody {
                                                for (row_idx, method) in rows.iter().cloned().enumerate() {
                                                    {
                                                        let shown_len = rows.len();
                                                        let key = unique_row_key(method.uses_omen);
                                                        let is_selected = selected_row().as_deref() == Some(key);
                                                        let is_best = row_idx == 0;
                                                        let label = if method.uses_omen {
                                                            "Vaal + Omen of Corruption"
                                                        } else {
                                                            "Raw Vaal Orb"
                                                        };
                                                        rsx! {
                                                            tr {
                                                                id: "p2c-row-{row_idx}",
                                                                key: "{key}",
                                                                tabindex: if results_locked { None } else { Some("0") },
                                                                aria_current: is_selected.then_some("true"),
                                                                "data-lit": is_selected.to_string(),
                                                                onclick: move |_| {
                                                                    if !results_locked {
                                                                        selected_row.set(if is_selected { None } else { Some(key.to_owned()) });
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
                                                                        "p2c-row",
                                                                    ) {
                                                                        Some(BoardRowAction::Activate) => {
                                                                            selected_row.set(if is_selected { None } else { Some(key.to_owned()) });
                                                                        }
                                                                        Some(BoardRowAction::Close) => selected_row.set(None),
                                                                        None => {}
                                                                    }
                                                                },
                                                                td {
                                                                    div { class: "flex items-center gap-2",
                                                                        span { class: if is_best { "row-primary font-medium" } else { "row-primary" },
                                                                            "{label}"
                                                                        }
                                                                        if is_best {
                                                                            span { class: "tag tag-profit",
                                                                                Glyph { kind: GlyphKind::Check, size: 10 }
                                                                                "Optimal"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "text-right nums text-body", "{format_hit_pct(method.hit_probability)}" }
                                                                td { class: "text-right board-detail nums text-body", "{format_amount(method.expected_attempts)}" }
                                                                td { class: "text-right board-detail",
                                                                    PriceFigure { value: method.cost_per_attempt, unit: unit.clone() }
                                                                }
                                                                td { class: "text-right",
                                                                    PriceFigure { value: method.expected_cost_per_hit, unit: unit.clone() }
                                                                }
                                                                td { class: "text-right board-detail nums text-muted", "{format_int(method.p95_attempts)}" }
                                                                td { class: "text-right",
                                                                    PriceFigure { value: method.p95_streak_cost, unit: unit.clone() }
                                                                }
                                                                td { class: "text-right",
                                                                    if let Some(ev_hit) = method.ev_profit_per_hit {
                                                                        div { class: "inline-flex items-baseline gap-1.5",
                                                                            SignedFigure {
                                                                                value: ev_hit,
                                                                                unit: unit.clone(),
                                                                                size: FigureSize::Cell,
                                                                            }
                                                                            if let Some(roi) = method.roi {
                                                                                SignedPercent { ratio: roi, size: FigureSize::Cell }
                                                                            }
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
                                }
                            }
                        } else {
                            rsx! {}
                        }
                    }
                }
            }

            // Docked DetailPane on row selection
            if let Some(((detail, detail_unit, detail_stale), pane_phase)) = present_detail {
                CorruptionDetailPane {
                    detail,
                    unit: detail_unit,
                    divine_rate: div_rate,
                    stale: detail_stale,
                    phase: Some(pane_phase),
                    onclose: move |()| selected_row.set(None),
                }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
enum OpenCorruptionDetail {
    FiveSocket {
        route: FiveSocketRoute,
        res: GemFiveSocketResult,
    },
    Level21 {
        route: Level21Route,
        res: GemLevel21Result,
    },
    Unique {
        method: UniqueCorruptionMethod,
        res: UniqueCorruptionResult,
    },
}

#[component]
fn CorruptionDetailPane(
    detail: OpenCorruptionDetail,
    unit: String,
    divine_rate: Option<f64>,
    stale: bool,
    #[props(default = None)] phase: Option<PresencePhase>,
    onclose: EventHandler<()>,
) -> Element {
    let body_cls = if stale {
        "space-y-4 calc-stale-muted transition-opacity duration-fast"
    } else {
        "space-y-4 transition-opacity duration-fast"
    };
    match detail {
        OpenCorruptionDetail::FiveSocket { route, res } => {
            let (exp_primary, exp_sec) = format_dual_price(route.expected_cost, &unit, divine_rate);
            let stats = vec![
                WindowStat {
                    label: "Hit Rate".to_owned(),
                    value: format_hit_pct(route.hit_probability),
                },
                WindowStat {
                    label: "Exp. Tries".to_owned(),
                    value: format_amount(route.expected_attempts),
                },
                WindowStat {
                    label: "P95 Tries".to_owned(),
                    value: format_int(route.p95_attempts),
                },
            ];
            rsx! {
                DetailPane {
                    title: five_socket_route_label(route.id).to_owned(),
                    swap_key: Some(format!("poe2-5s-{:?}", route.id)),
                    phase,
                    stats,
                    onclose,
                    div { class: "{body_cls}", aria_busy: stale.to_string(),
                    div { class: "space-y-1",
                        div { class: "label-sc", "Expected Cost" }
                        div { class: "nums flex items-baseline gap-2",
                            span { class: "figure-glance text-value",
                                "{exp_primary}"
                            }
                            if let Some(sec) = exp_sec {
                                span { class: "text-xs text-muted", "{sec}" }
                            }
                        }
                    }
                    div { class: "rule-taper" }
                    div { class: "space-y-2",
                        h3 { class: "label-sc", "Breakdown" }
                        table { class: "board-static",
                            tbody {
                                tr {
                                    td { class: "text-muted", "Cost per attempt" }
                                    td { class: "text-right", PriceFigure { value: route.cost_per_attempt, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "Quality per attempt" }
                                    td { class: "text-right", PriceFigure { value: res.quality_cost_per_attempt, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "P95 streak budget" }
                                    td { class: "text-right", PriceFigure { value: route.p95_budget, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "Omen crossover" }
                                    td { class: "text-right", PriceFigure { value: res.omen_crossover, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "Result state" }
                                    td { class: "text-right text-xs text-value",
                                        if route.corrupted_result { "Corrupted" } else { "Uncorrupted" }
                                    }
                                }
                            }
                        }
                    }
                    }
                }
            }
        }
        OpenCorruptionDetail::Level21 { route, res } => {
            let (exp_primary, exp_sec) = format_dual_price(route.expected_cost, &unit, divine_rate);
            let crossover = if route.is_early_vaal {
                res.early_omen_crossover
            } else {
                res.direct_omen_crossover
            };
            let stats = vec![
                WindowStat {
                    label: "Hit Rate".to_owned(),
                    value: format_hit_pct(route.hit_probability),
                },
                WindowStat {
                    label: "Exp. Tries".to_owned(),
                    value: format_amount(route.expected_attempts),
                },
                WindowStat {
                    label: "P95 Tries".to_owned(),
                    value: format_int(route.p95_attempts),
                },
            ];
            rsx! {
                DetailPane {
                    title: level21_route_label(route.id).to_owned(),
                    swap_key: Some(format!("poe2-l21-{:?}", route.id)),
                    phase,
                    stats,
                    onclose,
                    div { class: "{body_cls}", aria_busy: stale.to_string(),
                    div { class: "space-y-1",
                        div { class: "label-sc", "Expected Cost" }
                        div { class: "nums flex items-baseline gap-2",
                            span { class: "figure-glance text-value",
                                "{exp_primary}"
                            }
                            if let Some(sec) = exp_sec {
                                span { class: "text-xs text-muted", "{sec}" }
                            }
                        }
                    }
                    div { class: "rule-taper" }
                    div { class: "space-y-2",
                        h3 { class: "label-sc", "Breakdown" }
                        table { class: "board-static",
                            tbody {
                                tr {
                                    td { class: "text-muted", "Cost per Vaal attempt" }
                                    td { class: "text-right", PriceFigure { value: route.cost_per_attempt, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "Post-hit upgrade (1× Lv 20)" }
                                    td { class: "text-right", PriceFigure { value: route.post_hit_cost, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "P95 streak budget" }
                                    td { class: "text-right", PriceFigure { value: route.p95_budget, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "Omen crossover" }
                                    td { class: "text-right", PriceFigure { value: crossover, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "vs Direct Lv 20" }
                                    td { class: "text-right",
                                        SignedFigure {
                                            value: route.savings_vs_direct,
                                            unit: unit.clone(),
                                            size: FigureSize::Cell,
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
        OpenCorruptionDetail::Unique { method, res } => {
            let title = if method.uses_omen {
                "Vaal + Omen of Corruption"
            } else {
                "Raw Vaal Orb"
            };
            let (be_primary, be_sec) =
                format_dual_price(method.expected_cost_per_hit, &unit, divine_rate);
            let n = f64::from(res.pool.base_outcomes());
            let n_omen = f64::from(res.pool.omen_outcomes());
            let active_p = if method.uses_omen {
                1.0 / n_omen
            } else {
                1.0 / n
            };
            let no_change_p = if method.uses_omen { 0.0 } else { 1.0 / n };
            let stats = vec![
                WindowStat {
                    label: "Pool".to_owned(),
                    value: res.pool.short_label().to_owned(),
                },
                WindowStat {
                    label: "Targets".to_owned(),
                    value: format!("{} / {}", res.target_outcomes, res.pool.base_outcomes()),
                },
                WindowStat {
                    label: "Hit Rate".to_owned(),
                    value: format_hit_pct(method.hit_probability),
                },
            ];
            rsx! {
                DetailPane {
                    title: title.to_owned(),
                    swap_key: Some(format!("poe2-uniq-{}", method.uses_omen)),
                    phase,
                    stats,
                    onclose,
                    div { class: "{body_cls}", aria_busy: stale.to_string(),
                    div { class: "space-y-1",
                        div { class: "label-sc", "Break-Even Sale" }
                        div { class: "nums flex items-baseline gap-2",
                            span { class: "figure-glance text-value",
                                "{be_primary}"
                            }
                            if let Some(sec) = be_sec {
                                span { class: "text-xs text-muted", "{sec}" }
                            }
                        }
                    }
                    div { class: "rule-taper" }
                    div { class: "space-y-2",
                        h3 { class: "label-sc", "Outcome Pool" }
                        table { class: "board-static",
                            thead {
                                tr {
                                    th { scope: "col", "Outcome" }
                                    th { scope: "col", class: "text-right", "Chance" }
                                }
                            }
                            tbody {
                                tr {
                                    td { class: if method.uses_omen { "text-faint line-through" } else { "text-muted" },
                                        "No Change"
                                    }
                                    td { class: "text-right nums text-muted", "{format_hit_pct(no_change_p)}" }
                                }
                                tr {
                                    td { class: "text-body", "Extreme Divine (0.78×–1.22×)" }
                                    td { class: "text-right nums text-value", "{format_hit_pct(active_p)}" }
                                }
                                tr {
                                    td { class: "text-body", "Corruption Enchantment" }
                                    td { class: "text-right nums text-value", "{format_hit_pct(active_p)}" }
                                }
                                if res.pool == UniqueCorruptionPool::FourWay {
                                    tr {
                                        td { class: "text-body", "+1 Rune Socket / Caster Quality" }
                                        td { class: "text-right nums text-value", "{format_hit_pct(active_p)}" }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "rule-taper" }
                    div { class: "space-y-2",
                        h3 { class: "label-sc", "EV & Streak" }
                        table { class: "board-static",
                            tbody {
                                tr {
                                    td { class: "text-muted", "Cost per attempt" }
                                    td { class: "text-right", PriceFigure { value: method.cost_per_attempt, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "P95 streak ({format_int(method.p95_attempts)}×)" }
                                    td { class: "text-right", PriceFigure { value: method.p95_streak_cost, unit: unit.clone() } }
                                }
                                tr {
                                    td { class: "text-muted", "Omen crossover" }
                                    td { class: "text-right", PriceFigure { value: res.omen_crossover, unit: unit.clone() } }
                                }
                                if let Some(ev_try) = method.ev_profit_per_attempt {
                                    tr {
                                        td { class: "text-muted", "EV profit / attempt" }
                                        td { class: "text-right",
                                            SignedFigure {
                                                value: ev_try,
                                                unit: unit.clone(),
                                                size: FigureSize::Cell,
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

#[component]
fn PriceField(
    id: String,
    label: String,
    value: String,
    has_error: bool,
    #[props(default = false)] muted: bool,
    #[props(default = None)] placeholder: Option<String>,
    #[props(default = None)] error_id: Option<String>,
    oninput: EventHandler<String>,
    onblur: EventHandler<()>,
) -> Element {
    let field_cls = if has_error {
        "field field-error nums w-full text-right"
    } else if muted {
        "field nums w-full text-right text-muted"
    } else {
        "field nums w-full text-right"
    };
    rsx! {
        div { class: "space-y-1",
            label { r#for: "{id}", class: "label-sc block truncate", "{label}" }
            input {
                id: "{id}",
                r#type: "text",
                inputmode: "decimal",
                placeholder: placeholder.unwrap_or_default(),
                class: "{field_cls}",
                aria_invalid: has_error.to_string(),
                aria_describedby: error_id,
                value: "{value}",
                oninput: move |ev| oninput.call(ev.value()),
                onblur: move |_| onblur.call(()),
                onkeydown: move |ev| {
                    if ev.key() == Key::Escape {
                        ev.stop_propagation();
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_required_zero_default_and_optional_prices() {
        assert_eq!(parse_required_price("15.5", "Greater"), Ok(15.5));
        assert_eq!(parse_required_price("15,5", "Greater"), Ok(15.5));
        assert_eq!(parse_required_price("0,25", "Greater"), Ok(0.25));
        assert!(parse_required_price("1,000", "Greater").is_err());
        assert!(parse_required_price("", "Greater").is_err());
        assert!(parse_required_price("-1", "Greater").is_err());
        assert!(parse_required_price("abc", "Greater").is_err());

        assert_eq!(parse_zero_default_price("", "Salvage"), Ok(0.0));
        assert_eq!(parse_zero_default_price("12", "Salvage"), Ok(12.0));
        assert_eq!(parse_zero_default_price("2,5", "Salvage"), Ok(2.5));
        assert!(parse_zero_default_price("1,000", "Salvage").is_err());
        assert!(parse_zero_default_price("-0.5", "Salvage").is_err());

        assert_eq!(parse_optional_price("", "Sale"), Ok(None));
        assert_eq!(parse_optional_price("450", "Sale"), Ok(Some(450.0)));
        assert_eq!(parse_optional_price("0,5", "Sale"), Ok(Some(0.5)));
        assert!(parse_optional_price("1,000", "Sale").is_err());
        assert!(parse_optional_price("NaN", "Sale").is_err());
    }

    #[test]
    fn encodes_and_decodes_tabs_modes_and_pools() {
        assert_eq!(
            CorruptionTab::from_u8(CorruptionTab::SkillGems.to_u8()),
            CorruptionTab::SkillGems
        );
        assert_eq!(
            CorruptionTab::from_u8(CorruptionTab::Uniques.to_u8()),
            CorruptionTab::Uniques
        );
        assert_eq!(
            GemSubMode::from_u8(GemSubMode::FiveSocket.to_u8()),
            GemSubMode::FiveSocket
        );
        assert_eq!(
            GemSubMode::from_u8(GemSubMode::Level21.to_u8()),
            GemSubMode::Level21
        );
        assert_eq!(
            decode_pool(encode_pool(UniqueCorruptionPool::FourWay)),
            UniqueCorruptionPool::FourWay
        );
        assert_eq!(
            decode_pool(encode_pool(UniqueCorruptionPool::ThreeWayJewellery)),
            UniqueCorruptionPool::ThreeWayJewellery
        );
        assert_eq!(format_hit_pct(1.0 / 8.0), "12.5%");
        assert_eq!(format_hit_pct(1.0 / 6.0), "16.7%");
        assert_eq!(format_hit_pct(0.5), "50%");
        assert_eq!(format_hit_pct(1.0), "100%");
    }
}

//! Live SSE Watchlist & alert rule manager (`ToolId::Watchlist`).
//!
//! Displays `(game, realm, league)`-scoped watchlist rules alongside live board
//! readings, with a docked [`DetailPane`] rule composer/editor and 8-second
//! undoable deletion.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use avarum_core::best_crafts::{BestCraftsFilter, CraftRow};
use avarum_core::exchange::BoardRow;
use avarum_core::watchlist::{
    CraftWatchMetric, DEFAULT_COOLDOWN_HOURS, ExchangeRateMetric, RearmMode, ShockWatchKind,
    SpreadWatchMetric, SwingAlertTiming, SwingCadence, SwingSide, ThresholdDirection,
    WatchCondition, WatchRuleKind, WatchlistRule,
};
use avarum_core::{Game, Realm};
use chrono::{DateTime, Utc};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::config::{AppConfig, NotificationCategory};
use crate::format::{format_amount, format_signed, parse_decimal_input};
use crate::notifications::ui::format_relative_age;
use crate::routes::{MarketNavTarget, SettingsTab, ToolId, ViewMemoryHandle};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::LiveEventTracker;
use crate::ui::primitives::{
    BoardRefreshErrorBanner, BoardSearchInput, BoardSpacerRow, Checkbox, CloseButton,
    DEFAULT_EXIT_MS, DebouncedQuery, DetailPane, EmptyState, FieldErrorBanner, ItemLabel,
    LeagueSwitchHandle, LeagueUnavailableState, PresencePhase, SEARCH_DEBOUNCE_MS, SortDir,
    SortableColHead, SwitchToggle, WindowStat, cmp_str_ci, focus_dom_field, next_sort_state,
    use_debounced_query, use_presence_value, use_virtual_board,
};
use crate::views::price_check::resolve_workbench_league;
use crate::watchlist::evaluator::{
    RuleLiveStatus, format_condition_context, format_condition_target, rule_nav_target,
};
use crate::watchlist::{WatchlistDraft, WatchlistHandle};

const DELETE_UNDO_TTL_MS: u64 = 8_000;
const PICKER_MAX_RESULTS: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneMode {
    Closed,
    Create,
    Edit(u64),
}

/// Sortable column on the `Watchlist` alerts board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WatchlistSortCol {
    /// Alert rule label (A-Z).
    #[default]
    Alert,
    /// Watch rule category label (`Exchange`, `Shock`, `Swing`, `Spread`, `Best Crafts`).
    Type,
    /// Live trigger status tier (met -> triggered -> armed -> paused) and last trigger time.
    Status,
    /// Armed/enabled boolean state.
    Armed,
}

impl WatchlistSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Alert | Self::Type => SortDir::Asc,
            Self::Status | Self::Armed => SortDir::Desc,
        }
    }
}

/// Sorts filtered watchlist rules by `col` and `dir` with deterministic label/ID tie-breakers.
pub fn sort_watchlist_rules(
    rules: &mut [WatchlistRule],
    statuses: &std::collections::HashMap<u64, RuleLiveStatus>,
    col: WatchlistSortCol,
    dir: SortDir,
) {
    rules.sort_by(|a, b| {
        let status_rank = |r: &WatchlistRule| -> (u8, i64) {
            let met = statuses.get(&r.id).is_some_and(|st| st.met);
            let tier = if !r.enabled {
                0
            } else if met {
                3
            } else if r.last_triggered_at.is_some() {
                2
            } else {
                1
            };
            (tier, r.last_triggered_at.unwrap_or(0))
        };
        let primary = match col {
            WatchlistSortCol::Alert => cmp_str_ci(&a.label, &b.label, dir),
            WatchlistSortCol::Type => {
                cmp_str_ci(a.condition.kind().label(), b.condition.kind().label(), dir)
            }
            WatchlistSortCol::Status => dir.apply(status_rank(a).cmp(&status_rank(b))),
            WatchlistSortCol::Armed => dir.apply(a.enabled.cmp(&b.enabled)),
        };
        primary
            .then_with(|| cmp_str_ci(&a.label, &b.label, SortDir::Asc))
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RearmPreset {
    Cooldown1h,
    Cooldown4h,
    Cooldown12h,
    Cooldown24h,
    EdgeOnly,
    OneShot,
}

impl RearmPreset {
    const ALL: [Self; 6] = [
        Self::Cooldown4h,
        Self::Cooldown1h,
        Self::Cooldown12h,
        Self::Cooldown24h,
        Self::EdgeOnly,
        Self::OneShot,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Cooldown1h => "1h",
            Self::Cooldown4h => "4h",
            Self::Cooldown12h => "12h",
            Self::Cooldown24h => "24h",
            Self::EdgeOnly => "Edge",
            Self::OneShot => "One-shot",
        }
    }

    const fn to_rearm(self) -> RearmMode {
        match self {
            Self::Cooldown1h => RearmMode::Repeat { cooldown_hours: 1 },
            Self::Cooldown4h => RearmMode::Repeat { cooldown_hours: 4 },
            Self::Cooldown12h => RearmMode::Repeat { cooldown_hours: 12 },
            Self::Cooldown24h => RearmMode::Repeat { cooldown_hours: 24 },
            Self::EdgeOnly => RearmMode::Repeat { cooldown_hours: 0 },
            Self::OneShot => RearmMode::OneShot,
        }
    }

    const fn from_rearm(mode: RearmMode) -> Self {
        match mode {
            RearmMode::OneShot => Self::OneShot,
            RearmMode::Repeat { cooldown_hours: 0 } => Self::EdgeOnly,
            RearmMode::Repeat { cooldown_hours: 1 } => Self::Cooldown1h,
            RearmMode::Repeat { cooldown_hours: 12 } => Self::Cooldown12h,
            RearmMode::Repeat { cooldown_hours: 24 } => Self::Cooldown24h,
            RearmMode::Repeat { .. } => Self::Cooldown4h,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct MarketOption {
    market_id: i64,
    item: String,
    pricing: String,
    unit: String,
    icon: Option<String>,
    traded: Option<f64>,
    best: Option<f64>,
    worst: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
struct CraftOption {
    craft_id: String,
    label: String,
    unit: String,
    profit: f64,
    margin_pct: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct RuleFormState {
    kind: WatchRuleKind,
    label: String,
    icon: Option<String>,
    // Market-scoped fields
    market_id: Option<i64>,
    pricing_label: String,
    unit: String,
    // Rate fields
    rate_metric: ExchangeRateMetric,
    direction: ThresholdDirection,
    threshold_input: String,
    // Shock fields
    shock_wildcard: bool,
    shock_kind: ShockWatchKind,
    shock_score_input: String,
    shock_div_input: String,
    // Swing fields
    swing_cadence: SwingCadence,
    swing_side: SwingSide,
    swing_timing: SwingAlertTiming,
    // Spread fields
    spread_metric: SpreadWatchMetric,
    spread_min_input: String,
    spread_skip_thin: bool,
    // Craft fields
    craft_id: String,
    craft_metric: CraftWatchMetric,
    craft_min_input: String,
    craft_skip_thin: bool,
    // Re-arm
    rearm: RearmPreset,
}

impl RuleFormState {
    fn blank(game: Game) -> Self {
        let base_unit = base_unit_for_game(game).to_owned();
        Self {
            kind: WatchRuleKind::ExchangeRate,
            label: String::new(),
            icon: None,
            market_id: None,
            pricing_label: String::new(),
            unit: base_unit,
            rate_metric: ExchangeRateMetric::Traded,
            direction: ThresholdDirection::AtOrBelow,
            threshold_input: String::new(),
            shock_wildcard: false,
            shock_kind: ShockWatchKind::Any,
            shock_score_input: String::new(),
            shock_div_input: String::new(),
            swing_cadence: SwingCadence::Daily,
            swing_side: SwingSide::Buy,
            swing_timing: SwingAlertTiming::HeadsUp1h,
            spread_metric: SpreadWatchMetric::SpreadPct,
            spread_min_input: "10".to_owned(),
            spread_skip_thin: true,
            craft_id: String::new(),
            craft_metric: CraftWatchMetric::Profit,
            craft_min_input: "25".to_owned(),
            craft_skip_thin: true,
            rearm: RearmPreset::Cooldown4h,
        }
    }

    fn from_condition(
        game: Game,
        label: String,
        icon: Option<String>,
        condition: &WatchCondition,
        rearm: RearmMode,
    ) -> Self {
        let mut s = Self::blank(game);
        s.kind = condition.kind();
        s.label = label;
        s.icon = icon;
        s.rearm = RearmPreset::from_rearm(rearm);
        match condition {
            WatchCondition::ExchangeRate {
                market_id,
                pricing_label,
                unit,
                metric,
                direction,
                threshold,
            } => {
                s.market_id = Some(*market_id);
                s.pricing_label.clone_from(pricing_label);
                s.unit.clone_from(unit);
                s.rate_metric = *metric;
                s.direction = *direction;
                s.threshold_input = format_input_number(*threshold);
            }
            WatchCondition::Shock {
                market_id,
                pricing_label,
                shock_kind,
                min_score,
                min_divines,
            } => {
                s.market_id = *market_id;
                s.shock_wildcard = market_id.is_none();
                s.pricing_label = pricing_label.clone().unwrap_or_default();
                s.unit = infer_unit_from_pricing_label(&s.pricing_label, base_unit_for_game(game));
                s.shock_kind = *shock_kind;
                s.shock_score_input = min_score.map_or_default(format_input_number);
                s.shock_div_input = min_divines.map_or_default(format_input_number);
            }
            WatchCondition::SwingWindow {
                market_id,
                pricing_label,
                cadence,
                side,
                timing,
            } => {
                s.market_id = Some(*market_id);
                s.pricing_label.clone_from(pricing_label);
                s.unit = infer_unit_from_pricing_label(pricing_label, base_unit_for_game(game));
                s.swing_cadence = *cadence;
                s.swing_side = *side;
                s.swing_timing = *timing;
            }
            WatchCondition::Spread {
                market_id,
                pricing_label,
                metric,
                min_value,
                skip_thin,
            } => {
                s.market_id = Some(*market_id);
                s.pricing_label.clone_from(pricing_label);
                s.unit = infer_unit_from_pricing_label(pricing_label, base_unit_for_game(game));
                s.spread_metric = *metric;
                s.spread_min_input = format_input_number(*min_value);
                s.spread_skip_thin = *skip_thin;
            }
            WatchCondition::BestCraft {
                craft_id,
                unit,
                metric,
                min_value,
                skip_thin,
            } => {
                s.craft_id.clone_from(craft_id);
                s.unit.clone_from(unit);
                s.craft_metric = *metric;
                s.craft_min_input = format_input_number(*min_value);
                s.craft_skip_thin = *skip_thin;
            }
        }
        s
    }

    fn from_draft(draft: &WatchlistDraft) -> Self {
        Self::from_condition(
            draft.game,
            draft.label.clone(),
            draft.icon.clone(),
            &draft.condition,
            draft.rearm,
        )
    }

    fn from_rule(rule: &WatchlistRule) -> Self {
        Self::from_condition(
            rule.game,
            rule.label.clone(),
            rule.icon.clone(),
            &rule.condition,
            rule.rearm,
        )
    }

    fn require_market(&self) -> Result<(i64, String), &'static str> {
        let market_id = self
            .market_id
            .filter(|&id| id > 0)
            .ok_or("Select an Exchange market to watch.")?;
        let label = self.label.trim();
        if label.is_empty() {
            return Err("Select an Exchange market to watch.");
        }
        Ok((market_id, label.to_owned()))
    }

    fn build_shock_condition(&self) -> Result<(String, WatchCondition), &'static str> {
        let min_score = parse_optional_non_negative(
            &self.shock_score_input,
            "Minimum shock score must be zero or higher.",
        )?;
        let min_divines = parse_optional_non_negative(
            &self.shock_div_input,
            "Minimum 4h Divine volume must be zero or higher.",
        )?;
        let pricing = self.pricing_label.trim();
        let pricing_opt = (!pricing.is_empty()).then(|| pricing.to_owned());
        if self.shock_wildcard {
            let label = if pricing.is_empty() {
                format!("Any {} shock", self.shock_kind.label())
            } else {
                format!("{} ({pricing})", self.shock_kind.label())
            };
            Ok((
                label,
                WatchCondition::Shock {
                    market_id: None,
                    pricing_label: pricing_opt,
                    shock_kind: self.shock_kind,
                    min_score,
                    min_divines,
                },
            ))
        } else {
            let market_id = self
                .market_id
                .filter(|&id| id > 0)
                .ok_or("Select an Exchange market or switch to Any market.")?;
            let label = self.label.trim();
            if label.is_empty() {
                return Err("Select an Exchange market to watch.");
            }
            Ok((
                label.to_owned(),
                WatchCondition::Shock {
                    market_id: Some(market_id),
                    pricing_label: pricing_opt,
                    shock_kind: self.shock_kind,
                    min_score,
                    min_divines,
                },
            ))
        }
    }

    fn build_craft_condition(&self, game: Game) -> Result<(String, WatchCondition), &'static str> {
        let craft_id = self.craft_id.trim();
        if craft_id.is_empty() {
            return Err("Select a Best Crafts play to watch.");
        }
        let min_value = parse_positive_input(
            &self.craft_min_input,
            "Minimum profit or margin floor must be greater than zero.",
        )?;
        let label = self.label.trim();
        if label.is_empty() {
            return Err("Select a Best Crafts play to watch.");
        }
        let unit = if self.unit.trim().is_empty() {
            base_unit_for_game(game).to_owned()
        } else {
            self.unit.clone()
        };
        Ok((
            label.to_owned(),
            WatchCondition::BestCraft {
                craft_id: craft_id.to_owned(),
                unit,
                metric: self.craft_metric,
                min_value,
                skip_thin: self.craft_skip_thin,
            },
        ))
    }

    fn build_condition(&self, game: Game) -> Result<(String, WatchCondition), &'static str> {
        match self.kind {
            WatchRuleKind::ExchangeRate => {
                let (market_id, label) = self.require_market()?;
                let threshold = parse_positive_input(
                    &self.threshold_input,
                    "Target price must be greater than zero.",
                )?;
                Ok((
                    label,
                    WatchCondition::ExchangeRate {
                        market_id,
                        pricing_label: self.pricing_label.clone(),
                        unit: self.unit.clone(),
                        metric: self.rate_metric,
                        direction: self.direction,
                        threshold,
                    },
                ))
            }
            WatchRuleKind::Shock => self.build_shock_condition(),
            WatchRuleKind::SwingWindow => {
                let (market_id, label) = self.require_market()?;
                Ok((
                    label,
                    WatchCondition::SwingWindow {
                        market_id,
                        pricing_label: self.pricing_label.clone(),
                        cadence: self.swing_cadence,
                        side: self.swing_side,
                        timing: self.swing_timing,
                    },
                ))
            }
            WatchRuleKind::Spread => {
                let (market_id, label) = self.require_market()?;
                let min_value = parse_positive_input(
                    &self.spread_min_input,
                    "Minimum spread floor must be greater than zero.",
                )?;
                Ok((
                    label,
                    WatchCondition::Spread {
                        market_id,
                        pricing_label: self.pricing_label.clone(),
                        metric: self.spread_metric,
                        min_value,
                        skip_thin: self.spread_skip_thin,
                    },
                ))
            }
            WatchRuleKind::BestCraft => self.build_craft_condition(game),
        }
    }
}

const fn base_unit_for_game(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "c",
        Game::Poe2 => "ex",
    }
}

fn infer_unit_from_pricing_label(pricing_label: &str, fallback: &str) -> String {
    let trimmed = pricing_label.trim();
    if trimmed.eq_ignore_ascii_case("Divine Orb") || trimmed.eq_ignore_ascii_case("div") {
        "div".to_owned()
    } else if trimmed.eq_ignore_ascii_case("Chaos Orb") || trimmed.eq_ignore_ascii_case("c") {
        "c".to_owned()
    } else if trimmed.eq_ignore_ascii_case("Exalted Orb") || trimmed.eq_ignore_ascii_case("ex") {
        "ex".to_owned()
    } else if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn format_input_number(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    if (v - v.round()).abs() < 1.0e-9 {
        return format!("{:.0}", v.round());
    }
    let formatted = format!("{v:.6}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn parse_positive_input(raw: &str, err_msg: &'static str) -> Result<f64, &'static str> {
    let val = parse_decimal_input(raw).map_err(|_| err_msg)?;
    if val.is_finite() && val > 0.0 {
        Ok(val)
    } else {
        Err(err_msg)
    }
}

fn parse_optional_non_negative(
    raw: &str,
    err_msg: &'static str,
) -> Result<Option<f64>, &'static str> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let val = parse_decimal_input(raw).map_err(|_| err_msg)?;
    if val.is_finite() && val >= 0.0 {
        Ok(Some(val))
    } else {
        Err(err_msg)
    }
}

const fn kind_glyph(kind: WatchRuleKind) -> GlyphKind {
    match kind {
        WatchRuleKind::ExchangeRate => GlyphKind::Chart,
        WatchRuleKind::Shock => GlyphKind::Shock,
        WatchRuleKind::SwingWindow => GlyphKind::Swing,
        WatchRuleKind::Spread => GlyphKind::Spread,
        WatchRuleKind::BestCraft => GlyphKind::Anvil,
    }
}

fn market_option_from_row(row: &BoardRow) -> MarketOption {
    let unit = row.market.pricing_unit().to_owned();
    MarketOption {
        market_id: row.market.id,
        item: row.market.item.clone(),
        pricing: row.market.pricing.clone(),
        unit,
        icon: row.market.item_icon.clone(),
        traded: row.traded,
        best: row.best,
        worst: row.worst,
    }
}

fn craft_option_from_row(row: &CraftRow, unit: &str) -> CraftOption {
    CraftOption {
        craft_id: row.id.clone(),
        label: row.label.clone(),
        unit: unit.to_owned(),
        profit: row.profit,
        margin_pct: row.margin * 100.0,
    }
}

/// Maps a Watchlist form validation error to the failing input's DOM ID so error styling
/// and `aria-describedby` attach strictly to that field and submit focuses it.
fn watchlist_error_field_id(kind: WatchRuleKind, msg: &str) -> &'static str {
    if msg.contains("Exchange market") {
        "wl-market-picker"
    } else if msg.contains("Best Crafts") {
        "wl-craft-picker"
    } else if msg.contains("Target price") {
        "wl-rate-target"
    } else if msg.contains("score") {
        "wl-shock-score"
    } else if msg.contains("4h") || msg.contains("Divine") {
        "wl-shock-div"
    } else if msg.contains("spread") {
        "wl-spread-min"
    } else if msg.contains("profit") || msg.contains("margin") {
        "wl-craft-min"
    } else {
        match kind {
            WatchRuleKind::ExchangeRate => "wl-rate-target",
            WatchRuleKind::Spread => "wl-spread-min",
            WatchRuleKind::BestCraft => "wl-craft-min",
            WatchRuleKind::Shock => "wl-shock-score",
            WatchRuleKind::SwingWindow => "wl-market-picker",
        }
    }
}

/// Top-level Watchlist & live SSE alert management view (`ToolId::Watchlist`).
#[component]
pub fn WatchlistView(
    api_client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    #[props(default = None)] remembered_league: Option<String>,
    cfg: Signal<AppConfig>,
    close_detail_seq: Signal<u64>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_open_settings: EventHandler<SettingsTab>,
    on_retry_leagues: EventHandler<()>,
) -> Element {
    let (effective_league, is_offline_league) =
        resolve_workbench_league(league.as_deref(), remembered_league.as_deref());
    let leagues_loading = try_use_context::<LeagueSwitchHandle>().is_some_and(|h| (h.loading)());
    let show_offline_notice = is_offline_league && (api_client.is_none() || !leagues_loading);
    let watchlist = use_context::<WatchlistHandle>();
    let view_mem = use_context::<ViewMemoryHandle>();

    let init_saved = use_hook(|| view_mem.get_board(ToolId::Watchlist, game));
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let vboard = use_virtual_board("watchlist-board");
    let mut kind_filter = use_signal(move || {
        init_saved
            .mode
            .and_then(|m| WatchRuleKind::ALL.get(usize::from(m)).copied())
    });
    let mut active_only = use_signal(move || init_saved.flag.unwrap_or(false));
    let mut sort_col = use_signal(|| WatchlistSortCol::Status);
    let mut sort_dir = use_signal(|| SortDir::Desc);

    let mut pane_mode = use_signal(|| PaneMode::Closed);
    let mut form = use_signal(move || RuleFormState::blank(game));
    let mut form_error = use_signal(|| Option::<(Option<&'static str>, String)>::None);
    let mut picker_query = use_debounced_query(String::new, SEARCH_DEBOUNCE_MS);

    let mut market_options = use_signal(|| Arc::<[MarketOption]>::from([]));
    let mut craft_options = use_signal(|| Arc::<[CraftOption]>::from([]));
    let mut cx_options_error = use_signal(|| Option::<String>::None);
    let mut bc_options_error = use_signal(|| Option::<String>::None);
    let mut options_loading = use_signal(|| false);
    let mut options_retry_seq = use_signal(|| 0u64);
    let mut loaded_cx_scope = use_signal(|| Option::<(Game, String)>::None);
    let mut loaded_bc_scope = use_signal(|| Option::<(Game, String)>::None);
    let mut active_scope_sig = use_signal(|| (game, effective_league.clone()));
    let mut offline_banner_dismissed = use_signal(|| false);
    let mut last_draft_seq = use_signal(|| 0u64);
    let mut last_close_seq = use_signal(|| *close_detail_seq.peek());

    // Undo state for deleted rules (8s auto-dismiss matching NotificationHistoryDrawer).
    let mut undo_rule = use_signal(|| Option::<WatchlistRule>::None);
    let mut undo_seq = use_signal(|| 0u64);
    let mut undo_task = use_signal(|| Option::<Task>::None);

    let clear_undo = move || {
        let mut task_sig = undo_task;
        let mut seq_sig = undo_seq;
        let mut rule_sig = undo_rule;
        if let Some(prev) = task_sig.write().take() {
            prev.cancel();
        }
        let next = seq_sig.peek().wrapping_add(1);
        seq_sig.set(next);
        rule_sig.set(None);
    };

    use_drop(move || {
        if let Ok(mut guard) = undo_task.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    });

    // Save toolbar filter memory on change.
    let mem_for_save = view_mem.clone();
    use_effect(move || {
        let mut saved = mem_for_save.get_board(ToolId::Watchlist, game);
        saved.search = search.committed_value();
        saved.mode = kind_filter().and_then(|k| {
            WatchRuleKind::ALL
                .iter()
                .position(|c| *c == k)
                .and_then(|i| u8::try_from(i).ok())
        });
        saved.flag = Some(active_only());
        mem_for_save.set_board(ToolId::Watchlist, game, saved);
    });

    // Respect Back/Forward detail-close signals.
    use_effect(move || {
        let seq = close_detail_seq();
        if seq != *last_close_seq.peek() {
            last_close_seq.set(seq);
            pane_mode.set(PaneMode::Closed);
        }
    });

    // Consume pending 1-click Watch draft handed off from another board.
    let draft_seq_sig = watchlist.draft_seq;
    let mut pending_draft_sig = watchlist.pending_draft;
    use_effect(move || {
        let seq = draft_seq_sig();
        let has_pending = pending_draft_sig.peek().is_some();
        if (seq != *last_draft_seq.peek() || *last_draft_seq.peek() == 0) && has_pending {
            last_draft_seq.set(seq);
            if let Some(draft) = pending_draft_sig.write().take() {
                form.set(RuleFormState::from_draft(&draft));
                form_error.set(None);
                picker_query.clear();
                pane_mode.set(PaneMode::Create);
            }
        }
    });

    // Close editor pane and drop stale picker options whenever (game, league) changes.
    use_effect(use_reactive(
        &(game, effective_league.clone(), is_offline_league),
        move |(g, lg, offline_now)| {
            if !offline_now && *offline_banner_dismissed.peek() {
                offline_banner_dismissed.set(false);
            }
            let next_scope = (g, lg);
            if *active_scope_sig.peek() != next_scope {
                active_scope_sig.set(next_scope);
                pane_mode.set(PaneMode::Closed);
                offline_banner_dismissed.set(false);
                form_error.set(None);
                market_options.set(Arc::from([]));
                craft_options.set(Arc::from([]));
                cx_options_error.set(None);
                bc_options_error.set(None);
                loaded_cx_scope.set(None);
                loaded_bc_scope.set(None);
                vboard.reset();
            }
        },
    ));

    // Lazily fetch ETag-cached market & craft pickers only when the composer pane is open.
    let is_pane_open = pane_mode() != PaneMode::Closed;
    use_effect(use_reactive(
        &(
            api_client.clone(),
            game,
            effective_league.clone(),
            is_pane_open,
            options_retry_seq(),
        ),
        move |(client_opt, g, lg_opt, open, _retry)| {
            if !open {
                return;
            }
            let (Some(client), Some(lg)) = (client_opt, lg_opt) else {
                return;
            };
            let scope = (g, lg.clone());
            let need_cx = loaded_cx_scope.peek().as_ref() != Some(&scope);
            let need_bc = loaded_bc_scope.peek().as_ref() != Some(&scope);
            if !need_cx && !need_bc {
                return;
            }
            options_loading.set(true);
            if need_cx {
                cx_options_error.set(None);
            }
            if need_bc {
                bc_options_error.set(None);
            }
            spawn(async move {
                let bc_filter = BestCraftsFilter::default();
                let (cx_res, bc_res) = tokio::join!(
                    async {
                        if need_cx {
                            Some(client.exchange(g, &lg).await)
                        } else {
                            None
                        }
                    },
                    async {
                        if need_bc {
                            Some(client.best_crafts(g, &lg, &bc_filter).await)
                        } else {
                            None
                        }
                    },
                );
                if *active_scope_sig.peek() != (g, Some(lg)) {
                    options_loading.set(false);
                    return;
                }
                match cx_res {
                    Some(Ok(cx)) => {
                        let opts: Vec<MarketOption> =
                            cx.board.all_rows().map(market_option_from_row).collect();
                        market_options.set(Arc::from(opts));
                        cx_options_error.set(None);
                        loaded_cx_scope.set(Some(scope.clone()));
                    }
                    Some(Err(err)) => {
                        cx_options_error.set(Some(err.user_message()));
                    }
                    None => {}
                }
                match bc_res {
                    Some(Ok(bc)) => {
                        let unit = bc.base_currency.unit();
                        let opts: Vec<CraftOption> = bc
                            .rows
                            .iter()
                            .map(|r| craft_option_from_row(r, unit))
                            .collect();
                        craft_options.set(Arc::from(opts));
                        bc_options_error.set(None);
                        loaded_bc_scope.set(Some(scope));
                    }
                    Some(Err(err)) => {
                        bc_options_error.set(Some(err.user_message()));
                    }
                    None => {}
                }
                options_loading.set(false);
            });
        },
    ));

    let cur_cfg = cfg();
    let notif_muted = !cur_cfg.notifications.enabled
        || !cur_cfg
            .notifications
            .category_prefs(NotificationCategory::Watchlist)
            .enabled;

    let store_read = watchlist.store.read();
    let statuses_read = watchlist.live_statuses.read();
    let all_rules: Vec<WatchlistRule> = effective_league.as_deref().map_or_else(Vec::new, |lg| {
        store_read
            .rules_for(game, Realm::Pc, lg)
            .into_iter()
            .cloned()
            .collect()
    });
    let total_rules = all_rules.len();
    let q = search.committed_value().trim().to_ascii_lowercase();
    let filter_kind = kind_filter();
    let only_active = active_only();
    let statuses_snapshot = statuses_read.clone();
    drop(store_read);
    drop(statuses_read);

    let event_tracker = use_hook(|| Rc::new(RefCell::new(LiveEventTracker::new())));
    let wl_hydrated = all_rules.is_empty() || !statuses_snapshot.is_empty();
    let wl_scope = format!(
        "wl:{game}:{}:{wl_hydrated}",
        effective_league.as_deref().unwrap_or("")
    );
    let wl_view_key = format!("{q}|{filter_kind:?}|{only_active}");
    let wl_events: Vec<(u64, u64, u8)> = all_rules
        .iter()
        .map(|r| {
            let ts = u64::try_from(r.last_triggered_at.unwrap_or(0).max(0)).unwrap_or(0);
            let met = statuses_snapshot.get(&r.id).is_some_and(|st| st.met);
            (r.id, ts, u8::from(met))
        })
        .collect();
    event_tracker
        .borrow_mut()
        .apply_events(&wl_scope, &wl_view_key, &wl_events);

    let mut filtered_rules: Vec<WatchlistRule> = all_rules
        .into_iter()
        .filter(|r| {
            if only_active && !r.enabled {
                return false;
            }
            if let Some(k) = filter_kind
                && r.condition.kind() != k
            {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            let target = format_condition_target(&r.condition).to_ascii_lowercase();
            let ctx = format_condition_context(&r.condition)
                .unwrap_or_default()
                .to_ascii_lowercase();
            r.label.to_ascii_lowercase().contains(&q) || target.contains(&q) || ctx.contains(&q)
        })
        .collect();

    let cur_sort = sort_col();
    let cur_dir = sort_dir();
    sort_watchlist_rules(&mut filtered_rules, &statuses_snapshot, cur_sort, cur_dir);
    let on_sort = use_callback(move |col: WatchlistSortCol| {
        let (next_col, next_dir) = next_sort_state(sort_col(), sort_dir(), col, col.default_dir());
        sort_col.set(next_col);
        sort_dir.set(next_dir);
        vboard.reset();
    });

    let now_utc = Utc::now();
    let cur_pane = pane_mode();
    let rendered_rules: Vec<_> = {
        let tracker = event_tracker.borrow();
        filtered_rules
            .iter()
            .map(|rule| {
                let id = rule.id;
                let is_open = cur_pane == PaneMode::Edit(id);
                let kind = rule.condition.kind();
                let target_text = format_condition_target(&rule.condition);
                let ctx_text = format_condition_context(&rule.condition);
                let live = statuses_snapshot.get(&id);
                let nav_target = rule_nav_target(rule);
                let rearm_text = rule.rearm.short_label();
                let triggered_age = rule
                    .last_triggered_at
                    .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0))
                    .map(|dt| format_relative_age(dt, now_utc));
                let (live_text, live_cls) = match live {
                    Some(st) if st.met => (st.reading.clone(), "text-profit font-medium"),
                    Some(st) if !st.available => (st.reading.clone(), "text-faint"),
                    Some(st) => (st.reading.clone(), "text-value"),
                    None => ("—".to_owned(), "text-faint"),
                };
                let arrive_cls = if rule.enabled {
                    tracker.class_for(&wl_view_key, id)
                } else {
                    ""
                };
                (
                    rule.clone(),
                    is_open,
                    kind,
                    target_text,
                    ctx_text,
                    nav_target,
                    rearm_text,
                    triggered_age,
                    live_text,
                    live_cls,
                    arrive_cls,
                )
            })
            .collect()
    };
    let open_pane = (cur_pane != PaneMode::Closed).then(|| {
        let edit_rule = match cur_pane {
            PaneMode::Edit(id) => watchlist
                .store
                .read()
                .rules
                .iter()
                .find(|r| r.id == id)
                .cloned(),
            _ => None,
        };
        let edit_live = match cur_pane {
            PaneMode::Edit(id) => statuses_snapshot.get(&id).cloned(),
            _ => None,
        };
        (cur_pane, edit_rule, edit_live)
    });
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let present_undo = use_presence_value(undo_rule(), DEFAULT_EXIT_MS);
    let has_client = api_client.is_some();

    let open_create_pane = use_callback(move |()| {
        form.set(RuleFormState::blank(game));
        form_error.set(None);
        picker_query.clear();
        pane_mode.set(PaneMode::Create);
    });

    let wl_for_delete = watchlist.clone();
    let trigger_delete = use_callback(move |id: u64| {
        if let Some(removed) = wl_for_delete.remove_rule(id) {
            if pane_mode() == PaneMode::Edit(id) {
                pane_mode.set(PaneMode::Closed);
            }
            if let Some(prev) = undo_task.write().take() {
                prev.cancel();
            }
            let seq = undo_seq.peek().wrapping_add(1);
            undo_seq.set(seq);
            undo_rule.set(Some(removed));
            let task = spawn(async move {
                tokio::time::sleep(Duration::from_millis(DELETE_UNDO_TTL_MS)).await;
                if *undo_seq.peek() == seq {
                    undo_rule.set(None);
                }
            });
            undo_task.set(Some(task));
        }
    });

    let wl_for_refresh = watchlist.clone();
    let wl_for_undo = watchlist.clone();
    let wl_for_pane = watchlist.clone();
    let wl_for_retry = watchlist.clone();
    let wl_for_reset = watchlist.clone();
    let load_err = (watchlist.load_error)();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    div { class: "flex items-baseline gap-3",
                        h1 { class: "title-page",
                            "Watchlist"
                        }
                        if show_offline_notice && let Some(ref lg) = effective_league {
                            span {
                                class: "tag tag-warn inline-flex items-center gap-1",
                                title: "Server offline — viewing saved local watchlist rules for last remembered league",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                span { "Offline · {lg}" }
                            }
                        }
                    }
                    div { class: "flex flex-wrap items-center gap-2",
                        if effective_league.is_some() {
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                onclick: move |_| open_create_pane.call(()),
                                Glyph { kind: GlyphKind::Bell, size: 12 }
                                span { "New Alert" }
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: !has_client || league.is_none(),
                            title: "Re-evaluate alerts against latest cached boards",
                            onclick: move |_| wl_for_refresh.bump_eval(),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_open_settings.call(SettingsTab::Notifications),
                            Glyph { kind: GlyphKind::Settings, size: 13 }
                            span { "Alert Settings" }
                        }
                    }
                }

                // Startup load error banner protecting existing watchlist.json from overwrite
                if let Some(err_msg) = load_err {
                    div {
                        class: "flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-sm border border-danger-edge bg-raised px-3.5 py-2 text-xs text-value",
                        role: "alert",
                        div { class: "flex items-center gap-2",
                            Glyph { kind: GlyphKind::Warn, size: 14, class: "text-danger-text".to_owned() }
                            span { "{err_msg}" }
                        }
                        div { class: "flex items-center gap-1.5",
                            button {
                                r#type: "button",
                                class: "btn-steel btn-sm",
                                onclick: move |_| {
                                    let _ = wl_for_retry.retry_load();
                                },
                                "Retry"
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| wl_for_reset.reset_corrupt_store(),
                                "Reset watchlist"
                            }
                        }
                    }
                }

                // Quiet muted-category reminder
                if notif_muted {
                    div { class: "flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-sm border border-warn-edge bg-raised px-3.5 py-2 text-xs text-value",
                        div { class: "flex items-center gap-2",
                            Glyph { kind: GlyphKind::BellOff, size: 14, class: "text-warn".to_owned() }
                            span { "Watchlist notifications are muted in Settings." }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_open_settings.call(SettingsTab::Notifications),
                            "Enable"
                        }
                    }
                }

                // Undo banner after deleting an alert
                if let Some((deleted, undo_phase)) = present_undo {
                    {
                        let undo_exiting = undo_phase.is_exiting();
                        rsx! {
                            div {
                                class: "banner-slot shrink-0",
                                style: "--banner-gap: 1rem;",
                                "data-state": undo_phase.data_state(),
                                aria_hidden: if undo_exiting { Some("true") } else { None },
                                div { class: "banner-slot-inner",
                                    div {
                                        class: "banner-reveal flex items-center justify-between gap-2 rounded-sm border border-bronze-edge bg-open px-3.5 py-2 text-xs text-value",
                                        role: if undo_exiting { None } else { Some("status") },
                                        aria_live: if undo_exiting { None } else { Some("polite") },
                                        span { "Removed alert: {deleted.label}" }
                                        div { class: "flex items-center gap-1.5",
                                            button {
                                                r#type: "button",
                                                disabled: undo_exiting,
                                                class: "btn-bronze btn-sm",
                                                onclick: move |_| {
                                                    if undo_exiting {
                                                        return;
                                                    }
                                                    if let Some(saved) = undo_rule.write().take() {
                                                        wl_for_undo.restore_rule(saved);
                                                    }
                                                    clear_undo();
                                                },
                                                "Undo"
                                            }
                                            CloseButton {
                                                disabled: undo_exiting,
                                                aria_label: "Dismiss undo banner".to_owned(),
                                                title: Some("Dismiss".to_owned()),
                                                onclick: move |_| {
                                                    if !undo_exiting {
                                                        clear_undo();
                                                    }
                                                },
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Non-blocking offline banner when viewing saved local rules via remembered league
                BoardRefreshErrorBanner {
                    error: (show_offline_notice && !offline_banner_dismissed()).then(|| {
                        if has_client {
                            "Could not refresh leagues from server. Saved local alert rules remain editable offline.".to_owned()
                        } else {
                            "Server not connected. Saved local alert rules remain editable offline.".to_owned()
                        }
                    }),
                    on_retry: move |()| on_retry_leagues.call(()),
                    on_dismiss: move |()| offline_banner_dismissed.set(true),
                    on_open_settings: Some(EventHandler::new(move |()| {
                        on_open_settings.call(SettingsTab::Connection);
                    })),
                }

                // Toolbar
                if effective_league.is_some() && total_rules > 0 {
                    div { class: "flex shrink-0 flex-wrap items-center gap-2.5",
                        BoardSearchInput {
                            id: "watchlist-search".to_owned(),
                            value: search.draft_value(),
                            placeholder: "Filter alerts…".to_owned(),
                            aria_label: "Filter watchlist alerts".to_owned(),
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
                            class: "flex flex-wrap items-center gap-1.5",
                            role: "group",
                            aria_label: "Filter by rule type",
                            button {
                                r#type: "button",
                                class: "pill-toggle",
                                aria_pressed: filter_kind.is_none().to_string(),
                                onclick: move |_| {
                                    kind_filter.set(None);
                                    vboard.reset();
                                },
                                "All"
                            }
                            for k in WatchRuleKind::ALL {
                                {
                                    let pressed = filter_kind == Some(k);
                                    rsx! {
                                        button {
                                            key: "{k.label()}",
                                            r#type: "button",
                                            class: "pill-toggle",
                                            aria_pressed: pressed.to_string(),
                                            onclick: move |_| {
                                                kind_filter.set(Some(k));
                                                vboard.reset();
                                            },
                                            "{k.label()}"
                                        }
                                    }
                                }
                            }
                        }
                        button {
                            r#type: "button",
                            class: "pill-toggle",
                            aria_pressed: only_active.to_string(),
                            onclick: move |_| {
                                active_only.toggle();
                                vboard.reset();
                            },
                            "Armed only"
                        }
                    }
                }

                // Body
                if effective_league.is_none() {
                    if !has_client {
                        EmptyState {
                            title: "Server not connected".to_owned(),
                            note: Some("Could not connect to api.avarum.io to evaluate live alerts.".to_owned()),
                            button {
                                r#type: "button",
                                class: "btn-bronze",
                                onclick: move |_| on_open_settings.call(SettingsTab::Connection),
                                "Open Settings"
                            }
                        }
                    } else {
                        LeagueUnavailableState {
                            game,
                            on_retry: on_retry_leagues,
                            on_open_settings: EventHandler::new(move |()| on_open_settings.call(SettingsTab::Connection)),
                        }
                    }
                } else if total_rules == 0 {
                    EmptyState {
                        title: format!("No alerts for {}", effective_league.as_deref().unwrap_or("this league")),
                        note: None,
                        div { class: "flex flex-wrap items-center justify-center gap-2",
                            button {
                                r#type: "button",
                                class: "btn-bronze",
                                onclick: move |_| open_create_pane.call(()),
                                Glyph { kind: GlyphKind::Bell, size: 13 }
                                span { "New Alert" }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| on_navigate.call(MarketNavTarget {
                                    tool: ToolId::Exchange,
                                    market_id: None,
                                }),
                                span { "Browse Exchange" }
                                Glyph { kind: GlyphKind::ArrowRight, size: 13 }
                            }
                        }
                    }
                } else if filtered_rules.is_empty() {
                    EmptyState {
                        title: "No matching alerts".to_owned(),
                        note: None,
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                search.clear();
                                kind_filter.set(None);
                                active_only.set(false);
                                vboard.reset();
                            },
                            "Clear filters"
                        }
                    }
                } else {
                    div {
                        class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1 overflow-auto",
                        "data-vboard": vboard.id(),
                        onmounted: move |_| vboard.measure(),
                        {
                            let total_wl = rendered_rules.len();
                            let vwin = vboard.window(total_wl);
                            rsx! {
                        table {
                            class: "board w-full",
                            aria_rowcount: (total_wl + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Alert".to_owned(),
                                        align_right: false,
                                        active: cur_sort == WatchlistSortCol::Alert,
                                        sort_dir: cur_dir,
                                        onclick: move |()| on_sort.call(WatchlistSortCol::Alert),
                                    }
                                    SortableColHead {
                                        label: "Type".to_owned(),
                                        align_right: false,
                                        active: cur_sort == WatchlistSortCol::Type,
                                        sort_dir: cur_dir,
                                        onclick: move |()| on_sort.call(WatchlistSortCol::Type),
                                    }
                                    th { scope: "col", class: "text-right", "Target" }
                                    th { scope: "col", class: "text-right", "Live" }
                                    SortableColHead {
                                        label: "Status".to_owned(),
                                        align_right: false,
                                        active: cur_sort == WatchlistSortCol::Status,
                                        sort_dir: cur_dir,
                                        onclick: move |()| on_sort.call(WatchlistSortCol::Status),
                                    }
                                    SortableColHead {
                                        label: "Armed".to_owned(),
                                        align_right: true,
                                        active: cur_sort == WatchlistSortCol::Armed,
                                        sort_dir: cur_dir,
                                        onclick: move |()| on_sort.call(WatchlistSortCol::Armed),
                                    }
                                }
                            }
                            tbody {
                                if vwin.top_spacer_px > 0 {
                                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                                }
                                for (offset, (
                                    rule,
                                    is_open,
                                    kind,
                                    target_text,
                                    ctx_text,
                                    nav_target,
                                    rearm_text,
                                    triggered_age,
                                    live_text,
                                    live_cls,
                                    arrive_cls,
                                )) in rendered_rules
                                    .into_iter()
                                    .skip(vwin.start)
                                    .take(vwin.end - vwin.start)
                                    .enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        rsx! {
                                    tr {
                                        key: "wl-{rule.id}",
                                        aria_rowindex: (row_idx + 2).to_string(),
                                        class: "{arrive_cls}",
                                        "data-lit": is_open.to_string(),
                                        "data-muted": (!rule.enabled).to_string(),
                                        onclick: {
                                            let id = rule.id;
                                            let rule_for_open = rule.clone();
                                            move |_| {
                                                if pane_mode() == PaneMode::Edit(id) {
                                                    pane_mode.set(PaneMode::Closed);
                                                } else {
                                                    form.set(RuleFormState::from_rule(
                                                        &rule_for_open,
                                                    ));
                                                    form_error.set(None);
                                                    picker_query.clear();
                                                    pane_mode.set(PaneMode::Edit(id));
                                                }
                                            }
                                        },
                                        td { class: "max-w-[280px]",
                                            button {
                                                id: "wl-row-{row_idx}",
                                                r#type: "button",
                                                class: "flex w-full min-w-0 cursor-pointer items-center gap-2 rounded-xs text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                                                aria_pressed: is_open.to_string(),
                                                onclick: {
                                                    let id = rule.id;
                                                    let rule_for_btn = rule.clone();
                                                    move |ev| {
                                                        ev.stop_propagation();
                                                        if pane_mode() == PaneMode::Edit(id) {
                                                            pane_mode.set(PaneMode::Closed);
                                                        } else {
                                                            form.set(RuleFormState::from_rule(
                                                                &rule_for_btn,
                                                            ));
                                                            form_error.set(None);
                                                            picker_query.clear();
                                                            pane_mode.set(PaneMode::Edit(id));
                                                        }
                                                    }
                                                },
                                                onkeydown: move |ev| {
                                                    if vboard.handle_button_row_keydown(
                                                        &ev,
                                                        row_idx,
                                                        total_wl,
                                                        "wl-row",
                                                    ) {
                                                        pane_mode.set(PaneMode::Closed);
                                                    }
                                                },
                                                ItemLabel {
                                                    name: rule.label.clone(),
                                                    icon: rule.icon.clone(),
                                                    client: api_client.clone(),
                                                }
                                                if let Some(ctx) = ctx_text {
                                                    span { class: "truncate text-xs text-muted",
                                                        "{ctx}"
                                                    }
                                                }
                                            }
                                        }
                                        td {
                                            span { class: "tag",
                                                Glyph { kind: kind_glyph(kind), size: 11 }
                                                "{kind.label()}"
                                            }
                                        }
                                        td { class: "nums text-right text-sm text-body",
                                            "{target_text}"
                                        }
                                        td { class: "nums text-right text-sm {live_cls}",
                                            "{live_text}"
                                        }
                                        td {
                                            div { class: "flex items-center gap-2 text-xs",
                                                if !rule.enabled {
                                                    span { class: "inline-flex items-center gap-1 text-faint",
                                                        Glyph { kind: GlyphKind::Clock, size: 12 }
                                                        "Paused"
                                                    }
                                                } else if let Some(age) = triggered_age {
                                                    span { class: "inline-flex items-center gap-1 text-profit",
                                                        Glyph { kind: GlyphKind::Check, size: 12 }
                                                        "Hit {age}"
                                                    }
                                                } else {
                                                    span { class: "inline-flex items-center gap-1 text-muted",
                                                        Glyph { kind: GlyphKind::Bell, size: 12 }
                                                        "Armed"
                                                    }
                                                }
                                                span { class: "nums text-[11px] uppercase tracking-[0.04em] text-faint",
                                                    "{rearm_text}"
                                                }
                                            }
                                        }
                                        td {
                                            class: "text-right",
                                            onclick: move |ev| ev.stop_propagation(),
                                            onkeydown: move |ev| ev.stop_propagation(),
                                            div { class: "inline-flex items-center justify-end gap-2",
                                                button {
                                                    r#type: "button",
                                                    class: "btn-ghost btn-sm",
                                                    title: "Open source board",
                                                    aria_label: "Open {rule.label} on board",
                                                    onclick: move |_| on_navigate.call(
                                                        MarketNavTarget {
                                                            tool: nav_target.tool,
                                                            market_id: nav_target.focus_market_id,
                                                        },
                                                    ),
                                                    Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                                                }
                                                SwitchToggle {
                                                    label: String::new(),
                                                    aria_label: Some(if rule.enabled {
                                                        format!("Pause alert for {}", rule.label)
                                                    } else {
                                                        format!("Resume alert for {}", rule.label)
                                                    }),
                                                    checked: rule.enabled,
                                                    onchange: {
                                                        let wl_toggle = watchlist.clone();
                                                        let id = rule.id;
                                                        move |_| {
                                                            wl_toggle.toggle_rule(id);
                                                        }
                                                    },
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
                }
            }

            // Docked Rule Composer / Editor DetailPane (retained across parent-initiated closures)
            if let Some(((pane_mode_val, edit_rule, edit_live), pane_phase)) = present_pane {
                WatchlistEditorPane {
                    mode: pane_mode_val,
                    game,
                    league: effective_league.clone().unwrap_or_default(),
                    existing_rule: edit_rule,
                    live_status: edit_live,
                    phase: Some(pane_phase),
                    form,
                    form_error,
                    picker_query,
                    market_options,
                    craft_options,
                    cx_options_error: cx_options_error(),
                    bc_options_error: bc_options_error(),
                    options_loading: options_loading(),
                    connected: has_client,
                    on_retry_options: move |()| {
                        loaded_cx_scope.set(None);
                        loaded_bc_scope.set(None);
                        options_retry_seq.set(options_retry_seq().wrapping_add(1));
                    },
                    watchlist: wl_for_pane,
                    on_navigate,
                    on_delete: move |id| trigger_delete.call(id),
                    onclose: move |()| pane_mode.set(PaneMode::Closed),
                }
            }
        }
    }
}

#[component]
fn WatchlistEditorPane(
    mode: PaneMode,
    game: Game,
    league: String,
    existing_rule: Option<WatchlistRule>,
    live_status: Option<RuleLiveStatus>,
    #[props(default = None)] phase: Option<PresencePhase>,
    mut form: Signal<RuleFormState>,
    mut form_error: Signal<Option<(Option<&'static str>, String)>>,
    mut picker_query: DebouncedQuery,
    market_options: Signal<Arc<[MarketOption]>>,
    craft_options: Signal<Arc<[CraftOption]>>,
    cx_options_error: Option<String>,
    bc_options_error: Option<String>,
    options_loading: bool,
    connected: bool,
    on_retry_options: EventHandler<()>,
    watchlist: WatchlistHandle,
    on_navigate: EventHandler<MarketNavTarget>,
    on_delete: EventHandler<u64>,
    onclose: EventHandler<()>,
) -> Element {
    let cur = form();
    let mut picker_active_idx = use_signal(|| 0usize);
    let is_edit = matches!(mode, PaneMode::Edit(_));
    let title = if is_edit {
        if cur.label.trim().is_empty() {
            "Edit Alert".to_owned()
        } else {
            cur.label.clone()
        }
    } else {
        "New Alert".to_owned()
    };

    let mut stats = Vec::new();
    if let Some(ref st) = live_status {
        stats.push(WindowStat {
            label: "Live".to_owned(),
            value: st.reading.clone(),
        });
    }
    if let Some(ref existing) = existing_rule {
        stats.push(WindowStat {
            label: "Re-arm".to_owned(),
            value: existing.rearm.short_label(),
        });
    }

    let matching_markets_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if form().kind == WatchRuleKind::BestCraft {
            return Arc::from([]);
        }
        let opts = market_options();
        let pq = picker_query.committed_value().trim().to_ascii_lowercase();
        let indices: Vec<usize> = opts
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                pq.is_empty()
                    || m.item.to_ascii_lowercase().contains(&pq)
                    || m.pricing.to_ascii_lowercase().contains(&pq)
            })
            .take(PICKER_MAX_RESULTS)
            .map(|(i, _)| i)
            .collect();
        Arc::from(indices)
    });
    let matching_crafts_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if form().kind != WatchRuleKind::BestCraft {
            return Arc::from([]);
        }
        let opts = craft_options();
        let pq = picker_query.committed_value().trim().to_ascii_lowercase();
        let indices: Vec<usize> = opts
            .iter()
            .enumerate()
            .filter(|(_, c)| pq.is_empty() || c.label.to_ascii_lowercase().contains(&pq))
            .take(PICKER_MAX_RESULTS)
            .map(|(i, _)| i)
            .collect();
        Arc::from(indices)
    });
    let all_markets = market_options();
    let all_crafts = craft_options();
    let matching_market_indices = matching_markets_memo();
    let matching_craft_indices = matching_crafts_memo();
    let matching_markets: Vec<MarketOption> = matching_market_indices
        .iter()
        .filter_map(|&idx| all_markets.get(idx).cloned())
        .collect();
    let matching_crafts: Vec<CraftOption> = matching_craft_indices
        .iter()
        .filter_map(|&idx| all_crafts.get(idx).cloned())
        .collect();
    let picker_draft = picker_query.draft_value();

    let mut submit_rule = {
        let wl = watchlist.clone();
        let lg = league.clone();
        let existing_clone = existing_rule.clone();
        move |()| {
            let snapshot = form.peek().clone();
            let (label, condition) = match snapshot.build_condition(game) {
                Ok(pair) => pair,
                Err(msg) => {
                    let field_id = watchlist_error_field_id(snapshot.kind, msg);
                    form_error.set(Some((Some(field_id), msg.to_owned())));
                    focus_dom_field(field_id);
                    return;
                }
            };
            let rearm = snapshot.rearm.to_rearm();
            match mode {
                PaneMode::Create => {
                    let rule = WatchlistRule {
                        id: 0,
                        game,
                        realm: Realm::Pc,
                        league: lg.clone(),
                        enabled: true,
                        label: label.clone(),
                        icon: snapshot.icon.clone(),
                        condition,
                        rearm,
                        created_at: Utc::now().timestamp(),
                        last_triggered_at: None,
                        last_triggered_key: None,
                        condition_was_met: false,
                        revision: 0,
                    };
                    match wl.add_rule(rule) {
                        Ok(_) => {
                            form_error.set(None);
                            wl.emit_saved_toast(&label, false);
                            onclose.call(());
                        }
                        Err(msg) => form_error.set(Some((None, msg.to_owned()))),
                    }
                }
                PaneMode::Edit(id) => {
                    let prev = existing_clone.clone();
                    let updated = WatchlistRule {
                        id,
                        game: prev.as_ref().map_or(game, |r| r.game),
                        realm: prev.as_ref().map_or(Realm::Pc, |r| r.realm),
                        league: prev
                            .as_ref()
                            .map_or_else(|| lg.clone(), |r| r.league.clone()),
                        enabled: prev.as_ref().is_none_or(|r| r.enabled),
                        label: label.clone(),
                        icon: snapshot.icon.clone(),
                        condition,
                        rearm,
                        created_at: prev
                            .as_ref()
                            .map_or_else(|| Utc::now().timestamp(), |r| r.created_at),
                        last_triggered_at: prev.as_ref().and_then(|r| r.last_triggered_at),
                        last_triggered_key: prev
                            .as_ref()
                            .and_then(|r| r.last_triggered_key.clone()),
                        condition_was_met: prev.as_ref().is_some_and(|r| r.condition_was_met),
                        revision: prev.as_ref().map_or(0, |r| r.revision),
                    };
                    match wl.update_rule(updated) {
                        Ok(()) => {
                            form_error.set(None);
                            wl.emit_saved_toast(&label, true);
                            onclose.call(());
                        }
                        Err(msg) => form_error.set(Some((None, msg.to_owned()))),
                    }
                }
                PaneMode::Closed => {}
            }
        }
    };

    let nav_existing = existing_rule.as_ref().map(rule_nav_target);
    let cur_err = form_error();
    let err_field = cur_err.as_ref().and_then(|(f, _)| *f);
    let err_text = cur_err.as_ref().map(|(_, m)| m.clone());
    let has_field_err = |id: &str| err_field == Some(id);
    let err_id_for = |id: &str| has_field_err(id).then_some("wl-form-err");

    let cur_craft_active = if matching_crafts.is_empty() {
        0
    } else {
        picker_active_idx().min(matching_crafts.len() - 1)
    };
    let cur_market_active = if matching_markets.is_empty() {
        0
    } else {
        picker_active_idx().min(matching_markets.len() - 1)
    };
    let craft_active_opt_id =
        (!matching_crafts.is_empty()).then(|| format!("wl-craft-opt-{cur_craft_active}"));
    let market_active_opt_id =
        (!matching_markets.is_empty()).then(|| format!("wl-market-opt-{cur_market_active}"));
    let crafts_for_key = matching_crafts.clone();
    let markets_for_key = matching_markets.clone();

    rsx! {
        DetailPane {
            title,
            swap_key: Some(format!("wl-{mode:?}")),
            phase,
            stats,
            onclose,

            form {
                class: "space-y-4",
                novalidate: true,
                onsubmit: move |ev| {
                    ev.prevent_default();
                    submit_rule(());
                },

            FieldErrorBanner {
                id: Some("wl-form-err".to_owned()),
                error: err_text,
            }

            // Rule Type
            section { class: "space-y-2.5",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Alert Type" }
                    div { class: "rule-taper" }
                }
                div { class: "seg w-full justify-between", role: "group", aria_label: "Alert type",
                    for k in WatchRuleKind::ALL {
                        {
                            let pressed = cur.kind == k;
                            let opts_for_switch = market_options;
                            rsx! {
                                button {
                                    key: "{k.label()}",
                                    r#type: "button",
                                    class: "seg-btn flex-1 justify-center",
                                    aria_pressed: pressed.to_string(),
                                    onclick: move |_| {
                                        let mut next = form.peek().clone();
                                        let prev_kind = next.kind;
                                        if prev_kind == k {
                                            return;
                                        }
                                        next.kind = k;
                                        if k != WatchRuleKind::Shock {
                                            next.shock_wildcard = false;
                                        }
                                        let crossing_domain = (prev_kind == WatchRuleKind::BestCraft)
                                            != (k == WatchRuleKind::BestCraft);
                                        if crossing_domain {
                                            next.market_id = None;
                                            next.craft_id.clear();
                                            next.label.clear();
                                            next.pricing_label.clear();
                                            next.icon = None;
                                            base_unit_for_game(game).clone_into(&mut next.unit);
                                        }
                                        next.threshold_input.clear();
                                        next.shock_score_input.clear();
                                        next.shock_div_input.clear();
                                        next.spread_min_input.clear();
                                        next.craft_min_input.clear();
                                        if k == WatchRuleKind::ExchangeRate {
                                            let opts_guard = opts_for_switch.read();
                                            if let Some(opt) = next
                                                .market_id
                                                .and_then(|mid| opts_guard.iter().find(|m| m.market_id == mid))
                                            {
                                                next.unit.clone_from(&opt.unit);
                                                if let Some(p) = opt.traded.or(opt.best) {
                                                    next.threshold_input = format_input_number(p);
                                                }
                                            } else {
                                                next.unit = infer_unit_from_pricing_label(
                                                    &next.pricing_label,
                                                    base_unit_for_game(game),
                                                );
                                            }
                                        }
                                        picker_query.set(String::new());
                                        picker_active_idx.set(0);
                                        form.set(next);
                                        form_error.set(None);
                                    },
                                    "{k.label()}"
                                }
                            }
                        }
                    }
                }
            }

            // Target Picker
            section { class: "space-y-2.5",
                div { class: "space-y-1",
                    div { class: "flex items-center justify-between gap-2",
                        h3 { class: "label-sc",
                            if cur.kind == WatchRuleKind::BestCraft { "Craft" } else { "Market" }
                        }
                        if cur.kind == WatchRuleKind::Shock {
                            button {
                                r#type: "button",
                                class: "pill-toggle",
                                aria_pressed: cur.shock_wildcard.to_string(),
                                onclick: move |_| {
                                    let mut next = form.peek().clone();
                                    next.shock_wildcard = !next.shock_wildcard;
                                    if next.shock_wildcard {
                                        next.market_id = None;
                                        next.icon = None;
                                    }
                                    form.set(next);
                                    form_error.set(None);
                                },
                                "Any market"
                            }
                        }
                    }
                    div { class: "rule-taper" }
                }

                if cur.kind == WatchRuleKind::Shock && cur.shock_wildcard {
                    div { class: "space-y-1.5",
                        label { class: "label-sc block", r#for: "wl-shock-pricing", "Pricing filter (optional)" }
                        input {
                            id: "wl-shock-pricing",
                            r#type: "text",
                            class: "field w-full",
                            placeholder: "Any currency (e.g. Chaos Orb, Divine Orb)",
                            value: "{cur.pricing_label}",
                            oninput: move |ev| {
                                let mut next = form.peek().clone();
                                next.pricing_label = ev.value();
                                form.set(next);
                                form_error.set(None);
                            },
                        }
                    }
                } else if cur.kind == WatchRuleKind::BestCraft {
                    div { class: "space-y-2",
                        if !cur.craft_id.is_empty() {
                            div { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2",
                                span { class: "truncate text-sm font-medium text-value", "{cur.label}" }
                                span { class: "nums shrink-0 text-xs text-muted", "{cur.unit}" }
                            }
                        }
                        input {
                            id: "wl-craft-picker",
                            r#type: "search",
                            role: "combobox",
                            aria_expanded: (!matching_crafts.is_empty()).to_string(),
                            aria_controls: (!matching_crafts.is_empty()).then_some("wl-craft-listbox"),
                            aria_activedescendant: craft_active_opt_id.as_deref(),
                            aria_autocomplete: "list",
                            aria_invalid: has_field_err("wl-craft-picker").to_string(),
                            aria_describedby: err_id_for("wl-craft-picker"),
                            class: if has_field_err("wl-craft-picker") {
                                "field field-error w-full"
                            } else {
                                "field w-full"
                            },
                            placeholder: "Search Best Crafts…",
                            aria_label: "Search Best Crafts",
                            value: "{picker_draft}",
                            oninput: move |ev| {
                                picker_query.set(ev.value());
                                picker_active_idx.set(0);
                                form_error.set(None);
                            },
                            onkeydown: move |ev| match ev.key() {
                                Key::ArrowDown if !crafts_for_key.is_empty() => {
                                    ev.prevent_default();
                                    let next = (*picker_active_idx.peek() + 1) % crafts_for_key.len();
                                    picker_active_idx.set(next);
                                }
                                Key::ArrowUp if !crafts_for_key.is_empty() => {
                                    ev.prevent_default();
                                    let len = crafts_for_key.len();
                                    let cur_i = (*picker_active_idx.peek()).min(len - 1);
                                    picker_active_idx.set(if cur_i == 0 { len - 1 } else { cur_i - 1 });
                                }
                                Key::Enter => {
                                    ev.prevent_default();
                                    let draft = picker_query.draft.peek().clone();
                                    let selected_opt = if draft != *picker_query.committed.peek() {
                                        picker_query.set_immediate(draft.clone());
                                        let q_live = draft.trim().to_ascii_lowercase();
                                        let opts_guard = craft_options.peek();
                                        let live_matches: Vec<&CraftOption> = opts_guard
                                            .iter()
                                            .filter(|c| {
                                                q_live.is_empty()
                                                    || c.label
                                                        .to_ascii_lowercase()
                                                        .contains(&q_live)
                                            })
                                            .take(60)
                                            .collect();
                                        if live_matches.is_empty() {
                                            None
                                        } else {
                                            let idx = (*picker_active_idx.peek())
                                                .min(live_matches.len() - 1);
                                            Some(live_matches[idx].clone())
                                        }
                                    } else if !crafts_for_key.is_empty() {
                                        let idx = (*picker_active_idx.peek())
                                            .min(crafts_for_key.len() - 1);
                                        Some(crafts_for_key[idx].clone())
                                    } else {
                                        None
                                    };
                                    if let Some(opt_clone) = selected_opt {
                                        let mut next = form.peek().clone();
                                        next.craft_id.clone_from(&opt_clone.craft_id);
                                        next.label.clone_from(&opt_clone.label);
                                        next.unit.clone_from(&opt_clone.unit);
                                        next.icon = None;
                                        if next.craft_min_input.trim().is_empty()
                                            && opt_clone.profit.is_finite()
                                            && opt_clone.profit > 0.0
                                        {
                                            next.craft_min_input = format_input_number(opt_clone.profit);
                                        }
                                        form.set(next);
                                        form_error.set(None);
                                    }
                                }
                                Key::Escape if !picker_query.draft.peek().is_empty() => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    picker_query.clear();
                                    picker_active_idx.set(0);
                                }
                                _ => {}
                            },
                        }
                        if options_loading && matching_crafts.is_empty() {
                            div { class: "text-xs text-faint py-2", "Loading crafts…" }
                        } else if let Some(ref err) = bc_options_error
                            && matching_crafts.is_empty()
                        {
                            div { class: "flex items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                                span { class: "min-w-0 truncate", title: "{err}", "{err}" }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm shrink-0",
                                    onclick: move |_| on_retry_options.call(()),
                                    "Retry"
                                }
                            }
                        } else if !matching_crafts.is_empty() {
                            div {
                                id: "wl-craft-listbox",
                                role: "listbox",
                                aria_label: "Matching Best Crafts",
                                class: "max-h-44 overflow-y-auto rounded-sm border border-line bg-sunken divide-y divide-line",
                                for (opt_idx, opt) in matching_crafts.iter().enumerate() {
                                    {
                                        let selected = cur.craft_id == opt.craft_id;
                                        let active_opt = opt_idx == cur_craft_active;
                                        let opt_clone = opt.clone();
                                        rsx! {
                                            button {
                                                id: "wl-craft-opt-{opt_idx}",
                                                key: "{opt.craft_id}",
                                                r#type: "button",
                                                role: "option",
                                                aria_selected: selected.to_string(),
                                                "data-highlighted": active_opt.to_string(),
                                                class: "router-picker-opt text-xs",
                                                onmouseenter: move |_| picker_active_idx.set(opt_idx),
                                                onclick: move |_| {
                                                    let mut next = form.peek().clone();
                                                    next.craft_id.clone_from(&opt_clone.craft_id);
                                                    next.label.clone_from(&opt_clone.label);
                                                    next.unit.clone_from(&opt_clone.unit);
                                                    next.icon = None;
                                                    if next.craft_min_input.trim().is_empty()
                                                        && opt_clone.profit.is_finite()
                                                        && opt_clone.profit > 0.0
                                                    {
                                                        next.craft_min_input = format_input_number(opt_clone.profit);
                                                    }
                                                    form.set(next);
                                                    form_error.set(None);
                                                },
                                                span { class: "truncate", "{opt.label}" }
                                                span { class: "nums shrink-0 text-profit",
                                                    "{format_signed(opt.profit)} {opt.unit}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if !connected && craft_options.read().is_empty() {
                            div { class: "rounded-sm border border-line bg-sunken px-3 py-2 text-xs text-muted",
                                "Avarum server is unavailable. Live crafts cannot be browsed offline."
                            }
                        } else if !picker_query.committed_value().trim().is_empty() {
                            div { class: "flex items-center justify-between gap-2 rounded-sm border border-line bg-sunken px-3 py-2 text-xs text-muted",
                                span { "No matching crafts." }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        picker_query.clear();
                                        picker_active_idx.set(0);
                                    },
                                    "Clear"
                                }
                            }
                        }
                    }
                } else {
                    div { class: "space-y-2",
                        if cur.market_id.is_some() && !cur.label.is_empty() {
                            div { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2",
                                span { class: "truncate text-sm font-medium text-value", "{cur.label}" }
                                span { class: "shrink-0 text-xs text-muted", "{cur.pricing_label}" }
                            }
                        }
                        input {
                            id: "wl-market-picker",
                            r#type: "search",
                            role: "combobox",
                            aria_expanded: (!matching_markets.is_empty()).to_string(),
                            aria_controls: (!matching_markets.is_empty()).then_some("wl-market-listbox"),
                            aria_activedescendant: market_active_opt_id.as_deref(),
                            aria_autocomplete: "list",
                            aria_invalid: has_field_err("wl-market-picker").to_string(),
                            aria_describedby: err_id_for("wl-market-picker"),
                            class: if has_field_err("wl-market-picker") {
                                "field field-error w-full"
                            } else {
                                "field w-full"
                            },
                            placeholder: "Search Exchange markets…",
                            aria_label: "Search Exchange markets",
                            value: "{picker_draft}",
                            oninput: move |ev| {
                                picker_query.set(ev.value());
                                picker_active_idx.set(0);
                                form_error.set(None);
                            },
                            onkeydown: move |ev| match ev.key() {
                                Key::ArrowDown if !markets_for_key.is_empty() => {
                                    ev.prevent_default();
                                    let next = (*picker_active_idx.peek() + 1) % markets_for_key.len();
                                    picker_active_idx.set(next);
                                }
                                Key::ArrowUp if !markets_for_key.is_empty() => {
                                    ev.prevent_default();
                                    let len = markets_for_key.len();
                                    let cur_i = (*picker_active_idx.peek()).min(len - 1);
                                    picker_active_idx.set(if cur_i == 0 { len - 1 } else { cur_i - 1 });
                                }
                                Key::Enter => {
                                    ev.prevent_default();
                                    let draft = picker_query.draft.peek().clone();
                                    let selected_opt = if draft != *picker_query.committed.peek() {
                                        picker_query.set_immediate(draft.clone());
                                        let q_live = draft.trim().to_ascii_lowercase();
                                        let opts_guard = market_options.peek();
                                        let live_matches: Vec<&MarketOption> = opts_guard
                                            .iter()
                                            .filter(|m| {
                                                q_live.is_empty()
                                                    || m.item
                                                        .to_ascii_lowercase()
                                                        .contains(&q_live)
                                                    || m.pricing
                                                        .to_ascii_lowercase()
                                                        .contains(&q_live)
                                            })
                                            .take(60)
                                            .collect();
                                        if live_matches.is_empty() {
                                            None
                                        } else {
                                            let idx = (*picker_active_idx.peek())
                                                .min(live_matches.len() - 1);
                                            Some(live_matches[idx].clone())
                                        }
                                    } else if !markets_for_key.is_empty() {
                                        let idx = (*picker_active_idx.peek())
                                            .min(markets_for_key.len() - 1);
                                        Some(markets_for_key[idx].clone())
                                    } else {
                                        None
                                    };
                                    if let Some(opt_clone) = selected_opt {
                                        let mut next = form.peek().clone();
                                        next.market_id = Some(opt_clone.market_id);
                                        next.label.clone_from(&opt_clone.item);
                                        next.pricing_label.clone_from(&opt_clone.pricing);
                                        next.unit.clone_from(&opt_clone.unit);
                                        next.icon.clone_from(&opt_clone.icon);
                                        if next.threshold_input.trim().is_empty()
                                            && let Some(p) = opt_clone.traded.or(opt_clone.best)
                                        {
                                            next.threshold_input = format_input_number(p);
                                        }
                                        form.set(next);
                                        form_error.set(None);
                                    }
                                }
                                Key::Escape if !picker_query.draft.peek().is_empty() => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    picker_query.clear();
                                    picker_active_idx.set(0);
                                }
                                _ => {}
                            },
                        }
                        if options_loading && matching_markets.is_empty() {
                            div { class: "text-xs text-faint py-2", "Loading markets…" }
                        } else if let Some(ref err) = cx_options_error
                            && matching_markets.is_empty()
                        {
                            div { class: "flex items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                                span { class: "min-w-0 truncate", title: "{err}", "{err}" }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm shrink-0",
                                    onclick: move |_| on_retry_options.call(()),
                                    "Retry"
                                }
                            }
                        } else if !matching_markets.is_empty() {
                            div {
                                id: "wl-market-listbox",
                                role: "listbox",
                                aria_label: "Matching Exchange markets",
                                class: "max-h-44 overflow-y-auto rounded-sm border border-line bg-sunken divide-y divide-line",
                                for (opt_idx, opt) in matching_markets.iter().enumerate() {
                                    {
                                        let selected = cur.market_id == Some(opt.market_id);
                                        let active_opt = opt_idx == cur_market_active;
                                        let opt_clone = opt.clone();
                                        let price_txt = opt.traded.or(opt.best).map(|v| {
                                            format!("{} {}", format_amount(v), opt.unit)
                                        });
                                        rsx! {
                                            button {
                                                id: "wl-market-opt-{opt_idx}",
                                                key: "{opt.market_id}",
                                                r#type: "button",
                                                role: "option",
                                                aria_selected: selected.to_string(),
                                                "data-highlighted": active_opt.to_string(),
                                                class: "router-picker-opt text-xs",
                                                onmouseenter: move |_| picker_active_idx.set(opt_idx),
                                                onclick: move |_| {
                                                    let mut next = form.peek().clone();
                                                    next.market_id = Some(opt_clone.market_id);
                                                    next.label.clone_from(&opt_clone.item);
                                                    next.pricing_label.clone_from(&opt_clone.pricing);
                                                    next.unit.clone_from(&opt_clone.unit);
                                                    next.icon.clone_from(&opt_clone.icon);
                                                    if next.threshold_input.trim().is_empty()
                                                        && let Some(p) = opt_clone.traded.or(opt_clone.best)
                                                    {
                                                        next.threshold_input = format_input_number(p);
                                                    }
                                                    form.set(next);
                                                    form_error.set(None);
                                                },
                                                div { class: "flex min-w-0 items-center gap-1.5",
                                                    span { class: "truncate text-value", "{opt.item}" }
                                                    span { class: "shrink-0 text-faint", "· {opt.pricing}" }
                                                }
                                                if let Some(p) = price_txt {
                                                    span { class: "nums shrink-0 text-muted", "{p}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if !connected && market_options.read().is_empty() {
                            div { class: "rounded-sm border border-line bg-sunken px-3 py-2 text-xs text-muted",
                                "Avarum server is unavailable. Live markets cannot be browsed offline."
                            }
                        } else if !picker_query.committed_value().trim().is_empty() {
                            div { class: "flex items-center justify-between gap-2 rounded-sm border border-line bg-sunken px-3 py-2 text-xs text-muted",
                                span { "No matching markets." }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        picker_query.clear();
                                        picker_active_idx.set(0);
                                    },
                                    "Clear"
                                }
                            }
                        }
                    }
                }
            }

            // Condition Parameters
            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Trigger" }
                    div { class: "rule-taper" }
                }

                match cur.kind {
                    WatchRuleKind::ExchangeRate => rsx! {
                        div { class: "grid grid-cols-1 gap-2.5 xl:grid-cols-2",
                            div { class: "space-y-1",
                                span { class: "label-sc block", "Rate" }
                                div { class: "seg w-full", role: "group", aria_label: "Exchange rate metric",
                                    for m in ExchangeRateMetric::ALL {
                                        button {
                                            key: "{m.label()}",
                                            r#type: "button",
                                            class: "seg-btn flex-1 justify-center",
                                            aria_pressed: (cur.rate_metric == m).to_string(),
                                            onclick: move |_| {
                                                let mut next = form.peek().clone();
                                                next.rate_metric = m;
                                                form.set(next);
                                            },
                                            "{m.label()}"
                                        }
                                    }
                                }
                            }
                            div { class: "space-y-1",
                                span { class: "label-sc block", "Direction" }
                                div { class: "seg w-full", role: "group", aria_label: "Threshold direction",
                                    button {
                                        r#type: "button",
                                        class: "seg-btn flex-1 justify-center",
                                        aria_pressed: (cur.direction == ThresholdDirection::AtOrBelow).to_string(),
                                        onclick: move |_| {
                                            let mut next = form.peek().clone();
                                            next.direction = ThresholdDirection::AtOrBelow;
                                            form.set(next);
                                        },
                                        "≤ Below"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "seg-btn flex-1 justify-center",
                                        aria_pressed: (cur.direction == ThresholdDirection::AtOrAbove).to_string(),
                                        onclick: move |_| {
                                            let mut next = form.peek().clone();
                                            next.direction = ThresholdDirection::AtOrAbove;
                                            form.set(next);
                                        },
                                        "≥ Above"
                                    }
                                }
                            }
                        }
                        div { class: "space-y-1",
                            label { class: "label-sc block", r#for: "wl-rate-target",
                                "Target ({cur.unit})"
                            }
                            input {
                                id: "wl-rate-target",
                                r#type: "text",
                                inputmode: "decimal",
                                aria_invalid: has_field_err("wl-rate-target").to_string(),
                                aria_describedby: err_id_for("wl-rate-target"),
                                class: if has_field_err("wl-rate-target") {
                                    "field field-error nums w-full"
                                } else {
                                    "field nums w-full"
                                },
                                placeholder: "e.g. 150",
                                value: "{cur.threshold_input}",
                                oninput: move |ev| {
                                    let mut next = form.peek().clone();
                                    next.threshold_input = ev.value();
                                    form.set(next);
                                    form_error.set(None);
                                },
                            }
                        }
                    },
                    WatchRuleKind::Shock => rsx! {
                        div { class: "space-y-1",
                            span { class: "label-sc block", "Direction" }
                            div { class: "seg w-full", role: "group", aria_label: "Shock direction",
                                for sk in ShockWatchKind::ALL {
                                    button {
                                        key: "{sk.label()}",
                                        r#type: "button",
                                        class: "seg-btn flex-1 justify-center",
                                        aria_pressed: (cur.shock_kind == sk).to_string(),
                                        onclick: move |_| {
                                            let mut next = form.peek().clone();
                                            next.shock_kind = sk;
                                            form.set(next);
                                        },
                                        "{sk.label()}"
                                    }
                                }
                            }
                        }
                        div { class: "grid grid-cols-1 gap-2.5 xl:grid-cols-2",
                            div { class: "space-y-1",
                                label { class: "label-sc block", r#for: "wl-shock-score", "Min Score" }
                                input {
                                    id: "wl-shock-score",
                                    r#type: "text",
                                    inputmode: "decimal",
                                    aria_invalid: has_field_err("wl-shock-score").to_string(),
                                    aria_describedby: err_id_for("wl-shock-score"),
                                    class: if has_field_err("wl-shock-score") {
                                        "field field-error nums w-full"
                                    } else {
                                        "field nums w-full"
                                    },
                                    placeholder: if cur.shock_wildcard { "6" } else { "Any" },
                                    value: "{cur.shock_score_input}",
                                    oninput: move |ev| {
                                        let mut next = form.peek().clone();
                                        next.shock_score_input = ev.value();
                                        form.set(next);
                                        form_error.set(None);
                                    },
                                }
                            }
                            div { class: "space-y-1",
                                label { class: "label-sc block", r#for: "wl-shock-div", "Min 4h Div" }
                                input {
                                    id: "wl-shock-div",
                                    r#type: "text",
                                    inputmode: "decimal",
                                    aria_invalid: has_field_err("wl-shock-div").to_string(),
                                    aria_describedby: err_id_for("wl-shock-div"),
                                    class: if has_field_err("wl-shock-div") {
                                        "field field-error nums w-full"
                                    } else {
                                        "field nums w-full"
                                    },
                                    placeholder: if cur.shock_wildcard { "10" } else { "Any" },
                                    value: "{cur.shock_div_input}",
                                    oninput: move |ev| {
                                        let mut next = form.peek().clone();
                                        next.shock_div_input = ev.value();
                                        form.set(next);
                                        form_error.set(None);
                                    },
                                }
                            }
                        }
                    },
                    WatchRuleKind::SwingWindow => rsx! {
                        div { class: "grid grid-cols-1 gap-2.5 xl:grid-cols-2",
                            div { class: "space-y-1",
                                span { class: "label-sc block", "Cadence" }
                                div { class: "seg w-full", role: "group", aria_label: "Swing cadence",
                                    for cad in [SwingCadence::Daily, SwingCadence::Weekly] {
                                        button {
                                            key: "{cad.label()}",
                                            r#type: "button",
                                            class: "seg-btn flex-1 justify-center",
                                            aria_pressed: (cur.swing_cadence == cad).to_string(),
                                            onclick: move |_| {
                                                let mut next = form.peek().clone();
                                                next.swing_cadence = cad;
                                                form.set(next);
                                            },
                                            "{cad.label()}"
                                        }
                                    }
                                }
                            }
                            div { class: "space-y-1",
                                span { class: "label-sc block", "Timing" }
                                div { class: "seg w-full", role: "group", aria_label: "Swing alert timing",
                                    for t in [SwingAlertTiming::HeadsUp1h, SwingAlertTiming::OnOpen] {
                                        button {
                                            key: "{t.label()}",
                                            r#type: "button",
                                            class: "seg-btn flex-1 justify-center",
                                            aria_pressed: (cur.swing_timing == t).to_string(),
                                            onclick: move |_| {
                                                let mut next = form.peek().clone();
                                                next.swing_timing = t;
                                                form.set(next);
                                            },
                                            "{t.label()}"
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "space-y-1",
                            span { class: "label-sc block", "Window" }
                            div { class: "seg w-full", role: "group", aria_label: "Swing window side",
                                for side in SwingSide::ALL {
                                    button {
                                        key: "{side.label()}",
                                        r#type: "button",
                                        class: "seg-btn flex-1 justify-center",
                                        aria_pressed: (cur.swing_side == side).to_string(),
                                        onclick: move |_| {
                                            let mut next = form.peek().clone();
                                            next.swing_side = side;
                                            form.set(next);
                                        },
                                        "{side.label()}"
                                    }
                                }
                            }
                        }
                    },
                    WatchRuleKind::Spread => rsx! {
                        div { class: "space-y-1",
                            span { class: "label-sc block", "Metric" }
                            div { class: "seg w-full", role: "group", aria_label: "Spread watch metric",
                                for m in SpreadWatchMetric::ALL {
                                    button {
                                        key: "{m.label()}",
                                        r#type: "button",
                                        class: "seg-btn flex-1 justify-center",
                                        aria_pressed: (cur.spread_metric == m).to_string(),
                                        onclick: move |_| {
                                            let mut next = form.peek().clone();
                                            next.spread_metric = m;
                                            form.set(next);
                                        },
                                        "{m.label()}"
                                    }
                                }
                            }
                        }
                        div { class: "space-y-1",
                            label { class: "label-sc block", r#for: "wl-spread-min",
                                "Minimum ({cur.spread_metric.unit()})"
                            }
                            input {
                                id: "wl-spread-min",
                                r#type: "text",
                                inputmode: "decimal",
                                aria_invalid: has_field_err("wl-spread-min").to_string(),
                                aria_describedby: err_id_for("wl-spread-min"),
                                class: if has_field_err("wl-spread-min") {
                                    "field field-error nums w-full"
                                } else {
                                    "field nums w-full"
                                },
                                placeholder: "e.g. 12",
                                value: "{cur.spread_min_input}",
                                oninput: move |ev| {
                                    let mut next = form.peek().clone();
                                    next.spread_min_input = ev.value();
                                    form.set(next);
                                    form_error.set(None);
                                },
                            }
                        }
                        Checkbox {
                            label: "Skip thin liquidity".to_owned(),
                            checked: cur.spread_skip_thin,
                            onchange: move |v| {
                                let mut next = form.peek().clone();
                                next.spread_skip_thin = v;
                                form.set(next);
                            },
                        }
                    },
                    WatchRuleKind::BestCraft => rsx! {
                        div { class: "space-y-1",
                            span { class: "label-sc block", "Metric" }
                            div { class: "seg w-full", role: "group", aria_label: "Best Craft watch metric",
                                for m in CraftWatchMetric::ALL {
                                    button {
                                        key: "{m.label()}",
                                        r#type: "button",
                                        class: "seg-btn flex-1 justify-center",
                                        aria_pressed: (cur.craft_metric == m).to_string(),
                                        onclick: move |_| {
                                            let mut next = form.peek().clone();
                                            next.craft_metric = m;
                                            form.set(next);
                                        },
                                        "{m.label()}"
                                    }
                                }
                            }
                        }
                        div { class: "space-y-1",
                            label { class: "label-sc block", r#for: "wl-craft-min",
                                {
                                    let u = if cur.craft_metric == CraftWatchMetric::MarginPct {
                                        "%"
                                    } else {
                                        cur.unit.as_str()
                                    };
                                    format!("Minimum ({u})")
                                }
                            }
                            input {
                                id: "wl-craft-min",
                                r#type: "text",
                                inputmode: "decimal",
                                aria_invalid: has_field_err("wl-craft-min").to_string(),
                                aria_describedby: err_id_for("wl-craft-min"),
                                class: if has_field_err("wl-craft-min") {
                                    "field field-error nums w-full"
                                } else {
                                    "field nums w-full"
                                },
                                placeholder: "e.g. 30",
                                value: "{cur.craft_min_input}",
                                oninput: move |ev| {
                                    let mut next = form.peek().clone();
                                    next.craft_min_input = ev.value();
                                    form.set(next);
                                    form_error.set(None);
                                },
                            }
                        }
                        Checkbox {
                            label: "Skip thin liquidity".to_owned(),
                            checked: cur.craft_skip_thin,
                            onchange: move |v| {
                                let mut next = form.peek().clone();
                                next.craft_skip_thin = v;
                                form.set(next);
                            },
                        }
                    },
                }
            }

            // Re-arming policy
            section { class: "space-y-2.5",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Re-arm" }
                    div { class: "rule-taper" }
                }
                div { class: "flex flex-wrap gap-1.5", role: "group", aria_label: "Re-arm policy",
                    for preset in RearmPreset::ALL {
                        button {
                            key: "{preset.label()}",
                            r#type: "button",
                            class: "pill-toggle",
                            aria_pressed: (cur.rearm == preset).to_string(),
                            onclick: move |_| {
                                let mut next = form.peek().clone();
                                next.rearm = preset;
                                form.set(next);
                            },
                            "{preset.label()}"
                        }
                    }
                }
            }

            // Actions
            div { class: "flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-line",
                div { class: "flex flex-wrap items-center gap-2",
                    button {
                        r#type: "submit",
                        class: "btn-bronze",
                        if is_edit { "Save Alert" } else { "Add Alert" }
                    }
                    if let Some(target) = nav_existing {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_navigate.call(MarketNavTarget {
                                tool: target.tool,
                                market_id: target.focus_market_id,
                            }),
                            span { "Open Board" }
                            Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                        }
                    }
                }
                if let PaneMode::Edit(id) = mode {
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm text-danger-text",
                        onclick: move |_| on_delete.call(id),
                        "Delete"
                    }
                }
            }
            }
        }
    }
}

/// Builds a default [`WatchlistDraft`] for a market's Exchange rate rule.
pub fn draft_exchange_rate(game: Game, league: &str, row: &BoardRow) -> WatchlistDraft {
    let unit = row.market.pricing_unit().to_owned();
    let threshold = row.traded.or(row.best).or(row.worst).unwrap_or(1.0);
    WatchlistDraft {
        game,
        league: league.to_owned(),
        label: row.market.item.clone(),
        icon: row.market.item_icon.clone(),
        condition: WatchCondition::ExchangeRate {
            market_id: row.market.id,
            pricing_label: row.market.pricing.clone(),
            unit,
            metric: ExchangeRateMetric::Traded,
            direction: ThresholdDirection::AtOrBelow,
            threshold,
        },
        rearm: RearmMode::Repeat {
            cooldown_hours: DEFAULT_COOLDOWN_HOURS,
        },
    }
}

/// Builds a default [`WatchlistDraft`] for a market's Shock rule.
pub fn draft_shock(
    game: Game,
    league: &str,
    market: &avarum_core::exchange::ResolvedMarket,
    shock_kind: ShockWatchKind,
) -> WatchlistDraft {
    WatchlistDraft {
        game,
        league: league.to_owned(),
        label: market.item.clone(),
        icon: market.item_icon.clone(),
        condition: WatchCondition::Shock {
            market_id: Some(market.id),
            pricing_label: Some(market.pricing.clone()),
            shock_kind,
            min_score: None,
            min_divines: None,
        },
        rearm: RearmMode::Repeat {
            cooldown_hours: DEFAULT_COOLDOWN_HOURS,
        },
    }
}

/// Builds a default [`WatchlistDraft`] for a market's seasonal Swing window rule.
pub fn draft_swing(
    game: Game,
    league: &str,
    market: &avarum_core::exchange::ResolvedMarket,
    cadence: SwingCadence,
) -> WatchlistDraft {
    WatchlistDraft {
        game,
        league: league.to_owned(),
        label: market.item.clone(),
        icon: market.item_icon.clone(),
        condition: WatchCondition::SwingWindow {
            market_id: market.id,
            pricing_label: market.pricing.clone(),
            cadence,
            side: SwingSide::Both,
            timing: SwingAlertTiming::HeadsUp1h,
        },
        rearm: RearmMode::Repeat {
            cooldown_hours: DEFAULT_COOLDOWN_HOURS,
        },
    }
}

/// Builds a default [`WatchlistDraft`] for a market's maker Spread rule.
pub fn draft_spread(
    game: Game,
    league: &str,
    row: &avarum_core::spreads::SpreadRow,
) -> WatchlistDraft {
    let pct = (row.spread * 100.0).max(1.0);
    WatchlistDraft {
        game,
        league: league.to_owned(),
        label: row.market.item.clone(),
        icon: row.market.item_icon.clone(),
        condition: WatchCondition::Spread {
            market_id: row.market.id,
            pricing_label: row.market.pricing.clone(),
            metric: SpreadWatchMetric::SpreadPct,
            min_value: (pct * 10.0).round() / 10.0,
            skip_thin: true,
        },
        rearm: RearmMode::Repeat {
            cooldown_hours: DEFAULT_COOLDOWN_HOURS,
        },
    }
}

/// Builds a default [`WatchlistDraft`] for a `Best Crafts` rule.
pub fn draft_best_craft(game: Game, league: &str, row: &CraftRow, unit: &str) -> WatchlistDraft {
    let floor = row.profit.max(1.0);
    WatchlistDraft {
        game,
        league: league.to_owned(),
        label: row.label.clone(),
        icon: None,
        condition: WatchCondition::BestCraft {
            craft_id: row.id.clone(),
            unit: unit.to_owned(),
            metric: CraftWatchMetric::Profit,
            min_value: (floor * 10.0).round() / 10.0,
            skip_thin: true,
        },
        rearm: RearmMode::Repeat {
            cooldown_hours: DEFAULT_COOLDOWN_HOURS,
        },
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::ItemKey;
    use avarum_core::Venue;
    use avarum_core::best_crafts::{CraftKind, CraftVenue};
    use avarum_core::exchange::{ResolvedMarket, RowOutliers};
    use avarum_core::pricing::{Orientation, OrientedStock, PricingCurrency, Side};
    use avarum_core::quotes::GoldCost;
    use avarum_core::spreads::{FarFlags, SpreadRow};

    use super::*;

    fn sample_market(id: i64, item: &str, currency: PricingCurrency) -> ResolvedMarket {
        let pricing = currency.name();
        ResolvedMarket {
            id,
            ggg_id: format!("item-{id}|{pricing}"),
            orientation: Orientation {
                item: format!("Metadata/Items/{id}"),
                pricing: format!("Metadata/Items/Currency/{pricing}"),
                currency: Some(currency),
                side: Side::Quote,
            },
            item: item.to_owned(),
            pricing: pricing.to_owned(),
            item_icon: Some("item.png".to_owned()),
            pricing_icon: None,
        }
    }

    #[test]
    fn format_input_number_preserves_sub_cent_and_fractional_precision() {
        assert_eq!(format_input_number(150.0), "150");
        assert_eq!(format_input_number(12.35), "12.35");
        assert_eq!(format_input_number(0.004), "0.004");
        assert_eq!(format_input_number(0.000_125), "0.000125");
        assert_eq!(format_input_number(f64::NAN), "");
    }

    #[test]
    fn numeric_parsers_and_unit_inference_handle_edge_cases() {
        assert_eq!(parse_positive_input("0.004", "err"), Ok(0.004));
        assert_eq!(parse_positive_input("2,5", "err"), Ok(2.5));
        assert_eq!(parse_positive_input("0", "err"), Err("err"));
        assert_eq!(parse_positive_input("-5", "err"), Err("err"));
        assert_eq!(parse_optional_non_negative("", "err"), Ok(None));
        assert_eq!(parse_optional_non_negative("0", "err"), Ok(Some(0.0)));
        assert_eq!(parse_optional_non_negative("-1", "err"), Err("err"));

        assert_eq!(infer_unit_from_pricing_label("Divine Orb", "c"), "div");
        assert_eq!(infer_unit_from_pricing_label("Chaos Orb", "ex"), "c");
        assert_eq!(infer_unit_from_pricing_label("Exalted Orb", "c"), "ex");
        assert_eq!(infer_unit_from_pricing_label("", "ex"), "ex");
    }

    #[test]
    fn rate_shock_and_swing_drafts_preserve_sub_cent_and_divine_units() {
        let div_market = sample_market(12, "Ancient Orb", PricingCurrency::Divine);
        let board_row = BoardRow {
            market: div_market.clone(),
            hour: 1_700_003_600,
            best: Some(0.0042),
            worst: Some(0.0038),
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 100,
            item_volume: 25_000,
            traded: Some(0.004),
        };

        let rate_draft = draft_exchange_rate(Game::Poe1, "Mirage", &board_row);
        let form = RuleFormState::from_draft(&rate_draft);
        assert_eq!(form.threshold_input, "0.004");
        assert_eq!(form.unit, "div");
        let (label, cond) = form.build_condition(Game::Poe1).unwrap();
        assert_eq!(label, "Ancient Orb");
        assert!(matches!(
            cond,
            WatchCondition::ExchangeRate {
                market_id: 12,
                threshold,
                ref unit,
                ..
            } if (threshold - 0.004).abs() < 1.0e-9 && unit == "div"
        ));

        let shock_draft = draft_shock(Game::Poe1, "Mirage", &div_market, ShockWatchKind::Dump);
        let shock_form = RuleFormState::from_draft(&shock_draft);
        assert_eq!(shock_form.unit, "div");
        assert!(shock_form.build_condition(Game::Poe1).is_ok());

        let swing_draft = draft_swing(Game::Poe1, "Mirage", &div_market, SwingCadence::Weekly);
        let swing_form = RuleFormState::from_draft(&swing_draft);
        assert_eq!(swing_form.unit, "div");
        assert!(swing_form.build_condition(Game::Poe1).is_ok());
    }

    #[test]
    fn spread_and_craft_drafts_round_trip_and_preserve_unit_on_switch() {
        let div_market = sample_market(12, "Ancient Orb", PricingCurrency::Divine);
        let spread_row = SpreadRow {
            market: div_market,
            at: 1_700_003_600,
            hour: 1_700_003_600,
            best: 1.2,
            worst: 1.0,
            buy: 1.05,
            sell: 1.18,
            spread: 0.123,
            middle: (0.10, 0.14),
            now: Some(0.12),
            hours: 12,
            held: 10,
            far: FarFlags::default(),
            each: Some(1.0),
            turnover: Some(20.0),
            listed: Some(15.0),
            entry: Some(1.0),
            items: Some(10),
            margin: Some(1.2),
            daily: Some(0.5),
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            day: Vec::new(),
        };
        let spread_draft = draft_spread(Game::Poe1, "Mirage", &spread_row);
        let mut spread_form = RuleFormState::from_draft(&spread_draft);
        assert_eq!(spread_form.unit, "div");
        assert!(spread_form.build_condition(Game::Poe1).is_ok());
        // Switching Spread -> ExchangeRate retains "div" unit.
        spread_form.kind = WatchRuleKind::ExchangeRate;
        spread_form.threshold_input = "1.1".to_owned();
        let (_, switched) = spread_form.build_condition(Game::Poe1).unwrap();
        assert!(matches!(
            switched,
            WatchCondition::ExchangeRate { ref unit, .. } if unit == "div"
        ));

        let craft_row = CraftRow {
            id: "gem:vaal:empower".to_owned(),
            label: "Vaal Empower".to_owned(),
            providers: vec!["gems".to_owned()],
            venues: vec![Venue::Hideout],
            venue: Venue::Hideout,
            execution_venue: CraftVenue::TradeSite,
            kind: CraftKind::Stochastic,
            depth: 1,
            from: ItemKey::Destroyed,
            from_name: "Empower".to_owned(),
            ratio: 1,
            to: None,
            to_name: None,
            input_cost: Some(100.0),
            cost: 105.0,
            value: 150.0,
            profit: 45.0,
            margin: 0.42,
            pass_runs: None,
            pass_profit: None,
            pay_chance: 0.5,
            lottery: false,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            thin: false,
            aux: Vec::new(),
            steps: Vec::new(),
            buy_market: None,
            sell_market: None,
            requirements: Vec::new(),
            unique_range: None,
            out_qty: 1,
        };
        let craft_draft = draft_best_craft(Game::Poe1, "Mirage", &craft_row, "c");
        let craft_form = RuleFormState::from_draft(&craft_draft);
        assert!(craft_form.build_condition(Game::Poe1).is_ok());
    }

    #[test]
    fn watchlist_error_field_id_maps_all_rule_kinds() {
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::BestCraft,
                "Choose a Best Crafts recipe first."
            ),
            "wl-craft-picker"
        );
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::ExchangeRate,
                "Choose an Exchange market first."
            ),
            "wl-market-picker"
        );
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::ExchangeRate,
                "Target price must be a positive number."
            ),
            "wl-rate-target"
        );
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::Spread,
                "Minimum spread floor must be greater than zero."
            ),
            "wl-spread-min"
        );
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::BestCraft,
                "Minimum profit or margin must be greater than zero."
            ),
            "wl-craft-min"
        );
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::Shock,
                "Minimum shock score must be 0 or greater."
            ),
            "wl-shock-score"
        );
        assert_eq!(
            watchlist_error_field_id(
                WatchRuleKind::Shock,
                "Minimum 4h Divine turnover must be 0 or greater."
            ),
            "wl-shock-div"
        );
        assert_eq!(
            watchlist_error_field_id(WatchRuleKind::SwingWindow, "Choose a swing market."),
            "wl-market-picker"
        );
    }

    #[test]
    fn sort_watchlist_rules_orders_status_tiers_types_and_armed_cleanly() {
        let mk_rule = |id: u64,
                       label: &str,
                       enabled: bool,
                       triggered_at: Option<i64>,
                       kind: WatchCondition| WatchlistRule {
            id,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            enabled,
            label: label.to_owned(),
            icon: None,
            condition: kind,
            rearm: RearmMode::OneShot,
            created_at: 100,
            last_triggered_at: triggered_at,
            last_triggered_key: None,
            condition_was_met: false,
            revision: 0,
        };
        let cond_rate = WatchCondition::ExchangeRate {
            market_id: 1,
            pricing_label: "Chaos Orb".to_owned(),
            unit: "c".to_owned(),
            metric: ExchangeRateMetric::Traded,
            direction: ThresholdDirection::AtOrBelow,
            threshold: 10.0,
        };
        let cond_spread = WatchCondition::Spread {
            market_id: 2,
            pricing_label: "Chaos Orb".to_owned(),
            metric: SpreadWatchMetric::SpreadPct,
            min_value: 15.0,
            skip_thin: false,
        };

        let mut rules = vec![
            mk_rule(1, "Paused Rule", false, Some(500), cond_rate.clone()),
            mk_rule(2, "Armed Rule", true, None, cond_spread),
            mk_rule(3, "Triggered Rule", true, Some(400), cond_rate.clone()),
            mk_rule(4, "Met Rule", true, None, cond_rate),
        ];
        let mut statuses = std::collections::HashMap::new();
        statuses.insert(
            4,
            RuleLiveStatus {
                met: true,
                available: true,
                reading: "9 c".to_owned(),
                updated_at: Some(1_700_000_000),
            },
        );

        sort_watchlist_rules(
            &mut rules,
            &statuses,
            WatchlistSortCol::Status,
            SortDir::Desc,
        );
        assert_eq!(
            rules.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![4, 3, 2, 1]
        );

        sort_watchlist_rules(&mut rules, &statuses, WatchlistSortCol::Alert, SortDir::Asc);
        assert_eq!(
            rules.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![2, 4, 1, 3]
        );

        sort_watchlist_rules(&mut rules, &statuses, WatchlistSortCol::Armed, SortDir::Asc);
        assert_eq!(rules[0].id, 1);

        sort_watchlist_rules(&mut rules, &statuses, WatchlistSortCol::Type, SortDir::Desc);
        assert_eq!(rules[0].id, 2);
    }
}

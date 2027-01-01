//! Price-aware stash, Menagerie, Map/Waystone, Precursor Tablet, and Sekhema
//! Relic search-box regex builder.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::map_danger::{DangerModConfig, DangerModPreset};
use avarum_core::regex_builder::{
    MAX_SEARCH_REGEX_LEN, MapRollFilters, PresetMatchMode, RELIC_MOD_GROUPS, RegexBuildResult,
    RegexCategory, RegexEntry, RelicBasePreset, RelicExcludePreset, RelicModPreset,
    RelicRollFilters, TABLET_MOD_GROUPS, TabletExcludePreset, TabletModPreset, TabletRollFilters,
    TabletTypePreset, ThresholdUnit, ValueItemStatus, ValueRegexItem, ValueRegexRequest,
    ValueRegexResult, build_map_rolling_regex, build_multi_category_value_regex,
    build_relic_rolling_regex, build_tablet_rolling_regex, compute_fit_threshold,
    dump_tab_categories, escape_poe_regex_literal, format_negated_alternation,
    format_positive_alternation, list_value_categories, smart_default_threshold,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::floor_verify::FloorVerifyHandle;
use crate::format::format_timestamp_freshness;
use crate::notifications::NotificationBus;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info};
use crate::routes::{
    SavedRegexBuilderState, SavedRelicRegexState, SavedTabletRegexState, ToolId, ViewMemoryHandle,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::copy_to_clipboard;
use crate::ui::primitives::{
    BoardErrorState, BoardRefreshErrorBanner, BoardRowAction, BoardSearchInput, BoardSpacerRow,
    CopyStateGlyph, EmptyState, FreshnessNote, LeagueUnavailableState, PriceFigure,
    SEARCH_DEBOUNCE_MS, SkeletonBoard, SortDir, SortableColHead, cmp_f64, use_debounced_query,
    use_virtual_board,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};

const TIGHT_CHAR_WARN_THRESHOLD: usize = 225;

/// Semantic sub-groups covering every [`DangerModPreset`] variant, matching the
/// three clusters in Settings -> Danger Mods.
const DANGER_MOD_GROUPS: &[(&str, &str, &[DangerModPreset])] = &[
    (
        "Damage & Reflect",
        "Damage",
        &[
            DangerModPreset::ElementalReflect,
            DangerModPreset::PhysicalReflect,
            DangerModPreset::ElePenetration,
            DangerModPreset::BurningGround,
        ],
    ),
    (
        "Recovery & Sustain",
        "Recovery & Sustain",
        &[
            DangerModPreset::NoRegen,
            DangerModPreset::NoLeech,
            DangerModPreset::LessRecovery,
            DangerModPreset::LessFlaskCharges,
        ],
    ),
    (
        "Defences & Control",
        "Defences & Control",
        &[
            DangerModPreset::MinusMaxRes,
            DangerModPreset::LessBlock,
            DangerModPreset::TemporalChains,
            DangerModPreset::AvoidAilments,
            DangerModPreset::LessCooldownRecovery,
            DangerModPreset::StealCharges,
        ],
    ),
];

/// Clears danger-mod presets applicable to `game` while preserving presets
/// belonging to the other game (for example PoE 1 reflect/charge-steal on PoE 2).
fn danger_presets_cleared_for_game(
    existing: &[DangerModPreset],
    game: Game,
) -> Vec<DangerModPreset> {
    existing
        .iter()
        .copied()
        .filter(|p| !p.applies_to(game))
        .collect()
}

/// Resets danger-mod presets applicable to `game` to [`DangerModPreset::defaults_for`]
/// while preserving any presets belonging to the other game, in canonical order.
fn danger_presets_defaults_for_game(
    existing: &[DangerModPreset],
    game: Game,
) -> Vec<DangerModPreset> {
    let mut merged = danger_presets_cleared_for_game(existing, game);
    merged.extend(DangerModPreset::defaults_for(game));
    merged.sort();
    merged.dedup();
    merged
}

/// Prevents nested row buttons from bubbling Enter/Space activation to a parent
/// focusable `<tr>` while leaving arrow/Home/End row navigation intact.
fn stop_button_activation_propagation(ev: &KeyboardEvent) {
    if matches!(ev.key(), Key::Enter) || matches!(ev.key(), Key::Character(ref s) if s == " ") {
        ev.stop_propagation();
    }
}

/// Returns the game-filtered danger-mod clusters for Map / Waystone Rolling.
fn danger_groups_for_game(game: Game) -> Vec<(&'static str, Vec<DangerModPreset>)> {
    DANGER_MOD_GROUPS
        .iter()
        .filter_map(|&(poe1_title, poe2_title, presets)| {
            let filtered: Vec<DangerModPreset> = presets
                .iter()
                .copied()
                .filter(|p| p.applies_to(game))
                .collect();
            if filtered.is_empty() {
                None
            } else {
                let heading = if game == Game::Poe1 {
                    poe1_title
                } else {
                    poe2_title
                };
                Some((heading, filtered))
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuilderMode {
    Value,
    MapRolling,
    TabletRolling,
    RelicRolling,
}

impl BuilderMode {
    const fn key(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::MapRolling => "maps",
            Self::TabletRolling => "tablets",
            Self::RelicRolling => "relics",
        }
    }

    fn from_key(key: &str, game: Game) -> Self {
        match (key, game) {
            ("maps", _) => Self::MapRolling,
            ("tablets", Game::Poe2) => Self::TabletRolling,
            ("relics", Game::Poe2) => Self::RelicRolling,
            _ => Self::Value,
        }
    }
}

const fn encode_mode(mode: BuilderMode) -> u8 {
    match mode {
        BuilderMode::Value => 0,
        BuilderMode::MapRolling => 1,
        BuilderMode::TabletRolling => 2,
        BuilderMode::RelicRolling => 3,
    }
}

const fn decode_mode(code: u8, game: Game) -> BuilderMode {
    match (code, game) {
        (1, _) => BuilderMode::MapRolling,
        (2, Game::Poe2) => BuilderMode::TabletRolling,
        (3, Game::Poe2) => BuilderMode::RelicRolling,
        _ => BuilderMode::Value,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueFilter {
    Included,
    BelowMin,
    Overridden,
    All,
}

const fn encode_value_filter(filter: ValueFilter) -> u8 {
    match filter {
        ValueFilter::Included => 0,
        ValueFilter::BelowMin => 1,
        ValueFilter::Overridden => 2,
        ValueFilter::All => 3,
    }
}

const fn decode_value_filter(code: u8) -> ValueFilter {
    match code {
        1 => ValueFilter::BelowMin,
        2 => ValueFilter::Overridden,
        3 => ValueFilter::All,
        _ => ValueFilter::Included,
    }
}

const fn encode_unit(unit: ThresholdUnit) -> u8 {
    match unit {
        ThresholdUnit::Chaos => 0,
        ThresholdUnit::Divine => 1,
        ThresholdUnit::Exalted => 2,
    }
}

const fn decode_unit(code: u8, game: Game) -> ThresholdUnit {
    match (code, game) {
        (1, _) => ThresholdUnit::Divine,
        (2, Game::Poe2) => ThresholdUnit::Exalted,
        (0, _) => ThresholdUnit::Chaos,
        _ => ThresholdUnit::default_for(game),
    }
}

fn toggle_preset<T: Copy + PartialEq>(items: &mut Vec<T>, target: T) {
    if let Some(idx) = items.iter().position(|&x| x == target) {
        items.remove(idx);
    } else {
        items.push(target);
    }
}

/// Toggles a [`TabletModPreset`] in `requires`, automatically removing any
/// conflicting [`TabletExcludePreset`] entries when toggling on.
/// Returns the labels of cleared conflicting excludes (empty if none).
fn toggle_tablet_require(
    requires: &mut Vec<TabletModPreset>,
    excludes: &mut Vec<TabletExcludePreset>,
    target: TabletModPreset,
) -> Vec<&'static str> {
    if let Some(idx) = requires.iter().position(|&x| x == target) {
        requires.remove(idx);
        return Vec::new();
    }
    requires.push(target);
    let mut cleared = Vec::new();
    for &conflict in target.conflicting_excludes() {
        if let Some(idx) = excludes.iter().position(|&x| x == conflict) {
            excludes.remove(idx);
            cleared.push(conflict.label());
        }
    }
    cleared
}

/// Toggles a [`TabletExcludePreset`] in `excludes`, automatically removing any
/// conflicting [`TabletModPreset`] entries when toggling on.
/// Returns the labels of cleared conflicting requires (empty if none).
fn toggle_tablet_exclude(
    requires: &mut Vec<TabletModPreset>,
    excludes: &mut Vec<TabletExcludePreset>,
    target: TabletExcludePreset,
) -> Vec<&'static str> {
    if let Some(idx) = excludes.iter().position(|&x| x == target) {
        excludes.remove(idx);
        return Vec::new();
    }
    excludes.push(target);
    let mut cleared = Vec::new();
    for &conflict in target.conflicting_requires() {
        if let Some(idx) = requires.iter().position(|&x| x == conflict) {
            requires.remove(idx);
            cleared.push(conflict.label());
        }
    }
    cleared
}

/// Toggles a [`RelicModPreset`] in `requires`, automatically removing any
/// conflicting [`RelicExcludePreset`] entries when toggling on.
/// Returns the labels of cleared conflicting excludes (empty if none).
fn toggle_relic_require(
    requires: &mut Vec<RelicModPreset>,
    excludes: &mut Vec<RelicExcludePreset>,
    target: RelicModPreset,
) -> Vec<&'static str> {
    if let Some(idx) = requires.iter().position(|&x| x == target) {
        requires.remove(idx);
        return Vec::new();
    }
    requires.push(target);
    let mut cleared = Vec::new();
    for &conflict in target.conflicting_excludes() {
        if let Some(idx) = excludes.iter().position(|&x| x == conflict) {
            excludes.remove(idx);
            cleared.push(conflict.label());
        }
    }
    cleared
}

/// Toggles a [`RelicExcludePreset`] in `excludes`, automatically removing any
/// conflicting [`RelicModPreset`] entries when toggling on.
/// Returns the labels of cleared conflicting requires (empty if none).
fn toggle_relic_exclude(
    requires: &mut Vec<RelicModPreset>,
    excludes: &mut Vec<RelicExcludePreset>,
    target: RelicExcludePreset,
) -> Vec<&'static str> {
    if let Some(idx) = excludes.iter().position(|&x| x == target) {
        excludes.remove(idx);
        return Vec::new();
    }
    excludes.push(target);
    let mut cleared = Vec::new();
    for &conflict in target.conflicting_requires() {
        if let Some(idx) = requires.iter().position(|&x| x == conflict) {
            requires.remove(idx);
            cleared.push(conflict.label());
        }
    }
    cleared
}

/// Appends any non-empty, case-insensitively deduplicated phrases parsed from
/// `raw` into `existing`, returning `(updated_phrases, changed)`.
fn commit_custom_chips(existing: &[String], raw: &str) -> (Vec<String>, bool) {
    let incoming = DangerModConfig::parse_custom_phrases(raw);
    if incoming.is_empty() {
        return (existing.to_vec(), false);
    }
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = existing.to_vec();
    let mut changed = false;
    for phrase in incoming {
        let key = phrase.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(phrase);
            changed = true;
        }
    }
    (out, changed)
}

/// Splits `raw` at the last comma, committing any completed phrases into
/// `existing` and returning `(updated_phrases, remaining_draft, changed)`.
fn extract_comma_chips(existing: &[String], raw: &str) -> (Vec<String>, String, bool) {
    let Some(last_comma) = raw.rfind(',') else {
        return (existing.to_vec(), raw.to_owned(), false);
    };
    let (completed, tail) = raw.split_at(last_comma);
    let remainder = tail[1..].trim_start().to_owned();
    let (updated, changed) = commit_custom_chips(existing, completed);
    (updated, remainder, changed)
}

/// Removes a single phrase from `existing` (exact match, falling back to
/// case-insensitive match).
fn remove_custom_chip(existing: &[String], phrase: &str) -> Vec<String> {
    let key = phrase.trim().to_ascii_lowercase();
    existing
        .iter()
        .filter(|p| p.trim().to_ascii_lowercase() != key)
        .cloned()
        .collect()
}

/// Formats a list of custom phrases as a comma-separated string for persistence.
fn join_custom_chips(phrases: &[String]) -> String {
    phrases.join(", ")
}

/// Parses a non-negative finite threshold number (blank treated as `0.0`),
/// accepting both dot decimals (`"2.5"`) and single comma decimals (`"2,5"`).
pub fn parse_threshold_input(raw: &str) -> Result<f64, String> {
    let val = match crate::format::parse_decimal_input(raw) {
        Ok(val) => val,
        Err(crate::format::DecimalParseError::Empty) => return Ok(0.0),
        Err(crate::format::DecimalParseError::AmbiguousComma) => {
            return Err("Remove commas for thousands, or use a dot for decimals.".to_owned());
        }
        Err(crate::format::DecimalParseError::Invalid) => {
            return Err("Minimum value must be a number.".to_owned());
        }
    };
    if val < 0.0 {
        return Err("Minimum value must be zero or greater.".to_owned());
    }
    Ok(val)
}

/// Parses an optional whole-number roll bound (`1..=999`) for Map, Waystone,
/// Precursor Tablet, and Sekhema Relic rolling filters. Blank/whitespace
/// returns `Ok(None)`; `"0"`, negative, non-numeric, or `> 999` values return
/// a plain-sentence validation error.
pub fn parse_optional_pct(raw: &str, label: &str) -> Result<Option<u32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| format!("{label} must be between 1 and 999."))?;
    if !(1..=999).contains(&val) {
        return Err(format!("{label} must be between 1 and 999."));
    }
    Ok(Some(val))
}

fn trim_plain_decimal(raw: String) -> String {
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats a finite threshold value as plain ASCII decimal text without
/// thousands commas, trimming trailing fractional zeros (`0.5` -> `"0.5"`,
/// `10.0` -> `"10"`, `1234.5` -> `"1234.5"`).
fn format_preset_value(val: f64) -> String {
    if !val.is_finite() || val <= 0.0 {
        return "0".to_owned();
    }
    let rounded = (val * 100.0).round() / 100.0;
    trim_plain_decimal(format!("{rounded:.2}"))
}

/// Formats a computed cutoff threshold by rounding UP to 2 decimal places as
/// plain ASCII decimal text (no thousands commas, trailing zeros trimmed) so
/// `parse_threshold_input` always succeeds and produces a threshold `>= val`.
fn format_threshold_ceil(val: f64) -> String {
    if !val.is_finite() || val <= 0.0 {
        return "0".to_owned();
    }
    let scaled = val * 100.0;
    let cents = if (scaled - scaled.round()).abs() <= 1.0e-9 {
        scaled.round()
    } else {
        scaled.ceil()
    };
    trim_plain_decimal(format!("{:.2}", cents / 100.0))
}

/// Formats a concise toast confirmation after copying a PoE search regex.
pub fn format_copy_toast(prefix: &str, result: &RegexBuildResult, noun: &str) -> String {
    let count = result.matched.len();
    let base = format!(
        "Copied {prefix} ({count} {noun} · {}/{} chars)",
        result.char_count, MAX_SEARCH_REGEX_LEN
    );
    if result.overflowed {
        format!("{base} · {} omitted", result.overflow.len())
    } else {
        base
    }
}

/// Formats a single result row into a valid paste-ready PoE search snippet,
/// preserving `!` negation for exclusions and `"..."` quoting for tokens
/// containing spaces or leading `!`.
fn format_row_copy_snippet(row: &RegexEntry, mode: BuilderMode) -> String {
    let raw = if row.token.is_empty() {
        let escaped = escape_poe_regex_literal(&row.name.to_lowercase());
        if mode == BuilderMode::Value {
            format!("^{escaped}$")
        } else {
            escaped
        }
    } else {
        row.token.clone()
    };
    if row.negated {
        format_negated_alternation(&[raw])
    } else if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw
    } else {
        format_positive_alternation(&[raw])
    }
}

fn format_value_item_copy_snippet(item: &ValueRegexItem) -> String {
    let raw = match item.token.as_deref() {
        Some(tok) if !tok.is_empty() => tok.to_owned(),
        _ => format!("^{}$", escape_poe_regex_literal(&item.name.to_lowercase())),
    };
    format_positive_alternation(&[raw])
}

fn is_exact_dump_tab(game: Game, selected: &[String], available: &[RegexCategory]) -> bool {
    let dump = dump_tab_categories(game, available);
    if dump.is_empty() || selected.len() != dump.len() {
        return false;
    }
    let set: HashSet<&str> = selected.iter().map(String::as_str).collect();
    dump.iter().all(|id| set.contains(id.as_str()))
}

fn mod_matches_query(group_title: &str, label: &str, tooltip: &str, query: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    q.is_empty()
        || group_title.to_ascii_lowercase().contains(&q)
        || label.to_ascii_lowercase().contains(&q)
        || tooltip.to_ascii_lowercase().contains(&q)
}

/// Price-aware stash, Menagerie, Map/Waystone, Precursor Tablet, and Sekhema
/// Relic search regex builder view (Layout B: Top Command Well).
#[allow(clippy::too_many_lines)]
#[component]
pub fn RegexBuilderView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    price_index_rev: u64,
    danger_mods: DangerModConfig,
    on_update_danger_mods: EventHandler<DangerModConfig>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
    #[props(default = None)] on_open_danger_mods: Option<EventHandler<()>>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let notif_bus = use_context::<NotificationBus>();
    let floor_verify = try_use_context::<FloorVerifyHandle>();
    let saved = use_hook(|| view_mem.get_regex_builder(game).map(std::rc::Rc::new));

    let initial_cached = use_hook(|| {
        let lg = league.as_deref()?;
        floor_verify
            .as_ref()
            .and_then(|fv| fv.cached_price_index(game, lg))
            .map(|lookup| Arc::new(lookup.response().clone()))
    });

    // Seed initial categories & smart default threshold cleanly when cached index is already warm.
    let (init_cats, init_cats_seeded, init_thresh, init_user_edited, init_unit) = use_hook(|| {
        let u = saved.as_ref().and_then(|s| s.unit_code).map_or_else(
            || ThresholdUnit::default_for(game),
            |c| decode_unit(c, game),
        );
        if let Some(s) = saved.as_ref()
            && s.categories_initialized
        {
            return (
                s.selected_categories.clone(),
                true,
                s.threshold_input.clone(),
                s.threshold_user_edited,
                u,
            );
        }
        if let Some(idx) = initial_cached.as_deref() {
            let cats = list_value_categories(idx);
            if let Some(first) = cats.first() {
                let selected = vec![first.id.clone()];
                let smart = smart_default_threshold(idx, &selected, u);
                return (selected, true, format_threshold_ceil(smart), false, u);
            }
        }
        let fallback_thresh = saved
            .as_ref()
            .map(|s| s.threshold_input.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "10".to_owned());
        (
            saved
                .as_ref()
                .map_or_default(|s| s.selected_categories.clone()),
            false,
            fallback_thresh,
            saved.as_ref().is_some_and(|s| s.threshold_user_edited),
            u,
        )
    });

    let mut mode = use_signal(|| {
        saved
            .as_ref()
            .map_or(BuilderMode::Value, |s| decode_mode(s.mode, game))
    });
    let mut selected_categories = use_signal(|| init_cats);
    let mut categories_initialized = use_signal(|| init_cats_seeded);
    let mut threshold_input = use_debounced_query(move || init_thresh, SEARCH_DEBOUNCE_MS);
    let mut threshold_user_edited = use_signal(|| init_user_edited);
    let mut unit = use_signal(|| init_unit);
    let mut pinned_names = use_signal(|| saved.as_ref().map_or_default(|s| s.pinned_names.clone()));
    let mut excluded_names =
        use_signal(|| saved.as_ref().map_or_default(|s| s.excluded_names.clone()));
    let mut active_chunk = use_signal(|| saved.as_ref().map_or(0, |s| s.active_chunk));
    let mut value_filter = use_signal(|| {
        saved.as_ref().map_or(ValueFilter::Included, |s| {
            decode_value_filter(s.value_filter)
        })
    });
    let mut value_search = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.value_search.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut price_sort_dir = use_signal(|| SortDir::Desc);
    let mut rules_tray_open = use_signal(|| false);

    // Map / Waystone rolling state
    let mut min_quantity = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.min_quantity.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut min_rarity = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.min_rarity.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut min_pack_size = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.min_pack_size.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut min_scarabs = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.min_scarabs.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut min_currency = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.min_currency.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut min_waystone_drop = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.min_waystone_drop.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut custom_danger_input = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.custom_danger_input.clone())
    });

    // PoE 2 Precursor Tablet rolling state
    let mut tab_min_uses = use_debounced_query(
        || saved.as_ref().map_or_default(|s| s.tablet.min_uses.clone()),
        SEARCH_DEBOUNCE_MS,
    );
    let mut tab_min_quant = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_quantity.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut tab_min_rarity = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_rarity.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut tab_min_rare_mobs = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_rare_monsters.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut tab_min_pack = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_pack_size.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut tab_min_magic_mobs = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_magic_monsters.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut tab_types = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.tablet.tablet_types.clone())
    });
    let mut tab_pos_presets = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.tablet.positive_presets.clone())
    });
    let mut tab_match_mode = use_signal(|| {
        saved
            .as_ref()
            .map_or(PresetMatchMode::All, |s| s.tablet.match_mode)
    });
    let mut tab_exc_presets = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.tablet.exclude_presets.clone())
    });
    let mut tab_custom_phrases = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| DangerModConfig::parse_custom_phrases(&s.tablet.custom_excludes))
    });
    let mut tab_custom_draft = use_signal(String::new);
    let mut tab_mod_filter = use_signal(String::new);

    // PoE 2 Sekhema Relic rolling state
    let mut rel_min_honour_res = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.min_honour_res.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut rel_min_max_honour = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.min_max_honour.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut rel_min_boss_dmg = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.min_boss_damage.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut rel_min_relic_qty = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.min_relic_quantity.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut rel_min_merchant = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.min_merchant_choices.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut rel_min_move_spd = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.min_movement_speed.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut rel_bases = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.relic.relic_bases.clone())
    });
    let mut rel_pos_presets = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.relic.positive_presets.clone())
    });
    let mut rel_match_mode = use_signal(|| {
        saved
            .as_ref()
            .map_or(PresetMatchMode::All, |s| s.relic.match_mode)
    });
    let mut rel_exc_presets = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| s.relic.exclude_presets.clone())
    });
    let mut rel_custom_phrases = use_signal(|| {
        saved
            .as_ref()
            .map_or_default(|s| DangerModConfig::parse_custom_phrases(&s.relic.custom_excludes))
    });
    let mut rel_custom_draft = use_signal(String::new);
    let mut rel_mod_filter = use_signal(String::new);

    let vboard = use_virtual_board("regex-value-board");

    // Mirror persisted Settings danger_mods into reactive signals for memoization.
    let mut danger_presets_sig = use_signal(|| danger_mods.enabled_presets.clone());
    if *danger_presets_sig.peek() != danger_mods.enabled_presets {
        danger_presets_sig.set(danger_mods.enabled_presets.clone());
    }
    let mut danger_custom_sig = use_signal(|| danger_mods.custom_phrases.clone());
    if *danger_custom_sig.peek() != danger_mods.custom_phrases {
        danger_custom_sig.set(danger_mods.custom_phrases.clone());
    }

    let mut copied_pulse = use_signal(|| false);
    let mut copied_task = use_signal(|| Option::<Task>::None);

    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);
    let mut index_state = use_signal(move || initial_cached);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(String::new);

    // Handle PoE 1 <-> PoE 2 switches cleanly, restoring per-game saved state.
    let mut last_game = use_signal(|| game);
    if *last_game.peek() != game {
        last_game.set(game);
        let next_saved = view_mem.get_regex_builder(game);
        mode.set(
            next_saved
                .as_ref()
                .map_or(BuilderMode::Value, |s| decode_mode(s.mode, game)),
        );
        selected_categories.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.selected_categories.clone()),
        );
        categories_initialized.set(
            next_saved
                .as_ref()
                .is_some_and(|s| s.categories_initialized),
        );
        threshold_user_edited.set(next_saved.as_ref().is_some_and(|s| s.threshold_user_edited));
        threshold_input.set_immediate(
            next_saved
                .as_ref()
                .map(|s| s.threshold_input.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "10".to_owned()),
        );
        unit.set(next_saved.as_ref().and_then(|s| s.unit_code).map_or_else(
            || ThresholdUnit::default_for(game),
            |c| decode_unit(c, game),
        ));
        pinned_names.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.pinned_names.clone()),
        );
        excluded_names.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.excluded_names.clone()),
        );
        active_chunk.set(next_saved.as_ref().map_or(0, |s| s.active_chunk));
        value_filter.set(next_saved.as_ref().map_or(ValueFilter::Included, |s| {
            decode_value_filter(s.value_filter)
        }));
        value_search.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.value_search.clone()),
        );
        custom_danger_input.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.custom_danger_input.clone()),
        );
        min_quantity.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.min_quantity.clone()),
        );
        min_rarity.set_immediate(next_saved.as_ref().map_or_default(|s| s.min_rarity.clone()));
        min_pack_size.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.min_pack_size.clone()),
        );
        min_scarabs.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.min_scarabs.clone()),
        );
        min_currency.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.min_currency.clone()),
        );
        min_waystone_drop.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.min_waystone_drop.clone()),
        );
        tab_min_uses.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_uses.clone()),
        );
        tab_min_quant.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_quantity.clone()),
        );
        tab_min_rarity.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_rarity.clone()),
        );
        tab_min_rare_mobs.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_rare_monsters.clone()),
        );
        tab_min_pack.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_pack_size.clone()),
        );
        tab_min_magic_mobs.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.min_magic_monsters.clone()),
        );
        tab_types.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.tablet_types.clone()),
        );
        tab_pos_presets.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.positive_presets.clone()),
        );
        tab_match_mode.set(
            next_saved
                .as_ref()
                .map_or(PresetMatchMode::All, |s| s.tablet.match_mode),
        );
        tab_exc_presets.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.exclude_presets.clone()),
        );
        tab_custom_phrases.set(
            next_saved.as_ref().map_or_default(|s| {
                DangerModConfig::parse_custom_phrases(&s.tablet.custom_excludes)
            }),
        );
        tab_custom_draft.set(String::new());
        tab_mod_filter.set(String::new());
        rel_min_honour_res.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.min_honour_res.clone()),
        );
        rel_min_max_honour.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.min_max_honour.clone()),
        );
        rel_min_boss_dmg.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.min_boss_damage.clone()),
        );
        rel_min_relic_qty.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.min_relic_quantity.clone()),
        );
        rel_min_merchant.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.min_merchant_choices.clone()),
        );
        rel_min_move_spd.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.min_movement_speed.clone()),
        );
        rel_bases.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.relic_bases.clone()),
        );
        rel_pos_presets.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.positive_presets.clone()),
        );
        rel_match_mode.set(
            next_saved
                .as_ref()
                .map_or(PresetMatchMode::All, |s| s.relic.match_mode),
        );
        rel_exc_presets.set(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.exclude_presets.clone()),
        );
        rel_custom_phrases.set(
            next_saved.as_ref().map_or_default(|s| {
                DangerModConfig::parse_custom_phrases(&s.relic.custom_excludes)
            }),
        );
        rel_custom_draft.set(String::new());
        rel_mod_filter.set(String::new());
        vboard.reset();
    }

    // Persist inputs into ViewMemoryHandle across Back/Forward & tool switches.
    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            return;
        }
        let safe_unit = decode_unit(encode_unit(unit()), cur_game);
        let safe_mode = decode_mode(encode_mode(mode()), cur_game);
        mem_save.set_regex_builder(
            cur_game,
            SavedRegexBuilderState {
                mode: encode_mode(safe_mode),
                selected_categories: selected_categories(),
                categories_initialized: categories_initialized(),
                threshold_input: threshold_input.draft_value(),
                threshold_user_edited: threshold_user_edited(),
                unit_code: Some(encode_unit(safe_unit)),
                pinned_names: pinned_names(),
                excluded_names: excluded_names(),
                active_chunk: active_chunk(),
                value_filter: encode_value_filter(value_filter()),
                value_search: value_search.draft_value(),
                custom_danger_input: custom_danger_input(),
                min_quantity: min_quantity.draft_value(),
                min_rarity: min_rarity.draft_value(),
                min_pack_size: min_pack_size.draft_value(),
                min_scarabs: min_scarabs.draft_value(),
                min_currency: min_currency.draft_value(),
                min_waystone_drop: min_waystone_drop.draft_value(),
                tablet: SavedTabletRegexState {
                    min_uses: tab_min_uses.draft_value(),
                    min_quantity: tab_min_quant.draft_value(),
                    min_rarity: tab_min_rarity.draft_value(),
                    min_rare_monsters: tab_min_rare_mobs.draft_value(),
                    min_pack_size: tab_min_pack.draft_value(),
                    min_magic_monsters: tab_min_magic_mobs.draft_value(),
                    tablet_types: tab_types(),
                    positive_presets: tab_pos_presets(),
                    match_mode: tab_match_mode(),
                    exclude_presets: tab_exc_presets(),
                    custom_excludes: join_custom_chips(&tab_custom_phrases()),
                },
                relic: SavedRelicRegexState {
                    min_honour_res: rel_min_honour_res.draft_value(),
                    min_max_honour: rel_min_max_honour.draft_value(),
                    min_boss_damage: rel_min_boss_dmg.draft_value(),
                    min_relic_quantity: rel_min_relic_qty.draft_value(),
                    min_merchant_choices: rel_min_merchant.draft_value(),
                    min_movement_speed: rel_min_move_spd.draft_value(),
                    relic_bases: rel_bases(),
                    positive_presets: rel_pos_presets(),
                    match_mode: rel_match_mode(),
                    exclude_presets: rel_exc_presets(),
                    custom_excludes: join_custom_chips(&rel_custom_phrases()),
                },
            },
        );
    }));

    // Fetch league PriceIndexResponse when connected & league active.
    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let scope_key = format!("{game}:{}", league.as_deref().unwrap_or(""));
    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            price_index_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, _rev, manual)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                index_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };

            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::PriceIndex);
            }

            let prev_scope = last_scope.peek().clone();
            if prev_scope != scope_key {
                last_scope.set(scope_key.clone());
                if index_state
                    .peek()
                    .as_ref()
                    .is_none_or(|idx| idx.game != cur_game || idx.league != league_name)
                {
                    index_state.set(None);
                    loading.set(true);
                }
            } else if index_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.price_index(cur_game, &league_name).await {
                    Ok(resp) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        if !*categories_initialized.peek() {
                            let cats = list_value_categories(&resp);
                            if let Some(first) = cats.first() {
                                let initial = vec![first.id.clone()];
                                selected_categories.set(initial.clone());
                                categories_initialized.set(true);
                                if !*threshold_user_edited.peek() {
                                    let cur_u = decode_unit(encode_unit(*unit.peek()), cur_game);
                                    let smart = smart_default_threshold(&resp, &initial, cur_u);
                                    threshold_input.set_immediate(format_threshold_ceil(smart));
                                }
                            }
                        }
                        index_state.set(Some(resp));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load regex builder price index");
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

    let cur_mode = decode_mode(encode_mode(mode()), game);
    let cur_unit = decode_unit(encode_unit(unit()), game);
    let snap = index_state();
    let categories = snap
        .as_ref()
        .map_or_else(Vec::new, |idx| list_value_categories(idx));

    // Effective selected categories filtered to those present in the active league index.
    let valid_cat_ids: HashSet<&str> = categories.iter().map(|c| c.id.as_str()).collect();
    let active_categories: Vec<String> = selected_categories()
        .into_iter()
        .filter(|id| valid_cat_ids.contains(id.as_str()))
        .collect();

    // Parse active inputs individually so offending fields receive immediate
    // `field-error` + `aria-invalid` treatment and block partial regex emission.
    let threshold_parsed = parse_threshold_input(&threshold_input.draft_value());
    let quant_parsed = parse_optional_pct(&min_quantity.draft_value(), "Minimum quantity");
    let rarity_parsed = parse_optional_pct(&min_rarity.draft_value(), "Minimum rarity");
    let pack_parsed = parse_optional_pct(&min_pack_size.draft_value(), "Minimum pack size");
    let scarabs_parsed = if game == Game::Poe1 {
        parse_optional_pct(&min_scarabs.draft_value(), "Minimum scarabs")
    } else {
        Ok(None)
    };
    let currency_parsed = if game == Game::Poe1 {
        parse_optional_pct(&min_currency.draft_value(), "Minimum currency")
    } else {
        Ok(None)
    };
    let drop_parsed = if game == Game::Poe2 {
        parse_optional_pct(&min_waystone_drop.draft_value(), "Minimum waystone drop")
    } else {
        Ok(None)
    };
    let map_validation_err: Option<String> = drop_parsed
        .as_ref()
        .err()
        .or_else(|| quant_parsed.as_ref().err())
        .or_else(|| rarity_parsed.as_ref().err())
        .or_else(|| pack_parsed.as_ref().err())
        .or_else(|| scarabs_parsed.as_ref().err())
        .or_else(|| currency_parsed.as_ref().err())
        .cloned();

    let tab_uses_parsed = parse_optional_pct(&tab_min_uses.draft_value(), "Minimum uses");
    let tab_quant_parsed = parse_optional_pct(&tab_min_quant.draft_value(), "Minimum quantity");
    let tab_rarity_parsed = parse_optional_pct(&tab_min_rarity.draft_value(), "Minimum rarity");
    let tab_rare_parsed =
        parse_optional_pct(&tab_min_rare_mobs.draft_value(), "Minimum rare monsters");
    let tab_pack_parsed = parse_optional_pct(&tab_min_pack.draft_value(), "Minimum pack size");
    let tab_magic_parsed =
        parse_optional_pct(&tab_min_magic_mobs.draft_value(), "Minimum magic monsters");
    let tablet_validation_err: Option<String> = tab_uses_parsed
        .as_ref()
        .err()
        .or_else(|| tab_quant_parsed.as_ref().err())
        .or_else(|| tab_rarity_parsed.as_ref().err())
        .or_else(|| tab_rare_parsed.as_ref().err())
        .or_else(|| tab_pack_parsed.as_ref().err())
        .or_else(|| tab_magic_parsed.as_ref().err())
        .cloned();

    let rel_hres_parsed = parse_optional_pct(
        &rel_min_honour_res.draft_value(),
        "Minimum honour resistance",
    );
    let rel_maxh_parsed =
        parse_optional_pct(&rel_min_max_honour.draft_value(), "Minimum maximum honour");
    let rel_boss_parsed =
        parse_optional_pct(&rel_min_boss_dmg.draft_value(), "Minimum boss damage");
    let rel_rqty_parsed =
        parse_optional_pct(&rel_min_relic_qty.draft_value(), "Minimum relic quantity");
    let rel_merch_parsed =
        parse_optional_pct(&rel_min_merchant.draft_value(), "Minimum merchant choices");
    let rel_move_parsed =
        parse_optional_pct(&rel_min_move_spd.draft_value(), "Minimum movement speed");
    let relic_validation_err: Option<String> = rel_hres_parsed
        .as_ref()
        .err()
        .or_else(|| rel_maxh_parsed.as_ref().err())
        .or_else(|| rel_boss_parsed.as_ref().err())
        .or_else(|| rel_rqty_parsed.as_ref().err())
        .or_else(|| rel_merch_parsed.as_ref().err())
        .or_else(|| rel_move_parsed.as_ref().err())
        .cloned();

    let validation_error = match cur_mode {
        BuilderMode::Value => threshold_parsed.as_ref().err().cloned(),
        BuilderMode::MapRolling => map_validation_err.clone(),
        BuilderMode::TabletRolling => tablet_validation_err.clone(),
        BuilderMode::RelicRolling => relic_validation_err.clone(),
    };
    let has_validation_error = validation_error.is_some();

    // Memoized multi-category Value mode result.
    let value_result_memo: Memo<Arc<ValueRegexResult>> = use_memo(move || {
        let cur_game = last_game();
        if decode_mode(encode_mode(mode()), cur_game) != BuilderMode::Value {
            return Arc::new(ValueRegexResult::empty());
        }
        let idx_opt = index_state();
        let Ok(thresh) = parse_threshold_input(&threshold_input.committed_value()) else {
            return Arc::new(ValueRegexResult::empty());
        };
        let Some(idx) = idx_opt.as_deref() else {
            return Arc::new(ValueRegexResult::empty());
        };
        let cats = list_value_categories(idx);
        let valid: HashSet<&str> = cats.iter().map(|c| c.id.as_str()).collect();
        let selected: Vec<String> = selected_categories()
            .into_iter()
            .filter(|id| valid.contains(id.as_str()))
            .collect();
        if selected.is_empty() {
            return Arc::new(ValueRegexResult::empty());
        }
        let cur_u = decode_unit(encode_unit(unit()), cur_game);
        let pinned_set: HashSet<String> = pinned_names().into_iter().collect();
        let excluded_set: HashSet<String> = excluded_names().into_iter().collect();
        let req = ValueRegexRequest {
            category_ids: &selected,
            min_threshold: thresh,
            unit: cur_u,
            pinned_names: &pinned_set,
            excluded_names: &excluded_set,
        };
        Arc::new(build_multi_category_value_regex(idx, &req))
    });

    // Memoized Rolling mode result (Map / Waystone, Tablets, Relics).
    let rolling_result_memo: Memo<Arc<RegexBuildResult>> = use_memo(move || {
        let cur_game = last_game();
        let m = decode_mode(encode_mode(mode()), cur_game);
        let built = match m {
            BuilderMode::Value => RegexBuildResult::empty(0),
            BuilderMode::MapRolling => {
                let filters_res: Result<MapRollFilters, String> = (|| {
                    Ok(MapRollFilters {
                        min_quantity: parse_optional_pct(
                            &min_quantity.committed_value(),
                            "Minimum quantity",
                        )?,
                        min_rarity: parse_optional_pct(
                            &min_rarity.committed_value(),
                            "Minimum rarity",
                        )?,
                        min_pack_size: parse_optional_pct(
                            &min_pack_size.committed_value(),
                            "Minimum pack size",
                        )?,
                        min_scarabs: if cur_game == Game::Poe1 {
                            parse_optional_pct(&min_scarabs.committed_value(), "Minimum scarabs")?
                        } else {
                            None
                        },
                        min_currency: if cur_game == Game::Poe1 {
                            parse_optional_pct(&min_currency.committed_value(), "Minimum currency")?
                        } else {
                            None
                        },
                        min_waystone_drop: if cur_game == Game::Poe2 {
                            parse_optional_pct(
                                &min_waystone_drop.committed_value(),
                                "Minimum waystone drop",
                            )?
                        } else {
                            None
                        },
                    })
                })();
                match filters_res {
                    Ok(filters) => {
                        let committed_danger = DangerModConfig {
                            enabled_presets: danger_presets_sig(),
                            custom_phrases: danger_custom_sig(),
                        };
                        build_map_rolling_regex(cur_game, &committed_danger, filters)
                    }
                    Err(_) => RegexBuildResult::empty(0),
                }
            }
            BuilderMode::TabletRolling => {
                let filters_res: Result<TabletRollFilters, String> = (|| {
                    Ok(TabletRollFilters {
                        min_uses: parse_optional_pct(
                            &tab_min_uses.committed_value(),
                            "Minimum uses",
                        )?,
                        min_quantity: parse_optional_pct(
                            &tab_min_quant.committed_value(),
                            "Minimum quantity",
                        )?,
                        min_rarity: parse_optional_pct(
                            &tab_min_rarity.committed_value(),
                            "Minimum rarity",
                        )?,
                        min_rare_monsters: parse_optional_pct(
                            &tab_min_rare_mobs.committed_value(),
                            "Minimum rare monsters",
                        )?,
                        min_pack_size: parse_optional_pct(
                            &tab_min_pack.committed_value(),
                            "Minimum pack size",
                        )?,
                        min_magic_monsters: parse_optional_pct(
                            &tab_min_magic_mobs.committed_value(),
                            "Minimum magic monsters",
                        )?,
                        tablet_types: tab_types(),
                        positive_presets: tab_pos_presets(),
                        match_mode: tab_match_mode(),
                        exclude_presets: tab_exc_presets(),
                        custom_excludes: tab_custom_phrases(),
                    })
                })();
                match filters_res {
                    Ok(filters) => build_tablet_rolling_regex(&filters),
                    Err(_) => RegexBuildResult::empty(0),
                }
            }
            BuilderMode::RelicRolling => {
                let filters_res: Result<RelicRollFilters, String> = (|| {
                    Ok(RelicRollFilters {
                        min_honour_res: parse_optional_pct(
                            &rel_min_honour_res.committed_value(),
                            "Minimum honour resistance",
                        )?,
                        min_max_honour: parse_optional_pct(
                            &rel_min_max_honour.committed_value(),
                            "Minimum maximum honour",
                        )?,
                        min_boss_damage: parse_optional_pct(
                            &rel_min_boss_dmg.committed_value(),
                            "Minimum boss damage",
                        )?,
                        min_relic_quantity: parse_optional_pct(
                            &rel_min_relic_qty.committed_value(),
                            "Minimum relic quantity",
                        )?,
                        min_merchant_choices: parse_optional_pct(
                            &rel_min_merchant.committed_value(),
                            "Minimum merchant choices",
                        )?,
                        min_movement_speed: parse_optional_pct(
                            &rel_min_move_spd.committed_value(),
                            "Minimum movement speed",
                        )?,
                        relic_bases: rel_bases(),
                        positive_presets: rel_pos_presets(),
                        match_mode: rel_match_mode(),
                        exclude_presets: rel_exc_presets(),
                        custom_excludes: rel_custom_phrases(),
                    })
                })();
                match filters_res {
                    Ok(filters) => build_relic_rolling_regex(&filters),
                    Err(_) => RegexBuildResult::empty(0),
                }
            }
        };
        Arc::new(built)
    });

    let value_result = value_result_memo();
    let rolling_result = rolling_result_memo();

    // Clamp active_chunk to the current chunk count.
    let safe_chunk_idx = if value_result.chunks.is_empty() {
        0
    } else {
        active_chunk().min(value_result.chunks.len() - 1)
    };

    // Derive active regex text, char count, and overflow status for Top Command Well.
    let (active_regex, active_char_count, rolling_overflow_count) = if has_validation_error {
        (String::new(), 0usize, 0usize)
    } else if cur_mode == BuilderMode::Value {
        match value_result.chunks.get(safe_chunk_idx) {
            Some(ch) => (ch.regex.clone(), ch.char_count, 0usize),
            None => (String::new(), 0usize, 0usize),
        }
    } else {
        (
            rolling_result.regex.clone(),
            rolling_result.char_count,
            rolling_result.overflow.len(),
        )
    };

    let freshness = snap.as_ref().and_then(|idx| {
        let ts = match (idx.exchange_updated_at, idx.ninja_updated_at) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }?;
        Some(format_timestamp_freshness(Some(ts), Utc::now().timestamp()))
    });

    let rolling_label = if game == Game::Poe1 {
        "Map Rolling"
    } else {
        "Waystones"
    };

    let has_any_map_floor = !min_quantity.draft_value().trim().is_empty()
        || !min_rarity.draft_value().trim().is_empty()
        || !min_pack_size.draft_value().trim().is_empty()
        || (game == Game::Poe1
            && (!min_scarabs.draft_value().trim().is_empty()
                || !min_currency.draft_value().trim().is_empty()))
        || (game == Game::Poe2 && !min_waystone_drop.draft_value().trim().is_empty());
    let has_any_map_danger = danger_mods
        .enabled_presets
        .iter()
        .any(|p| p.applies_to(game))
        || !danger_mods.custom_phrases.is_empty()
        || !custom_danger_input().trim().is_empty();

    let has_any_tablet_floor = !tab_min_uses.draft_value().trim().is_empty()
        || !tab_min_quant.draft_value().trim().is_empty()
        || !tab_min_rarity.draft_value().trim().is_empty()
        || !tab_min_rare_mobs.draft_value().trim().is_empty()
        || !tab_min_pack.draft_value().trim().is_empty()
        || !tab_min_magic_mobs.draft_value().trim().is_empty();
    let has_any_tablet_filter = has_any_tablet_floor
        || !tab_types().is_empty()
        || !tab_pos_presets().is_empty()
        || !tab_exc_presets().is_empty()
        || !tab_custom_phrases().is_empty()
        || !tab_custom_draft().trim().is_empty();

    let has_any_relic_floor = !rel_min_honour_res.draft_value().trim().is_empty()
        || !rel_min_max_honour.draft_value().trim().is_empty()
        || !rel_min_boss_dmg.draft_value().trim().is_empty()
        || !rel_min_relic_qty.draft_value().trim().is_empty()
        || !rel_min_merchant.draft_value().trim().is_empty()
        || !rel_min_move_spd.draft_value().trim().is_empty();
    let has_any_relic_filter = has_any_relic_floor
        || !rel_bases().is_empty()
        || !rel_pos_presets().is_empty()
        || !rel_exc_presets().is_empty()
        || !rel_custom_phrases().is_empty()
        || !rel_custom_draft().trim().is_empty();

    let rolling_has_active_filter = match cur_mode {
        BuilderMode::Value => false,
        BuilderMode::MapRolling => has_any_map_floor || has_any_map_danger,
        BuilderMode::TabletRolling => has_any_tablet_filter,
        BuilderMode::RelicRolling => has_any_relic_filter,
    };

    // Fit-250 action shared by Command Well and Value toolbar.
    let fit_250_snap = snap.clone();
    let fit_250_cats = active_categories.clone();
    let on_fit_250 = move || {
        let Some(idx) = fit_250_snap.as_deref() else {
            return;
        };
        if fit_250_cats.is_empty() {
            return;
        }
        let pinned_set: HashSet<String> = pinned_names.peek().iter().cloned().collect();
        let excluded_set: HashSet<String> = excluded_names.peek().iter().cloned().collect();
        let verified_fit =
            compute_fit_threshold(idx, &fit_250_cats, cur_unit, &pinned_set, &excluded_set)
                .and_then(|fitted| {
                    let formatted = format_threshold_ceil(fitted);
                    let parsed = parse_threshold_input(&formatted).ok()?;
                    let check = build_multi_category_value_regex(
                        idx,
                        &ValueRegexRequest {
                            category_ids: &fit_250_cats,
                            min_threshold: parsed,
                            unit: cur_unit,
                            pinned_names: &pinned_set,
                            excluded_names: &excluded_set,
                        },
                    );
                    (check.chunks.len() <= 1).then_some(formatted)
                });
        if let Some(formatted) = verified_fit {
            threshold_input.set_immediate(formatted.clone());
            threshold_user_edited.set(true);
            active_chunk.set(0);
            vboard.reset();
            notif_bus.emit(ephemeral_info(format!(
                "Threshold set to {formatted} {} to fit in 250 chars",
                cur_unit.short_label()
            )));
        } else if !pinned_set.is_empty() {
            notif_bus.emit(ephemeral_info(
                "Pinned items exceed 250 characters; unpin items to fit in one search.".to_owned(),
            ));
        } else {
            notif_bus.emit(ephemeral_info(
                "Top-priced items exceed 250 characters and require multiple parts.".to_owned(),
            ));
        }
    };

    // Copy active regex handler.
    let copy_regex_str = active_regex.clone();
    let copy_value_res = Arc::clone(&value_result);
    let copy_rolling_res = Arc::clone(&rolling_result);
    let copy_cat_summary = match active_categories.len() {
        1 => categories
            .iter()
            .find(|c| c.id == active_categories[0])
            .map_or("value", |c| c.label.as_str())
            .to_owned(),
        n if n > 1 => format!("{n} categories"),
        _ => "value".to_owned(),
    };
    let on_copy = move |_| {
        if has_validation_error || copy_regex_str.is_empty() {
            return;
        }
        if copy_to_clipboard(&copy_regex_str) {
            copied_pulse.set(true);
            if let Some(prev) = copied_task.write().take() {
                prev.cancel();
            }
            copied_task.set(Some(spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                copied_pulse.set(false);
            })));
            let msg = match cur_mode {
                BuilderMode::Value => {
                    if let Some(ch) = copy_value_res.chunks.get(safe_chunk_idx) {
                        if copy_value_res.chunks.len() > 1 {
                            format!(
                                "Copied Part {}/{} ({} items · {}/{} chars)",
                                safe_chunk_idx + 1,
                                copy_value_res.chunks.len(),
                                ch.matched.len(),
                                ch.char_count,
                                MAX_SEARCH_REGEX_LEN
                            )
                        } else {
                            format!(
                                "Copied {copy_cat_summary} regex ({} items · {}/{} chars)",
                                ch.matched.len(),
                                ch.char_count,
                                MAX_SEARCH_REGEX_LEN
                            )
                        }
                    } else {
                        "Copied regex".to_owned()
                    }
                }
                BuilderMode::MapRolling => format_copy_toast(
                    if game == Game::Poe1 {
                        "map regex"
                    } else {
                        "waystone regex"
                    },
                    &copy_rolling_res,
                    "rules",
                ),
                BuilderMode::TabletRolling => {
                    format_copy_toast("tablet regex", &copy_rolling_res, "rules")
                }
                BuilderMode::RelicRolling => {
                    format_copy_toast("relic regex", &copy_rolling_res, "rules")
                }
            };
            notif_bus.emit(ephemeral_info(msg));
        } else {
            notif_bus.emit(clipboard_error_alert());
        }
    };

    let mode_tabs = if game == Game::Poe2 {
        vec![
            TabItem::new("value", "Value"),
            TabItem::new("maps", "Waystones"),
            TabItem::new("tablets", "Tablets"),
            TabItem::new("relics", "Relics"),
        ]
    } else {
        vec![
            TabItem::new("value", "Value"),
            TabItem::new("maps", "Map Rolling"),
        ]
    };

    let value_needs_server = cur_mode == BuilderMode::Value;
    let value_gated = value_needs_server
        && (!has_client
            || league.is_none()
            || (snap.is_none() && error_msg().is_some())
            || (loading() && snap.is_none())
            || categories.is_empty());

    // Filtered & sorted rows for the Value Mode virtualized board.
    let cur_value_filter = value_filter();
    let cur_sort_dir = price_sort_dir();
    let search_needle = value_search.committed_value().trim().to_ascii_lowercase();
    let mut visible_value_items: Vec<&ValueRegexItem> = value_result
        .items
        .iter()
        .filter(|item| {
            let status_ok = match cur_value_filter {
                ValueFilter::Included => {
                    matches!(
                        item.status,
                        ValueItemStatus::Included | ValueItemStatus::Pinned
                    )
                }
                ValueFilter::BelowMin => item.status == ValueItemStatus::BelowThreshold,
                ValueFilter::Overridden => matches!(
                    item.status,
                    ValueItemStatus::Pinned | ValueItemStatus::ManuallyExcluded
                ),
                ValueFilter::All => true,
            };
            if !status_ok {
                return false;
            }
            if search_needle.is_empty() {
                return true;
            }
            item.name.to_ascii_lowercase().contains(&search_needle)
                || item
                    .category_label
                    .to_ascii_lowercase()
                    .contains(&search_needle)
                || item
                    .token
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_lowercase().contains(&search_needle))
        })
        .collect();
    visible_value_items
        .sort_by(|a, b| cmp_f64(a.value, b.value, cur_sort_dir).then_with(|| a.name.cmp(&b.name)));
    let vwin = vboard.window(visible_value_items.len());
    let show_category_col = active_categories.len() >= 2;
    let multi_chunk = cur_mode == BuilderMode::Value && value_result.chunks.len() > 1;
    let is_dump_active = is_exact_dump_tab(game, &active_categories, &categories);

    // Combined rules list for Rolling Mode Active Rules tray (matched + overflow).
    let total_rolling_rules = rolling_result.matched.len() + rolling_result.overflow.len();
    let danger_groups = danger_groups_for_game(game);

    rsx! {
        div { class: "short-vp-scroll flex h-full min-h-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 gap-4",
            // Page header
            div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                h1 { class: "title-page",
                    "{ToolId::RegexBuilder.label()}"
                }
                if value_needs_server {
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
                } else if rolling_has_active_filter {
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: {
                            let dm_for_reset = danger_mods.clone();
                            move |_| match cur_mode {
                                BuilderMode::MapRolling => {
                                    min_quantity.clear();
                                    min_rarity.clear();
                                    min_pack_size.clear();
                                    min_scarabs.clear();
                                    min_currency.clear();
                                    min_waystone_drop.clear();
                                    custom_danger_input.set(String::new());
                                    let preserved_other_game = danger_presets_cleared_for_game(
                                        &dm_for_reset.enabled_presets,
                                        game,
                                    );
                                    on_update_danger_mods.call(DangerModConfig {
                                        enabled_presets: preserved_other_game,
                                        custom_phrases: Vec::new(),
                                    });
                                }
                                BuilderMode::TabletRolling => {
                                    tab_min_uses.clear();
                                    tab_min_quant.clear();
                                    tab_min_rarity.clear();
                                    tab_min_rare_mobs.clear();
                                    tab_min_pack.clear();
                                    tab_min_magic_mobs.clear();
                                    tab_types.set(Vec::new());
                                    tab_pos_presets.set(Vec::new());
                                    tab_exc_presets.set(Vec::new());
                                    tab_custom_phrases.set(Vec::new());
                                    tab_custom_draft.set(String::new());
                                    tab_mod_filter.set(String::new());
                                }
                                BuilderMode::RelicRolling => {
                                    rel_min_honour_res.clear();
                                    rel_min_max_honour.clear();
                                    rel_min_boss_dmg.clear();
                                    rel_min_relic_qty.clear();
                                    rel_min_merchant.clear();
                                    rel_min_move_spd.clear();
                                    rel_bases.set(Vec::new());
                                    rel_pos_presets.set(Vec::new());
                                    rel_exc_presets.set(Vec::new());
                                    rel_custom_phrases.set(Vec::new());
                                    rel_custom_draft.set(String::new());
                                    rel_mod_filter.set(String::new());
                                }
                                BuilderMode::Value => {}
                            }
                        },
                        "Reset"
                    }
                }
            }

            // Mode Bar (.seg tablist)
            div { class: "flex shrink-0 flex-wrap items-center gap-3",
                SegmentedTablist {
                    id_prefix: "regex-mode".to_owned(),
                    aria_label: "Regex builder mode".to_owned(),
                    tabs: mode_tabs,
                    active_key: cur_mode.key().to_owned(),
                    on_select: move |key: String| {
                        mode.set(BuilderMode::from_key(&key, game));
                        vboard.reset();
                    },
                }
            }

            // Stale-safe inline refresh error banner when prior league prices are loaded
            BoardRefreshErrorBanner {
                error: if value_needs_server && has_client && snap.is_some() {
                    error_msg()
                } else {
                    None
                },
                on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                on_dismiss: move |()| error_msg.set(None),
                on_open_settings: Some(on_open_settings),
            }

            // Value Mode offline / loading / error gates
            if value_needs_server && !has_client {
                EmptyState {
                    title: "Server not connected".to_owned(),
                    note: Some(if game == Game::Poe1 {
                        "Could not connect to api.avarum.io to build Value Regexes. Map Rolling works offline.".to_owned()
                    } else {
                        "Could not connect to api.avarum.io to build Value Regexes. Waystones, Tablets, and Relics work offline.".to_owned()
                    }),
                    button {
                        r#type: "button",
                        class: "btn-bronze",
                        onclick: move |_| on_open_settings.call(()),
                        "Open Settings"
                    }
                    button {
                        r#type: "button",
                        class: "btn-steel",
                        onclick: move |_| mode.set(BuilderMode::MapRolling),
                        "{rolling_label}"
                    }
                    if game == Game::Poe2 {
                        button {
                            r#type: "button",
                            class: "btn-steel",
                            onclick: move |_| mode.set(BuilderMode::TabletRolling),
                            "Tablets"
                        }
                        button {
                            r#type: "button",
                            class: "btn-steel",
                            onclick: move |_| mode.set(BuilderMode::RelicRolling),
                            "Relics"
                        }
                    }
                }
            } else if value_needs_server && league.is_none() {
                LeagueUnavailableState {
                    game,
                    on_retry: on_retry_leagues,
                    on_open_settings,
                }
            } else if value_needs_server && snap.is_none() && let Some(err) = error_msg() {
                BoardErrorState {
                    title: "Could not load league prices".to_owned(),
                    error: err,
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_open_settings,
                }
            } else if value_needs_server && loading() && snap.is_none() {
                SkeletonBoard {}
            } else if value_needs_server && categories.is_empty() {
                EmptyState {
                    title: "No league prices yet".to_owned(),
                    note: None,
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                        "Refresh"
                    }
                }
            } else {
                // Top Command Well (Layout B: full-width across all 4 modes)
                div {
                    class: if has_validation_error {
                        "well shrink-0 border-danger-edge"
                    } else {
                        "well shrink-0"
                    },
                    // Header strip: title + char meter + multi-chunk part tabs
                    div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line bg-raised px-3.5 py-2",
                        div { class: "flex flex-wrap items-center gap-2.5",
                            span { class: "label-sc", "{game.label()} Search Regex" }
                            if has_validation_error {
                                span {
                                    class: "tag tag-danger nums",
                                    role: "status",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "0 / {MAX_SEARCH_REGEX_LEN}"
                                }
                            } else if rolling_overflow_count > 0 {
                                span {
                                    class: "tag tag-danger nums",
                                    role: "status",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "{active_char_count} / {MAX_SEARCH_REGEX_LEN} · {rolling_overflow_count} omitted"
                                }
                            } else if active_char_count >= TIGHT_CHAR_WARN_THRESHOLD {
                                span {
                                    class: "tag tag-warn nums",
                                    role: "status",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "{active_char_count} / {MAX_SEARCH_REGEX_LEN}"
                                }
                            } else {
                                span { class: "nums text-xs text-muted",
                                    "{active_char_count} / {MAX_SEARCH_REGEX_LEN}"
                                }
                            }

                            if multi_chunk && !has_validation_error {
                                div {
                                    class: "flex flex-wrap items-center gap-1",
                                    role: "group",
                                    aria_label: "Regex chunks",
                                    for ch in &value_result.chunks {
                                        {
                                            let ci = ch.index;
                                            let is_active = ci == safe_chunk_idx;
                                            let clen = ch.char_count;
                                            rsx! {
                                                button {
                                                    key: "chunk-{ci}",
                                                    r#type: "button",
                                                    class: "inline-action-btn nums",
                                                    aria_pressed: is_active.to_string(),
                                                    onclick: move |_| active_chunk.set(ci),
                                                    "Part {ci + 1} · {clen}/{MAX_SEARCH_REGEX_LEN}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Validation error banner inside Command Well
                    if let Some(err_msg) = validation_error.as_deref() {
                        div {
                            id: "regex-validation-err",
                            role: "alert",
                            class: "flex items-center gap-2 border-b border-danger-edge bg-sunken px-3.5 py-2 text-xs text-danger-text",
                            Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0".to_owned() }
                            span { "{err_msg}" }
                        }
                    }

                    // Main well row: recessed monospace readout + right CTA cluster
                    div { class: "flex flex-wrap sm:flex-nowrap items-center justify-between gap-3 px-3.5 py-2.5",
                        div {
                            class: "min-w-0 flex-1 max-h-20 overflow-y-auto",
                            role: "region",
                            aria_label: "Generated PoE search regex",
                            if has_validation_error || active_regex.is_empty() {
                                span { class: "font-mono text-xs text-faint", "—" }
                            } else {
                                code {
                                    class: "block break-all font-mono text-xs leading-relaxed text-value select-all",
                                    "{active_regex}"
                                }
                            }
                        }
                        div { class: "flex shrink-0 items-center gap-2",
                            if multi_chunk && !has_validation_error {
                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm",
                                    onclick: {
                                        let total_chunks = value_result.chunks.len();
                                        move |_| {
                                            if total_chunks > 1 {
                                                active_chunk.set((safe_chunk_idx + 1) % total_chunks);
                                            }
                                        }
                                    },
                                    span { "Next" }
                                    Glyph { kind: GlyphKind::ChevronRight, size: 12 }
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm",
                                    title: "Raise threshold to fit all matches in a single 250-character paste",
                                    onclick: {
                                        let mut fit = on_fit_250.clone();
                                        move |_| fit()
                                    },
                                    "Fit 250"
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm copy-confirm-btn",
                                "data-copied": copied_pulse().to_string(),
                                disabled: active_regex.is_empty() || has_validation_error,
                                onclick: on_copy,
                                CopyStateGlyph {
                                    copied: copied_pulse(),
                                    size: 13,
                                }
                                if copied_pulse() {
                                    span { "Copied" }
                                } else if multi_chunk {
                                    span { "Copy Part {safe_chunk_idx + 1}" }
                                } else {
                                    span { "Copy Regex" }
                                }
                            }
                        }
                    }
                }

                // Value Mode workspace (full-width categories, toolbar, and board)
                if cur_mode == BuilderMode::Value && !value_gated {
                    div { class: "short-vp-results flex min-h-[260px] min-[1120px]:min-h-0 flex-1 flex-col gap-3 min-[1120px]:overflow-hidden",
                        // Categories + Threshold control band
                        div { class: "panel-card shrink-0 space-y-2.5 px-4 py-3",
                            // Categories row
                            div { class: "flex flex-wrap items-center gap-2",
                                span { class: "label-sc shrink-0", "Categories" }
                                div {
                                    class: "flex flex-wrap items-center gap-1.5",
                                    role: "group",
                                    aria_label: "Item categories",
                                    for cat in &categories {
                                        {
                                            let cat_id = cat.id.clone();
                                            let cat_label = cat.label.clone();
                                            let cat_count = cat.item_count;
                                            let is_selected = active_categories.contains(&cat_id);
                                            let snap_toggle = snap.clone();
                                            rsx! {
                                                button {
                                                    key: "cat-{cat_id}",
                                                    r#type: "button",
                                                    class: "pill-toggle",
                                                    aria_pressed: is_selected.to_string(),
                                                    onclick: move |_| {
                                                        let mut next = selected_categories();
                                                        let was_empty = next.is_empty();
                                                        if let Some(pos) = next.iter().position(|id| id == &cat_id) {
                                                            next.remove(pos);
                                                        } else {
                                                            next.push(cat_id.clone());
                                                        }
                                                        if was_empty
                                                            && !next.is_empty()
                                                            && !*threshold_user_edited.peek()
                                                            && let Some(idx) = snap_toggle.as_deref()
                                                        {
                                                            let smart = smart_default_threshold(idx, &next, cur_unit);
                                                            threshold_input.set_immediate(format_threshold_ceil(smart));
                                                        }
                                                        selected_categories.set(next);
                                                        categories_initialized.set(true);
                                                        active_chunk.set(0);
                                                        vboard.reset();
                                                    },
                                                    span { "{cat_label}" }
                                                    span { class: "nums text-faint", "({cat_count})" }
                                                }
                                            }
                                        }
                                    }
                                    button {
                                        r#type: "button",
                                        class: "inline-action-btn",
                                        aria_pressed: is_dump_active.to_string(),
                                        title: "Select multi-category dump-tab mix",
                                        onclick: {
                                            let cats_for_dump = categories.clone();
                                            let snap_for_dump = snap.clone();
                                            move |_| {
                                                let dump = dump_tab_categories(game, &cats_for_dump);
                                                if !*threshold_user_edited.peek()
                                                    && let Some(idx) = snap_for_dump.as_deref()
                                                {
                                                    let smart = smart_default_threshold(idx, &dump, cur_unit);
                                                    threshold_input.set_immediate(format_threshold_ceil(smart));
                                                }
                                                selected_categories.set(dump);
                                                categories_initialized.set(true);
                                                active_chunk.set(0);
                                                vboard.reset();
                                            }
                                        },
                                        "Dump Tab"
                                    }
                                    if active_categories.len() > 1 {
                                        button {
                                            r#type: "button",
                                            class: "inline-action-btn",
                                            onclick: move |_| {
                                                selected_categories.set(Vec::new());
                                                categories_initialized.set(true);
                                                active_chunk.set(0);
                                                vboard.reset();
                                            },
                                            "Clear"
                                        }
                                    }
                                }
                            }

                            // Threshold & quick presets row
                            div { class: "flex flex-wrap items-center gap-2.5 border-t border-line pt-2.5",
                                div { class: "flex items-center gap-2",
                                    label { r#for: "regex-threshold", class: "label-sc", "Min" }
                                    input {
                                        id: "regex-threshold",
                                        r#type: "text",
                                        inputmode: "decimal",
                                        class: if threshold_parsed.is_err() {
                                            "field field-sm field-error nums w-22 text-right"
                                        } else {
                                            "field field-sm nums w-22 text-right"
                                        },
                                        aria_invalid: threshold_parsed.is_err().to_string(),
                                        aria_describedby: if threshold_parsed.is_err() {
                                            Some("regex-validation-err")
                                        } else {
                                            None
                                        },
                                        placeholder: "10",
                                        value: "{threshold_input.draft}",
                                        oninput: move |ev| {
                                            threshold_input.set(ev.value());
                                            threshold_user_edited.set(true);
                                            active_chunk.set(0);
                                            vboard.reset();
                                        },
                                    }
                                    div { class: "seg seg-sm", role: "group", aria_label: "Threshold currency",
                                        for u in ThresholdUnit::available_for(game).iter().copied() {
                                            {
                                                let active = cur_unit == u;
                                                let snap_u = snap.clone();
                                                let cats_u = active_categories.clone();
                                                rsx! {
                                                    button {
                                                        key: "{u.short_label()}",
                                                        r#type: "button",
                                                        class: "seg-btn",
                                                        aria_pressed: active.to_string(),
                                                        title: "{u.full_label()}",
                                                        onclick: move |_| {
                                                            if cur_unit == u {
                                                                return;
                                                            }
                                                            unit.set(u);
                                                            if let Some(idx) = snap_u.as_deref()
                                                                && !cats_u.is_empty()
                                                            {
                                                                let smart = smart_default_threshold(idx, &cats_u, u);
                                                                threshold_input.set_immediate(format_threshold_ceil(smart));
                                                                threshold_user_edited.set(false);
                                                            }
                                                            active_chunk.set(0);
                                                            vboard.reset();
                                                        },
                                                        "{u.short_label()}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                div {
                                    class: "flex flex-wrap items-center gap-1",
                                    role: "group",
                                    aria_label: "Threshold presets",
                                    for preset_val in cur_unit.quick_presets().iter().copied() {
                                        {
                                            let formatted = format_preset_value(preset_val);
                                            let lbl = format!("{formatted}{}", cur_unit.short_label());
                                            let is_cur = threshold_input.draft_value().trim() == formatted;
                                            let val_click = formatted.clone();
                                            rsx! {
                                                button {
                                                    key: "{lbl}",
                                                    r#type: "button",
                                                    class: "inline-action-btn nums",
                                                    aria_pressed: is_cur.to_string(),
                                                    onclick: move |_| {
                                                        threshold_input.set_immediate(val_click.clone());
                                                        threshold_user_edited.set(true);
                                                        active_chunk.set(0);
                                                        vboard.reset();
                                                    },
                                                    "{lbl}"
                                                }
                                            }
                                        }
                                    }
                                }

                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm",
                                    disabled: active_categories.is_empty(),
                                    title: "Set lowest threshold fitting under 250 characters",
                                    onclick: {
                                        let mut fit = on_fit_250.clone();
                                        move |_| fit()
                                    },
                                    "Fit 250"
                                }
                            }
                        }

                        // Board search + segmented filter + count readout
                        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-2.5",
                            BoardSearchInput {
                                id: "regex-value-search".to_owned(),
                                value: value_search.draft_value(),
                                placeholder: "Search items, category, or token…".to_owned(),
                                aria_label: "Filter items by name, category, or token".to_owned(),
                                compact: true,
                                board_search: true,
                                container_class: "w-full sm:w-64".to_owned(),
                                oninput: move |v| {
                                    value_search.set(v);
                                    vboard.reset();
                                },
                                onclear: move |()| {
                                    value_search.clear();
                                    vboard.reset();
                                },
                            }
                            div { class: "flex flex-wrap items-center gap-3",
                                div { class: "seg seg-sm", role: "group", aria_label: "Item visibility filter",
                                    for (vf, lbl) in [
                                        (ValueFilter::Included, "Included"),
                                        (ValueFilter::BelowMin, "Below Min"),
                                        (ValueFilter::Overridden, "Overridden"),
                                        (ValueFilter::All, "All"),
                                    ] {
                                        button {
                                            key: "{lbl}",
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: (cur_value_filter == vf).to_string(),
                                            onclick: move |_| {
                                                value_filter.set(vf);
                                                vboard.reset();
                                            },
                                            "{lbl}"
                                        }
                                    }
                                }
                                span { class: "nums text-xs text-muted",
                                    "{value_result.total_included} included · {value_result.total_below} below"
                                }
                            }
                        }

                        // Virtualized Item Board
                        if active_categories.is_empty() {
                            EmptyState {
                                title: "No categories selected".to_owned(),
                                note: None,
                                if let Some(first) = categories.first() {
                                    {
                                        let first_id = first.id.clone();
                                        let first_lbl = first.label.clone();
                                        let snap_first = snap.clone();
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                class: "btn-steel btn-sm",
                                                onclick: move |_| {
                                                    let sel = vec![first_id.clone()];
                                                    if !*threshold_user_edited.peek()
                                                        && let Some(idx) = snap_first.as_deref()
                                                    {
                                                        let smart = smart_default_threshold(idx, &sel, cur_unit);
                                                        threshold_input.set_immediate(format_threshold_ceil(smart));
                                                    }
                                                    selected_categories.set(sel);
                                                    active_chunk.set(0);
                                                    vboard.reset();
                                                },
                                                "Select {first_lbl}"
                                            }
                                        }
                                    }
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm",
                                    onclick: {
                                        let cats_dump = categories.clone();
                                        let snap_dump = snap.clone();
                                        move |_| {
                                            let dump = dump_tab_categories(game, &cats_dump);
                                            if !*threshold_user_edited.peek()
                                                && let Some(idx) = snap_dump.as_deref()
                                            {
                                                let smart = smart_default_threshold(idx, &dump, cur_unit);
                                                threshold_input.set_immediate(format_threshold_ceil(smart));
                                            }
                                            selected_categories.set(dump);
                                            active_chunk.set(0);
                                            vboard.reset();
                                        }
                                    },
                                    "Dump Tab"
                                }
                            }
                        } else if has_validation_error {
                            EmptyState {
                                title: "Fix invalid threshold".to_owned(),
                                note: None,
                            }
                        } else if visible_value_items.is_empty() {
                            EmptyState {
                                title: if search_needle.is_empty() {
                                    match cur_value_filter {
                                        ValueFilter::Included => "No items at or above threshold".to_owned(),
                                        ValueFilter::BelowMin => "No items below threshold".to_owned(),
                                        ValueFilter::Overridden => "No pinned or excluded overrides".to_owned(),
                                        ValueFilter::All => "No priced items in selected categories".to_owned(),
                                    }
                                } else {
                                    "No items match search".to_owned()
                                },
                                note: None,
                                if !search_needle.is_empty() {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| {
                                            value_search.clear();
                                            vboard.reset();
                                        },
                                        "Clear search"
                                    }
                                }
                            }
                        } else {
                            div {
                                class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                "data-vboard": vboard.id(),
                                onmounted: move |_| vboard.measure(),
                                table {
                                    class: "board board-star-first",
                                    aria_rowcount: (visible_value_items.len() + 1).to_string(),
                                    thead {
                                        tr {
                                            th { scope: "col", class: "w-10", aria_label: "Override" }
                                            th { scope: "col", "Item" }
                                            if show_category_col {
                                                th { scope: "col", class: "board-detail", "Category" }
                                            }
                                            th { scope: "col", class: "board-detail", "Token" }
                                            SortableColHead {
                                                label: "Price".to_owned(),
                                                active: true,
                                                sort_dir: cur_sort_dir,
                                                align_right: true,
                                                onclick: move |()| {
                                                    price_sort_dir.set(price_sort_dir().toggle());
                                                    vboard.reset();
                                                },
                                            }
                                        }
                                    }
                                    tbody {
                                        if vwin.top_spacer_px > 0 {
                                            BoardSpacerRow { height_px: vwin.top_spacer_px }
                                        }
                                        for (offset, item) in visible_value_items[vwin.start..vwin.end].iter().enumerate() {
                                            {
                                                let idx = vwin.start + offset;
                                                let total_len = visible_value_items.len();
                                                let status = item.status;
                                                let norm_key = item.normalized_name.clone();
                                                let item_name = item.name.clone();
                                                let cat_label = item.category_label.clone();
                                                let token_opt = item.token.clone();
                                                let chunk_opt = item.chunk_index;
                                                let price_val = item.value;
                                                let is_muted = matches!(
                                                    status,
                                                    ValueItemStatus::BelowThreshold
                                                        | ValueItemStatus::ManuallyExcluded
                                                );
                                                let copy_snippet = format_value_item_copy_snippet(item);
                                                let copy_snippet_tok = copy_snippet.clone();
                                                let copy_snippet_key = copy_snippet.clone();
                                                let copy_name_row = item_name.clone();
                                                let copy_name_tok = item_name.clone();
                                                let copy_name_key = item_name.clone();

                                                let (override_glyph, override_cls, override_title, override_aria) =
                                                    match status {
                                                        ValueItemStatus::BelowThreshold => (
                                                            "+",
                                                            "regex-row-action regex-row-action-pin",
                                                            "Pin into regex",
                                                            format!("Pin {item_name}"),
                                                        ),
                                                        ValueItemStatus::Included => (
                                                            "×",
                                                            "regex-row-action regex-row-action-exclude",
                                                            "Exclude from regex",
                                                            format!("Exclude {item_name}"),
                                                        ),
                                                        ValueItemStatus::Pinned => (
                                                            "↺",
                                                            "regex-row-action regex-row-action-reset",
                                                            "Reset pin override",
                                                            format!("Reset pin for {item_name}"),
                                                        ),
                                                        ValueItemStatus::ManuallyExcluded => (
                                                            "↺",
                                                            "regex-row-action regex-row-action-reset-excl",
                                                            "Reset exclude override",
                                                            format!("Reset exclude for {item_name}"),
                                                        ),
                                                    };

                                                rsx! {
                                                    tr {
                                                        id: "regex-val-row-{idx}",
                                                        key: "{norm_key}",
                                                        tabindex: "0",
                                                        aria_rowindex: (idx + 2).to_string(),
                                                        onclick: move |_| {
                                                            if copy_to_clipboard(&copy_snippet) {
                                                                notif_bus.emit(ephemeral_info(format!(
                                                                    "Copied token for {copy_name_row}: {copy_snippet}"
                                                                )));
                                                            } else {
                                                                notif_bus.emit(clipboard_error_alert());
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if let Some(BoardRowAction::Activate) =
                                                                vboard.handle_row_keydown(
                                                                    &ev,
                                                                    idx,
                                                                    total_len,
                                                                    "regex-val-row",
                                                                )
                                                            {
                                                                if copy_to_clipboard(&copy_snippet_key) {
                                                                    notif_bus.emit(ephemeral_info(format!(
                                                                        "Copied token for {copy_name_key}: {copy_snippet_key}"
                                                                    )));
                                                                } else {
                                                                    notif_bus.emit(clipboard_error_alert());
                                                                }
                                                            }
                                                        },
                                                        // Column 1: Override toggle
                                                        td { class: "w-10 text-center",
                                                            button {
                                                                r#type: "button",
                                                                class: "{override_cls}",
                                                                title: "{override_title}",
                                                                aria_label: "{override_aria}",
                                                                onkeydown: move |ev| stop_button_activation_propagation(&ev),
                                                                onclick: move |ev| {
                                                                    ev.stop_propagation();
                                                                    let mut pins = pinned_names();
                                                                    let mut excls = excluded_names();
                                                                    match status {
                                                                        ValueItemStatus::BelowThreshold => {
                                                                            excls.retain(|n| n != &norm_key);
                                                                            if !pins.contains(&norm_key) {
                                                                                pins.push(norm_key.clone());
                                                                            }
                                                                        }
                                                                        ValueItemStatus::Included => {
                                                                            pins.retain(|n| n != &norm_key);
                                                                            if !excls.contains(&norm_key) {
                                                                                excls.push(norm_key.clone());
                                                                            }
                                                                        }
                                                                        ValueItemStatus::Pinned
                                                                        | ValueItemStatus::ManuallyExcluded => {
                                                                            pins.retain(|n| n != &norm_key);
                                                                            excls.retain(|n| n != &norm_key);
                                                                        }
                                                                    }
                                                                    pinned_names.set(pins);
                                                                    excluded_names.set(excls);
                                                                },
                                                                "{override_glyph}"
                                                            }
                                                        }
                                                        // Column 2: Item + override status tag
                                                        td { class: "max-w-[360px]",
                                                            div { class: "flex items-center gap-2 min-w-0",
                                                                span {
                                                                    class: if is_muted {
                                                                        "truncate text-faint"
                                                                    } else {
                                                                        "row-primary truncate"
                                                                    },
                                                                    title: "{item_name}",
                                                                    "{item_name}"
                                                                }
                                                                if status == ValueItemStatus::Pinned {
                                                                    span { class: "tag tag-buy shrink-0", "+ Pinned" }
                                                                } else if status == ValueItemStatus::ManuallyExcluded {
                                                                    span { class: "tag tag-warn shrink-0", "- Excluded" }
                                                                }
                                                            }
                                                        }
                                                        // Column 3 (conditional): Category
                                                        if show_category_col {
                                                            td { class: "board-detail text-xs text-muted",
                                                                "{cat_label}"
                                                            }
                                                        }
                                                        // Column 4: Token (+ chunk part badge when multi-chunk)
                                                        td { class: "board-detail max-w-[260px]",
                                                            if let Some(tok) = token_opt {
                                                                div { class: "flex items-center gap-1.5 min-w-0",
                                                                    button {
                                                                        r#type: "button",
                                                                        class: "truncate font-mono text-xs text-muted hover:text-value cursor-pointer text-left",
                                                                        title: "Copy token for {copy_name_tok}",
                                                                        onkeydown: move |ev| stop_button_activation_propagation(&ev),
                                                                        onclick: move |ev| {
                                                                            ev.stop_propagation();
                                                                            if copy_to_clipboard(&copy_snippet_tok) {
                                                                                notif_bus.emit(ephemeral_info(format!(
                                                                                    "Copied token for {copy_name_tok}: {copy_snippet_tok}"
                                                                                )));
                                                                            } else {
                                                                                notif_bus.emit(clipboard_error_alert());
                                                                            }
                                                                        },
                                                                        "{tok}"
                                                                    }
                                                                    if multi_chunk
                                                                        && let Some(ci) = chunk_opt
                                                                    {
                                                                        button {
                                                                            r#type: "button",
                                                                            class: "inline-action-btn nums shrink-0",
                                                                            aria_pressed: (ci == safe_chunk_idx).to_string(),
                                                                            title: "Switch to Part {ci + 1}",
                                                                            onkeydown: move |ev| stop_button_activation_propagation(&ev),
                                                                            onclick: move |ev| {
                                                                                ev.stop_propagation();
                                                                                active_chunk.set(ci);
                                                                            },
                                                                            "P{ci + 1}"
                                                                        }
                                                                    }
                                                                }
                                                            } else {
                                                                span { class: "font-mono text-xs text-faint", "—" }
                                                            }
                                                        }
                                                        // Column 5: Price
                                                        td { class: "text-right",
                                                            PriceFigure {
                                                                value: price_val,
                                                                unit: cur_unit.short_label().to_owned(),
                                                                muted: is_muted,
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

                // Rolling modes (2-column grouped card grid + Active Rules tray)
                if cur_mode != BuilderMode::Value {
                    div { class: "min-h-0 flex-1 overflow-y-auto pr-0.5",
                        // Map / Waystone Rolling
                        if cur_mode == BuilderMode::MapRolling {
                            div { class: "grid grid-cols-1 lg:grid-cols-2 gap-4 items-start",
                                // Left column: Numeric Floors + Custom Excludes
                                div { class: "space-y-4",
                                    div { class: "panel-card p-4 space-y-3",
                                        div { class: "flex items-center justify-between gap-2",
                                            span { class: "label-sc", "Numeric Floors" }
                                            if has_any_map_floor {
                                                button {
                                                    r#type: "button",
                                                    class: "inline-action-btn",
                                                    onclick: move |_| {
                                                        min_quantity.clear();
                                                        min_rarity.clear();
                                                        min_pack_size.clear();
                                                        min_scarabs.clear();
                                                        min_currency.clear();
                                                        min_waystone_drop.clear();
                                                    },
                                                    "Clear"
                                                }
                                            }
                                        }
                                        div { class: "grid grid-cols-2 sm:grid-cols-3 gap-3",
                                            if game == Game::Poe2 {
                                                NumericThresholdField {
                                                    id: "regex-waystone-drop",
                                                    label: "Drop ≥ %",
                                                    value: min_waystone_drop.draft_value(),
                                                    invalid: drop_parsed.is_err(),
                                                    on_input: move |v| min_waystone_drop.set(v),
                                                }
                                            }
                                            NumericThresholdField {
                                                id: "regex-min-quant",
                                                label: "Quant ≥ %",
                                                value: min_quantity.draft_value(),
                                                invalid: quant_parsed.is_err(),
                                                on_input: move |v| min_quantity.set(v),
                                            }
                                            NumericThresholdField {
                                                id: "regex-min-rarity",
                                                label: "Rarity ≥ %",
                                                value: min_rarity.draft_value(),
                                                invalid: rarity_parsed.is_err(),
                                                on_input: move |v| min_rarity.set(v),
                                            }
                                            NumericThresholdField {
                                                id: "regex-min-pack",
                                                label: "Pack ≥ %",
                                                value: min_pack_size.draft_value(),
                                                invalid: pack_parsed.is_err(),
                                                on_input: move |v| min_pack_size.set(v),
                                            }
                                            if game == Game::Poe1 {
                                                NumericThresholdField {
                                                    id: "regex-min-scarabs",
                                                    label: "Scarabs ≥ %",
                                                    value: min_scarabs.draft_value(),
                                                    invalid: scarabs_parsed.is_err(),
                                                    on_input: move |v| min_scarabs.set(v),
                                                }
                                                NumericThresholdField {
                                                    id: "regex-min-currency",
                                                    label: "Currency ≥ %",
                                                    value: min_currency.draft_value(),
                                                    invalid: currency_parsed.is_err(),
                                                    on_input: move |v| min_currency.set(v),
                                                }
                                            }
                                        }
                                        if let Some(err) = map_validation_err.as_deref() {
                                            div { class: "flex items-center gap-1.5 text-xs text-danger-text",
                                                Glyph { kind: GlyphKind::Warn, size: 12 }
                                                span { "{err}" }
                                            }
                                        }
                                    }

                                    // Custom Excludes (instant chip input synced to Settings Danger Mods)
                                    div { class: "panel-card p-4 space-y-3",
                                        CustomExcludesChipInput {
                                            id: "regex-danger-custom",
                                            heading: "Custom Excludes",
                                            placeholder: "Phrase + Enter or comma",
                                            phrases: danger_mods.custom_phrases.clone(),
                                            draft: custom_danger_input(),
                                            on_draft_change: move |v: String| {
                                                let (next_phrases, remainder, changed) =
                                                    extract_comma_chips(&danger_custom_sig.peek(), &v);
                                                if changed {
                                                    on_update_danger_mods.call(DangerModConfig {
                                                        enabled_presets: danger_presets_sig.peek().clone(),
                                                        custom_phrases: next_phrases,
                                                    });
                                                }
                                                custom_danger_input.set(remainder);
                                            },
                                            on_commit: move |()| {
                                                let cur_draft = custom_danger_input();
                                                let (next_phrases, changed) =
                                                    commit_custom_chips(&danger_custom_sig.peek(), &cur_draft);
                                                if changed {
                                                    on_update_danger_mods.call(DangerModConfig {
                                                        enabled_presets: danger_presets_sig.peek().clone(),
                                                        custom_phrases: next_phrases,
                                                    });
                                                }
                                                custom_danger_input.set(String::new());
                                            },
                                            on_remove: move |phrase: String| {
                                                let next_phrases =
                                                    remove_custom_chip(&danger_custom_sig.peek(), &phrase);
                                                on_update_danger_mods.call(DangerModConfig {
                                                    enabled_presets: danger_presets_sig.peek().clone(),
                                                    custom_phrases: next_phrases,
                                                });
                                            },
                                            on_clear: move |()| {
                                                custom_danger_input.set(String::new());
                                                on_update_danger_mods.call(DangerModConfig {
                                                    enabled_presets: danger_presets_sig.peek().clone(),
                                                    custom_phrases: Vec::new(),
                                                });
                                            },
                                        }
                                    }
                                }

                                // Right column: Exclude Danger Mods (3 Settings clusters, game-filtered)
                                div { class: "panel-card p-4 space-y-3",
                                    div { class: "flex flex-wrap items-center justify-between gap-2",
                                        span { class: "label-sc", "Exclude Danger Mods" }
                                        div { class: "flex items-center gap-1.5",
                                            button {
                                                r#type: "button",
                                                class: "inline-action-btn",
                                                title: "Reset presets to defaults",
                                                onclick: move |_| {
                                                    on_update_danger_mods.call(DangerModConfig {
                                                        enabled_presets: danger_presets_defaults_for_game(
                                                            &danger_presets_sig.peek(),
                                                            game,
                                                        ),
                                                        custom_phrases: danger_custom_sig.peek().clone(),
                                                    });
                                                },
                                                "Defaults"
                                            }
                                            button {
                                                r#type: "button",
                                                class: "inline-action-btn",
                                                title: "Disable all danger-mod presets",
                                                onclick: move |_| {
                                                    on_update_danger_mods.call(DangerModConfig {
                                                        enabled_presets: danger_presets_cleared_for_game(
                                                            &danger_presets_sig.peek(),
                                                            game,
                                                        ),
                                                        custom_phrases: danger_custom_sig.peek().clone(),
                                                    });
                                                },
                                                "None"
                                            }
                                            if let Some(open_dm) = on_open_danger_mods {
                                                button {
                                                    r#type: "button",
                                                    class: "inline-action-btn",
                                                    title: "Open Danger Mods in Settings",
                                                    onclick: move |_| open_dm.call(()),
                                                    span { "Settings" }
                                                    Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "space-y-3",
                                        for (heading, presets) in danger_groups {
                                            div {
                                                key: "dg-{heading}",
                                                class: "space-y-1.5",
                                                span { class: "label-sc block text-faint", "{heading}" }
                                                div {
                                                    class: "flex flex-wrap gap-1.5",
                                                    role: "group",
                                                    aria_label: "{heading} danger modifier presets",
                                                    for preset in presets {
                                                        {
                                                            let active = danger_mods.is_enabled(preset);
                                                            let next_cfg = DangerModConfig {
                                                                enabled_presets: danger_mods
                                                                    .with_toggled(preset)
                                                                    .enabled_presets,
                                                                custom_phrases: danger_mods.custom_phrases.clone(),
                                                            };
                                                            rsx! {
                                                                button {
                                                                    key: "{preset.label()}",
                                                                    r#type: "button",
                                                                    class: "pill-toggle pill-toggle-exclude",
                                                                    aria_pressed: active.to_string(),
                                                                    title: "{preset.tooltip()}",
                                                                    onclick: move |_| on_update_danger_mods.call(next_cfg.clone()),
                                                                    if active {
                                                                        span { aria_hidden: "true", "-" }
                                                                    }
                                                                    span { "{preset.label()}" }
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

                        // Precursor Tablets (PoE 2)
                        if cur_mode == BuilderMode::TabletRolling {
                            {
                                let cur_types = tab_types();
                                let cur_pos = tab_pos_presets();
                                let cur_exc = tab_exc_presets();
                                let cur_match = tab_match_mode();
                                let cur_filter = tab_mod_filter();
                                let visible_groups: Vec<(&str, Vec<TabletModPreset>)> = TABLET_MOD_GROUPS
                                    .iter()
                                    .filter_map(|&(group_title, presets)| {
                                        let matching: Vec<TabletModPreset> = presets
                                            .iter()
                                            .copied()
                                            .filter(|p| {
                                                mod_matches_query(
                                                    group_title,
                                                    p.label(),
                                                    p.tooltip(),
                                                    &cur_filter,
                                                )
                                            })
                                            .collect();
                                        (!matching.is_empty()).then_some((group_title, matching))
                                    })
                                    .collect();
                                rsx! {
                                    div { class: "grid grid-cols-1 lg:grid-cols-2 gap-4 items-start",
                                        // Left column: Numeric Floors, Tablet Type, Exclude Mods + Custom
                                        div { class: "space-y-4",
                                            div { class: "panel-card p-4 space-y-3",
                                                div { class: "flex items-center justify-between gap-2",
                                                    span { class: "label-sc", "Numeric Floors" }
                                                    if has_any_tablet_floor {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| {
                                                                tab_min_uses.clear();
                                                                tab_min_quant.clear();
                                                                tab_min_rarity.clear();
                                                                tab_min_rare_mobs.clear();
                                                                tab_min_pack.clear();
                                                                tab_min_magic_mobs.clear();
                                                            },
                                                            "Clear"
                                                        }
                                                    }
                                                }
                                                div { class: "grid grid-cols-2 sm:grid-cols-3 gap-3",
                                                    NumericThresholdField {
                                                        id: "regex-tab-uses",
                                                        label: "Uses ≥",
                                                        value: tab_min_uses.draft_value(),
                                                        invalid: tab_uses_parsed.is_err(),
                                                        on_input: move |v| tab_min_uses.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-tab-quant",
                                                        label: "Quant ≥ %",
                                                        value: tab_min_quant.draft_value(),
                                                        invalid: tab_quant_parsed.is_err(),
                                                        on_input: move |v| tab_min_quant.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-tab-rarity",
                                                        label: "Rarity ≥ %",
                                                        value: tab_min_rarity.draft_value(),
                                                        invalid: tab_rarity_parsed.is_err(),
                                                        on_input: move |v| tab_min_rarity.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-tab-rare-mobs",
                                                        label: "Rare Mobs ≥ %",
                                                        value: tab_min_rare_mobs.draft_value(),
                                                        invalid: tab_rare_parsed.is_err(),
                                                        on_input: move |v| tab_min_rare_mobs.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-tab-pack",
                                                        label: "Pack ≥ %",
                                                        value: tab_min_pack.draft_value(),
                                                        invalid: tab_pack_parsed.is_err(),
                                                        on_input: move |v| tab_min_pack.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-tab-magic-mobs",
                                                        label: "Magic Mobs ≥ %",
                                                        value: tab_min_magic_mobs.draft_value(),
                                                        invalid: tab_magic_parsed.is_err(),
                                                        on_input: move |v| tab_min_magic_mobs.set(v),
                                                    }
                                                }
                                                if let Some(err) = tablet_validation_err.as_deref() {
                                                    div { class: "flex items-center gap-1.5 text-xs text-danger-text",
                                                        Glyph { kind: GlyphKind::Warn, size: 12 }
                                                        span { "{err}" }
                                                    }
                                                }
                                            }

                                            div { class: "panel-card p-4 space-y-2.5",
                                                div { class: "flex items-center justify-between gap-2",
                                                    span { class: "label-sc", "Tablet Type" }
                                                    if !cur_types.is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| tab_types.set(Vec::new()),
                                                            "Any"
                                                        }
                                                    }
                                                }
                                                div {
                                                    class: "flex flex-wrap gap-1.5",
                                                    role: "group",
                                                    aria_label: "Precursor Tablet base types",
                                                    for kind in TabletTypePreset::ALL {
                                                        {
                                                            let active = cur_types.contains(&kind);
                                                            rsx! {
                                                                button {
                                                                    key: "{kind.label()}",
                                                                    r#type: "button",
                                                                    class: "pill-toggle",
                                                                    aria_pressed: active.to_string(),
                                                                    title: "{kind.tooltip()}",
                                                                    onclick: move |_| {
                                                                        let mut next = tab_types();
                                                                        toggle_preset(&mut next, kind);
                                                                        tab_types.set(next);
                                                                    },
                                                                    if active {
                                                                        span { aria_hidden: "true", "+" }
                                                                    }
                                                                    span { "{kind.label()}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }

                                            div { class: "panel-card p-4 space-y-3",
                                                div { class: "flex items-center justify-between gap-2",
                                                    span { class: "label-sc", "Exclude Mods" }
                                                    if !cur_exc.is_empty() || !tab_custom_phrases().is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| {
                                                                tab_exc_presets.set(Vec::new());
                                                                tab_custom_phrases.set(Vec::new());
                                                                tab_custom_draft.set(String::new());
                                                            },
                                                            "None"
                                                        }
                                                    }
                                                }
                                                div {
                                                    class: "flex flex-wrap gap-1.5",
                                                    role: "group",
                                                    aria_label: "Precursor Tablet excluded modifiers",
                                                    for preset in TabletExcludePreset::ALL {
                                                        {
                                                            let active = cur_exc.contains(&preset);
                                                            rsx! {
                                                                button {
                                                                    key: "{preset.label()}",
                                                                    r#type: "button",
                                                                    class: "pill-toggle pill-toggle-exclude",
                                                                    aria_pressed: active.to_string(),
                                                                    title: "{preset.tooltip()}",
                                                                    onclick: move |_| {
                                                                        let mut next_req = tab_pos_presets();
                                                                        let mut next_exc = tab_exc_presets();
                                                                        let cleared = toggle_tablet_exclude(
                                                                            &mut next_req,
                                                                            &mut next_exc,
                                                                            preset,
                                                                        );
                                                                        tab_pos_presets.set(next_req);
                                                                        tab_exc_presets.set(next_exc);
                                                                        if !cleared.is_empty() {
                                                                            notif_bus.emit(ephemeral_info(format!(
                                                                                "Cleared conflicting require: {}",
                                                                                cleared.join(", ")
                                                                            )));
                                                                        }
                                                                    },
                                                                    if active {
                                                                        span { aria_hidden: "true", "-" }
                                                                    }
                                                                    span { "{preset.label()}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                div { class: "border-t border-line pt-3",
                                                    CustomExcludesChipInput {
                                                        id: "regex-tab-custom-exc",
                                                        heading: "Custom Excludes",
                                                        placeholder: "Phrase + Enter or comma",
                                                        phrases: tab_custom_phrases(),
                                                        draft: tab_custom_draft(),
                                                        on_draft_change: move |v: String| {
                                                            let (next, rem, changed) =
                                                                extract_comma_chips(&tab_custom_phrases.peek(), &v);
                                                            if changed {
                                                                tab_custom_phrases.set(next);
                                                            }
                                                            tab_custom_draft.set(rem);
                                                        },
                                                        on_commit: move |()| {
                                                            let cur = tab_custom_draft();
                                                            let (next, changed) =
                                                                commit_custom_chips(&tab_custom_phrases.peek(), &cur);
                                                            if changed {
                                                                tab_custom_phrases.set(next);
                                                            }
                                                            tab_custom_draft.set(String::new());
                                                        },
                                                        on_remove: move |phrase: String| {
                                                            let next = remove_custom_chip(
                                                                &tab_custom_phrases.peek(),
                                                                &phrase,
                                                            );
                                                            tab_custom_phrases.set(next);
                                                        },
                                                        on_clear: move |()| {
                                                            tab_custom_phrases.set(Vec::new());
                                                            tab_custom_draft.set(String::new());
                                                        },
                                                    }
                                                }
                                            }
                                        }

                                        // Right column: Require Mods (grouped + searchable)
                                        div { class: "panel-card p-4 space-y-3",
                                            div { class: "flex flex-wrap items-center justify-between gap-2",
                                                span { class: "label-sc", "Require Mods" }
                                                div { class: "flex items-center gap-2",
                                                    div { class: "seg seg-sm", role: "group", aria_label: "Positive modifier match mode",
                                                        for mm in [PresetMatchMode::All, PresetMatchMode::Any] {
                                                            button {
                                                                key: "{mm.label()}",
                                                                r#type: "button",
                                                                class: "seg-btn",
                                                                aria_pressed: (cur_match == mm).to_string(),
                                                                onclick: move |_| tab_match_mode.set(mm),
                                                                "{mm.label()}"
                                                            }
                                                        }
                                                    }
                                                    if !cur_pos.is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| tab_pos_presets.set(Vec::new()),
                                                            "None"
                                                        }
                                                    }
                                                }
                                            }

                                            BoardSearchInput {
                                                id: "regex-tab-mod-filter".to_owned(),
                                                value: cur_filter.clone(),
                                                placeholder: "Filter mods…".to_owned(),
                                                aria_label: "Filter Precursor Tablet modifiers".to_owned(),
                                                compact: true,
                                                board_search: false,
                                                container_class: "w-full".to_owned(),
                                                oninput: move |v| tab_mod_filter.set(v),
                                                onclear: move |()| tab_mod_filter.set(String::new()),
                                            }

                                            if visible_groups.is_empty() {
                                                div { class: "flex items-center justify-between gap-2 rounded-xs border border-line bg-sunken px-3 py-2 text-xs text-muted",
                                                    span { "No mods match \"{cur_filter.trim()}\"." }
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-ghost btn-sm",
                                                        onclick: move |_| tab_mod_filter.set(String::new()),
                                                        "Clear"
                                                    }
                                                }
                                            } else {
                                                div { class: "space-y-3",
                                                    for (group_title, presets) in visible_groups {
                                                        div {
                                                            key: "tgrp-{group_title}",
                                                            class: "space-y-1.5",
                                                            span { class: "label-sc block text-faint", "{group_title}" }
                                                            div {
                                                                class: "flex flex-wrap gap-1.5",
                                                                role: "group",
                                                                aria_label: "{group_title} tablet modifiers",
                                                                for preset in presets {
                                                                    {
                                                                        let active = cur_pos.contains(&preset);
                                                                        rsx! {
                                                                            button {
                                                                                key: "{preset.label()}",
                                                                                r#type: "button",
                                                                                class: "pill-toggle",
                                                                                aria_pressed: active.to_string(),
                                                                                title: "{preset.tooltip()}",
                                                                                onclick: move |_| {
                                                                                    let mut next_req = tab_pos_presets();
                                                                                    let mut next_exc = tab_exc_presets();
                                                                                    let cleared = toggle_tablet_require(
                                                                                        &mut next_req,
                                                                                        &mut next_exc,
                                                                                        preset,
                                                                                    );
                                                                                    tab_pos_presets.set(next_req);
                                                                                    tab_exc_presets.set(next_exc);
                                                                                    if !cleared.is_empty() {
                                                                                        notif_bus.emit(ephemeral_info(format!(
                                                                                            "Cleared conflicting exclude: {}",
                                                                                            cleared.join(", ")
                                                                                        )));
                                                                                    }
                                                                                },
                                                                                if active {
                                                                                    span { aria_hidden: "true", "+" }
                                                                                }
                                                                                span { "{preset.label()}" }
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

                        // Sekhema Relics (PoE 2)
                        if cur_mode == BuilderMode::RelicRolling {
                            {
                                let cur_bases = rel_bases();
                                let cur_pos = rel_pos_presets();
                                let cur_exc = rel_exc_presets();
                                let cur_match = rel_match_mode();
                                let cur_filter = rel_mod_filter();
                                let visible_groups: Vec<(&str, Vec<RelicModPreset>)> = RELIC_MOD_GROUPS
                                    .iter()
                                    .filter_map(|&(group_title, presets)| {
                                        let matching: Vec<RelicModPreset> = presets
                                            .iter()
                                            .copied()
                                            .filter(|p| {
                                                mod_matches_query(
                                                    group_title,
                                                    p.label(),
                                                    p.tooltip(),
                                                    &cur_filter,
                                                )
                                            })
                                            .collect();
                                        (!matching.is_empty()).then_some((group_title, matching))
                                    })
                                    .collect();
                                rsx! {
                                    div { class: "grid grid-cols-1 lg:grid-cols-2 gap-4 items-start",
                                        // Left column: Numeric Floors, Relic Base, Exclude Mods + Custom
                                        div { class: "space-y-4",
                                            div { class: "panel-card p-4 space-y-3",
                                                div { class: "flex items-center justify-between gap-2",
                                                    span { class: "label-sc", "Numeric Floors" }
                                                    if has_any_relic_floor {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| {
                                                                rel_min_honour_res.clear();
                                                                rel_min_max_honour.clear();
                                                                rel_min_boss_dmg.clear();
                                                                rel_min_relic_qty.clear();
                                                                rel_min_merchant.clear();
                                                                rel_min_move_spd.clear();
                                                            },
                                                            "Clear"
                                                        }
                                                    }
                                                }
                                                div { class: "grid grid-cols-2 sm:grid-cols-3 gap-3",
                                                    NumericThresholdField {
                                                        id: "regex-rel-hres",
                                                        label: "Honour Res ≥ %",
                                                        value: rel_min_honour_res.draft_value(),
                                                        invalid: rel_hres_parsed.is_err(),
                                                        on_input: move |v| rel_min_honour_res.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-rel-maxh",
                                                        label: "Max Honour ≥ %",
                                                        value: rel_min_max_honour.draft_value(),
                                                        invalid: rel_maxh_parsed.is_err(),
                                                        on_input: move |v| rel_min_max_honour.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-rel-boss",
                                                        label: "Boss Dmg ≥ %",
                                                        value: rel_min_boss_dmg.draft_value(),
                                                        invalid: rel_boss_parsed.is_err(),
                                                        on_input: move |v| rel_min_boss_dmg.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-rel-rqty",
                                                        label: "Relic Qty ≥ %",
                                                        value: rel_min_relic_qty.draft_value(),
                                                        invalid: rel_rqty_parsed.is_err(),
                                                        on_input: move |v| rel_min_relic_qty.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-rel-merch",
                                                        label: "Merchant ≥",
                                                        value: rel_min_merchant.draft_value(),
                                                        invalid: rel_merch_parsed.is_err(),
                                                        on_input: move |v| rel_min_merchant.set(v),
                                                    }
                                                    NumericThresholdField {
                                                        id: "regex-rel-move",
                                                        label: "Move Spd ≥ %",
                                                        value: rel_min_move_spd.draft_value(),
                                                        invalid: rel_move_parsed.is_err(),
                                                        on_input: move |v| rel_min_move_spd.set(v),
                                                    }
                                                }
                                                if let Some(err) = relic_validation_err.as_deref() {
                                                    div { class: "flex items-center gap-1.5 text-xs text-danger-text",
                                                        Glyph { kind: GlyphKind::Warn, size: 12 }
                                                        span { "{err}" }
                                                    }
                                                }
                                            }

                                            div { class: "panel-card p-4 space-y-2.5",
                                                div { class: "flex items-center justify-between gap-2",
                                                    span { class: "label-sc", "Relic Base" }
                                                    if !cur_bases.is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| rel_bases.set(Vec::new()),
                                                            "Any"
                                                        }
                                                    }
                                                }
                                                div {
                                                    class: "flex flex-wrap gap-1.5",
                                                    role: "group",
                                                    aria_label: "Sekhema Relic base shapes",
                                                    for base in RelicBasePreset::ALL {
                                                        {
                                                            let active = cur_bases.contains(&base);
                                                            rsx! {
                                                                button {
                                                                    key: "{base.label()}",
                                                                    r#type: "button",
                                                                    class: "pill-toggle",
                                                                    aria_pressed: active.to_string(),
                                                                    title: "{base.tooltip()}",
                                                                    onclick: move |_| {
                                                                        let mut next = rel_bases();
                                                                        toggle_preset(&mut next, base);
                                                                        rel_bases.set(next);
                                                                    },
                                                                    if active {
                                                                        span { aria_hidden: "true", "+" }
                                                                    }
                                                                    span { "{base.label()}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }

                                            div { class: "panel-card p-4 space-y-3",
                                                div { class: "flex items-center justify-between gap-2",
                                                    span { class: "label-sc", "Exclude Mods" }
                                                    if !cur_exc.is_empty() || !rel_custom_phrases().is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| {
                                                                rel_exc_presets.set(Vec::new());
                                                                rel_custom_phrases.set(Vec::new());
                                                                rel_custom_draft.set(String::new());
                                                            },
                                                            "None"
                                                        }
                                                    }
                                                }
                                                div {
                                                    class: "flex flex-wrap gap-1.5",
                                                    role: "group",
                                                    aria_label: "Sekhema Relic excluded modifiers",
                                                    for preset in RelicExcludePreset::ALL {
                                                        {
                                                            let active = cur_exc.contains(&preset);
                                                            rsx! {
                                                                button {
                                                                    key: "{preset.label()}",
                                                                    r#type: "button",
                                                                    class: "pill-toggle pill-toggle-exclude",
                                                                    aria_pressed: active.to_string(),
                                                                    title: "{preset.tooltip()}",
                                                                    onclick: move |_| {
                                                                        let mut next_req = rel_pos_presets();
                                                                        let mut next_exc = rel_exc_presets();
                                                                        let cleared = toggle_relic_exclude(
                                                                            &mut next_req,
                                                                            &mut next_exc,
                                                                            preset,
                                                                        );
                                                                        rel_pos_presets.set(next_req);
                                                                        rel_exc_presets.set(next_exc);
                                                                        if !cleared.is_empty() {
                                                                            notif_bus.emit(ephemeral_info(format!(
                                                                                "Cleared conflicting require: {}",
                                                                                cleared.join(", ")
                                                                            )));
                                                                        }
                                                                    },
                                                                    if active {
                                                                        span { aria_hidden: "true", "-" }
                                                                    }
                                                                    span { "{preset.label()}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                div { class: "border-t border-line pt-3",
                                                    CustomExcludesChipInput {
                                                        id: "regex-rel-custom-exc",
                                                        heading: "Custom Excludes",
                                                        placeholder: "Phrase + Enter or comma",
                                                        phrases: rel_custom_phrases(),
                                                        draft: rel_custom_draft(),
                                                        on_draft_change: move |v: String| {
                                                            let (next, rem, changed) =
                                                                extract_comma_chips(&rel_custom_phrases.peek(), &v);
                                                            if changed {
                                                                rel_custom_phrases.set(next);
                                                            }
                                                            rel_custom_draft.set(rem);
                                                        },
                                                        on_commit: move |()| {
                                                            let cur = rel_custom_draft();
                                                            let (next, changed) =
                                                                commit_custom_chips(&rel_custom_phrases.peek(), &cur);
                                                            if changed {
                                                                rel_custom_phrases.set(next);
                                                            }
                                                            rel_custom_draft.set(String::new());
                                                        },
                                                        on_remove: move |phrase: String| {
                                                            let next = remove_custom_chip(
                                                                &rel_custom_phrases.peek(),
                                                                &phrase,
                                                            );
                                                            rel_custom_phrases.set(next);
                                                        },
                                                        on_clear: move |()| {
                                                            rel_custom_phrases.set(Vec::new());
                                                            rel_custom_draft.set(String::new());
                                                        },
                                                    }
                                                }
                                            }
                                        }

                                        // Right column: Require Mods (grouped + searchable)
                                        div { class: "panel-card p-4 space-y-3",
                                            div { class: "flex flex-wrap items-center justify-between gap-2",
                                                span { class: "label-sc", "Require Mods" }
                                                div { class: "flex items-center gap-2",
                                                    div { class: "seg seg-sm", role: "group", aria_label: "Positive modifier match mode",
                                                        for mm in [PresetMatchMode::All, PresetMatchMode::Any] {
                                                            button {
                                                                key: "{mm.label()}",
                                                                r#type: "button",
                                                                class: "seg-btn",
                                                                aria_pressed: (cur_match == mm).to_string(),
                                                                onclick: move |_| rel_match_mode.set(mm),
                                                                "{mm.label()}"
                                                            }
                                                        }
                                                    }
                                                    if !cur_pos.is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn",
                                                            onclick: move |_| rel_pos_presets.set(Vec::new()),
                                                            "None"
                                                        }
                                                    }
                                                }
                                            }

                                            BoardSearchInput {
                                                id: "regex-rel-mod-filter".to_owned(),
                                                value: cur_filter.clone(),
                                                placeholder: "Filter mods…".to_owned(),
                                                aria_label: "Filter Sekhema Relic modifiers".to_owned(),
                                                compact: true,
                                                board_search: false,
                                                container_class: "w-full".to_owned(),
                                                oninput: move |v| rel_mod_filter.set(v),
                                                onclear: move |()| rel_mod_filter.set(String::new()),
                                            }

                                            if visible_groups.is_empty() {
                                                div { class: "flex items-center justify-between gap-2 rounded-xs border border-line bg-sunken px-3 py-2 text-xs text-muted",
                                                    span { "No mods match \"{cur_filter.trim()}\"." }
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-ghost btn-sm",
                                                        onclick: move |_| rel_mod_filter.set(String::new()),
                                                        "Clear"
                                                    }
                                                }
                                            } else {
                                                div { class: "space-y-3",
                                                    for (group_title, presets) in visible_groups {
                                                        div {
                                                            key: "rgrp-{group_title}",
                                                            class: "space-y-1.5",
                                                            span { class: "label-sc block text-faint", "{group_title}" }
                                                            div {
                                                                class: "flex flex-wrap gap-1.5",
                                                                role: "group",
                                                                aria_label: "{group_title} relic modifiers",
                                                                for preset in presets {
                                                                    {
                                                                        let active = cur_pos.contains(&preset);
                                                                        rsx! {
                                                                            button {
                                                                                key: "{preset.label()}",
                                                                                r#type: "button",
                                                                                class: "pill-toggle",
                                                                                aria_pressed: active.to_string(),
                                                                                title: "{preset.tooltip()}",
                                                                                onclick: move |_| {
                                                                                    let mut next_req = rel_pos_presets();
                                                                                    let mut next_exc = rel_exc_presets();
                                                                                    let cleared = toggle_relic_require(
                                                                                        &mut next_req,
                                                                                        &mut next_exc,
                                                                                        preset,
                                                                                    );
                                                                                    rel_pos_presets.set(next_req);
                                                                                    rel_exc_presets.set(next_exc);
                                                                                    if !cleared.is_empty() {
                                                                                        notif_bus.emit(ephemeral_info(format!(
                                                                                            "Cleared conflicting exclude: {}",
                                                                                            cleared.join(", ")
                                                                                        )));
                                                                                    }
                                                                                },
                                                                                if active {
                                                                                    span { aria_hidden: "true", "+" }
                                                                                }
                                                                                span { "{preset.label()}" }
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

                    // Collapsible Active Rules Tray below Rolling Mode grid
                    div { class: "panel-card shrink-0 overflow-hidden",
                        button {
                            r#type: "button",
                            class: "flex w-full cursor-pointer items-center justify-between gap-2 px-4 py-2.5 text-left transition-colors duration-fast hover:bg-hover",
                            aria_expanded: rules_tray_open().to_string(),
                            onclick: move |_| rules_tray_open.toggle(),
                            div { class: "flex items-center gap-2.5",
                                span { class: "label-sc nums", "Active Rules ({total_rolling_rules})" }
                                if !rolling_result.overflow.is_empty() {
                                    span { class: "tag tag-warn nums",
                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                        "Overflow ({rolling_result.overflow.len()})"
                                    }
                                }
                            }
                            div { class: "flex items-center gap-1.5 text-xs text-muted",
                                span {
                                    if rules_tray_open() { "Hide" } else { "Show" }
                                }
                                Glyph {
                                    kind: if rules_tray_open() {
                                        GlyphKind::ChevronDown
                                    } else {
                                        GlyphKind::ChevronRight
                                    },
                                    size: 12,
                                }
                            }
                        }

                        if rules_tray_open() {
                            div { class: "max-h-[220px] overflow-y-auto border-t border-line bg-sunken",
                                if total_rolling_rules == 0 {
                                    div { class: "px-4 py-3 text-xs text-faint", "No active rules" }
                                } else {
                                    table { class: "board",
                                        thead {
                                            tr {
                                                th { scope: "col", "Rule" }
                                                th { scope: "col", "Action" }
                                                th { scope: "col", "Token" }
                                            }
                                        }
                                        tbody {
                                            for (idx, (row, is_overflow)) in rolling_result
                                                .matched
                                                .iter()
                                                .map(|r| (r, false))
                                                .chain(rolling_result.overflow.iter().map(|r| (r, true)))
                                                .enumerate()
                                            {
                                                {
                                                    let copy_snippet = format_row_copy_snippet(row, cur_mode);
                                                    let copy_snippet_key = copy_snippet.clone();
                                                    let copy_label = row.name.clone();
                                                    let copy_label_key = copy_label.clone();
                                                    let token_display = if row.token.is_empty() {
                                                        "—".to_owned()
                                                    } else {
                                                        row.token.clone()
                                                    };
                                                    rsx! {
                                                        tr {
                                                            key: "rule-{idx}-{row.name}",
                                                            tabindex: "0",
                                                            title: "Copy clause for {row.name}",
                                                            onclick: move |_| {
                                                                if copy_to_clipboard(&copy_snippet) {
                                                                    notif_bus.emit(ephemeral_info(format!(
                                                                        "Copied clause for {copy_label}: {copy_snippet}"
                                                                    )));
                                                                } else {
                                                                    notif_bus.emit(clipboard_error_alert());
                                                                }
                                                            },
                                                            onkeydown: move |ev| {
                                                                let activate = matches!(ev.key(), Key::Enter)
                                                                    || matches!(ev.key(), Key::Character(ref s) if s == " ");
                                                                if activate {
                                                                    ev.prevent_default();
                                                                    if copy_to_clipboard(&copy_snippet_key) {
                                                                        notif_bus.emit(ephemeral_info(format!(
                                                                            "Copied clause for {copy_label_key}: {copy_snippet_key}"
                                                                        )));
                                                                    } else {
                                                                        notif_bus.emit(clipboard_error_alert());
                                                                    }
                                                                }
                                                            },
                                                            td { class: "max-w-[320px]",
                                                                div { class: "flex items-center gap-2 min-w-0",
                                                                    span {
                                                                        class: if is_overflow {
                                                                            "truncate text-faint"
                                                                        } else {
                                                                            "row-primary truncate"
                                                                        },
                                                                        title: "{row.name}",
                                                                        "{row.name}"
                                                                    }
                                                                    if is_overflow {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            "Overflow"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td {
                                                                if row.negated {
                                                                    span { class: "tag tag-warn", "- Exclude" }
                                                                } else {
                                                                    span { class: "tag tag-buy", "+ Require" }
                                                                }
                                                            }
                                                            td {
                                                                class: "max-w-[300px] truncate font-mono text-xs text-muted",
                                                                title: "{token_display}",
                                                                "{token_display}"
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

#[component]
fn NumericThresholdField(
    id: &'static str,
    label: &'static str,
    value: String,
    invalid: bool,
    on_input: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "space-y-1",
            label { r#for: "{id}", class: "label-sc block", "{label}" }
            input {
                id: "{id}",
                r#type: "text",
                inputmode: "numeric",
                class: if invalid {
                    "field field-sm field-error nums w-full text-right"
                } else {
                    "field field-sm nums w-full text-right"
                },
                aria_invalid: invalid.to_string(),
                aria_describedby: if invalid {
                    Some("regex-validation-err")
                } else {
                    None
                },
                placeholder: "—",
                value: "{value}",
                oninput: move |ev| on_input.call(ev.value()),
            }
        }
    }
}

#[component]
fn CustomExcludesChipInput(
    id: &'static str,
    heading: &'static str,
    placeholder: &'static str,
    phrases: Vec<String>,
    draft: String,
    on_draft_change: EventHandler<String>,
    on_commit: EventHandler<()>,
    on_remove: EventHandler<String>,
    on_clear: EventHandler<()>,
) -> Element {
    let has_draft = !draft.trim().is_empty();
    rsx! {
        div { class: "space-y-2.5",
            div { class: "flex items-center justify-between gap-2",
                label { r#for: "{id}", class: "label-sc", "{heading}" }
                if !phrases.is_empty() {
                    button {
                        r#type: "button",
                        class: "inline-action-btn",
                        onclick: move |_| on_clear.call(()),
                        "Clear"
                    }
                }
            }
            if !phrases.is_empty() {
                div { class: "flex flex-wrap gap-1.5",
                    for phrase in phrases {
                        {
                            let p_rem = phrase.clone();
                            rsx! {
                                button {
                                    key: "chip-{phrase}",
                                    r#type: "button",
                                    class: "filter-chip filter-chip-exclude",
                                    title: "Remove {phrase}",
                                    onclick: move |_| on_remove.call(p_rem.clone()),
                                    span { "- {phrase}" }
                                    Glyph { kind: GlyphKind::Close, size: 11 }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "flex items-center gap-2",
                input {
                    id: "{id}",
                    r#type: "text",
                    class: "field field-sm min-w-0 flex-1",
                    placeholder: "{placeholder}",
                    value: "{draft}",
                    oninput: move |ev| on_draft_change.call(ev.value()),
                    onkeydown: move |ev| {
                        if ev.key() == Key::Enter {
                            ev.prevent_default();
                            on_commit.call(());
                        }
                    },
                }
                if has_draft {
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm shrink-0",
                        onclick: move |_| on_commit.call(()),
                        "Add"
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
    fn threshold_and_pct_parsers_validate_inputs() {
        assert_eq!(parse_threshold_input(""), Ok(0.0));
        assert_eq!(parse_threshold_input(" 25.5 "), Ok(25.5));
        assert_eq!(parse_threshold_input("0,5"), Ok(0.5));
        assert_eq!(parse_threshold_input("2,5"), Ok(2.5));
        assert!(parse_threshold_input("1,000").is_err());
        assert!(parse_threshold_input("1,2,3").is_err());
        assert!(parse_threshold_input("-1").is_err());
        assert!(parse_threshold_input("abc").is_err());

        // Blank / whitespace is optional (Ok(None)).
        assert_eq!(parse_optional_pct("", "Minimum quantity"), Ok(None));
        assert_eq!(parse_optional_pct("   ", "Minimum quantity"), Ok(None));

        // Valid range 1..=999.
        assert_eq!(parse_optional_pct("1", "Minimum quantity"), Ok(Some(1)));
        assert_eq!(parse_optional_pct("85", "Minimum quantity"), Ok(Some(85)));
        assert_eq!(parse_optional_pct("999", "Minimum quantity"), Ok(Some(999)));

        // Zero, negative, non-numeric, decimal, and > 999 all return plain-sentence errors.
        assert_eq!(
            parse_optional_pct("0", "Minimum quantity"),
            Err("Minimum quantity must be between 1 and 999.".to_owned())
        );
        assert_eq!(
            parse_optional_pct("-5", "Minimum quantity"),
            Err("Minimum quantity must be between 1 and 999.".to_owned())
        );
        assert_eq!(
            parse_optional_pct("abc", "Minimum rarity"),
            Err("Minimum rarity must be between 1 and 999.".to_owned())
        );
        assert_eq!(
            parse_optional_pct("8.5", "Minimum pack size"),
            Err("Minimum pack size must be between 1 and 999.".to_owned())
        );
        assert_eq!(
            parse_optional_pct("1000", "Minimum quantity"),
            Err("Minimum quantity must be between 1 and 999.".to_owned())
        );
    }

    #[test]
    fn unit_codec_respects_game_boundaries() {
        assert_eq!(
            decode_unit(encode_unit(ThresholdUnit::Chaos), Game::Poe1),
            ThresholdUnit::Chaos
        );
        assert_eq!(
            decode_unit(encode_unit(ThresholdUnit::Divine), Game::Poe1),
            ThresholdUnit::Divine
        );
        // Exalted code falls back cleanly to Chaos on PoE 1.
        assert_eq!(
            decode_unit(encode_unit(ThresholdUnit::Exalted), Game::Poe1),
            ThresholdUnit::Chaos
        );
        assert_eq!(
            decode_unit(encode_unit(ThresholdUnit::Exalted), Game::Poe2),
            ThresholdUnit::Exalted
        );
    }

    #[test]
    fn row_copy_snippet_preserves_negation_quoting_and_map_overflow_tokens() {
        let danger_row = RegexEntry {
            name: "Ele Reflect".to_owned(),
            value: None,
            token: "ref.*ele".to_owned(),
            negated: true,
        };
        assert_eq!(
            format_row_copy_snippet(&danger_row, BuilderMode::MapRolling),
            "!\"ref.*ele\""
        );

        // Map Rolling overflow entry carries its real generated token, never the English label.
        let map_overflow_pos = RegexEntry {
            name: "Item Quantity ≥ 80%".to_owned(),
            value: None,
            token: "\"m q.*\\+([89]\\d|[1-9]\\d\\d+)%\"".to_owned(),
            negated: false,
        };
        assert_eq!(
            format_row_copy_snippet(&map_overflow_pos, BuilderMode::MapRolling),
            "\"m q.*\\+([89]\\d|[1-9]\\d\\d+)%\""
        );

        let map_overflow_neg = RegexEntry {
            name: "Burning Ground".to_owned(),
            value: None,
            token: "ning gr".to_owned(),
            negated: true,
        };
        assert_eq!(
            format_row_copy_snippet(&map_overflow_neg, BuilderMode::MapRolling),
            "!\"ning gr\""
        );

        // Verify real core build_map_rolling_regex overflow entries copy cleanly with real tokens.
        let long_custom: Vec<String> = (0..18)
            .map(|i| format!("custom danger phrase number {i:02}"))
            .collect();
        let overflow_res = build_map_rolling_regex(
            Game::Poe1,
            &DangerModConfig {
                enabled_presets: DangerModPreset::ALL.to_vec(),
                custom_phrases: long_custom,
            },
            MapRollFilters {
                min_quantity: Some(80),
                ..MapRollFilters::default()
            },
        );
        assert!(overflow_res.overflowed);
        for entry in &overflow_res.overflow {
            assert_ne!(entry.token, "");
            let snippet = format_row_copy_snippet(entry, BuilderMode::MapRolling);
            assert!(snippet.contains(&entry.token));
        }

        let spaced_value = RegexEntry {
            name: "Black Mórrigan".to_owned(),
            value: Some(120.0),
            token: "k m".to_owned(),
            negated: false,
        };
        assert_eq!(
            format_row_copy_snippet(&spaced_value, BuilderMode::Value),
            "\"k m\""
        );

        let bang_value = RegexEntry {
            name: "!Special".to_owned(),
            value: Some(50.0),
            token: "!spe".to_owned(),
            negated: false,
        };
        assert_eq!(
            format_row_copy_snippet(&bang_value, BuilderMode::Value),
            "\"!spe\""
        );

        let overflow_value = RegexEntry {
            name: "The Fool".to_owned(),
            value: Some(15.0),
            token: String::new(),
            negated: false,
        };
        assert_eq!(
            format_row_copy_snippet(&overflow_value, BuilderMode::Value),
            "\"^the fool$\""
        );

        let tablet_rule = RegexEntry {
            name: "Item Quantity ≥ 7%".to_owned(),
            value: None,
            token: "^([7-9]|[1-9]\\d+)%.*tity of i".to_owned(),
            negated: false,
        };
        assert_eq!(
            format_row_copy_snippet(&tablet_rule, BuilderMode::TabletRolling),
            "\"^([7-9]|[1-9]\\d+)%.*tity of i\""
        );

        let relic_overflow_neg = RegexEntry {
            name: "Unique".to_owned(),
            value: None,
            token: "rarity: uni".to_owned(),
            negated: true,
        };
        assert_eq!(
            format_row_copy_snippet(&relic_overflow_neg, BuilderMode::RelicRolling),
            "!\"rarity: uni\""
        );
    }

    #[test]
    fn tablet_and_relic_mutual_exclusion_clears_conflicts_both_ways() {
        // Tablets: Experience <-> Experience, AdditionalStrongbox <-> Strongbox, SlowerBreach <-> BreachSpeed.
        let mut t_req = vec![TabletModPreset::ItemQuantity];
        let mut t_exc = vec![
            TabletExcludePreset::Corrupted,
            TabletExcludePreset::Experience,
        ];

        let cleared = toggle_tablet_require(&mut t_req, &mut t_exc, TabletModPreset::Experience);
        assert_eq!(cleared, vec!["Experience"]);
        assert!(t_req.contains(&TabletModPreset::Experience));
        assert!(!t_exc.contains(&TabletExcludePreset::Experience));
        assert!(t_exc.contains(&TabletExcludePreset::Corrupted));

        let cleared_rev =
            toggle_tablet_exclude(&mut t_req, &mut t_exc, TabletExcludePreset::Experience);
        assert_eq!(cleared_rev, vec!["Experience"]);
        assert!(!t_req.contains(&TabletModPreset::Experience));
        assert!(t_exc.contains(&TabletExcludePreset::Experience));

        // Toggling off never clears anything.
        let cleared_off =
            toggle_tablet_exclude(&mut t_req, &mut t_exc, TabletExcludePreset::Experience);
        assert_eq!(cleared_off, Vec::<&str>::new());
        assert!(!t_exc.contains(&TabletExcludePreset::Experience));

        // Relics: Keys <-> KeyUpgrade, Fountains <-> Fountains.
        let mut r_req = vec![RelicModPreset::HonourResistance];
        let mut r_exc = vec![
            RelicExcludePreset::KeyUpgrade,
            RelicExcludePreset::Corrupted,
        ];

        let r_cleared = toggle_relic_require(&mut r_req, &mut r_exc, RelicModPreset::Keys);
        assert_eq!(r_cleared, vec!["Key Upgrade"]);
        assert!(r_req.contains(&RelicModPreset::Keys));
        assert!(!r_exc.contains(&RelicExcludePreset::KeyUpgrade));

        let r_cleared_rev =
            toggle_relic_exclude(&mut r_req, &mut r_exc, RelicExcludePreset::KeyUpgrade);
        assert_eq!(r_cleared_rev, vec!["Keys"]);
        assert!(!r_req.contains(&RelicModPreset::Keys));
        assert!(r_exc.contains(&RelicExcludePreset::KeyUpgrade));
    }

    #[test]
    fn custom_exclude_chip_helpers_parse_dedupe_extract_and_persist() {
        let (phrases, changed) =
            commit_custom_chips(&[], "  Hexproof , cannot be stunned , hexproof ");
        assert!(changed);
        assert_eq!(phrases, vec!["Hexproof", "cannot be stunned"]);

        // Duplicate commit is a no-op.
        let (again, changed_again) = commit_custom_chips(&phrases, "HEXPROOF");
        assert!(!changed_again);
        assert_eq!(again, phrases);

        // Comma extraction commits completed prefix and preserves trailing draft.
        let (after_comma, draft, comma_changed) =
            extract_comma_chips(&phrases, "chilled ground, chilled");
        assert!(comma_changed);
        assert_eq!(
            after_comma,
            vec!["Hexproof", "cannot be stunned", "chilled ground"]
        );
        assert_eq!(draft, "chilled");

        // Removal is case-insensitive and round-trip persistence via join/parse preserves order.
        let removed = remove_custom_chip(&after_comma, "CANNOT BE STUNNED");
        assert_eq!(removed, vec!["Hexproof", "chilled ground"]);
        let persisted = join_custom_chips(&removed);
        assert_eq!(
            DangerModConfig::parse_custom_phrases(&persisted),
            vec!["Hexproof", "chilled ground"]
        );
    }

    #[test]
    fn danger_mod_groups_cover_all_presets_exhaustively_and_filter_by_game() {
        let mut seen = HashSet::new();
        for &(_, _, presets) in DANGER_MOD_GROUPS {
            for &preset in presets {
                assert!(
                    seen.insert(preset),
                    "duplicate danger mod preset {preset:?} in DANGER_MOD_GROUPS"
                );
            }
        }
        for preset in DangerModPreset::ALL {
            assert!(
                seen.contains(&preset),
                "missing danger mod preset {preset:?} from DANGER_MOD_GROUPS"
            );
        }

        let poe1_groups = danger_groups_for_game(Game::Poe1);
        assert_eq!(poe1_groups[0].0, "Damage & Reflect");
        let poe1_total: usize = poe1_groups.iter().map(|(_, p)| p.len()).sum();
        assert_eq!(poe1_total, DangerModPreset::ALL.len());

        let poe2_groups = danger_groups_for_game(Game::Poe2);
        assert_eq!(poe2_groups[0].0, "Damage");
        let poe2_flat: Vec<DangerModPreset> = poe2_groups
            .iter()
            .flat_map(|(_, p)| p.iter().copied())
            .collect();
        assert!(!poe2_flat.contains(&DangerModPreset::ElementalReflect));
        assert!(!poe2_flat.contains(&DangerModPreset::PhysicalReflect));
        assert!(!poe2_flat.contains(&DangerModPreset::StealCharges));
        assert_eq!(poe2_flat.len(), DangerModPreset::all_for(Game::Poe2).len());
    }

    #[test]
    fn mode_codec_clamps_poe2_only_modes_on_poe1() {
        assert_eq!(
            decode_mode(encode_mode(BuilderMode::TabletRolling), Game::Poe2),
            BuilderMode::TabletRolling
        );
        assert_eq!(
            decode_mode(encode_mode(BuilderMode::RelicRolling), Game::Poe2),
            BuilderMode::RelicRolling
        );
        assert_eq!(
            decode_mode(encode_mode(BuilderMode::TabletRolling), Game::Poe1),
            BuilderMode::Value
        );
        assert_eq!(
            decode_mode(encode_mode(BuilderMode::RelicRolling), Game::Poe1),
            BuilderMode::Value
        );
    }

    #[test]
    fn threshold_formatters_emit_plain_ascii_decimals_and_round_trip() {
        assert_eq!(format_preset_value(0.5), "0.5");
        assert_eq!(format_preset_value(10.0), "10");
        assert_eq!(format_preset_value(12.34), "12.34");
        assert_eq!(format_preset_value(12.341), "12.34");
        assert_eq!(format_preset_value(1234.5), "1234.5");

        assert_eq!(format_threshold_ceil(0.5), "0.5");
        assert_eq!(format_threshold_ceil(10.0), "10");
        assert_eq!(format_threshold_ceil(12.34), "12.34");
        assert_eq!(format_threshold_ceil(12.341), "12.35");
        assert_eq!(format_threshold_ceil(1234.5), "1234.5");

        for &val in &[0.5, 10.0, 12.34, 12.341, 1234.5] {
            let preset_str = format_preset_value(val);
            assert!(!preset_str.contains(','));
            assert!(parse_threshold_input(&preset_str).is_ok());

            let ceil_str = format_threshold_ceil(val);
            assert!(!ceil_str.contains(','));
            let parsed = parse_threshold_input(&ceil_str).expect("ceiling format must parse");
            assert!(
                parsed >= val - 1.0e-9,
                "ceil-formatted {ceil_str} ({parsed}) dropped below {val}"
            );
        }
    }

    #[test]
    fn poe2_danger_defaults_and_none_preserve_poe1_only_presets() {
        let existing = vec![
            DangerModPreset::ElementalReflect,
            DangerModPreset::PhysicalReflect,
            DangerModPreset::LessRecovery,
            DangerModPreset::BurningGround,
            DangerModPreset::StealCharges,
        ];

        let cleared_poe2 = danger_presets_cleared_for_game(&existing, Game::Poe2);
        assert_eq!(
            cleared_poe2,
            vec![
                DangerModPreset::ElementalReflect,
                DangerModPreset::PhysicalReflect,
                DangerModPreset::StealCharges,
            ]
        );

        let defaults_poe2 = danger_presets_defaults_for_game(&existing, Game::Poe2);
        assert!(defaults_poe2.contains(&DangerModPreset::ElementalReflect));
        assert!(defaults_poe2.contains(&DangerModPreset::PhysicalReflect));
        assert!(defaults_poe2.contains(&DangerModPreset::StealCharges));
        for p in DangerModPreset::defaults_for(Game::Poe2) {
            assert!(defaults_poe2.contains(&p));
        }
        assert!(!defaults_poe2.contains(&DangerModPreset::BurningGround));
    }

    #[test]
    fn value_item_copy_snippet_handles_missing_whitespace_and_leading_bang_tokens() {
        let mk_item = |name: &str, token: Option<&str>| ValueRegexItem {
            name: name.to_owned(),
            normalized_name: name.to_lowercase(),
            category_id: "uniques".to_owned(),
            category_label: "Uniques".to_owned(),
            value: 50.0,
            token: token.map(str::to_owned),
            chunk_index: Some(0),
            status: ValueItemStatus::Included,
        };

        assert_eq!(
            format_value_item_copy_snippet(&mk_item("Mageblood", Some("magebl"))),
            "magebl"
        );
        assert_eq!(
            format_value_item_copy_snippet(&mk_item("Black Mórrigan", Some("k m"))),
            "\"k m\""
        );
        assert_eq!(
            format_value_item_copy_snippet(&mk_item("!Special", Some("!spe"))),
            "\"!spe\""
        );
        assert_eq!(
            format_value_item_copy_snippet(&mk_item("The Fool", None)),
            "\"^the fool$\""
        );
    }
}

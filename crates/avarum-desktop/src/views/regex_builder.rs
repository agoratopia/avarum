//! Price-aware stash, Menagerie, Map/Waystone, Precursor Tablet, and Sekhema
//! Relic search-box regex builder.

use std::sync::Arc;
use std::time::Duration;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::map_danger::{DangerModConfig, DangerModPreset};
use avarum_core::regex_builder::{
    MAX_SEARCH_REGEX_LEN, MapRollFilters, PresetMatchMode, RegexBuildResult, RegexEntry,
    RelicBasePreset, RelicExcludePreset, RelicModPreset, RelicRollFilters, TabletExcludePreset,
    TabletModPreset, TabletRollFilters, TabletTypePreset, ThresholdUnit, build_map_rolling_regex,
    build_relic_rolling_regex, build_tablet_rolling_regex, build_value_regex,
    escape_poe_regex_literal, format_negated_alternation, format_positive_alternation,
    list_value_categories,
};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::floor_verify::FloorVerifyHandle;
use crate::format::{format_amount, format_timestamp_freshness};
use crate::notifications::NotificationBus;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info};
use crate::routes::{
    SavedRegexBuilderState, SavedRelicRegexState, SavedTabletRegexState, ToolId, ViewMemoryHandle,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::copy_to_clipboard;
use crate::ui::primitives::{
    BoardErrorState, BoardRefreshErrorBanner, BoardRowAction, BoardSpacerRow, EmptyState,
    FieldErrorBanner, FreshnessNote, LeagueUnavailableState, PriceFigure, SEARCH_DEBOUNCE_MS,
    SkeletonBoard, use_debounced_query, use_virtual_board,
};

const TIGHT_CHAR_WARN_THRESHOLD: usize = 225;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuilderMode {
    Value,
    MapRolling,
    TabletRolling,
    RelicRolling,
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

fn toggle_preset<T: Copy + PartialEq>(items: &mut Vec<T>, target: T) {
    if let Some(idx) = items.iter().position(|&x| x == target) {
        items.remove(idx);
    } else {
        items.push(target);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultListTab {
    Matched,
    Overflow,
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

/// Parses an optional non-negative whole-number roll bound (percentage or count)
/// for Map, Waystone, Precursor Tablet, and Sekhema Relic rolling filters.
pub fn parse_optional_pct(raw: &str, label: &str) -> Result<Option<u32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| format!("{label} must be a whole number."))?;
    if val > 9999 {
        return Err(format!("{label} must be at most 9999."));
    }
    Ok((val > 0).then_some(val))
}

fn format_preset_value(val: f64) -> String {
    if (val - val.round()).abs() < 1.0e-9 {
        format!("{val:.0}")
    } else {
        format_amount(val)
    }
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
/// preserving `!` negation for Map/Waystone exclusions and `"..."` quoting for
/// tokens containing spaces or leading `!`.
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

/// Price-aware stash, Menagerie, Map/Waystone, Precursor Tablet, and Sekhema
/// Relic search regex builder view.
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

    let mut mode = use_signal(|| {
        saved
            .as_ref()
            .map_or(BuilderMode::Value, |s| decode_mode(s.mode, game))
    });
    let mut selected_category = use_signal(|| {
        saved
            .as_ref()
            .and_then(|s| s.category_id.clone())
            .unwrap_or_default()
    });
    let mut threshold_input = use_debounced_query(
        || {
            saved
                .as_ref()
                .map(|s| s.threshold_input.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "10".to_owned())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut unit = use_signal(|| {
        saved.as_ref().and_then(|s| s.unit_code).map_or_else(
            || ThresholdUnit::default_for(game),
            |c| decode_unit(c, game),
        )
    });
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
    let mut tab_custom_excludes = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.tablet.custom_excludes.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );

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
    let mut rel_custom_excludes = use_debounced_query(
        || {
            saved
                .as_ref()
                .map_or_default(|s| s.relic.custom_excludes.clone())
        },
        SEARCH_DEBOUNCE_MS,
    );
    let mut list_tab = use_signal(|| {
        if saved.as_ref().is_some_and(|s| s.list_tab == 1) {
            ResultListTab::Overflow
        } else {
            ResultListTab::Matched
        }
    });
    let vboard = use_virtual_board("regex-builder-board");

    // Custom danger-phrase draft synced bidirectionally with Settings config.
    let mut custom_danger_input =
        use_debounced_query(|| danger_mods.format_custom_phrases(), SEARCH_DEBOUNCE_MS);
    let mut synced_custom_phrases = use_signal(|| danger_mods.custom_phrases.clone());
    if *synced_custom_phrases.peek() != danger_mods.custom_phrases {
        synced_custom_phrases.set(danger_mods.custom_phrases.clone());
        custom_danger_input.set_immediate(danger_mods.format_custom_phrases());
    }
    let mut danger_presets_sig = use_signal(|| danger_mods.enabled_presets.clone());
    if *danger_presets_sig.peek() != danger_mods.enabled_presets {
        danger_presets_sig.set(danger_mods.enabled_presets.clone());
    }

    let mut copied_pulse = use_signal(|| false);
    let mut copied_task = use_signal(|| Option::<Task>::None);

    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);
    let initial_cached = use_hook(|| {
        let lg = league.as_deref()?;
        floor_verify
            .as_ref()
            .and_then(|fv| fv.cached_price_index(game, lg))
            .map(|lookup| Arc::new(lookup.response().clone()))
    });
    let mut index_state = use_signal(move || initial_cached);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(String::new);

    let mut last_game = use_signal(|| game);
    if *last_game.peek() != game {
        last_game.set(game);
        let next_saved = view_mem.get_regex_builder(game);
        mode.set(
            next_saved
                .as_ref()
                .map_or(BuilderMode::Value, |s| decode_mode(s.mode, game)),
        );
        selected_category.set(
            next_saved
                .as_ref()
                .and_then(|s| s.category_id.clone())
                .unwrap_or_default(),
        );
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
        tab_custom_excludes.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.tablet.custom_excludes.clone()),
        );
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
        rel_custom_excludes.set_immediate(
            next_saved
                .as_ref()
                .map_or_default(|s| s.relic.custom_excludes.clone()),
        );
        list_tab.set(if next_saved.as_ref().is_some_and(|s| s.list_tab == 1) {
            ResultListTab::Overflow
        } else {
            ResultListTab::Matched
        });
        vboard.reset();
    }

    // Persist inputs into ViewMemoryHandle for seamless Back/Forward & tool switches.
    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            return;
        }
        let cat = selected_category();
        let safe_unit = decode_unit(encode_unit(unit()), cur_game);
        let safe_mode = decode_mode(encode_mode(mode()), cur_game);
        mem_save.set_regex_builder(
            cur_game,
            SavedRegexBuilderState {
                mode: encode_mode(safe_mode),
                category_id: (!cat.is_empty()).then_some(cat),
                threshold_input: threshold_input.committed_value(),
                unit_code: Some(encode_unit(safe_unit)),
                min_quantity: min_quantity.committed_value(),
                min_rarity: min_rarity.committed_value(),
                min_pack_size: min_pack_size.committed_value(),
                min_scarabs: min_scarabs.committed_value(),
                min_currency: min_currency.committed_value(),
                min_waystone_drop: min_waystone_drop.committed_value(),
                list_tab: u8::from(list_tab() == ResultListTab::Overflow),
                tablet: SavedTabletRegexState {
                    min_uses: tab_min_uses.committed_value(),
                    min_quantity: tab_min_quant.committed_value(),
                    min_rarity: tab_min_rarity.committed_value(),
                    min_rare_monsters: tab_min_rare_mobs.committed_value(),
                    min_pack_size: tab_min_pack.committed_value(),
                    min_magic_monsters: tab_min_magic_mobs.committed_value(),
                    tablet_types: tab_types(),
                    positive_presets: tab_pos_presets(),
                    match_mode: tab_match_mode(),
                    exclude_presets: tab_exc_presets(),
                    custom_excludes: tab_custom_excludes.committed_value(),
                },
                relic: SavedRelicRegexState {
                    min_honour_res: rel_min_honour_res.committed_value(),
                    min_max_honour: rel_min_max_honour.committed_value(),
                    min_boss_damage: rel_min_boss_dmg.committed_value(),
                    min_relic_quantity: rel_min_relic_qty.committed_value(),
                    min_merchant_choices: rel_min_merchant.committed_value(),
                    min_movement_speed: rel_min_move_spd.committed_value(),
                    relic_bases: rel_bases(),
                    positive_presets: rel_pos_presets(),
                    match_mode: rel_match_mode(),
                    exclude_presets: rel_exc_presets(),
                    custom_excludes: rel_custom_excludes.committed_value(),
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
                // Only clear cached snapshot if scope belongs to a different league/game.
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
    let cur_unit = unit();
    let snap = index_state();
    let categories = snap
        .as_ref()
        .map_or_else(Vec::new, |idx| list_value_categories(idx));

    // Resolve active category (falling back cleanly to the first available category).
    let active_category_id = {
        let wanted = selected_category();
        if categories.iter().any(|c| c.id == wanted) {
            wanted
        } else {
            categories.first().map_or_default(|c| c.id.clone())
        }
    };
    let active_category_label = categories
        .iter()
        .find(|c| c.id == active_category_id)
        .map_or("items", |c| c.label.as_str())
        .to_owned();

    // Parse Value threshold or Map numeric filters individually so the exact
    // offending field receives `field-error` + `aria-invalid` treatment immediately.
    let threshold_parsed = parse_threshold_input(&threshold_input.draft_value());
    let quant_parsed = parse_optional_pct(&min_quantity.draft_value(), "Item Quantity");
    let rarity_parsed = parse_optional_pct(&min_rarity.draft_value(), "Item Rarity");
    let pack_parsed = parse_optional_pct(&min_pack_size.draft_value(), "Pack Size");
    let scarabs_parsed = if game == Game::Poe1 {
        parse_optional_pct(&min_scarabs.draft_value(), "More Scarabs")
    } else {
        Ok(None)
    };
    let currency_parsed = if game == Game::Poe1 {
        parse_optional_pct(&min_currency.draft_value(), "More Currency")
    } else {
        Ok(None)
    };
    let drop_parsed = if game == Game::Poe2 {
        parse_optional_pct(&min_waystone_drop.draft_value(), "Waystone Drop")
    } else {
        Ok(None)
    };

    let map_filters_parsed: Result<MapRollFilters, String> = (|| {
        Ok(MapRollFilters {
            min_quantity: quant_parsed.clone()?,
            min_rarity: rarity_parsed.clone()?,
            min_pack_size: pack_parsed.clone()?,
            min_scarabs: scarabs_parsed.clone()?,
            min_currency: currency_parsed.clone()?,
            min_waystone_drop: drop_parsed.clone()?,
        })
    })();

    let tab_uses_parsed = parse_optional_pct(&tab_min_uses.draft_value(), "Uses");
    let tab_quant_parsed = parse_optional_pct(&tab_min_quant.draft_value(), "Item Quantity");
    let tab_rarity_parsed = parse_optional_pct(&tab_min_rarity.draft_value(), "Item Rarity");
    let tab_rare_parsed = parse_optional_pct(&tab_min_rare_mobs.draft_value(), "Rare Monsters");
    let tab_pack_parsed = parse_optional_pct(&tab_min_pack.draft_value(), "Pack Size");
    let tab_magic_parsed = parse_optional_pct(&tab_min_magic_mobs.draft_value(), "Magic Monsters");
    let tablet_validation_err: Option<String> = tab_uses_parsed
        .as_ref()
        .err()
        .or_else(|| tab_quant_parsed.as_ref().err())
        .or_else(|| tab_rarity_parsed.as_ref().err())
        .or_else(|| tab_rare_parsed.as_ref().err())
        .or_else(|| tab_pack_parsed.as_ref().err())
        .or_else(|| tab_magic_parsed.as_ref().err())
        .cloned();

    let rel_hres_parsed =
        parse_optional_pct(&rel_min_honour_res.draft_value(), "Honour Resistance");
    let rel_maxh_parsed = parse_optional_pct(&rel_min_max_honour.draft_value(), "Maximum Honour");
    let rel_boss_parsed = parse_optional_pct(&rel_min_boss_dmg.draft_value(), "Boss Damage");
    let rel_rqty_parsed = parse_optional_pct(&rel_min_relic_qty.draft_value(), "Relic Quantity");
    let rel_merch_parsed = parse_optional_pct(&rel_min_merchant.draft_value(), "Merchant Choices");
    let rel_move_parsed = parse_optional_pct(&rel_min_move_spd.draft_value(), "Movement Speed");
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
        BuilderMode::MapRolling => map_filters_parsed.as_ref().err().cloned(),
        BuilderMode::TabletRolling => tablet_validation_err,
        BuilderMode::RelicRolling => relic_validation_err,
    };
    let has_validation_error = validation_error.is_some();

    // Track dirty flag against draft so the Sync button reacts immediately while
    // regex construction runs memoized against the debounced committed inputs.
    let live_danger_cfg = DangerModConfig {
        enabled_presets: danger_mods.enabled_presets.clone(),
        custom_phrases: DangerModConfig::parse_custom_phrases(&custom_danger_input.draft_value()),
    };
    let custom_dirty = live_danger_cfg.custom_phrases != danger_mods.custom_phrases;

    let build_result_memo: Memo<Arc<RegexBuildResult>> = use_memo(move || {
        let cur_game = last_game();
        let m = decode_mode(encode_mode(mode()), cur_game);
        let built = match m {
            BuilderMode::Value => {
                let idx_opt = index_state();
                let thresh_res = parse_threshold_input(&threshold_input.committed_value());
                let cur_u = unit();
                let cats = idx_opt
                    .as_ref()
                    .map_or_else(Vec::new, |idx| list_value_categories(idx));
                let wanted = selected_category();
                let cat_id = if cats.iter().any(|c| c.id == wanted) {
                    wanted
                } else {
                    cats.first().map_or_default(|c| c.id.clone())
                };
                match (idx_opt.as_deref(), thresh_res) {
                    (Some(idx), Ok(thresh)) if !cat_id.is_empty() => {
                        build_value_regex(idx, &cat_id, thresh, cur_u)
                    }
                    _ => RegexBuildResult::empty(0),
                }
            }
            BuilderMode::MapRolling => {
                let preview_filters = MapRollFilters {
                    min_quantity: parse_optional_pct(
                        &min_quantity.committed_value(),
                        "Item Quantity",
                    )
                    .ok()
                    .flatten(),
                    min_rarity: parse_optional_pct(&min_rarity.committed_value(), "Item Rarity")
                        .ok()
                        .flatten(),
                    min_pack_size: parse_optional_pct(
                        &min_pack_size.committed_value(),
                        "Pack Size",
                    )
                    .ok()
                    .flatten(),
                    min_scarabs: if cur_game == Game::Poe1 {
                        parse_optional_pct(&min_scarabs.committed_value(), "More Scarabs")
                            .ok()
                            .flatten()
                    } else {
                        None
                    },
                    min_currency: if cur_game == Game::Poe1 {
                        parse_optional_pct(&min_currency.committed_value(), "More Currency")
                            .ok()
                            .flatten()
                    } else {
                        None
                    },
                    min_waystone_drop: if cur_game == Game::Poe2 {
                        parse_optional_pct(&min_waystone_drop.committed_value(), "Waystone Drop")
                            .ok()
                            .flatten()
                    } else {
                        None
                    },
                };
                let committed_danger = DangerModConfig {
                    enabled_presets: danger_presets_sig(),
                    custom_phrases: DangerModConfig::parse_custom_phrases(
                        &custom_danger_input.committed_value(),
                    ),
                };
                build_map_rolling_regex(cur_game, &committed_danger, preview_filters)
            }
            BuilderMode::TabletRolling => {
                let filters = TabletRollFilters {
                    min_uses: parse_optional_pct(&tab_min_uses.committed_value(), "Uses")
                        .ok()
                        .flatten(),
                    min_quantity: parse_optional_pct(
                        &tab_min_quant.committed_value(),
                        "Item Quantity",
                    )
                    .ok()
                    .flatten(),
                    min_rarity: parse_optional_pct(
                        &tab_min_rarity.committed_value(),
                        "Item Rarity",
                    )
                    .ok()
                    .flatten(),
                    min_rare_monsters: parse_optional_pct(
                        &tab_min_rare_mobs.committed_value(),
                        "Rare Monsters",
                    )
                    .ok()
                    .flatten(),
                    min_pack_size: parse_optional_pct(&tab_min_pack.committed_value(), "Pack Size")
                        .ok()
                        .flatten(),
                    min_magic_monsters: parse_optional_pct(
                        &tab_min_magic_mobs.committed_value(),
                        "Magic Monsters",
                    )
                    .ok()
                    .flatten(),
                    tablet_types: tab_types(),
                    positive_presets: tab_pos_presets(),
                    match_mode: tab_match_mode(),
                    exclude_presets: tab_exc_presets(),
                    custom_excludes: DangerModConfig::parse_custom_phrases(
                        &tab_custom_excludes.committed_value(),
                    ),
                };
                build_tablet_rolling_regex(&filters)
            }
            BuilderMode::RelicRolling => {
                let filters = RelicRollFilters {
                    min_honour_res: parse_optional_pct(
                        &rel_min_honour_res.committed_value(),
                        "Honour Resistance",
                    )
                    .ok()
                    .flatten(),
                    min_max_honour: parse_optional_pct(
                        &rel_min_max_honour.committed_value(),
                        "Maximum Honour",
                    )
                    .ok()
                    .flatten(),
                    min_boss_damage: parse_optional_pct(
                        &rel_min_boss_dmg.committed_value(),
                        "Boss Damage",
                    )
                    .ok()
                    .flatten(),
                    min_relic_quantity: parse_optional_pct(
                        &rel_min_relic_qty.committed_value(),
                        "Relic Quantity",
                    )
                    .ok()
                    .flatten(),
                    min_merchant_choices: parse_optional_pct(
                        &rel_min_merchant.committed_value(),
                        "Merchant Choices",
                    )
                    .ok()
                    .flatten(),
                    min_movement_speed: parse_optional_pct(
                        &rel_min_move_spd.committed_value(),
                        "Movement Speed",
                    )
                    .ok()
                    .flatten(),
                    relic_bases: rel_bases(),
                    positive_presets: rel_pos_presets(),
                    match_mode: rel_match_mode(),
                    exclude_presets: rel_exc_presets(),
                    custom_excludes: DangerModConfig::parse_custom_phrases(
                        &rel_custom_excludes.committed_value(),
                    ),
                };
                build_relic_rolling_regex(&filters)
            }
        };
        Arc::new(built)
    });
    let build_result = build_result_memo();

    let effective_tab = if build_result.overflow.is_empty() {
        ResultListTab::Matched
    } else {
        list_tab()
    };
    let active_rows = match effective_tab {
        ResultListTab::Matched => &build_result.matched,
        ResultListTab::Overflow => &build_result.overflow,
    };
    let vwin = vboard.window(active_rows.len());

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
        "Waystone Rolling"
    };
    let has_any_map_filter = !min_quantity.draft_value().trim().is_empty()
        || !min_rarity.draft_value().trim().is_empty()
        || !min_pack_size.draft_value().trim().is_empty()
        || (game == Game::Poe1
            && (!min_scarabs.draft_value().trim().is_empty()
                || !min_currency.draft_value().trim().is_empty()))
        || (game == Game::Poe2 && !min_waystone_drop.draft_value().trim().is_empty());

    let commit_custom_phrases = {
        let base_presets = danger_mods.enabled_presets.clone();
        move || {
            let mut input_q = custom_danger_input;
            let parsed = DangerModConfig::parse_custom_phrases(&input_q.draft.peek());
            let next = DangerModConfig {
                enabled_presets: base_presets.clone(),
                custom_phrases: parsed,
            };
            input_q.set_immediate(next.format_custom_phrases());
            on_update_danger_mods.call(next);
        }
    };

    let copy_result_clone = Arc::clone(&build_result);
    let copy_cat_label = active_category_label.clone();
    let on_copy = move |_| {
        if copy_result_clone.regex.is_empty() {
            return;
        }
        if copy_to_clipboard(&copy_result_clone.regex) {
            copied_pulse.set(true);
            if let Some(prev) = copied_task.write().take() {
                prev.cancel();
            }
            copied_task.set(Some(spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                copied_pulse.set(false);
            })));
            let msg = match cur_mode {
                BuilderMode::Value => format_copy_toast(
                    &format!("{copy_cat_label} regex"),
                    &copy_result_clone,
                    "items",
                ),
                BuilderMode::MapRolling => format_copy_toast(
                    if game == Game::Poe1 {
                        "map regex"
                    } else {
                        "waystone regex"
                    },
                    &copy_result_clone,
                    "rules",
                ),
                BuilderMode::TabletRolling => {
                    format_copy_toast("tablet regex", &copy_result_clone, "rules")
                }
                BuilderMode::RelicRolling => {
                    format_copy_toast("relic regex", &copy_result_clone, "rules")
                }
            };
            notif_bus.emit(ephemeral_info(msg));
        } else {
            notif_bus.emit(clipboard_error_alert());
        }
    };

    let value_needs_server = cur_mode == BuilderMode::Value;

    rsx! {
        div { class: "short-vp-scroll flex h-full min-h-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
            // Page header (display small-caps strictly on title; no count badges)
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
                }
            }

            // Primary mode toggle + inline controls
            div { class: "flex shrink-0 flex-wrap items-center gap-3",
                div { class: "seg", role: "group", aria_label: "Regex builder mode",
                    button {
                        r#type: "button",
                        class: "seg-btn",
                        aria_pressed: (cur_mode == BuilderMode::Value).to_string(),
                        onclick: move |_| {
                            mode.set(BuilderMode::Value);
                            vboard.reset();
                        },
                        "Value Regex"
                    }
                    button {
                        r#type: "button",
                        class: "seg-btn",
                        aria_pressed: (cur_mode == BuilderMode::MapRolling).to_string(),
                        onclick: move |_| {
                            mode.set(BuilderMode::MapRolling);
                            vboard.reset();
                        },
                        "{rolling_label}"
                    }
                    if game == Game::Poe2 {
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (cur_mode == BuilderMode::TabletRolling).to_string(),
                            onclick: move |_| {
                                mode.set(BuilderMode::TabletRolling);
                                vboard.reset();
                            },
                            "Tablets"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (cur_mode == BuilderMode::RelicRolling).to_string(),
                            onclick: move |_| {
                                mode.set(BuilderMode::RelicRolling);
                                vboard.reset();
                            },
                            "Relics"
                        }
                    }
                }

                if cur_mode == BuilderMode::Value && !categories.is_empty() {
                    div { class: "relative min-w-[180px]",
                        select {
                            id: "regex-category",
                            class: "field field-select w-full text-sm",
                            aria_label: "Item category",
                            value: "{active_category_id}",
                            onchange: move |ev| {
                                selected_category.set(ev.value());
                                vboard.reset();
                            },
                            for cat in &categories {
                                option {
                                    key: "{cat.id}",
                                    value: "{cat.id}",
                                    selected: cat.id == active_category_id,
                                    "{cat.label}"
                                }
                            }
                        }
                        span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                            Glyph { kind: GlyphKind::ChevronDown, size: 13 }
                        }
                    }

                    div { class: "flex items-center gap-2",
                        label { r#for: "regex-threshold", class: "label-sc", "Min" }
                        input {
                            id: "regex-threshold",
                            r#type: "text",
                            inputmode: "decimal",
                            class: if threshold_parsed.is_err() {
                                "field field-error nums w-24 text-right"
                            } else {
                                "field nums w-24 text-right"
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
                                vboard.reset();
                            },
                        }
                        div { class: "seg seg-sm", role: "group", aria_label: "Threshold currency",
                            for u in ThresholdUnit::available_for(game).iter().copied() {
                                {
                                    let active = cur_unit == u;
                                    rsx! {
                                        button {
                                            key: "{u.short_label()}",
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: active.to_string(),
                                            title: "{u.full_label()}",
                                            onclick: move |_| {
                                                unit.set(u);
                                                vboard.reset();
                                            },
                                            "{u.short_label()}"
                                        }
                                    }
                                }
                            }
                        }
                    }

                    div { class: "flex flex-wrap items-center gap-1.5", role: "group", aria_label: "Threshold presets",
                        for preset_val in cur_unit.quick_presets().iter().copied() {
                            {
                                let formatted = format_preset_value(preset_val);
                                let lbl = format!("{formatted}{}", cur_unit.short_label());
                                let val_click = formatted.clone();
                                rsx! {
                                    button {
                                        key: "{lbl}",
                                        r#type: "button",
                                        class: "inline-action-btn nums",
                                        onclick: move |_| {
                                            threshold_input.set_immediate(val_click.clone());
                                            vboard.reset();
                                        },
                                        "{lbl}"
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Map / Waystone Rolling controls (positive roll filters + synced Danger Mods)
            if cur_mode == BuilderMode::MapRolling {
                div { class: "panel-card shrink-0 space-y-3 p-4",
                    div { class: "flex flex-wrap items-end gap-3",
                        if game == Game::Poe2 {
                            div { class: "space-y-1",
                                label { r#for: "regex-waystone-drop", class: "label-sc block", "Drop ≥ %" }
                                input {
                                    id: "regex-waystone-drop",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if drop_parsed.is_err() {
                                        "field field-error nums w-22 text-right"
                                    } else {
                                        "field nums w-22 text-right"
                                    },
                                    aria_invalid: drop_parsed.is_err().to_string(),
                                    aria_describedby: if drop_parsed.is_err() { Some("regex-validation-err") } else { None },
                                    placeholder: "—",
                                    value: "{min_waystone_drop.draft}",
                                    oninput: move |ev| min_waystone_drop.set(ev.value()),
                                }
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "regex-min-quant", class: "label-sc block", "Quant ≥ %" }
                            input {
                                id: "regex-min-quant",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if quant_parsed.is_err() {
                                    "field field-error nums w-22 text-right"
                                } else {
                                    "field nums w-22 text-right"
                                },
                                aria_invalid: quant_parsed.is_err().to_string(),
                                aria_describedby: if quant_parsed.is_err() { Some("regex-validation-err") } else { None },
                                placeholder: "—",
                                value: "{min_quantity.draft}",
                                oninput: move |ev| min_quantity.set(ev.value()),
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "regex-min-rarity", class: "label-sc block", "Rarity ≥ %" }
                            input {
                                id: "regex-min-rarity",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if rarity_parsed.is_err() {
                                    "field field-error nums w-22 text-right"
                                } else {
                                    "field nums w-22 text-right"
                                },
                                aria_invalid: rarity_parsed.is_err().to_string(),
                                aria_describedby: if rarity_parsed.is_err() { Some("regex-validation-err") } else { None },
                                placeholder: "—",
                                value: "{min_rarity.draft}",
                                oninput: move |ev| min_rarity.set(ev.value()),
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "regex-min-pack", class: "label-sc block", "Pack ≥ %" }
                            input {
                                id: "regex-min-pack",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if pack_parsed.is_err() {
                                    "field field-error nums w-22 text-right"
                                } else {
                                    "field nums w-22 text-right"
                                },
                                aria_invalid: pack_parsed.is_err().to_string(),
                                aria_describedby: if pack_parsed.is_err() { Some("regex-validation-err") } else { None },
                                placeholder: "—",
                                value: "{min_pack_size.draft}",
                                oninput: move |ev| min_pack_size.set(ev.value()),
                            }
                        }
                        if game == Game::Poe1 {
                            div { class: "space-y-1",
                                label { r#for: "regex-min-scarabs", class: "label-sc block", "Scarabs ≥ %" }
                                input {
                                    id: "regex-min-scarabs",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if scarabs_parsed.is_err() {
                                        "field field-error nums w-22 text-right"
                                    } else {
                                        "field nums w-22 text-right"
                                    },
                                    aria_invalid: scarabs_parsed.is_err().to_string(),
                                    aria_describedby: if scarabs_parsed.is_err() { Some("regex-validation-err") } else { None },
                                    placeholder: "—",
                                    value: "{min_scarabs.draft}",
                                    oninput: move |ev| min_scarabs.set(ev.value()),
                                }
                            }
                            div { class: "space-y-1",
                                label { r#for: "regex-min-currency", class: "label-sc block", "Currency ≥ %" }
                                input {
                                    id: "regex-min-currency",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if currency_parsed.is_err() {
                                        "field field-error nums w-22 text-right"
                                    } else {
                                        "field nums w-22 text-right"
                                    },
                                    aria_invalid: currency_parsed.is_err().to_string(),
                                    aria_describedby: if currency_parsed.is_err() { Some("regex-validation-err") } else { None },
                                    placeholder: "—",
                                    value: "{min_currency.draft}",
                                    oninput: move |ev| min_currency.set(ev.value()),
                                }
                            }
                        }
                        if has_any_map_filter {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    min_quantity.clear();
                                    min_rarity.clear();
                                    min_pack_size.clear();
                                    min_scarabs.clear();
                                    min_currency.clear();
                                    min_waystone_drop.clear();
                                },
                                "Clear filters"
                            }
                        }
                    }

                    div { class: "space-y-2 border-t border-line pt-3",
                        div { class: "flex flex-wrap items-center justify-between gap-2",
                            span { class: "label-sc", "Exclude Danger Mods" }
                            div { class: "flex items-center gap-1.5",
                                button {
                                    r#type: "button",
                                    class: "inline-action-btn",
                                    title: "Reset presets to defaults (synced with Settings)",
                                    onclick: {
                                        let custom = live_danger_cfg.custom_phrases.clone();
                                        move |_| {
                                            on_update_danger_mods.call(DangerModConfig {
                                                enabled_presets: DangerModPreset::DEFAULTS.to_vec(),
                                                custom_phrases: custom.clone(),
                                            });
                                        }
                                    },
                                    "Defaults"
                                }
                                button {
                                    r#type: "button",
                                    class: "inline-action-btn",
                                    title: "Disable all danger-mod presets",
                                    onclick: {
                                        let custom = live_danger_cfg.custom_phrases.clone();
                                        move |_| {
                                            on_update_danger_mods.call(DangerModConfig {
                                                enabled_presets: Vec::new(),
                                                custom_phrases: custom.clone(),
                                            });
                                        }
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
                        div {
                            class: "flex flex-wrap gap-1.5",
                            role: "group",
                            aria_label: "Danger modifier presets",
                            for preset in DangerModPreset::ALL {
                                {
                                    let active = danger_mods.is_enabled(preset);
                                    let next_cfg = DangerModConfig {
                                        enabled_presets: danger_mods
                                            .with_toggled(preset)
                                            .enabled_presets,
                                        custom_phrases: live_danger_cfg.custom_phrases.clone(),
                                    };
                                    rsx! {
                                        button {
                                            key: "{preset.label()}",
                                            r#type: "button",
                                            class: "pill-toggle",
                                            aria_pressed: active.to_string(),
                                            title: "{preset.tooltip()}",
                                            onclick: move |_| on_update_danger_mods.call(next_cfg.clone()),
                                            "{preset.label()}"
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "flex flex-wrap items-center gap-2 pt-1",
                            label {
                                r#for: "regex-danger-custom",
                                class: "label-sc shrink-0",
                                title: "Comma-separated custom phrases synced with Settings Danger Mods",
                                "Custom"
                            }
                            input {
                                id: "regex-danger-custom",
                                r#type: "text",
                                class: "field min-w-[200px] flex-1 text-sm",
                                placeholder: "hexproof, cannot be stunned",
                                value: "{custom_danger_input.draft}",
                                oninput: move |ev| custom_danger_input.set(ev.value()),
                                onblur: {
                                    let commit = commit_custom_phrases.clone();
                                    move |_| {
                                        if custom_dirty {
                                            commit();
                                        }
                                    }
                                },
                                onkeydown: {
                                    let commit = commit_custom_phrases.clone();
                                    move |ev| {
                                        if ev.key() == Key::Enter {
                                            ev.prevent_default();
                                            commit();
                                        }
                                    }
                                },
                            }
                            if custom_dirty {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm shrink-0",
                                    onclick: {
                                        let commit = commit_custom_phrases.clone();
                                        move |_| commit()
                                    },
                                    "Sync"
                                }
                            }
                        }
                    }
                }
            }

            // PoE 2 Precursor Tablet rolling controls
            if cur_mode == BuilderMode::TabletRolling {
                {
                    let has_any_tablet_filter = !tab_min_uses.draft_value().trim().is_empty()
                        || !tab_min_quant.draft_value().trim().is_empty()
                        || !tab_min_rarity.draft_value().trim().is_empty()
                        || !tab_min_rare_mobs.draft_value().trim().is_empty()
                        || !tab_min_pack.draft_value().trim().is_empty()
                        || !tab_min_magic_mobs.draft_value().trim().is_empty()
                        || !tab_types().is_empty()
                        || !tab_pos_presets().is_empty()
                        || !tab_exc_presets().is_empty()
                        || !tab_custom_excludes.draft_value().trim().is_empty();
                    let cur_types = tab_types();
                    let cur_pos = tab_pos_presets();
                    let cur_exc = tab_exc_presets();
                    let cur_match = tab_match_mode();
                    rsx! {
                        div { class: "panel-card shrink-0 space-y-3 p-4",
                            div { class: "flex flex-wrap items-end gap-3",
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
                                if has_any_tablet_filter {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| {
                                            tab_min_uses.clear();
                                            tab_min_quant.clear();
                                            tab_min_rarity.clear();
                                            tab_min_rare_mobs.clear();
                                            tab_min_pack.clear();
                                            tab_min_magic_mobs.clear();
                                            tab_types.set(Vec::new());
                                            tab_pos_presets.set(Vec::new());
                                            tab_exc_presets.set(Vec::new());
                                            tab_custom_excludes.clear();
                                        },
                                        "Clear all"
                                    }
                                }
                            }

                            div { class: "space-y-2 border-t border-line pt-3",
                                div { class: "flex flex-wrap items-center justify-between gap-2",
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
                                                    "{kind.label()}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            div { class: "space-y-2 border-t border-line pt-3",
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
                                div {
                                    class: "flex flex-wrap gap-1.5",
                                    role: "group",
                                    aria_label: "Precursor Tablet positive modifiers",
                                    for preset in TabletModPreset::ALL {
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
                                                        let mut next = tab_pos_presets();
                                                        toggle_preset(&mut next, preset);
                                                        tab_pos_presets.set(next);
                                                    },
                                                    "{preset.label()}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            div { class: "space-y-2 border-t border-line pt-3",
                                div { class: "flex flex-wrap items-center justify-between gap-2",
                                    span { class: "label-sc", "Exclude Mods" }
                                    if !cur_exc.is_empty() || !tab_custom_excludes.draft_value().trim().is_empty() {
                                        button {
                                            r#type: "button",
                                            class: "inline-action-btn",
                                            onclick: move |_| {
                                                tab_exc_presets.set(Vec::new());
                                                tab_custom_excludes.clear();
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
                                                    class: "pill-toggle",
                                                    aria_pressed: active.to_string(),
                                                    title: "{preset.tooltip()}",
                                                    onclick: move |_| {
                                                        let mut next = tab_exc_presets();
                                                        toggle_preset(&mut next, preset);
                                                        tab_exc_presets.set(next);
                                                    },
                                                    "{preset.label()}"
                                                }
                                            }
                                        }
                                    }
                                }
                                div { class: "flex flex-wrap items-center gap-2 pt-1",
                                    label {
                                        r#for: "regex-tab-custom-exc",
                                        class: "label-sc shrink-0",
                                        title: "Comma-separated custom exclusion phrases",
                                        "Custom"
                                    }
                                    input {
                                        id: "regex-tab-custom-exc",
                                        r#type: "text",
                                        class: "field min-w-[200px] flex-1 text-sm",
                                        placeholder: "unidentified, chests",
                                        value: "{tab_custom_excludes.draft}",
                                        oninput: move |ev| tab_custom_excludes.set(ev.value()),
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // PoE 2 Sekhema Relic rolling controls
            if cur_mode == BuilderMode::RelicRolling {
                {
                    let has_any_relic_filter = !rel_min_honour_res.draft_value().trim().is_empty()
                        || !rel_min_max_honour.draft_value().trim().is_empty()
                        || !rel_min_boss_dmg.draft_value().trim().is_empty()
                        || !rel_min_relic_qty.draft_value().trim().is_empty()
                        || !rel_min_merchant.draft_value().trim().is_empty()
                        || !rel_min_move_spd.draft_value().trim().is_empty()
                        || !rel_bases().is_empty()
                        || !rel_pos_presets().is_empty()
                        || !rel_exc_presets().is_empty()
                        || !rel_custom_excludes.draft_value().trim().is_empty();
                    let cur_bases = rel_bases();
                    let cur_pos = rel_pos_presets();
                    let cur_exc = rel_exc_presets();
                    let cur_match = rel_match_mode();
                    rsx! {
                        div { class: "panel-card shrink-0 space-y-3 p-4",
                            div { class: "flex flex-wrap items-end gap-3",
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
                                if has_any_relic_filter {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| {
                                            rel_min_honour_res.clear();
                                            rel_min_max_honour.clear();
                                            rel_min_boss_dmg.clear();
                                            rel_min_relic_qty.clear();
                                            rel_min_merchant.clear();
                                            rel_min_move_spd.clear();
                                            rel_bases.set(Vec::new());
                                            rel_pos_presets.set(Vec::new());
                                            rel_exc_presets.set(Vec::new());
                                            rel_custom_excludes.clear();
                                        },
                                        "Clear all"
                                    }
                                }
                            }

                            div { class: "space-y-2 border-t border-line pt-3",
                                div { class: "flex flex-wrap items-center justify-between gap-2",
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
                                                    "{base.label()}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            div { class: "space-y-2 border-t border-line pt-3",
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
                                div {
                                    class: "flex flex-wrap gap-1.5",
                                    role: "group",
                                    aria_label: "Sekhema Relic positive modifiers",
                                    for preset in RelicModPreset::ALL {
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
                                                        let mut next = rel_pos_presets();
                                                        toggle_preset(&mut next, preset);
                                                        rel_pos_presets.set(next);
                                                    },
                                                    "{preset.label()}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            div { class: "space-y-2 border-t border-line pt-3",
                                div { class: "flex flex-wrap items-center justify-between gap-2",
                                    span { class: "label-sc", "Exclude Mods" }
                                    if !cur_exc.is_empty() || !rel_custom_excludes.draft_value().trim().is_empty() {
                                        button {
                                            r#type: "button",
                                            class: "inline-action-btn",
                                            onclick: move |_| {
                                                rel_exc_presets.set(Vec::new());
                                                rel_custom_excludes.clear();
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
                                                    class: "pill-toggle",
                                                    aria_pressed: active.to_string(),
                                                    title: "{preset.tooltip()}",
                                                    onclick: move |_| {
                                                        let mut next = rel_exc_presets();
                                                        toggle_preset(&mut next, preset);
                                                        rel_exc_presets.set(next);
                                                    },
                                                    "{preset.label()}"
                                                }
                                            }
                                        }
                                    }
                                }
                                div { class: "flex flex-wrap items-center gap-2 pt-1",
                                    label {
                                        r#for: "regex-rel-custom-exc",
                                        class: "label-sc shrink-0",
                                        title: "Comma-separated custom exclusion phrases",
                                        "Custom"
                                    }
                                    input {
                                        id: "regex-rel-custom-exc",
                                        r#type: "text",
                                        class: "field min-w-[200px] flex-1 text-sm",
                                        placeholder: "unidentified, dodge roll",
                                        value: "{rel_custom_excludes.draft}",
                                        oninput: move |ev| rel_custom_excludes.set(ev.value()),
                                    }
                                }
                            }
                        }
                    }
                }
            }

            FieldErrorBanner {
                id: Some("regex-validation-err".to_owned()),
                error: validation_error,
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

            // Value Regex server/loading/error gates (Map Rolling works completely offline)
            if value_needs_server && !has_client {
                EmptyState {
                    title: "Server not connected".to_owned(),
                    note: Some("Configure your Avarum server URL and API token to build Value Regexes. Map Rolling works offline.".to_owned()),
                    button {
                        r#type: "button",
                        class: "btn-bronze",
                        onclick: move |_| on_open_settings.call(()),
                        "Open Settings"
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| mode.set(BuilderMode::MapRolling),
                        "{rolling_label}"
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
                // Generated regex output well
                div { class: "well shrink-0",
                    div { class: "flex flex-wrap items-center justify-between gap-3 border-b border-line bg-raised px-3.5 py-2",
                        div { class: "flex flex-wrap items-center gap-2.5",
                            span { class: "label-sc", "{game.label()} Search Regex" }
                            if build_result.overflowed {
                                span {
                                    class: "tag tag-danger nums",
                                    role: "status",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "{build_result.char_count} / {MAX_SEARCH_REGEX_LEN} · {build_result.overflow.len()} omitted"
                                }
                            } else if build_result.char_count >= TIGHT_CHAR_WARN_THRESHOLD {
                                span {
                                    class: "tag tag-warn nums",
                                    role: "status",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "{build_result.char_count} / {MAX_SEARCH_REGEX_LEN}"
                                }
                            } else {
                                span { class: "nums text-xs text-muted",
                                    "{build_result.char_count} / {MAX_SEARCH_REGEX_LEN}"
                                }
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm copy-confirm-btn",
                            "data-copied": copied_pulse().to_string(),
                            disabled: build_result.regex.is_empty() || has_validation_error,
                            onclick: on_copy,
                            crate::ui::primitives::CopyStateGlyph {
                                copied: copied_pulse(),
                                size: 13,
                            }
                            if copied_pulse() {
                                span { "Copied" }
                            } else {
                                span { "Copy Regex" }
                            }
                        }
                    }
                    div {
                        class: "px-3.5 py-2.5",
                        role: "region",
                        aria_label: "Generated PoE search regex",
                        if build_result.regex.is_empty() {
                            span { class: "font-mono text-xs text-faint", "—" }
                        } else {
                            code {
                                class: if has_validation_error {
                                    "block break-all font-mono text-xs leading-relaxed text-faint select-all"
                                } else {
                                    "block break-all font-mono text-xs leading-relaxed text-value select-all"
                                },
                                "{build_result.regex}"
                            }
                        }
                    }
                }

                // Matched / Overflow table section
                if has_validation_error && cur_mode == BuilderMode::Value {
                    EmptyState {
                        title: "Fix invalid threshold".to_owned(),
                        note: None,
                    }
                } else if build_result.matched.is_empty() && build_result.overflow.is_empty() {
                    EmptyState {
                        title: if cur_mode == BuilderMode::Value {
                            "No items at or above threshold".to_owned()
                        } else {
                            "No rules selected".to_owned()
                        },
                        note: None,
                    }
                } else {
                    div { class: "short-vp-results flex min-h-[240px] min-[1120px]:min-h-0 flex-1 flex-col space-y-2.5 min-[1120px]:overflow-hidden",
                        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-2",
                            div { class: "seg seg-sm", role: "group", aria_label: "Item list view",
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (effective_tab == ResultListTab::Matched).to_string(),
                                    onclick: move |_| {
                                        list_tab.set(ResultListTab::Matched);
                                        vboard.reset();
                                    },
                                    "Matched"
                                }
                                button {
                                    r#type: "button",
                                    class: "seg-btn gap-1",
                                    disabled: build_result.overflow.is_empty(),
                                    aria_pressed: (effective_tab == ResultListTab::Overflow).to_string(),
                                    onclick: move |_| {
                                        list_tab.set(ResultListTab::Overflow);
                                        vboard.reset();
                                    },
                                    if build_result.overflowed {
                                        Glyph { kind: GlyphKind::Warn, size: 11, class: "text-warn".to_owned() }
                                    }
                                    "Overflow"
                                }
                            }
                            span { class: "nums text-xs text-muted",
                                if cur_mode == BuilderMode::Value {
                                    if build_result.overflowed {
                                        "{build_result.matched.len()} matched · {build_result.overflow.len()} overflow · {build_result.excluded_count} below"
                                    } else {
                                        "{build_result.matched.len()} matched · {build_result.excluded_count} below"
                                    }
                                } else if build_result.overflowed {
                                    "{build_result.matched.len()} active · {build_result.overflow.len()} overflow"
                                } else {
                                    "{build_result.matched.len()} active"
                                }
                            }
                        }

                        div {
                            class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (active_rows.len() + 1).to_string(),
                                thead {
                                    tr {
                                        if cur_mode == BuilderMode::Value {
                                            th { scope: "col", "Item" }
                                            th { scope: "col", class: "board-detail", "Token" }
                                            th { scope: "col", class: "text-right", aria_sort: "descending", "Price" }
                                        } else {
                                            th { scope: "col", "Rule" }
                                            th { scope: "col", class: "board-detail", "Action" }
                                            th { scope: "col", "Token" }
                                        }
                                    }
                                }
                                tbody {
                                    if vwin.top_spacer_px > 0 {
                                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                                    }
                                    for (offset, row) in active_rows[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let idx = vwin.start + offset;
                                            let total_len = active_rows.len();
                                            let copy_snippet = format_row_copy_snippet(row, cur_mode);
                                            let copy_snippet_key = copy_snippet.clone();
                                            let copy_label = row.name.clone();
                                            let copy_label_key = copy_label.clone();
                                            rsx! {
                                                tr {
                                                    id: "regex-row-{idx}",
                                                    key: "{idx}-{row.name}",
                                                    tabindex: "0",
                                                    aria_rowindex: (idx + 2).to_string(),
                                                    title: "Copy token for {row.name}",
                                                    onclick: move |_| {
                                                        if copy_to_clipboard(&copy_snippet) {
                                                            notif_bus.emit(ephemeral_info(format!(
                                                                "Copied token for {copy_label}: {copy_snippet}"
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
                                                                "regex-row",
                                                            )
                                                        {
                                                            if copy_to_clipboard(&copy_snippet_key) {
                                                                notif_bus.emit(ephemeral_info(format!(
                                                                    "Copied token for {copy_label_key}: {copy_snippet_key}"
                                                                )));
                                                            } else {
                                                                notif_bus.emit(clipboard_error_alert());
                                                            }
                                                        }
                                                    },
                                                    if cur_mode == BuilderMode::Value {
                                                        td { class: "max-w-[360px]",
                                                            div { class: "flex items-center gap-2 min-w-0",
                                                                span { class: "row-primary truncate", title: "{row.name}", "{row.name}" }
                                                                if effective_tab == ResultListTab::Overflow {
                                                                    span { class: "tag tag-warn shrink-0",
                                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                        "Overflow"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        td {
                                                            class: "board-detail max-w-[240px] truncate font-mono text-xs text-muted",
                                                            title: "{row.token}",
                                                            if row.token.is_empty() {
                                                                "—"
                                                            } else {
                                                                "{row.token}"
                                                            }
                                                        }
                                                        td { class: "text-right",
                                                            if let Some(val) = row.value {
                                                                PriceFigure {
                                                                    value: val,
                                                                    unit: cur_unit.short_label().to_owned(),
                                                                    muted: effective_tab == ResultListTab::Overflow,
                                                                }
                                                            } else {
                                                                span { class: "nums text-sm text-faint", "—" }
                                                            }
                                                        }
                                                    } else {
                                                        td { class: "max-w-[420px]",
                                                            div { class: "flex items-center gap-2 min-w-0",
                                                                span { class: "row-primary truncate", title: "{row.name}", "{row.name}" }
                                                                if effective_tab == ResultListTab::Overflow {
                                                                    span { class: "tag tag-warn shrink-0",
                                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                        "Overflow"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        td { class: "board-detail",
                                                            if row.negated {
                                                                span { class: "tag tag-warn",
                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    "Exclude"
                                                                }
                                                            } else {
                                                                span { class: "tag tag-profit", "Require" }
                                                            }
                                                        }
                                                        td {
                                                            class: "max-w-[240px] truncate font-mono text-xs text-muted",
                                                            title: "{row.token}",
                                                            if row.token.is_empty() {
                                                                "—"
                                                            } else {
                                                                "{row.token}"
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
                    "field field-error nums w-22 text-right"
                } else {
                    "field nums w-22 text-right"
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

        assert_eq!(parse_optional_pct("", "Quant"), Ok(None));
        assert_eq!(parse_optional_pct("0", "Quant"), Ok(None));
        assert_eq!(parse_optional_pct("85", "Quant"), Ok(Some(85)));
        assert!(parse_optional_pct("10000", "Quant").is_err());
        assert!(parse_optional_pct("8.5", "Quant").is_err());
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
    fn row_copy_snippet_preserves_negation_quoting_and_overflow_anchors() {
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
}

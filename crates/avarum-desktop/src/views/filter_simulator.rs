//! Interactive live item drop simulator for the Loot Filter view (`ToolId::Filter`).
//!
//! Compiles the active [`FilterProfile`] and [`FilterEconomyBoard`] into an
//! in-memory [`FilterDocument`] and evaluates curated sample drops or custom
//! user-specified items via [`avarum_core::filter::eval::evaluate_drop`].

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use avarum_core::filter::build_filter_document;
use avarum_core::filter::eval::{
    DropEvaluation, SimulatedDrop, drop_from_board_item, evaluate_drop, known_filter_classes,
    sample_drops,
};
use avarum_core::filter::ir::{BeamColor, FilterDocument, MinimapShape, MinimapSize, Rarity};
use avarum_core::filter_economy::FilterEconomyBoard;
use avarum_core::filter_profile::FilterProfile;
use avarum_core::{Game, Realm};
use dioxus::prelude::*;

use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{Checkbox, SEARCH_DEBOUNCE_MS, use_debounced_query};
use crate::views::filter::search_board_items;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SimulatorMode {
    #[default]
    SampleDrops,
    TestItem,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SimVisibilityFilter {
    #[default]
    All,
    Shown,
    Hidden,
}

impl SimVisibilityFilter {
    const ALL: [Self; 3] = [Self::All, Self::Shown, Self::Hidden];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Shown => "Shown",
            Self::Hidden => "Hidden",
        }
    }
}

#[derive(Clone)]
struct CompiledDocCache {
    game: Game,
    profile: FilterProfile,
    board: Option<Arc<FilterEconomyBoard>>,
    doc: Arc<FilterDocument>,
}

impl CompiledDocCache {
    fn matches(
        &self,
        game: Game,
        profile: &FilterProfile,
        board: Option<&Arc<FilterEconomyBoard>>,
    ) -> bool {
        let same_board = match (self.board.as_ref(), board) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same_board && self.game == game && self.profile == *profile
    }

    fn resolve(
        slot: &mut Option<Self>,
        game: Game,
        profile: &FilterProfile,
        board: Option<&Arc<FilterEconomyBoard>>,
    ) -> Arc<FilterDocument> {
        if let Some(cached) = slot.as_ref()
            && cached.matches(game, profile, board)
        {
            return Arc::clone(&cached.doc);
        }
        let effective_board = board.map_or_else(|| fallback_empty_board(game), |b| (**b).clone());
        let compiled = build_filter_document(&effective_board, profile)
            .unwrap_or_else(|_| FilterDocument::new(game));
        let doc = Arc::new(compiled);
        *slot = Some(Self {
            game,
            profile: profile.clone(),
            board: board.cloned(),
            doc: Arc::clone(&doc),
        });
        doc
    }
}

/// Structured state for the simulator's "Test Item" form, keeping string drafts
/// synchronized with clamped values and preventing stale hidden fields or
/// pick-only metadata from leaking across class changes and board picks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
struct TestItemState {
    base_type: String,
    label: Option<String>,
    class: String,
    rarity: Rarity,
    ilvl: u16,
    ilvl_draft: String,
    stack: u32,
    stack_draft: String,
    tier: u8,
    tier_draft: String,
    unid_tier: u8,
    unid_tier_draft: String,
    gem_level: u8,
    gem_level_draft: String,
    sockets: u8,
    sockets_draft: String,
    links: u8,
    links_draft: String,
    corrupted: bool,
    fractured: bool,
    synthesised: bool,
    // Pick-only metadata populated by `drop_from_board_item` and cleared on manual base/class edits.
    drop_level: u16,
    width: u8,
    height: u8,
    influences: Vec<String>,
    any_enchantment: bool,
    enchantment_passive_num: u8,
    enchantment_passive_node: Option<String>,
}

impl TestItemState {
    fn new(area_level: u16) -> Self {
        let ilvl = area_level.clamp(1, 100);
        Self {
            base_type: "Divine Orb".to_owned(),
            label: None,
            class: "Stackable Currency".to_owned(),
            rarity: Rarity::Normal,
            ilvl,
            ilvl_draft: ilvl.to_string(),
            stack: 1,
            stack_draft: "1".to_owned(),
            tier: 15,
            tier_draft: "15".to_owned(),
            unid_tier: 0,
            unid_tier_draft: "0".to_owned(),
            gem_level: 19,
            gem_level_draft: "19".to_owned(),
            sockets: 0,
            sockets_draft: "0".to_owned(),
            links: 0,
            links_draft: "0".to_owned(),
            corrupted: false,
            fractured: false,
            synthesised: false,
            drop_level: 1,
            width: 1,
            height: 1,
            influences: Vec::new(),
            any_enchantment: false,
            enchantment_passive_num: 0,
            enchantment_passive_node: None,
        }
    }

    fn clear_pick_metadata(&mut self) {
        self.label = None;
        self.drop_level = 1;
        self.width = 1;
        self.height = 1;
        self.influences.clear();
        self.any_enchantment = false;
        self.enchantment_passive_num = 0;
        self.enchantment_passive_node = None;
    }

    fn set_manual_base(&mut self, base: String) {
        self.base_type = base;
        self.clear_pick_metadata();
    }

    fn set_manual_class(&mut self, class: String) {
        self.class = class;
        self.clear_pick_metadata();
    }

    fn apply_board_drop(&mut self, drop: SimulatedDrop, game: Game) {
        let ilvl = drop.item_level.clamp(1, 100);
        let stack = drop.stack_size.max(1);
        let max_tier = max_map_tier(game);
        let tier = if drop.map_tier > 0 {
            drop.map_tier.clamp(1, max_tier)
        } else if drop.waystone_tier > 0 {
            drop.waystone_tier.clamp(1, max_tier)
        } else {
            15.min(max_tier)
        };
        let gem_level = if drop.gem_level > 0 {
            drop.gem_level.clamp(1, 21)
        } else {
            19
        };
        let sockets = drop.sockets.min(6);
        let links = drop.linked_sockets.min(sockets);
        let unid_tier = drop.unidentified_item_tier.min(5);

        self.base_type = drop.base_type;
        self.label = drop.label;
        self.class = drop.class;
        self.rarity = drop.rarity;
        self.ilvl = ilvl;
        self.ilvl_draft = ilvl.to_string();
        self.stack = stack;
        self.stack_draft = stack.to_string();
        self.tier = tier;
        self.tier_draft = tier.to_string();
        self.unid_tier = unid_tier;
        self.unid_tier_draft = unid_tier.to_string();
        self.gem_level = gem_level;
        self.gem_level_draft = gem_level.to_string();
        self.sockets = sockets;
        self.sockets_draft = sockets.to_string();
        self.links = links;
        self.links_draft = links.to_string();
        self.corrupted = drop.corrupted;
        self.fractured = drop.fractured;
        self.synthesised = drop.synthesised;
        self.drop_level = drop.drop_level.max(1);
        self.width = drop.width.max(1);
        self.height = drop.height.max(1);
        self.influences = drop.influences;
        self.any_enchantment = drop.any_enchantment;
        self.enchantment_passive_num = drop.enchantment_passive_num;
        self.enchantment_passive_node = drop.enchantment_passive_node;
    }

    fn is_map_or_waystone(&self) -> bool {
        self.class.eq_ignore_ascii_case("Maps") || self.class.eq_ignore_ascii_case("Waystones")
    }

    fn is_gem_class(&self) -> bool {
        self.class.to_ascii_lowercase().contains("gem")
    }

    fn is_currency_class(&self) -> bool {
        self.class.to_ascii_lowercase().contains("currency")
    }

    fn is_gear_class(&self) -> bool {
        !self.is_currency_class() && !self.is_map_or_waystone() && !self.is_gem_class()
    }

    fn to_simulated_drop(&self, game: Game, area_level: u16) -> SimulatedDrop {
        let mut drop = SimulatedDrop::new(game, self.base_type.clone(), self.class.clone())
            .with_rarity(self.rarity)
            .with_item_level(self.ilvl)
            .with_area_level(area_level)
            .with_corrupted(self.corrupted)
            .with_fractured(self.fractured)
            .with_dimensions(self.width, self.height);
        drop.label.clone_from(&self.label);
        drop.drop_level = self.drop_level;
        drop.any_enchantment = self.any_enchantment;
        drop.enchantment_passive_num = self.enchantment_passive_num;
        drop.enchantment_passive_node
            .clone_from(&self.enchantment_passive_node);

        if self.is_currency_class() {
            drop.stack_size = self.stack.max(1);
        }
        if self.is_gem_class() {
            drop.gem_level = self.gem_level;
        }

        match game {
            Game::Poe1 => {
                if self.class.eq_ignore_ascii_case("Maps") {
                    drop.map_tier = self.tier.clamp(1, 17);
                }
                if self.is_gear_class() {
                    drop.sockets = self.sockets.min(6);
                    drop.linked_sockets = self.links.min(drop.sockets);
                    drop.synthesised = self.synthesised;
                    drop.influences.clone_from(&self.influences);
                }
            }
            Game::Poe2 => {
                if self.class.eq_ignore_ascii_case("Waystones") {
                    drop.waystone_tier = self.tier.clamp(1, 16);
                }
                if self.is_gear_class() {
                    drop.unidentified_item_tier = self.unid_tier.min(5);
                }
            }
        }
        drop
    }
}

const fn max_map_tier(game: Game) -> u8 {
    match game {
        Game::Poe1 => 17,
        Game::Poe2 => 16,
    }
}

/// Maps a PoE `.filter` `SetFontSize` value (`18..=45`) to a readable CSS size
/// for ground plate previews.
#[must_use]
pub const fn plate_font_size_css(font_size: u8) -> &'static str {
    match font_size {
        44..=u8::MAX => "0.9375rem",
        41..=43 => "0.875rem",
        36..=40 => "0.8125rem",
        _ => "0.75rem",
    }
}

/// Returns a readable hex colour for a PoE [`BeamColor`] on dark surfaces.
#[must_use]
pub const fn beam_color_hex(color: BeamColor) -> &'static str {
    match color {
        BeamColor::Red => "#e05555",
        BeamColor::Green => "#5ec47c",
        BeamColor::Blue => "#6b9be0",
        BeamColor::Brown => "#c28655",
        BeamColor::White => "#ede8df",
        BeamColor::Yellow => "#f0d365",
        BeamColor::Cyan => "#5cd6d6",
        BeamColor::Grey => "#9e978d",
        BeamColor::Orange => "#eb8a3e",
        BeamColor::Pink => "#eb85b8",
        BeamColor::Purple => "#b882eb",
    }
}

/// Builds a pure local fallback [`FilterEconomyBoard`] when no live league board
/// is loaded yet, allowing offline drop preview compilation with fail-open semantics.
#[must_use]
pub fn fallback_empty_board(game: Game) -> FilterEconomyBoard {
    FilterEconomyBoard {
        game,
        realm: Realm::Pc,
        league: String::new(),
        base_unit: if game == Game::Poe1 {
            "c".to_owned()
        } else {
            "ex".to_owned()
        },
        divine_rate: None,
        exalted_rate: None,
        chaos_rate: None,
        fetched_at: None,
        exchange_updated_at: None,
        ninja_updated_at: None,
        is_fresh: false,
        stale_reason: Some("offline_preview".to_owned()),
        items: Vec::new(),
        unique_bases: Vec::new(),
        chancing_bases: Vec::new(),
        crafting_bases: Vec::new(),
        cluster_jewels: Vec::new(),
        item_classes: BTreeMap::new(),
        base_catalog: Vec::new(),
    }
}

const fn default_area_level(game: Game) -> u16 {
    match game {
        Game::Poe1 => 83,
        Game::Poe2 => 80,
    }
}

fn parse_area_level(raw: &str, fallback: u16) -> u16 {
    raw.trim()
        .parse::<u16>()
        .map_or(fallback, |lvl| lvl.clamp(1, 100))
}

fn resolve_selected_sample(
    visible_samples: &[(usize, SimulatedDrop, DropEvaluation)],
    selected_idx: usize,
) -> Option<(usize, SimulatedDrop, DropEvaluation)> {
    visible_samples
        .iter()
        .find(|(idx, _, _)| *idx == selected_idx)
        .or_else(|| visible_samples.first())
        .cloned()
}

fn class_options_with_current(
    game: Game,
    live_classes: &BTreeMap<String, String>,
    current_class: &str,
) -> Vec<String> {
    let mut options = known_filter_classes(game, live_classes);
    let trimmed = current_class.trim();
    if !trimmed.is_empty() && !options.iter().any(|c| c == trimmed) {
        options.push(trimmed.to_owned());
        options.sort();
    }
    options
}

/// Sticky right-pane interactive drop simulator embedded in the Loot Filter view.
#[component]
pub fn FilterDropSimulator(
    game: Game,
    profile: FilterProfile,
    board: Option<Arc<FilterEconomyBoard>>,
    #[props(default = None)] area_level: Option<u8>,
) -> Element {
    let mut mode = use_signal(|| SimulatorMode::SampleDrops);
    let mut vis_filter = use_signal(|| SimVisibilityFilter::All);
    let mut last_game = use_signal(|| game);
    let mut user_edited_area = use_signal(|| false);
    let initial_area = area_level
        .filter(|&lvl| lvl > 0)
        .map_or_else(|| default_area_level(game), u16::from);
    let mut sim_area = use_signal(move || initial_area);
    let mut area_draft = use_signal(move || initial_area.to_string());
    let mut selected_sample_idx = use_signal(|| 0usize);

    let mut test_item = use_signal(move || TestItemState::new(initial_area));
    let mut item_search = use_debounced_query(String::new, SEARCH_DEBOUNCE_MS);
    let mut search_open = use_signal(|| false);

    // Reset game-scoped defaults cleanly when switching between PoE 1 and PoE 2.
    if *last_game.peek() != game {
        last_game.set(game);
        selected_sample_idx.set(0);
        user_edited_area.set(false);
        let next_area = area_level
            .filter(|&lvl| lvl > 0)
            .map_or_else(|| default_area_level(game), u16::from);
        sim_area.set(next_area);
        area_draft.set(next_area.to_string());
        test_item.set(TestItemState::new(next_area));
        item_search.clear();
        search_open.set(false);
    } else if !*user_edited_area.peek()
        && let Some(live_lvl) = area_level.filter(|&lvl| lvl > 0)
    {
        let live_u16 = u16::from(live_lvl);
        if *sim_area.peek() != live_u16 {
            sim_area.set(live_u16);
            area_draft.set(live_u16.to_string());
        }
    }

    // Cache compiled FilterDocument outside reactive signals to prevent re-render loops
    // and retain Arc<FilterEconomyBoard> for ABA-safe Arc::ptr_eq invalidation.
    let doc_cache = use_hook(|| Rc::new(RefCell::new(Option::<CompiledDocCache>::None)));
    let compiled_doc =
        CompiledDocCache::resolve(&mut doc_cache.borrow_mut(), game, &profile, board.as_ref());

    let cur_area = sim_area();
    let samples = sample_drops(game, cur_area);
    let evaluated_samples: Vec<(usize, SimulatedDrop, DropEvaluation)> = samples
        .into_iter()
        .enumerate()
        .map(|(idx, drop)| {
            let eval = evaluate_drop(&compiled_doc, &drop);
            (idx, drop, eval)
        })
        .collect();
    let shown_count = evaluated_samples
        .iter()
        .filter(|(_, _, eval)| eval.is_shown())
        .count();
    let hidden_count = evaluated_samples.len().saturating_sub(shown_count);

    let active_vis = vis_filter();
    let visible_samples: Vec<(usize, SimulatedDrop, DropEvaluation)> = evaluated_samples
        .iter()
        .filter(|(_, _, eval)| match active_vis {
            SimVisibilityFilter::All => true,
            SimVisibilityFilter::Shown => eval.is_shown(),
            SimVisibilityFilter::Hidden => !eval.is_shown(),
        })
        .cloned()
        .collect();

    let selected_sample = resolve_selected_sample(&visible_samples, selected_sample_idx());

    let item_snap = test_item();
    let custom_drop = item_snap.to_simulated_drop(game, cur_area);
    let custom_eval = evaluate_drop(&compiled_doc, &custom_drop);

    let live_classes = board
        .as_deref()
        .map_or_else(BTreeMap::new, |b| b.item_classes.clone());
    let class_options = class_options_with_current(game, &live_classes, &item_snap.class);
    let board_suggestions: Vec<String> = board
        .as_deref()
        .map_or_default(|b| search_board_items(b, &item_search.committed_value(), 8));
    let has_live_board = board.is_some();

    let is_map_or_waystone = item_snap.is_map_or_waystone();
    let is_gem_class = item_snap.is_gem_class();
    let is_currency_class = item_snap.is_currency_class();
    let is_gear_class = item_snap.is_gear_class();
    let tier_cap = max_map_tier(game);

    rsx! {
        section { class: "panel-card flex flex-col overflow-hidden",
            // Panel header: title + Sample/Test mode toggle
            div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3",
                h2 { class: "title-pane", "Drop Preview" }
                div { class: "seg", role: "group", aria_label: "Simulator mode",
                    button {
                        r#type: "button",
                        class: "seg-btn",
                        aria_pressed: (mode() == SimulatorMode::SampleDrops).to_string(),
                        onclick: move |_| mode.set(SimulatorMode::SampleDrops),
                        "Sample Drops"
                    }
                    button {
                        r#type: "button",
                        class: "seg-btn",
                        aria_pressed: (mode() == SimulatorMode::TestItem).to_string(),
                        onclick: move |_| mode.set(SimulatorMode::TestItem),
                        "Test Item"
                    }
                }
            }

            // Context bar: Area Level + visibility filter
            div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-2.5",
                div { class: "flex items-center gap-2",
                    label { r#for: "filter-sim-area", class: "label-sc whitespace-nowrap", "Area Level" }
                    input {
                        id: "filter-sim-area",
                        r#type: "number",
                        min: "1",
                        max: "100",
                        class: "field field-sm nums w-16 text-right",
                        value: "{area_draft}",
                        oninput: move |ev| {
                            let val = ev.value();
                            user_edited_area.set(true);
                            area_draft.set(val.clone());
                            if let Ok(parsed) = val.trim().parse::<u16>() {
                                sim_area.set(parsed.clamp(1, 100));
                            }
                        },
                        onblur: move |_| {
                            let parsed = parse_area_level(&area_draft(), default_area_level(game));
                            sim_area.set(parsed);
                            area_draft.set(parsed.to_string());
                        },
                    }
                }

                if mode() == SimulatorMode::SampleDrops {
                    div { class: "flex items-center gap-2.5",
                        span { class: "nums text-xs text-muted whitespace-nowrap",
                            "{shown_count} shown · {hidden_count} hidden"
                        }
                        div { class: "seg", role: "group", aria_label: "Drop visibility filter",
                            for opt in SimVisibilityFilter::ALL {
                                {
                                    let active = active_vis == opt;
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: active.to_string(),
                                            onclick: move |_| vis_filter.set(opt),
                                            "{opt.label()}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    span { class: "nums text-xs text-muted",
                        "{compiled_doc.blocks.len()} rules"
                    }
                }
            }

            if !has_live_board {
                div { class: "flex items-center gap-2 border-b border-line bg-elevated px-4 py-1.5 text-xs text-muted",
                    Glyph { kind: GlyphKind::Warn, size: 12, class: "shrink-0 text-warn".to_owned() }
                    span { "Offline preview — connect a league for live economy tiers." }
                }
            }

            if mode() == SimulatorMode::SampleDrops {
                // Ground preview surface
                div { class: "p-3",
                    div {
                        class: "flex max-h-[380px] flex-wrap content-start items-center justify-center gap-2 overflow-y-auto rounded-sm border border-line bg-sunken p-3",
                        role: "listbox",
                        aria_label: "Simulated ground drops",
                        if visible_samples.is_empty() {
                            span { class: "py-6 text-xs text-muted",
                                "No drops match this visibility filter."
                            }
                        } else {
                            for (idx, drop, eval) in visible_samples {
                                {
                                    let selected = selected_sample
                                        .as_ref()
                                        .is_some_and(|(s_idx, _, _)| *s_idx == idx);
                                    rsx! {
                                        GroundDropPlate {
                                            key: "{idx}",
                                            drop,
                                            eval,
                                            selected,
                                            interactive: true,
                                            onclick: move |()| selected_sample_idx.set(idx),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Matched rule inspector for selected visible drop
                if let Some((_, drop, eval)) = selected_sample {
                    MatchedRuleDock { drop, eval }
                }
            } else {
                // Test Specific Item form + live result
                div { class: "flex flex-col gap-3 p-4",
                    // Searchable BaseType input
                    div { class: "relative flex flex-col gap-1",
                        label { r#for: "filter-sim-base", class: "label-sc", "Item or Base Type" }
                        div { class: "relative",
                            span { class: "pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-faint",
                                Glyph { kind: GlyphKind::Search, size: 13 }
                            }
                            input {
                                id: "filter-sim-base",
                                r#type: "text",
                                class: "field field-sm w-full pl-8",
                                placeholder: "Search board or type BaseType (e.g. Stellar Amulet)",
                                value: "{item_snap.base_type}",
                                onfocus: move |_| search_open.set(true),
                                onblur: move |_| search_open.set(false),
                                oninput: move |ev| {
                                    let val = ev.value();
                                    test_item.write().set_manual_base(val.clone());
                                    item_search.set(val);
                                    search_open.set(true);
                                },
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        search_open.set(false);
                                    }
                                },
                            }
                        }

                        if search_open() && !board_suggestions.is_empty() {
                            div {
                                class: "mt-1 flex max-h-40 flex-col overflow-y-auto rounded-sm border border-line-strong bg-raised p-1",
                                role: "listbox",
                                aria_label: "Board item matches",
                                onmousedown: move |ev| ev.prevent_default(),
                                for suggestion in board_suggestions {
                                    {
                                        let board_for_pick = board.clone();
                                        let pick_name = suggestion.clone();
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                role: "option",
                                                aria_selected: "false",
                                                class: "flex w-full cursor-pointer items-center justify-between rounded-xs px-2 py-1 text-left text-xs text-body hover:bg-hover",
                                                onclick: move |_| {
                                                    if let Some(ref b) = board_for_pick
                                                        && let Some(built) = drop_from_board_item(b, &pick_name, cur_area)
                                                    {
                                                        test_item.write().apply_board_drop(built, game);
                                                    } else {
                                                        test_item.write().set_manual_base(pick_name.clone());
                                                    }
                                                    item_search.clear();
                                                    search_open.set(false);
                                                },
                                                span { class: "truncate", "{suggestion}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Class select + Rarity seg
                    div { class: "grid grid-cols-1 gap-2.5 sm:grid-cols-2",
                        div { class: "flex flex-col gap-1",
                            label { r#for: "filter-sim-class", class: "label-sc", "Class" }
                            div { class: "relative",
                                select {
                                    id: "filter-sim-class",
                                    class: "field field-sm field-select w-full",
                                    value: "{item_snap.class}",
                                    onchange: move |ev| test_item.write().set_manual_class(ev.value()),
                                    for cls in class_options {
                                        option {
                                            value: "{cls}",
                                            selected: item_snap.class == cls,
                                            "{cls}"
                                        }
                                    }
                                }
                                span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                                    Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                                }
                            }
                        }

                        div { class: "flex flex-col gap-1",
                            span { class: "label-sc", "Rarity" }
                            div { class: "seg w-full", role: "group", aria_label: "Simulated item rarity",
                                for rarity in [Rarity::Normal, Rarity::Magic, Rarity::Rare, Rarity::Unique] {
                                    {
                                        let active = item_snap.rarity == rarity;
                                        rsx! {
                                            button {
                                                r#type: "button",
                                                class: "seg-btn flex-1",
                                                aria_pressed: active.to_string(),
                                                onclick: move |_| test_item.write().rarity = rarity,
                                                "{rarity.keyword()}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Numeric attributes with string drafts + blur normalization
                    div { class: "grid grid-cols-2 gap-2.5 sm:grid-cols-3",
                        div { class: "flex flex-col gap-1",
                            label { r#for: "filter-sim-ilvl", class: "label-sc", "Item Level" }
                            input {
                                id: "filter-sim-ilvl",
                                r#type: "number",
                                min: "1",
                                max: "100",
                                class: "field field-sm nums w-full text-right",
                                value: "{item_snap.ilvl_draft}",
                                oninput: move |ev| {
                                    let raw = ev.value();
                                    let mut st = test_item.write();
                                    if let Ok(v) = raw.trim().parse::<u16>() {
                                        st.ilvl = v.clamp(1, 100);
                                    }
                                    st.ilvl_draft = raw;
                                },
                                onblur: move |_| {
                                    let mut st = test_item.write();
                                    st.ilvl = st
                                        .ilvl_draft
                                        .trim()
                                        .parse::<u16>()
                                        .map_or(st.ilvl, |v| v.clamp(1, 100));
                                    st.ilvl_draft = st.ilvl.to_string();
                                },
                            }
                        }

                        if is_map_or_waystone {
                            div { class: "flex flex-col gap-1",
                                label { r#for: "filter-sim-tier", class: "label-sc",
                                    if game == Game::Poe1 { "Map Tier" } else { "Waystone Tier" }
                                }
                                input {
                                    id: "filter-sim-tier",
                                    r#type: "number",
                                    min: "1",
                                    max: "{tier_cap}",
                                    class: "field field-sm nums w-full text-right",
                                    value: "{item_snap.tier_draft}",
                                    oninput: move |ev| {
                                        let raw = ev.value();
                                        let mut st = test_item.write();
                                        if let Ok(v) = raw.trim().parse::<u8>() {
                                            st.tier = v.clamp(1, tier_cap);
                                        }
                                        st.tier_draft = raw;
                                    },
                                    onblur: move |_| {
                                        let mut st = test_item.write();
                                        st.tier = st
                                            .tier_draft
                                            .trim()
                                            .parse::<u8>()
                                            .map_or(st.tier.clamp(1, tier_cap), |v| v.clamp(1, tier_cap));
                                        st.tier_draft = st.tier.to_string();
                                    },
                                }
                            }
                        } else if is_gem_class {
                            div { class: "flex flex-col gap-1",
                                label { r#for: "filter-sim-gem-lvl", class: "label-sc", "Gem Level" }
                                input {
                                    id: "filter-sim-gem-lvl",
                                    r#type: "number",
                                    min: "1",
                                    max: "21",
                                    class: "field field-sm nums w-full text-right",
                                    value: "{item_snap.gem_level_draft}",
                                    oninput: move |ev| {
                                        let raw = ev.value();
                                        let mut st = test_item.write();
                                        if let Ok(v) = raw.trim().parse::<u8>() {
                                            st.gem_level = v.clamp(1, 21);
                                        }
                                        st.gem_level_draft = raw;
                                    },
                                    onblur: move |_| {
                                        let mut st = test_item.write();
                                        st.gem_level = st
                                            .gem_level_draft
                                            .trim()
                                            .parse::<u8>()
                                            .map_or(st.gem_level, |v| v.clamp(1, 21));
                                        st.gem_level_draft = st.gem_level.to_string();
                                    },
                                }
                            }
                        } else if is_currency_class {
                            div { class: "flex flex-col gap-1",
                                label { r#for: "filter-sim-stack", class: "label-sc", "Stack Size" }
                                input {
                                    id: "filter-sim-stack",
                                    r#type: "number",
                                    min: "1",
                                    max: "999999",
                                    class: "field field-sm nums w-full text-right",
                                    value: "{item_snap.stack_draft}",
                                    oninput: move |ev| {
                                        let raw = ev.value();
                                        let mut st = test_item.write();
                                        if let Ok(v) = raw.trim().parse::<u32>() {
                                            st.stack = v.clamp(1, 999_999);
                                        }
                                        st.stack_draft = raw;
                                    },
                                    onblur: move |_| {
                                        let mut st = test_item.write();
                                        st.stack = st
                                            .stack_draft
                                            .trim()
                                            .parse::<u32>()
                                            .map_or(st.stack, |v| v.clamp(1, 999_999));
                                        st.stack_draft = st.stack.to_string();
                                    },
                                }
                            }
                        } else if game == Game::Poe2 {
                            div { class: "flex flex-col gap-1",
                                label { r#for: "filter-sim-unid-tier", class: "label-sc", "Unid Tier" }
                                input {
                                    id: "filter-sim-unid-tier",
                                    r#type: "number",
                                    min: "0",
                                    max: "5",
                                    class: "field field-sm nums w-full text-right",
                                    value: "{item_snap.unid_tier_draft}",
                                    oninput: move |ev| {
                                        let raw = ev.value();
                                        let mut st = test_item.write();
                                        if let Ok(v) = raw.trim().parse::<u8>() {
                                            st.unid_tier = v.min(5);
                                        }
                                        st.unid_tier_draft = raw;
                                    },
                                    onblur: move |_| {
                                        let mut st = test_item.write();
                                        st.unid_tier = st
                                            .unid_tier_draft
                                            .trim()
                                            .parse::<u8>()
                                            .map_or(st.unid_tier, |v| v.min(5));
                                        st.unid_tier_draft = st.unid_tier.to_string();
                                    },
                                }
                            }
                        } else {
                            div { class: "flex flex-col gap-1",
                                label { r#for: "filter-sim-sockets", class: "label-sc", "Sockets" }
                                input {
                                    id: "filter-sim-sockets",
                                    r#type: "number",
                                    min: "0",
                                    max: "6",
                                    class: "field field-sm nums w-full text-right",
                                    value: "{item_snap.sockets_draft}",
                                    oninput: move |ev| {
                                        let raw = ev.value();
                                        let mut st = test_item.write();
                                        if let Ok(v) = raw.trim().parse::<u8>() {
                                            let clamped = v.min(6);
                                            st.sockets = clamped;
                                            if st.links > clamped {
                                                st.links = clamped;
                                                st.links_draft = clamped.to_string();
                                            }
                                        }
                                        st.sockets_draft = raw;
                                    },
                                    onblur: move |_| {
                                        let mut st = test_item.write();
                                        let clamped = st
                                            .sockets_draft
                                            .trim()
                                            .parse::<u8>()
                                            .map_or(st.sockets, |v| v.min(6));
                                        st.sockets = clamped;
                                        st.sockets_draft = clamped.to_string();
                                        if st.links > clamped {
                                            st.links = clamped;
                                            st.links_draft = clamped.to_string();
                                        }
                                    },
                                }
                            }
                        }

                        if game == Game::Poe1 && is_gear_class {
                            div { class: "flex flex-col gap-1",
                                label { r#for: "filter-sim-links", class: "label-sc", "Links" }
                                input {
                                    id: "filter-sim-links",
                                    r#type: "number",
                                    min: "0",
                                    max: "6",
                                    class: "field field-sm nums w-full text-right",
                                    value: "{item_snap.links_draft}",
                                    oninput: move |ev| {
                                        let raw = ev.value();
                                        let mut st = test_item.write();
                                        if let Ok(v) = raw.trim().parse::<u8>() {
                                            let clamped = v.min(6);
                                            st.links = clamped;
                                            if st.sockets < clamped {
                                                st.sockets = clamped;
                                                st.sockets_draft = clamped.to_string();
                                            }
                                        }
                                        st.links_draft = raw;
                                    },
                                    onblur: move |_| {
                                        let mut st = test_item.write();
                                        let clamped = st
                                            .links_draft
                                            .trim()
                                            .parse::<u8>()
                                            .map_or(st.links, |v| v.min(6));
                                        st.links = clamped;
                                        st.links_draft = clamped.to_string();
                                        if st.sockets < clamped {
                                            st.sockets = clamped;
                                            st.sockets_draft = clamped.to_string();
                                        }
                                    },
                                }
                            }
                        }
                    }

                    // Boolean item flags
                    div { class: "flex flex-wrap items-center gap-4 pt-0.5",
                        label { class: "inline-flex cursor-pointer items-center gap-2 text-xs text-body",
                            Checkbox {
                                checked: item_snap.corrupted,
                                aria_label: Some("Corrupted".to_owned()),
                                onchange: move |v| test_item.write().corrupted = v,
                            }
                            span { "Corrupted" }
                        }
                        label { class: "inline-flex cursor-pointer items-center gap-2 text-xs text-body",
                            Checkbox {
                                checked: item_snap.fractured,
                                aria_label: Some("Fractured".to_owned()),
                                onchange: move |v| test_item.write().fractured = v,
                            }
                            span { "Fractured" }
                        }
                        if game == Game::Poe1 && is_gear_class {
                            label { class: "inline-flex cursor-pointer items-center gap-2 text-xs text-body",
                                Checkbox {
                                    checked: item_snap.synthesised,
                                    aria_label: Some("Synthesised".to_owned()),
                                    onchange: move |v| test_item.write().synthesised = v,
                                }
                                span { "Synthesised" }
                            }
                        }
                    }

                    // Live static ground plate output for custom item
                    div { class: "flex items-center justify-center rounded-sm border border-line bg-sunken px-3 py-4",
                        GroundDropPlate {
                            drop: custom_drop.clone(),
                            eval: custom_eval.clone(),
                            selected: false,
                            interactive: false,
                            onclick: move |()| {},
                        }
                    }
                }

                MatchedRuleDock { drop: custom_drop, eval: custom_eval }
            }
        }
    }
}

#[component]
fn GroundDropPlate(
    drop: SimulatedDrop,
    eval: DropEvaluation,
    selected: bool,
    #[props(default = true)] interactive: bool,
    onclick: EventHandler<()>,
) -> Element {
    let shown = eval.is_shown();
    let display = drop.display_name().to_owned();
    let bg = eval.style.background_color.to_css_rgba();
    let text_hex = eval.style.text_color.to_hex();
    let border_css = eval.style.border_color.map_or_else(
        || "1px solid rgba(255, 248, 236, 0.14)".to_owned(),
        |b| format!("1px solid {}", b.to_css_rgba()),
    );
    let font_px = plate_font_size_css(eval.style.font_size);
    let ring_class = if interactive && selected {
        "outline-solid outline-2 outline-bronze-hi outline-offset-1"
    } else {
        ""
    };

    if !shown {
        if !interactive {
            return rsx! {
                div {
                    class: "inline-flex max-w-full items-center gap-1.5 rounded-xs border border-dashed border-line-strong bg-raised/60 px-2.5 py-1 text-xs text-faint opacity-75",
                    title: "Hidden by filter",
                    span { class: "truncate line-through", "{display}" }
                }
            };
        }
        return rsx! {
            button {
                r#type: "button",
                role: "option",
                aria_selected: selected.to_string(),
                class: "inline-flex max-w-full cursor-pointer items-center gap-1.5 rounded-xs border border-dashed border-line-strong bg-raised/60 px-2.5 py-1 text-xs text-faint opacity-75 transition-opacity duration-fast hover:opacity-100 focus-visible:outline-2 focus-visible:outline-bronze-hi {ring_class}",
                title: "Hidden by filter",
                onclick: move |_| onclick.call(()),
                span { class: "truncate line-through", "{display}" }
            }
        };
    }

    let plate_inner = rsx! {
        if let Some((size, color, shape)) = eval.style.minimap {
            MinimapIconGlyph { size, color, shape }
        }
        span { class: "truncate", "{display}" }
        if let Some((beam_color, temp)) = eval.style.beam {
            {
                let hex = beam_color_hex(beam_color);
                let beam_title = if temp {
                    format!("{} beam (temporary)", beam_color.keyword())
                } else {
                    format!("{} beam (permanent)", beam_color.keyword())
                };
                rsx! {
                    span {
                        class: if temp {
                            "inline-block h-3 w-1 shrink-0 rounded-xs opacity-65"
                        } else {
                            "inline-block h-3.5 w-1 shrink-0 rounded-xs"
                        },
                        style: "background-color: {hex};",
                        title: "{beam_title}",
                    }
                }
            }
        }
        if let Some((sound_id, volume)) = eval.style.sound {
            span {
                class: "nums shrink-0 rounded-xs px-1 text-[11px] leading-tight font-medium uppercase opacity-85",
                style: "border: 1px solid currentColor;",
                title: "Alert sound {sound_id} (vol {volume})",
                "S{sound_id}"
            }
        }
    };

    if !interactive {
        return rsx! {
            div {
                class: "inline-flex max-w-full items-center gap-1.5 px-2.5 py-1 font-display tracking-[0.04em]",
                style: "background-color: {bg}; color: {text_hex}; border: {border_css}; font-size: {font_px}; line-height: 1.25;",
                {plate_inner}
            }
        };
    }

    rsx! {
        button {
            r#type: "button",
            role: "option",
            aria_selected: selected.to_string(),
            class: "inline-flex max-w-full cursor-pointer items-center gap-1.5 px-2.5 py-1 font-display tracking-[0.04em] transition-opacity duration-fast hover:opacity-95 focus-visible:outline-2 focus-visible:outline-bronze-hi {ring_class}",
            style: "background-color: {bg}; color: {text_hex}; border: {border_css}; font-size: {font_px}; line-height: 1.25;",
            onclick: move |_| onclick.call(()),
            {plate_inner}
        }
    }
}

#[component]
fn MatchedRuleDock(drop: SimulatedDrop, eval: DropEvaluation) -> Element {
    let shown = eval.is_shown();
    let rule_summary = match (eval.matched_rule_number(), eval.matched_comment.as_deref()) {
        (Some(num), Some(comment)) => format!("Rule #{num} · {comment}"),
        (Some(num), None) => format!("Rule #{num}"),
        (None, _) => "Default shown (no rule matched)".to_owned(),
    };
    let beam_label = eval.style.beam.map_or_else(
        || "None".to_owned(),
        |(color, temp)| {
            if temp {
                format!("{} · Temp", color.keyword())
            } else {
                format!("{} · Perm", color.keyword())
            }
        },
    );
    let minimap_label = eval.style.minimap.map_or_else(
        || "None".to_owned(),
        |(size, color, shape)| format!("{} {} {}", size.label(), color.keyword(), shape.keyword()),
    );
    let sound_label = eval.style.sound.map_or_else(
        || {
            if eval.style.drop_sound_disabled {
                "Muted".to_owned()
            } else {
                "Default".to_owned()
            }
        },
        |(id, vol)| format!("Sound {id} · {vol}"),
    );

    rsx! {
        div { class: "flex flex-col gap-2.5 border-t border-line bg-elevated/60 px-4 py-3",
            div { class: "flex items-start justify-between gap-2",
                div { class: "flex min-w-0 items-center gap-2",
                    if shown {
                        span { class: "inline-flex shrink-0 items-center gap-1 rounded-xs border border-profit-edge bg-profit-tint px-1.5 py-0.5 text-[11px] font-medium uppercase tracking-[0.05em] text-profit",
                            Glyph { kind: GlyphKind::Check, size: 11 }
                            span { "Show" }
                        }
                    } else {
                        span { class: "inline-flex shrink-0 items-center gap-1 rounded-xs border border-line-strong bg-sunken px-1.5 py-0.5 text-[11px] font-medium uppercase tracking-[0.05em] text-muted",
                            Glyph { kind: GlyphKind::Close, size: 11 }
                            span { "Hide" }
                        }
                    }
                    span {
                        class: "min-w-0 truncate text-xs font-medium text-value",
                        title: "{rule_summary}",
                        "{rule_summary}"
                    }
                }
            }

            div { class: "grid grid-cols-2 gap-x-4 gap-y-1.5 text-xs",
                div { class: "flex items-center justify-between gap-2",
                    span { class: "text-muted", "Font" }
                    span { class: "nums text-body", "{eval.style.font_size}px" }
                }
                div { class: "flex items-center justify-between gap-2",
                    span { class: "text-muted", "Sound" }
                    span { class: "nums truncate text-body", "{sound_label}" }
                }
                div { class: "flex items-center justify-between gap-2",
                    span { class: "text-muted", "Beam" }
                    span { class: "truncate text-body", "{beam_label}" }
                }
                div { class: "flex items-center justify-between gap-2",
                    span { class: "text-muted", "Minimap" }
                    span { class: "truncate text-body", title: "{minimap_label}", "{minimap_label}" }
                }
            }

            div { class: "flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-hairline-row pt-2 text-xs text-faint",
                span { "{drop.base_type}" }
                span { "{drop.class}" }
                span { "{drop.rarity.keyword()}" }
                span { class: "nums", "iLvl {drop.item_level}" }
                if drop.stack_size > 1 {
                    span { class: "nums", "Stack {drop.stack_size}" }
                }
            }
        }
    }
}

#[component]
fn MinimapIconGlyph(size: MinimapSize, color: BeamColor, shape: MinimapShape) -> Element {
    let hex = beam_color_hex(color);
    let px = match size {
        MinimapSize::Large => 13,
        MinimapSize::Medium => 11,
        MinimapSize::Small => 9,
    };
    let title = format!("{} {} {}", size.label(), color.keyword(), shape.keyword());

    rsx! {
        svg {
            width: "{px}",
            height: "{px}",
            view_box: "0 0 16 16",
            fill: "{hex}",
            class: "shrink-0",
            "aria-hidden": "true",
            title { "{title}" }
            match shape {
                MinimapShape::Circle => rsx! { circle { cx: "8", cy: "8", r: "6" } },
                MinimapShape::Square => rsx! { rect { x: "2.5", y: "2.5", width: "11", height: "11", rx: "1" } },
                MinimapShape::Diamond => rsx! { polygon { points: "8,1 15,8 8,15 1,8" } },
                MinimapShape::Triangle => rsx! { polygon { points: "8,2 15,14 1,14" } },
                MinimapShape::Star => rsx! { polygon { points: "8,1 10.2,5.6 15.2,6.2 11.5,9.7 12.5,14.8 8,12.2 3.5,14.8 4.5,9.7 0.8,6.2 5.8,5.6" } },
                MinimapShape::Hexagon => rsx! { polygon { points: "8,1 14,4.5 14,11.5 8,15 2,11.5 2,4.5" } },
                MinimapShape::Cross => rsx! { polygon { points: "6,2 10,2 10,6 14,6 14,10 10,10 10,14 6,14 6,10 2,10 2,6 6,6" } },
                MinimapShape::Pentagon => rsx! { polygon { points: "8,1 15,6 12.4,14.5 3.6,14.5 1,6" } },
                MinimapShape::Kite => rsx! { polygon { points: "8,1 13.5,6.5 8,15 2.5,6.5" } },
                MinimapShape::Raindrop => rsx! { path { d: "M8 1.5C8 1.5 13 7 13 10.2A5 5 0 0 1 3 10.2C3 7 8 1.5 8 1.5Z" } },
                MinimapShape::Moon => rsx! { path { d: "M11.8 11.8A5.5 5.5 0 0 1 6.2 2.2A6 6 0 1 0 13.8 9.8A5.4 5.4 0 0 1 11.8 11.8Z" } },
                MinimapShape::UpsideDownHouse => rsx! { polygon { points: "2,2 14,2 14,9.5 8,15 2,9.5" } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::filter_profile::FilterStrictness;

    use super::*;

    #[test]
    fn plate_font_size_scales_across_tier_sizes() {
        assert_eq!(plate_font_size_css(45), "0.9375rem");
        assert_eq!(plate_font_size_css(42), "0.875rem");
        assert_eq!(plate_font_size_css(38), "0.8125rem");
        assert_eq!(plate_font_size_css(32), "0.75rem");
    }

    #[test]
    fn fallback_empty_board_compiles_for_both_games() {
        for game in [Game::Poe1, Game::Poe2] {
            let board = fallback_empty_board(game);
            assert!(!board.is_fresh);
            let profile = FilterProfile::for_preset(game, FilterStrictness::Standard);
            let doc = build_filter_document(&board, &profile).expect("offline board compiles");
            assert!(doc.blocks.len() >= 10);
        }
    }

    #[test]
    fn parse_area_level_clamps_to_valid_range() {
        assert_eq!(parse_area_level("82", 80), 82);
        assert_eq!(parse_area_level("0", 80), 1);
        assert_eq!(parse_area_level("150", 80), 100);
        assert_eq!(parse_area_level("bad", 80), 80);
    }

    #[test]
    fn compiled_doc_cache_reuses_same_arc_and_invalidates_on_board_or_profile_change() {
        let mut slot = None;
        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let board_a = Arc::new(fallback_empty_board(Game::Poe2));
        let board_b = Arc::new(fallback_empty_board(Game::Poe2));

        let doc1 = CompiledDocCache::resolve(&mut slot, Game::Poe2, &profile, Some(&board_a));
        let doc2 = CompiledDocCache::resolve(&mut slot, Game::Poe2, &profile, Some(&board_a));
        assert!(Arc::ptr_eq(&doc1, &doc2));

        // Swapping to a distinct Arc allocation invalidates cache cleanly.
        let doc3 = CompiledDocCache::resolve(&mut slot, Game::Poe2, &profile, Some(&board_b));
        assert!(!Arc::ptr_eq(&doc1, &doc3));

        // Profile mutation also invalidates cache.
        let strict = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        let doc4 = CompiledDocCache::resolve(&mut slot, Game::Poe2, &strict, Some(&board_b));
        assert!(!Arc::ptr_eq(&doc3, &doc4));
    }

    #[test]
    fn test_item_state_gates_class_fields_resets_on_pick_and_clears_metadata_on_edit() {
        let mut st = TestItemState::new(72);
        assert_eq!(st.ilvl, 72);

        // Configure a 6-link corrupted PoE 1 armour.
        st.set_manual_class("Body Armours".to_owned());
        st.sockets = 6;
        st.links = 6;
        st.corrupted = true;
        st.synthesised = true;
        let armour_drop = st.to_simulated_drop(Game::Poe1, 83);
        assert_eq!(armour_drop.sockets, 6);
        assert_eq!(armour_drop.linked_sockets, 6);
        assert!(armour_drop.synthesised);

        // Switching class to Stackable Currency must not leak sockets/links/synthesised.
        st.set_manual_class("Stackable Currency".to_owned());
        let currency_drop = st.to_simulated_drop(Game::Poe1, 83);
        assert_eq!(currency_drop.sockets, 0);
        assert_eq!(currency_drop.linked_sockets, 0);
        assert!(!currency_drop.synthesised);

        // Picking a board drop populates cluster/catalog metadata and resets prior flags.
        let mut picked = SimulatedDrop::new(Game::Poe1, "Large Cluster Jewel", "Jewels")
            .with_rarity(Rarity::Rare)
            .with_item_level(84)
            .with_dimensions(1, 1);
        picked.any_enchantment = true;
        picked.enchantment_passive_num = 8;
        picked.enchantment_passive_node = Some("Bow Damage".to_owned());
        picked.influences = vec!["Shaper".to_owned()];
        st.apply_board_drop(picked, Game::Poe1);
        assert!(!st.corrupted);
        assert_eq!(st.sockets, 0);
        let picked_out = st.to_simulated_drop(Game::Poe1, 83);
        assert!(picked_out.any_enchantment);
        assert_eq!(picked_out.enchantment_passive_num, 8);
        assert_eq!(picked_out.influences, vec!["Shaper"]);

        // Manual base edit clears hidden pick-only metadata.
        st.set_manual_base("Crimson Jewel".to_owned());
        let edited_out = st.to_simulated_drop(Game::Poe1, 83);
        assert!(!edited_out.any_enchantment);
        assert_eq!(edited_out.enchantment_passive_num, 0);
        assert_eq!(edited_out.influences, Vec::<String>::new());

        // PoE 2 Waystone tier clamps to 16.
        st.set_manual_class("Waystones".to_owned());
        st.tier = 17;
        let ws = st.to_simulated_drop(Game::Poe2, 80);
        assert_eq!(ws.waystone_tier, 16);
    }

    #[test]
    fn resolve_selected_sample_stays_within_visible_slice() {
        let board = fallback_empty_board(Game::Poe2);
        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let doc = build_filter_document(&board, &profile).expect("compile");
        let drops = sample_drops(Game::Poe2, 80);
        let visible: Vec<(usize, SimulatedDrop, DropEvaluation)> = drops
            .into_iter()
            .enumerate()
            .skip(2)
            .take(2)
            .map(|(i, d)| {
                let eval = evaluate_drop(&doc, &d);
                (i, d, eval)
            })
            .collect();

        // When selected index 0 is filtered out, falls back to first visible item (idx 2).
        let picked = resolve_selected_sample(&visible, 0).expect("fallback to first visible");
        assert_eq!(picked.0, 2);

        // When visible slice is empty, returns None instead of an invisible item.
        assert!(resolve_selected_sample(&[], 0).is_none());
    }

    #[test]
    fn class_options_includes_current_class_when_absent_from_live_map() {
        let mut live = BTreeMap::new();
        live.insert("Map".to_owned(), "Waystones".to_owned());
        let opts = class_options_with_current(Game::Poe2, &live, "Omen");
        assert_eq!(opts, vec!["Omen".to_owned(), "Waystones".to_owned()]);
    }
}

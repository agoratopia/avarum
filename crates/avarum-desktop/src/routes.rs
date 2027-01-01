//! Desktop view routing, sidebar tool registry, and cross-tool navigation targets.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use avarum_core::Game;
use avarum_core::poe2_corruption::UniqueCorruptionPool;
use avarum_core::regex_builder::{
    PresetMatchMode, RelicBasePreset, RelicExcludePreset, RelicModPreset, TabletExcludePreset,
    TabletModPreset, TabletTypePreset,
};

use crate::orders::OrderFocusTarget;

/// Navigation section grouping tools in the left sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolCategory {
    /// Daily in-game play companions (pinned open at the top of the sidebar).
    Play,
    /// Crafting, conversion, gem, link, beast, and card EV boards.
    Crafting,
    /// Currency Exchange & market analytics boards.
    Market,
    /// Pure offline calculators requiring no server round-trip.
    Tools,
}

impl ToolCategory {
    /// Categories collapsed by default on fresh installs (`Crafting` and `Market`).
    pub const DEFAULT_COLLAPSED: [Self; 2] = [Self::Crafting, Self::Market];

    /// Human-readable small-caps section heading.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Crafting => "Crafting",
            Self::Market => "Market",
            Self::Tools => "Tools",
        }
    }

    /// Stable lowercase identifier persisted in `AppConfig::collapsed_categories`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Crafting => "crafting",
            Self::Market => "market",
            Self::Tools => "tools",
        }
    }

    /// Returns `true` when this section can be folded in the desktop sidebar.
    pub const fn is_collapsible(self) -> bool {
        !matches!(self, Self::Play)
    }

    /// Returns `true` when this section renders as a compact category flyout
    /// trigger in the collapsed `56px` desktop rail.
    pub const fn is_rail_flyout(self) -> bool {
        self.is_collapsible()
    }
}

/// Active desktop view identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolId {
    /// Unified `Invest` capital-deployment board (`Faustus`, `Buy Now`, `Instant`, `Positions`).
    Invest,
    /// Unified `Best Crafts` board across all modular `StepProvider`s.
    BestCrafts,
    /// Hybrid instant + live GGG Trade price checker workbench & session ledger.
    PriceCheck,
    /// Zero-OAuth map & waystone farming session tracker (`Client.txt` + loadout + Div/hr).
    Sessions,
    /// Realized flip & session P&L ledger (`Client.txt` whispers + 1-click trade log).
    Ledger,
    /// Watchlist alert rules and live SSE trigger manager.
    Watchlist,
    /// Standalone economy-driven PoE 1 & PoE 2 loot filter builder & disk sync.
    Filter,
    /// 24-hour Currency Exchange rate board & history charts.
    Exchange,
    /// Single-market and cross-quote maker spreads.
    Spreads,
    /// Multi-leg instant Currency Exchange arbitrage loops.
    Loops,
    /// Faustus best-execution conversion path router.
    Router,
    /// Daily (hour-of-day) and weekly (day-of-week) seasonal swings.
    Swings,
    /// Demand-squeeze and supply-dump shock radar.
    Shocks,
    /// PoE 1 Conversions & Harvest crafting board.
    Conversions,
    /// PoE 2 Reforging Bench & stack assembly board.
    Reforge,
    /// PoE 2 Expedition Remnant / Runeshape recipes board.
    Remnants,
    /// PoE 2 Verisium Anvil Runeforging / Runemastered unique upgrades board.
    Runeforging,
    /// Boss & Encounter EV board (PoE 1 & PoE 2 Boss EV, Sekhemas Unique Relics & Trial of Chaos).
    Encounters,
    /// PoE 1 Gems EV boards (Vaal, Doryani, Quality, Levelling, Font, Brambleback).
    Gems,
    /// PoE 1 Unique 6-Link Bench vs. Bestiary board.
    Links,
    /// PoE 1 Bestiary priced beasts board.
    Beasts,
    /// PoE 1 Divination Card single turn-in and chained flip board.
    Cards,
    /// Break-even hit-rate gamble board (PoE 2 Orb of Chance & PoE 1 Tainted Mythic Orb).
    Gambles,
    /// Pure local Siveran Vorici Chromatic Orb calculator.
    Chromatics,
    /// Pure local Corrupted 6-Link Tainted Fusing Markov optimizer.
    CorruptedLinks,
    /// Combined PoE 2 Skill Gem & Unique Corruption EV calculator.
    Poe2Corruption,
    /// Price-aware stash, Menagerie, and Map/Waystone search regex builder.
    RegexBuilder,
    /// Trade session, overlays, notifications, and live connection diagnostics.
    Settings,
}

impl ToolId {
    /// All tools in sidebar display order (`Settings` is pinned to the sidebar footer).
    pub const ALL: [Self; 28] = [
        Self::Invest,
        Self::PriceCheck,
        Self::Sessions,
        Self::Ledger,
        Self::Watchlist,
        Self::BestCrafts,
        Self::Conversions,
        Self::Reforge,
        Self::Remnants,
        Self::Runeforging,
        Self::Encounters,
        Self::Gems,
        Self::Links,
        Self::CorruptedLinks,
        Self::Beasts,
        Self::Cards,
        Self::Gambles,
        Self::Poe2Corruption,
        Self::Exchange,
        Self::Spreads,
        Self::Loops,
        Self::Router,
        Self::Swings,
        Self::Shocks,
        Self::Filter,
        Self::Chromatics,
        Self::RegexBuilder,
        Self::Settings,
    ];

    /// Display label shown in the sidebar and page heading.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Invest => "Invest",
            Self::BestCrafts => "Best Crafts",
            Self::PriceCheck => "Price Check",
            Self::Sessions => "Sessions",
            Self::Ledger => "Ledger",
            Self::Watchlist => "Watchlist",
            Self::Filter => "Filter",
            Self::Exchange => "Exchange",
            Self::Spreads => "Spreads",
            Self::Loops => "Loops",
            Self::Router => "Router",
            Self::Swings => "Swings",
            Self::Shocks => "Shocks",
            Self::Conversions => "Conversions",
            Self::Reforge => "Reforge",
            Self::Remnants => "Remnants",
            Self::Runeforging => "Runeforging",
            Self::Encounters => "Encounters",
            Self::Gems => "Gems",
            Self::Links => "6-Links",
            Self::Beasts => "Beasts",
            Self::Cards => "Cards",
            Self::Gambles => "Chancing",
            Self::Chromatics => "Chromatics",
            Self::CorruptedLinks => "Corrupted 6L",
            Self::Poe2Corruption => "Corruption",
            Self::RegexBuilder => "Regex",
            Self::Settings => "Settings",
        }
    }

    /// Game-aware display label shown in the sidebar, quick switcher, and headings.
    pub const fn label_for(self, game: Game) -> &'static str {
        match (self, game) {
            (Self::Gambles, Game::Poe1) => "Mythic",
            (Self::Gambles, Game::Poe2) => "Chancing",
            _ => self.label(),
        }
    }

    /// Short stable identifier used for scroll/view-memory keys.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Invest => "invest",
            Self::BestCrafts => "best-crafts",
            Self::PriceCheck => "price-check",
            Self::Sessions => "sessions",
            Self::Ledger => "ledger",
            Self::Watchlist => "watchlist",
            Self::Filter => "filter",
            Self::Exchange => "exchange",
            Self::Spreads => "spreads",
            Self::Loops => "loops",
            Self::Router => "router",
            Self::Swings => "swings",
            Self::Shocks => "shocks",
            Self::Conversions => "conversions",
            Self::Reforge => "reforge",
            Self::Remnants => "remnants",
            Self::Runeforging => "runeforging",
            Self::Encounters => "encounters",
            Self::Gems => "gems",
            Self::Links => "links",
            Self::Beasts => "beasts",
            Self::Cards => "cards",
            Self::Gambles => "gambles",
            Self::Chromatics => "chromatics",
            Self::CorruptedLinks => "corrupted-links",
            Self::Poe2Corruption => "corruption",
            Self::RegexBuilder => "regex",
            Self::Settings => "settings",
        }
    }

    /// Sidebar domain section for this view, or `None` for footer utilities (`Settings`).
    pub const fn category(self) -> Option<ToolCategory> {
        match self {
            Self::Invest | Self::PriceCheck | Self::Sessions | Self::Ledger | Self::Watchlist => {
                Some(ToolCategory::Play)
            }
            Self::BestCrafts
            | Self::Conversions
            | Self::Reforge
            | Self::Remnants
            | Self::Runeforging
            | Self::Encounters
            | Self::Gems
            | Self::Links
            | Self::CorruptedLinks
            | Self::Beasts
            | Self::Cards
            | Self::Gambles
            | Self::Poe2Corruption => Some(ToolCategory::Crafting),
            Self::Exchange
            | Self::Spreads
            | Self::Loops
            | Self::Router
            | Self::Swings
            | Self::Shocks => Some(ToolCategory::Market),
            Self::Filter | Self::Chromatics | Self::RegexBuilder => Some(ToolCategory::Tools),
            Self::Settings => None,
        }
    }

    /// Returns `true` if this tool is available for `game`.
    pub const fn available_for(self, game: Game) -> bool {
        !matches!(
            (self, game),
            (
                Self::Conversions
                    | Self::Gems
                    | Self::Links
                    | Self::Beasts
                    | Self::Cards
                    | Self::Chromatics
                    | Self::CorruptedLinks,
                Game::Poe2,
            ) | (
                Self::Reforge | Self::Remnants | Self::Runeforging | Self::Poe2Corruption,
                Game::Poe1,
            )
        )
    }

    /// Returns the collapsed-rail flyout category containing `self` when `self`
    /// is available for `game`, or `None` for pinned `Play` tools and footer
    /// utilities (`Settings`).
    pub const fn active_flyout_category(self, game: Game) -> Option<ToolCategory> {
        if !self.available_for(game) {
            return None;
        }
        match self.category() {
            Some(cat) if cat.is_rail_flyout() => Some(cat),
            _ => None,
        }
    }

    /// Returns the closest equivalent tool when switching to `game`.
    pub const fn fallback_for(self, game: Game) -> Self {
        if self.available_for(game) {
            return self;
        }
        match (self, game) {
            (Self::Conversions, Game::Poe2) => Self::Reforge,
            (Self::Reforge, Game::Poe1) => Self::Conversions,
            (Self::Links, Game::Poe2) => Self::Runeforging,
            (Self::Runeforging, Game::Poe1) => Self::Links,
            _ => Self::BestCrafts,
        }
    }
}

/// Cross-tool navigation request (for example jumping from Spreads or Cards to a market's Exchange chart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketNavTarget {
    /// Destination tool view.
    pub tool: ToolId,
    /// Optional exchange market ID (`cx_markets.id`) to pre-open on arrival.
    pub market_id: Option<i64>,
}

/// Prefill handoff payload when jumping from Price Check (overlay or Workbench)
/// into the PoE 2 Corruption calculator's Uniques tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Poe2CorruptionPrefill {
    /// Unique item display name shown as a dismissible context badge.
    pub item_name: String,
    /// Inferred corruption pool (`FourWay` or `ThreeWayJewellery`).
    pub pool: UniqueCorruptionPool,
    /// Effective uncorrupted unique price in `base_unit`.
    pub base_price: f64,
    /// Optional currency display unit (`"ex"`, `"c"`).
    pub base_unit: Option<String>,
}

/// Maximum navigation entries retained in the Back / Forward history stack.
const MAX_NAV_HISTORY: usize = 50;

/// Active sub-view tab recorded inside [`NavEntry`] for Back / Forward restoration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavSubTab {
    /// Active tab within `SettingsView`.
    Settings(SettingsTab),
    /// Active capital-deployment tab within `InvestView`.
    Invest(InvestTab),
}

/// One navigation destination recorded for Back / Forward traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavEntry {
    /// Active game this navigation target belongs to.
    pub game: Game,
    /// Active desktop tool view.
    pub tool: ToolId,
    /// Optional sub-tab within `Settings` or `Invest`.
    pub sub_tab: Option<NavSubTab>,
    /// Optional exchange market ID focused on arrival.
    pub focus_market_id: Option<i64>,
    /// Optional Price Check ledger entry ID focused on arrival.
    pub focus_price_entry_id: Option<u64>,
    /// Optional held position ID focused inside `Invest -> Positions`.
    pub focus_position_id: Option<u64>,
    /// Optional Faustus order focus target inside `Invest -> Orders`.
    pub focus_order_target: Option<OrderFocusTarget>,
}

/// Returns `true` when `search` is non-empty and matches neither `item` nor
/// `pricing` (when provided), indicating a saved search filter would hide a
/// cross-linked market row.
pub fn search_hides_market(search: &str, item: &str, pricing: Option<&str>) -> bool {
    let needle = search.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    !item.to_ascii_lowercase().contains(&needle)
        && !pricing.is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
}

/// Bounded browser-style Back / Forward history stack for desktop navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavHistory {
    entries: Vec<NavEntry>,
    cursor: usize,
}

impl NavHistory {
    /// Creates a navigation stack seeded with the initial tool view.
    pub fn new(initial: NavEntry) -> Self {
        Self {
            entries: vec![initial],
            cursor: 0,
        }
    }

    /// Returns the currently active history entry.
    pub fn current(&self) -> Option<NavEntry> {
        self.entries.get(self.cursor).copied()
    }

    /// Pushes `entry`, deduplicating consecutive identical entries, truncating
    /// any forward branch, and capping total depth to [`MAX_NAV_HISTORY`].
    pub fn push(&mut self, entry: NavEntry) {
        if self.current() == Some(entry) {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(entry);
        if self.entries.len() > MAX_NAV_HISTORY {
            let overflow = self.entries.len() - MAX_NAV_HISTORY;
            self.entries.drain(0..overflow);
        }
        self.cursor = self.entries.len().saturating_sub(1);
    }

    /// Returns `true` when at least one earlier entry is available for `game`.
    pub fn can_back_for(&self, game: Game) -> bool {
        self.prev_index_for(game).is_some()
    }

    /// Returns `true` when at least one forward entry is available for `game`.
    pub fn can_forward_for(&self, game: Game) -> bool {
        self.next_index_for(game).is_some()
    }

    /// Moves backward to the nearest entry available for `game`.
    pub fn back_for(&mut self, game: Game) -> Option<NavEntry> {
        let idx = self.prev_index_for(game)?;
        self.cursor = idx;
        self.entries.get(idx).copied()
    }

    /// Moves forward to the nearest entry available for `game`.
    pub fn forward_for(&mut self, game: Game) -> Option<NavEntry> {
        let idx = self.next_index_for(game)?;
        self.cursor = idx;
        self.entries.get(idx).copied()
    }

    fn prev_index_for(&self, game: Game) -> Option<usize> {
        let cur = self.current();
        (0..self.cursor).rev().find(|&i| {
            self.entries[i].game == game
                && self.entries[i].tool.available_for(game)
                && Some(self.entries[i]) != cur
        })
    }

    fn next_index_for(&self, game: Game) -> Option<usize> {
        let cur = self.current();
        ((self.cursor + 1)..self.entries.len()).find(|&i| {
            self.entries[i].game == game
                && self.entries[i].tool.available_for(game)
                && Some(self.entries[i]) != cur
        })
    }
}

/// Returns `true` when `next_scope` represents a real change from a previously
/// loaded non-empty `prev_scope`, so remounting a board on the same scope never
/// wipes restored selections or scroll position.
pub fn should_reset_on_scope_change(prev_scope: &str, next_scope: &str) -> bool {
    !prev_scope.is_empty() && prev_scope != next_scope
}

/// Interactive board state preserved across tool switches so returning to a
/// view restores search text, active tab/mode, sort order, filters, and open row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedViewState {
    /// Last loaded data scope key (e.g. `game:league:...`) for same-scope remount detection.
    pub scope_key: Option<String>,
    /// Active search input text.
    pub search: String,
    /// Primary tab or mode index (tool-specific).
    pub mode: Option<u8>,
    /// Secondary sub-tab or filter index (tool-specific).
    pub sub_mode: Option<u8>,
    /// Active sort order index (tool-specific).
    pub sort: Option<u8>,
    /// Optional numeric selector (e.g. group index, max depth, max legs).
    pub option_num: Option<usize>,
    /// Optional boolean filter (e.g. `include_thin`).
    pub flag: Option<bool>,
    /// First multi-select filter list (e.g. venue tokens).
    pub tags_a: Vec<String>,
    /// Second multi-select filter list (e.g. provider tokens).
    pub tags_b: Vec<String>,
    /// Open detail row identifier.
    pub selected: Option<String>,
}

/// Preserved calculator inputs for `ChromaticsView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedChromaticsState {
    /// STR requirement text.
    pub str_input: String,
    /// DEX requirement text.
    pub dex_input: String,
    /// INT requirement text.
    pub int_input: String,
    /// Item level text.
    pub ilvl_input: String,
    /// Quality percentage text.
    pub qual_input: String,
    /// Selected socket count (`1..=6`).
    pub sockets: u8,
    /// Stored wanted red socket count (including any set-aside sockets).
    pub want_red: u8,
    /// Stored wanted green socket count (including any set-aside sockets).
    pub want_green: u8,
    /// Stored wanted blue socket count (including any set-aside sockets).
    pub want_blue: u8,
    /// Open method identifier (`Debug`/discriminant key), if any.
    pub selected_method: Option<String>,
}

/// Preserved calculator inputs for `CorruptedLinksView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedCorruptedState {
    /// Tainted Fusing Chaos price text.
    pub tainted_input: String,
    /// Orb of Fusing Chaos price text.
    pub fusing_input: String,
    /// Vaal Orb Chaos price text.
    pub vaal_input: String,
    /// Whether prices came from the live `6-Links` board.
    pub from_live_board: bool,
    /// Open starting link state identifier, if any.
    pub selected_start: Option<String>,
    /// Last `prefill_seq` already applied so returning via Back never overwrites user edits.
    pub applied_prefill_seq: u64,
}

/// Provenance of the currency price inputs in `Poe2CorruptionView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CurrencyPriceSource {
    /// Built-in defaults awaiting a live league index fetch.
    #[default]
    Default,
    /// Unmodified live prices loaded from `PriceIndexResponse`.
    LiveLeague,
    /// Manually edited by the user (or explicitly reset to defaults).
    UserEdited,
}

/// Preserved calculator inputs for `Poe2CorruptionView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPoe2CorruptionState {
    /// Active top-level tab (`0` = Skill Gems, `1` = Uniques).
    pub tab: u8,
    /// Active Skill Gems sub-mode (`0` = 5-Socket, `1` = Level 21).
    pub gem_mode: u8,
    /// Whether `20%` quality (`4x Gemcutter's Prism`) is enabled in 5-Socket mode.
    pub gem_5s_quality: bool,
    /// Whether `20%` quality (`4x Gemcutter's Prism`) is enabled in Level 21 mode.
    pub gem_21_quality: bool,
    /// Editable base skill gem acquisition cost text.
    pub base_gem_input: String,
    /// Greater Jeweller's Orb price text.
    pub greater_input: String,
    /// Perfect Jeweller's Orb price text.
    pub perfect_input: String,
    /// Vaal Orb price text.
    pub vaal_input: String,
    /// Omen of Corruption price text.
    pub omen_input: String,
    /// Gemcutter's Prism price text.
    pub prism_input: String,
    /// Uncut Skill Gem (Level 20) price text.
    pub uncut_20_input: String,
    /// Explicit miss salvage value text for Skill Gems.
    pub gem_salvage_input: String,
    /// Active Unique corruption pool (`0` = `FourWay`, `1` = `ThreeWayJewellery`).
    pub unique_pool: u8,
    /// Selected Unique target outcome count (`1..=3` or `1..=2`).
    pub unique_targets: u8,
    /// Base unique item price text.
    pub unique_base_input: String,
    /// Explicit miss salvage value text for Uniques.
    pub unique_salvage_input: String,
    /// Optional expected hit sale price text for Uniques.
    pub unique_sale_input: String,
    /// Optional prefilled unique item name from Price Check.
    pub unique_item_name: Option<String>,
    /// Active currency display unit (e.g. `"ex"`).
    pub base_unit: String,
    /// Provenance of the active currency inputs (defaults, live league, or user-edited).
    pub currency_source: CurrencyPriceSource,
    /// League name for which live index prices were loaded.
    pub live_league: Option<String>,
    /// Open detail row identifier, if any.
    pub selected_row: Option<String>,
    /// Last `prefill_seq` already applied so returning via Back never overwrites user edits.
    pub applied_prefill_seq: u64,
}

/// Preserved PoE 2 Precursor Tablet rolling regex inputs across view switches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedTabletRegexState {
    /// Minimum uses remaining text.
    pub min_uses: String,
    /// Minimum Item Quantity text.
    pub min_quantity: String,
    /// Minimum Item Rarity text.
    pub min_rarity: String,
    /// Minimum Rare Monsters text.
    pub min_rare_monsters: String,
    /// Minimum Pack Size text.
    pub min_pack_size: String,
    /// Minimum Magic Monsters text.
    pub min_magic_monsters: String,
    /// Selected tablet base types.
    pub tablet_types: Vec<TabletTypePreset>,
    /// Selected positive modifier presets.
    pub positive_presets: Vec<TabletModPreset>,
    /// Positive preset match mode (`All` or `Any`).
    pub match_mode: PresetMatchMode,
    /// Selected negative exclusion presets.
    pub exclude_presets: Vec<TabletExcludePreset>,
    /// Comma-separated custom negative exclusions.
    pub custom_excludes: String,
}

/// Preserved PoE 2 Sekhema Relic rolling regex inputs across view switches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedRelicRegexState {
    /// Minimum Honour Resistance text.
    pub min_honour_res: String,
    /// Minimum Maximum Honour text.
    pub min_max_honour: String,
    /// Minimum Boss Damage text.
    pub min_boss_damage: String,
    /// Minimum Relic Quantity text.
    pub min_relic_quantity: String,
    /// Minimum Merchant Choices text.
    pub min_merchant_choices: String,
    /// Minimum Movement Speed text.
    pub min_movement_speed: String,
    /// Selected relic base shapes.
    pub relic_bases: Vec<RelicBasePreset>,
    /// Selected positive modifier presets.
    pub positive_presets: Vec<RelicModPreset>,
    /// Positive preset match mode (`All` or `Any`).
    pub match_mode: PresetMatchMode,
    /// Selected negative exclusion presets.
    pub exclude_presets: Vec<RelicExcludePreset>,
    /// Comma-separated custom negative exclusions.
    pub custom_excludes: String,
}

/// Preserved inputs for `RegexBuilderView` per game.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedRegexBuilderState {
    /// Mode index (`0` = Value, `1` = Map / Waystone Rolling, `2` = Tablets, `3` = Relics).
    pub mode: u8,
    /// Selected value-regex category slugs (e.g. `["uniques", "divination_cards"]`).
    pub selected_categories: Vec<String>,
    /// Whether initial default category selection has been seeded for this game.
    pub categories_initialized: bool,
    /// Minimum threshold numeric text.
    pub threshold_input: String,
    /// `true` once the user explicitly edits the threshold (prevents auto smart-default overwrite).
    pub threshold_user_edited: bool,
    /// Selected threshold unit index (`0` = Chaos, `1` = Divine, `2` = Exalted).
    pub unit_code: Option<u8>,
    /// Normalized item names pinned into Value mode regex overrides.
    pub pinned_names: Vec<String>,
    /// Normalized item names excluded from Value mode regex overrides.
    pub excluded_names: Vec<String>,
    /// Active zero-based chunk index in multi-chunk Value mode output.
    pub active_chunk: usize,
    /// Value mode item board filter (`0` = Included, `1` = Below Min, `2` = Overridden, `3` = All).
    pub value_filter: u8,
    /// Value mode item board search query.
    pub value_search: String,
    /// In-progress Map / Waystone custom danger-phrase chip draft text.
    pub custom_danger_input: String,
    /// Minimum Item Quantity text.
    pub min_quantity: String,
    /// Minimum Item Rarity text.
    pub min_rarity: String,
    /// Minimum Pack Size text.
    pub min_pack_size: String,
    /// Minimum More Scarabs text (PoE 1).
    pub min_scarabs: String,
    /// Minimum More Currency text (PoE 1).
    pub min_currency: String,
    /// Minimum Waystone Drop Chance text (PoE 2).
    pub min_waystone_drop: String,
    /// Preserved PoE 2 Precursor Tablet rolling state.
    pub tablet: SavedTabletRegexState,
    /// Preserved PoE 2 Sekhema Relic rolling state.
    pub relic: SavedRelicRegexState,
}

/// Preserved query inputs for `RouterView` per game (reset cleanly on league change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRouterState {
    /// Scope key (`"{game}:{league}"`) so switching leagues resets stale items cleanly.
    pub scope_key: Option<String>,
    /// Selected `from` (Have) item metadata path.
    pub from_path: String,
    /// Selected `to` (Want) item metadata path.
    pub to_path: String,
    /// Raw numeric amount input text.
    pub amount_input: String,
    /// Execution rate mode (`0 = Instant`, `1 = Maker`).
    pub mode: u8,
    /// Maximum legs (`1..=3`).
    pub max_legs: usize,
    /// Optional raw max gold fee cap text (`"50k"`, `"25,000"`, etc.).
    pub max_gold_input: String,
    /// Ranking objective (`0 = Output`, `1 = Gold`).
    pub sort: u8,
    /// Open detail route identifier, if any.
    pub selected_route_id: Option<String>,
}

/// Top-level capital-deployment horizon tab on `Invest`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InvestTab {
    /// Passive Faustus maker orders (Direct + Cross-quote spreads + Slot Allocator).
    #[default]
    Faustus,
    /// Actionable-right-now timed & directional holds (`Swing`, `Dump`, `Dip`, `FxLag`, `Trend`).
    BuyNow,
    /// Instant zero-hold-risk plays (`Loop` + deterministic Instant CX `Craft`).
    Instant,
    /// Active resting Faustus limit orders in slots `1..=10` with band-drift & shock monitoring.
    Orders,
    /// Held investment positions tracked from entry to exit with live MTM P&L.
    Positions,
}

impl InvestTab {
    /// All tabs in segmented-control display order.
    pub const ALL: [Self; 5] = [
        Self::Faustus,
        Self::BuyNow,
        Self::Instant,
        Self::Orders,
        Self::Positions,
    ];

    /// Stable slug used for quick-switcher IDs and ARIA controls.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Faustus => "faustus",
            Self::BuyNow => "buy-now",
            Self::Instant => "instant",
            Self::Orders => "orders",
            Self::Positions => "positions",
        }
    }

    /// Concise display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Faustus => "Faustus",
            Self::BuyNow => "Buy Now",
            Self::Instant => "Instant",
            Self::Orders => "Orders",
            Self::Positions => "Positions",
        }
    }

    /// Encodes this tab into the persisted `SavedViewState::mode` discriminant.
    pub const fn code(self) -> u8 {
        match self {
            Self::Faustus => 0,
            Self::BuyNow => 1,
            Self::Instant => 2,
            Self::Positions => 3,
            Self::Orders => 4,
        }
    }

    /// Decodes a persisted `SavedViewState::mode` discriminant back to an [`InvestTab`].
    pub const fn from_code(code: Option<u8>) -> Self {
        match code {
            Some(1) => Self::BuyNow,
            Some(2) => Self::Instant,
            Some(3) => Self::Positions,
            Some(4) => Self::Orders,
            _ => Self::Faustus,
        }
    }
}

/// Top-level navigation tabs for `SettingsView`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsTab {
    /// `POESESSID`, window tray behavior, and live connection diagnostics.
    #[default]
    Connection,
    /// Price Checker and PoE 2 Remnant OCR overlays, global hotkeys, and previews.
    Overlays,
    /// Map & Waystone danger-modifier presets, custom phrases, and exclusion regex export.
    DangerMods,
    /// In-game HUD policy, visual anchor map, sound cues, per-category routing, and previews.
    Notifications,
    /// Application version, GGG disclaimer, GPL-3.0 license, font OFL notices, and MPL-2.0 links.
    About,
}

impl SettingsTab {
    /// All settings tabs in horizontal display order.
    pub const ALL: [Self; 5] = [
        Self::Connection,
        Self::Overlays,
        Self::DangerMods,
        Self::Notifications,
        Self::About,
    ];

    /// Stable slug used for ARIA IDs and keyed tab settle animations.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Overlays => "overlays",
            Self::DangerMods => "danger-mods",
            Self::Notifications => "notifications",
            Self::About => "about",
        }
    }

    /// Concise tab label rendered in the horizontal tab strip.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connection => "Connection",
            Self::Overlays => "Overlays & Keys",
            Self::DangerMods => "Danger Mods",
            Self::Notifications => "Notifications",
            Self::About => "About & Licenses",
        }
    }

    /// Previous tab in wrap-around keyboard navigation order.
    pub const fn prev(self) -> Self {
        match self {
            Self::Connection => Self::About,
            Self::Overlays => Self::Connection,
            Self::DangerMods => Self::Overlays,
            Self::Notifications => Self::DangerMods,
            Self::About => Self::Notifications,
        }
    }

    /// Next tab in wrap-around keyboard navigation order.
    pub const fn next(self) -> Self {
        match self {
            Self::Connection => Self::Overlays,
            Self::Overlays => Self::DangerMods,
            Self::DangerMods => Self::Notifications,
            Self::Notifications => Self::About,
            Self::About => Self::Connection,
        }
    }
}

/// Unsaved `SettingsTab::Connection` form draft preserved across view switches
/// until saved or reverted to persisted config values.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SavedConnectionDraft {
    /// Draft `POESESSID` input text.
    pub poe_session_id: String,
}

impl fmt::Debug for SavedConnectionDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedConnectionDraft")
            .field(
                "poe_session_id",
                &if self.poe_session_id.is_empty() {
                    "<empty>"
                } else {
                    "<redacted>"
                },
            )
            .finish()
    }
}

#[derive(Default)]
struct ViewMemoryStore {
    boards: HashMap<(ToolId, Game), SavedViewState>,
    router: HashMap<Game, SavedRouterState>,
    chromatics: Option<SavedChromaticsState>,
    corrupted: Option<SavedCorruptedState>,
    poe2_corruption: Option<SavedPoe2CorruptionState>,
    regex_builder: HashMap<Game, SavedRegexBuilderState>,
    settings_tab: SettingsTab,
    connection_draft: Option<SavedConnectionDraft>,
}

/// Non-reactive handle to per-tool UI state shared via Dioxus context so
/// saving view state never triggers unnecessary parent re-renders.
#[derive(Clone, Default)]
pub struct ViewMemoryHandle(Rc<RefCell<ViewMemoryStore>>);

impl PartialEq for ViewMemoryHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl ViewMemoryHandle {
    /// Returns the last saved [`SavedViewState`] for `(tool, game)`, or defaults.
    pub fn get_board(&self, tool: ToolId, game: Game) -> SavedViewState {
        self.0
            .borrow()
            .boards
            .get(&(tool, game))
            .cloned()
            .unwrap_or_default()
    }

    /// Saves `state` for `(tool, game)`.
    pub fn set_board(&self, tool: ToolId, game: Game, state: SavedViewState) {
        self.0.borrow_mut().boards.insert((tool, game), state);
    }

    /// Returns the last saved [`SavedRouterState`] for `game`, if any.
    pub fn get_router(&self, game: Game) -> Option<SavedRouterState> {
        self.0.borrow().router.get(&game).cloned()
    }

    /// Saves the Router query state for `game`.
    pub fn set_router(&self, game: Game, state: SavedRouterState) {
        self.0.borrow_mut().router.insert(game, state);
    }

    /// Returns the last saved Chromatics calculator state, if any.
    pub fn get_chromatics(&self) -> Option<SavedChromaticsState> {
        self.0.borrow().chromatics.clone()
    }

    /// Saves the Chromatics calculator state.
    pub fn set_chromatics(&self, state: SavedChromaticsState) {
        self.0.borrow_mut().chromatics = Some(state);
    }

    /// Returns the last saved Corrupted 6-Link calculator state, if any.
    pub fn get_corrupted(&self) -> Option<SavedCorruptedState> {
        self.0.borrow().corrupted.clone()
    }

    /// Saves the Corrupted 6-Link calculator state.
    pub fn set_corrupted(&self, state: SavedCorruptedState) {
        self.0.borrow_mut().corrupted = Some(state);
    }

    /// Clears saved live-board prices from Corrupted 6-Link on league switches
    /// while preserving manually edited prices.
    pub fn clear_live_corrupted(&self) {
        let mut store = self.0.borrow_mut();
        if store.corrupted.as_ref().is_some_and(|s| s.from_live_board) {
            store.corrupted = None;
        }
    }

    /// Returns the last saved PoE 2 Corruption calculator state, if any.
    pub fn get_poe2_corruption(&self) -> Option<SavedPoe2CorruptionState> {
        self.0.borrow().poe2_corruption.clone()
    }

    /// Saves the PoE 2 Corruption calculator state.
    pub fn set_poe2_corruption(&self, state: SavedPoe2CorruptionState) {
        self.0.borrow_mut().poe2_corruption = Some(state);
    }

    /// Clears saved non-user-edited prices from PoE 2 Corruption on league switches
    /// while preserving manually edited prices.
    pub fn clear_live_poe2_corruption(&self) {
        let mut store = self.0.borrow_mut();
        if store
            .poe2_corruption
            .as_ref()
            .is_some_and(|s| s.currency_source != CurrencyPriceSource::UserEdited)
        {
            store.poe2_corruption = None;
        }
    }

    /// Returns the last saved Regex Builder state for `game`, if any.
    pub fn get_regex_builder(&self, game: Game) -> Option<SavedRegexBuilderState> {
        self.0.borrow().regex_builder.get(&game).cloned()
    }

    /// Saves the Regex Builder state for `game`.
    pub fn set_regex_builder(&self, game: Game, state: SavedRegexBuilderState) {
        self.0.borrow_mut().regex_builder.insert(game, state);
    }

    /// Returns the last active [`SettingsTab`] (defaults to [`SettingsTab::Connection`]).
    pub fn get_settings_tab(&self) -> SettingsTab {
        self.0.borrow().settings_tab
    }

    /// Persists the active [`SettingsTab`] across view switches.
    pub fn set_settings_tab(&self, tab: SettingsTab) {
        self.0.borrow_mut().settings_tab = tab;
    }

    /// Returns any unsaved Connection form draft preserved across view switches.
    pub fn get_connection_draft(&self) -> Option<SavedConnectionDraft> {
        self.0.borrow().connection_draft.clone()
    }

    /// Saves an unsaved Connection form draft across view switches.
    pub fn set_connection_draft(&self, draft: SavedConnectionDraft) {
        self.0.borrow_mut().connection_draft = Some(draft);
    }

    /// Clears any preserved Connection form draft once saved or clean.
    pub fn clear_connection_draft(&self) {
        self.0.borrow_mut().connection_draft = None;
    }
}

/// Returns sidebar domain categories that have at least one tool available for `game`.
pub fn sidebar_sections(game: Game) -> Vec<(ToolCategory, Vec<ToolId>)> {
    let mut out = Vec::new();
    for category in [
        ToolCategory::Play,
        ToolCategory::Crafting,
        ToolCategory::Market,
        ToolCategory::Tools,
    ] {
        let tools: Vec<ToolId> = ToolId::ALL
            .into_iter()
            .filter(|t| t.category() == Some(category) && t.available_for(game))
            .collect();
        if !tools.is_empty() {
            out.push((category, tools));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_sections_filter_game_specific_tools() {
        assert!(!ToolCategory::Play.is_collapsible());
        assert!(ToolCategory::Crafting.is_collapsible());
        assert!(ToolCategory::Market.is_collapsible());
        assert!(ToolCategory::Tools.is_collapsible());
        assert_eq!(ToolId::Settings.category(), None);

        let poe1 = sidebar_sections(Game::Poe1);
        assert_eq!(poe1.len(), 4);
        assert_eq!(poe1[0].0, ToolCategory::Play);
        assert_eq!(
            poe1[0].1,
            vec![
                ToolId::Invest,
                ToolId::PriceCheck,
                ToolId::Sessions,
                ToolId::Ledger,
                ToolId::Watchlist
            ]
        );
        assert_eq!(poe1[1].0, ToolCategory::Crafting);
        assert_eq!(
            poe1[1].1,
            vec![
                ToolId::BestCrafts,
                ToolId::Conversions,
                ToolId::Encounters,
                ToolId::Gems,
                ToolId::Links,
                ToolId::CorruptedLinks,
                ToolId::Beasts,
                ToolId::Cards,
                ToolId::Gambles,
            ]
        );
        assert_eq!(poe1[2].0, ToolCategory::Market);
        assert_eq!(
            poe1[2].1,
            vec![
                ToolId::Exchange,
                ToolId::Spreads,
                ToolId::Loops,
                ToolId::Router,
                ToolId::Swings,
                ToolId::Shocks,
            ]
        );
        assert_eq!(poe1[3].0, ToolCategory::Tools);
        assert_eq!(
            poe1[3].1,
            vec![ToolId::Filter, ToolId::Chromatics, ToolId::RegexBuilder]
        );

        let poe2 = sidebar_sections(Game::Poe2);
        assert_eq!(poe2.len(), 4);
        assert_eq!(poe2[0].0, ToolCategory::Play);
        assert_eq!(
            poe2[0].1,
            vec![
                ToolId::Invest,
                ToolId::PriceCheck,
                ToolId::Sessions,
                ToolId::Ledger,
                ToolId::Watchlist
            ]
        );
        assert_eq!(poe2[1].0, ToolCategory::Crafting);
        assert_eq!(
            poe2[1].1,
            vec![
                ToolId::BestCrafts,
                ToolId::Reforge,
                ToolId::Remnants,
                ToolId::Runeforging,
                ToolId::Encounters,
                ToolId::Gambles,
                ToolId::Poe2Corruption,
            ]
        );
        assert_eq!(poe2[2].0, ToolCategory::Market);
        assert_eq!(
            poe2[2].1,
            vec![
                ToolId::Exchange,
                ToolId::Spreads,
                ToolId::Loops,
                ToolId::Router,
                ToolId::Swings,
                ToolId::Shocks,
            ]
        );
        assert_eq!(poe2[3].0, ToolCategory::Tools);
        assert_eq!(poe2[3].1, vec![ToolId::Filter, ToolId::RegexBuilder]);
    }

    #[test]
    fn fallback_maps_unavailable_tools_cleanly() {
        assert_eq!(
            ToolId::Conversions.fallback_for(Game::Poe2),
            ToolId::Reforge
        );
        assert_eq!(
            ToolId::Reforge.fallback_for(Game::Poe1),
            ToolId::Conversions
        );
        assert_eq!(ToolId::Links.fallback_for(Game::Poe2), ToolId::Runeforging);
        assert_eq!(ToolId::Runeforging.fallback_for(Game::Poe1), ToolId::Links);
        assert_eq!(
            ToolId::Remnants.fallback_for(Game::Poe1),
            ToolId::BestCrafts
        );
        assert_eq!(
            ToolId::Poe2Corruption.fallback_for(Game::Poe1),
            ToolId::BestCrafts
        );
        assert!(ToolId::Poe2Corruption.available_for(Game::Poe2));
        assert!(!ToolId::Poe2Corruption.available_for(Game::Poe1));
        assert_eq!(ToolId::Gems.fallback_for(Game::Poe2), ToolId::BestCrafts);
        assert_eq!(
            ToolId::Chromatics.fallback_for(Game::Poe2),
            ToolId::BestCrafts
        );
        assert_eq!(
            ToolId::RegexBuilder.fallback_for(Game::Poe1),
            ToolId::RegexBuilder
        );
        assert_eq!(
            ToolId::RegexBuilder.fallback_for(Game::Poe2),
            ToolId::RegexBuilder
        );
        assert!(ToolId::Gambles.available_for(Game::Poe1));
        assert!(ToolId::Gambles.available_for(Game::Poe2));
        assert_eq!(ToolId::Gambles.label_for(Game::Poe1), "Mythic");
        assert_eq!(ToolId::Gambles.label_for(Game::Poe2), "Chancing");
    }

    #[test]
    fn nav_history_tracks_back_forward_dedup_truncation_cap_and_game_isolation() {
        let e = |game, tool, m, p| NavEntry {
            game,
            tool,
            sub_tab: None,
            focus_market_id: m,
            focus_price_entry_id: p,
            focus_position_id: None,
            focus_order_target: None,
        };
        let mut hist = NavHistory::new(e(Game::Poe1, ToolId::BestCrafts, None, None));
        assert!(!hist.can_back_for(Game::Poe1));
        assert!(!hist.can_forward_for(Game::Poe1));

        // Consecutive duplicate push is ignored.
        hist.push(e(Game::Poe1, ToolId::BestCrafts, None, None));
        assert!(!hist.can_back_for(Game::Poe1));

        // Distinct `focus_price_entry_id` values are recorded separately.
        hist.push(e(Game::Poe1, ToolId::PriceCheck, None, Some(10)));
        hist.push(e(Game::Poe1, ToolId::PriceCheck, None, Some(11)));
        assert_eq!(
            hist.back_for(Game::Poe1),
            Some(e(Game::Poe1, ToolId::PriceCheck, None, Some(10)))
        );
        assert_eq!(
            hist.forward_for(Game::Poe1),
            Some(e(Game::Poe1, ToolId::PriceCheck, None, Some(11)))
        );

        // Switching to PoE 2 never restores PoE 1 focus IDs or entries.
        hist.push(e(Game::Poe1, ToolId::Exchange, Some(42), None));
        hist.push(e(Game::Poe2, ToolId::Exchange, None, None));
        assert!(!hist.can_back_for(Game::Poe2));
        assert_eq!(hist.back_for(Game::Poe2), None);
        assert_eq!(
            hist.back_for(Game::Poe1),
            Some(e(Game::Poe1, ToolId::Exchange, Some(42), None))
        );

        // Returning P1 -> P2 -> P1 to the same entry skips duplicate P1 entry on Back.
        let mut roundtrip = NavHistory::new(e(Game::Poe1, ToolId::BestCrafts, None, None));
        roundtrip.push(e(Game::Poe1, ToolId::Exchange, None, None));
        roundtrip.push(e(Game::Poe2, ToolId::Exchange, None, None));
        roundtrip.push(e(Game::Poe1, ToolId::Exchange, None, None));
        assert_eq!(
            roundtrip.back_for(Game::Poe1),
            Some(e(Game::Poe1, ToolId::BestCrafts, None, None))
        );
        assert!(!roundtrip.can_back_for(Game::Poe1));

        // Unavailable tools for `game` are skipped even if tagged with that game.
        let mut avail = NavHistory::new(e(Game::Poe2, ToolId::BestCrafts, None, None));
        avail.push(e(Game::Poe2, ToolId::Gems, None, None));
        avail.push(e(Game::Poe2, ToolId::Exchange, None, None));
        assert_eq!(
            avail.back_for(Game::Poe2),
            Some(e(Game::Poe2, ToolId::BestCrafts, None, None))
        );

        // Pushing a new route truncates the forward branch.
        assert!(hist.can_forward_for(Game::Poe2));
        hist.push(e(Game::Poe1, ToolId::Spreads, Some(99), None));
        assert!(!hist.can_forward_for(Game::Poe1));
        assert!(!hist.can_forward_for(Game::Poe2));
        assert_eq!(
            hist.current(),
            Some(e(Game::Poe1, ToolId::Spreads, Some(99), None))
        );

        // Overflow past `MAX_NAV_HISTORY` evicts oldest entries cleanly.
        let mut capped = NavHistory::new(e(Game::Poe1, ToolId::Exchange, Some(0), None));
        for i in 1..=60i64 {
            capped.push(e(Game::Poe1, ToolId::Exchange, Some(i), None));
        }
        assert_eq!(capped.entries.len(), MAX_NAV_HISTORY);
        assert_eq!(
            capped.current(),
            Some(e(Game::Poe1, ToolId::Exchange, Some(60), None))
        );
        let mut steps = 0usize;
        let mut oldest = None;
        while let Some(prev) = capped.back_for(Game::Poe1) {
            oldest = Some(prev);
            steps += 1;
        }
        assert_eq!(steps, MAX_NAV_HISTORY - 1);
        assert_eq!(
            oldest,
            Some(e(Game::Poe1, ToolId::Exchange, Some(11), None))
        );
    }

    #[test]
    fn view_memory_round_trips_boards_calculators_and_scope_reset_guard() {
        let mem = ViewMemoryHandle::default();
        let state = SavedViewState {
            scope_key: Some("poe1:Settlers".to_owned()),
            search: "divine".to_owned(),
            selected: Some("42".to_owned()),
            ..SavedViewState::default()
        };
        mem.set_board(ToolId::Exchange, Game::Poe1, state.clone());
        assert_eq!(mem.get_board(ToolId::Exchange, Game::Poe1), state);
        assert_eq!(
            mem.get_board(ToolId::Exchange, Game::Poe2),
            SavedViewState::default()
        );

        let chr = SavedChromaticsState {
            str_input: "10".to_owned(),
            dex_input: "20".to_owned(),
            int_input: "155".to_owned(),
            ilvl_input: "84".to_owned(),
            qual_input: "20".to_owned(),
            sockets: 4,
            want_red: 3,
            want_green: 2,
            want_blue: 1,
            selected_method: Some("two".to_owned()),
        };
        mem.set_chromatics(chr.clone());
        assert_eq!(mem.get_chromatics(), Some(chr));

        let cor = SavedCorruptedState {
            tainted_input: "25".to_owned(),
            fusing_input: "0.3".to_owned(),
            vaal_input: "0.6".to_owned(),
            from_live_board: false,
            selected_start: Some("4".to_owned()),
            applied_prefill_seq: 3,
        };
        mem.set_corrupted(cor.clone());
        assert_eq!(mem.get_corrupted(), Some(cor.clone()));
        // Manual edits survive a league switch; live-board prices clear.
        mem.clear_live_corrupted();
        assert_eq!(mem.get_corrupted(), Some(cor.clone()));
        mem.set_corrupted(SavedCorruptedState {
            from_live_board: true,
            ..cor
        });
        mem.clear_live_corrupted();
        assert_eq!(mem.get_corrupted(), None);

        let p2c = SavedPoe2CorruptionState {
            tab: 1,
            gem_mode: 0,
            gem_5s_quality: false,
            gem_21_quality: true,
            base_gem_input: "0".to_owned(),
            greater_input: "15".to_owned(),
            perfect_input: "250".to_owned(),
            vaal_input: "2".to_owned(),
            omen_input: "40".to_owned(),
            prism_input: "5".to_owned(),
            uncut_20_input: "180".to_owned(),
            gem_salvage_input: "0".to_owned(),
            unique_pool: 1,
            unique_targets: 1,
            unique_base_input: "120".to_owned(),
            unique_salvage_input: "0".to_owned(),
            unique_sale_input: String::new(),
            unique_item_name: Some("Dream Fragments".to_owned()),
            base_unit: "ex".to_owned(),
            currency_source: CurrencyPriceSource::UserEdited,
            live_league: None,
            selected_row: None,
            applied_prefill_seq: 1,
        };
        mem.set_poe2_corruption(p2c.clone());
        assert_eq!(mem.get_poe2_corruption(), Some(p2c.clone()));
        mem.clear_live_poe2_corruption();
        assert_eq!(mem.get_poe2_corruption(), Some(p2c.clone()));
        mem.set_poe2_corruption(SavedPoe2CorruptionState {
            currency_source: CurrencyPriceSource::Default,
            ..p2c
        });
        mem.clear_live_poe2_corruption();
        assert_eq!(mem.get_poe2_corruption(), None);

        assert!(!should_reset_on_scope_change("", "poe1:Settlers"));
        assert!(!should_reset_on_scope_change(
            "poe1:Settlers",
            "poe1:Settlers"
        ));
        assert!(should_reset_on_scope_change(
            "poe1:Settlers",
            "poe1:Hardcore"
        ));
    }

    #[test]
    fn view_memory_round_trips_router_state_per_game() {
        let mem = ViewMemoryHandle::default();
        let rtr = SavedRouterState {
            scope_key: Some("poe1:Mirage".to_owned()),
            from_path: "Metadata/Items/Currency/CurrencyModValues".to_owned(),
            to_path: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
            amount_input: "10".to_owned(),
            mode: 1,
            max_legs: 2,
            max_gold_input: "50k".to_owned(),
            sort: 1,
            selected_route_id: Some("1:s".to_owned()),
        };
        mem.set_router(Game::Poe1, rtr.clone());
        assert_eq!(mem.get_router(Game::Poe1), Some(rtr));
        assert_eq!(mem.get_router(Game::Poe2), None);
    }

    #[test]
    fn view_memory_persists_settings_tab_and_connection_draft() {
        let mem = ViewMemoryHandle::default();
        assert_eq!(mem.get_settings_tab(), SettingsTab::Connection);
        mem.set_settings_tab(SettingsTab::Notifications);
        assert_eq!(mem.get_settings_tab(), SettingsTab::Notifications);

        assert_eq!(mem.get_connection_draft(), None);
        let draft = SavedConnectionDraft {
            poe_session_id: "0123456789abcdef0123456789abcdef".to_owned(),
        };
        let draft_dbg = format!("{draft:?}");
        assert!(!draft_dbg.contains("0123456789abcdef0123456789abcdef"));
        assert!(draft_dbg.contains("<redacted>"));
        mem.set_connection_draft(draft.clone());
        assert_eq!(mem.get_connection_draft(), Some(draft));
        mem.clear_connection_draft();
        assert_eq!(mem.get_connection_draft(), None);
    }

    #[test]
    fn nav_history_preserves_sub_tabs_and_invest_focus_targets() {
        let settings_conn = NavEntry {
            game: Game::Poe1,
            tool: ToolId::Settings,
            sub_tab: Some(NavSubTab::Settings(SettingsTab::Connection)),
            focus_market_id: None,
            focus_price_entry_id: None,
            focus_position_id: None,
            focus_order_target: None,
        };
        let settings_notif = NavEntry {
            sub_tab: Some(NavSubTab::Settings(SettingsTab::Notifications)),
            ..settings_conn
        };
        let invest_order = NavEntry {
            game: Game::Poe1,
            tool: ToolId::Invest,
            sub_tab: Some(NavSubTab::Invest(InvestTab::Orders)),
            focus_market_id: None,
            focus_price_entry_id: None,
            focus_position_id: None,
            focus_order_target: Some(OrderFocusTarget::Order(7)),
        };
        let invest_pos = NavEntry {
            sub_tab: Some(NavSubTab::Invest(InvestTab::Positions)),
            focus_position_id: Some(12),
            focus_order_target: None,
            ..invest_order
        };

        let mut hist = NavHistory::new(settings_conn);
        hist.push(settings_notif);
        hist.push(invest_order);
        hist.push(invest_pos);

        assert_eq!(hist.back_for(Game::Poe1), Some(invest_order));
        assert_eq!(hist.back_for(Game::Poe1), Some(settings_notif));
        assert_eq!(hist.back_for(Game::Poe1), Some(settings_conn));
        assert_eq!(hist.forward_for(Game::Poe1), Some(settings_notif));
        assert_eq!(hist.forward_for(Game::Poe1), Some(invest_order));
        assert_eq!(hist.forward_for(Game::Poe1), Some(invest_pos));

        // Cross-game isolation: PoE 2 never restores PoE 1 sub-tabs or focus IDs.
        let poe2_invest = NavEntry {
            game: Game::Poe2,
            tool: ToolId::Invest,
            sub_tab: Some(NavSubTab::Invest(InvestTab::Faustus)),
            focus_market_id: None,
            focus_price_entry_id: None,
            focus_position_id: None,
            focus_order_target: None,
        };
        hist.push(poe2_invest);
        assert_eq!(hist.back_for(Game::Poe2), None);
        assert_eq!(hist.back_for(Game::Poe1), Some(invest_pos));
    }

    #[test]
    fn invest_tab_code_round_trips_all_variants() {
        for tab in InvestTab::ALL {
            assert_eq!(InvestTab::from_code(Some(tab.code())), tab);
        }
        assert_eq!(InvestTab::from_code(None), InvestTab::Faustus);
        assert_eq!(InvestTab::from_code(Some(99)), InvestTab::Faustus);
    }

    #[test]
    fn active_flyout_category_identifies_collapsible_rail_groups_per_game() {
        assert_eq!(
            ToolCategory::DEFAULT_COLLAPSED,
            [ToolCategory::Crafting, ToolCategory::Market]
        );
        assert!(!ToolCategory::Play.is_rail_flyout());
        assert!(ToolCategory::Crafting.is_rail_flyout());
        assert!(ToolCategory::Market.is_rail_flyout());
        assert!(ToolCategory::Tools.is_rail_flyout());

        // Play tools and footer Settings do not highlight a flyout trigger.
        for game in Game::ALL {
            assert_eq!(ToolId::Invest.active_flyout_category(game), None);
            assert_eq!(ToolId::PriceCheck.active_flyout_category(game), None);
            assert_eq!(ToolId::Sessions.active_flyout_category(game), None);
            assert_eq!(ToolId::Ledger.active_flyout_category(game), None);
            assert_eq!(ToolId::Watchlist.active_flyout_category(game), None);
            assert_eq!(ToolId::Settings.active_flyout_category(game), None);

            // Shared Crafting, Market, and Tools routes map cleanly in both games.
            assert_eq!(
                ToolId::BestCrafts.active_flyout_category(game),
                Some(ToolCategory::Crafting)
            );
            assert_eq!(
                ToolId::Exchange.active_flyout_category(game),
                Some(ToolCategory::Market)
            );
            assert_eq!(
                ToolId::Filter.active_flyout_category(game),
                Some(ToolCategory::Tools)
            );
        }

        // Game-exclusive tools only report an active category in their own game.
        assert_eq!(
            ToolId::Gems.active_flyout_category(Game::Poe1),
            Some(ToolCategory::Crafting)
        );
        assert_eq!(ToolId::Gems.active_flyout_category(Game::Poe2), None);
        assert_eq!(
            ToolId::Chromatics.active_flyout_category(Game::Poe1),
            Some(ToolCategory::Tools)
        );
        assert_eq!(ToolId::Chromatics.active_flyout_category(Game::Poe2), None);
        assert_eq!(
            ToolId::Reforge.active_flyout_category(Game::Poe2),
            Some(ToolCategory::Crafting)
        );
        assert_eq!(ToolId::Reforge.active_flyout_category(Game::Poe1), None);
    }

    #[test]
    fn search_hides_market_matches_item_and_optional_pricing_case_insensitively() {
        assert!(!search_hides_market("", "Divine Orb", Some("Chaos Orb")));
        assert!(!search_hides_market("   ", "Divine Orb", Some("Chaos Orb")));
        assert!(!search_hides_market("div", "Divine Orb", Some("Chaos Orb")));
        assert!(!search_hides_market(
            "CHAOS",
            "Divine Orb",
            Some("Chaos Orb")
        ));
        assert!(search_hides_market(
            "mirror",
            "Divine Orb",
            Some("Chaos Orb")
        ));
        assert!(search_hides_market("chaos", "Divine Orb", None));
    }
}

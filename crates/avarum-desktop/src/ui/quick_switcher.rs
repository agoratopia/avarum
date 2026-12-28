//! Keyboard-first `Ctrl+K` quick-switcher overlay indexing active-game tools,
//! game switching, active leagues, and recent local Price Check ledger items.

use std::cmp::Reverse;

use avarum_core::Game;
use avarum_core::api::LeagueInfo;
use avarum_core::item_parser::ItemRarity;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_clean_amount, group_leagues};
use crate::price_history::{PriceHistoryEntry, PriceHistoryStore};
use crate::routes::{InvestTab, NavSubTab, SettingsTab, ToolId, sidebar_sections};
use crate::ui::glyphs::{Glyph, GlyphKind, tool_glyph};
use crate::ui::price_check_parts::rarity_text_class;
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, ItemIcon, PresencePhase, activate_modal_focus_guard,
    capture_focus_and_focus_target, clear_focus_slot, deactivate_modal_focus_guard,
    restore_focus_slot, use_presence,
};

const DIALOG_ID: &str = "quick-switcher-dialog";
const INPUT_ID: &str = "quick-switcher-input";
const LISTBOX_ID: &str = "quick-switcher-listbox";
const FOCUS_SLOT: &str = "quick-switcher";

/// Maximum recent ledger entries shown before the user types a query.
pub const DEFAULT_RECENT_LIMIT: usize = 6;
/// Maximum matching recent ledger entries returned when filtering by query.
pub const SEARCH_RECENT_LIMIT: usize = 12;

/// Visual section grouping items in the quick-switcher palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuickSwitcherSection {
    /// Tools available for the active game.
    Tools,
    /// Switching between Path of Exile 1 and Path of Exile 2.
    Games,
    /// Active leagues for the current game.
    Leagues,
    /// Recently price-checked items from the local session ledger.
    RecentItems,
}

impl QuickSwitcherSection {
    /// Human-readable uppercase section label (rendered with `.label-sc`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tools => "Tools",
            Self::Games => "Games",
            Self::Leagues => "Leagues",
            Self::RecentItems => "Recent Items",
        }
    }

    const fn canonical_rank(self) -> u8 {
        match self {
            Self::Tools => 0,
            Self::Games => 1,
            Self::Leagues => 2,
            Self::RecentItems => 3,
        }
    }
}

/// Action executed when a quick-switcher entry is confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickSwitcherAction {
    /// Navigate to a desktop tool view.
    OpenTool(ToolId),
    /// Navigate directly to a `Settings` tab.
    OpenSettingsTab(SettingsTab),
    /// Navigate directly to an `Invest` sub-view tab (`Orders`, `Positions`).
    OpenInvestTab(InvestTab),
    /// Switch the active game (`PoE 1` or `PoE 2`).
    SwitchGame(Game),
    /// Switch the active league for the current game.
    SwitchLeague(String),
    /// Navigate to Price Check and focus a specific local ledger entry.
    FocusPriceEntry(u64),
    /// Open the step-by-step setup wizard manually.
    OpenOnboarding,
}

/// One searchable entry in the quick-switcher index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSwitcherItem {
    /// Stable unique identifier used for keys and ARIA option wiring.
    pub id: String,
    /// Logical group section.
    pub section: QuickSwitcherSection,
    /// Primary display label.
    pub title: String,
    /// Optional inline secondary detail (for example Rare/Unique base type).
    pub subtitle: Option<String>,
    /// Optional right-aligned quiet metadata label (tool category, league group, switch hint).
    pub meta: Option<String>,
    /// Optional right-aligned formatted price figure `(amount, unit)` for recent items.
    pub price: Option<(String, String)>,
    /// Optional item rarity for WCAG-compliant `-text` styling on recent items.
    pub rarity: Option<ItemRarity>,
    /// Optional cached icon filename (`/icons/<file>`) for recent items.
    pub icon_file: Option<String>,
    /// Whether a recent item is starred in the local ledger.
    pub starred: bool,
    /// Leading inline SVG glyph (also fallback when `icon_file` is absent).
    pub glyph: GlyphKind,
    /// `true` when this entry represents the active tool, active game, or active league.
    pub is_current: bool,
    /// Action dispatched on confirmation.
    pub action: QuickSwitcherAction,
    /// Lowercased search keywords/aliases not shown verbatim in the row.
    pub keywords: String,
}

/// One rendered item paired with its flat keyboard-navigation index (`0..total`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedQuickSwitcherItem {
    /// Zero-based flat index across all visible sections.
    pub flat_index: usize,
    /// Display and action payload.
    pub item: QuickSwitcherItem,
}

/// One non-empty section group in the ranked quick-switcher output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSwitcherGroup {
    /// Section header identity.
    pub section: QuickSwitcherSection,
    /// Ranked items belonging to this section.
    pub items: Vec<IndexedQuickSwitcherItem>,
}

/// Grouped and flat-indexed quick-switcher results ready for rendering and keyboard navigation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuickSwitcherResults {
    /// Non-empty ranked groups in display order.
    pub groups: Vec<QuickSwitcherGroup>,
    /// Total selectable rows across all groups.
    pub total: usize,
}

impl QuickSwitcherResults {
    /// Returns the item at flat index `index`, if within bounds.
    pub fn get(&self, index: usize) -> Option<&QuickSwitcherItem> {
        self.groups
            .iter()
            .flat_map(|g| g.items.iter())
            .find(|entry| entry.flat_index == index)
            .map(|entry| &entry.item)
    }

    /// Returns `true` when no items matched.
    pub const fn is_empty(&self) -> bool {
        self.total == 0
    }
}

/// Moves keyboard selection down by one row, wrapping cleanly from the last row back to `0`.
pub const fn next_selection(current: usize, total: usize) -> usize {
    if total == 0 || current + 1 >= total {
        0
    } else {
        current + 1
    }
}

/// Moves keyboard selection up by one row, wrapping cleanly from `0` to the last row.
pub const fn prev_selection(current: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else if current == 0 || current >= total {
        total - 1
    } else {
        current - 1
    }
}

/// Clamps `current` into `0..total` (returning `0` when `total == 0`).
pub const fn clamp_selection(current: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else if current >= total {
        total - 1
    } else {
        current
    }
}

const fn game_full_name(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "Path of Exile 1",
        Game::Poe2 => "Path of Exile 2",
    }
}

const fn game_keywords(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "poe1 poe 1 path of exile 1 game switch",
        Game::Poe2 => "poe2 poe 2 path of exile 2 game switch",
    }
}

const fn tool_keywords(tool: ToolId) -> &'static str {
    match tool {
        ToolId::Invest => {
            "invest opportunities flips faustus slots spreads swings dips trends loops budget gold positions held pnl"
        }
        ToolId::BestCrafts => "crafts ev profit top chains boards",
        ToolId::PriceCheck => "pc price check item clipboard ledger trade overlay",
        ToolId::Sessions => {
            "sessions farming maps waystones div/hr profit loadout scarabs tablets presets runs tracker"
        }
        ToolId::Ledger => {
            "ledger flips pnl profit realized roi win rate strategies whispers trades hideout div/hr merchant tab sales stale repricer sell-through"
        }
        ToolId::Watchlist => "watchlist watch alerts notify trigger threshold sse",
        ToolId::Filter => "loot filter sync neversink economy",
        ToolId::Exchange => "cx currency exchange rates chart faustus market",
        ToolId::Spreads => "maker spread bid ask margin market",
        ToolId::Loops => "arbitrage cycle loop instant market",
        ToolId::Router => "router route path best fill buy sell multi-hop faustus execution market",
        ToolId::Swings => "seasonal daily weekly hour timing market",
        ToolId::Shocks => "squeeze dump radar alert spike market",
        ToolId::Conversions => "harvest reforge essence scarab catalyst crafting",
        ToolId::Reforge => "reforging bench stack assembly crafting",
        ToolId::Remnants => "expedition runeshape ocr remnant crafting",
        ToolId::Runeforging => {
            "verisium anvil runeforged runemastered crest unique upgrade crafting"
        }
        ToolId::Encounters => {
            "boss encounter ev drop tracker shaper elder maven sirus exarch eater cortex feared arbiter xesht olroth simulacrum trialmaster sekhemas zarokh relic temporalis trial of chaos fate soul core"
        }
        ToolId::Gems => "vaal doryani quality levelling font brambleback crafting",
        ToolId::Links => "six link 6l bench bestiary unique crafting",
        ToolId::Beasts => "bestiary einhar yellow red crafting",
        ToolId::Cards => "divination card turn in flip crafting",
        ToolId::Gambles => {
            "chancing orb of chance tainted mythic orb gamble break even hit rate headhunter mageblood astramentis crafting"
        }
        ToolId::Chromatics => "vorici siveran sockets colors calculator",
        ToolId::CorruptedLinks => "tainted fusing vaal 6l six link markov calculator",
        ToolId::Poe2Corruption => {
            "vaal orb omen corruption skill gem 5 socket level 21 unique ev calculator"
        }
        ToolId::RegexBuilder => "regex stash menagerie map waystone rolling filter calculator",
        ToolId::Settings => "connection poesessid hotkeys notifications config",
    }
}

/// Builds the full searchable quick-switcher index for the current app context.
pub fn build_quick_switcher_index(
    active_game: Game,
    active_tool: ToolId,
    active_sub_tab: Option<NavSubTab>,
    active_league: Option<&str>,
    leagues: &[LeagueInfo],
    history_entries: &[PriceHistoryEntry],
) -> Vec<QuickSwitcherItem> {
    let mut items = Vec::new();
    append_tool_items(&mut items, active_game, active_tool, active_sub_tab);
    append_game_items(&mut items, active_game);
    append_league_items(&mut items, active_game, active_league, leagues);
    append_recent_items(&mut items, active_game, active_league, history_entries);
    items
}

const fn settings_tab_keywords(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::Connection => {
            "settings connection poesessid trade session tray client log watcher diagnostics"
        }
        SettingsTab::Overlays => {
            "settings overlays hotkeys price check remnant ocr scan region shortcut preview"
        }
        SettingsTab::DangerMods => {
            "settings danger mods map waystone regex reflect presets custom phrases"
        }
        SettingsTab::Notifications => {
            "settings notifications hud toast anchor dnd sound volume alerts routing"
        }
        SettingsTab::About => {
            "settings about licenses legal attribution fonts ofl mit mpl gpl version ggg"
        }
    }
}

const fn invest_tab_keywords(tab: InvestTab) -> &'static str {
    match tab {
        InvestTab::Orders => "invest orders faustus active slots resting limit drift shock monitor",
        InvestTab::Positions => "invest positions held portfolio entry exit mtm pnl profit",
        InvestTab::Faustus => "invest faustus spreads maker slots",
        InvestTab::BuyNow => "invest buy now swings dips dumps trends",
        InvestTab::Instant => "invest instant loops crafts arbitrage",
    }
}

fn append_tool_items(
    items: &mut Vec<QuickSwitcherItem>,
    active_game: Game,
    active_tool: ToolId,
    active_sub_tab: Option<NavSubTab>,
) {
    for (category, tools) in sidebar_sections(active_game) {
        for tool in tools {
            items.push(QuickSwitcherItem {
                id: format!("tool:{}", tool.slug()),
                section: QuickSwitcherSection::Tools,
                title: tool.label_for(active_game).to_owned(),
                subtitle: None,
                meta: Some(category.label().to_owned()),
                price: None,
                rarity: None,
                icon_file: None,
                starred: false,
                glyph: tool_glyph(tool),
                is_current: tool == active_tool,
                action: QuickSwitcherAction::OpenTool(tool),
                keywords: format!(
                    "{} {} {}",
                    tool.slug(),
                    category.label().to_lowercase(),
                    tool_keywords(tool)
                ),
            });
            if tool == ToolId::Invest {
                for tab in [InvestTab::Orders, InvestTab::Positions] {
                    items.push(QuickSwitcherItem {
                        id: format!("invest-tab:{}", tab.key()),
                        section: QuickSwitcherSection::Tools,
                        title: format!("Invest · {}", tab.label()),
                        subtitle: None,
                        meta: Some(category.label().to_owned()),
                        price: None,
                        rarity: None,
                        icon_file: None,
                        starred: false,
                        glyph: tool_glyph(ToolId::Invest),
                        is_current: active_tool == ToolId::Invest
                            && active_sub_tab == Some(NavSubTab::Invest(tab)),
                        action: QuickSwitcherAction::OpenInvestTab(tab),
                        keywords: format!("invest {} {}", tab.key(), invest_tab_keywords(tab)),
                    });
                }
            }
        }
    }

    // Settings is pinned in the sidebar footer rather than `sidebar_sections`,
    // so append it and its tabs explicitly to keep them searchable via Ctrl+K.
    items.push(QuickSwitcherItem {
        id: format!("tool:{}", ToolId::Settings.slug()),
        section: QuickSwitcherSection::Tools,
        title: ToolId::Settings.label().to_owned(),
        subtitle: None,
        meta: None,
        price: None,
        rarity: None,
        icon_file: None,
        starred: false,
        glyph: tool_glyph(ToolId::Settings),
        is_current: active_tool == ToolId::Settings,
        action: QuickSwitcherAction::OpenTool(ToolId::Settings),
        keywords: format!(
            "{} {}",
            ToolId::Settings.slug(),
            tool_keywords(ToolId::Settings)
        ),
    });

    for tab in SettingsTab::ALL {
        items.push(QuickSwitcherItem {
            id: format!("settings-tab:{}", tab.key()),
            section: QuickSwitcherSection::Tools,
            title: format!("Settings · {}", tab.label()),
            subtitle: None,
            meta: Some("Settings".to_owned()),
            price: None,
            rarity: None,
            icon_file: None,
            starred: false,
            glyph: tool_glyph(ToolId::Settings),
            is_current: active_tool == ToolId::Settings
                && active_sub_tab == Some(NavSubTab::Settings(tab)),
            action: QuickSwitcherAction::OpenSettingsTab(tab),
            keywords: format!("{} {}", tab.key(), settings_tab_keywords(tab)),
        });
    }

    items.push(QuickSwitcherItem {
        id: "action:setup-wizard".to_owned(),
        section: QuickSwitcherSection::Tools,
        title: "Setup Wizard".to_owned(),
        subtitle: None,
        meta: Some("Settings".to_owned()),
        price: None,
        rarity: None,
        icon_file: None,
        starred: false,
        glyph: tool_glyph(ToolId::Settings),
        is_current: false,
        action: QuickSwitcherAction::OpenOnboarding,
        keywords: "onboarding setup wizard first run configure toggles".to_owned(),
    });
}

fn append_game_items(items: &mut Vec<QuickSwitcherItem>, active_game: Game) {
    for game in Game::ALL {
        let is_current = game == active_game;
        items.push(QuickSwitcherItem {
            id: format!("game:{}", game.as_str()),
            section: QuickSwitcherSection::Games,
            title: game_full_name(game).to_owned(),
            subtitle: None,
            meta: (!is_current).then(|| "Switch".to_owned()),
            price: None,
            rarity: None,
            icon_file: None,
            starred: false,
            glyph: GlyphKind::Convert,
            is_current,
            action: QuickSwitcherAction::SwitchGame(game),
            keywords: game_keywords(game).to_owned(),
        });
    }
}

fn append_league_items(
    items: &mut Vec<QuickSwitcherItem>,
    active_game: Game,
    active_league: Option<&str>,
    leagues: &[LeagueInfo],
) {
    for group in group_leagues(leagues, active_game) {
        let group_lower = group.label.to_lowercase();
        for league in group.leagues {
            let is_current = active_league == Some(league.name.as_str());
            let mut kw = format!("league {group_lower}");
            let name_lower = league.name.to_lowercase();
            if name_lower.contains("hardcore") {
                kw.push_str(" hc");
            }
            if name_lower.contains("ruthless") {
                kw.push_str(" r");
            }
            let meta = (group.label != league.name).then(|| group.label.clone());
            items.push(QuickSwitcherItem {
                id: format!("league:{}", league.name),
                section: QuickSwitcherSection::Leagues,
                title: league.name.clone(),
                subtitle: None,
                meta,
                price: None,
                rarity: None,
                icon_file: None,
                starred: false,
                glyph: GlyphKind::Layers,
                is_current,
                action: QuickSwitcherAction::SwitchLeague(league.name),
                keywords: kw,
            });
        }
    }
}

fn append_recent_items(
    items: &mut Vec<QuickSwitcherItem>,
    active_game: Game,
    active_league: Option<&str>,
    history_entries: &[PriceHistoryEntry],
) {
    let Some(lg) = active_league else {
        return;
    };
    for entry in history_entries
        .iter()
        .filter(|e| e.game == active_game && e.league == lg && !e.item.name.trim().is_empty())
    {
        let subtitle = (!entry.item.base_type.is_empty()
            && !entry.item.base_type.eq_ignore_ascii_case(&entry.item.name))
        .then(|| entry.item.base_type.clone());
        let price = entry
            .best_base_value()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| (format_clean_amount(v), entry.instant_unit.clone()));
        let mut kw = format!(
            "item recent price check {} {}",
            entry.item.rarity.label().to_lowercase(),
            entry.item.item_class.to_lowercase()
        );
        if entry.starred {
            kw.push_str(" starred pinned");
        }
        items.push(QuickSwitcherItem {
            id: format!("item:{}", entry.id),
            section: QuickSwitcherSection::RecentItems,
            title: entry.item.name.clone(),
            subtitle,
            meta: None,
            price,
            rarity: Some(entry.item.rarity),
            icon_file: entry.icon_file.clone(),
            starred: entry.starred,
            glyph: GlyphKind::PriceCheck,
            is_current: false,
            action: QuickSwitcherAction::FocusPriceEntry(entry.id),
            keywords: kw,
        });
    }
}

/// Filters and ranks `items` against `raw_query`, grouping them cleanly and
/// assigning flat `0..total` indices for keyboard navigation.
pub fn filter_quick_switcher_items(
    items: &[QuickSwitcherItem],
    raw_query: &str,
) -> QuickSwitcherResults {
    let query = raw_query.trim().to_lowercase();
    let is_empty_query = query.is_empty();

    let mut buckets: [Vec<(u32, usize, QuickSwitcherItem)>; 4] =
        [Vec::new(), Vec::new(), Vec::new(), Vec::new()];

    for (orig_idx, item) in items.iter().enumerate() {
        let bucket_idx = usize::from(item.section.canonical_rank());
        if is_empty_query {
            if item.section == QuickSwitcherSection::RecentItems
                && buckets[bucket_idx].len() >= DEFAULT_RECENT_LIMIT
            {
                continue;
            }
            buckets[bucket_idx].push((0, orig_idx, item.clone()));
        } else if let Some(score) = score_item(&query, item) {
            buckets[bucket_idx].push((score, orig_idx, item.clone()));
        }
    }

    let mut ranked_sections: Vec<(u32, u8, QuickSwitcherSection, Vec<QuickSwitcherItem>)> =
        Vec::new();

    for (section, mut entries) in [
        QuickSwitcherSection::Tools,
        QuickSwitcherSection::Games,
        QuickSwitcherSection::Leagues,
        QuickSwitcherSection::RecentItems,
    ]
    .into_iter()
    .zip(buckets)
    {
        if entries.is_empty() {
            continue;
        }
        if !is_empty_query {
            entries.sort_by_key(|(score, orig_idx, _)| (Reverse(*score), *orig_idx));
            if section == QuickSwitcherSection::RecentItems {
                entries.truncate(SEARCH_RECENT_LIMIT);
            }
        }
        let best_score = entries.first().map_or(0, |(s, _, _)| *s);
        let section_items = entries.into_iter().map(|(_, _, item)| item).collect();
        ranked_sections.push((best_score, section.canonical_rank(), section, section_items));
    }

    if !is_empty_query {
        ranked_sections.sort_by_key(|(best_score, canonical_rank, _, _)| {
            (Reverse(*best_score), *canonical_rank)
        });
    }

    let mut groups = Vec::with_capacity(ranked_sections.len());
    let mut flat_index = 0usize;
    for (_, _, section, section_items) in ranked_sections {
        let mut indexed = Vec::with_capacity(section_items.len());
        for item in section_items {
            indexed.push(IndexedQuickSwitcherItem { flat_index, item });
            flat_index += 1;
        }
        groups.push(QuickSwitcherGroup {
            section,
            items: indexed,
        });
    }

    QuickSwitcherResults {
        groups,
        total: flat_index,
    }
}

/// Scores how well `query_lower` matches `item`, returning `None` when it does not match.
fn score_item(query_lower: &str, item: &QuickSwitcherItem) -> Option<u32> {
    let title = item.title.to_lowercase();
    let subtitle = item.subtitle.as_deref().map_or_default(str::to_lowercase);
    let meta = item.meta.as_deref().map_or_default(str::to_lowercase);
    let keywords = &item.keywords;

    let mut best = score_single_needle(query_lower, &title, &subtitle, &meta, keywords);

    // Multi-token AND match (e.g. "hc settlers", "poe 2", "hubris rare").
    let tokens: Vec<&str> = query_lower.split_whitespace().collect();
    if tokens.len() > 1 {
        let mut sum = 0u32;
        let mut all_matched = true;
        for tok in &tokens {
            if let Some(tok_score) = score_single_needle(tok, &title, &subtitle, &meta, keywords) {
                sum = sum.saturating_add(tok_score);
            } else {
                all_matched = false;
                break;
            }
        }
        if all_matched {
            let count = u32::try_from(tokens.len()).unwrap_or(1);
            // Scale slightly below a contiguous exact-title match so exact full-phrase matches win.
            let combined = (sum / count).saturating_sub(250);
            best = Some(best.map_or(combined, |prev| prev.max(combined)));
        }
    }

    best
}

/// Evaluates one lowercase query token across five weighted match tiers:
/// primary title, subtitle (e.g. item base type), metadata/keywords, title
/// ordered subsequence, and subtitle ordered subsequence.
fn score_single_needle(
    needle: &str,
    title: &str,
    subtitle: &str,
    meta: &str,
    keywords: &str,
) -> Option<u32> {
    if needle.is_empty() {
        return Some(0);
    }

    // 1. Primary title matching (highest weight).
    if title == needle {
        return Some(10_000);
    }
    if title.starts_with(needle) {
        let excess = u32::try_from(title.len().saturating_sub(needle.len())).unwrap_or(u32::MAX);
        return Some(8_500u32.saturating_sub(excess.min(500)));
    }
    if matches_word_prefix(title, needle) {
        return Some(7_000);
    }
    if title.contains(needle) {
        return Some(5_600);
    }

    // 2. Subtitle matching (e.g. Rare/Unique base type).
    if !subtitle.is_empty() {
        if subtitle == needle {
            return Some(5_200);
        }
        if subtitle.starts_with(needle) {
            return Some(4_800);
        }
        if matches_word_prefix(subtitle, needle) {
            return Some(4_400);
        }
        if subtitle.contains(needle) {
            return Some(3_900);
        }
    }

    // 3. Keywords and section metadata aliases.
    if !meta.is_empty() {
        if meta == needle {
            return Some(4_200);
        }
        if meta.starts_with(needle) {
            return Some(3_800);
        }
    }
    if matches_exact_token(keywords, needle) {
        return Some(4_000);
    }
    if matches_word_prefix(keywords, needle) {
        return Some(3_400);
    }
    if keywords.contains(needle) || meta.contains(needle) {
        return Some(2_600);
    }

    // 4. Ordered subsequence fuzzy match on title (e.g. "bc" -> "Best Crafts", "pc" -> "Price Check").
    if let Some(subseq_score) = score_subsequence(title, needle) {
        return Some(1_200u32.saturating_add(subseq_score));
    }

    // 5. Ordered subsequence fuzzy match on subtitle.
    if !subtitle.is_empty()
        && let Some(subseq_score) = score_subsequence(subtitle, needle)
    {
        return Some(800u32.saturating_add(subseq_score / 2));
    }

    None
}

fn is_word_sep(ch: char) -> bool {
    !ch.is_alphanumeric()
}

fn matches_word_prefix(haystack: &str, needle: &str) -> bool {
    haystack
        .split(is_word_sep)
        .filter(|w| !w.is_empty())
        .any(|word| word.starts_with(needle))
}

fn matches_exact_token(haystack: &str, needle: &str) -> bool {
    haystack
        .split(is_word_sep)
        .filter(|w| !w.is_empty())
        .any(|word| word == needle)
}

/// Computes an ordered subsequence match score (preferring word starts and tight runs).
fn score_subsequence(haystack: &str, needle: &str) -> Option<u32> {
    let needle_chars: Vec<char> = needle.chars().filter(|c| !c.is_whitespace()).collect();
    if needle_chars.is_empty() {
        return None;
    }
    let hay_chars: Vec<char> = haystack.chars().collect();
    let mut ni = 0usize;
    let mut score = 0u32;
    let mut prev_match: Option<usize> = None;

    for (hi, &hc) in hay_chars.iter().enumerate() {
        if hc == needle_chars[ni] {
            let at_word_start = hi == 0 || is_word_sep(hay_chars[hi - 1]);
            if at_word_start {
                score = score.saturating_add(140);
            } else {
                score = score.saturating_add(30);
            }
            if let Some(prev) = prev_match {
                let gap = hi.saturating_sub(prev + 1);
                if gap == 0 {
                    score = score.saturating_add(90);
                } else {
                    let penalty = u32::try_from(gap).unwrap_or(50).min(50) * 4;
                    score = score.saturating_sub(penalty);
                }
            }
            prev_match = Some(hi);
            ni += 1;
            if ni == needle_chars.len() {
                return Some(score.min(1_200));
            }
        }
    }
    None
}

fn scroll_option_into_view(flat_index: usize) {
    let opt_id = format!("quick-switcher-opt-{flat_index}");
    let id_json = serde_json::to_string(&opt_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        "document.getElementById({id_json})?.scrollIntoView({{ block: 'nearest' }});"
    ));
}

fn scroll_listbox_to_top() {
    let id_json = serde_json::to_string(LISTBOX_ID).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        "var el = document.getElementById({id_json}); if (el) el.scrollTop = 0;"
    ));
}

fn refocus_search_input() {
    let id_json = serde_json::to_string(INPUT_ID).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        "document.getElementById({id_json})?.focus({{ preventScroll: true }});"
    ));
}

/// Floating `Ctrl+K` quick-switcher command palette.
///
/// Reads `leagues` and `history` signals lazily inside the mounted panel so
/// keeping this component mounted at app root has zero per-render indexing cost
/// while closed.
#[component]
pub fn QuickSwitcher(
    open: bool,
    active_game: Game,
    active_tool: ToolId,
    #[props(default = None)] active_sub_tab: Option<NavSubTab>,
    active_league: Option<String>,
    leagues: Signal<Vec<LeagueInfo>>,
    history: Signal<PriceHistoryStore>,
    api_client: Option<ApiClient>,
    on_select: EventHandler<QuickSwitcherAction>,
    on_close: EventHandler<()>,
) -> Element {
    let mut was_open = use_signal(|| false);
    let mut prev_open_prop = use_signal(|| false);
    let mut open_seq = use_signal(|| 0u64);
    let mut skip_focus_restore = use_signal(|| false);
    let presence = use_presence(open, DEFAULT_EXIT_MS);

    if open != *prev_open_prop.peek() {
        let reopened = open && !*prev_open_prop.peek();
        prev_open_prop.set(open);
        if reopened {
            skip_focus_restore.set(false);
            let next_seq = open_seq.peek().wrapping_add(1);
            open_seq.set(next_seq);
        }
    }

    use_effect(use_reactive(&open, move |is_open| {
        let prev = *was_open.peek();
        if is_open != prev {
            was_open.set(is_open);
            if is_open {
                capture_focus_and_focus_target(FOCUS_SLOT, DIALOG_ID, INPUT_ID);
                activate_modal_focus_guard(DIALOG_ID);
            } else {
                deactivate_modal_focus_guard(DIALOG_ID);
                if *skip_focus_restore.peek() {
                    skip_focus_restore.set(false);
                    clear_focus_slot(FOCUS_SLOT);
                } else {
                    restore_focus_slot(FOCUS_SLOT, DIALOG_ID);
                }
            }
        }
    }));

    use_drop(move || {
        if *was_open.peek() {
            deactivate_modal_focus_guard(DIALOG_ID);
            if *skip_focus_restore.peek() {
                clear_focus_slot(FOCUS_SLOT);
            } else {
                restore_focus_slot(FOCUS_SLOT, DIALOG_ID);
            }
        }
    });

    if !presence.is_mounted() {
        return rsx! {};
    }

    rsx! {
        QuickSwitcherPanel {
            phase: presence,
            open_seq: open_seq(),
            active_game,
            active_tool,
            active_sub_tab,
            active_league,
            leagues,
            history,
            api_client,
            on_select: move |action| {
                skip_focus_restore.set(true);
                clear_focus_slot(FOCUS_SLOT);
                on_select.call(action);
            },
            on_close,
        }
    }
}

#[component]
fn QuickSwitcherPanel(
    phase: PresencePhase,
    open_seq: u64,
    active_game: Game,
    active_tool: ToolId,
    active_sub_tab: Option<NavSubTab>,
    active_league: Option<String>,
    leagues: Signal<Vec<LeagueInfo>>,
    history: Signal<PriceHistoryStore>,
    api_client: Option<ApiClient>,
    on_select: EventHandler<QuickSwitcherAction>,
    on_close: EventHandler<()>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut active_idx = use_signal(|| 0usize);
    let mut last_open_seq = use_signal(|| open_seq);

    if open_seq != *last_open_seq.peek() {
        last_open_seq.set(open_seq);
        query.set(String::new());
        active_idx.set(0);
    }

    let exiting = phase.is_exiting();
    let state_attr = phase.data_state();
    let query_val = query();

    let mut ctx_game = use_signal(|| active_game);
    if *ctx_game.peek() != active_game {
        ctx_game.set(active_game);
    }
    let mut ctx_tool = use_signal(|| active_tool);
    if *ctx_tool.peek() != active_tool {
        ctx_tool.set(active_tool);
    }
    let mut ctx_sub_tab = use_signal(|| active_sub_tab);
    if *ctx_sub_tab.peek() != active_sub_tab {
        ctx_sub_tab.set(active_sub_tab);
    }
    let mut ctx_league = use_signal(|| active_league.clone());
    if *ctx_league.peek() != active_league {
        ctx_league.set(active_league.clone());
    }

    let index_memo = use_memo(move || {
        let lg_list = leagues.read();
        let hist = history.read();
        let cur_lg = ctx_league();
        build_quick_switcher_index(
            ctx_game(),
            ctx_tool(),
            ctx_sub_tab(),
            cur_lg.as_deref(),
            &lg_list,
            &hist.entries,
        )
    });

    let results = filter_quick_switcher_items(&index_memo.read(), &query_val);
    let has_results = !results.is_empty();
    let total = results.total;
    let clamped_idx = clamp_selection(active_idx(), total);
    if *active_idx.peek() != clamped_idx {
        active_idx.set(clamped_idx);
    }

    let active_descendant =
        (!results.is_empty()).then(|| format!("quick-switcher-opt-{clamped_idx}"));
    let results_for_key = results.clone();
    let trimmed_query = query_val.trim();
    let live_announcement = if trimmed_query.is_empty() {
        String::new()
    } else if total == 0 {
        format!("No matches for {trimmed_query}")
    } else if total == 1 {
        "1 match".to_owned()
    } else {
        format!("{total} matches")
    };

    rsx! {
        div {
            class: "scrim-backdrop fixed inset-0 top-9 z-[var(--z-modal)] flex items-start justify-center px-4 pt-[min(12vh,88px)]",
            "data-state": "{state_attr}",
            aria_hidden: if exiting { Some("true") } else { None },
            onclick: move |_| {
                if !exiting {
                    on_close.call(());
                }
            },

            div {
                id: "{DIALOG_ID}",
                tabindex: "-1",
                role: if exiting { None } else { Some("dialog") },
                aria_modal: if exiting { None } else { Some("true") },
                aria_label: "Quick switcher",
                "data-state": "{state_attr}",
                class: "quick-switcher-dialog flex w-full max-w-[540px] flex-col overflow-hidden focus:outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                onclick: move |ev| ev.stop_propagation(),
                onkeydown: move |ev| {
                    if !exiting && ev.key() == Key::Escape {
                        ev.prevent_default();
                        ev.stop_propagation();
                        on_close.call(());
                    }
                },

                // Search input header
                div { class: "quick-switcher-head flex items-center gap-2.5 px-3.5",
                    span { class: "shrink-0 text-faint",
                        Glyph { kind: GlyphKind::Search, size: 15 }
                    }
                    input {
                        id: "{INPUT_ID}",
                        r#type: "text",
                        class: "quick-switcher-input h-11 min-w-0 flex-1 bg-transparent text-sm text-value placeholder:text-faint",
                        placeholder: "Jump to tool, game, league, or recent item…",
                        value: "{query_val}",
                        disabled: exiting,
                        autocomplete: "off",
                        spellcheck: "false",
                        role: "combobox",
                        aria_label: "Quick switcher search",
                        aria_expanded: has_results.to_string(),
                        aria_controls: has_results.then_some(LISTBOX_ID),
                        aria_autocomplete: "list",
                        aria_activedescendant: active_descendant.as_deref(),
                        oninput: move |ev| {
                            query.set(ev.value());
                            active_idx.set(0);
                            scroll_listbox_to_top();
                        },
                        onkeydown: move |ev| {
                            if exiting {
                                return;
                            }
                            match ev.key() {
                                Key::ArrowDown => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let next = next_selection(*active_idx.peek(), total);
                                    active_idx.set(next);
                                    scroll_option_into_view(next);
                                }
                                Key::ArrowUp => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let prev = prev_selection(*active_idx.peek(), total);
                                    active_idx.set(prev);
                                    scroll_option_into_view(prev);
                                }
                                Key::Home if total > 0 && query.peek().is_empty() => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    active_idx.set(0);
                                    scroll_option_into_view(0);
                                }
                                Key::End if total > 0 && query.peek().is_empty() => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let last = total.saturating_sub(1);
                                    active_idx.set(last);
                                    scroll_option_into_view(last);
                                }
                                Key::Enter => {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let idx = clamp_selection(*active_idx.peek(), total);
                                    if let Some(chosen) = results_for_key.get(idx) {
                                        on_select.call(chosen.action.clone());
                                    }
                                }
                                _ => {}
                            }
                        },
                    }
                    if !query_val.is_empty() {
                        crate::ui::primitives::CloseButton {
                            disabled: exiting,
                            title: Some("Clear search".to_owned()),
                            aria_label: "Clear search".to_owned(),
                            onclick: move |_| {
                                query.set(String::new());
                                active_idx.set(0);
                                scroll_listbox_to_top();
                                refocus_search_input();
                            },
                        }
                    }
                    button {
                        r#type: "button",
                        disabled: exiting,
                        class: "quick-switcher-kbd quick-switcher-esc-btn shrink-0",
                        title: "Close (Esc)",
                        aria_label: "Close quick switcher",
                        onclick: move |_| {
                            if !exiting {
                                on_close.call(());
                            }
                        },
                        "Esc"
                    }
                }

                span { class: "sr-only", role: "status", aria_live: "polite", "{live_announcement}" }

                // Results listbox (rendered only when options exist to keep ARIA listbox valid)
                if !has_results {
                    div { class: "max-h-[min(60dvh,420px)] overflow-y-auto px-2 py-2",
                        div { class: "flex flex-col items-center justify-center gap-2.5 px-4 py-9 text-center",
                            span { class: "text-xs text-muted",
                                "No matches for \"{trimmed_query}\""
                            }
                            button {
                                r#type: "button",
                                disabled: exiting,
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    query.set(String::new());
                                    active_idx.set(0);
                                    scroll_listbox_to_top();
                                    refocus_search_input();
                                },
                                "Clear search"
                            }
                        }
                    }
                } else {
                    div {
                        id: "{LISTBOX_ID}",
                        role: "listbox",
                        aria_label: "Quick switcher results",
                        class: "max-h-[min(60dvh,420px)] overflow-y-auto px-2 py-2",
                        div { class: "quick-switcher-list space-y-2.5",
                            for group in results.groups {
                                div {
                                    key: "{group.section.label()}",
                                    role: "group",
                                    aria_label: "{group.section.label()}",
                                    div { class: "label-sc px-2.5 pb-1 text-faint",
                                        "{group.section.label()}"
                                    }
                                    div { class: "space-y-0.5",
                                        for entry in group.items {
                                            {
                                                let flat_idx = entry.flat_index;
                                                let item = entry.item;
                                                let is_active = flat_idx == clamped_idx;
                                                let action = item.action.clone();
                                                let opt_id = format!("quick-switcher-opt-{flat_idx}");
                                                let title_cls = item.rarity.map_or(
                                                    if is_active {
                                                        "text-value"
                                                    } else {
                                                        "text-body"
                                                    },
                                                    rarity_text_class,
                                                );
                                                let secondary_cls = if is_active {
                                                    "text-muted"
                                                } else {
                                                    "text-faint"
                                                };
                                                let glyph_cls = if is_active {
                                                    "shrink-0 text-title"
                                                } else {
                                                    "shrink-0 text-faint"
                                                };
                                                let icon_src = item
                                                    .icon_file
                                                    .as_deref()
                                                    .filter(|f| !f.is_empty())
                                                    .and_then(|f| api_client.as_ref().map(|c| c.icon_url(f)));

                                                rsx! {
                                                    button {
                                                        key: "{item.id}",
                                                        id: "{opt_id}",
                                                        r#type: "button",
                                                        tabindex: "-1",
                                                        disabled: exiting,
                                                        role: "option",
                                                        aria_selected: is_active.to_string(),
                                                        "data-active": is_active.to_string(),
                                                        class: "quick-switcher-row",
                                                        onmousemove: move |_| {
                                                            if !exiting && *active_idx.peek() != flat_idx {
                                                                active_idx.set(flat_idx);
                                                            }
                                                        },
                                                        onclick: move |_| {
                                                            if !exiting {
                                                                on_select.call(action.clone());
                                                            }
                                                        },

                                                        if let Some(src) = icon_src {
                                                            ItemIcon {
                                                                src,
                                                                size: 18,
                                                                lazy: true,
                                                                class: "h-[18px] w-[18px]".to_owned(),
                                                            }
                                                        } else {
                                                            span { class: "{glyph_cls}",
                                                                Glyph { kind: item.glyph, size: 15 }
                                                            }
                                                        }

                                                        div { class: "flex min-w-0 flex-1 items-baseline gap-2",
                                                            span { class: "truncate text-[13px] font-medium leading-[18px] {title_cls}",
                                                                "{item.title}"
                                                            }
                                                            if let Some(ref sub) = item.subtitle {
                                                                span { class: "truncate text-xs {secondary_cls}",
                                                                    "{sub}"
                                                                }
                                                            }
                                                        }

                                                        div { class: "flex shrink-0 items-center gap-1.5",
                                                            if item.starred {
                                                                span {
                                                                    class: "text-bronze-hi",
                                                                    title: "Starred",
                                                                    Glyph { kind: GlyphKind::StarFilled, size: 11 }
                                                                }
                                                            }
                                                            if let Some((ref amount, ref unit)) = item.price {
                                                                span { class: "nums inline-flex items-baseline justify-end gap-1 whitespace-nowrap text-xs text-value",
                                                                    span { "{amount}" }
                                                                    span { class: "text-muted", "{unit}" }
                                                                }
                                                            } else if item.section == QuickSwitcherSection::RecentItems {
                                                                span { class: "nums text-xs {secondary_cls}", "—" }
                                                            }
                                                            if let Some(ref meta) = item.meta {
                                                                span { class: "text-xs {secondary_cls}", "{meta}" }
                                                                if item.is_current {
                                                                    span { class: "text-xs text-faint", "aria-hidden": "true", "·" }
                                                                }
                                                            }
                                                            if item.is_current {
                                                                span { class: "text-xs font-medium text-title", "Current" }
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

                // Quiet keyboard legend footer
                div { class: "flex items-center justify-between gap-3 border-t border-line bg-sunken px-3.5 py-1.5 text-xs text-faint",
                    div { class: "flex items-center gap-3",
                        span { class: "inline-flex items-center gap-1.5",
                            kbd { class: "quick-switcher-kbd", "↑↓" }
                            span { "Navigate" }
                        }
                        span { class: "inline-flex items-center gap-1.5",
                            kbd { class: "quick-switcher-kbd", "Enter" }
                            span { "Select" }
                        }
                    }
                    span { class: "nums truncate text-faint",
                        "{active_game.label()}"
                        if let Some(ref lg) = active_league {
                            " · {lg}"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::api::LeagueInfo;
    use avarum_core::item_parser::parse_item_text;
    use avarum_core::{Game, Realm};

    use crate::price_history::PriceHistoryEntry;
    use crate::routes::{InvestTab, NavSubTab, SettingsTab, ToolId};

    use super::{
        DEFAULT_RECENT_LIMIT, QuickSwitcherAction, QuickSwitcherSection, SEARCH_RECENT_LIMIT,
        build_quick_switcher_index, clamp_selection, filter_quick_switcher_items, next_selection,
        prev_selection,
    };

    fn sample_league(game: Game, name: &str, rated_markets: usize) -> LeagueInfo {
        LeagueInfo {
            id: 1,
            game,
            realm: Realm::Pc,
            name: name.to_owned(),
            started_at: None,
            last_seen_at: None,
            ended_at: None,
            rated_markets,
        }
    }

    fn sample_history_entry(
        id: u64,
        game: Game,
        league: &str,
        raw_item: &str,
        instant_base: Option<f64>,
        live_median_base: Option<f64>,
        starred: bool,
    ) -> PriceHistoryEntry {
        let item = parse_item_text(raw_item).expect("valid sample item");
        PriceHistoryEntry {
            id,
            checked_at: 1_700_000_000 + i64::try_from(id).unwrap_or(0),
            game,
            league: league.to_owned(),
            item,
            instant_base,
            instant_unit: if game == Game::Poe1 {
                "c".to_owned()
            } else {
                "ex".to_owned()
            },
            icon_file: None,
            market_id: None,
            live_median_base,
            top_hook: None,
            starred,
        }
    }

    fn sample_rare_helm() -> &'static str {
        "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Item Level: 86"
    }

    fn sample_currency(name: &str) -> String {
        format!(
            "Item Class: Stackable Currency\nRarity: Currency\n{name}\n--------\nStack Size: 1/20"
        )
    }

    #[test]
    fn index_filters_poe1_tools_leagues_and_recent_items() {
        let leagues = vec![
            sample_league(Game::Poe1, "Settlers", 500),
            sample_league(Game::Poe1, "Hardcore Settlers", 120),
            sample_league(Game::Poe1, "Standard", 400),
            sample_league(Game::Poe2, "Dawn of the Hunt", 300),
        ];
        let history = vec![
            sample_history_entry(
                10,
                Game::Poe1,
                "Settlers",
                sample_rare_helm(),
                None,
                Some(240.0),
                true,
            ),
            sample_history_entry(
                11,
                Game::Poe1,
                "Standard",
                &sample_currency("Divine Orb"),
                Some(150.0),
                None,
                false,
            ),
            sample_history_entry(
                12,
                Game::Poe2,
                "Dawn of the Hunt",
                &sample_currency("Exalted Orb"),
                Some(1.0),
                None,
                false,
            ),
        ];

        let poe1_index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::BestCrafts,
            None,
            Some("Settlers"),
            &leagues,
            &history,
        );
        assert!(
            poe1_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Gems))
        );
        assert!(
            !poe1_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Reforge))
        );
        assert!(
            !poe1_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Remnants))
        );

        let poe1_game = poe1_index
            .iter()
            .find(|i| i.action == QuickSwitcherAction::SwitchGame(Game::Poe1))
            .expect("PoE 1 game entry");
        assert!(poe1_game.is_current);
        assert_eq!(poe1_game.meta, None);

        let poe2_game = poe1_index
            .iter()
            .find(|i| i.action == QuickSwitcherAction::SwitchGame(Game::Poe2))
            .expect("PoE 2 game entry");
        assert!(!poe2_game.is_current);
        assert_eq!(poe2_game.meta.as_deref(), Some("Switch"));

        assert!(poe1_index.iter().any(|i| {
            i.action == QuickSwitcherAction::SwitchLeague("Settlers".to_owned()) && i.is_current
        }));
        assert!(poe1_index.iter().any(|i| {
            i.action == QuickSwitcherAction::SwitchLeague("Hardcore Settlers".to_owned())
                && !i.is_current
        }));
        assert!(!poe1_index.iter().any(|i| {
            i.action == QuickSwitcherAction::SwitchLeague("Dawn of the Hunt".to_owned())
        }));

        let poe1_recent: Vec<_> = poe1_index
            .iter()
            .filter(|i| i.section == QuickSwitcherSection::RecentItems)
            .collect();
        assert_eq!(poe1_recent.len(), 1);
        assert_eq!(
            poe1_recent[0].action,
            QuickSwitcherAction::FocusPriceEntry(10)
        );
        assert_eq!(poe1_recent[0].title, "Bramble Crown");
        assert_eq!(poe1_recent[0].subtitle.as_deref(), Some("Hubris Circlet"));
        assert_eq!(
            poe1_recent[0].price,
            Some(("240".to_owned(), "c".to_owned()))
        );
        assert!(poe1_recent[0].starred);
    }

    #[test]
    fn index_filters_poe2_tools_leagues_and_recent_items() {
        let leagues = vec![
            sample_league(Game::Poe1, "Settlers", 500),
            sample_league(Game::Poe2, "Dawn of the Hunt", 300),
        ];
        let history = vec![
            sample_history_entry(
                10,
                Game::Poe1,
                "Settlers",
                sample_rare_helm(),
                None,
                Some(240.0),
                true,
            ),
            sample_history_entry(
                12,
                Game::Poe2,
                "Dawn of the Hunt",
                &sample_currency("Exalted Orb"),
                Some(1.0),
                None,
                false,
            ),
        ];

        let poe2_index = build_quick_switcher_index(
            Game::Poe2,
            ToolId::Reforge,
            None,
            Some("Dawn of the Hunt"),
            &leagues,
            &history,
        );
        assert!(poe2_index.iter().any(|i| {
            i.action == QuickSwitcherAction::OpenTool(ToolId::Reforge) && i.is_current
        }));
        assert!(
            poe2_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Remnants))
        );
        assert!(
            poe2_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Settings))
        );
        assert!(
            !poe2_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Gems))
        );
        assert!(
            !poe2_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenTool(ToolId::Chromatics))
        );
        assert!(
            poe2_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::FocusPriceEntry(12))
        );
        assert!(
            !poe2_index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::FocusPriceEntry(10))
        );
    }

    #[test]
    fn ranking_prioritizes_exact_and_prefix_matches_and_floats_best_section() {
        let leagues = vec![
            sample_league(Game::Poe1, "Settlers", 500),
            sample_league(Game::Poe1, "Hardcore Settlers", 120),
            sample_league(Game::Poe1, "Standard", 400),
        ];
        let history = vec![
            sample_history_entry(
                42,
                Game::Poe1,
                "Settlers",
                sample_rare_helm(),
                None,
                Some(310.0),
                false,
            ),
            sample_history_entry(
                43,
                Game::Poe1,
                "Settlers",
                &sample_currency("Divine Orb"),
                Some(152.5),
                None,
                false,
            ),
        ];
        let index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::BestCrafts,
            None,
            Some("Settlers"),
            &leagues,
            &history,
        );

        // Exact/prefix tool query puts that tool at flat index 0.
        let spreads = filter_quick_switcher_items(&index, "sp");
        assert_eq!(
            spreads.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenTool(ToolId::Spreads))
        );

        // Subsequence abbreviation matches tool cleanly.
        let bc = filter_quick_switcher_items(&index, "bc");
        assert_eq!(
            bc.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenTool(ToolId::BestCrafts))
        );

        // Keyword alias finds Chromatics via "vorici".
        let vorici = filter_quick_switcher_items(&index, "vorici");
        assert_eq!(
            vorici.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenTool(ToolId::Chromatics))
        );

        // Game query floats Games section to top.
        let poe2 = filter_quick_switcher_items(&index, "poe 2");
        assert_eq!(
            poe2.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::SwitchGame(Game::Poe2))
        );

        // Compact game alias "poe2" also resolves Path of Exile 2.
        let poe2_compact = filter_quick_switcher_items(&index, "poe2");
        assert_eq!(
            poe2_compact.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::SwitchGame(Game::Poe2))
        );

        // Multi-token league query matches Hardcore Settlers first.
        let hc_settlers = filter_quick_switcher_items(&index, "hc settlers");
        assert_eq!(
            hc_settlers.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::SwitchLeague(
                "Hardcore Settlers".to_owned()
            ))
        );

        // Item base-type query matches recent item and focuses entry ID 42.
        let hubris = filter_quick_switcher_items(&index, "hubris");
        assert_eq!(
            hubris.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::FocusPriceEntry(42))
        );

        // Non-matching query yields empty results cleanly.
        let none = filter_quick_switcher_items(&index, "zzzz-no-match");
        assert!(none.is_empty());
        assert_eq!(none.get(0), None);
    }

    #[test]
    fn recent_items_respect_default_and_search_caps_and_preserve_recency() {
        let mut history = Vec::new();
        for idx in 1..=20u64 {
            let mut entry = sample_history_entry(
                idx,
                Game::Poe1,
                "Settlers",
                &sample_currency(&format!("Chaos Orb {idx:02}")),
                Some(1.0),
                None,
                false,
            );
            // Entries are stored newest-first in PriceHistoryStore.
            entry.checked_at = 1_700_000_100 - i64::try_from(idx).unwrap_or(0);
            history.push(entry);
        }

        let index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::PriceCheck,
            None,
            Some("Settlers"),
            &[],
            &history,
        );

        let unfiltered = filter_quick_switcher_items(&index, "");
        let recent_group = unfiltered
            .groups
            .iter()
            .find(|g| g.section == QuickSwitcherSection::RecentItems)
            .expect("recent items group present");
        assert_eq!(recent_group.items.len(), DEFAULT_RECENT_LIMIT);
        assert_eq!(
            recent_group.items[0].item.action,
            QuickSwitcherAction::FocusPriceEntry(1)
        );

        let searched = filter_quick_switcher_items(&index, "chaos orb");
        let searched_recent = searched
            .groups
            .iter()
            .find(|g| g.section == QuickSwitcherSection::RecentItems)
            .expect("searched recent items group present");
        assert_eq!(searched_recent.items.len(), SEARCH_RECENT_LIMIT);
        assert_eq!(
            searched_recent.items[0].item.action,
            QuickSwitcherAction::FocusPriceEntry(1)
        );
        assert_eq!(
            searched_recent.items[1].item.action,
            QuickSwitcherAction::FocusPriceEntry(2)
        );
    }

    #[test]
    fn flat_indices_span_sections_and_edge_cases_behave_cleanly() {
        let leagues = vec![
            sample_league(Game::Poe1, "Settlers", 500),
            sample_league(Game::Poe1, "Standard", 400),
        ];
        let mjolner = "\
Item Class: One Hand Maces
Rarity: Unique
Mjölner
Gavel
--------
Item Level: 84";
        let history = vec![
            sample_history_entry(101, Game::Poe1, "Settlers", mjolner, Some(0.0), None, false),
            sample_history_entry(
                102,
                Game::Poe1,
                "Settlers",
                &sample_currency("Negative Orb"),
                Some(-5.0),
                None,
                false,
            ),
            sample_history_entry(
                103,
                Game::Poe1,
                "Settlers",
                &sample_currency("NaN Orb"),
                Some(f64::NAN),
                None,
                false,
            ),
        ];

        // When no league is resolved, recent items are hidden to match PriceCheckView.
        let offline_index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::BestCrafts,
            None,
            None,
            &leagues,
            &history,
        );
        assert!(
            !offline_index
                .iter()
                .any(|i| i.section == QuickSwitcherSection::RecentItems)
        );

        let index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::BestCrafts,
            None,
            Some("Settlers"),
            &leagues,
            &history,
        );

        // Non-positive and NaN prices are omitted rather than rendered as invalid numbers.
        for item in index
            .iter()
            .filter(|i| i.section == QuickSwitcherSection::RecentItems)
        {
            assert_eq!(item.price, None);
        }

        // Whitespace-only query behaves identically to an empty query and keeps flat indices contiguous.
        let ws = filter_quick_switcher_items(&index, "   ");
        assert!(ws.groups.len() >= 3);
        let mut expected_flat = 0usize;
        for group in &ws.groups {
            for indexed in &group.items {
                assert_eq!(indexed.flat_index, expected_flat);
                assert_eq!(
                    ws.get(expected_flat).map(|i| i.id.as_str()),
                    Some(indexed.item.id.as_str())
                );
                expected_flat += 1;
            }
        }
        assert_eq!(expected_flat, ws.total);
        assert_eq!(ws.get(ws.total), None);

        // Non-ASCII case folding matches Mjölner with uppercase Ö and does not split on ö.
        let mjolner_hit = filter_quick_switcher_items(&index, "MJÖLNER");
        assert_eq!(
            mjolner_hit.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::FocusPriceEntry(101))
        );
        let non_ascii_mid = filter_quick_switcher_items(&index, "lner");
        assert_eq!(
            non_ascii_mid.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::FocusPriceEntry(101))
        );
    }

    #[test]
    fn selection_navigation_wraps_and_clamps_cleanly() {
        assert_eq!(next_selection(0, 0), 0);
        assert_eq!(prev_selection(0, 0), 0);
        assert_eq!(clamp_selection(5, 0), 0);

        assert_eq!(next_selection(0, 1), 0);
        assert_eq!(prev_selection(0, 1), 0);

        assert_eq!(next_selection(0, 4), 1);
        assert_eq!(next_selection(2, 4), 3);
        assert_eq!(next_selection(3, 4), 0);
        assert_eq!(next_selection(9, 4), 0);

        assert_eq!(prev_selection(3, 4), 2);
        assert_eq!(prev_selection(1, 4), 0);
        assert_eq!(prev_selection(0, 4), 3);
        assert_eq!(prev_selection(9, 4), 3);

        assert_eq!(clamp_selection(0, 4), 0);
        assert_eq!(clamp_selection(3, 4), 3);
        assert_eq!(clamp_selection(4, 4), 3);
    }

    #[test]
    fn quick_switcher_indexes_settings_and_invest_sub_views() {
        let index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::Settings,
            Some(NavSubTab::Settings(SettingsTab::Notifications)),
            Some("Settlers"),
            &[],
            &[],
        );

        assert!(index.iter().any(|i| {
            i.action == QuickSwitcherAction::OpenSettingsTab(SettingsTab::Notifications)
                && i.is_current
        }));
        assert!(index.iter().any(|i| {
            i.action == QuickSwitcherAction::OpenSettingsTab(SettingsTab::Connection)
                && !i.is_current
        }));
        for tab in SettingsTab::ALL {
            assert!(
                index
                    .iter()
                    .any(|i| i.action == QuickSwitcherAction::OpenSettingsTab(tab))
            );
        }
        assert!(
            index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenInvestTab(InvestTab::Orders))
        );
        assert!(
            index
                .iter()
                .any(|i| i.action == QuickSwitcherAction::OpenInvestTab(InvestTab::Positions))
        );

        let invest_index = build_quick_switcher_index(
            Game::Poe1,
            ToolId::Invest,
            Some(NavSubTab::Invest(InvestTab::Orders)),
            Some("Settlers"),
            &[],
            &[],
        );
        assert!(invest_index.iter().any(|i| {
            i.action == QuickSwitcherAction::OpenInvestTab(InvestTab::Orders) && i.is_current
        }));
        assert!(invest_index.iter().any(|i| {
            i.action == QuickSwitcherAction::OpenInvestTab(InvestTab::Positions) && !i.is_current
        }));

        let danger = filter_quick_switcher_items(&index, "danger mods");
        assert_eq!(
            danger.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenSettingsTab(
                SettingsTab::DangerMods
            ))
        );

        let orders = filter_quick_switcher_items(&index, "invest orders");
        assert_eq!(
            orders.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenInvestTab(InvestTab::Orders))
        );

        let positions = filter_quick_switcher_items(&index, "invest positions");
        assert_eq!(
            positions.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenInvestTab(InvestTab::Positions))
        );

        let setup = filter_quick_switcher_items(&index, "setup wizard");
        assert_eq!(
            setup.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenOnboarding)
        );
        let onboard = filter_quick_switcher_items(&index, "onboarding");
        assert_eq!(
            onboard.get(0).map(|i| &i.action),
            Some(&QuickSwitcherAction::OpenOnboarding)
        );
    }
}

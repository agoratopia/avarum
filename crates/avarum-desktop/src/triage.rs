//! Pure client-side dump-tab triage and sell-vs-craft batch liquidation engine
//! for the Price Check Workbench (`ToolId::PriceCheck`), supporting PoE 1 & PoE 2.
//!
//! Operates strictly over the local [`PriceHistoryStore`] and cached
//! [`PriceIndexLookup`] with zero network or database I/O.

use std::cmp::Ordering;
use std::collections::HashSet;

use avarum_core::Game;
use avarum_core::poe2_triage::{TabletRelicTriage, TriageVerdict, evaluate_tablet_or_relic};
use avarum_core::price_check::{PriceIndexEntry, PriceIndexLookup, ProfitHook};

use crate::price_history::{
    PriceHistoryEntry, best_positive_hook, default_history_base_unit, entry_unit_matches_live,
    is_exchange_index_entry, resolve_index_entry_unit_base,
};

/// Actionable liquidation bucket for a checked Workbench item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriageBucket {
    /// Items with a positive-profit craft or flip hook (`profit_base > 0.0`).
    CraftFirst,
    /// Stackable Currency Exchange items meeting or exceeding the floor.
    FaustusInstant,
    /// Priced non-exchange items (uniques, gems, rares, etc.) meeting or exceeding the floor.
    TradeSite,
    /// Items below the configured floor or unpriced without a positive craft hook.
    BelowFloor,
}

impl TriageBucket {
    /// Concise section heading label for this bucket.
    pub const fn label(self) -> &'static str {
        match self {
            Self::CraftFirst => "Craft First",
            Self::FaustusInstant => "Faustus Instant",
            Self::TradeSite => "Trade Site",
            Self::BelowFloor => "Below Floor",
        }
    }

    /// Action label for clearing unstarred items in this bucket.
    pub const fn clear_label(self) -> &'static str {
        match self {
            Self::CraftFirst => "Clear Craft First",
            Self::FaustusInstant => "Clear Faustus",
            Self::TradeSite => "Clear Trade Site",
            Self::BelowFloor => "Clear Below Floor",
        }
    }
}

/// Valuation source used for a [`TriagedItem`]'s instant price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriagePriceSource {
    /// Live GGG trade listing median recorded on the ledger entry.
    Live,
    /// Currency Exchange instant-sell bid (`exchange_sell`) or exchange rate.
    Exchange,
    /// `poe.ninja` or stored snapshot valuation.
    Index,
    /// No finite positive price is available.
    Unpriced,
}

/// One classified item inside a [`TriageBucketGroup`].
#[derive(Debug, Clone, PartialEq)]
pub struct TriagedItem {
    /// Underlying session ledger entry.
    pub entry: PriceHistoryEntry,
    /// Assigned triage bucket.
    pub bucket: TriageBucket,
    /// Stack quantity (`>= 1`).
    pub stack_qty: u32,
    /// Per-unit instant valuation in base currency, if priced.
    pub unit_base: Option<f64>,
    /// Total instant stack valuation (`unit_base * stack_qty`) in base currency, if priced.
    pub total_base: Option<f64>,
    /// Valuation source for `unit_base`.
    pub price_source: TriagePriceSource,
    /// Exchange market ID (`cx_markets.id`) when listed on Currency Exchange.
    pub market_id: Option<i64>,
    /// Resolved icon filename (preferring fresh index icon over stored icon).
    pub icon_file: Option<String>,
    /// Positive-profit craft/flip hook (present iff `bucket == TriageBucket::CraftFirst`).
    pub hook: Option<ProfitHook>,
    /// Expected upgraded value (`total_base + hook.profit_base`) when both are known.
    pub upgraded_base: Option<f64>,
    /// Pure PoE 2 Precursor Tablet / Sekhema Relic mod-combo triage assessment, when applicable.
    pub poe2_triage: Option<TabletRelicTriage>,
}

/// One bucket's sorted items and aggregate figures.
#[derive(Debug, Clone, PartialEq)]
pub struct TriageBucketGroup {
    /// Bucket identity.
    pub bucket: TriageBucket,
    /// Classified items sorted highest-priority first.
    pub items: Vec<TriagedItem>,
    /// Sum of instant `total_base` values across priced items in this bucket.
    pub total_base: f64,
    /// Sum of positive `hook.profit_base` values across items in this bucket.
    pub craft_upside_base: f64,
    /// Number of unstarred items eligible for bucket Clear.
    pub unstarred_count: usize,
}

impl TriageBucketGroup {
    /// Returns the IDs of all unstarred entries in this bucket.
    pub fn unstarred_ids(&self) -> HashSet<u64> {
        self.items
            .iter()
            .filter(|item| !item.entry.starred)
            .map(|item| item.entry.id)
            .collect()
    }
}

/// Aggregate session valuation summary across all triaged buckets.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TriageSummary {
    /// Total classified entries.
    pub total_items: usize,
    /// Priced entries contributing to [`Self::liquid_total_base`].
    pub priced_items: usize,
    /// Total instant liquid value across all priced items in base currency.
    pub liquid_total_base: f64,
    /// Instant value of items in [`TriageBucket::CraftFirst`].
    pub craft_instant_base: f64,
    /// Total extra profit upside from upgrading [`TriageBucket::CraftFirst`] items.
    pub craft_upside_base: f64,
    /// Instant value of items in [`TriageBucket::FaustusInstant`].
    pub faustus_total_base: f64,
    /// Instant value of items in [`TriageBucket::TradeSite`].
    pub trade_site_total_base: f64,
    /// Instant value of items in [`TriageBucket::BelowFloor`].
    pub below_floor_base: f64,
}

impl TriageSummary {
    /// Combined session value when every [`TriageBucket::CraftFirst`] hook is executed.
    pub fn total_with_crafts_base(&self) -> f64 {
        self.liquid_total_base + self.craft_upside_base
    }
}

/// Complete client-side triage plan for a filtered slice of Workbench entries.
#[derive(Debug, Clone, PartialEq)]
pub struct TriagePlan {
    /// Effective non-negative below-floor threshold applied to this plan.
    pub floor: f64,
    /// Session-wide aggregate figures.
    pub summary: TriageSummary,
    /// Bucket groups in canonical display order (`CraftFirst`, `FaustusInstant`, `TradeSite`, `BelowFloor`).
    pub buckets: [TriageBucketGroup; 4],
}

impl TriagePlan {
    /// Returns the group for `bucket`.
    pub const fn group(&self, bucket: TriageBucket) -> &TriageBucketGroup {
        match bucket {
            TriageBucket::CraftFirst => &self.buckets[0],
            TriageBucket::FaustusInstant => &self.buckets[1],
            TriageBucket::TradeSite => &self.buckets[2],
            TriageBucket::BelowFloor => &self.buckets[3],
        }
    }

    /// Returns `true` when at least one actionable bucket (`CraftFirst`,
    /// `FaustusInstant`, or `TradeSite`) contains an item.
    pub fn has_actionable_items(&self) -> bool {
        !self.group(TriageBucket::CraftFirst).items.is_empty()
            || !self.group(TriageBucket::FaustusInstant).items.is_empty()
            || !self.group(TriageBucket::TradeSite).items.is_empty()
    }
}

fn positive_finite(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v > 0.0)
}

fn is_positive_hook(hook: &ProfitHook) -> bool {
    hook.profit_base.is_finite() && hook.profit_base > 0.0
}

/// Resolves the best positive finite profit hook for `entry`, preferring live
/// `matched.profit_hooks` when `price_index` matched and falling back to
/// `entry.top_hook` only when `unit_ok` is `true` (matching active `base_unit`).
pub(crate) fn resolve_positive_hook(
    entry: &PriceHistoryEntry,
    matched: Option<&PriceIndexEntry>,
    unit_ok: bool,
) -> Option<ProfitHook> {
    match matched {
        Some(m) => best_positive_hook(&m.profit_hooks),
        None if unit_ok => entry
            .top_hook
            .as_ref()
            .filter(|h| is_positive_hook(h))
            .cloned(),
        None => None,
    }
}

fn is_core_exchange_currency(item: &avarum_core::item_parser::ParsedItem) -> bool {
    item.rarity == avarum_core::item_parser::ItemRarity::Currency
        && matches!(
            item.name.as_str(),
            "Chaos Orb" | "Divine Orb" | "Exalted Orb"
        )
}

fn sanitize_floor(raw: f64) -> f64 {
    if raw.is_finite() && raw >= 0.0 {
        raw
    } else {
        0.0
    }
}

/// Classifies a single [`PriceHistoryEntry`] against `price_index` and `floor`.
pub fn classify_entry(
    entry: &PriceHistoryEntry,
    price_index: Option<&PriceIndexLookup>,
    floor: f64,
) -> TriagedItem {
    let floor = sanitize_floor(floor);
    let live_base_unit = Some(price_index.map_or_else(
        || default_history_base_unit(entry.game),
        |idx| idx.response().base_unit.as_str(),
    ));
    let unit_ok = entry_unit_matches_live(entry, live_base_unit);
    let matched = price_index.and_then(|idx| idx.lookup(&entry.item));
    let stack_qty = entry.item.stack_size.map_or(1, |s| s.current.max(1));
    let is_exchange = matched.is_some_and(is_exchange_index_entry)
        || entry.market_id.is_some()
        || (price_index.is_none() && is_core_exchange_currency(&entry.item));
    let market_id = matched.and_then(|m| m.market_id).or(entry.market_id);
    let icon_file = matched
        .and_then(|m| m.icon_file.clone())
        .or_else(|| entry.icon_file.clone());

    let cached_live = unit_ok
        .then(|| positive_finite(entry.live_median_base))
        .flatten();
    let cached_instant = unit_ok
        .then(|| positive_finite(entry.instant_base))
        .flatten();
    let matched_val = matched.and_then(resolve_index_entry_unit_base);

    let (unit_base, price_source) = if let Some(live) = cached_live {
        (Some(live), TriagePriceSource::Live)
    } else if is_exchange {
        if let Some(val) = matched_val.or(cached_instant) {
            (Some(val), TriagePriceSource::Exchange)
        } else {
            (None, TriagePriceSource::Unpriced)
        }
    } else if let Some(idx_val) = matched_val.or(cached_instant) {
        (Some(idx_val), TriagePriceSource::Index)
    } else {
        (None, TriagePriceSource::Unpriced)
    };

    let total_base = unit_base.map(|u| u * f64::from(stack_qty));
    let hook = resolve_positive_hook(entry, matched, unit_ok);
    let upgraded_base = match (&hook, total_base) {
        (Some(h), Some(instant)) if stack_qty == 1 => Some(instant + h.profit_base),
        _ => None,
    };
    let poe2_triage = if entry.game == Game::Poe2 {
        evaluate_tablet_or_relic(&entry.item)
    } else {
        None
    };
    let promote_poe2_sell = price_source != TriagePriceSource::Live
        && poe2_triage
            .as_ref()
            .is_some_and(|t| t.verdict == TriageVerdict::Sell);

    let bucket = if hook.is_some() {
        TriageBucket::CraftFirst
    } else if total_base.is_some_and(|total| total >= floor) {
        if is_exchange && price_source != TriagePriceSource::Live {
            TriageBucket::FaustusInstant
        } else {
            TriageBucket::TradeSite
        }
    } else if promote_poe2_sell {
        TriageBucket::TradeSite
    } else {
        TriageBucket::BelowFloor
    };

    TriagedItem {
        entry: entry.clone(),
        bucket,
        stack_qty,
        unit_base,
        total_base,
        price_source,
        market_id,
        icon_file,
        hook,
        upgraded_base,
        poe2_triage,
    }
}

fn cmp_opt_f64_desc(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(av), Some(bv)) => bv.total_cmp(&av),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn sort_bucket_items(bucket: TriageBucket, items: &mut [TriagedItem]) {
    items.sort_by(|a, b| {
        let primary = match bucket {
            TriageBucket::CraftFirst => cmp_opt_f64_desc(
                a.hook.as_ref().map(|h| h.profit_base),
                b.hook.as_ref().map(|h| h.profit_base),
            )
            .then_with(|| cmp_opt_f64_desc(a.total_base, b.total_base)),
            TriageBucket::FaustusInstant | TriageBucket::TradeSite | TriageBucket::BelowFloor => {
                cmp_opt_f64_desc(a.total_base, b.total_base)
            }
        };
        primary
            .then_with(|| b.entry.checked_at.cmp(&a.entry.checked_at))
            .then_with(|| b.entry.id.cmp(&a.entry.id))
    });
}

/// Groups `entries` into the four actionable [`TriageBucket`]s and computes
/// aggregate liquid + craft-upside totals.
pub fn build_triage_plan(
    entries: &[PriceHistoryEntry],
    price_index: Option<&PriceIndexLookup>,
    floor: f64,
) -> TriagePlan {
    let floor = sanitize_floor(floor);
    let mut craft_items = Vec::new();
    let mut faustus_items = Vec::new();
    let mut trade_items = Vec::new();
    let mut below_items = Vec::new();

    for entry in entries {
        let item = classify_entry(entry, price_index, floor);
        match item.bucket {
            TriageBucket::CraftFirst => craft_items.push(item),
            TriageBucket::FaustusInstant => faustus_items.push(item),
            TriageBucket::TradeSite => trade_items.push(item),
            TriageBucket::BelowFloor => below_items.push(item),
        }
    }

    let make_group = |bucket: TriageBucket, mut items: Vec<TriagedItem>| -> TriageBucketGroup {
        sort_bucket_items(bucket, &mut items);
        let total_base: f64 = items.iter().filter_map(|i| i.total_base).sum();
        let craft_upside_base: f64 = items
            .iter()
            .filter_map(|i| i.hook.as_ref().map(|h| h.profit_base))
            .sum();
        let unstarred_count = items.iter().filter(|i| !i.entry.starred).count();
        TriageBucketGroup {
            bucket,
            items,
            total_base,
            craft_upside_base,
            unstarred_count,
        }
    };

    let craft = make_group(TriageBucket::CraftFirst, craft_items);
    let faustus = make_group(TriageBucket::FaustusInstant, faustus_items);
    let trade = make_group(TriageBucket::TradeSite, trade_items);
    let below = make_group(TriageBucket::BelowFloor, below_items);

    let total_items =
        craft.items.len() + faustus.items.len() + trade.items.len() + below.items.len();
    let priced_items = craft
        .items
        .iter()
        .chain(&faustus.items)
        .chain(&trade.items)
        .chain(&below.items)
        .filter(|i| i.total_base.is_some())
        .count();
    let liquid_total_base =
        craft.total_base + faustus.total_base + trade.total_base + below.total_base;

    let summary = TriageSummary {
        total_items,
        priced_items,
        liquid_total_base,
        craft_instant_base: craft.total_base,
        craft_upside_base: craft.craft_upside_base,
        faustus_total_base: faustus.total_base,
        trade_site_total_base: trade.total_base,
        below_floor_base: below.total_base,
    };

    TriagePlan {
        floor,
        summary,
        buckets: [craft, faustus, trade, below],
    }
}

/// Formats a non-negative triage floor value as a plain, ungrouped decimal
/// string suitable for editing in `#triage-floor-input` without thousands commas
/// or magnitude rounding, so every formatted value round-trips through
/// [`parse_triage_floor_input`].
pub fn format_triage_floor_input(raw: f64) -> String {
    let val = sanitize_floor(raw);
    if val == 0.0 {
        return "0".to_owned();
    }
    let s = format!("{val}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

/// Parses an inline triage floor threshold input (`>= 0.0`, finite).
///
/// Accepts plain integers (`"5"`, `"0"`), dot decimals (`"2.5"`), and single-comma
/// decimals (`"2,5"`). Rejects empty strings, negative numbers, and ambiguous
/// single `,ddd` thousands groups (`"1,000"`).
///
/// # Errors
/// Returns a concise user-facing validation message when `raw` is invalid.
pub fn parse_triage_floor_input(raw: &str) -> Result<f64, String> {
    let val = crate::format::parse_decimal_input(raw).map_err(|err| match err {
        crate::format::DecimalParseError::Empty => {
            "Enter a non-negative floor (0 or more).".to_owned()
        }
        crate::format::DecimalParseError::AmbiguousComma => {
            "Remove commas for thousands, or use a dot for decimals.".to_owned()
        }
        crate::format::DecimalParseError::Invalid => "Floor must be 0 or greater.".to_owned(),
    })?;
    if val < 0.0 {
        return Err("Floor must be 0 or greater.".to_owned());
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use avarum_core::Game;
    use avarum_core::item_parser::{ParsedItem, parse_item_text};
    use avarum_core::price_check::{
        PriceIndexEntry, PriceIndexLookup, PriceIndexResponse, ProfitHook, gem_lookup_key,
        named_lookup_key, unique_base_lookup_key,
    };

    use crate::price_history::PriceHistoryStore;

    use super::*;

    fn parse_currency(name: &str, stack: u32) -> ParsedItem {
        let raw = format!(
            "Item Class: Stackable Currency\nRarity: Currency\n{name}\n--------\nStack Size: {stack}/20\n"
        );
        parse_item_text(&raw).unwrap()
    }

    fn parse_gem(name: &str, level: u8, quality: u8) -> ParsedItem {
        let raw = format!(
            "Item Class: Skill Gems\nRarity: Gem\n{name}\n--------\nLevel: {level}\nQuality: +{quality}%\n"
        );
        parse_item_text(&raw).unwrap()
    }

    fn parse_unique(name: &str, base: &str) -> ParsedItem {
        let raw = format!(
            "Item Class: Belts\nRarity: Unique\n{name}\n{base}\n--------\nItem Level: 82\n"
        );
        parse_item_text(&raw).unwrap()
    }

    fn parse_rare(name: &str, base: &str) -> ParsedItem {
        let raw = format!(
            "Item Class: Helmets\nRarity: Rare\n{name}\n{base}\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n"
        );
        parse_item_text(&raw).unwrap()
    }

    fn make_entry(
        id: u64,
        game: Game,
        league: &str,
        item: ParsedItem,
        instant_base: Option<f64>,
    ) -> PriceHistoryEntry {
        PriceHistoryEntry {
            id,
            checked_at: 1_700_000_000 + id.cast_signed() * 10,
            game,
            league: league.to_owned(),
            item,
            instant_base,
            instant_unit: match game {
                Game::Poe1 => "c".to_owned(),
                Game::Poe2 => "ex".to_owned(),
            },
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        }
    }

    fn make_index_entry(lookup_key: String, display_name: &str) -> PriceIndexEntry {
        PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: None,
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: None,
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }
    }

    fn sample_poe1_index() -> PriceIndexLookup {
        let mut divine = make_index_entry(named_lookup_key("Divine Orb"), "Divine Orb");
        divine.base_value = Some(150.0);
        divine.exchange_buy = Some(151.0);
        divine.exchange_sell = Some(148.0);
        divine.market_id = Some(101);

        let mut alt = make_index_entry(named_lookup_key("Orb of Alteration"), "Orb of Alteration");
        alt.base_value = Some(0.2);
        alt.exchange_sell = Some(0.18);
        alt.market_id = Some(102);

        let mut gem = make_index_entry(
            gem_lookup_key("Lightning Arrow", 20, 20, false),
            "Lightning Arrow",
        );
        gem.category = "SkillGem".to_owned();
        gem.gem_level = Some(20);
        gem.gem_quality = Some(20);
        gem.base_value = Some(40.0);
        gem.profit_hooks = vec![ProfitHook {
            tool: "gems".to_owned(),
            label: "Vaal 21/20".to_owned(),
            profit_base: 25.0,
            roi: Some(0.625),
            market_id: None,
        }];

        let mut belt = make_index_entry(
            unique_base_lookup_key("Headhunter", "Leather Belt", 0, false),
            "Headhunter",
        );
        belt.base_type = Some("Leather Belt".to_owned());
        belt.category = "UniqueAccessory".to_owned();
        belt.base_value = Some(15_000.0);
        belt.listings = Some(80);

        PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            entries: vec![divine, alt, gem, belt],
        })
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn classifies_poe1_dump_tab_into_four_buckets_with_stack_and_craft_math() {
        let index = sample_poe1_index();

        // Craft First: fresh index hook supersedes stale stored hook.
        let mut gem_entry = make_entry(
            1,
            Game::Poe1,
            "Mirage",
            parse_gem("Lightning Arrow", 20, 20),
            Some(35.0),
        );
        gem_entry.top_hook = Some(ProfitHook {
            tool: "gems".to_owned(),
            label: "Old Hook".to_owned(),
            profit_base: 5.0,
            roi: None,
            market_id: None,
        });

        // Faustus Instant: 3x Divine Orb valued at live exchange_sell (3 * 148 = 444 c).
        let div_entry = make_entry(
            2,
            Game::Poe1,
            "Mirage",
            parse_currency("Divine Orb", 3),
            Some(150.0),
        );

        // Below Floor: 10x Orb of Alteration (10 * 0.18 = 1.8 c < 5.0 c).
        let alt_small = make_entry(
            3,
            Game::Poe1,
            "Mirage",
            parse_currency("Orb of Alteration", 10),
            Some(0.2),
        );

        // Faustus Instant via stack size: 30x Orb of Alteration (30 * 0.18 = 5.4 c >= 5.0 c).
        let alt_stack = make_entry(
            4,
            Game::Poe1,
            "Mirage",
            parse_currency("Orb of Alteration", 30),
            Some(0.2),
        );

        // Trade Site: priced unique above floor.
        let unique_entry = make_entry(
            5,
            Game::Poe1,
            "Mirage",
            parse_unique("Headhunter", "Leather Belt"),
            Some(14_000.0),
        );

        // Trade Site: live-searched rare above floor (prefers live_median_base).
        let mut rare_priced = make_entry(
            6,
            Game::Poe1,
            "Mirage",
            parse_rare("Bramble Crown", "Hubris Circlet"),
            None,
        );
        rare_priced.live_median_base = Some(80.0);

        // Below Floor: unpriced rare with no hook.
        let rare_unpriced = make_entry(
            7,
            Game::Poe1,
            "Mirage",
            parse_rare("Junk Cap", "Iron Hat"),
            None,
        );

        let entries = vec![
            gem_entry,
            div_entry,
            alt_small,
            alt_stack,
            unique_entry,
            rare_priced,
            rare_unpriced,
        ];

        let plan = build_triage_plan(&entries, Some(&index), 5.0);

        // Craft First
        let craft = plan.group(TriageBucket::CraftFirst);
        assert_eq!(craft.items.len(), 1);
        assert_eq!(craft.items[0].entry.id, 1);
        assert_eq!(craft.items[0].hook.as_ref().unwrap().label, "Vaal 21/20");
        assert!((craft.items[0].total_base.unwrap() - 40.0).abs() < 1e-6);
        assert!((craft.items[0].upgraded_base.unwrap() - 65.0).abs() < 1e-6);
        assert!((craft.craft_upside_base - 25.0).abs() < 1e-6);

        // Faustus Instant sorted by total_base descending: Divine (444) before Alt stack (5.4).
        let faustus = plan.group(TriageBucket::FaustusInstant);
        assert_eq!(faustus.items.len(), 2);
        assert_eq!(faustus.items[0].entry.id, 2);
        assert_eq!(faustus.items[0].stack_qty, 3);
        assert!((faustus.items[0].unit_base.unwrap() - 148.0).abs() < 1e-6);
        assert!((faustus.items[0].total_base.unwrap() - 444.0).abs() < 1e-6);
        assert_eq!(faustus.items[0].price_source, TriagePriceSource::Exchange);
        assert_eq!(faustus.items[1].entry.id, 4);
        assert!((faustus.items[1].total_base.unwrap() - 5.4).abs() < 1e-6);

        // Trade Site sorted by total_base descending: Headhunter (15000) before Rare (80).
        let trade = plan.group(TriageBucket::TradeSite);
        assert_eq!(trade.items.len(), 2);
        assert_eq!(trade.items[0].entry.id, 5);
        assert!((trade.items[0].total_base.unwrap() - 15_000.0).abs() < 1e-6);
        assert_eq!(trade.items[1].entry.id, 6);
        assert_eq!(trade.items[1].price_source, TriagePriceSource::Live);
        assert!((trade.items[1].total_base.unwrap() - 80.0).abs() < 1e-6);

        // Below Floor: priced below floor (1.8) before unpriced (None).
        let below = plan.group(TriageBucket::BelowFloor);
        assert_eq!(below.items.len(), 2);
        assert_eq!(below.items[0].entry.id, 3);
        assert!((below.items[0].total_base.unwrap() - 1.8).abs() < 1e-6);
        assert_eq!(below.items[1].entry.id, 7);
        assert_eq!(below.items[1].total_base, None);

        // Session summary totals add up cleanly.
        let expected_liquid = 40.0 + 444.0 + 5.4 + 15_000.0 + 80.0 + 1.8;
        assert_eq!(plan.summary.total_items, 7);
        assert_eq!(plan.summary.priced_items, 6);
        assert!((plan.summary.liquid_total_base - expected_liquid).abs() < 1e-6);
        assert!((plan.summary.craft_upside_base - 25.0).abs() < 1e-6);
        assert!((plan.summary.total_with_crafts_base() - (expected_liquid + 25.0)).abs() < 1e-6);
    }

    #[test]
    fn supports_poe2_offline_fallback_exact_floor_boundary_and_stored_hooks() {
        // Offline (price_index = None): core exchange currencies (Exalted/Chaos/Divine)
        // route to Faustus even without stored market_id.
        let ex_stack = make_entry(
            10,
            Game::Poe2,
            "Dawn of the Hunt",
            parse_currency("Exalted Orb", 5),
            Some(1.0),
        );

        let mut craft_item = make_entry(
            11,
            Game::Poe2,
            "Dawn of the Hunt",
            parse_currency("Greater Essence of Speed", 2),
            Some(3.0),
        );
        craft_item.market_id = Some(502);
        craft_item.top_hook = Some(ProfitHook {
            tool: "reforge".to_owned(),
            label: "Reforge 3:1".to_owned(),
            profit_base: 4.5,
            roi: Some(0.5),
            market_id: Some(502),
        });

        let mut negative_hook_item = make_entry(
            12,
            Game::Poe2,
            "Dawn of the Hunt",
            parse_unique("Temporalis", "Silk Robe"),
            Some(120.0),
        );
        negative_hook_item.top_hook = Some(ProfitHook {
            tool: "reforge".to_owned(),
            label: "Bad Craft".to_owned(),
            profit_base: -2.0,
            roi: None,
            market_id: None,
        });

        let below_item = make_entry(
            13,
            Game::Poe2,
            "Dawn of the Hunt",
            parse_unique("Cheap Ring", "Iron Ring"),
            Some(4.99),
        );

        let entries = vec![ex_stack, craft_item, negative_hook_item, below_item];
        let plan = build_triage_plan(&entries, None, 5.0);

        // Stored positive hook routes to Craft First; multi-unit stack leaves upgraded_base
        // unset instead of summing single-execution profit onto a stack total.
        assert_eq!(plan.group(TriageBucket::CraftFirst).items.len(), 1);
        assert_eq!(plan.group(TriageBucket::CraftFirst).items[0].entry.id, 11);
        assert_eq!(
            plan.group(TriageBucket::CraftFirst).items[0].upgraded_base,
            None
        );

        // Exact floor match (5 * 1.0 == 5.0 >= 5.0) goes to Faustus Instant offline.
        assert_eq!(plan.group(TriageBucket::FaustusInstant).items.len(), 1);
        assert_eq!(
            plan.group(TriageBucket::FaustusInstant).items[0].entry.id,
            10
        );

        // Negative stored hook is ignored; unique goes to Trade Site.
        assert_eq!(plan.group(TriageBucket::TradeSite).items.len(), 1);
        assert_eq!(plan.group(TriageBucket::TradeSite).items[0].entry.id, 12);

        // 4.99 < 5.0 goes to Below Floor.
        assert_eq!(plan.group(TriageBucket::BelowFloor).items.len(), 1);
        assert_eq!(plan.group(TriageBucket::BelowFloor).items[0].entry.id, 13);

        // Raising floor to 10.0 moves the 5ex stack into Below Floor.
        let higher = build_triage_plan(&entries, None, 10.0);
        assert_eq!(higher.group(TriageBucket::FaustusInstant).items.len(), 0);
        assert_eq!(higher.group(TriageBucket::BelowFloor).items.len(), 2);
    }

    #[test]
    fn per_bucket_clear_preserves_starred_other_buckets_other_leagues_and_undoes_cleanly() {
        let mut store = PriceHistoryStore::default();

        // Faustus unstarred (should be cleared)
        let mut f_unstarred = make_entry(
            0,
            Game::Poe1,
            "Mirage",
            parse_currency("Chaos Orb", 20),
            Some(1.0),
        );
        f_unstarred.market_id = Some(1);
        let id_f_unstarred = store.record(f_unstarred);

        // Faustus starred (must be preserved!)
        let mut f_starred = make_entry(
            0,
            Game::Poe1,
            "Mirage",
            parse_currency("Divine Orb", 2),
            Some(150.0),
        );
        f_starred.market_id = Some(2);
        f_starred.starred = true;
        let id_f_starred = store.record(f_starred);

        // Trade Site unstarred (different bucket - must be preserved!)
        let trade_entry = make_entry(
            0,
            Game::Poe1,
            "Mirage",
            parse_unique("Headhunter", "Leather Belt"),
            Some(15_000.0),
        );
        let id_trade = store.record(trade_entry);

        // Different league Faustus unstarred (must be preserved!)
        let mut other_league = make_entry(
            0,
            Game::Poe1,
            "Settlers",
            parse_currency("Chaos Orb", 50),
            Some(1.0),
        );
        other_league.market_id = Some(1);
        let id_other_league = store.record(other_league);

        let scoped: Vec<PriceHistoryEntry> = store
            .entries
            .iter()
            .filter(|e| e.game == Game::Poe1 && e.league == "Mirage")
            .cloned()
            .collect();
        let plan = build_triage_plan(&scoped, None, 5.0);
        let ids = plan.group(TriageBucket::FaustusInstant).unstarred_ids();
        let removed = store.clear_unstarred_by_ids(Game::Poe1, "Mirage", &ids);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].id, id_f_unstarred);
        assert_eq!(store.entries.len(), 3);
        assert!(store.entries.iter().any(|e| e.id == id_f_starred));
        assert!(store.entries.iter().any(|e| e.id == id_trade));
        assert!(store.entries.iter().any(|e| e.id == id_other_league));

        // Undo restores the cleared Faustus entry cleanly.
        store.restore_entries(removed);
        assert_eq!(store.entries.len(), 4);
        assert!(store.entries.iter().any(|e| e.id == id_f_unstarred));
    }

    #[test]
    fn parses_triage_floor_inputs_and_rejects_invalid_values() {
        assert!((parse_triage_floor_input("5").unwrap() - 5.0).abs() < f64::EPSILON);
        assert!((parse_triage_floor_input("0").unwrap() - 0.0).abs() < f64::EPSILON);
        assert!((parse_triage_floor_input(" 12.5 ").unwrap() - 12.5).abs() < f64::EPSILON);
        assert!((parse_triage_floor_input("2,5").unwrap() - 2.5).abs() < f64::EPSILON);
        assert!((parse_triage_floor_input("0,25").unwrap() - 0.25).abs() < f64::EPSILON);

        assert!(parse_triage_floor_input("").is_err());
        assert!(parse_triage_floor_input("   ").is_err());
        assert!(parse_triage_floor_input("-5").is_err());
        assert!(parse_triage_floor_input("abc").is_err());
        assert!(parse_triage_floor_input("NaN").is_err());
        assert!(parse_triage_floor_input("inf").is_err());
        assert!(parse_triage_floor_input("1,000").is_err());
        assert!(parse_triage_floor_input("1,2.3").is_err());

        // Formatter produces plain ungrouped strings that round-trip cleanly.
        for val in [0.0, 5.0, 12.55, 100.5, 1000.0] {
            let formatted = format_triage_floor_input(val);
            assert!(
                !formatted.contains(','),
                "floor input must not contain commas: {formatted}"
            );
            let parsed = parse_triage_floor_input(&formatted).expect("formatted floor round-trips");
            assert!((parsed - val).abs() < 1e-9);
        }
    }

    #[test]
    fn live_index_with_no_positive_hooks_clears_stale_stored_hook() {
        let index = sample_poe1_index();
        // Headhunter is matched in `sample_poe1_index` with `profit_hooks: vec![]`.
        let mut stale_hook_unique = make_entry(
            30,
            Game::Poe1,
            "Mirage",
            parse_unique("Headhunter", "Leather Belt"),
            Some(14_000.0),
        );
        stale_hook_unique.top_hook = Some(ProfitHook {
            tool: "links".to_owned(),
            label: "Stale 6L".to_owned(),
            profit_base: 500.0,
            roi: Some(0.2),
            market_id: None,
        });

        let item = classify_entry(&stale_hook_unique, Some(&index), 5.0);
        assert_eq!(item.hook, None);
        assert_eq!(item.bucket, TriageBucket::TradeSite);
    }

    #[test]
    fn zero_and_non_finite_floor_sanitizes_and_keeps_unpriced_below_floor() {
        let priced_tiny = make_entry(
            20,
            Game::Poe1,
            "Mirage",
            parse_unique("Tabula Rasa", "Simple Robe"),
            Some(0.5),
        );
        let unpriced = make_entry(
            21,
            Game::Poe1,
            "Mirage",
            parse_rare("Unknown Helm", "Iron Hat"),
            None,
        );

        let zero_plan = build_triage_plan(&[priced_tiny.clone(), unpriced.clone()], None, 0.0);
        assert!(zero_plan.has_actionable_items());
        assert_eq!(zero_plan.group(TriageBucket::TradeSite).items.len(), 1);
        assert_eq!(zero_plan.group(TriageBucket::BelowFloor).items.len(), 1);

        let nan_plan = build_triage_plan(&[priced_tiny, unpriced], None, f64::NAN);
        assert!((nan_plan.floor - 0.0).abs() < f64::EPSILON);
        assert_eq!(nan_plan.group(TriageBucket::TradeSite).items.len(), 1);
        assert_eq!(nan_plan.group(TriageBucket::BelowFloor).items.len(), 1);

        let only_below = build_triage_plan(
            &[make_entry(
                22,
                Game::Poe2,
                "Dawn of the Hunt",
                parse_rare("Low Ring", "Iron Ring"),
                None,
            )],
            None,
            5.0,
        );
        assert!(!only_below.has_actionable_items());
    }

    #[test]
    fn poe2_sell_verdict_tablets_and_relics_promote_to_trade_site_when_unpriced() {
        let sell_tablet = parse_item_text(include_str!(
            "../../../fixtures/clipboard/poe2/precursor_tablet_breach.txt"
        ))
        .unwrap();
        let junk_relic = parse_item_text(
            "\
Item Class: Relics
Rarity: Magic
Flowing Coffer Relic
--------
Fountains have 14% chance to grant double Sacred Water",
        )
        .unwrap();

        let unpriced_sell = make_entry(
            30,
            Game::Poe2,
            "Dawn of the Hunt",
            sell_tablet.clone(),
            None,
        );
        let mut live_cheap_sell = make_entry(
            31,
            Game::Poe2,
            "Dawn of the Hunt",
            sell_tablet.clone(),
            None,
        );
        live_cheap_sell.live_median_base = Some(2.0);
        let indexed_cheap_sell = make_entry(32, Game::Poe2, "Dawn of the Hunt", sell_tablet, None);
        let unpriced_junk = make_entry(33, Game::Poe2, "Dawn of the Hunt", junk_relic, None);

        // Generic poe.ninja tablet floor below 5 ex must not bury a Sell-verdict tablet.
        let mut tablet_idx_entry = make_index_entry(
            avarum_core::price_check::tablet_lookup_key(
                "Breach Precursor Tablet",
                Some("Rare"),
                false,
            ),
            "Breach Precursor Tablet",
        );
        tablet_idx_entry.base_value = Some(1.5);
        let lookup = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(120.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![tablet_idx_entry],
        });

        let plan = build_triage_plan(
            &[
                unpriced_sell,
                live_cheap_sell,
                indexed_cheap_sell,
                unpriced_junk,
            ],
            Some(&lookup),
            5.0,
        );
        let trade_items = &plan.group(TriageBucket::TradeSite).items;
        let below_items = &plan.group(TriageBucket::BelowFloor).items;

        assert_eq!(trade_items.len(), 2);
        assert!(trade_items.iter().any(|i| i.entry.id == 30));
        assert!(
            trade_items
                .iter()
                .any(|i| i.entry.id == 32 && i.price_source == TriagePriceSource::Index)
        );
        assert_eq!(
            trade_items[0].poe2_triage.as_ref().map(|t| t.verdict),
            Some(TriageVerdict::Sell)
        );
        // Live-priced below floor (id 31) and Reforge fodder (id 33) stay in BelowFloor.
        assert_eq!(below_items.len(), 2);
        assert!(below_items.iter().any(|i| i.entry.id == 31));
        assert!(below_items.iter().any(|i| i.entry.id == 33));
    }

    #[test]
    fn live_searched_exchange_item_routes_to_trade_site_and_unit_mismatch_is_guarded() {
        let div = avarum_core::item_parser::parse_item_text(
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20\n",
        )
        .unwrap();
        let mut live_exchange = make_entry(40, Game::Poe1, "Mirage", div.clone(), Some(150.0));
        live_exchange.market_id = Some(9);
        live_exchange.live_median_base = Some(165.0);

        let mut mismatched_unit = make_entry(41, Game::Poe2, "Dawn of the Hunt", div, Some(150.0));
        mismatched_unit.instant_unit = "c".to_owned();
        mismatched_unit.live_median_base = Some(160.0);

        let mut div_entry = make_index_entry("item:divine orb".to_owned(), "Divine Orb");
        div_entry.base_value = Some(150.0);
        div_entry.exchange_sell = Some(148.0);
        div_entry.market_id = Some(9);
        let poe1_lookup = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: Some(15.0),
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![div_entry],
        });
        let triaged_live = classify_entry(&live_exchange, Some(&poe1_lookup), 5.0);
        assert_eq!(triaged_live.price_source, TriagePriceSource::Live);
        assert_eq!(triaged_live.bucket, TriageBucket::TradeSite);

        let poe2_lookup = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: Vec::new(),
        });
        // Cached "c" live/instant values must not be treated as "ex" when live base_unit is "ex".
        let triaged_mismatch = classify_entry(&mismatched_unit, Some(&poe2_lookup), 5.0);
        assert_eq!(triaged_mismatch.unit_base, None);
        assert_eq!(triaged_mismatch.price_source, TriagePriceSource::Unpriced);
    }
}

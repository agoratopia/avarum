//! Economy tier classification, immutable currency floors, utility stack-size
//! calculation, unique base bucketing, and fail-open safeguards shared by both
//! PoE 1 and PoE 2 filter compilers.

use std::collections::{BTreeMap, BTreeSet};

use crate::Game;
use crate::filter_economy::{
    FilterCategory, FilterEconomyBoard, FilterEconomyItem, UniqueBaseGroup,
    is_dev_placeholder_name, is_placeholder_map_or_waystone_base, is_poe2_verisium_base_name,
};
use crate::filter_profile::{FilterProfile, FilterStrictness, FilterThresholds};

use crate::filter::class_map::ClassResolver;
use crate::filter::themes::DropGroup;

/// PoE 1 immutable S-floor currency names (never demoted below S-tier or hidden).
pub const POE1_S_FLOOR_CURRENCY: &[&str] = &[
    "Awakener's Orb",
    "Crusader's Exalted Orb",
    "Divine Orb",
    "Eldritch Chaos Orb",
    "Eldritch Exalted Orb",
    "Eldritch Orb of Annulment",
    "Fracturing Orb",
    "Hinekora's Lock",
    "Hunter's Exalted Orb",
    "Mirror Shard",
    "Mirror of Kalandra",
    "Orb of Dominance",
    "Redeemer's Exalted Orb",
    "Reflecting Mist",
    "Sacred Orb",
    "Tailoring Orb",
    "Tainted Divine Teardrop",
    "Tainted Exalted Orb",
    "Tainted Mythic Orb",
    "Tempering Orb",
    "Veiled Orb",
    "Warlord's Exalted Orb",
];

/// PoE 1 immutable A-floor currency names (never demoted below A-tier or hidden).
pub const POE1_A_FLOOR_CURRENCY: &[&str] = &[
    "Ancient Orb",
    "Enkindling Orb",
    "Exalted Orb",
    "Exceptional Eldritch Ember",
    "Exceptional Eldritch Ichor",
    "Fracturing Shard",
    "Instilling Orb",
    "Orb of Annulment",
    "Orb of Conflict",
    "Tainted Armourer's Scrap",
    "Tainted Blacksmith's Whetstone",
    "Tainted Chromatic Orb",
    "Tainted Jeweller's Orb",
    "Tainted Orb of Fusing",
];

/// PoE 1 protected non-currency boss keys and fragments (never demoted or hidden).
pub const POE1_PROTECTED_KEYS: &[&str] = &[
    "An Audience with the King",
    "Incandescent Invitation",
    "Maven's Writ",
    "Polaric Invitation",
    "Sacred Blossom",
    "Screaming Invitation",
    "Simulacrum",
    "Valdo's Puzzle Box",
    "Voidborn Reliquary Key",
    "Writhing Invitation",
];

/// PoE 1 immutable B-floor currency names (never hidden; always at least B-tier).
pub const POE1_B_FLOOR_CURRENCY: &[&str] = &[
    "Annulment Shard",
    "Cartographer's Chisel",
    "Chaos Orb",
    "Exalted Shard",
    "Gemcutter's Prism",
    "Grand Eldritch Ember",
    "Grand Eldritch Ichor",
    "Greater Eldritch Ember",
    "Greater Eldritch Ichor",
    "Harbinger's Orb",
    "Stacked Deck",
];

/// PoE 2 immutable S-floor currency names (never demoted below S-tier or hidden).
pub const POE2_S_FLOOR_CURRENCY: &[&str] = &[
    "Divine Orb",
    "Fracturing Orb",
    "Hinekora's Lock",
    "Mirror of Kalandra",
    "Orb of Annulment",
    "Perfect Chaos Orb",
    "Perfect Exalted Orb",
    "Perfect Jeweller's Orb",
    "Perfect Regal Orb",
];

/// PoE 2 immutable A-floor currency names (never demoted below A-tier or hidden).
pub const POE2_A_FLOOR_CURRENCY: &[&str] = &[
    "Chaos Orb",
    "Gemcutter's Prism",
    "Greater Chaos Orb",
    "Greater Exalted Orb",
    "Greater Jeweller's Orb",
    "Greater Regal Orb",
    "Orb of Chance",
    "Perfect Orb of Augmentation",
    "Perfect Orb of Transmutation",
];

/// PoE 2 immutable B-floor currency names (never hidden; always at least B-tier).
pub const POE2_B_FLOOR_CURRENCY: &[&str] = &["Exalted Orb"];

/// Scroll names governed explicitly by [`crate::filter_profile::ScrollMode`].
pub const SCROLL_NAMES: &[&str] = &["Portal Scroll", "Scroll of Wisdom"];

/// Returns `(s_floor, a_floor, b_floor)` immutable currency lists for `game`.
#[must_use]
pub const fn currency_floors(
    game: Game,
) -> (
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
) {
    match game {
        Game::Poe1 => (
            POE1_S_FLOOR_CURRENCY,
            POE1_A_FLOOR_CURRENCY,
            POE1_B_FLOOR_CURRENCY,
        ),
        Game::Poe2 => (
            POE2_S_FLOOR_CURRENCY,
            POE2_A_FLOOR_CURRENCY,
            POE2_B_FLOOR_CURRENCY,
        ),
    }
}

/// Returns `true` if `name` is protected by any immutable currency floor for `game`.
#[must_use]
pub fn is_immutable_currency(game: Game, name: &str) -> bool {
    let (s, a, b) = currency_floors(game);
    s.contains(&name) || a.contains(&name) || b.contains(&name)
}

/// Uncut gem base names governed exclusively by PoE 2 Step 4 `GemLevel` rules.
const POE2_UNCUT_GEM_NAMES: &[&str] = &["Uncut Skill Gem", "Uncut Spirit Gem", "Uncut Support Gem"];

/// Returns `true` if `name` is a PoE 2 uncut gem base name or its `(Level N)` poe.ninja variant.
fn is_poe2_uncut_gem_name(name: &str) -> bool {
    POE2_UNCUT_GEM_NAMES.iter().any(|&base| {
        name == base
            || name
                .strip_prefix(base)
                .is_some_and(|rest| rest.starts_with(" (Level "))
    })
}

/// Static precedence rule covering an item regardless of lower-tier economy buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaticCoverage {
    /// Already matched unconditionally in Step 2 (S-floor currency, Vault/Pinnacle/Quest class,
    /// or PoE 1 protected boss keys); never needs a Step 3/6/8/9 economy rule.
    Step2,
    /// Already matched in Step 3 (`Immutable A-Floor Currency`); only S-tier may upgrade it.
    Step3AFloor,
    /// Already matched in Step 5 (endgame tablets/logbooks/contracts/etc.); S/A-tier may upgrade it.
    Step5Class,
    /// Already matched in Step 6 (`Immutable B-Floor Currency`); S/A-tier may upgrade it.
    Step6BFloor,
}

/// Returns the earliest unconditional static rule covering `(game, name, cls)`, if any.
///
/// Currency floors only match when `StackableCurrency` resolves in `classes` (matching the
/// emitter guard on Steps 2, 3, and 6), treating `cls == None` as a currency fallback when
/// the floor block is present.
fn static_coverage_for(
    game: Game,
    name: &str,
    cls: Option<&str>,
    classes: &ClassResolver,
) -> Option<StaticCoverage> {
    let is_stackable_currency = classes
        .get("StackableCurrency")
        .is_some_and(|sc| cls.is_none() || cls == Some(sc));
    let (s_floor, a_floor, b_floor) = currency_floors(game);

    if (is_stackable_currency && s_floor.contains(&name))
        || (game == Game::Poe1 && POE1_PROTECTED_KEYS.contains(&name))
    {
        return Some(StaticCoverage::Step2);
    }

    if let Some(c) = cls {
        let step2_class_ids: &[&str] = match game {
            Game::Poe1 => &["QuestItem", "VaultKey"],
            Game::Poe2 => &[
                "QuestItem",
                "InstanceLocalItem",
                "PinnacleKeyStackable",
                "VaultKey",
                "FishingRod",
            ],
        };
        if step2_class_ids.iter().any(|id| classes.get(id) == Some(c)) {
            return Some(StaticCoverage::Step2);
        }
    }

    if is_stackable_currency && a_floor.contains(&name) {
        return Some(StaticCoverage::Step3AFloor);
    }

    if let Some(c) = cls {
        let step5_class_ids: &[&str] = match game {
            Game::Poe1 => &[
                "ExpeditionLogbook",
                "HeistBlueprint",
                "HeistContract",
                "ItemisedSanctum",
                "MiscMapItem",
                "AtlasUpgradeItem",
                "Relic",
                "Trinket",
            ],
            Game::Poe2 => &[
                "ItemisedSanctum",
                "UltimatumKey",
                "Expedition2Logbooks",
                "Relic",
                "AssassinCoin",
            ],
        };
        if step5_class_ids.iter().any(|id| classes.get(id) == Some(c)) {
            return Some(StaticCoverage::Step5Class);
        }
    }

    if is_stackable_currency && b_floor.contains(&name) {
        return Some(StaticCoverage::Step6BFloor);
    }

    None
}

/// Returns `true` if `name` is protected by an immutable floor or static boss-key list.
#[must_use]
pub fn is_immutable_protected(game: Game, name: &str) -> bool {
    is_immutable_currency(game, name) || (game == Game::Poe1 && POE1_PROTECTED_KEYS.contains(&name))
}
/// Returns `true` if `name` is a Wisdom or Portal scroll.
#[must_use]
pub fn is_scroll_name(name: &str) -> bool {
    SCROLL_NAMES.contains(&name)
}

/// Economy visual family grouping preserving both core drop group and subtype accents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BFamily {
    /// Core currencies (`B · Currency`).
    Currency,
    /// Maps & PoE 2 Precursor Tablets (`B · Maps & Tablets`).
    Map,
    /// Map fragments & boss keys (`B · Fragments`).
    Fragment,
    /// Scarabs (`B · Scarabs`, warm accent inside Fragments).
    Scarab,
    /// Divination cards & PoE 2 socketables (`B · Card / Core`).
    CardCore,
    /// Essences, fossils & misc league mats (`B · Essence / Mats`).
    EssenceMats,
    /// Blight oils & Delirium / Distilled emotions (`B · Oil / Delirium`).
    DeliriumOil,
    /// Ritual omens (`B · Omens`).
    Omen,
    /// Gems (`B · Gems`).
    Gem,
}

impl BFamily {
    /// Routes a [`FilterCategory`] into its visual family.
    #[must_use]
    pub const fn for_category(category: FilterCategory) -> Self {
        match category {
            FilterCategory::Currency => Self::Currency,
            FilterCategory::Map => Self::Map,
            FilterCategory::Fragment => Self::Fragment,
            FilterCategory::Scarab => Self::Scarab,
            FilterCategory::DivinationCard | FilterCategory::Socketable => Self::CardCore,
            FilterCategory::Oil | FilterCategory::Delirium => Self::DeliriumOil,
            FilterCategory::Omen => Self::Omen,
            FilterCategory::Gem => Self::Gem,
            _ => Self::EssenceMats,
        }
    }

    /// Representative category for looking up the theme plate.
    #[must_use]
    pub const fn plate_category(self) -> FilterCategory {
        match self {
            Self::Currency => FilterCategory::Currency,
            Self::Map => FilterCategory::Map,
            Self::Fragment => FilterCategory::Fragment,
            Self::Scarab => FilterCategory::Scarab,
            Self::CardCore => FilterCategory::DivinationCard,
            Self::EssenceMats => FilterCategory::Essence,
            Self::DeliriumOil => FilterCategory::Delirium,
            Self::Omen => FilterCategory::Omen,
            Self::Gem => FilterCategory::Gem,
        }
    }

    /// Short human-readable B-tier comment label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Currency => "B · Currency",
            Self::Map => "B · Maps & Tablets",
            Self::Fragment => "B · Fragments",
            Self::Scarab => "B · Scarabs",
            Self::CardCore => "B · Card / Core",
            Self::EssenceMats => "B · Essence / Mats",
            Self::DeliriumOil => "B · Oil / Delirium",
            Self::Omen => "B · Omens",
            Self::Gem => "B · Gems",
        }
    }

    /// Short human-readable C-tier comment label.
    #[must_use]
    pub const fn c_label(self) -> &'static str {
        match self {
            Self::Currency => "C · Currency",
            Self::Map => "C · Maps & Tablets",
            Self::Fragment => "C · Fragments",
            Self::Scarab => "C · Scarabs",
            Self::CardCore => "C · Card / Core",
            Self::EssenceMats => "C · Essence / Mats",
            Self::DeliriumOil => "C · Oil / Delirium",
            Self::Omen => "C · Omens",
            Self::Gem => "C · Gems",
        }
    }
}

/// Sanitized non-negative thresholds for classification.
#[derive(Debug, Clone, Copy)]
pub struct EffectiveThresholds {
    /// `S · Tink` cutoff in Divine Orbs.
    pub s_divine: f64,
    /// `A · High` cutoff (`c` in PoE 1, `div` in PoE 2).
    pub a_value: f64,
    /// `B · Mid` cutoff (`c` in PoE 1, `ex` in PoE 2).
    pub b_base: f64,
    /// `Hide below` cutoff (`c` in PoE 1, `ex` in PoE 2).
    pub hide_below_base: f64,
}

impl EffectiveThresholds {
    /// Sanitizes user thresholds against NaN, infinity, or negative values.
    #[must_use]
    pub fn from_profile(profile: &FilterProfile) -> Self {
        let fallback = FilterProfile::preset_thresholds(profile.game, profile.strictness);
        let t: FilterThresholds = profile.thresholds;
        Self {
            s_divine: finite_positive(t.s_divine, fallback.s_divine),
            a_value: finite_positive(t.a_value, fallback.a_value),
            b_base: finite_positive(t.b_base, fallback.b_base),
            hide_below_base: finite_non_neg(t.hide_below_base, fallback.hide_below_base),
        }
    }

    /// Returns `true` if `(base_val, div_val)` meets the S-tier Divine cutoff.
    #[must_use]
    pub fn is_s(
        &self,
        base_val: Option<f64>,
        div_val: Option<f64>,
        divine_rate: Option<f64>,
    ) -> bool {
        if let Some(d) = div_val.filter(|v| v.is_finite()) {
            return d >= self.s_divine;
        }
        if let (Some(b), Some(dr)) = (
            base_val.filter(|v| v.is_finite()),
            divine_rate.filter(|&r| r.is_finite() && r > 0.0),
        ) {
            return (b / dr) >= self.s_divine;
        }
        false
    }

    /// Returns `true` if `(base_val, div_val)` meets the game-specific A-tier cutoff.
    #[must_use]
    pub fn is_a(
        &self,
        game: Game,
        base_val: Option<f64>,
        div_val: Option<f64>,
        divine_rate: Option<f64>,
    ) -> bool {
        match game {
            Game::Poe1 => base_val
                .filter(|v| v.is_finite())
                .is_some_and(|b| b >= self.a_value),
            Game::Poe2 => {
                if let Some(d) = div_val.filter(|v| v.is_finite()) {
                    return d >= self.a_value;
                }
                if let (Some(b), Some(dr)) = (
                    base_val.filter(|v| v.is_finite()),
                    divine_rate.filter(|&r| r.is_finite() && r > 0.0),
                ) {
                    return (b / dr) >= self.a_value;
                }
                false
            }
        }
    }

    /// Returns `true` if `base_val` meets the B-tier base-currency cutoff.
    #[must_use]
    pub fn is_b(&self, base_val: Option<f64>) -> bool {
        base_val
            .filter(|v| v.is_finite())
            .is_some_and(|b| b >= self.b_base)
    }

    /// Returns `true` if `base_val` is strictly positive and strictly below `hide_below_base`.
    #[must_use]
    pub fn is_below_hide(&self, base_val: Option<f64>) -> bool {
        self.hide_below_base > 0.0
            && base_val
                .filter(|v| v.is_finite() && *v > 0.0)
                .is_some_and(|b| b < self.hide_below_base)
    }
}

fn finite_positive(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn finite_non_neg(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// Computes `(base_value, divine_value)` for an economy item, honoring
/// `profile.cx_liquidity_weighting` and rejecting zero/negative prices.
#[must_use]
pub fn effective_item_values(
    board: &FilterEconomyBoard,
    item: &FilterEconomyItem,
    profile: &FilterProfile,
) -> (Option<f64>, Option<f64>) {
    if !profile.cx_liquidity_weighting
        && let Some(ninja_base) = item.ninja_value.filter(|v| v.is_finite() && *v > 0.0)
    {
        let div = board
            .divine_rate
            .filter(|&dr| dr.is_finite() && dr > 0.0)
            .map(|dr| ninja_base / dr);
        return (Some(ninja_base), div);
    }
    let base = board
        .primary_value(item)
        .filter(|v| v.is_finite() && *v > 0.0);
    let div = item
        .divine_value
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| {
            let b = base?;
            let dr = board.divine_rate.filter(|&r| r.is_finite() && r > 0.0)?;
            Some(b / dr)
        });
    (base, div)
}

/// Classified economy item buckets emitted by both game compilers.
#[derive(Debug, Default)]
pub struct EconomyBuckets {
    /// S-tier flat economy items grouped by `(DropGroup, optional resolved Class)`.
    pub s_items: BTreeMap<(DropGroup, Option<String>), BTreeSet<String>>,
    /// A-tier flat economy items grouped by `(DropGroup, optional resolved Class)`.
    pub a_items: BTreeMap<(DropGroup, Option<String>), BTreeSet<String>>,
    /// B-tier flat economy items grouped by `(BFamily, optional Class)`.
    pub b_items: BTreeMap<(BFamily, Option<String>), BTreeSet<String>>,
    /// C-tier visible economy items grouped by `(BFamily, c_tier_sound, optional Class)`.
    pub c_items: BTreeMap<(BFamily, bool, Option<String>), BTreeSet<String>>,
    /// Utility currency stack-rescue rules: `min_stack_size -> BaseType names`.
    pub utility_stacks: BTreeMap<u32, BTreeSet<String>>,
    /// Economy hide buckets (ONLY populated when `board.is_fresh`): `optional Class -> BaseType names`.
    pub hide_items: BTreeMap<Option<String>, BTreeSet<String>>,
    /// Unambiguous S-tier unique bases.
    pub unique_s: BTreeSet<String>,
    /// Unambiguous A-tier unique bases.
    pub unique_a: BTreeSet<String>,
    /// High-value (`>= A`) or multi-unique (`>= B` / unpriced) ambiguous unique bases.
    pub unique_ambiguous_high: BTreeSet<String>,
    /// Lower ambiguous unique bases (`< B`, still protected from hiding).
    pub unique_ambiguous_mid: BTreeSet<String>,
    /// Unambiguous B-tier unique bases.
    pub unique_b: BTreeSet<String>,
    /// Unambiguous C-tier / thin / fail-open visible unique bases.
    pub unique_c: BTreeSet<String>,
    /// Cheap, unambiguous, non-thin unique bases eligible for hiding (`board.is_fresh` only).
    pub unique_hide: BTreeSet<String>,
    /// Whether cheap corrupted uniques should be rescued with a quiet plate above `unique_hide`.
    pub protect_cheap_corrupted_uniques: bool,
}

/// Computes the minimum stack size `ceil(hide_below / unit_price)` clamped to `2..=100`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn utility_stack_threshold(hide_below_base: f64, unit_price: f64) -> Option<u32> {
    if !hide_below_base.is_finite()
        || !unit_price.is_finite()
        || hide_below_base <= 0.0
        || unit_price <= 0.0
    {
        return None;
    }
    let ratio = (hide_below_base / unit_price).ceil();
    if !ratio.is_finite() {
        return Some(100);
    }
    let n = (ratio as u64).clamp(2, 100);
    Some(n as u32)
}

/// Classifies all flat economy items and unique base groups on `board` using `profile`.
#[must_use]
pub fn classify_economy(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pinned_names: &BTreeSet<String>,
) -> EconomyBuckets {
    let thresholds = EffectiveThresholds::from_profile(profile);
    let mut out = EconomyBuckets {
        protect_cheap_corrupted_uniques: matches!(
            profile.strictness,
            FilterStrictness::LeagueStart | FilterStrictness::Standard
        ),
        ..EconomyBuckets::default()
    };

    for item in &board.items {
        classify_flat_item(
            board,
            profile,
            classes,
            &thresholds,
            pinned_names,
            item,
            &mut out,
        );
    }

    let unique_cfg = profile.category_config(FilterCategory::Unique);
    for group in &board.unique_bases {
        classify_unique_group(
            board,
            profile,
            classes,
            &thresholds,
            unique_cfg.allow_hiding,
            pinned_names,
            group,
            &mut out,
        );
    }

    out
}

fn classify_flat_item(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    thresholds: &EffectiveThresholds,
    pinned_names: &BTreeSet<String>,
    item: &FilterEconomyItem,
    out: &mut EconomyBuckets,
) {
    let name = item.name.trim();
    let cls = item
        .item_class
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let is_poe2_tablet = board.game == Game::Poe2
        && cls.is_some()
        && cls.as_deref() == classes.get("TowerAugmentation");
    let is_excluded_map = item.category == FilterCategory::Map && !is_poe2_tablet;
    if name.is_empty()
        || pinned_names.contains(name)
        || is_dev_placeholder_name(name)
        || is_placeholder_map_or_waystone_base(name)
        || is_scroll_name(name)
        || name == "Gold"
        || item.category == FilterCategory::Unique
        || is_excluded_map
        || matches!(
            item.category,
            FilterCategory::CraftingBase | FilterCategory::ClusterJewel
        )
        || (board.game == Game::Poe2 && is_poe2_uncut_gem_name(name))
        || (item.category == FilterCategory::Gem && name.contains(" ("))
    {
        return;
    }

    let (base_val, div_val) = effective_item_values(board, item, profile);
    let coverage = static_coverage_for(board.game, name, cls.as_deref(), classes);
    if coverage == Some(StaticCoverage::Step2) {
        return;
    }
    let cat_cfg = profile.category_config(item.category);

    let drop_group = DropGroup::for_category(item.category);
    if thresholds.is_s(base_val, div_val, board.divine_rate) {
        out.s_items
            .entry((drop_group, cls))
            .or_default()
            .insert(name.to_owned());
        return;
    }
    if coverage == Some(StaticCoverage::Step3AFloor) {
        return;
    }
    if thresholds.is_a(board.game, base_val, div_val, board.divine_rate) {
        out.a_items
            .entry((drop_group, cls))
            .or_default()
            .insert(name.to_owned());
        return;
    }
    if matches!(
        coverage,
        Some(StaticCoverage::Step5Class | StaticCoverage::Step6BFloor)
    ) {
        return;
    }
    let family = BFamily::for_category(item.category);
    if thresholds.is_b(base_val) {
        out.b_items
            .entry((family, cls))
            .or_default()
            .insert(name.to_owned());
        return;
    }
    if item.category == FilterCategory::Gem {
        return;
    }

    let is_currency = item.category == FilterCategory::Currency;
    let immutable = is_immutable_protected(board.game, name);
    let thin_blocked = profile.thin_listing_guard && item.thin;
    let can_hide_category =
        cat_cfg.allow_hiding && (!is_currency || profile.hide_utility_singles());
    let may_hide = board.is_fresh
        && !immutable
        && !thin_blocked
        && can_hide_category
        && thresholds.is_below_hide(base_val);

    if may_hide {
        if is_currency
            && let Some(unit) = base_val
            && let Some(min_stack) = utility_stack_threshold(thresholds.hide_below_base, unit)
        {
            out.utility_stacks
                .entry(min_stack)
                .or_default()
                .insert(name.to_owned());
        }
        out.hide_items
            .entry(cls)
            .or_default()
            .insert(name.to_owned());
    } else if !immutable {
        out.c_items
            .entry((family, cat_cfg.c_tier_sound, cls))
            .or_default()
            .insert(name.to_owned());
    }
}

#[expect(clippy::too_many_arguments)]
fn classify_unique_group(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    thresholds: &EffectiveThresholds,
    allow_hiding_uniques: bool,
    pinned_names: &BTreeSet<String>,
    group: &UniqueBaseGroup,
    out: &mut EconomyBuckets,
) {
    let base = group.base_type.trim();
    if base.is_empty()
        || pinned_names.contains(base)
        || is_dev_placeholder_name(base)
        || is_placeholder_map_or_waystone_base(base)
        || (board.game == Game::Poe2 && is_poe2_verisium_base_name(base))
    {
        return;
    }

    let max_is_s = thresholds.is_s(
        group.max_base_value,
        group.max_divine_value,
        board.divine_rate,
    );
    let max_is_a = thresholds.is_a(
        board.game,
        group.max_base_value,
        group.max_divine_value,
        board.divine_rate,
    );
    let max_is_b = thresholds.is_b(group.max_base_value);

    if group.is_ambiguous || group.has_unpriced_unique {
        if max_is_s || max_is_a {
            out.unique_ambiguous_high.insert(base.to_owned());
        } else if max_is_b || group.has_unpriced_unique || group.corrupted_price_only {
            out.unique_ambiguous_mid.insert(base.to_owned());
        } else {
            // Multiple known cheap uniques on one base: still never blindly hide.
            out.unique_c.insert(base.to_owned());
        }
        return;
    }

    if max_is_s {
        out.unique_s.insert(base.to_owned());
        return;
    }
    if max_is_a {
        out.unique_a.insert(base.to_owned());
        return;
    }
    if max_is_b {
        out.unique_b.insert(base.to_owned());
        return;
    }

    if group.corrupted_price_only {
        // Uncorrupted price was never observed; preserve unpriced-unique alert without hiding.
        out.unique_ambiguous_mid.insert(base.to_owned());
        return;
    }

    let is_poe2_unique_ring = board.game == Game::Poe2
        && group
            .item_class
            .as_deref()
            .is_some_and(|c| classes.get("Ring").map_or(c == "Rings", |r| r == c));
    let thin_blocked = profile.thin_listing_guard && group.thin;
    let can_hide = board.is_fresh
        && allow_hiding_uniques
        && !thin_blocked
        && !group.is_jewel
        && !is_poe2_unique_ring
        && thresholds.is_below_hide(group.max_base_value);

    if can_hide {
        out.unique_hide.insert(base.to_owned());
    } else {
        out.unique_c.insert(base.to_owned());
    }
}

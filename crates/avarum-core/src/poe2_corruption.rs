//! Pure stateless Path of Exile 2 corruption EV calculators for Skill Gems
//! (5-Socket & Level 21) and Unique equipment (`FourWay` & `ThreeWayJewellery`).
//!
//! # Verified PoE 2 Corruption Mechanics
//!
//! - **Skill Gems**: A Vaal Orb selects uniformly across 4 equal `25%` brackets:
//!   1. No Change (`1/4`)
//!   2. Quality +/- (`1/4`)
//!   3. Socket +/-1 (`1/4`: `+1` = `1/8`, `-1` = `1/8`)
//!   4. Level +/-1 (`1/4`: `+1` = `1/8`, `-1` = `1/8`)
//!
//!   An **Omen of Corruption** removes the No Change bracket, yielding 3 equal
//!   `1/3` brackets (`+1 Socket` and `+1 Level` each increase from `1/8 = 12.5%`
//!   to `1/6 ~ 16.67%`). On a 5-socket gem, rolling `+1 Socket` is a capped
//!   dead roll (`+1 Level` stays `1/8` without Omen, `1/6` with Omen).
//!
//!   Corrupted gems **can** still be upgraded with an `Uncut Skill Gem (Level 20)`
//!   (applied once to the surviving `+1 Level` gem), whereas Jeweller's Orbs
//!   **cannot** be used on corrupted gems.
//!
//! - **Unique Equipment**:
//!   - [`UniqueCorruptionPool::FourWay`] (Armours, Martial/Caster Weapons,
//!     Shields, Foci, Talismans): 4 equal `1/4` outcomes (No Change, `0.78x-1.22x`
//!     Extreme Divine reroll, Corruption Enchantment, +1 Rune Socket / Caster
//!     Quality). Omen removes No Change -> 3 equal `1/3` outcomes (`4/3 ~ 1.33x`
//!     hit-rate multiplier).
//!   - [`UniqueCorruptionPool::ThreeWayJewellery`] (Rings, Amulets, Belts,
//!     Quivers - no socket outcome): 3 equal `1/3` outcomes (No Change, Extreme
//!     Divine reroll, Corruption Enchantment). Omen removes No Change -> 2 equal
//!     `1/2` outcomes (`3/2 = 1.50x` hit-rate multiplier).
//!
//! - **Profit-Now Valuation**: Never assumes post-trade effort to level or
//!   restore misses; salvage value of a missed attempt is an explicit user input
//!   (default `0.0`).

use serde::{Deserialize, Serialize};

use crate::item_parser::{ItemFlag, ItemRarity, ParsedItem};
use crate::price_check::{PriceIndexEntry, PriceIndexLookup, PriceIndexResponse, named_lookup_key};

/// Number of Gemcutter's Prisms required for `20%` quality on a PoE 2 skill gem
/// (`+5%` quality per prism).
pub const POE2_PRISMS_FOR_20Q: u32 = 4;

/// Per-attempt probability of hitting `+1 Socket` or `+1 Level` with a raw Vaal Orb (`1/8`).
pub const GEM_HIT_PROB_NO_OMEN: f64 = 1.0 / 8.0;

/// Per-attempt probability of hitting `+1 Socket` or `+1 Level` with an Omen of Corruption (`1/6`).
pub const GEM_HIT_PROB_WITH_OMEN: f64 = 1.0 / 6.0;

/// Minimum attempts required for at least a `95%` cumulative hit probability
/// (`ceil(ln(0.05) / ln(1 - p))`, returning `1` when `p >= 1.0`).
pub fn p95_attempts(hit_probability: f64) -> u64 {
    if !hit_probability.is_finite() || hit_probability <= 0.0 {
        return 0;
    }
    if hit_probability >= 1.0 {
        return 1;
    }
    let raw = (0.05_f64.ln() / (1.0 - hit_probability).ln()).ceil();
    if !raw.is_finite() || raw <= 1.0 {
        return 1;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        raw as u64
    }
}

/// Live league currency prices extracted from a PoE 2 [`PriceIndexResponse`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveCorruptionPrices {
    /// Base display currency unit (typically `"ex"` or `"c"`).
    pub base_unit: String,
    /// Base-unit price of 1 Divine Orb, when known.
    pub divine_rate: Option<f64>,
    /// Live instant-buy (or reference) price of Greater Jeweller's Orb.
    pub greater_jeweller: Option<f64>,
    /// Live instant-buy (or reference) price of Perfect Jeweller's Orb.
    pub perfect_jeweller: Option<f64>,
    /// Live instant-buy (or reference) price of Vaal Orb.
    pub vaal_orb: Option<f64>,
    /// Live instant-buy (or reference) price of Omen of Corruption.
    pub omen_of_corruption: Option<f64>,
    /// Live instant-buy (or reference) price of Gemcutter's Prism.
    pub gemcutter_prism: Option<f64>,
    /// Live instant-buy (or reference) price of `Uncut Skill Gem (Level 20)`.
    pub uncut_skill_gem_20: Option<f64>,
}

impl LiveCorruptionPrices {
    /// Returns `true` if at least one crafting currency price was resolved from the league index.
    pub const fn has_any_price(&self) -> bool {
        self.greater_jeweller.is_some()
            || self.perfect_jeweller.is_some()
            || self.vaal_orb.is_some()
            || self.omen_of_corruption.is_some()
            || self.gemcutter_prism.is_some()
            || self.uncut_skill_gem_20.is_some()
    }
}

fn entry_buy_price(entry: &PriceIndexEntry) -> Option<f64> {
    entry
        .exchange_buy
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| entry.base_value.filter(|v| v.is_finite() && *v > 0.0))
}

fn find_price_linear(index: &PriceIndexResponse, names: &[&str]) -> Option<f64> {
    for name in names {
        let key = named_lookup_key(name);
        if let Some(price) = index
            .entries
            .iter()
            .find(|e| e.lookup_key == key)
            .and_then(entry_buy_price)
        {
            return Some(price);
        }
    }
    None
}

fn find_price_indexed(lookup: &PriceIndexLookup, names: &[&str]) -> Option<f64> {
    for name in names {
        let key = named_lookup_key(name);
        if let Some(price) = lookup.find_by_key(&key).and_then(entry_buy_price) {
            return Some(price);
        }
    }
    None
}

/// Extracts PoE 2 corruption currency & gem prices from a [`PriceIndexResponse`].
pub fn extract_live_prices(index: &PriceIndexResponse) -> LiveCorruptionPrices {
    LiveCorruptionPrices {
        base_unit: index.base_unit.clone(),
        divine_rate: index.divine_rate.filter(|r| r.is_finite() && *r > 0.0),
        greater_jeweller: find_price_linear(index, &["Greater Jeweller's Orb"]),
        perfect_jeweller: find_price_linear(index, &["Perfect Jeweller's Orb"]),
        vaal_orb: find_price_linear(index, &["Vaal Orb"]),
        omen_of_corruption: find_price_linear(index, &["Omen of Corruption"]),
        gemcutter_prism: find_price_linear(index, &["Gemcutter's Prism"]),
        uncut_skill_gem_20: find_price_linear(
            index,
            &["Uncut Skill Gem (Level 20)", "Uncut Skill Gem 20"],
        ),
    }
}

/// Extracts PoE 2 corruption currency & gem prices from an indexed [`PriceIndexLookup`] in O(1).
pub fn extract_live_prices_from_lookup(lookup: &PriceIndexLookup) -> LiveCorruptionPrices {
    let resp = lookup.response();
    LiveCorruptionPrices {
        base_unit: resp.base_unit.clone(),
        divine_rate: resp.divine_rate.filter(|r| r.is_finite() && *r > 0.0),
        greater_jeweller: find_price_indexed(lookup, &["Greater Jeweller's Orb"]),
        perfect_jeweller: find_price_indexed(lookup, &["Perfect Jeweller's Orb"]),
        vaal_orb: find_price_indexed(lookup, &["Vaal Orb"]),
        omen_of_corruption: find_price_indexed(lookup, &["Omen of Corruption"]),
        gemcutter_prism: find_price_indexed(lookup, &["Gemcutter's Prism"]),
        uncut_skill_gem_20: find_price_indexed(
            lookup,
            &["Uncut Skill Gem (Level 20)", "Uncut Skill Gem 20"],
        ),
    }
}

// Skill Gem Corruption - 5-Socket

/// Route identifier for obtaining a 5-socket PoE 2 skill gem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FiveSocketRouteId {
    /// Deterministic Perfect Jeweller's Orb (leaves gem uncorrupted).
    PerfectJeweller,
    /// Vaal a 4-socket gem (`1/8` for `+1 Socket`, `8` expected attempts).
    VaalFourSocket,
    /// Vaal a 4-socket gem with Omen of Corruption (`1/6` for `+1 Socket`, `6` expected attempts).
    VaalFourSocketOmen,
}

impl FiveSocketRouteId {
    const fn tie_rank(self) -> u8 {
        match self {
            Self::PerfectJeweller => 0,
            Self::VaalFourSocket => 1,
            Self::VaalFourSocketOmen => 2,
        }
    }
}

/// Inputs for comparing 5-socket skill gem crafting routes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GemFiveSocketInput {
    /// Acquisition cost of a base skill gem before sockets.
    pub base_gem: f64,
    /// Unit price of a Greater Jeweller's Orb (to reach 4 sockets).
    pub greater_jeweller: f64,
    /// Unit price of a Perfect Jeweller's Orb (deterministic 5th socket).
    pub perfect_jeweller: f64,
    /// Unit price of a Vaal Orb.
    pub vaal_orb: f64,
    /// Unit price of an Omen of Corruption.
    pub omen_of_corruption: f64,
    /// Unit price of a Gemcutter's Prism.
    pub gemcutter_prism: f64,
    /// When `true`, includes `4x Gemcutter's Prism` (`20%` quality) per attempt.
    pub include_quality: bool,
    /// Explicit immediate sale value recovered on a missed Vaal attempt (default `0.0`).
    pub salvage_miss: f64,
}

/// Evaluated metrics for one 5-socket skill gem route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiveSocketRoute {
    /// Stable route identifier.
    pub id: FiveSocketRouteId,
    /// Whether this route leaves the resulting 5-socket gem corrupted.
    pub corrupted_result: bool,
    /// Whether this route consumes an Omen of Corruption per attempt.
    pub uses_omen: bool,
    /// Per-attempt hit probability (`1.0`, `1/8`, or `1/6`).
    pub hit_probability: f64,
    /// Gross material cost spent on each attempt.
    pub cost_per_attempt: f64,
    /// Expected number of attempts (`1 / hit_probability`).
    pub expected_attempts: f64,
    /// Expected net total cost after subtracting expected miss salvage.
    pub expected_cost: f64,
    /// 95th-percentile attempts required (`1`, `23`, or `17`).
    pub p95_attempts: u64,
    /// 95th-percentile net streak budget (`p95 * cost_per_attempt - (p95 - 1) * salvage`).
    pub p95_budget: f64,
    /// Savings vs. deterministic Perfect Jeweller's Orb (`perfect - this`, signed).
    pub savings_vs_perfect: f64,
}

/// Full comparison of all three 5-socket skill gem routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemFiveSocketResult {
    /// Cost of one 4-socket Vaal attempt without Omen (`base + greater + quality + vaal`).
    pub attempt_cost_no_omen: f64,
    /// Quality cost per attempt (`4 * gemcutter_prism` when enabled, else `0.0`).
    pub quality_cost_per_attempt: f64,
    /// Exact Omen crossover price: `((attempt_cost_no_omen - salvage_miss) / 3).max(0)`.
    pub omen_crossover: f64,
    /// `true` when `omen_of_corruption < (attempt_cost_no_omen - salvage_miss) / 3`.
    pub omen_recommended: bool,
    /// Cheapest overall route.
    pub best: FiveSocketRoute,
    /// Deterministic Perfect Jeweller's baseline route.
    pub perfect: FiveSocketRoute,
    /// Expected savings of `best` over `perfect` (floored at `0.0`).
    pub savings_vs_perfect: f64,
    /// All three routes sorted cheapest expected cost first.
    pub routes: Vec<FiveSocketRoute>,
}

/// Evaluates all three 5-socket skill gem routes (Perfect Jeweller's, Vaal 4S, Vaal 4S + Omen).
pub fn evaluate_gem_five_socket(input: GemFiveSocketInput) -> GemFiveSocketResult {
    let quality_cost = if input.include_quality {
        f64::from(POE2_PRISMS_FOR_20Q) * input.gemcutter_prism
    } else {
        0.0
    };
    let four_socket_gem = input.base_gem + input.greater_jeweller + quality_cost;
    let attempt_no_omen = four_socket_gem + input.vaal_orb;
    let attempt_with_omen = attempt_no_omen + input.omen_of_corruption;
    // In PoE 2, Perfect Jeweller's Orb sets 5 sockets directly without requiring a Greater first.
    let perfect_cost = input.base_gem + input.perfect_jeweller + quality_cost;

    let raw_crossover = (attempt_no_omen - input.salvage_miss) / 3.0;
    let omen_crossover = raw_crossover.max(0.0);
    let omen_recommended = input.omen_of_corruption < raw_crossover;

    let build_vaal_route = |id: FiveSocketRouteId, uses_omen: bool, p: f64, attempt_cost: f64| {
        let exp_attempts = 1.0 / p;
        let exp_misses = (1.0 - p) / p;
        let expected_cost = exp_attempts * attempt_cost - exp_misses * input.salvage_miss;
        let p95 = p95_attempts(p);
        #[allow(clippy::cast_precision_loss)]
        let p95_budget =
            (p95 as f64) * attempt_cost - (p95.saturating_sub(1) as f64) * input.salvage_miss;
        FiveSocketRoute {
            id,
            corrupted_result: true,
            uses_omen,
            hit_probability: p,
            cost_per_attempt: attempt_cost,
            expected_attempts: exp_attempts,
            expected_cost,
            p95_attempts: p95,
            p95_budget,
            savings_vs_perfect: perfect_cost - expected_cost,
        }
    };

    let perfect = FiveSocketRoute {
        id: FiveSocketRouteId::PerfectJeweller,
        corrupted_result: false,
        uses_omen: false,
        hit_probability: 1.0,
        cost_per_attempt: perfect_cost,
        expected_attempts: 1.0,
        expected_cost: perfect_cost,
        p95_attempts: 1,
        p95_budget: perfect_cost,
        savings_vs_perfect: 0.0,
    };

    let vaal = build_vaal_route(
        FiveSocketRouteId::VaalFourSocket,
        false,
        GEM_HIT_PROB_NO_OMEN,
        attempt_no_omen,
    );
    let vaal_omen = build_vaal_route(
        FiveSocketRouteId::VaalFourSocketOmen,
        true,
        GEM_HIT_PROB_WITH_OMEN,
        attempt_with_omen,
    );

    let mut routes = vec![perfect.clone(), vaal, vaal_omen];
    routes.sort_by(|a, b| {
        a.expected_cost
            .total_cmp(&b.expected_cost)
            .then_with(|| a.id.tie_rank().cmp(&b.id.tie_rank()))
    });

    let best = routes[0].clone();
    let savings_vs_perfect = (perfect.expected_cost - best.expected_cost).max(0.0);

    GemFiveSocketResult {
        attempt_cost_no_omen: attempt_no_omen,
        quality_cost_per_attempt: quality_cost,
        omen_crossover,
        omen_recommended,
        best,
        perfect,
        savings_vs_perfect,
        routes,
    }
}

// Skill Gem Corruption - Level 21 (+ 5-Socket)

/// Route identifier for obtaining a Level 21 (5-socket) PoE 2 skill gem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level21RouteId {
    /// Early-Vaal a low-level 5-socket gem (No Omen), then apply `1x Uncut Lv 20` on the winner.
    EarlyVaal,
    /// Early-Vaal a low-level 5-socket gem with Omen, then apply `1x Uncut Lv 20` on the winner.
    EarlyVaalOmen,
    /// Direct-Vaal a Level 20 5-socket gem on every attempt (No Omen).
    DirectLv20,
    /// Direct-Vaal a Level 20 5-socket gem on every attempt with Omen.
    DirectLv20Omen,
}

impl Level21RouteId {
    const fn tie_rank(self) -> u8 {
        match self {
            Self::EarlyVaal => 0,
            Self::EarlyVaalOmen => 1,
            Self::DirectLv20 => 2,
            Self::DirectLv20Omen => 3,
        }
    }
}

/// Inputs for comparing Level 21 (+ 5-Socket) skill gem crafting routes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GemLevel21Input {
    /// Acquisition cost of a low-level base skill gem for early-Vaal attempts.
    pub base_gem: f64,
    /// Unit price of `Uncut Skill Gem (Level 20)`.
    pub uncut_lv20: f64,
    /// Unit price of a Greater Jeweller's Orb.
    pub greater_jeweller: f64,
    /// Unit price of a Perfect Jeweller's Orb (for 5-socket before corrupting).
    pub perfect_jeweller: f64,
    /// Unit price of a Vaal Orb.
    pub vaal_orb: f64,
    /// Unit price of an Omen of Corruption.
    pub omen_of_corruption: f64,
    /// Unit price of a Gemcutter's Prism.
    pub gemcutter_prism: f64,
    /// When `true`, includes `4x Gemcutter's Prism` (`20%` quality) per attempt.
    pub include_quality: bool,
    /// Explicit immediate sale value recovered on a missed Early-Vaal attempt (default `0.0`).
    pub salvage_miss: f64,
    /// Optional separate immediate sale value recovered on a missed Direct Lv 20
    /// Vaal attempt (defaults to `salvage_miss` when `None`).
    #[serde(default)]
    pub salvage_miss_direct: Option<f64>,
}

/// Evaluated metrics for one Level 21 (+ 5-Socket) skill gem route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Level21Route {
    /// Stable route identifier.
    pub id: Level21RouteId,
    /// Whether this route upgrades the surviving `+1 Level` gem once with `Uncut Lv 20`.
    pub is_early_vaal: bool,
    /// Whether this route consumes an Omen of Corruption per attempt.
    pub uses_omen: bool,
    /// Per-attempt `+1 Level` probability (`1/8` without Omen, `1/6` with Omen).
    pub hit_probability: f64,
    /// Gross material cost spent on each Vaal attempt.
    pub cost_per_attempt: f64,
    /// One-time post-hit upgrade cost (`uncut_lv20` for early-Vaal, `0.0` for direct-Vaal).
    pub post_hit_cost: f64,
    /// Expected number of Vaal attempts (`8.0` or `6.0`).
    pub expected_attempts: f64,
    /// Expected net total cost including post-hit upgrade and miss salvage.
    pub expected_cost: f64,
    /// 95th-percentile attempts required (`23` or `17`).
    pub p95_attempts: u64,
    /// 95th-percentile net streak budget including any post-hit upgrade.
    pub p95_budget: f64,
    /// Savings vs. the cheapest Direct-Vaal Lv 20 route (signed).
    pub savings_vs_direct: f64,
}

/// Full comparison of early-Vaal vs. direct-Vaal Level 21 (+ 5-Socket) routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemLevel21Result {
    /// Cost of one early-Vaal 5-socket attempt without Omen (`base + perfect + quality + vaal`).
    pub early_attempt_cost_no_omen: f64,
    /// Cost of one direct Lv 20 5-socket attempt without Omen (`uncut_lv20 + perfect + quality + vaal`).
    pub direct_attempt_cost_no_omen: f64,
    /// Quality cost per attempt (`4 * gemcutter_prism` when enabled, else `0.0`).
    pub quality_cost_per_attempt: f64,
    /// Exact Omen crossover price for early-Vaal (`((early_attempt_cost_no_omen - salvage) / 3).max(0)`).
    pub early_omen_crossover: f64,
    /// `true` when Omen beats No-Omen on the early-Vaal route.
    pub early_omen_recommended: bool,
    /// Exact Omen crossover price for direct Lv 20 (`((direct_attempt_cost_no_omen - salvage) / 3).max(0)`).
    pub direct_omen_crossover: f64,
    /// `true` when Omen beats No-Omen on the direct Lv 20 route.
    pub direct_omen_recommended: bool,
    /// Cheapest overall route.
    pub best: Level21Route,
    /// Cheapest of the two Direct-Vaal Lv 20 routes.
    pub best_direct: Level21Route,
    /// Expected savings of `best` over `best_direct` (floored at `0.0`).
    pub savings_vs_direct: f64,
    /// All four routes sorted cheapest expected cost first.
    pub routes: Vec<Level21Route>,
}

fn build_level21_route(
    id: Level21RouteId,
    is_early_vaal: bool,
    uses_omen: bool,
    hit_probability: f64,
    attempt_cost: f64,
    post_hit_cost: f64,
    salvage_miss: f64,
) -> Level21Route {
    let expected_attempts = 1.0 / hit_probability;
    let expected_misses = (1.0 - hit_probability) / hit_probability;
    let expected_cost =
        expected_attempts * attempt_cost - expected_misses * salvage_miss + post_hit_cost;
    let p95 = p95_attempts(hit_probability);
    #[allow(clippy::cast_precision_loss)]
    let p95_budget =
        (p95 as f64) * attempt_cost - (p95.saturating_sub(1) as f64) * salvage_miss + post_hit_cost;
    Level21Route {
        id,
        is_early_vaal,
        uses_omen,
        hit_probability,
        cost_per_attempt: attempt_cost,
        post_hit_cost,
        expected_attempts,
        expected_cost,
        p95_attempts: p95,
        p95_budget,
        savings_vs_direct: 0.0,
    }
}

/// Evaluates all four Level 21 (+ 5-Socket) skill gem routes:
/// early-Vaal low-level 5-socket (`+/- Omen`) + `1x Uncut Lv 20` on the winner vs.
/// direct-Vaal Level 20 5-socket (`+/- Omen`).
pub fn evaluate_gem_level_21(input: GemLevel21Input) -> GemLevel21Result {
    let quality_cost = if input.include_quality {
        f64::from(POE2_PRISMS_FOR_20Q) * input.gemcutter_prism
    } else {
        0.0
    };
    // Perfect Jeweller's Orb sets 5 sockets directly without a Greater Jeweller's prerequisite.
    let shared_5s_vaal = input.perfect_jeweller + quality_cost + input.vaal_orb;
    let early_attempt_no_omen = input.base_gem + shared_5s_vaal;
    let direct_attempt_no_omen = input.uncut_lv20 + shared_5s_vaal;
    let direct_salvage_miss = input.salvage_miss_direct.unwrap_or(input.salvage_miss);

    let raw_early_crossover = (early_attempt_no_omen - input.salvage_miss) / 3.0;
    let early_omen_crossover = raw_early_crossover.max(0.0);
    let early_omen_recommended = input.omen_of_corruption < raw_early_crossover;

    let raw_direct_crossover = (direct_attempt_no_omen - direct_salvage_miss) / 3.0;
    let direct_omen_crossover = raw_direct_crossover.max(0.0);
    let direct_omen_recommended = input.omen_of_corruption < raw_direct_crossover;

    let direct_no_omen = build_level21_route(
        Level21RouteId::DirectLv20,
        false,
        false,
        GEM_HIT_PROB_NO_OMEN,
        direct_attempt_no_omen,
        0.0,
        direct_salvage_miss,
    );
    let direct_omen = build_level21_route(
        Level21RouteId::DirectLv20Omen,
        false,
        true,
        GEM_HIT_PROB_WITH_OMEN,
        direct_attempt_no_omen + input.omen_of_corruption,
        0.0,
        direct_salvage_miss,
    );
    let best_direct = if direct_omen.expected_cost < direct_no_omen.expected_cost {
        direct_omen.clone()
    } else {
        direct_no_omen.clone()
    };
    let best_direct_cost = best_direct.expected_cost;

    let early_no_omen = build_level21_route(
        Level21RouteId::EarlyVaal,
        true,
        false,
        GEM_HIT_PROB_NO_OMEN,
        early_attempt_no_omen,
        input.uncut_lv20,
        input.salvage_miss,
    );
    let early_omen = build_level21_route(
        Level21RouteId::EarlyVaalOmen,
        true,
        true,
        GEM_HIT_PROB_WITH_OMEN,
        early_attempt_no_omen + input.omen_of_corruption,
        input.uncut_lv20,
        input.salvage_miss,
    );

    let mut routes = vec![early_no_omen, early_omen, direct_no_omen, direct_omen];
    for r in &mut routes {
        r.savings_vs_direct = best_direct_cost - r.expected_cost;
    }

    routes.sort_by(|a, b| {
        a.expected_cost
            .total_cmp(&b.expected_cost)
            .then_with(|| a.id.tie_rank().cmp(&b.id.tie_rank()))
    });

    let best = routes[0].clone();
    let savings_vs_direct = (best_direct_cost - best.expected_cost).max(0.0);

    GemLevel21Result {
        early_attempt_cost_no_omen: early_attempt_no_omen,
        direct_attempt_cost_no_omen: direct_attempt_no_omen,
        quality_cost_per_attempt: quality_cost,
        early_omen_crossover,
        early_omen_recommended,
        direct_omen_crossover,
        direct_omen_recommended,
        best,
        best_direct,
        savings_vs_direct,
        routes,
    }
}

// Unique Equipment Corruption EV

/// Vaal Orb outcome pool for a PoE 2 unique equipment slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UniqueCorruptionPool {
    /// Armours, Martial Weapons, Caster Weapons, Shields, Foci, and Talismans:
    /// 4 equal outcomes (`1/4` each) without Omen, 3 equal outcomes (`1/3` each) with Omen.
    FourWay,
    /// Rings, Amulets, Belts, and Quivers (no socket corruption outcome):
    /// 3 equal outcomes (`1/3` each) without Omen, 2 equal outcomes (`1/2` each) with Omen.
    ThreeWayJewellery,
}

impl UniqueCorruptionPool {
    /// Total equal outcomes on a raw Vaal Orb (`4` or `3`).
    pub const fn base_outcomes(self) -> u8 {
        match self {
            Self::FourWay => 4,
            Self::ThreeWayJewellery => 3,
        }
    }

    /// Active outcomes remaining when Omen of Corruption removes No Change (`3` or `2`).
    pub const fn omen_outcomes(self) -> u8 {
        self.base_outcomes() - 1
    }

    /// Maximum selectable target active outcomes (`3` for `FourWay`, `2` for `ThreeWayJewellery`).
    pub const fn max_targets(self) -> u8 {
        self.omen_outcomes()
    }

    /// Hit-rate multiplier granted by Omen of Corruption (`4/3` or `3/2`).
    pub const fn omen_hit_multiplier(self) -> f64 {
        match self {
            Self::FourWay => 4.0 / 3.0,
            Self::ThreeWayJewellery => 3.0 / 2.0,
        }
    }

    /// Short display label for compact UI badges.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::FourWay => "4-way",
            Self::ThreeWayJewellery => "3-way",
        }
    }

    /// Descriptive label for calculator controls.
    pub const fn label(self) -> &'static str {
        match self {
            Self::FourWay => "Armour / Weapon (4-Way)",
            Self::ThreeWayJewellery => "Jewellery (3-Way)",
        }
    }
}

/// Infers the PoE 2 [`UniqueCorruptionPool`] from an `Item Class:` string.
pub fn infer_pool_from_item_class(item_class: &str) -> Option<UniqueCorruptionPool> {
    match item_class.trim().to_ascii_lowercase().as_str() {
        "rings" | "ring" | "amulets" | "amulet" | "belts" | "belt" | "quivers" | "quiver" => {
            Some(UniqueCorruptionPool::ThreeWayJewellery)
        }
        "body armours"
        | "body armour"
        | "helmets"
        | "helmet"
        | "gloves"
        | "boots"
        | "shields"
        | "shield"
        | "tower shields"
        | "tower shield"
        | "crest shields"
        | "crest shield"
        | "targes"
        | "targe"
        | "bucklers"
        | "buckler"
        | "foci"
        | "focus"
        | "bows"
        | "bow"
        | "crossbows"
        | "crossbow"
        | "quarterstaves"
        | "quarterstaff"
        | "spears"
        | "spear"
        | "wands"
        | "wand"
        | "staves"
        | "staff"
        | "sceptres"
        | "sceptre"
        | "one hand swords"
        | "two hand swords"
        | "thrusting one hand swords"
        | "one hand axes"
        | "two hand axes"
        | "one hand maces"
        | "two hand maces"
        | "flails"
        | "flail"
        | "talismans"
        | "talisman"
        | "daggers"
        | "dagger"
        | "claws"
        | "claw"
        | "traps"
        | "trap" => Some(UniqueCorruptionPool::FourWay),
        _ => None,
    }
}

/// Infers the PoE 2 [`UniqueCorruptionPool`] for a parsed unique item.
///
/// Returns `None` for non-unique items and non-equipment uniques (flasks,
/// charms, jewels, tablets, etc.).
pub fn infer_unique_corruption_pool(item: &ParsedItem) -> Option<UniqueCorruptionPool> {
    if item.rarity != ItemRarity::Unique {
        return None;
    }
    if let Some(pool) = infer_pool_from_item_class(&item.item_class) {
        return Some(pool);
    }
    // Exclude non-equipment unique classes before falling back to defences/weapon stats.
    let cls = item.item_class.trim().to_ascii_lowercase();
    if cls.contains("jewel")
        || cls.contains("flask")
        || cls.contains("charm")
        || cls.contains("tablet")
        || cls.contains("waystone")
        || cls.contains("map")
    {
        return None;
    }
    if item.defences.is_some() || item.weapon.is_some() {
        return Some(UniqueCorruptionPool::FourWay);
    }
    None
}

/// Inputs for evaluating PoE 2 unique equipment Vaal vs. Vaal + Omen EV.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UniqueCorruptionInput {
    /// Corruption outcome pool (`FourWay` or `ThreeWayJewellery`).
    pub pool: UniqueCorruptionPool,
    /// Number of target active outcomes counted as a hit (`1..=3` for `FourWay`, `1..=2` for `ThreeWayJewellery`).
    pub target_outcomes: u8,
    /// Unit acquisition cost of the uncorrupted unique item.
    pub base_unique: f64,
    /// Unit price of a Vaal Orb.
    pub vaal_orb: f64,
    /// Unit price of an Omen of Corruption.
    pub omen_of_corruption: f64,
    /// Explicit immediate sale value recovered on a missed Vaal attempt (default `0.0`).
    pub salvage_miss: f64,
    /// Optional expected sale price of a hit unique (enables EV profit and ROI).
    pub expected_hit_sale: Option<f64>,
}

/// Evaluated metrics for one unique corruption strategy (Raw Vaal or Vaal + Omen).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniqueCorruptionMethod {
    /// `true` for Vaal + Omen of Corruption, `false` for Raw Vaal Orb.
    pub uses_omen: bool,
    /// Per-attempt hit probability (`k / N` or `k / (N - 1)`).
    pub hit_probability: f64,
    /// Gross cost spent per Vaal attempt (`B + V + O_used`).
    pub cost_per_attempt: f64,
    /// Expected attempts per hit (`1 / p`).
    pub expected_attempts: f64,
    /// Expected net cost per hit (= break-even sale price).
    pub expected_cost_per_hit: f64,
    /// 95th-percentile attempts required (`1` when `p >= 1.0`).
    pub p95_attempts: u64,
    /// 95th-percentile net streak cost (`p95 * cost_per_attempt - (p95 - 1) * salvage`).
    pub p95_streak_cost: f64,
    /// Expected profit per hit (`hit_sale - expected_cost_per_hit`), when `expected_hit_sale` is set.
    pub ev_profit_per_hit: Option<f64>,
    /// Expected profit per single Vaal attempt (`p * hit_sale + (1 - p) * salvage - cost_per_attempt`).
    pub ev_profit_per_attempt: Option<f64>,
    /// Return on expected net cost per hit (`ev_profit_per_hit / expected_cost_per_hit`).
    pub roi: Option<f64>,
}

/// Full PoE 2 unique Vaal vs. Omen EV evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniqueCorruptionResult {
    /// Outcome pool evaluated.
    pub pool: UniqueCorruptionPool,
    /// Clamped number of target active outcomes (`1..=pool.max_targets()`).
    pub target_outcomes: u8,
    /// Raw Vaal Orb strategy evaluation.
    pub without_omen: UniqueCorruptionMethod,
    /// Vaal Orb + Omen of Corruption strategy evaluation.
    pub with_omen: UniqueCorruptionMethod,
    /// `true` when `omen_of_corruption < (base_unique + vaal_orb - salvage_miss) / (N - 1)`.
    pub omen_recommended: bool,
    /// Exact Omen crossover threshold (`((base_unique + vaal_orb - salvage_miss) / (N - 1)).max(0)`).
    pub omen_crossover: f64,
    /// Signed expected savings per hit from using Omen (`without_omen.expected_cost_per_hit - with_omen.expected_cost_per_hit`).
    /// Positive = Omen saves currency per hit; negative = Omen loses currency per hit.
    pub omen_savings_per_hit: f64,
    /// Hit-rate multiplier granted by Omen (`4/3` for `FourWay`, `3/2` for `ThreeWayJewellery`).
    pub omen_hit_multiplier: f64,
}

impl UniqueCorruptionResult {
    /// Returns the lower-cost strategy (`with_omen` when `omen_recommended`, else `without_omen`).
    pub const fn best(&self) -> &UniqueCorruptionMethod {
        if self.omen_recommended {
            &self.with_omen
        } else {
            &self.without_omen
        }
    }
}

/// Evaluates PoE 2 unique equipment Vaal vs. Vaal + Omen EV, break-even sale price,
/// exact Omen crossover threshold, P95 streak cost, and optional hit-sale EV profit.
pub fn evaluate_unique_corruption(input: UniqueCorruptionInput) -> UniqueCorruptionResult {
    let k = input.target_outcomes.clamp(1, input.pool.max_targets());
    let n = f64::from(input.pool.base_outcomes());
    let n_omen = f64::from(input.pool.omen_outcomes());

    let p_no_omen = f64::from(k) / n;
    let p_omen = f64::from(k) / n_omen;

    let attempt_no_omen = input.base_unique + input.vaal_orb;
    let attempt_with_omen = attempt_no_omen + input.omen_of_corruption;

    let raw_crossover = (attempt_no_omen - input.salvage_miss) / n_omen;
    let omen_crossover = raw_crossover.max(0.0);
    let omen_recommended = input.omen_of_corruption < raw_crossover;

    let eval_method = |uses_omen: bool, p: f64, cost_per_attempt: f64| {
        let expected_attempts = 1.0 / p;
        let expected_misses = (1.0 - p) / p;
        let expected_cost_per_hit =
            expected_attempts * cost_per_attempt - expected_misses * input.salvage_miss;
        let p95 = p95_attempts(p);
        #[allow(clippy::cast_precision_loss)]
        let p95_streak_cost =
            (p95 as f64) * cost_per_attempt - (p95.saturating_sub(1) as f64) * input.salvage_miss;

        let (ev_profit_per_hit, ev_profit_per_attempt, roi) =
            if let Some(sale) = input.expected_hit_sale {
                let profit_hit = sale - expected_cost_per_hit;
                let profit_attempt = p * sale + (1.0 - p) * input.salvage_miss - cost_per_attempt;
                let roi_val = if expected_cost_per_hit > 0.0 {
                    Some(profit_hit / expected_cost_per_hit)
                } else {
                    None
                };
                (Some(profit_hit), Some(profit_attempt), roi_val)
            } else {
                (None, None, None)
            };

        UniqueCorruptionMethod {
            uses_omen,
            hit_probability: p,
            cost_per_attempt,
            expected_attempts,
            expected_cost_per_hit,
            p95_attempts: p95,
            p95_streak_cost,
            ev_profit_per_hit,
            ev_profit_per_attempt,
            roi,
        }
    };

    let without_omen = eval_method(false, p_no_omen, attempt_no_omen);
    let with_omen = eval_method(true, p_omen, attempt_with_omen);
    let omen_savings_per_hit = without_omen.expected_cost_per_hit - with_omen.expected_cost_per_hit;

    UniqueCorruptionResult {
        pool: input.pool,
        target_outcomes: k,
        without_omen,
        with_omen,
        omen_recommended,
        omen_crossover,
        omen_savings_per_hit,
        omen_hit_multiplier: input.pool.omen_hit_multiplier(),
    }
}

/// Compact Price Check Vaal / Omen EV readout for an uncorrupted PoE 2 unique.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceCheckUniqueVaalHook {
    /// Unique item display name.
    pub item_name: String,
    /// Inferred slot corruption pool (`FourWay` or `ThreeWayJewellery`).
    pub pool: UniqueCorruptionPool,
    /// Effective uncorrupted unique price in `base_unit`.
    pub base_price: f64,
    /// Live evaluation at `k = 1`, `salvage = 0`, when live Vaal & Omen prices are known.
    pub evaluation: Option<UniqueCorruptionResult>,
}

/// Evaluates whether `item` qualifies for the inline PoE 2 Unique Vaal / Omen EV
/// Price Check readout.
///
/// - Requires an uncorrupted, non-mirrored PoE 2 unique with an equipment
///   [`UniqueCorruptionPool`] and positive finite `base_price`.
/// - When `min_divine_value` is `Some(threshold)` (e.g. `Some(1.0)` for the
///   floating Price Check overlay), additionally requires `divine_rate` to be
///   known and `base_price / divine_rate >= threshold`.
/// - When `require_live_currencies` is `true` (overlay), returns `None` unless
///   both `Vaal Orb` and `Omen of Corruption` live prices are available.
pub fn evaluate_price_check_unique_hook(
    item: &ParsedItem,
    base_price: f64,
    live_prices: Option<&LiveCorruptionPrices>,
    min_divine_value: Option<f64>,
    require_live_currencies: bool,
) -> Option<PriceCheckUniqueVaalHook> {
    if item.rarity != ItemRarity::Unique
        || item.has_flag(ItemFlag::Unidentified)
        || item.has_flag(ItemFlag::Corrupted)
        || item.has_flag(ItemFlag::Mirrored)
        || item.has_flag(ItemFlag::Sanctified)
        || !base_price.is_finite()
        || base_price <= 0.0
    {
        return None;
    }
    let pool = infer_unique_corruption_pool(item)?;

    if let Some(min_div) = min_divine_value {
        let dr = live_prices.and_then(|p| p.divine_rate)?;
        if !dr.is_finite() || dr <= 0.0 || (base_price / dr) < min_div {
            return None;
        }
    }

    let evaluation = live_prices.and_then(|p| {
        let vaal = p.vaal_orb?;
        let omen = p.omen_of_corruption?;
        Some(evaluate_unique_corruption(UniqueCorruptionInput {
            pool,
            target_outcomes: 1,
            base_unique: base_price,
            vaal_orb: vaal,
            omen_of_corruption: omen,
            salvage_miss: 0.0,
            expected_hit_sale: None,
        }))
    });

    if require_live_currencies && evaluation.is_none() {
        return None;
    }

    Some(PriceCheckUniqueVaalHook {
        item_name: item.name.clone(),
        pool,
        base_price,
        evaluation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Game;
    use crate::item_parser::parse_item_text;

    fn approx_eq(a: f64, b: f64) {
        assert!((a - b).abs() < 1.0e-9, "expected {a} ≈ {b}");
    }

    #[test]
    fn p95_attempts_matches_exact_geometric_cdf() {
        assert_eq!(p95_attempts(1.0), 1);
        assert_eq!(p95_attempts(1.5), 1);
        assert_eq!(p95_attempts(0.0), 0);
        assert_eq!(p95_attempts(-0.1), 0);
        assert_eq!(p95_attempts(GEM_HIT_PROB_NO_OMEN), 23);
        assert_eq!(p95_attempts(GEM_HIT_PROB_WITH_OMEN), 17);
        assert_eq!(p95_attempts(0.25), 11);
        assert_eq!(p95_attempts(1.0 / 3.0), 8);
        assert_eq!(p95_attempts(0.5), 5);
        assert_eq!(p95_attempts(2.0 / 3.0), 3);
        assert_eq!(p95_attempts(0.75), 3);
    }

    #[test]
    fn five_socket_routes_omen_crossover_and_savings_are_exact() {
        // Attempt without Omen = base(5) + greater(20) + vaal(5) = 30.
        // Salvage = 0 -> exact Omen crossover = 30 / 3 = 10.
        // At Omen = 8 (< 10): Vaal + Omen = 6 * 38 = 228 < Vaal = 8 * 30 = 240.
        // Perfect Jeweller sets 5S directly (no Greater): 5 + 300 = 305.
        let res = evaluate_gem_five_socket(GemFiveSocketInput {
            base_gem: 5.0,
            greater_jeweller: 20.0,
            perfect_jeweller: 300.0,
            vaal_orb: 5.0,
            omen_of_corruption: 8.0,
            gemcutter_prism: 4.0,
            include_quality: false,
            salvage_miss: 0.0,
        });

        approx_eq(res.attempt_cost_no_omen, 30.0);
        approx_eq(res.omen_crossover, 10.0);
        assert!(res.omen_recommended);
        assert_eq!(res.best.id, FiveSocketRouteId::VaalFourSocketOmen);
        approx_eq(res.best.expected_attempts, 6.0);
        approx_eq(res.best.expected_cost, 228.0);
        assert_eq!(res.best.p95_attempts, 17);
        approx_eq(res.best.p95_budget, 17.0 * 38.0);
        approx_eq(res.perfect.expected_cost, 305.0);
        approx_eq(res.savings_vs_perfect, 77.0);

        // At exact Omen == crossover (10.0): Vaal == Vaal+Omen == 240; tie breaks to simpler Vaal.
        let tie = evaluate_gem_five_socket(GemFiveSocketInput {
            base_gem: 5.0,
            greater_jeweller: 20.0,
            perfect_jeweller: 300.0,
            vaal_orb: 5.0,
            omen_of_corruption: 10.0,
            gemcutter_prism: 4.0,
            include_quality: false,
            salvage_miss: 0.0,
        });
        assert!(!tie.omen_recommended);
        assert_eq!(tie.best.id, FiveSocketRouteId::VaalFourSocket);
        approx_eq(tie.best.expected_cost, 240.0);
        assert_eq!(tie.best.p95_attempts, 23);
        approx_eq(tie.best.p95_budget, 23.0 * 30.0);

        // With salvage = 6 and quality = true (+16):
        // attempt_no_omen = 5 + 20 + 16 + 5 = 46; crossover = (46 - 6) / 3 = 40/3.
        // Perfect = 5 + 20 + 16 + 100 = 141 -> cheaper than Vaal (8*46 - 7*6 = 326).
        let cheap_perfect = evaluate_gem_five_socket(GemFiveSocketInput {
            base_gem: 5.0,
            greater_jeweller: 20.0,
            perfect_jeweller: 100.0,
            vaal_orb: 5.0,
            omen_of_corruption: 15.0,
            gemcutter_prism: 4.0,
            include_quality: true,
            salvage_miss: 6.0,
        });
        approx_eq(cheap_perfect.quality_cost_per_attempt, 16.0);
        approx_eq(cheap_perfect.attempt_cost_no_omen, 46.0);
        approx_eq(cheap_perfect.omen_crossover, 40.0 / 3.0);
        assert!(!cheap_perfect.omen_recommended);
        assert_eq!(cheap_perfect.best.id, FiveSocketRouteId::PerfectJeweller);
        assert!(!cheap_perfect.best.corrupted_result);
        approx_eq(cheap_perfect.savings_vs_perfect, 0.0);
    }

    #[test]
    fn level_21_early_vaal_applies_uncut_lv20_once_and_beats_direct_vaal() {
        // Perfect sets 5S directly (no Greater Jeweller's prerequisite):
        // Early attempt (no omen) = base(2) + perfect(200) + quality(4*5=20) + vaal(3) = 225.
        // Early Omen crossover = (225 - 30) / 3 = 65.
        // Omen = 50 (< 65) -> Early + Omen wins!
        // Early + Omen = 6 * (225 + 50) - 5 * 30 + uncut_lv20(180) = 1650 - 150 + 180 = 1680.
        // Direct attempt (no omen) = uncut_lv20(180) + 200 + 20 + 3 = 403.
        // Direct + Omen = 6 * (403 + 50) - 5 * 30 = 2718 - 150 = 2568.
        // Savings vs best direct = 2568 - 1680 = 888.
        let res = evaluate_gem_level_21(GemLevel21Input {
            base_gem: 2.0,
            uncut_lv20: 180.0,
            greater_jeweller: 15.0,
            perfect_jeweller: 200.0,
            vaal_orb: 3.0,
            omen_of_corruption: 50.0,
            gemcutter_prism: 5.0,
            include_quality: true,
            salvage_miss: 30.0,
            salvage_miss_direct: None,
        });

        approx_eq(res.early_attempt_cost_no_omen, 225.0);
        approx_eq(res.direct_attempt_cost_no_omen, 403.0);
        approx_eq(res.early_omen_crossover, 65.0);
        assert!(res.early_omen_recommended);
        approx_eq(res.direct_omen_crossover, (403.0 - 30.0) / 3.0);
        assert!(res.direct_omen_recommended);

        assert_eq!(res.best.id, Level21RouteId::EarlyVaalOmen);
        assert!(res.best.is_early_vaal);
        approx_eq(res.best.post_hit_cost, 180.0);
        approx_eq(res.best.expected_cost, 1680.0);
        assert_eq!(res.best.p95_attempts, 17);
        approx_eq(res.best.p95_budget, 17.0 * 275.0 - 16.0 * 30.0 + 180.0);

        assert_eq!(res.best_direct.id, Level21RouteId::DirectLv20Omen);
        approx_eq(res.best_direct.expected_cost, 2568.0);
        approx_eq(res.savings_vs_direct, 888.0);
    }

    #[test]
    fn unique_four_way_and_three_way_jewellery_math_is_exact() {
        // FourWay: B = 100, V = 2, S = 12, O = 25.
        // Crossover = (100 + 2 - 12) / 3 = 30. Since 25 < 30 -> Omen wins for ALL k in 1..=3.
        for k in 1u8..=3u8 {
            let res = evaluate_unique_corruption(UniqueCorruptionInput {
                pool: UniqueCorruptionPool::FourWay,
                target_outcomes: k,
                base_unique: 100.0,
                vaal_orb: 2.0,
                omen_of_corruption: 25.0,
                salvage_miss: 12.0,
                expected_hit_sale: Some(400.0),
            });
            assert_eq!(res.target_outcomes, k);
            approx_eq(res.omen_crossover, 30.0);
            assert!(res.omen_recommended);
            approx_eq(res.omen_hit_multiplier, 4.0 / 3.0);

            let p_no = f64::from(k) / 4.0;
            let p_om = f64::from(k) / 3.0;
            approx_eq(res.without_omen.hit_probability, p_no);
            approx_eq(res.with_omen.hit_probability, p_om);
            let exp_no = 102.0 / p_no - ((1.0 - p_no) / p_no) * 12.0;
            let exp_om = 127.0 / p_om - ((1.0 - p_om) / p_om) * 12.0;
            approx_eq(res.without_omen.expected_cost_per_hit, exp_no);
            approx_eq(res.with_omen.expected_cost_per_hit, exp_om);
            approx_eq(res.omen_savings_per_hit, exp_no - exp_om);
            // EV profit per attempt == p * EV profit per hit.
            approx_eq(
                res.with_omen.ev_profit_per_attempt.unwrap(),
                p_om * res.with_omen.ev_profit_per_hit.unwrap(),
            );
            if k == 3 {
                // Guaranteed hit with Omen (p = 1.0).
                assert_eq!(res.with_omen.p95_attempts, 1);
                approx_eq(res.with_omen.p95_streak_cost, 127.0);
            }
        }

        // ThreeWayJewellery: B = 80, V = 2, S = 10, O = 40.
        // Crossover = (80 + 2 - 10) / 2 = 36. Since 40 > 36 -> Raw Vaal wins!
        let jw = evaluate_unique_corruption(UniqueCorruptionInput {
            pool: UniqueCorruptionPool::ThreeWayJewellery,
            target_outcomes: 2,
            base_unique: 80.0,
            vaal_orb: 2.0,
            omen_of_corruption: 40.0,
            salvage_miss: 10.0,
            expected_hit_sale: None,
        });
        approx_eq(jw.omen_crossover, 36.0);
        assert!(!jw.omen_recommended);
        assert!(jw.omen_savings_per_hit < 0.0);
        assert!(!jw.best().uses_omen);
        assert_eq!(jw.with_omen.p95_attempts, 1);
        approx_eq(jw.with_omen.hit_probability, 1.0);
        approx_eq(jw.with_omen.expected_cost_per_hit, 122.0);
        assert_eq!(jw.without_omen.p95_attempts, 3);
        approx_eq(jw.without_omen.expected_cost_per_hit, 82.0 * 1.5 - 5.0);
        assert!(jw.without_omen.ev_profit_per_hit.is_none());
    }

    #[test]
    fn infers_unique_corruption_pools_and_filters_price_check_hook() {
        let ring = parse_item_text(
            "Item Class: Rings\nRarity: Unique\nDream Fragments\nSapphire Ring\n--------\nItem Level: 80",
        )
        .unwrap();
        let armour = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nTemporalis\nSilk Robe\n--------\nEnergy Shield: 200\n--------\nItem Level: 82",
        )
        .unwrap();
        let focus = parse_item_text(
            "Item Class: Foci\nRarity: Unique\nRathpith Globe\nSacred Focus\n--------\nItem Level: 80",
        )
        .unwrap();
        let corrupted_ring = parse_item_text(
            "Item Class: Rings\nRarity: Unique\nDream Fragments\nSapphire Ring\n--------\nCorrupted",
        )
        .unwrap();
        let rare_helmet = parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nBramble Crown\nHubris Circlet\n--------\nItem Level: 84",
        )
        .unwrap();
        let jewel = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nControlled Metamorphosis\nDiamond\n--------\nItem Level: 80",
        )
        .unwrap();

        assert_eq!(
            infer_unique_corruption_pool(&ring),
            Some(UniqueCorruptionPool::ThreeWayJewellery)
        );
        assert_eq!(
            infer_unique_corruption_pool(&armour),
            Some(UniqueCorruptionPool::FourWay)
        );
        assert_eq!(
            infer_unique_corruption_pool(&focus),
            Some(UniqueCorruptionPool::FourWay)
        );
        assert_eq!(infer_unique_corruption_pool(&rare_helmet), None);
        assert_eq!(infer_unique_corruption_pool(&jewel), None);

        let live = LiveCorruptionPrices {
            base_unit: "ex".to_owned(),
            divine_rate: Some(100.0),
            greater_jeweller: Some(15.0),
            perfect_jeweller: Some(250.0),
            vaal_orb: Some(2.0),
            omen_of_corruption: Some(40.0),
            gemcutter_prism: Some(4.0),
            uncut_skill_gem_20: Some(180.0),
        };

        // Overlay requires >= 1 Div (100 ex): 50 ex ring is hidden on overlay, shown on Workbench.
        assert!(
            evaluate_price_check_unique_hook(&ring, 50.0, Some(&live), Some(1.0), true).is_none()
        );
        let wb_cheap =
            evaluate_price_check_unique_hook(&ring, 50.0, Some(&live), None, false).unwrap();
        assert_eq!(wb_cheap.pool, UniqueCorruptionPool::ThreeWayJewellery);
        assert!(!wb_cheap.evaluation.as_ref().unwrap().omen_recommended);

        // 150 ex (1.5 Div) ring shows on overlay with Omen recommended (crossover = 152/2 = 76 > 40).
        let ov_expensive =
            evaluate_price_check_unique_hook(&ring, 150.0, Some(&live), Some(1.0), true).unwrap();
        assert!(ov_expensive.evaluation.as_ref().unwrap().omen_recommended);
        approx_eq(
            ov_expensive.evaluation.as_ref().unwrap().omen_crossover,
            76.0,
        );

        // Corrupted unique is never eligible.
        assert!(
            evaluate_price_check_unique_hook(&corrupted_ring, 500.0, Some(&live), None, false)
                .is_none()
        );
    }

    #[test]
    fn extracts_live_corruption_prices_from_price_index() {
        let mk = |name: &str, buy: Option<f64>, base: Option<f64>| PriceIndexEntry {
            lookup_key: named_lookup_key(name),
            display_name: name.to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: base,
            divine_value: None,
            exchange_buy: buy,
            exchange_sell: None,
            listings: None,
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let resp = PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(120.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: None,
            entries: vec![
                mk("Greater Jeweller's Orb", Some(18.5), Some(18.0)),
                mk("Perfect Jeweller's Orb", Some(280.0), Some(275.0)),
                mk("Vaal Orb", Some(2.5), Some(2.4)),
                mk("Omen of Corruption", Some(45.0), Some(44.0)),
                mk("Gemcutter's Prism", None, Some(6.0)),
                mk("Uncut Skill Gem (Level 20)", Some(210.0), Some(205.0)),
            ],
        };

        let linear = extract_live_prices(&resp);
        let lookup = PriceIndexLookup::from_response(resp);
        let indexed = extract_live_prices_from_lookup(&lookup);
        assert_eq!(linear, indexed);
        assert!(linear.has_any_price());
        assert_eq!(linear.base_unit, "ex");
        assert_eq!(linear.divine_rate, Some(120.0));
        assert_eq!(linear.greater_jeweller, Some(18.5));
        assert_eq!(linear.perfect_jeweller, Some(280.0));
        assert_eq!(linear.vaal_orb, Some(2.5));
        assert_eq!(linear.omen_of_corruption, Some(45.0));
        assert_eq!(linear.gemcutter_prism, Some(6.0));
        assert_eq!(linear.uncut_skill_gem_20, Some(210.0));
    }

    #[test]
    fn pools_unid_guard_and_split_level21_salvage_are_accurate() {
        // Quivers are 3-way (no sockets); Talismans and shield subclasses are 4-way.
        assert_eq!(
            infer_pool_from_item_class("Quivers"),
            Some(UniqueCorruptionPool::ThreeWayJewellery)
        );
        for cls in ["Tower Shields", "Crest Shields", "Targes", "Talismans"] {
            assert_eq!(
                infer_pool_from_item_class(cls),
                Some(UniqueCorruptionPool::FourWay),
                "expected FourWay for {cls}"
            );
        }

        // Unidentified unique must not trigger the PoE 2 unique corruption hook.
        let unid_ring = parse_item_text(
            "Item Class: Rings\nRarity: Unique\nSapphire Ring\n--------\nItem Level: 80\n--------\nUnidentified",
        )
        .unwrap();
        assert!(evaluate_price_check_unique_hook(&unid_ring, 500.0, None, None, false).is_none());

        // Separate Direct Lv 20 salvage applies only to Direct Lv 20 routes.
        let split = evaluate_gem_level_21(GemLevel21Input {
            base_gem: 2.0,
            uncut_lv20: 180.0,
            greater_jeweller: 15.0,
            perfect_jeweller: 200.0,
            vaal_orb: 3.0,
            omen_of_corruption: 50.0,
            gemcutter_prism: 5.0,
            include_quality: false,
            salvage_miss: 10.0,
            salvage_miss_direct: Some(120.0),
        });
        approx_eq(split.early_omen_crossover, (205.0 - 10.0) / 3.0);
        approx_eq(split.direct_omen_crossover, (383.0 - 120.0) / 3.0);
    }
}

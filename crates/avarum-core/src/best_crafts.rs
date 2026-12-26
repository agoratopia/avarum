//! Unified `Best Crafts` board wire DTOs, filters, and canonical game venue/provider catalogs.

use serde::{Deserialize, Serialize};

use crate::pricing::{DivineWorth, PricingCurrency};
use crate::quotes::{BookVelocity, GoldCost};
use crate::{Game, ItemKey, Venue};

/// Kind of evaluated craft row on the unified `Best Crafts` board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraftKind {
    /// Deterministic conversion/upgrade/6-link/quality/Brambleback craft.
    Deterministic,
    /// Stochastic reroll/corruption/chain craft.
    Stochastic,
    /// Forward-compatibility fallback for craft kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Market execution venue for buying inputs and selling outcomes of a craft.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraftVenue {
    /// Every input, auxiliary consumable, and outcome executes on the Currency Exchange.
    InstantCx,
    /// At least one input, auxiliary consumable, or outcome requires trade-site / poe.ninja pricing.
    #[default]
    TradeSite,
    /// Forward-compatibility fallback for market venues added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Market provenance for one trade leg (buy or sell) of a craft.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftMarket {
    /// Trade execution venue (`Exchange` for Currency Exchange, `TradeSite` for poe.ninja / trade site).
    pub venue: Venue,
    /// Native pricing currency of the CX market (`Chaos` / `Divine` / `Exalted`), if priced on CX.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<PricingCurrency>,
    /// Surrogate CX market ID (`cx_markets.id`) for deep-linking into Exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// Settlement currency when live taker FX conversion bridged `currency` into `settlement`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<PricingCurrency>,
    /// Native unit price in `currency` on the underlying CX market (before FX conversion).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_price: Option<f64>,
}

/// One itemized auxiliary consumable required (or conditionally expected) per craft execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftAuxItem {
    /// Underlying item key.
    pub item: ItemKey,
    /// Resolved human-readable display name.
    pub name: String,
    /// Quantity consumed per execution (fractional when `expected` is `true`).
    pub qty: f64,
    /// `true` when `qty` is a conditional expected quantity (e.g. Doryani temples).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expected: bool,
    /// Unit cost in the board's base pricing currency.
    pub unit_cost: f64,
    /// Total cost (`qty * unit_cost`) in the board's base pricing currency.
    pub total_cost: f64,
    /// Native pricing currency of the CX market backing this material, if priced on CX.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_currency: Option<PricingCurrency>,
    /// Surrogate CX market ID (`cx_markets.id`) when priced on CX.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
}

/// One ordered atomic step inside a multi-step (`depth > 1`) craft chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftChainStep {
    /// Atomic step action label.
    pub label: String,
    /// Provider ID that emitted this atomic step.
    pub provider: String,
    /// Execution venue for this step.
    pub venue: Venue,
    /// Input item key.
    pub from: ItemKey,
    /// Resolved input display name.
    pub from_name: String,
    /// Scaled input quantity consumed per execution of the composed chain.
    pub ratio: u32,
    /// Output item key (`None` for a terminal stochastic step).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<ItemKey>,
    /// Resolved output display name (`None` for a terminal stochastic step).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_name: Option<String>,
    /// Scaled output quantity produced per execution of the composed chain.
    pub out_qty: u32,
    /// Auxiliary materials consumed specifically by this step (scaled to chain execution).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aux: Vec<CraftAuxItem>,
}

/// One evaluated craft opportunity normalized into the game's base pricing currency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftRow {
    /// Stable identifier for this step or discovered chain.
    pub id: String,
    /// Concise human-readable action label.
    pub label: String,
    /// Provider IDs that contributed to this craft.
    #[serde(default)]
    pub providers: Vec<String>,
    /// Execution venues touched by this craft.
    #[serde(default)]
    pub venues: Vec<Venue>,
    /// Primary execution venue.
    pub venue: Venue,
    /// Market execution venue (`instant_cx` vs `trade_site`).
    #[serde(default)]
    pub execution_venue: CraftVenue,
    /// Deterministic vs stochastic craft.
    pub kind: CraftKind,
    /// Number of atomic steps composed (`> 1` for discovered chains).
    pub depth: usize,
    /// Input item.
    pub from: ItemKey,
    /// Resolved human-readable display name for `from`.
    #[serde(default)]
    pub from_name: String,
    /// Input quantity consumed per execution.
    pub ratio: u32,
    /// Output item (for deterministic crafts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<ItemKey>,
    /// Resolved human-readable display name for `to` (for deterministic crafts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_name: Option<String>,
    /// Output quantity produced per execution (for deterministic crafts).
    pub out_qty: u32,
    /// Primary input purchase cost (`ratio * buy_unit_cost`) in base pricing currency,
    /// excluding auxiliary materials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_cost: Option<f64>,
    /// Total cost per execution in base pricing currency (`Chaos` or `Exalted`).
    pub cost: f64,
    /// Expected/deterministic sale value per execution in base pricing currency.
    pub value: f64,
    /// Net profit per execution (`value - cost`) in base pricing currency.
    pub profit: f64,
    /// Relative margin (`profit / cost`, `0.0` when `cost <= 0`).
    pub margin: f64,
    /// Executable discrete runs within liquidity/budget cap (if capped by exchange liquidity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_runs: Option<u64>,
    /// Pass profit in base pricing currency (`pass_runs * profit`), if liquidity-capped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_profit: Option<f64>,
    /// Probability of beating or matching `cost` (`1.0` for profitable deterministic crafts).
    pub pay_chance: f64,
    /// `true` when one paying stochastic outcome carries `> 50%` of expected value.
    #[serde(default)]
    pub lottery: bool,
    /// Estimated Currency Exchange gold cost and profit per 10k gold in base currency.
    #[serde(default)]
    pub gold: GoldCost,
    /// Trailing 24h order-book turnover velocity and queue-clear fill-time estimate
    /// across the craft's Currency Exchange legs (`None` for trade-site crafts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<BookVelocity>,
    /// Estimated profit per hour in base pricing currency (`pass_profit / velocity.round_trip_hours`),
    /// respecting capital budget and CX liquidity caps (`None` for trade-site or unexecutable crafts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_profit_per_hour: Option<f64>,
    /// `true` when any input, output, or `>= 25%` of stochastic EV relies on thin prices.
    #[serde(default)]
    pub thin: bool,
    /// Itemized auxiliary materials consumed per execution (fixed + conditional expected).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aux: Vec<CraftAuxItem>,
    /// Ordered atomic steps for composed multi-step chains (`depth > 1`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<CraftChainStep>,
    /// Buy-leg market provenance (CX currency + `market_id`, or `TradeSite`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_market: Option<CraftMarket>,
    /// Sell-leg market provenance (CX currency + `market_id`, or `TradeSite`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sell_market: Option<CraftMarket>,
    /// Terse prerequisite tags required to execute this craft (e.g. `"ilvl 50+"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requirements: Vec<String>,
    /// Multi-variant `[floor, max]` sale price range in base currency when a unique
    /// reward is valued at its guaranteed floor and variants have meaningful spread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_range: Option<(f64, f64)>,
}

/// Filter options for `Best Crafts` board evaluation.
///
/// When `venues` or `providers` is non-empty, atomic steps are restricted to
/// those venues/providers before chain discovery so every returned craft or
/// chain is executable using only the requested venues/providers and cannot be
/// pruned by excluded venues.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BestCraftsFilter {
    /// Optional venue allow-list (empty = all venues).
    pub venues: Vec<Venue>,
    /// Optional provider ID allow-list (empty = all providers).
    pub providers: Vec<String>,
    /// Optional capital budget in the game's base pricing currency (`Chaos` or `Exalted`).
    pub budget: Option<f64>,
    /// Maximum chain discovery depth (`None` uses the engine default depth of `5`).
    pub max_depth: Option<usize>,
    /// Whether to include thin crafts (default `true`; thin crafts always rank after solid).
    pub include_thin: bool,
    /// Optional market execution venue filter (`None` = both Instant CX and Trade Site).
    #[serde(default)]
    pub execution_venue: Option<CraftVenue>,
}

impl Default for BestCraftsFilter {
    fn default() -> Self {
        Self {
            venues: Vec::new(),
            providers: Vec::new(),
            budget: None,
            max_depth: None,
            include_thin: true,
            execution_venue: None,
        }
    }
}

/// Unified `Best Crafts` board across all registered step providers for a league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BestCraftsBoard {
    /// Game this board belongs to.
    pub game: Game,
    /// Base pricing currency all figures are expressed in (`Chaos` for PoE 1, `Exalted` for PoE 2).
    pub base_currency: PricingCurrency,
    /// Optional Divine Orb rate in base currency (for display alongside base currency).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_worth: Option<DivineWorth>,
    /// Newest exchange hour in the snapshot (Unix seconds), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_hour: Option<i64>,
    /// Ranked craft opportunities (solid profitable first).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<CraftRow>,
}

/// Returns the canonical list of crafting [`Venue`]s relevant to `game` for `Best Crafts` filters.
pub const fn craft_venues_for_game(game: Game) -> &'static [Venue] {
    match game {
        Game::Poe1 => &[
            Venue::Hideout,
            Venue::StackAssembly,
            Venue::Harvest,
            Venue::Menagerie,
            Venue::Temple,
        ],
        Game::Poe2 => &[Venue::ReforgingBench, Venue::StackAssembly, Venue::Hideout],
    }
}

/// Returns the canonical `(provider_id, label)` pairs registered by the Avarum backend for `game`.
pub const fn craft_providers_for_game(game: Game) -> &'static [(&'static str, &'static str)] {
    match game {
        Game::Poe1 => &[
            ("poe1-oils", "Oils"),
            ("poe1-essences", "Essences"),
            ("poe1-splinters", "Splinters"),
            ("poe1-shards", "Shards"),
            ("poe1-vendor-currency", "Vendor Currency"),
            ("poe1-harvest-swaps", "Harvest Swaps"),
            ("poe1-harvest-rerolls", "Harvest Rerolls"),
            ("poe1-harvest-influence", "Influence Swaps"),
            ("poe1-gems", "Gems"),
            ("poe1-links", "6-Links"),
            ("poe1-cards", "Divination Cards"),
            ("poe1-unique-recipes", "Unique Recipes"),
        ],
        Game::Poe2 => &[
            ("poe2-emotions", "Emotions"),
            ("poe2-runes", "Runes"),
            ("poe2-masterwork-runes", "Masterwork Runes"),
            ("poe2-splinters", "Splinters"),
            ("poe2-shards", "Shards"),
            ("poe2-soul-cores", "Soul Cores"),
            ("poe2-verisium", "Verisium"),
        ],
    }
}

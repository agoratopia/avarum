//! PoE 1 Conversions & Harvest board and PoE 2 Reforge board wire DTOs and pure helpers.

use serde::{Deserialize, Serialize};

use crate::Venue;
use crate::instill_anoint::InstillAnointSection;
use crate::pricing::{self, DivineWorth};
use crate::quotes::{self, GoldCost, QuoteInfo};

/// Thin-EV share (`25%`) at or above which a stochastic pool is marked thin.
pub const THIN_SHARE: f64 = 0.25;

/// Minimum uncorrupted poe.ninja listings required for a 3-to-1 unique reforge row
/// to be considered liquid.
pub const MIN_UNIQUE_REFORGE_LISTINGS: i64 = 5;

/// PoE 2 poe.ninja unique item overviews scanned for deterministic 3-to-1
/// Reforging Bench vs. Divine Orb reroll-cost comparisons.
pub const POE2_UNIQUE_REFORGE_OVERVIEWS: &[&str] = &[
    "UniqueArmours",
    "UniqueWeapons",
    "UniqueAccessories",
    "UniqueFlasks",
    "UniqueCharms",
    "UniqueJewels",
    "UniqueTablets",
];

const fn default_out_qty() -> u32 {
    1
}

/// Category of a deterministic conversion row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversionKind {
    /// PoE 1 Blight Oil 3->1 upgrade.
    Oil,
    /// PoE 1 Essence 3->1 upgrade.
    Essence,
    /// PoE 1 or PoE 2 Splinter stack assembly.
    Splinter,
    /// PoE 1 or PoE 2 currency shard stack assembly.
    Shard,
    /// PoE 1 NPC vendor currency exchange.
    Vendor,
    /// PoE 1 Uber Elder Harvest fragment swap.
    Swap,
    /// PoE 2 Liquid Emotion 3->1 upgrade.
    Emotion,
    /// PoE 2 Rune 3->1 upgrade.
    Rune,
    /// PoE 2 Masterwork Rune + Orb of Extraction (`Greater -> Perfect`) upgrade.
    MasterworkRune,
    /// PoE 2 Farrow Verisium vendor conversion.
    Verisium,
    /// Forward-compatibility fallback for conversion kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Priced auxiliary consumable on a conversion or reroll row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricedAux {
    /// Metadata path.
    pub path: String,
    /// Display name.
    pub name: String,
    /// Optional cached icon filename.
    pub icon: Option<String>,
    /// Units consumed per craft execution.
    pub qty: u32,
    /// Total Divine Orb cost (`qty * quote.ask`).
    pub cost: f64,
    /// Underlying buy quote.
    pub quote: QuoteInfo,
}

/// One deterministic conversion/upgrade/assembly row (values in Divine Orbs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversionRow {
    /// Stable row identifier.
    pub id: String,
    /// Conversion family kind.
    pub kind: ConversionKind,
    /// Execution venue.
    pub venue: Venue,
    /// Starting tier index (`1` for non-ladder conversions).
    pub from_tier: u8,
    /// Target tier index (`1` for non-ladder conversions).
    pub to_tier: u8,
    /// Number of sequential steps composed.
    pub steps: u8,
    /// Input quantity consumed per execution batch.
    pub ratio: u32,
    /// Output quantity produced per execution batch (defaults to `1`).
    #[serde(default = "default_out_qty")]
    pub out_qty: u32,
    /// Input metadata path.
    pub from_path: String,
    /// Input display name.
    pub from_name: String,
    /// Input cached icon filename.
    pub from_icon: Option<String>,
    /// Output metadata path.
    pub to_path: String,
    /// Output display name.
    pub to_name: String,
    /// Output cached icon filename.
    pub to_icon: Option<String>,
    /// Buy quote for input.
    pub buy: QuoteInfo,
    /// Sell quote for output.
    pub sell: QuoteInfo,
    /// Priced auxiliary consumables.
    #[serde(default)]
    pub aux: Vec<PricedAux>,
    /// Primary input cost per output in Divine Orbs (`ratio * buy.ask`).
    pub input_cost: f64,
    /// Total auxiliary cost per output in Divine Orbs.
    pub aux_cost: f64,
    /// Total cost per output (`input_cost + aux_cost`) in Divine Orbs.
    pub cost: f64,
    /// Output sale value (`sell.bid`) in Divine Orbs.
    pub value: f64,
    /// Net profit per output (`value - cost`) in Divine Orbs.
    pub profit: f64,
    /// Relative margin (`profit / cost`, `0.0` when `cost <= 0`).
    pub margin: f64,
    /// Buy-side liquidity cap in Divine Orbs.
    pub buy_cap: f64,
    /// Sell-side liquidity cap in Divine Orbs.
    pub sell_cap: f64,
    /// Executable discrete outputs within `min(buy_cap, sell_cap)`.
    pub outputs: u64,
    /// Capital spent per pass (`outputs * cost`) in Divine Orbs.
    pub pass_cost: f64,
    /// Net profit per pass (`outputs * profit`, `None` when `outputs == 0`) in Divine Orbs.
    pub pass_profit: Option<f64>,
    /// Estimated Currency Exchange gold cost and profit per 10k gold.
    #[serde(default)]
    pub gold: GoldCost,
    /// `true` when input, output, or any aux quote is thin.
    #[serde(default)]
    pub thin: bool,
}

/// One stochastic reroll row (PoE 1 Harvest reroll/chain or PoE 2 Soul Core reroll).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RerollRow {
    /// Stable row identifier.
    pub id: String,
    /// Pool identifier (e.g. `"deafening-essences"`, `"soul-cores"`).
    pub pool_id: String,
    /// Human-readable pool label.
    pub pool_label: String,
    /// Execution venue.
    pub venue: Venue,
    /// `true` when preceded by a deterministic step (e.g. `3 -> 1 + Harvest`).
    #[serde(default)]
    pub chained: bool,
    /// Optional chain badge label (e.g. `"3 -> 1 + Harvest"`).
    pub chain_label: Option<String>,
    /// Input units consumed per roll.
    pub ratio: u32,
    /// Input metadata path.
    pub from_path: String,
    /// Input display name.
    pub from_name: String,
    /// Input cached icon filename.
    pub from_icon: Option<String>,
    /// Target intermediate item path entering the reroll pool.
    pub target_path: String,
    /// Target intermediate item display name.
    pub target_name: String,
    /// Target intermediate item icon.
    pub target_icon: Option<String>,
    /// Buy quote for input.
    pub buy: QuoteInfo,
    /// Priced auxiliary consumables.
    #[serde(default)]
    pub aux: Vec<PricedAux>,
    /// Input cost per roll in Divine Orbs.
    pub input_cost: f64,
    /// Auxiliary cost per roll in Divine Orbs.
    pub aux_cost: f64,
    /// Total cost per roll in Divine Orbs.
    pub cost: f64,
    /// Expected output value in Divine Orbs.
    pub value: f64,
    /// Expected net profit (`value - cost`) in Divine Orbs.
    pub profit: f64,
    /// Relative expected margin (`profit / cost`).
    pub margin: f64,
    /// Probability of rolling an outcome worth `>= cost`.
    pub pays: f64,
    /// `true` when one paying outcome carries `> 50%` of expected value.
    #[serde(default)]
    pub lottery: bool,
    /// Number of pool outcomes missing a sell quote.
    pub unpriced: usize,
    /// Total outcome branches in this reroll.
    pub pool_size: usize,
    /// Estimated Currency Exchange gold cost and profit per 10k gold for 1 execution.
    #[serde(default)]
    pub gold: GoldCost,
    /// `true` when input, aux, or pool (`unpriced > 0 || thin_ev/ev >= 0.25`) is thin.
    #[serde(default)]
    pub thin: bool,
}

/// One PoE 2 deterministic 3-to-1 Unique Reforge vs. Divine Orb reroll-cost comparison row.
///
/// Compares sacrificing 2 extra uncorrupted copies (`2 * floor_divine`) in the
/// Reforging Bench to reroll explicit modifier values against spending 1 Divine Orb.
/// Intentionally excluded from `Best Crafts` because this is a
/// reroll-cost savings comparison rather than a fixed-output EV flip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniqueReforgeRow {
    /// Stable row identifier derived from normalized `(name, base_type)`.
    pub id: String,
    /// Unique item display name.
    pub name: String,
    /// Optional base item type name.
    pub base_type: Option<String>,
    /// Source poe.ninja unique overview category (e.g. `"UniqueArmours"`).
    pub category: String,
    /// Optional cached icon filename.
    pub icon: Option<String>,
    /// Uncorrupted floor price of 1 copy in Divine Orbs.
    pub floor_divine: f64,
    /// Cost of sacrificing 2 extra uncorrupted copies (`2.0 * floor_divine`) in Divine Orbs.
    pub reforge_cost_divine: f64,
    /// Divine Orbs saved per reroll vs. 1 Divine Orb (`1.0 - reforge_cost_divine`).
    pub divine_savings: f64,
    /// Percentage of 1 Divine Orb saved per reroll (`divine_savings * 100.0`).
    pub savings_pct: f64,
    /// Listing count on the uncorrupted floor line, if reported.
    pub listings: Option<i64>,
    /// `true` when uncorrupted `listings` is missing or `< 5`.
    #[serde(default)]
    pub thin: bool,
}

/// Complete PoE 1 Conversions & Harvest board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversionsBoard {
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in base currency.
    pub divine_worth: Option<DivineWorth>,
    /// Oil and Essence deterministic 3-to-1 upgrades (single & multi-step).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub upgrades: Vec<ConversionRow>,
    /// Splinter stack assemblies.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub splinters: Vec<ConversionRow>,
    /// Currency shard stack assemblies (`20->1`, `5->1`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub shards: Vec<ConversionRow>,
    /// NPC vendor fixed currency ladder trades.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub vendor: Vec<ConversionRow>,
    /// Uber Elder deterministic Harvest swaps.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub swaps: Vec<ConversionRow>,
    /// Uniform Harvest rerolls + automatic `3->1` / `100->1` Harvest chains.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub harvest: Vec<RerollRow>,
    /// Harvest 1-in-5 Atlas influence-swap crafts on eligible Armour, Weapon, and Jewellery bases.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub influence_swaps: Vec<RerollRow>,
}

/// Complete PoE 2 Reforge board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReforgeBoard {
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in base currency.
    pub divine_worth: Option<DivineWorth>,
    /// Liquid Emotion deterministic 3-to-1 upgrades.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub upgrades: Vec<ConversionRow>,
    /// Rune deterministic 3-to-1 upgrades.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rune_upgrades: Vec<ConversionRow>,
    /// Masterwork Rune + Orb of Extraction (`Greater -> Perfect`) upgrades.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub masterwork_runes: Vec<ConversionRow>,
    /// Splinter 300-to-1 stack assemblies.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub splinters: Vec<ConversionRow>,
    /// Currency shard 10-to-1 stack assemblies.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub shards: Vec<ConversionRow>,
    /// Farrow Verisium vendor conversions (`Verisium -> Liquid Verisium`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub verisium: Vec<ConversionRow>,
    /// Base Soul Core 3-to-1 uniform 1/15 rerolls.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rerolls: Vec<RerollRow>,
    /// Deterministic 3-to-1 Unique Reforge vs. Divine Orb reroll-cost comparisons
    /// (`2 * uncorrupted floor < 1 Divine Orb`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub unique_reforge: Vec<UniqueReforgeRow>,
    /// PoE 2 Liquid Emotion Waystone instilling efficiency & Amulet Anoint cost optimizer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instill_anoint: Option<InstillAnointSection>,
}

/// Computes executable discrete output passes bounded by buy and sell liquidity caps.
pub fn pass_outputs(cost: f64, value: f64, buy_cap: f64, sell_cap: f64) -> u64 {
    if cost <= 0.0 || value <= 0.0 || buy_cap <= 0.0 || sell_cap <= 0.0 {
        return 0;
    }
    pricing::whole_u64(buy_cap / cost).min(pricing::whole_u64(sell_cap / value))
}

/// Computes Currency Exchange gold cost and profit per 10k gold for a deterministic conversion pass.
pub fn conversion_gold_cost(
    outputs: u64,
    ratio: u32,
    out_qty: u32,
    buy: &QuoteInfo,
    aux: &[PricedAux],
    sell: &QuoteInfo,
    pass_profit: Option<f64>,
) -> GoldCost {
    if outputs == 0 {
        return GoldCost::default();
    }
    let buy_is_self = buy.item_path == buy.pricing_path;
    let buy_fee = if buy_is_self {
        None
    } else {
        let Some(f) = buy.buy_gold_fee else {
            return GoldCost::default();
        };
        Some(f)
    };
    let sell_is_self = sell.item_path == sell.pricing_path;
    let sell_fee = if sell_is_self {
        None
    } else {
        let Some(f) = sell.sell_gold_fee else {
            return GoldCost::default();
        };
        Some(f)
    };
    let runs = pricing::to_f64_u64(outputs);
    let mut total = buy_fee.map_or(0, |bf| quotes::order_gold(runs * f64::from(ratio), bf));
    for a in aux {
        let Some(aux_fee) = a.quote.buy_gold_fee else {
            return GoldCost::default();
        };
        total = total.saturating_add(quotes::order_gold(runs * f64::from(a.qty), aux_fee));
    }
    if let Some(sf) = sell_fee {
        total = total.saturating_add(quotes::order_gold(
            runs * f64::from(out_qty) * sell.bid_rate,
            sf,
        ));
    }
    quotes::gold_cost(pass_profit, Some(total))
}

/// Recomputes `outputs`, `pass_cost`, `pass_profit`, and `gold` for a
/// [`ConversionRow`] under a capital `budget` (in Divine Orbs).
pub fn budgeted_conversion(row: &ConversionRow, budget: f64) -> ConversionRow {
    let mut updated = row.clone();
    if budget.is_nan() || budget <= 0.0 || row.cost > budget + 1.0e-9 {
        updated.outputs = 0;
        updated.pass_cost = 0.0;
        updated.pass_profit = None;
        updated.gold = GoldCost::default();
        return updated;
    }

    let capped_buy = row.buy_cap.min(budget);
    let outputs = pass_outputs(row.cost, row.value, capped_buy, row.sell_cap);
    let pass_cost = pricing::to_f64_u64(outputs) * row.cost;
    let pass_profit = (outputs > 0).then_some(pricing::to_f64_u64(outputs) * row.profit);

    updated.outputs = outputs;
    updated.pass_cost = pass_cost;
    updated.pass_profit = pass_profit;
    updated.gold = conversion_gold_cost(
        outputs,
        row.ratio,
        row.out_qty,
        &row.buy,
        &row.aux,
        &row.sell,
        pass_profit,
    );
    updated
}

/// Sorts conversion rows solid-first, profitable-first, highest pass profit first.
pub fn sort_conversions(rows: &mut [ConversionRow]) {
    rows.sort_by(|a, b| {
        let score = |r: &ConversionRow| {
            if r.profit > 0.0 {
                r.pass_profit.unwrap_or(r.profit)
            } else {
                r.profit
            }
        };
        a.thin
            .cmp(&b.thin)
            .then_with(|| (a.profit <= 0.0).cmp(&(b.profit <= 0.0)))
            .then_with(|| a.pass_profit.is_none().cmp(&b.pass_profit.is_none()))
            .then_with(|| score(b).total_cmp(&score(a)))
            .then_with(|| b.margin.total_cmp(&a.margin))
            .then_with(|| a.steps.cmp(&b.steps))
            .then_with(|| a.from_tier.cmp(&b.from_tier))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Sorts PoE 2 unique 3-to-1 reforge rows liquid-first by highest Divine Orb savings
/// (lowest `reforge_cost_divine`), then thin rows by highest savings.
pub fn sort_unique_reforge(rows: &mut [UniqueReforgeRow]) {
    rows.sort_by(|a, b| {
        a.thin
            .cmp(&b.thin)
            .then_with(|| b.divine_savings.total_cmp(&a.divine_savings))
            .then_with(|| b.listings.unwrap_or(0).cmp(&a.listings.unwrap_or(0)))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.base_type.cmp(&b.base_type))
            .then_with(|| a.id.cmp(&b.id))
    });
}

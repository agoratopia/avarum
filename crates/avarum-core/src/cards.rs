//! PoE 1 divination card reward wire DTOs and ranking helpers.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::gems;
use crate::loops::{LoopLegKind, LoopRow};
use crate::pricing;

/// Category of item granted by a full divination card stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardRewardKind {
    /// Currency stack (`<currencyitem>`).
    Currency,
    /// Another divination card (`<divination>`).
    Card,
    /// Plain or item-level-tagged unique item (`<uniqueitem>`).
    Unique,
    /// Skill gem with optional level/quality/corruption (`<gemitem>`).
    Gem,
    /// Forward-compatibility fallback for reward kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Corruption state stated on a divination card gem reward.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GemCorruption {
    /// Uncorrupted.
    None,
    /// Single corrupted (`Corrupted`).
    Once,
    /// Double corrupted (`Twice Corrupted`).
    Twice,
    /// Forward-compatibility fallback for corruption states added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Strictly parsed reward granted by turning in one full divination card stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardReward {
    /// Reward item category.
    pub kind: CardRewardKind,
    /// Reward item name.
    pub name: String,
    /// Number of items granted per turn-in stack (`>= 1`).
    pub count: u32,
    /// Stated gem level (if any).
    pub level: Option<u8>,
    /// Stated gem quality percentage (defaults to `0`).
    pub quality: u8,
    /// Stated gem corruption state.
    pub corruption: GemCorruption,
    /// Stated unique item level (if any).
    pub item_level: Option<u8>,
}

/// Floor-to-max plain-variant Chaos price spread for a unique reward on the
/// [`CardsBoard`], keyed by unique item name.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UniquePriceRange {
    /// Guaranteed floor (cheapest plain variant across all plain variants) in Chaos Orbs.
    pub floor_chaos: f64,
    /// Highest solid (or plain fallback) variant price in Chaos Orbs.
    pub max_chaos: f64,
    /// `true` when the floor variant has fewer than `THIN_LISTINGS` listings.
    #[serde(default)]
    pub thin: bool,
}

impl UniquePriceRange {
    /// Returns `true` when variants exhibit meaningful price spread above the floor.
    pub fn has_spread(self) -> bool {
        self.max_chaos > self.floor_chaos * (1.0 + 1.0e-9)
    }
}

/// Complete PoE 1 divination card flip boards (`one` single turn-in vs `best` chained).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardsBoard {
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in base currency.
    pub divine_worth: Option<pricing::DivineWorth>,
    /// Single-turn-in card flips ranked by pass profit.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub one: Vec<LoopRow>,
    /// Recursive card-for-card chains (up to `MAX_LEGS = 5`) ranked by pass profit.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub best: Vec<LoopRow>,
    /// `[floor - max]` Chaos price ranges and thin flags for unique rewards
    /// referenced by rows in `one` or `best`, keyed by unique name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unique_ranges: BTreeMap<String, UniquePriceRange>,
}

/// Ranks divination card flip rows by pass profit, demoting
/// profitable rows with a thin (`< 5` listings) trade-site reward below
/// solid profitable rows so price-fixed or dead-market uniques cannot
/// outrank liquid flips.
pub fn rank_rows(rows: &mut [LoopRow]) {
    let is_thin_site = |r: &LoopRow| {
        r.legs
            .iter()
            .any(|l| l.kind == LoopLegKind::TradeSite && gems::is_thin_listings(l.listings))
    };
    let tier = |r: &LoopRow| match r.profit.filter(|p| p.is_finite()) {
        None => 3_u8,
        Some(p) if p > 0.0 => u8::from(is_thin_site(r)),
        Some(_) => 2_u8,
    };
    let finite_profit = |r: &LoopRow| {
        r.profit
            .filter(|p| p.is_finite())
            .unwrap_or(f64::NEG_INFINITY)
    };

    rows.sort_by(|a, b| {
        tier(a)
            .cmp(&tier(b))
            .then_with(|| finite_profit(b).total_cmp(&finite_profit(a)))
            .then_with(|| b.instant.total_cmp(&a.instant))
            .then_with(|| a.id.cmp(&b.id))
    });
}

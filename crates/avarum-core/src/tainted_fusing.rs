//! Exact closed-form Markov-chain optimizer for six-linking a corrupted
//! six-socket item in PoE 1 using Tainted Orbs of Fusing and Crafting Bench
//! link recipes.
//!
//! A corrupted six-socket item's largest linked group sits in `{0, 2, 3, 4, 5, 6}`
//! (`0` represents unlinked / 1-socket group; `6` is absorbing). Each Tainted Orb
//! of Fusing adds 1 link with probability `0.5` and removes 1 link with
//! probability `0.5` (flooring at `0`: `2L -> 0L`, `0L -> 0L`). The Crafting
//! Bench offers:
//!
//! - **Bench 4-Link:** 5 Orbs of Fusing + 5 Vaal Orbs (sets links to `4L`).
//! - **Bench 6-Link:** 1,500 Orbs of Fusing + 1,500 Vaal Orbs (sets links to `6L`
//!   deterministically).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Number of Orbs of Fusing (and Vaal Orbs) required for Bench 4-Link.
pub const BENCH_4L_COUNT: u32 = 5;

/// Number of Orbs of Fusing (and Vaal Orbs) required for Bench 6-Link.
pub const BENCH_6L_COUNT: u32 = 1_500;

/// Starting link count on a corrupted six-socket item (`Unlinked` = `0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum StartLinks {
    /// Unlinked (0 / 1-socket group).
    Unlinked = 0,
    /// Two linked sockets.
    Two = 2,
    /// Three linked sockets.
    Three = 3,
    /// Four linked sockets.
    Four = 4,
    /// Five linked sockets.
    Five = 5,
}

impl StartLinks {
    /// All valid starting link states in ascending order.
    pub const ALL: [Self; 5] = [
        Self::Unlinked,
        Self::Two,
        Self::Three,
        Self::Four,
        Self::Five,
    ];

    /// Returns the numeric link count (`0`, `2`, `3`, `4`, or `5`).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parses a numeric link count (`0`, `2`, `3`, `4`, or `5`).
    pub const fn from_u8(links: u8) -> Option<Self> {
        match links {
            0 => Some(Self::Unlinked),
            2 => Some(Self::Two),
            3 => Some(Self::Three),
            4 => Some(Self::Four),
            5 => Some(Self::Five),
            _ => None,
        }
    }
}

/// A stationary corrupted six-linking policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    /// Bench 4-Link whenever links drop to `<= 3L` (optimal when `B4 <= 2T`).
    Reset3,
    /// Bench 4-Link whenever links drop to `<= 2L` (optimal when `2T < B4 <= 6T`).
    Reset2,
    /// Bench 4-Link only when unlinked `0L` (optimal when `6T < B4 <= 12T`).
    Reset0,
    /// Never bench-reset; spam Tainted Orbs of Fusing (optimal when `12T < B4`).
    TaintedOnly,
    /// Deterministic Bench 6-Link (`1,500` Fusings + `1,500` Vaal Orbs).
    Bench6L,
}

impl Policy {
    /// All five policies in tie-break priority order.
    pub const ALL: [Self; 5] = [
        Self::Reset3,
        Self::Reset2,
        Self::Reset0,
        Self::TaintedOnly,
        Self::Bench6L,
    ];

    /// Link count threshold at or below which the policy uses Bench 4-Link.
    pub const fn reset_at(self) -> Option<u8> {
        match self {
            Self::Reset3 => Some(3),
            Self::Reset2 => Some(2),
            Self::Reset0 => Some(0),
            Self::TaintedOnly | Self::Bench6L => None,
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Reset3 => 0,
            Self::Reset2 => 1,
            Self::Reset0 => 2,
            Self::TaintedOnly => 3,
            Self::Bench6L => 4,
        }
    }
}

/// Unit Chaos prices of the three currencies used for corrupted six-linking.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Prices {
    /// Unit price of a Tainted Orb of Fusing in Chaos Orbs.
    pub tainted_fusing: f64,
    /// Unit price of an Orb of Fusing in Chaos Orbs.
    pub fusing: f64,
    /// Unit price of a Vaal Orb in Chaos Orbs.
    pub vaal: f64,
}

/// Exact expected resource counts and Chaos cost for one policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Strategy {
    /// Policy evaluated.
    pub policy: Policy,
    /// Bench 4-Link reset threshold (`0`, `2`, `3`), or `None`.
    pub reset_at: Option<u8>,
    /// Expected number of Tainted Orbs of Fusing consumed.
    pub expected_tainted: f64,
    /// Expected number of Bench 4-Link crafts performed.
    pub expected_bench_4l: f64,
    /// Expected total Orbs of Fusing consumed.
    pub expected_fusings: f64,
    /// Expected total Vaal Orbs consumed.
    pub expected_vaal: f64,
    /// Expected total cost in Chaos Orbs.
    pub expected_chaos: f64,
}

/// Optimal strategy and full policy comparison for one starting state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    /// Starting link state.
    pub start_links: StartLinks,
    /// Cheapest policy under the supplied prices.
    pub best: Strategy,
    /// Deterministic Bench 6-Link baseline strategy.
    pub bench_6l: Strategy,
    /// Expected Chaos saved by `best` over `bench_6l` (floored at `0.0`).
    pub savings_vs_bench_6l: f64,
    /// All five policies sorted cheapest first.
    #[serde(default)]
    pub strategies: Vec<Strategy>,
}

/// Chaos cost of one Bench 4-Link craft (`5` Fusings + `5` Vaal Orbs).
pub fn bench_4l_cost(prices: Prices) -> f64 {
    f64::from(BENCH_4L_COUNT) * (prices.fusing + prices.vaal)
}

/// Chaos cost of one Bench 6-Link craft (`1,500` Fusings + `1,500` Vaal Orbs).
pub fn bench_6l_cost(prices: Prices) -> f64 {
    f64::from(BENCH_6L_COUNT) * (prices.fusing + prices.vaal)
}

/// Evaluates the exact expected resource counts and Chaos cost of `policy`
/// starting from `start_links` under `prices`.
pub fn evaluate(policy: Policy, start_links: StartLinks, prices: Prices) -> Strategy {
    if policy == Policy::Bench6L {
        let count = f64::from(BENCH_6L_COUNT);
        return Strategy {
            policy,
            reset_at: None,
            expected_tainted: 0.0,
            expected_bench_4l: 0.0,
            expected_fusings: count,
            expected_vaal: count,
            expected_chaos: bench_6l_cost(prices),
        };
    }

    let (expected_tainted, expected_bench_4l) = expected_counts(policy, start_links);
    let b4 = bench_4l_cost(prices);
    let bench_orbs = expected_bench_4l * f64::from(BENCH_4L_COUNT);

    Strategy {
        policy,
        reset_at: policy.reset_at(),
        expected_tainted,
        expected_bench_4l,
        expected_fusings: bench_orbs,
        expected_vaal: bench_orbs,
        expected_chaos: expected_tainted * prices.tainted_fusing + expected_bench_4l * b4,
    }
}

/// Compares all five policies for `start_links` under `prices` and returns
/// the optimal strategy alongside savings vs. Bench 6-Link.
pub fn recommend(start_links: StartLinks, prices: Prices) -> Recommendation {
    let mut strategies: Vec<Strategy> = Policy::ALL
        .into_iter()
        .map(|policy| evaluate(policy, start_links, prices))
        .collect();

    strategies.sort_by(|a, b| {
        a.expected_chaos
            .total_cmp(&b.expected_chaos)
            .then_with(|| a.policy.rank().cmp(&b.policy.rank()))
    });

    let best = strategies[0].clone();
    let bench_6l = evaluate(Policy::Bench6L, start_links, prices);
    let savings_vs_bench_6l = (bench_6l.expected_chaos - best.expected_chaos).max(0.0);

    Recommendation {
        start_links,
        best,
        bench_6l,
        savings_vs_bench_6l,
        strategies,
    }
}

/// Computes the optimal recommendation for every starting link count
/// (`0`, `2`, `3`, `4`, `5`).
pub fn all_starts(prices: Prices) -> BTreeMap<StartLinks, Recommendation> {
    StartLinks::ALL
        .into_iter()
        .map(|start| (start, recommend(start, prices)))
        .collect()
}

/// Closed-form `(expected_tainted_fusings, expected_bench_4l_crafts)` solving
/// `E[s] = T + 0.5*E[s+1] + 0.5*E[s-1]` for each reset threshold.
const fn expected_counts(policy: Policy, start_links: StartLinks) -> (f64, f64) {
    match (policy, start_links) {
        (Policy::Reset3, StartLinks::Five) => (4.0, 1.0),
        (Policy::Reset3, StartLinks::Four) => (6.0, 2.0),
        (Policy::Reset3, StartLinks::Unlinked | StartLinks::Two | StartLinks::Three) => (6.0, 3.0),

        (Policy::Reset2, StartLinks::Five) => (5.0, 0.5),
        (Policy::Reset2, StartLinks::Four) => (8.0, 1.0),
        (Policy::Reset2, StartLinks::Three) => (9.0, 1.5),
        (Policy::Reset2, StartLinks::Unlinked | StartLinks::Two) => (8.0, 2.0),

        (Policy::Reset0, StartLinks::Five) => (6.0, 1.0 / 3.0),
        (Policy::Reset0, StartLinks::Four) => (10.0, 2.0 / 3.0),
        (Policy::Reset0, StartLinks::Three) => (12.0, 1.0),
        (Policy::Reset0, StartLinks::Two) => (12.0, 4.0 / 3.0),
        (Policy::Reset0, StartLinks::Unlinked) => (10.0, 5.0 / 3.0),

        (Policy::TaintedOnly, StartLinks::Five) => (10.0, 0.0),
        (Policy::TaintedOnly, StartLinks::Four) => (18.0, 0.0),
        (Policy::TaintedOnly, StartLinks::Three) => (24.0, 0.0),
        (Policy::TaintedOnly, StartLinks::Two) => (28.0, 0.0),
        (Policy::TaintedOnly, StartLinks::Unlinked) => (30.0, 0.0),

        (Policy::Bench6L, _) => (0.0, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64) {
        assert!((a - b).abs() < 1.0e-9, "expected {a} ≈ {b}");
    }

    #[test]
    fn regime_boundaries_match_markov_solution() {
        // B4 = 5 * (1 + 1) = 10; threshold at T = 5 (B4 == 2T) -> reset_3 wins tie.
        let p_reset3 = Prices {
            tainted_fusing: 5.0,
            fusing: 1.0,
            vaal: 1.0,
        };
        assert_eq!(
            recommend(StartLinks::Four, p_reset3).best.policy,
            Policy::Reset3
        );

        // B4 = 10, T = 4 (2T = 8 < B4 <= 24 = 6T) -> reset_2 wins.
        let p_reset2 = Prices {
            tainted_fusing: 4.0,
            fusing: 1.0,
            vaal: 1.0,
        };
        assert_eq!(
            recommend(StartLinks::Four, p_reset2).best.policy,
            Policy::Reset2
        );

        // B4 = 10, T = 1.5 (6T = 9 < B4 <= 18 = 12T) -> reset_0 wins.
        let p_reset0 = Prices {
            tainted_fusing: 1.5,
            fusing: 1.0,
            vaal: 1.0,
        };
        assert_eq!(
            recommend(StartLinks::Four, p_reset0).best.policy,
            Policy::Reset0
        );

        // B4 = 10, T = 0.5 (12T = 6 < B4) -> tainted_only wins.
        let p_tainted = Prices {
            tainted_fusing: 0.5,
            fusing: 1.0,
            vaal: 1.0,
        };
        assert_eq!(
            recommend(StartLinks::Four, p_tainted).best.policy,
            Policy::TaintedOnly
        );

        // Extreme tainted price where Bench 6L beats all tainted strategies.
        let p_bench = Prices {
            tainted_fusing: 1000.0,
            fusing: 0.5,
            vaal: 0.5,
        };
        let rec = recommend(StartLinks::Four, p_bench);
        assert_eq!(rec.best.policy, Policy::Bench6L);
        approx_eq(rec.savings_vs_bench_6l, 0.0);
    }

    #[test]
    fn exact_costs_and_all_starts_cover_five_states() {
        let prices = Prices {
            tainted_fusing: 25.0,
            fusing: 0.2,
            vaal: 0.8,
        };
        // B4 = 5 * 1.0 = 5.0; 2T = 50 >= B4 -> reset_3 optimal.
        let all = all_starts(prices);
        assert_eq!(all.len(), 5);

        let from_4 = &all[&StartLinks::Four];
        assert_eq!(from_4.best.policy, Policy::Reset3);
        approx_eq(from_4.best.expected_tainted, 6.0);
        approx_eq(from_4.best.expected_bench_4l, 2.0);
        approx_eq(from_4.best.expected_fusings, 10.0);
        approx_eq(from_4.best.expected_vaal, 10.0);
        approx_eq(from_4.best.expected_chaos, 160.0);
        approx_eq(from_4.bench_6l.expected_chaos, 1500.0);
        approx_eq(from_4.savings_vs_bench_6l, 1340.0);
    }
}

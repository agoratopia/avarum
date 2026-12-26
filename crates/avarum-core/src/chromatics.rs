//! Chromatic socket probability and expected-cost calculator for PoE 1 (3.29+).
//!
//! Computes multinomial hit probabilities and expected Chromatic Orb costs for
//! rolling target socket colours with a Chromatic Orb or the crafting bench
//! (`At Least Two/Three/Four Non-White Sockets`).
//!
//! Baseline empirical white-socket and RGB colour curves are attributed to
//! Siveran's Vorici Chromatic Calculator (CC0 / public domain):
//!
//! - Zero-attribute items `(0, 0, 0)` weight red, green, and blue equally
//!   (`1/3` each) for non-white rolls.
//! - Single- and dual-attribute items cap on-colour probability at `0.9` with
//!   the remainder split across off-colours; tri-attribute items weight colours
//!   proportionally to their requirements.
//! - White-socket probability declines with item level and quality (up to 30%).
//! - A raw Chromatic Orb rolls all sockets from the full 4-colour distribution
//!   and rescues an all-white roll by forcing one socket non-white; it also
//!   cannot repeat the exact same ordered socket colours twice in a row.
//! - Bench crafts guarantee `k` non-white sockets rolled from the colour
//!   distribution alone, with the remaining sockets rolled from the full
//!   4-colour distribution, and can repeat exact ordered colours.

use serde::{Deserialize, Serialize};
use thiserror::Error;

const WEIGHT: f64 = 5.0;
const ON_COLOUR_CAP: f64 = 0.9;
const NO_REPEATS: bool = true;

type OutcomeProbs = [[[f64; 7]; 7]; 7];

/// Item attributes and socket configuration for chromatic calculations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Strength requirement.
    pub str_req: u32,
    /// Dexterity requirement.
    pub dex_req: u32,
    /// Intelligence requirement.
    pub int_req: u32,
    /// Item level (`1..=100`).
    pub level: u8,
    /// Item quality percentage (capped at `30` in the white-socket formula).
    pub quality: u8,
    /// Total socket count (`1..=6`).
    pub sockets: u8,
}

/// Desired minimum socket counts of each non-white colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Want {
    /// Minimum red sockets wanted.
    pub red: u8,
    /// Minimum green sockets wanted.
    pub green: u8,
    /// Minimum blue sockets wanted.
    pub blue: u8,
}

/// Per-socket probability of rolling each colour.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SocketChances {
    /// Red socket probability.
    pub red: f64,
    /// Green socket probability.
    pub green: f64,
    /// Blue socket probability.
    pub blue: f64,
    /// White socket probability.
    pub white: f64,
}

/// Identifier of a socket-colouring method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodId {
    /// Single Chromatic Orb.
    Chromatic,
    /// Bench: At Least Two Non-White Sockets (`5` Chromatics).
    Two,
    /// Bench: At Least Three Non-White Sockets (`20` Chromatics).
    Three,
    /// Bench: At Least Four Non-White Sockets (`75` Chromatics).
    Four,
}

/// Evaluated socket-colouring method with expected tries and orb cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Method {
    /// Stable method identifier.
    pub id: MethodId,
    /// Short display label.
    pub name: String,
    /// Exact bench craft name, or `None` for a raw Chromatic Orb.
    pub bench: Option<String>,
    /// Chromatic Orbs spent per attempt.
    pub cost: u32,
    /// Minimum sockets required when the item has too few for this method.
    pub needs: Option<u8>,
    /// Per-attempt hit probability (`None` if method requires more sockets).
    pub chance: Option<f64>,
    /// Expected number of attempts (`1 / chance`).
    pub tries: Option<f64>,
    /// Expected Chromatic Orbs spent (`cost / chance`).
    pub average: Option<f64>,
}

/// Validation errors for chromatic calculations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChromaticsError {
    /// Item level must be between `1` and `100`.
    #[error("item level must be between 1 and 100 (got {0})")]
    InvalidLevel(u8),
    /// Socket count must be between `1` and `6`.
    #[error("item sockets must be between 1 and 6 (got {0})")]
    InvalidSockets(u8),
    /// Requested colours exceed the item's socket count.
    #[error("wanted sockets ({wanted}) exceed item sockets ({sockets})")]
    TooManyWanted {
        /// Sum of wanted red, green, and blue sockets.
        wanted: u8,
        /// Item socket count.
        sockets: u8,
    },
}

struct Odds {
    sockets: u8,
    colours: [f64; 3],
    full: [f64; 4],
}

const METHODS: [(MethodId, &str, Option<&str>, u32, u8); 4] = [
    (MethodId::Chromatic, "Chromatic Orb", None, 1, 0),
    (
        MethodId::Two,
        "Two non-white",
        Some("At Least Two Non-White Sockets"),
        5,
        2,
    ),
    (
        MethodId::Three,
        "Three non-white",
        Some("At Least Three Non-White Sockets"),
        20,
        3,
    ),
    (
        MethodId::Four,
        "Four non-white",
        Some("At Least Four Non-White Sockets"),
        75,
        4,
    ),
];

/// Returns each socket's probability of rolling red, green, blue, or white.
///
/// # Errors
///
/// Returns [`ChromaticsError`] if `item` has an invalid level or socket count.
pub fn socket_chances(item: Item) -> Result<SocketChances, ChromaticsError> {
    validate_item(item)?;
    let w = white_chance(item);
    let [red, green, blue] = colour_chances(item);
    let non_white = 1.0 - w;

    Ok(SocketChances {
        red: red * non_white,
        green: green * non_white,
        blue: blue * non_white,
        white: w,
    })
}

/// Evaluates every socket-colouring method for `(item, want)`, sorted cheapest
/// on average first with unusable bench crafts placed last.
///
/// # Errors
///
/// Returns [`ChromaticsError`] if `item` or `want` is out of range.
pub fn methods(item: Item, want: Want) -> Result<Vec<Method>, ChromaticsError> {
    validate_item(item)?;
    let wanted_total = want
        .red
        .saturating_add(want.green)
        .saturating_add(want.blue);
    if wanted_total > item.sockets {
        return Err(ChromaticsError::TooManyWanted {
            wanted: wanted_total,
            sockets: item.sockets,
        });
    }

    let odds = build_odds(item);
    let mut out: Vec<Method> = METHODS
        .into_iter()
        .map(|(id, name, bench, cost, guaranteed)| {
            if guaranteed > item.sockets {
                Method {
                    id,
                    name: name.to_owned(),
                    bench: bench.map(str::to_owned),
                    cost,
                    needs: Some(guaranteed),
                    chance: None,
                    tries: None,
                    average: None,
                }
            } else {
                let c = method_chance(id, guaranteed, &odds, want);
                let (tries, average) = if c > 0.0 {
                    (Some(1.0 / c), Some(f64::from(cost) / c))
                } else {
                    (Some(f64::INFINITY), Some(f64::INFINITY))
                };
                Method {
                    id,
                    name: name.to_owned(),
                    bench: bench.map(str::to_owned),
                    cost,
                    needs: None,
                    chance: Some(c),
                    tries,
                    average,
                }
            }
        })
        .collect();

    out.sort_by(|a, b| {
        a.chance
            .is_none()
            .cmp(&b.chance.is_none())
            .then_with(|| match (a.average, b.average) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
    });

    Ok(out)
}

/// Returns the minimum number of attempts needed to reach at least `sure`
/// confidence (e.g. `0.9` for 90%) given per-attempt probability `chance`.
pub fn tries_to(chance: f64, sure: f64) -> Option<u64> {
    if !(chance.is_finite() && chance > 0.0 && sure.is_finite() && sure > 0.0 && sure < 1.0) {
        return None;
    }
    if chance >= 1.0 {
        return Some(1);
    }
    let log_miss = if chance < 1.0e-8 {
        -chance
    } else {
        (1.0 - chance).ln()
    };
    let tries = ((1.0 - sure).ln() / log_miss).ceil();
    if tries.is_nan() {
        return None;
    }
    if tries.is_infinite() {
        return Some(u64::MAX);
    }
    if tries <= 1.0 {
        return Some(1);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(tries as u64)
}

fn validate_item(item: Item) -> Result<(), ChromaticsError> {
    if item.level == 0 || item.level > 100 {
        return Err(ChromaticsError::InvalidLevel(item.level));
    }
    if item.sockets == 0 || item.sockets > 6 {
        return Err(ChromaticsError::InvalidSockets(item.sockets));
    }
    Ok(())
}

fn build_odds(item: Item) -> Odds {
    let colours = colour_chances(item);
    let white = white_chance(item);
    let non_white = 1.0 - white;
    Odds {
        sockets: item.sockets,
        colours,
        full: [
            colours[0] * non_white,
            colours[1] * non_white,
            colours[2] * non_white,
            white,
        ],
    }
}

fn colour_chances(item: Item) -> [f64; 3] {
    let reqs = [item.str_req, item.dex_req, item.int_req];
    let total = f64::from(item.str_req) + f64::from(item.dex_req) + f64::from(item.int_req);
    let non_zero = reqs.iter().filter(|&&r| r > 0).count();

    match non_zero {
        0 => [1.0 / 3.0; 3],
        1 => reqs.map(|r| lone(r, total)),
        2 => reqs.map(|r| shared(r, total)),
        _ => reqs.map(|r| f64::from(r) / total),
    }
}

fn lone(req: u32, total: f64) -> f64 {
    let off = 1.0 - ON_COLOUR_CAP;
    if req == 0 {
        off / 2.0 + ON_COLOUR_CAP * WEIGHT / (total + 4.0 * WEIGHT)
    } else {
        ON_COLOUR_CAP * (f64::from(req) + 2.0 * WEIGHT) / (total + 4.0 * WEIGHT)
    }
}

fn shared(req: u32, total: f64) -> f64 {
    if req == 0 {
        1.0 - ON_COLOUR_CAP
    } else {
        ON_COLOUR_CAP * f64::from(req) / total
    }
}

fn white_chance(item: Item) -> f64 {
    let effective_level = f64::from(item.level.saturating_sub(14).max(1));
    let quality_factor = 1.0 + f64::from(item.quality.min(30)) / 100.0;
    1.0 - 0.00375 * effective_level * quality_factor
}

fn method_chance(id: MethodId, guaranteed: u8, odds: &Odds, want: Want) -> f64 {
    if id == MethodId::Chromatic {
        let probs = chromatic_outcome_probs(odds);
        let h = hit_from_probs(&probs, odds.sockets, want);
        if NO_REPEATS {
            let repeat = repeats_from_probs(&probs, odds.sockets);
            without_repeats(h, repeat)
        } else {
            h
        }
    } else {
        hit(odds, guaranteed, want)
    }
}

/// Computes the aggregated probability of each `(r, g, b, w)` socket-count
/// tuple when `guaranteed` sockets are forced non-white and the remaining
/// sockets roll from the full 4-colour distribution.
fn outcome_probs(odds: &Odds, guaranteed: u8) -> OutcomeProbs {
    let mut probs = [[[0.0; 7]; 7]; 7];
    for_each_outcome(odds, guaranteed, |r, g, b, _w, p| {
        probs[usize::from(r)][usize::from(g)][usize::from(b)] += p;
    });
    probs
}

/// Computes the outcome distribution of a raw Chromatic Orb under the
/// rescue-all-white model: all sockets roll from the 4-colour distribution,
/// and if all sockets roll white, one socket is forced non-white using the
/// item's RGB weights.
fn chromatic_outcome_probs(odds: &Odds) -> OutcomeProbs {
    let mut probs = outcome_probs(odds, 0);
    let all_white = probs[0][0][0];
    probs[0][0][0] = 0.0;
    probs[1][0][0] += all_white * odds.colours[0];
    probs[0][1][0] += all_white * odds.colours[1];
    probs[0][0][1] += all_white * odds.colours[2];
    probs
}

fn hit(odds: &Odds, guaranteed: u8, want: Want) -> f64 {
    let probs = outcome_probs(odds, guaranteed);
    hit_from_probs(&probs, odds.sockets, want)
}

fn hit_from_probs(probs: &OutcomeProbs, sockets: u8, want: Want) -> f64 {
    if want.red == 0 && want.green == 0 && want.blue == 0 {
        return 1.0;
    }
    let mut sum = 0.0;
    for r in want.red..=sockets {
        for g in want.green..=(sockets - r) {
            for b in want.blue..=(sockets - r - g) {
                sum += probs[usize::from(r)][usize::from(g)][usize::from(b)];
            }
        }
    }
    sum.min(1.0)
}

/// Applies the repeat-reroll adjustment for a raw Chromatic Orb that cannot
/// roll the exact same ordered socket colours twice in a row.
fn without_repeats(hit: f64, repeat: f64) -> f64 {
    if hit >= 1.0 {
        return 1.0;
    }
    let rolls = 1.0 / (1.0 - repeat.min(1.0 - hit));

    if hit < 1.0e-8 {
        (hit * rolls).min(1.0)
    } else {
        1.0 - (1.0 - hit).powf(rolls)
    }
}

/// Probability that two independent rolls from an aggregated outcome table
/// produce the exact same ordered socket colours.
fn repeats_from_probs(probs: &OutcomeProbs, sockets: u8) -> f64 {
    let mut sum = 0.0;
    for r in 0..=sockets {
        for g in 0..=(sockets - r) {
            for b in 0..=(sockets - r - g) {
                let p = probs[usize::from(r)][usize::from(g)][usize::from(b)];
                if p > 0.0 {
                    let w = sockets - r - g - b;
                    let orders = f64::from(multinomial_4(r, g, b, w));
                    sum += p * p / orders;
                }
            }
        }
    }
    sum
}

/// Probability that two independent rolls with `guaranteed` forced non-white
/// sockets produce the exact same ordered socket colours, aggregating across
/// all splits that yield the same `(r, g, b, w)` tuple before squaring.
#[cfg(test)]
fn repeats(odds: &Odds, guaranteed: u8) -> f64 {
    let probs = outcome_probs(odds, guaranteed);
    repeats_from_probs(&probs, odds.sockets)
}

/// Enumerates every `(guaranteed_coloured, remaining_full)` multinomial split
/// and invokes `visit(red, green, blue, white, probability)` for each combination.
fn for_each_outcome(odds: &Odds, guaranteed: u8, mut visit: impl FnMut(u8, u8, u8, u8, f64)) {
    let rest = odds.sockets - guaranteed;
    for r1 in 0..=guaranteed {
        for g1 in 0..=(guaranteed - r1) {
            let b1 = guaranteed - r1 - g1;
            let p1 = draw_3(r1, g1, b1, odds.colours);

            for r2 in 0..=rest {
                for g2 in 0..=(rest - r2) {
                    for b2 in 0..=(rest - r2 - g2) {
                        let w2 = rest - r2 - g2 - b2;
                        let p2 = draw_4(r2, g2, b2, w2, odds.full);
                        visit(r1 + r2, g1 + g2, b1 + b2, w2, p1 * p2);
                    }
                }
            }
        }
    }
}

fn draw_3(r: u8, g: u8, b: u8, p: [f64; 3]) -> f64 {
    f64::from(multinomial_3(r, g, b))
        * p[0].powi(i32::from(r))
        * p[1].powi(i32::from(g))
        * p[2].powi(i32::from(b))
}

fn draw_4(red: u8, green: u8, blue: u8, white: u8, probs: [f64; 4]) -> f64 {
    f64::from(multinomial_4(red, green, blue, white))
        * probs[0].powi(i32::from(red))
        * probs[1].powi(i32::from(green))
        * probs[2].powi(i32::from(blue))
        * probs[3].powi(i32::from(white))
}

const fn multinomial_3(a: u8, b: u8, c: u8) -> u32 {
    factorial(a + b + c) / (factorial(a) * factorial(b) * factorial(c))
}

const fn multinomial_4(a: u8, b: u8, c: u8, d: u8) -> u32 {
    factorial(a + b + c + d) / (factorial(a) * factorial(b) * factorial(c) * factorial(d))
}

const fn factorial(n: u8) -> u32 {
    match n {
        0 | 1 => 1,
        2 => 2,
        3 => 6,
        4 => 24,
        5 => 120,
        6 => 720,
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64, eps: f64) {
        assert!((a - b).abs() < eps, "expected {a} ~= {b} (eps {eps})");
    }

    #[test]
    fn socket_chances_cover_zero_single_dual_and_tri_attribute_items() {
        let zero = Item {
            str_req: 0,
            dex_req: 0,
            int_req: 0,
            level: 84,
            quality: 20,
            sockets: 4,
        };
        let zc = socket_chances(zero).unwrap();
        let expected_w = 1.0 - 0.00375 * 70.0 * 1.2;
        approx_eq(zc.white, expected_w, 1.0e-12);
        approx_eq(zc.red, (1.0 - expected_w) / 3.0, 1.0e-12);
        approx_eq(zc.green, (1.0 - expected_w) / 3.0, 1.0e-12);
        approx_eq(zc.blue, (1.0 - expected_w) / 3.0, 1.0e-12);
        approx_eq(zc.red + zc.green + zc.blue + zc.white, 1.0, 1.0e-12);

        let single = Item {
            str_req: 80,
            dex_req: 0,
            int_req: 0,
            level: 54,
            quality: 20,
            sockets: 4,
        };
        let sc = socket_chances(single).unwrap();
        approx_eq(sc.white, 0.82, 1.0e-12);
        approx_eq(sc.red, 0.1458, 1.0e-12);
        approx_eq(sc.green, 0.0171, 1.0e-12);
        approx_eq(sc.blue, 0.0171, 1.0e-12);
        approx_eq(sc.red + sc.green + sc.blue + sc.white, 1.0, 1.0e-12);

        let low_level_capped_quality = Item {
            level: 10,
            quality: 50,
            ..single
        };
        let lqc = socket_chances(low_level_capped_quality).unwrap();
        approx_eq(lqc.white, 1.0 - 0.00375 * 1.0 * 1.3, 1.0e-12);

        let dual = Item {
            str_req: 60,
            dex_req: 120,
            int_req: 0,
            level: 54,
            quality: 0,
            sockets: 4,
        };
        let dc = socket_chances(dual).unwrap();
        approx_eq(dc.white, 0.85, 1.0e-12);
        approx_eq(dc.red, 0.045, 1.0e-12);
        approx_eq(dc.green, 0.09, 1.0e-12);
        approx_eq(dc.blue, 0.015, 1.0e-12);
        approx_eq(dc.green / dc.red, 2.0, 1.0e-12);

        let tri = Item {
            str_req: 30,
            dex_req: 60,
            int_req: 90,
            level: 80,
            quality: 10,
            sockets: 4,
        };
        let tc = socket_chances(tri).unwrap();
        let tri_non_white = 1.0 - tc.white;
        approx_eq(tc.red / tri_non_white, 30.0 / 180.0, 1.0e-12);
        approx_eq(tc.green / tri_non_white, 60.0 / 180.0, 1.0e-12);
        approx_eq(tc.blue / tri_non_white, 90.0 / 180.0, 1.0e-12);
    }

    #[test]
    fn chromatic_distribution_rescues_all_white_consistently_across_targets() {
        let item = Item {
            str_req: 0,
            dex_req: 0,
            int_req: 155,
            level: 84,
            quality: 20,
            sockets: 4,
        };
        let odds = build_odds(item);
        let probs = chromatic_outcome_probs(&odds);

        assert_eq!(probs[0][0][0], 0.0);
        approx_eq(
            hit_from_probs(
                &probs,
                odds.sockets,
                Want {
                    red: 0,
                    green: 0,
                    blue: 0,
                },
            ),
            1.0,
            1.0e-12,
        );

        let all_white = odds.full[3].powi(i32::from(odds.sockets));
        let want_one_red = Want {
            red: 1,
            green: 0,
            blue: 0,
        };
        approx_eq(
            hit_from_probs(&probs, odds.sockets, want_one_red),
            hit(&odds, 0, want_one_red) + all_white * odds.colours[0],
            1.0e-12,
        );

        let want_two = Want {
            red: 1,
            green: 0,
            blue: 1,
        };
        approx_eq(
            hit_from_probs(&probs, odds.sockets, want_two),
            hit(&odds, 0, want_two),
            1.0e-12,
        );

        let one_socket = Item { sockets: 1, ..item };
        let one_odds = build_odds(one_socket);
        let one_probs = chromatic_outcome_probs(&one_odds);
        approx_eq(
            hit_from_probs(&one_probs, 1, want_one_red),
            one_odds.colours[0],
            1.0e-12,
        );
    }

    #[test]
    fn repeats_aggregates_splits_by_outcome_tuple_before_squaring() {
        let item = Item {
            str_req: 80,
            dex_req: 40,
            int_req: 0,
            level: 80,
            quality: 20,
            sockets: 2,
        };
        let odds = build_odds(item);

        // Brute-force ordered state probabilities for guaranteed = 1 on 2 sockets,
        // where either socket 0 or socket 1 is equally likely to be the forced one.
        let mut ordered = [[0.0_f64; 4]; 4];
        for c0 in 0..4 {
            for c1 in 0..4 {
                let p_force0 = if c0 < 3 {
                    odds.colours[c0] * odds.full[c1]
                } else {
                    0.0
                };
                let p_force1 = if c1 < 3 {
                    odds.colours[c1] * odds.full[c0]
                } else {
                    0.0
                };
                ordered[c0][c1] = f64::midpoint(p_force0, p_force1);
            }
        }
        let expected_g1: f64 = ordered.iter().flatten().map(|&p| p * p).sum();
        approx_eq(repeats(&odds, 1), expected_g1, 1.0e-12);

        // Brute-force ordered state probabilities for rescue-all-white on 2 sockets.
        let mut rescue = [[0.0_f64; 4]; 4];
        for c0 in 0..4 {
            for c1 in 0..4 {
                rescue[c0][c1] = odds.full[c0] * odds.full[c1];
            }
        }
        let all_white = rescue[3][3];
        rescue[3][3] = 0.0;
        for c in 0..3 {
            rescue[c][3] += 0.5 * all_white * odds.colours[c];
            rescue[3][c] += 0.5 * all_white * odds.colours[c];
        }
        let expected_rescue: f64 = rescue.iter().flatten().map(|&p| p * p).sum();
        let chr_probs = chromatic_outcome_probs(&odds);
        approx_eq(
            repeats_from_probs(&chr_probs, odds.sockets),
            expected_rescue,
            1.0e-12,
        );
    }

    #[test]
    fn without_repeats_handles_standard_tiny_clamped_and_certain_hits() {
        approx_eq(
            without_repeats(0.25, 0.2),
            1.0 - 0.75_f64.powf(1.25),
            1.0e-12,
        );
        approx_eq(without_repeats(1.0e-10, 0.2), 1.25e-10, 1.0e-22);
        approx_eq(without_repeats(0.8, 0.6), 1.0 - 0.2_f64.powf(1.25), 1.0e-12);
        assert_eq!(without_repeats(1.0, 0.5), 1.0);
    }

    #[test]
    fn bench_methods_match_independent_ordered_enumeration_and_cost_math() {
        let item = Item {
            str_req: 60,
            dex_req: 120,
            int_req: 0,
            level: 54,
            quality: 0,
            sockets: 4,
        };
        let want = Want {
            red: 1,
            green: 1,
            blue: 1,
        };
        let sc = socket_chances(item).unwrap();
        let full = [sc.red, sc.green, sc.blue, sc.white];
        let nw = 1.0 - sc.white;
        let colours = [sc.red / nw, sc.green / nw, sc.blue / nw];
        let list = methods(item, want).unwrap();

        let brute_bench = |guaranteed: usize| -> f64 {
            let mut sum = 0.0;
            let domains = [
                if guaranteed > 0 { 3 } else { 4 },
                if guaranteed > 1 { 3 } else { 4 },
                if guaranteed > 2 { 3 } else { 4 },
                if guaranteed > 3 { 3 } else { 4 },
            ];
            for s0 in 0..domains[0] {
                let p0 = if guaranteed > 0 {
                    colours[s0]
                } else {
                    full[s0]
                };
                for s1 in 0..domains[1] {
                    let p1 = if guaranteed > 1 {
                        colours[s1]
                    } else {
                        full[s1]
                    };
                    for s2 in 0..domains[2] {
                        let p2 = if guaranteed > 2 {
                            colours[s2]
                        } else {
                            full[s2]
                        };
                        for s3 in 0..domains[3] {
                            let p3 = if guaranteed > 3 {
                                colours[s3]
                            } else {
                                full[s3]
                            };
                            let mut counts = [0u8; 4];
                            counts[s0] += 1;
                            counts[s1] += 1;
                            counts[s2] += 1;
                            counts[s3] += 1;
                            if counts[0] >= want.red
                                && counts[1] >= want.green
                                && counts[2] >= want.blue
                            {
                                sum += p0 * p1 * p2 * p3;
                            }
                        }
                    }
                }
            }
            sum
        };

        for (id, expected_cost, guaranteed) in [
            (MethodId::Two, 5, 2),
            (MethodId::Three, 20, 3),
            (MethodId::Four, 75, 4),
        ] {
            let m = list.iter().find(|m| m.id == id).unwrap();
            assert_eq!(m.cost, expected_cost);
            let exp_chance = brute_bench(guaranteed);
            approx_eq(m.chance.unwrap(), exp_chance, 1.0e-12);
            approx_eq(m.tries.unwrap(), 1.0 / exp_chance, 1.0e-9);
            approx_eq(
                m.average.unwrap(),
                f64::from(expected_cost) / exp_chance,
                1.0e-9,
            );
        }
    }

    #[test]
    fn chromatic_method_matches_independent_rescue_enumeration_and_repeat_adjustment() {
        let item = Item {
            str_req: 60,
            dex_req: 120,
            int_req: 0,
            level: 54,
            quality: 0,
            sockets: 4,
        };
        let sc = socket_chances(item).unwrap();
        let full = [sc.red, sc.green, sc.blue, sc.white];
        let nw = 1.0 - sc.white;
        let colours = [sc.red / nw, sc.green / nw, sc.blue / nw];

        let mut rescue = [[[[0.0_f64; 4]; 4]; 4]; 4];
        for (s0, p0) in full.iter().enumerate() {
            for (s1, p1) in full.iter().enumerate() {
                for (s2, p2) in full.iter().enumerate() {
                    for (s3, p3) in full.iter().enumerate() {
                        rescue[s0][s1][s2][s3] = p0 * p1 * p2 * p3;
                    }
                }
            }
        }
        let all_white = rescue[3][3][3][3];
        rescue[3][3][3][3] = 0.0;
        for (c, &col_p) in colours.iter().enumerate() {
            let add = 0.25 * all_white * col_p;
            rescue[c][3][3][3] += add;
            rescue[3][c][3][3] += add;
            rescue[3][3][c][3] += add;
            rescue[3][3][3][c] += add;
        }
        let expected_repeat: f64 = rescue
            .iter()
            .flatten()
            .flatten()
            .flatten()
            .map(|&p| p * p)
            .sum();

        for target in [
            Want {
                red: 1,
                green: 0,
                blue: 0,
            },
            Want {
                red: 1,
                green: 1,
                blue: 1,
            },
        ] {
            let mut raw_hit = 0.0;
            for (s0, plane) in rescue.iter().enumerate() {
                for (s1, grid) in plane.iter().enumerate() {
                    for (s2, row) in grid.iter().enumerate() {
                        for (s3, &prob) in row.iter().enumerate() {
                            let mut counts = [0u8; 4];
                            counts[s0] += 1;
                            counts[s1] += 1;
                            counts[s2] += 1;
                            counts[s3] += 1;
                            if counts[0] >= target.red
                                && counts[1] >= target.green
                                && counts[2] >= target.blue
                            {
                                raw_hit += prob;
                            }
                        }
                    }
                }
            }
            let rolls = 1.0 / (1.0 - expected_repeat.min(1.0 - raw_hit));
            let expected_chance = 1.0 - (1.0 - raw_hit).powf(rolls);
            let target_list = methods(item, target).unwrap();
            let chr = target_list
                .iter()
                .find(|m| m.id == MethodId::Chromatic)
                .unwrap();
            assert_eq!(chr.cost, 1);
            approx_eq(chr.chance.unwrap(), expected_chance, 1.0e-12);
            approx_eq(chr.tries.unwrap(), 1.0 / expected_chance, 1.0e-9);
            approx_eq(chr.average.unwrap(), 1.0 / expected_chance, 1.0e-9);
        }
    }

    #[test]
    fn tries_to_handles_standard_tiny_overflow_and_invalid_inputs() {
        assert_eq!(tries_to(0.1, 0.9), Some(22));
        assert_eq!(tries_to(1.0, 0.99), Some(1));
        assert_eq!(tries_to(1.0e-10, 0.5), Some(6_931_471_806));
        assert_eq!(tries_to(1.0e-310, 0.9), Some(u64::MAX));
        assert_eq!(tries_to(0.0, 0.9), None);
        assert_eq!(tries_to(-0.2, 0.9), None);
        assert_eq!(tries_to(f64::NAN, 0.9), None);
        assert_eq!(tries_to(0.5, 0.0), None);
        assert_eq!(tries_to(0.5, 1.0), None);
    }

    #[test]
    fn zero_wanted_colours_returns_probability_one() {
        for item in [
            Item {
                str_req: 2,
                dex_req: 2,
                int_req: 7,
                level: 84,
                quality: 20,
                sockets: 1,
            },
            Item {
                str_req: 1,
                dex_req: 2,
                int_req: 4,
                level: 84,
                quality: 20,
                sockets: 6,
            },
            Item {
                str_req: 0,
                dex_req: 0,
                int_req: 0,
                level: 84,
                quality: 20,
                sockets: 4,
            },
        ] {
            let list = methods(
                item,
                Want {
                    red: 0,
                    green: 0,
                    blue: 0,
                },
            )
            .unwrap();
            for m in list.iter().filter(|m| m.chance.is_some()) {
                assert_eq!(m.chance, Some(1.0));
                assert_eq!(m.tries, Some(1.0));
                assert_eq!(m.average, Some(f64::from(m.cost)));
            }
        }
    }

    #[test]
    fn methods_support_zero_attributes_mark_unusable_bench_and_sort_cheapest_first() {
        let item = Item {
            str_req: 0,
            dex_req: 0,
            int_req: 0,
            level: 80,
            quality: 20,
            sockets: 3,
        };
        let want = Want {
            red: 1,
            green: 1,
            blue: 1,
        };
        let list = methods(item, want).unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[3].id, MethodId::Four);
        assert_eq!(list[3].needs, Some(4));
        assert_eq!(list[3].chance, None);

        let avgs: Vec<f64> = list[..3].iter().map(|m| m.average.unwrap()).collect();
        assert!(avgs[0] <= avgs[1] && avgs[1] <= avgs[2]);
    }

    #[test]
    fn rejects_invalid_level_sockets_and_wanted_counts() {
        let base = Item {
            str_req: 0,
            dex_req: 0,
            int_req: 0,
            level: 80,
            quality: 0,
            sockets: 4,
        };
        assert_eq!(
            socket_chances(Item { level: 0, ..base }),
            Err(ChromaticsError::InvalidLevel(0))
        );
        assert_eq!(
            socket_chances(Item { level: 101, ..base }),
            Err(ChromaticsError::InvalidLevel(101))
        );
        assert_eq!(
            socket_chances(Item { sockets: 0, ..base }),
            Err(ChromaticsError::InvalidSockets(0))
        );
        assert_eq!(
            socket_chances(Item { sockets: 7, ..base }),
            Err(ChromaticsError::InvalidSockets(7))
        );
        assert_eq!(
            methods(
                base,
                Want {
                    red: 2,
                    green: 2,
                    blue: 1,
                }
            ),
            Err(ChromaticsError::TooManyWanted {
                wanted: 5,
                sockets: 4,
            })
        );
    }
}

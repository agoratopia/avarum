//! Pure Faustus Currency Exchange integer-ratio and stack-sizing solver for
//! Path of Exile 1 & 2 coarse markets.
//!
//! Faustus limit orders require positive integer quantities in both the
//! **"I Want"** (`want`) and **"I Have"** (`have`) boxes. In coarse markets
//! (where 1-unit rounding shifts the effective rate significantly), naive
//! floating-point prices cannot be entered verbatim and small budgets can lose
//! their entire spread to integer quantization.
//!
//! This module uses accelerated Stern-Brocot rational search to find:
//! - the **smallest clean reduced ratio** (`gcd(want, have) == 1`) inside a
//!   profitable band `[band_low, band_high]` closest to `target_rate`,
//! - the **budget-scaled full order pair** maximizing `have <= max_have_qty`
//!   while staying inside the profitable band, and
//! - **paired buy + sell maker spread feasibility** verifying strictly positive
//!   net spread (`sell_effective > buy_effective`) in exact integer arithmetic.

use serde::{Deserialize, Serialize};

/// Maximum Stern-Brocot iterations (continued-fraction jumps terminate in < 40 steps
/// for all `f64`-distinguishable rationals).
const MAX_SB_ITERS: usize = 256;

/// Upper bound on Stern-Brocot numerator/denominator where `f64` retains unit precision (`2^53`).
const MAX_SB_COORD: u128 = 1_u128 << 53;

/// Discrete positive integer Faustus order pair (`I Want : I Have`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RatioPair {
    /// Positive integer entered in the Faustus "I Want" box.
    pub want: u64,
    /// Positive integer entered in the Faustus "I Have" box.
    pub have: u64,
}

impl RatioPair {
    /// Constructs a new [`RatioPair`], returning `None` if either quantity is zero.
    pub const fn new(want: u64, have: u64) -> Option<Self> {
        if want == 0 || have == 0 {
            None
        } else {
            Some(Self { want, have })
        }
    }

    /// Realized Faustus ratio (`want / have`, units received per unit paid).
    #[allow(clippy::cast_precision_loss)]
    pub fn effective_rate(self) -> f64 {
        (self.want as f64) / (self.have as f64)
    }

    /// Realized inverse ratio (`have / want`, units paid per unit received).
    #[allow(clippy::cast_precision_loss)]
    pub fn inverse_rate(self) -> f64 {
        (self.have as f64) / (self.want as f64)
    }

    /// Returns this ratio reduced by `gcd(want, have)`.
    #[must_use]
    pub const fn reduced(self) -> Self {
        let g = gcd_u64(self.want, self.have);
        if g <= 1 {
            self
        } else {
            Self {
                want: self.want / g,
                have: self.have / g,
            }
        }
    }

    /// Formats the pair as `"want : have"` for UI display and 1-click copy.
    pub fn format_ratio(self) -> String {
        format!("{} : {}", self.want, self.have)
    }
}

/// Single-leg Faustus integer-ratio and stack-sizing solution.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RatioSolution {
    /// Smallest clean reduced integer pair (`gcd == 1`) inside `[band_low, band_high]`
    /// independent of `max_have_qty` (for display and feasibility comparison).
    pub unbounded_smallest: RatioPair,
    /// Smallest clean reduced integer pair fitting `have <= max_have_qty`, if feasible.
    pub smallest: Option<RatioPair>,
    /// Budget-scaled full order pair maximizing `have <= max_have_qty` while staying
    /// inside `[band_low, band_high]`, if feasible.
    pub scaled: Option<RatioPair>,
    /// Realized `want / have` rate of `scaled` (or `unbounded_smallest` when unexecutable).
    pub effective_rate: f64,
    /// Relative drift from `target_rate`: `(effective_rate - target_rate) / target_rate`.
    pub residual_margin: f64,
    /// Exact integer "I Have" order total (`scaled.have`, or `0` when unexecutable).
    pub order_have_total: u64,
    /// Exact integer "I Want" order total (`scaled.want`, or `0` when unexecutable).
    pub order_want_total: u64,
    /// `true` when an integer pair inside `[band_low, band_high]` fits `max_have_qty`.
    pub executable: bool,
}

/// One leg of a solved maker spread in Faustus `I Want : I Have` orientation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpreadLegRatio {
    /// Smallest clean reduced integer pair (`I Want : I Have`) independent of budget.
    pub unbounded_smallest: RatioPair,
    /// Smallest clean reduced integer pair fitting the active cap, if executable.
    pub smallest: Option<RatioPair>,
    /// Budget-scaled full order pair maximizing size within the active cap, if executable.
    pub scaled: Option<RatioPair>,
    /// Realized unit price in **pricing currency per 1 item**
    /// (for buy: `have / want`; for sell: `want / have`).
    pub effective_price: f64,
    /// Relative drift from this leg's target price: `(effective_price - target) / target`.
    pub price_drift: f64,
    /// `true` when this leg fits within its active cap.
    pub executable: bool,
}

/// Paired buy + sell Faustus integer-ratio solution for a maker spread.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpreadRatioSolution {
    /// Buy leg (`I Want`: item, `I Have`: pricing currency).
    pub buy: SpreadLegRatio,
    /// Sell leg (`I Want`: pricing currency, `I Have`: item).
    pub sell: SpreadLegRatio,
    /// Residual net spread after integer rounding (`sell.effective_price / buy.effective_price - 1.0`).
    pub residual_spread: f64,
    /// `true` when both legs fit within `max_have_pricing_qty` (and sell `have <= buy_scaled.want`)
    /// with strictly positive net spread (`sell_effective > buy_effective`).
    pub executable: bool,
}

/// Computes the greatest common divisor of two `u64` integers.
pub const fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

#[allow(clippy::cast_precision_loss)]
fn to_f64_u64(n: u64) -> f64 {
    n as f64
}

#[allow(clippy::cast_precision_loss)]
fn to_f64_u128(n: u128) -> f64 {
    n as f64
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn f64_to_u64_clamped(v: f64) -> Option<u64> {
    if !v.is_finite() || v < 1.0 {
        return None;
    }
    if v >= to_f64_u64(u64::MAX) {
        return Some(u64::MAX);
    }
    Some(v as u64)
}

/// Largest `have <= u64::MAX` for which `have * band_low` can still produce a `want <= u64::MAX`.
/// Largest integer exactly representable in IEEE-754 `f64` (`2^53`).
const MAX_EXACT_F64_INT: u64 = 1_u64 << 53;

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn max_have_for_u64_want(band_low: f64) -> u64 {
    if !band_low.is_finite() || band_low <= 0.0 {
        return 0;
    }
    if band_low <= 1.0 {
        return MAX_EXACT_F64_INT;
    }
    let limit = (to_f64_u64(MAX_EXACT_F64_INT) / band_low).floor();
    if !limit.is_finite() || limit < 1.0 {
        0
    } else if limit >= to_f64_u64(MAX_EXACT_F64_INT) {
        MAX_EXACT_F64_INT
    } else {
        limit as u64
    }
}

/// Returns the integer `want >= 1` closest to `target_rate * have` such that
/// `band_low <= want / have <= band_high`, or `None` if no such integer fits in `2^53`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn best_want_for_have(have: u64, band_low: f64, band_high: f64, target_rate: f64) -> Option<u64> {
    if have == 0 || have > MAX_EXACT_F64_INT {
        return None;
    }
    let h = to_f64_u64(have);
    let max_exact_f = to_f64_u64(MAX_EXACT_F64_INT);

    let lo_raw = (h * band_low).ceil();
    if !lo_raw.is_finite() || lo_raw > max_exact_f {
        return None;
    }
    let mut lo = if lo_raw < 1.0 { 1_u64 } else { lo_raw as u64 };
    while lo > 1 && to_f64_u64(lo - 1) / h >= band_low {
        lo -= 1;
    }
    while to_f64_u64(lo) / h < band_low {
        lo = lo.checked_add(1)?;
        if lo > MAX_EXACT_F64_INT {
            return None;
        }
    }

    let hi_raw = (h * band_high).floor();
    if !hi_raw.is_finite() || hi_raw < 1.0 {
        return None;
    }
    let mut hi = if hi_raw >= max_exact_f {
        MAX_EXACT_F64_INT
    } else {
        hi_raw as u64
    };
    while hi < MAX_EXACT_F64_INT && to_f64_u64(hi + 1) / h <= band_high {
        hi += 1;
    }
    while to_f64_u64(hi) / h > band_high {
        if hi <= 1 {
            return None;
        }
        hi -= 1;
    }

    if lo > hi {
        return None;
    }

    let ideal = (h * target_rate).round();
    let cand = if !ideal.is_finite() || ideal <= to_f64_u64(lo) {
        lo
    } else if ideal >= to_f64_u64(hi) {
        hi
    } else {
        (ideal as u64).clamp(lo, hi)
    };

    // Guard against exact half-way rounding bias by checking immediate neighbors in [lo, hi].
    let mut best = cand;
    let mut best_err = (to_f64_u64(best) / h - target_rate).abs();
    if cand > lo {
        let prev = cand - 1;
        let err = (to_f64_u64(prev) / h - target_rate).abs();
        if err < best_err {
            best = prev;
            best_err = err;
        }
    }
    if cand < hi {
        let next = cand + 1;
        let err = (to_f64_u64(next) / h - target_rate).abs();
        if err < best_err {
            best = next;
        }
    }

    Some(best)
}

/// Finds the unit fraction `1 : q` (`want == 1`, `1 <= q <= max_have`) inside
/// `[band_low, band_high]` whose reciprocal price `q` is closest to `1 / target_rate`,
/// breaking exact ties in favor of smaller `q` (higher realized `want / have`).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn unit_fraction_in_band_capped(
    band_low: f64,
    band_high: f64,
    target_rate: f64,
    max_have: Option<u64>,
) -> Option<RatioPair> {
    if band_low > 1.0 {
        return None;
    }
    let q_lo_raw = (1.0 / band_high).ceil();
    let q_hi_raw = (1.0 / band_low).floor();
    if !q_lo_raw.is_finite() || !q_hi_raw.is_finite() || q_hi_raw < 1.0 {
        return None;
    }
    let max_q = max_have.unwrap_or(MAX_EXACT_F64_INT).min(MAX_EXACT_F64_INT);
    if max_q == 0 {
        return None;
    }
    let max_q_f = to_f64_u64(max_q);
    if 1.0 / max_q_f > band_high {
        return None;
    }

    let mut q_lo = if q_lo_raw < 1.0 {
        1_u64
    } else if q_lo_raw >= max_q_f {
        max_q
    } else {
        q_lo_raw as u64
    };
    while q_lo > 1 && 1.0 / to_f64_u64(q_lo - 1) <= band_high {
        q_lo -= 1;
    }
    while 1.0 / to_f64_u64(q_lo) > band_high {
        q_lo = q_lo.checked_add(1)?;
        if q_lo > max_q {
            return None;
        }
    }

    let mut q_hi = if q_hi_raw >= max_q_f {
        max_q
    } else {
        q_hi_raw as u64
    };
    while q_hi < max_q && 1.0 / to_f64_u64(q_hi + 1) >= band_low {
        q_hi += 1;
    }
    while 1.0 / to_f64_u64(q_hi) < band_low {
        if q_hi <= 1 {
            return None;
        }
        q_hi -= 1;
    }

    if q_lo > q_hi {
        return None;
    }

    let target_q = 1.0 / target_rate.clamp(band_low, band_high);
    let ideal = target_q.round();
    let cand = if !ideal.is_finite() || ideal <= to_f64_u64(q_lo) {
        q_lo
    } else if ideal >= to_f64_u64(q_hi) {
        q_hi
    } else {
        (ideal as u64).clamp(q_lo, q_hi)
    };

    // Guard against half-way rounding bias; break ties toward smaller `have`
    // (higher realized `want / have`).
    let mut best = cand;
    let mut best_err = (to_f64_u64(best) - target_q).abs();
    if cand > q_lo {
        let prev = cand - 1;
        let err = (to_f64_u64(prev) - target_q).abs();
        if err <= best_err {
            best = prev;
            best_err = err;
        }
    }
    if cand < q_hi {
        let next = cand + 1;
        let err = (to_f64_u64(next) - target_q).abs();
        if err < best_err {
            best = next;
        }
    }

    Some(RatioPair {
        want: 1,
        have: best,
    })
}

/// Computes an accelerated Stern-Brocot jump multiplier `k >= 1` clamped to `MAX_SB_COORD`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn sb_jump_count(
    num: f64,
    den: f64,
    base_n: u128,
    base_d: u128,
    step_n: u128,
    step_d: u128,
) -> u128 {
    let mut k: u128 = if den > 0.0 && num > 0.0 {
        let raw = (num / den).floor();
        if raw.is_finite() && raw >= 1.0 {
            raw.min(to_f64_u128(MAX_SB_COORD)) as u128
        } else {
            1
        }
    } else {
        1
    };
    if let Some(lim) = MAX_SB_COORD.saturating_sub(base_n).checked_div(step_n) {
        k = k.min(lim).max(1);
    }
    if let Some(lim) = MAX_SB_COORD.saturating_sub(base_d).checked_div(step_d) {
        k = k.min(lim).max(1);
    }
    k
}

/// Finds the cleanest reduced integer ratio (`want : have`, `gcd == 1`)
/// with `band_low <= want / have <= band_high`:
/// - prefers whole-number ratios (`want : 1` or `1 : have`) closest to
///   `target_rate` whenever one lies inside the band, and
/// - falls back to Stern-Brocot minimal-denominator search only when no
///   whole-number ratio fits `[band_low, band_high]`.
///
/// Returns `None` for non-finite, non-positive, or inverted bands, or if no
/// `u64`-representable rational exists inside the band.
pub fn simplest_rational_in_band(
    band_low: f64,
    band_high: f64,
    target_rate: f64,
) -> Option<RatioPair> {
    if !band_low.is_finite()
        || !band_high.is_finite()
        || !target_rate.is_finite()
        || band_low <= 0.0
        || band_high < band_low
        || target_rate <= 0.0
    {
        return None;
    }

    let target = target_rate.clamp(band_low, band_high);

    if target >= 1.0 {
        // Fast path 1: whole-number `want : 1` closest to `target`.
        if let Some(want) = best_want_for_have(1, band_low, band_high, target) {
            return Some(RatioPair { want, have: 1 });
        }
        // Fast path 2: unit fraction `1 : have` closest to `target`.
        if let Some(unit_pair) = unit_fraction_in_band_capped(band_low, band_high, target, None) {
            return Some(unit_pair);
        }
    } else {
        // Fast path 1 (sub-unit target): unit fraction `1 : have` closest to `target`.
        if let Some(unit_pair) = unit_fraction_in_band_capped(band_low, band_high, target, None) {
            return Some(unit_pair);
        }
        // Fast path 2: whole-number `want : 1` closest to `target`.
        if let Some(want) = best_want_for_have(1, band_low, band_high, target) {
            return Some(RatioPair { want, have: 1 });
        }
    }

    // General case: accelerated Stern-Brocot search finds the unique minimal-denominator
    // rational in `[band_low, band_high]` in O(log max(want, have)) steps.
    let mut lo_n: u128 = 0;
    let mut lo_d: u128 = 1;
    let mut hi_n: u128 = 1;
    let mut hi_d: u128 = 0;

    for _ in 0..MAX_SB_ITERS {
        let m_n = lo_n.checked_add(hi_n)?;
        let m_d = lo_d.checked_add(hi_d)?;
        if m_n > MAX_SB_COORD || m_d > MAX_SB_COORD {
            break;
        }
        let m_rate = to_f64_u128(m_n) / to_f64_u128(m_d);
        if m_rate >= band_low && m_rate <= band_high {
            let have = u64::try_from(m_d).ok()?;
            let want = best_want_for_have(have, band_low, band_high, target)
                .unwrap_or_else(|| u64::try_from(m_n).unwrap_or(u64::MAX));
            return Some(RatioPair { want, have }.reduced());
        }
        if m_rate < band_low {
            let num = band_low * to_f64_u128(lo_d) - to_f64_u128(lo_n);
            let den = to_f64_u128(hi_n) - band_low * to_f64_u128(hi_d);
            let mut k = sb_jump_count(num, den, lo_n, lo_d, hi_n, hi_d);
            while k > 1 {
                let cand_n = lo_n.saturating_add(k.saturating_mul(hi_n));
                let cand_d = lo_d.saturating_add(k.saturating_mul(hi_d));
                if cand_d > 0 && to_f64_u128(cand_n) / to_f64_u128(cand_d) < band_low {
                    break;
                }
                k = if k <= 4 { k - 1 } else { k / 2 };
            }
            lo_n = lo_n.checked_add(k.checked_mul(hi_n)?)?;
            lo_d = lo_d.checked_add(k.checked_mul(hi_d)?)?;
        } else {
            let num = to_f64_u128(hi_n) - band_high * to_f64_u128(hi_d);
            let den = band_high * to_f64_u128(lo_d) - to_f64_u128(lo_n);
            let mut k = sb_jump_count(num, den, hi_n, hi_d, lo_n, lo_d);
            while k > 1 {
                let cand_n = hi_n.saturating_add(k.saturating_mul(lo_n));
                let cand_d = hi_d.saturating_add(k.saturating_mul(lo_d));
                if cand_d > 0 && to_f64_u128(cand_n) / to_f64_u128(cand_d) > band_high {
                    break;
                }
                k = if k <= 4 { k - 1 } else { k / 2 };
            }
            hi_n = hi_n.checked_add(k.checked_mul(lo_n)?)?;
            hi_d = hi_d.checked_add(k.checked_mul(lo_d)?)?;
        }
    }

    for (n, d) in [(lo_n, lo_d), (hi_n, hi_d)] {
        if n > 0 && d > 0 {
            let r = to_f64_u128(n) / to_f64_u128(d);
            if r >= band_low
                && r <= band_high
                && let (Ok(want), Ok(have)) = (u64::try_from(n), u64::try_from(d))
            {
                return Some(RatioPair { want, have }.reduced());
            }
        }
    }

    None
}

/// Solves a single Faustus Currency Exchange order leg (`effective_rate = want / have`).
///
/// - Computes `unbounded_smallest`, the cleanest reduced pair (`gcd == 1`)
///   inside `[band_low, band_high]` closest to `target_rate` (preferring whole-number
///   `want : 1` or `1 : have` ratios whenever one fits the band).
/// - When `max_have_qty` is `Some(cap)`:
///   - Finds the active `smallest` fitting `have <= cap` (using `unbounded_smallest`
///     when it fits, or the closest smaller in-band unit fraction `1 : q` with `q <= cap`).
///   - If no in-band ratio fits `cap`, returns an unexecutable solution
///     (`executable = false`, `smallest = None`, `scaled = None`) while preserving
///     `unbounded_smallest` for display.
///   - Otherwise scales `scaled = k * smallest` for the largest integer `k >= 1`
///     fitting `have <= cap`, preserving the exact same rate and partial-fill unit.
/// - When `max_have_qty` is `None`, `smallest` and `scaled` both equal
///   `unbounded_smallest` and `executable` is `true`.
///
/// Returns `None` only when inputs are non-finite, non-positive, or inverted
/// (`band_low > band_high`).
pub fn solve_ratio(
    target_rate: f64,
    band_low: f64,
    band_high: f64,
    max_have_qty: Option<u64>,
) -> Option<RatioSolution> {
    let unbounded_smallest = simplest_rational_in_band(band_low, band_high, target_rate)?;

    let Some(cap) = max_have_qty else {
        let eff = unbounded_smallest.effective_rate();
        return Some(RatioSolution {
            unbounded_smallest,
            smallest: Some(unbounded_smallest),
            scaled: Some(unbounded_smallest),
            effective_rate: eff,
            residual_margin: (eff - target_rate) / target_rate,
            order_have_total: unbounded_smallest.have,
            order_want_total: unbounded_smallest.want,
            executable: true,
        });
    };

    let eff_cap = cap.min(max_have_for_u64_want(band_low));
    let active_smallest = if eff_cap == 0 {
        None
    } else if unbounded_smallest.have <= eff_cap {
        Some(unbounded_smallest)
    } else {
        // When `unbounded_smallest` is a unit fraction `1 : q_best` closest to
        // `target_rate`, a smaller in-band unit fraction `1 : q` with `q <= eff_cap`
        // can still fit the cap.
        unit_fraction_in_band_capped(band_low, band_high, target_rate, Some(eff_cap))
    };

    let Some(smallest) = active_smallest else {
        let eff = unbounded_smallest.effective_rate();
        return Some(RatioSolution {
            unbounded_smallest,
            smallest: None,
            scaled: None,
            effective_rate: eff,
            residual_margin: (eff - target_rate) / target_rate,
            order_have_total: 0,
            order_want_total: 0,
            executable: false,
        });
    };

    let k_have = eff_cap / smallest.have;
    let k_want = u64::MAX / smallest.want;
    let k = k_have.min(k_want).max(1);
    let scaled = RatioPair {
        want: smallest.want.checked_mul(k)?,
        have: smallest.have.checked_mul(k)?,
    };

    let eff = scaled.effective_rate();
    Some(RatioSolution {
        unbounded_smallest,
        smallest: Some(smallest),
        scaled: Some(scaled),
        effective_rate: eff,
        residual_margin: (eff - target_rate) / target_rate,
        order_have_total: scaled.have,
        order_want_total: scaled.want,
        executable: true,
    })
}

/// Solves a single Faustus Currency Exchange order leg sized to an exact
/// user-supplied `have_qty` (such as the exact item stack held in stash when
/// placing a Sell order).
///
/// - Computes `unbounded_smallest` (`gcd == 1`) inside `[band_low, band_high]`
///   closest to `target_rate`.
/// - First tries an exact-stack fit (`have == have_qty`) picking the integer
///   `want` closest to `have_qty * target_rate` inside `[band_low, band_high]`.
/// - Rejects exact-stack fits that are strictly dominated by the clean multiple
///   `k * smallest` (giving away extra `have` units for zero extra `want`, e.g.
///   `2 : 49` vs `2 : 40` on a `1 : 20` Divine market).
/// - When no non-dominated exact-stack ratio fits `[band_low, band_high]`,
///   falls back to [`solve_ratio`] (`k * smallest` with `have <= have_qty`),
///   leaving `have_qty - scaled.have` leftover units.
///
/// Returns `None` only for non-finite, non-positive, or inverted bands.
pub fn solve_ratio_for_exact_have(
    target_rate: f64,
    band_low: f64,
    band_high: f64,
    have_qty: u64,
) -> Option<RatioSolution> {
    let unbounded_smallest = simplest_rational_in_band(band_low, band_high, target_rate)?;
    if have_qty == 0 {
        let eff = unbounded_smallest.effective_rate();
        return Some(RatioSolution {
            unbounded_smallest,
            smallest: None,
            scaled: None,
            effective_rate: eff,
            residual_margin: (eff - target_rate) / target_rate,
            order_have_total: 0,
            order_want_total: 0,
            executable: false,
        });
    }

    let clean_sol = solve_ratio(target_rate, band_low, band_high, Some(have_qty))?;
    let eff_cap = have_qty.min(max_have_for_u64_want(band_low));
    if eff_cap == have_qty
        && let Some(want) = best_want_for_have(have_qty, band_low, band_high, target_rate)
    {
        let dominated_by_clean = clean_sol
            .scaled
            .is_some_and(|c| c.have < have_qty && want <= c.want);
        if !dominated_by_clean {
            let exact = RatioPair {
                want,
                have: have_qty,
            };
            let smallest = clean_sol.smallest.unwrap_or_else(|| exact.reduced());
            let eff = exact.effective_rate();
            return Some(RatioSolution {
                unbounded_smallest,
                smallest: Some(smallest),
                scaled: Some(exact),
                effective_rate: eff,
                residual_margin: (eff - target_rate) / target_rate,
                order_have_total: exact.have,
                order_want_total: exact.want,
                executable: true,
            });
        }
    }

    Some(clean_sol)
}

/// Solves a Faustus Buy leg (`I Want: items`, `I Have: pricing currency`) sized to
/// a user-supplied `want_items` item count at unit price `have / want ∈ [buy_low, buy_high]`.
///
/// - Prefers an exact `want == want_items` integer pair whenever an integer `have >= 1`
///   lands inside `[buy_low, buy_high]` closest to `buy_target`.
/// - Falls back to clean multiples `k * unbounded_smallest` with `k * want <= want_items`
///   when no exact-stack integer `have` lies inside the profitable band (for example,
///   cheap bulk items priced in Divines such as `5,500 : 1 div`).
///
/// Returns `None` only for invalid, non-finite, non-positive, or inverted bands.
pub fn solve_buy_ratio_for_exact_want(
    buy_target: f64,
    buy_low: f64,
    buy_high: f64,
    want_items: u64,
) -> Option<RatioSolution> {
    if !buy_target.is_finite()
        || !buy_low.is_finite()
        || !buy_high.is_finite()
        || buy_target <= 0.0
        || buy_low <= 0.0
        || buy_high < buy_low
    {
        return None;
    }
    let target = buy_target.clamp(buy_low, buy_high);
    let faustus_target = 1.0 / target;
    let faustus_low = 1.0 / buy_high;
    let faustus_high = 1.0 / buy_low;
    let unbounded_smallest = simplest_rational_in_band(faustus_low, faustus_high, faustus_target)?;

    if want_items == 0 {
        let eff = unbounded_smallest.effective_rate();
        return Some(RatioSolution {
            unbounded_smallest,
            smallest: None,
            scaled: None,
            effective_rate: eff,
            residual_margin: (eff - faustus_target) / faustus_target,
            order_have_total: 0,
            order_want_total: 0,
            executable: false,
        });
    }

    let mult = want_items / unbounded_smallest.want;
    if let Some(have) = best_want_for_have(want_items, buy_low, buy_high, target) {
        let next_mult = mult.saturating_add(1);
        let dominated_by_clean = unbounded_smallest
            .want
            .checked_mul(next_mult)
            .zip(unbounded_smallest.have.checked_mul(next_mult))
            .is_some_and(|(next_want, next_have)| next_want > want_items && next_have <= have);
        if !dominated_by_clean {
            let exact = RatioPair {
                want: want_items,
                have,
            };
            let smallest = if unbounded_smallest.want <= want_items {
                unbounded_smallest
            } else {
                exact.reduced()
            };
            let eff = exact.effective_rate();
            return Some(RatioSolution {
                unbounded_smallest,
                smallest: Some(smallest),
                scaled: Some(exact),
                effective_rate: eff,
                residual_margin: (eff - faustus_target) / faustus_target,
                order_have_total: exact.have,
                order_want_total: exact.want,
                executable: true,
            });
        }
    }

    if mult >= 1
        && let (Some(want), Some(have)) = (
            unbounded_smallest.want.checked_mul(mult),
            unbounded_smallest.have.checked_mul(mult),
        )
    {
        let scaled = RatioPair { want, have };
        let eff = scaled.effective_rate();
        return Some(RatioSolution {
            unbounded_smallest,
            smallest: Some(unbounded_smallest),
            scaled: Some(scaled),
            effective_rate: eff,
            residual_margin: (eff - faustus_target) / faustus_target,
            order_have_total: scaled.have,
            order_want_total: scaled.want,
            executable: true,
        });
    }

    let eff = unbounded_smallest.effective_rate();
    Some(RatioSolution {
        unbounded_smallest,
        smallest: None,
        scaled: None,
        effective_rate: eff,
        residual_margin: (eff - faustus_target) / faustus_target,
        order_have_total: 0,
        order_want_total: 0,
        executable: false,
    })
}

/// Exact integer positivity check for a maker spread:
/// `sell_effective (sell.want / sell.have) > buy_effective (buy.have / buy.want)`.
const fn is_strictly_profitable(buy_pair: RatioPair, sell_pair: RatioPair) -> bool {
    let lhs = (sell_pair.want as u128) * (buy_pair.want as u128);
    let rhs = (sell_pair.have as u128) * (buy_pair.have as u128);
    lhs > rhs
}

/// Solves the buy leg in Faustus orientation (`want = items`, `have = pricing`),
/// where unit item price is `have / want ∈ [price_low, price_high]`.
fn solve_buy_leg(
    buy_target: f64,
    price_low: f64,
    price_high: f64,
    max_have_pricing: Option<u64>,
) -> Option<SpreadLegRatio> {
    if !buy_target.is_finite()
        || !price_low.is_finite()
        || !price_high.is_finite()
        || buy_target <= 0.0
        || price_low <= 0.0
        || price_high < price_low
    {
        return None;
    }
    let faustus_target = 1.0 / buy_target;
    let faustus_low = 1.0 / price_high;
    let faustus_high = 1.0 / price_low;
    let sol = solve_ratio(faustus_target, faustus_low, faustus_high, max_have_pricing)?;
    let active = sol.scaled.unwrap_or(sol.unbounded_smallest);
    let effective_price = active.inverse_rate();
    Some(SpreadLegRatio {
        unbounded_smallest: sol.unbounded_smallest,
        smallest: sol.smallest,
        scaled: sol.scaled,
        effective_price,
        price_drift: (effective_price - buy_target) / buy_target,
        executable: sol.executable,
    })
}

/// Solves the sell leg in Faustus orientation (`want = pricing`, `have = items`),
/// where unit item price is `want / have ∈ [price_low, price_high]`.
fn solve_sell_leg(
    sell_target: f64,
    price_low: f64,
    price_high: f64,
    max_have_items: Option<u64>,
) -> Option<SpreadLegRatio> {
    if !sell_target.is_finite()
        || !price_low.is_finite()
        || !price_high.is_finite()
        || sell_target <= 0.0
        || price_low <= 0.0
        || price_high < price_low
    {
        return None;
    }
    let sol = solve_ratio(sell_target, price_low, price_high, max_have_items)?;
    let active = sol.scaled.unwrap_or(sol.unbounded_smallest);
    let effective_price = active.effective_rate();
    Some(SpreadLegRatio {
        unbounded_smallest: sol.unbounded_smallest,
        smallest: sol.smallest,
        scaled: sol.scaled,
        effective_price,
        price_drift: (effective_price - sell_target) / sell_target,
        executable: sol.executable,
    })
}

fn next_strictly_above(v: f64) -> f64 {
    let step = v.next_up();
    // Nudge slightly above IEEE ULP so float division comparisons stay strictly greater.
    step.max(v * (1.0 + 1.0e-12))
}

fn next_strictly_below(v: f64) -> f64 {
    let step = v.next_down();
    step.min(v * (1.0 - 1.0e-12))
}

fn build_spread_solution(buy: SpreadLegRatio, sell: SpreadLegRatio) -> SpreadRatioSolution {
    let executable = match (buy.scaled, sell.scaled) {
        (Some(bp), Some(sp)) if buy.executable && sell.executable => is_strictly_profitable(bp, sp),
        _ => false,
    };
    let residual_spread = if buy.effective_price > 0.0 {
        sell.effective_price / buy.effective_price - 1.0
    } else {
        0.0
    };
    SpreadRatioSolution {
        buy,
        sell,
        residual_spread,
        executable,
    }
}

#[allow(clippy::too_many_arguments)]
fn try_centered_spread(
    b_target: f64,
    buy_low: f64,
    buy_high: f64,
    s_target: f64,
    sell_low: f64,
    sell_high: f64,
    max_have_pricing_qty: Option<u64>,
) -> Option<SpreadRatioSolution> {
    if b_target >= s_target {
        return None;
    }
    let mid = f64::midpoint(b_target, s_target);
    let b_hi = buy_high.min(mid);
    let s_lo = sell_low.max(mid);
    if buy_low > b_hi || s_lo > sell_high {
        return None;
    }
    let buy_leg = solve_buy_leg(b_target, buy_low, b_hi, max_have_pricing_qty)?;
    let sell_cap = max_have_pricing_qty.map(|_| buy_leg.scaled.map_or(0, |p| p.want));
    let sell_leg = solve_sell_leg(s_target, s_lo, sell_high, sell_cap)?;
    let candidate = build_spread_solution(buy_leg, sell_leg);
    candidate.executable.then_some(candidate)
}

fn unexecutable_spread_solution(
    ref_buy: SpreadLegRatio,
    ref_sell: SpreadLegRatio,
) -> SpreadRatioSolution {
    let residual_spread = if ref_buy.effective_price > 0.0 {
        ref_sell.effective_price / ref_buy.effective_price - 1.0
    } else {
        0.0
    };
    SpreadRatioSolution {
        buy: SpreadLegRatio {
            smallest: None,
            scaled: None,
            executable: false,
            ..ref_buy
        },
        sell: SpreadLegRatio {
            smallest: None,
            scaled: None,
            executable: false,
            ..ref_sell
        },
        residual_spread,
        executable: false,
    }
}

/// Solves paired buy + sell Faustus integer ratios for a single-market maker spread.
///
/// All price parameters (`buy_*`, `sell_*`) are in **pricing currency per 1 item**
/// (matching `crate::spreads::SpreadRow`).
/// - Buy leg uses Faustus orientation `I Want: item`, `I Have: pricing` (`have <= max_have_pricing_qty`).
/// - Sell leg uses Faustus orientation `I Want: pricing`, `I Have: item` (`have <= buy_scaled.want`).
/// - Verifies strictly positive net spread after integer rounding in exact `u128` arithmetic
///   (`sell.want * buy.want > sell.have * buy.have`).
///
/// Returns `None` only for invalid/non-finite/non-positive or inverted inputs.
/// When no integer pair fits `max_have_pricing_qty` with positive spread, returns
/// `Some(SpreadRatioSolution { executable: false, .. })` with `unbounded_smallest`
/// populated for both legs.
pub fn solve_spread_ratios(
    buy_target: f64,
    buy_low: f64,
    buy_high: f64,
    sell_target: f64,
    sell_low: f64,
    sell_high: f64,
    max_have_pricing_qty: Option<u64>,
) -> Option<SpreadRatioSolution> {
    if !buy_target.is_finite()
        || !buy_low.is_finite()
        || !buy_high.is_finite()
        || !sell_target.is_finite()
        || !sell_low.is_finite()
        || !sell_high.is_finite()
        || buy_target <= 0.0
        || buy_low <= 0.0
        || buy_high < buy_low
        || sell_target <= 0.0
        || sell_low <= 0.0
        || sell_high < sell_low
    {
        return None;
    }

    let b_target = buy_target.clamp(buy_low, buy_high);
    let s_target = sell_target.clamp(sell_low, sell_high);

    if let Some(centered) = try_centered_spread(
        b_target,
        buy_low,
        buy_high,
        s_target,
        sell_low,
        sell_high,
        max_have_pricing_qty,
    ) {
        return Some(centered);
    }

    let mut best_exec: Option<SpreadRatioSolution> = None;
    let mut consider = |cand: SpreadRatioSolution| {
        if cand.executable && best_exec.is_none_or(|cur| cand.residual_spread > cur.residual_spread)
        {
            best_exec = Some(cand);
        }
    };

    // Strategy 2: solve buy leg over its full band, then constrain sell strictly above `buy_eff`.
    let full_buy = solve_buy_leg(b_target, buy_low, buy_high, max_have_pricing_qty);
    if let Some(buy_leg) = full_buy
        && buy_leg.executable
        && let Some(bp) = buy_leg.scaled
    {
        let strict_s_lo = sell_low.max(next_strictly_above(buy_leg.effective_price));
        if strict_s_lo <= sell_high
            && let Some(sell_leg) = solve_sell_leg(
                s_target,
                strict_s_lo,
                sell_high,
                max_have_pricing_qty.map(|_| bp.want),
            )
        {
            consider(build_spread_solution(buy_leg, sell_leg));
        }
    }

    // Strategy 3: solve sell leg first (bounded by max buyable items), then constrain buy below `sell_eff`.
    let max_items = max_have_pricing_qty.map(|cap| {
        if cap == 0 {
            0
        } else {
            f64_to_u64_clamped((to_f64_u64(cap) / buy_low).floor()).unwrap_or(0)
        }
    });
    let full_sell = solve_sell_leg(s_target, sell_low, sell_high, max_items);
    if let Some(sell_leg) = full_sell
        && sell_leg.executable
    {
        let strict_b_hi = buy_high.min(next_strictly_below(sell_leg.effective_price));
        if buy_low <= strict_b_hi
            && let Some(buy_leg) =
                solve_buy_leg(b_target, buy_low, strict_b_hi, max_have_pricing_qty)
            && buy_leg.executable
            && let Some(bp) = buy_leg.scaled
            && let Some(resold) = solve_sell_leg(
                s_target,
                sell_low.max(next_strictly_above(buy_leg.effective_price)),
                sell_high,
                max_have_pricing_qty.map(|_| bp.want),
            )
        {
            consider(build_spread_solution(buy_leg, resold));
        }
    }

    if let Some(sol) = best_exec {
        return Some(sol);
    }

    let ref_buy = full_buy.or_else(|| solve_buy_leg(b_target, buy_low, buy_high, None))?;
    let ref_sell = full_sell.or_else(|| solve_sell_leg(s_target, sell_low, sell_high, None))?;
    Some(unexecutable_spread_solution(ref_buy, ref_sell))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcd_handles_basic_and_edge_values() {
        assert_eq!(gcd_u64(11, 8), 1);
        assert_eq!(gcd_u64(110, 80), 10);
        assert_eq!(gcd_u64(0, 7), 7);
        assert_eq!(gcd_u64(7, 0), 7);
        assert_eq!(gcd_u64(48, 18), 6);
    }

    #[test]
    fn coarse_rate_1_37_finds_11_to_8_and_scales_to_110_to_80() {
        let sol = solve_ratio(1.37, 1.35, 1.39, Some(80)).expect("valid solution");
        assert!(sol.executable);
        assert_eq!(sol.unbounded_smallest, RatioPair { want: 11, have: 8 });
        assert_eq!(sol.smallest, Some(RatioPair { want: 11, have: 8 }));
        assert_eq!(
            sol.scaled,
            Some(RatioPair {
                want: 110,
                have: 80
            })
        );
        assert_eq!(sol.order_want_total, 110);
        assert_eq!(sol.order_have_total, 80);
        assert!((sol.effective_rate - 1.375).abs() < 1e-12);
        assert!((sol.residual_margin - (1.375 - 1.37) / 1.37).abs() < 1e-12);
        assert_eq!(sol.unbounded_smallest.format_ratio(), "11 : 8");
        assert_eq!(sol.scaled.unwrap().format_ratio(), "110 : 80");
    }

    #[test]
    fn coarse_rate_below_one_0_28_finds_2_to_7_and_scales() {
        let sol = solve_ratio(0.28, 0.26, 0.30, Some(70)).expect("valid solution");
        assert!(sol.executable);
        assert_eq!(sol.unbounded_smallest, RatioPair { want: 2, have: 7 });
        assert_eq!(sol.smallest, Some(RatioPair { want: 2, have: 7 }));
        // At have=70, round(70 * 0.28) = 20 -> 20/70 = 0.2857 ∈ [0.26, 0.30] (exact 10x).
        assert_eq!(sol.scaled, Some(RatioPair { want: 20, have: 70 }));
        assert!(sol.effective_rate >= 0.26 && sol.effective_rate <= 0.30);

        // With max_have = 100, scales cleanly as 14 * (2 : 7) = 28 : 98 (never wastes 2 extra `have`).
        let sol_100 = solve_ratio(0.28, 0.26, 0.30, Some(100)).expect("valid solution");
        assert_eq!(sol_100.scaled, Some(RatioPair { want: 28, have: 98 }));
        assert_eq!(
            sol_100.scaled.unwrap().reduced(),
            sol_100.unbounded_smallest
        );
    }

    #[test]
    fn buy_unit_fraction_picks_closest_whole_number_and_scales_cleanly() {
        // Buying around 25.08 ex with band [24.0, 57.0] and 301 ex cap must pick
        // `1 : 25` (closest to 25.08, not band floor `1 : 24`) and scale cleanly
        // to `12 : 300` (not irreducible fractional `12 : 301`).
        let spread =
            solve_spread_ratios(25.08, 24.0, 57.0, 57.0, 25.08, 57.0, Some(301)).expect("spread");
        assert!(spread.executable);
        assert_eq!(
            spread.buy.unbounded_smallest,
            RatioPair { want: 1, have: 25 }
        );
        assert_eq!(spread.buy.smallest, Some(RatioPair { want: 1, have: 25 }));
        assert_eq!(
            spread.buy.scaled,
            Some(RatioPair {
                want: 12,
                have: 300
            })
        );
        assert!((spread.buy.effective_price - 25.0).abs() < 1e-12);
        assert_eq!(
            spread.sell.unbounded_smallest,
            RatioPair { want: 57, have: 1 }
        );
        assert_eq!(
            spread.sell.scaled,
            Some(RatioPair {
                want: 684,
                have: 12
            })
        );

        // Half-integer target breaks ties toward smaller `have` (cheaper buy: 25 vs 26).
        let tie = solve_ratio(1.0 / 25.5, 1.0 / 30.0, 1.0 / 24.0, Some(100)).expect("tie");
        assert_eq!(tie.unbounded_smallest, RatioPair { want: 1, have: 25 });
        assert_eq!(tie.scaled, Some(RatioPair { want: 4, have: 100 }));

        // Above half-integer target rounds to 26, and a tight cap of 25 falls back to in-band `1 : 25`.
        let capped = solve_ratio(1.0 / 25.6, 1.0 / 30.0, 1.0 / 24.0, Some(25)).expect("capped");
        assert!(capped.executable);
        assert_eq!(capped.unbounded_smallest, RatioPair { want: 1, have: 26 });
        assert_eq!(capped.smallest, Some(RatioPair { want: 1, have: 25 }));
        assert_eq!(capped.scaled, Some(RatioPair { want: 1, have: 25 }));

        // Band straddling 1.0 with sub-unit target picks `1 : 2` instead of clamping to `1 : 1`.
        let straddle = solve_ratio(0.5, 0.4, 1.1, Some(10)).expect("straddle");
        assert_eq!(straddle.unbounded_smallest, RatioPair { want: 1, have: 2 });
        assert_eq!(straddle.scaled, Some(RatioPair { want: 5, have: 10 }));

        // Exact IEEE-754 cap where `1.0 / (1.0 / 49.0)` rounds above 49 must still resolve `1 : 49`.
        let ieee_cap = solve_ratio(1.0 / 50.0, 1.0 / 55.0, 1.0 / 49.0, Some(49)).expect("ieee 49");
        assert!(ieee_cap.executable);
        assert_eq!(ieee_cap.unbounded_smallest, RatioPair { want: 1, have: 50 });
        assert_eq!(ieee_cap.smallest, Some(RatioPair { want: 1, have: 49 }));
        assert_eq!(ieee_cap.scaled, Some(RatioPair { want: 1, have: 49 }));
    }

    #[test]
    fn rate_equal_to_one_and_wide_integer_bands_pick_closest_to_target() {
        let one = solve_ratio(1.0, 0.95, 1.05, Some(25)).expect("unit rate");
        assert!(one.executable);
        assert_eq!(one.unbounded_smallest, RatioPair { want: 1, have: 1 });
        assert_eq!(one.scaled, Some(RatioPair { want: 25, have: 25 }));
        assert!(one.residual_margin.abs() < 1e-12);

        // Multiple `have == 1` integers in [1.5, 4.5]: picks `4 : 1` closest to `3.8`.
        let wide = solve_ratio(3.8, 1.5, 4.5, None).expect("wide band");
        assert_eq!(wide.unbounded_smallest, RatioPair { want: 4, have: 1 });
        assert_eq!(wide.scaled, Some(RatioPair { want: 4, have: 1 }));
    }

    #[test]
    fn tiny_and_zero_budgets_report_unexecutable_while_keeping_unbounded_ratio() {
        let tight = solve_ratio(1.37, 1.35, 1.39, Some(5)).expect("tight solution");
        assert!(!tight.executable);
        assert_eq!(tight.unbounded_smallest, RatioPair { want: 11, have: 8 });
        assert_eq!(tight.smallest, None);
        assert_eq!(tight.scaled, None);
        assert_eq!(tight.order_have_total, 0);
        assert_eq!(tight.order_want_total, 0);

        let zero = solve_ratio(1.37, 1.35, 1.39, Some(0)).expect("zero cap");
        assert!(!zero.executable);
        assert_eq!(zero.unbounded_smallest, RatioPair { want: 11, have: 8 });
        assert_eq!(zero.scaled, None);
    }

    #[test]
    fn rejects_non_finite_non_positive_and_inverted_bands() {
        assert_eq!(solve_ratio(f64::NAN, 1.0, 2.0, None), None);
        assert_eq!(solve_ratio(1.5, f64::INFINITY, 2.0, None), None);
        assert_eq!(solve_ratio(1.5, 0.0, 2.0, None), None);
        assert_eq!(solve_ratio(1.5, -1.0, 2.0, None), None);
        assert_eq!(solve_ratio(1.5, 2.0, 1.0, None), None);
        assert_eq!(
            solve_spread_ratios(1.5, 2.0, 1.0, 2.0, 1.8, 2.2, Some(100)),
            None
        );
    }

    #[test]
    fn handles_large_quantities_without_overflow() {
        let huge = solve_ratio(200.4, 200.0, 201.0, Some(u64::MAX)).expect("no overflow");
        assert!(huge.executable);
        assert_eq!(huge.unbounded_smallest, RatioPair { want: 200, have: 1 });
        let scaled = huge.scaled.expect("scaled pair");
        assert!(scaled.want > 0 && scaled.have > 0);
        assert!(scaled.effective_rate() >= 200.0 && scaled.effective_rate() <= 201.0);

        // Exact half-way target (200.5) picks valid integer in [200, 201] without overflow.
        let half = solve_ratio(200.5, 200.0, 201.0, Some(u64::MAX)).expect("half no overflow");
        assert!(half.executable);
        assert_eq!(half.unbounded_smallest, RatioPair { want: 201, have: 1 });
    }

    #[test]
    fn spread_solver_detects_executable_and_unexecutable_coarse_budgets() {
        // Coarse market: worst=1.34, buy=1.35, sell=1.39, best=1.40.
        // At max_have = 11 pricing orbs:
        //   Buy 8 items for 11c (1.375 c/item), Sell 5 items for 7c (1.40 c/item) -> +1.82%!
        let exec = solve_spread_ratios(1.35, 1.34, 1.39, 1.39, 1.35, 1.40, Some(11))
            .expect("spread solution");
        assert!(exec.executable);
        assert!(exec.residual_spread > 0.0);
        let bp = exec.buy.scaled.expect("buy scaled");
        let sp = exec.sell.scaled.expect("sell scaled");
        assert!(bp.have <= 11);
        assert!(sp.have <= bp.want);
        assert!(exec.sell.effective_price > exec.buy.effective_price);

        // At max_have = 10 pricing orbs: no integer buy pair fits inside [1.34, 1.39].
        let unexec = solve_spread_ratios(1.35, 1.34, 1.39, 1.39, 1.35, 1.40, Some(10))
            .expect("unexecutable spread solution");
        assert!(!unexec.executable);
        assert_eq!(unexec.buy.scaled, None);
        assert_eq!(unexec.sell.scaled, None);
        assert!(unexec.buy.unbounded_smallest.have > 0);
        assert!(unexec.sell.unbounded_smallest.have > 0);
    }

    #[test]
    fn spread_solver_works_for_standard_divine_chaos_and_sub_unit_markets() {
        // Standard PoE 1 Divine/Chaos: buy 190c, sell 210c, budget 1000c.
        let std_sol = solve_spread_ratios(190.0, 190.0, 210.0, 210.0, 190.0, 210.0, Some(1000))
            .expect("divine/chaos");
        assert!(std_sol.executable);
        assert_eq!(
            std_sol.buy.unbounded_smallest,
            RatioPair { want: 1, have: 190 }
        );
        assert_eq!(
            std_sol.sell.unbounded_smallest,
            RatioPair { want: 210, have: 1 }
        );
        assert_eq!(std_sol.buy.scaled, Some(RatioPair { want: 5, have: 950 }));
        assert_eq!(
            std_sol.sell.scaled,
            Some(RatioPair {
                want: 1050,
                have: 5
            })
        );
        assert!((std_sol.residual_spread - (210.0 / 190.0 - 1.0)).abs() < 1e-12);

        // Sub-unit market: buy 0.04 div (25 items / 1 div), sell 0.05 div (1 div / 20 items).
        let sub_sol = solve_spread_ratios(0.04, 0.04, 0.05, 0.05, 0.04, 0.05, Some(2))
            .expect("sub-unit market");
        assert!(sub_sol.executable);
        assert_eq!(sub_sol.buy.scaled, Some(RatioPair { want: 50, have: 2 }));
        assert_eq!(sub_sol.sell.scaled, Some(RatioPair { want: 2, have: 40 }));
        assert!((sub_sol.residual_spread - 0.25).abs() < 1e-12);
    }

    #[test]
    fn spread_solver_flags_tight_non_coarse_budget_when_rounding_erases_spread() {
        // Market: worst=20.1, buy=20.3, sell=20.6, best=20.9.
        // At budget 25c (can afford 1 item continuously): no integer / 1 lies in [20.1, 20.9]!
        let tight =
            solve_spread_ratios(20.3, 20.1, 20.6, 20.6, 20.3, 20.9, Some(25)).expect("tight 25c");
        assert!(!tight.executable);

        // At budget 45c (2 items): only 41/2 = 20.5 lies in [20.1, 20.9] -> zero spread!
        let zero_spread =
            solve_spread_ratios(20.3, 20.1, 20.6, 20.6, 20.3, 20.9, Some(45)).expect("45c");
        assert!(!zero_spread.executable);

        // At budget 65c (3 items): buy 3 for 61c (20.333), sell 3 for 62c (20.667) -> executable!
        let ok = solve_spread_ratios(20.3, 20.1, 20.6, 20.6, 20.3, 20.9, Some(65)).expect("65c");
        assert!(ok.executable);
        assert!(ok.residual_spread > 0.0);
    }

    #[test]
    fn exact_have_fits_full_stack_when_in_band_and_falls_back_without_giving_away_items() {
        // Whole-number rate (245 ex/item): 7 items -> exact 1715 : 7.
        let whole = solve_ratio_for_exact_have(245.0, 223.5, 245.0, 7).expect("whole");
        assert!(whole.executable);
        assert_eq!(whole.unbounded_smallest, RatioPair { want: 245, have: 1 });
        assert_eq!(
            whole.scaled,
            Some(RatioPair {
                want: 1715,
                have: 7
            })
        );

        // Coarse fractional rate (1.39 c, band [1.37, 1.40], smallest 7 : 5):
        // 37 items fits in-band at 51 : 37 (1.378 c) with strictly more currency than 49 : 35!
        let coarse = solve_ratio_for_exact_have(1.39, 1.37, 1.40, 37).expect("coarse 37");
        assert!(coarse.executable);
        assert_eq!(coarse.unbounded_smallest, RatioPair { want: 7, have: 5 });
        assert_eq!(coarse.scaled, Some(RatioPair { want: 51, have: 37 }));

        // Cheap item priced in Divines (0.05 div/item, band [0.04, 0.05], smallest 1 : 20):
        // - 53 items: no in-band integer want exists -> falls back to 2 : 40 (13 left).
        let div_53 = solve_ratio_for_exact_have(0.05, 0.04, 0.05, 53).expect("div 53");
        assert!(div_53.executable);
        assert_eq!(div_53.scaled, Some(RatioPair { want: 2, have: 40 }));

        // - 49 items: 2 : 49 is in-band (0.0408) but dominated by 2 : 40 (gives away 9 items for 0 div)
        //   -> must fall back to 2 : 40!
        let div_49 = solve_ratio_for_exact_have(0.05, 0.04, 0.05, 49).expect("div 49");
        assert!(div_49.executable);
        assert_eq!(div_49.scaled, Some(RatioPair { want: 2, have: 40 }));

        // - 15 items: below minimum 1 : 20 step -> unexecutable while preserving unbounded_smallest.
        let div_15 = solve_ratio_for_exact_have(0.05, 0.04, 0.05, 15).expect("div 15");
        assert!(!div_15.executable);
        assert_eq!(div_15.scaled, None);
        assert_eq!(div_15.unbounded_smallest, RatioPair { want: 1, have: 20 });

        // - 0 items: unexecutable.
        let zero = solve_ratio_for_exact_have(245.0, 223.5, 245.0, 0).expect("zero");
        assert!(!zero.executable);
        assert_eq!(zero.scaled, None);
    }

    #[test]
    fn exact_want_buy_solves_units_and_falls_back_cleanly_for_bulk_markets() {
        // Exact integer fit: 40 Scarabs @ 37.5 c -> 40 : 1500.
        let exact = solve_buy_ratio_for_exact_want(37.5, 36.0, 39.0, 40).expect("40 scarabs");
        assert!(exact.executable);
        assert_eq!(
            exact.scaled,
            Some(RatioPair {
                want: 40,
                have: 1500
            })
        );

        // Odd unit count with fractional unit price: 41 Scarabs @ 37.5 c -> 41 : 1538 (37.512 c).
        let odd = solve_buy_ratio_for_exact_want(37.5, 37.0, 38.0, 41).expect("41 scarabs");
        assert!(odd.executable);
        assert_eq!(
            odd.scaled,
            Some(RatioPair {
                want: 41,
                have: 1538
            })
        );

        // Bulk Divine market (5500/div, tight band [1/5600, 1/5400]):
        // 25,000 items has no integer div inside band -> snaps cleanly to 22,000 : 4 div.
        let bulk = solve_buy_ratio_for_exact_want(1.0 / 5500.0, 1.0 / 5600.0, 1.0 / 5400.0, 25_000)
            .expect("bulk 25k");
        assert!(bulk.executable);
        assert_eq!(
            bulk.unbounded_smallest,
            RatioPair {
                want: 5500,
                have: 1
            }
        );
        assert_eq!(
            bulk.scaled,
            Some(RatioPair {
                want: 22_000,
                have: 4
            })
        );

        // Below minimum step (2000 < 5500): unexecutable while exposing minimum 5500 : 1.
        let tiny = solve_buy_ratio_for_exact_want(1.0 / 5500.0, 1.0 / 5600.0, 1.0 / 5400.0, 2_000)
            .expect("tiny 2k");
        assert!(!tiny.executable);
        assert_eq!(tiny.scaled, None);
        assert_eq!(
            tiny.unbounded_smallest,
            RatioPair {
                want: 5500,
                have: 1
            }
        );

        // Coarse Divine market (20:1 div, wide band [1/25, 1/15]):
        // 35 items @ 2 div is dominated by 40:2 div (same 2 div spend for 5 more items)
        // -> must fall back to clean multiple 20:1 instead of overpaying 35:2.
        let dominated = solve_buy_ratio_for_exact_want(1.0 / 20.0, 1.0 / 25.0, 1.0 / 15.0, 35)
            .expect("dominated 35");
        assert!(dominated.executable);
        assert_eq!(
            dominated.unbounded_smallest,
            RatioPair { want: 20, have: 1 }
        );
        assert_eq!(dominated.scaled, Some(RatioPair { want: 20, have: 1 }));

        // Zero units: unexecutable.
        let zero = solve_buy_ratio_for_exact_want(37.5, 36.0, 39.0, 0).expect("zero");
        assert!(!zero.executable);
        assert_eq!(zero.scaled, None);
    }
}

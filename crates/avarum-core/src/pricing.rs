//! Pure exchange pricing primitives: currency priority, pair orientation,
//! hourly high/low rates, rolling outlier detection, and order statistics.

use serde::{Deserialize, Serialize};

use crate::Game;

/// RePoE metadata path for Chaos Orb.
pub const CHAOS_PATH: &str = "Metadata/Items/Currency/CurrencyRerollRare";
/// RePoE metadata path for Divine Orb.
pub const DIVINE_PATH: &str = "Metadata/Items/Currency/CurrencyModValues";
/// RePoE metadata path for Exalted Orb.
pub const EXALTED_PATH: &str = "Metadata/Items/Currency/CurrencyAddModToRare";

/// Ratio threshold above which an hourly high or low rate is flagged as an outlier.
pub const OUTLIER_FACTOR: f64 = 5.0;

/// Maximum number of rated hours included in the rolling outlier window.
pub const OUTLIER_WINDOW: usize = 6;

/// Seconds in one hour.
pub const SECONDS_PER_HOUR: i64 = 3_600;

/// Seconds in 23 hours (inclusive 24-hour window offset).
pub const WINDOW_23H_SECS: i64 = 23 * SECONDS_PER_HOUR;

/// A canonical pricing currency in priority order for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PricingCurrency {
    /// Chaos Orb (`c`).
    Chaos,
    /// Divine Orb (`div`).
    Divine,
    /// Exalted Orb (`ex`).
    Exalted,
    /// Forward-compatibility fallback for pricing currencies added by newer servers.
    #[serde(other)]
    Unknown,
}

impl PricingCurrency {
    /// Returns the RePoE metadata path for this currency, or `""` for [`Self::Unknown`].
    pub const fn path(self) -> &'static str {
        match self {
            Self::Chaos => CHAOS_PATH,
            Self::Divine => DIVINE_PATH,
            Self::Exalted => EXALTED_PATH,
            Self::Unknown => "",
        }
    }

    /// Returns the display name for this currency.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Chaos => "Chaos Orb",
            Self::Divine => "Divine Orb",
            Self::Exalted => "Exalted Orb",
            Self::Unknown => "Unknown",
        }
    }

    /// Returns the short unit suffix (`"c"`, `"div"`, `"ex"`, or `"?"` for [`Self::Unknown`]).
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Chaos => "c",
            Self::Divine => "div",
            Self::Exalted => "ex",
            Self::Unknown => "?",
        }
    }

    /// Returns the short unit suffix for known pricing currencies, or `None` for [`Self::Unknown`].
    pub const fn known_unit(self) -> Option<&'static str> {
        match self {
            Self::Chaos => Some("c"),
            Self::Divine => Some("div"),
            Self::Exalted => Some("ex"),
            Self::Unknown => None,
        }
    }

    /// Resolves a RePoE metadata path to its canonical pricing currency, if any.
    pub fn from_path(path: &str) -> Option<Self> {
        match path {
            CHAOS_PATH => Some(Self::Chaos),
            DIVINE_PATH => Some(Self::Divine),
            EXALTED_PATH => Some(Self::Exalted),
            _ => None,
        }
    }

    /// Resolves a RePoE metadata path to a pricing currency only when it is a
    /// canonical pricing currency for `game` (e.g. `Exalted Orb` is a regular
    /// item in PoE 1, not a pricing currency).
    pub fn from_path_for_game(game: Game, path: &str) -> Option<Self> {
        Self::from_path(path).filter(|c| currencies(game).contains(c))
    }

    /// Parses a short unit (`"c"`, `"div"`, `"ex"`) or name (`"chaos"`, `"divine"`,
    /// `"exalted"`), case-insensitively.
    pub fn from_token(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("c") || trimmed.eq_ignore_ascii_case("chaos") {
            Some(Self::Chaos)
        } else if trimmed.eq_ignore_ascii_case("div") || trimmed.eq_ignore_ascii_case("divine") {
            Some(Self::Divine)
        } else if trimmed.eq_ignore_ascii_case("ex") || trimmed.eq_ignore_ascii_case("exalted") {
            Some(Self::Exalted)
        } else {
            None
        }
    }
}

/// Divine Orb exchange rate expressed in a game's primary base pricing currency.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DivineWorth {
    /// Number of base currency units per 1 Divine Orb.
    pub rate: f64,
    /// Base pricing currency (`Chaos` in PoE 1, `Exalted` in PoE 2).
    pub currency: PricingCurrency,
}

/// Chaos Orb currency descriptor.
pub const CHAOS: PricingCurrency = PricingCurrency::Chaos;

/// Exalted Orb currency descriptor.
pub const EXALTED: PricingCurrency = PricingCurrency::Exalted;

/// Returns the ordered pricing currencies for `game`.
pub const fn currencies(game: Game) -> &'static [PricingCurrency] {
    match game {
        Game::Poe1 => &[PricingCurrency::Chaos, PricingCurrency::Divine],
        Game::Poe2 => &[
            PricingCurrency::Exalted,
            PricingCurrency::Chaos,
            PricingCurrency::Divine,
        ],
    }
}

/// Which raw market side holds the pricing currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// Raw market `base` is the pricing currency; `quote` is the priced item.
    Base,
    /// Raw market `quote` is the pricing currency; `base` is the priced item.
    Quote,
    /// Forward-compatibility fallback for orientation sides added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Oriented market pair identifying the item being priced and its pricing currency.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Orientation {
    /// Metadata path of the item being priced.
    pub item: String,
    /// Metadata path of the pricing side.
    pub pricing: String,
    /// Recognized pricing currency, or `None` for item-for-item pairs.
    pub currency: Option<PricingCurrency>,
    /// Which raw side (`base` or `quote`) holds `pricing`.
    pub side: Side,
}

/// Raw hourly exchange figures from `cx_market_hours`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HourFigures {
    /// Base-side traded volume.
    pub volume_base: i64,
    /// Quote-side traded volume.
    pub volume_quote: i64,
    /// Base-side low stock.
    pub low_stock_base: i64,
    /// Quote-side low stock.
    pub low_stock_quote: i64,
    /// Base-side high stock.
    pub high_stock_base: i64,
    /// Quote-side high stock.
    pub high_stock_quote: i64,
    /// Base-side low ratio component.
    pub low_ratio_base: i64,
    /// Quote-side low ratio component.
    pub low_ratio_quote: i64,
    /// Base-side high ratio component.
    pub high_ratio_base: i64,
    /// Quote-side high ratio component.
    pub high_ratio_quote: i64,
}

impl HourFigures {
    /// Returns `true` when all four ratio components are strictly positive.
    pub const fn is_rated(&self) -> bool {
        self.low_ratio_base > 0
            && self.low_ratio_quote > 0
            && self.high_ratio_base > 0
            && self.high_ratio_quote > 0
    }
}

/// Oriented hourly price band and traded volumes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OrientedPrice {
    /// Highest rate in pricing units per item (seller's best / buyer's ask).
    pub best: Option<f64>,
    /// Lowest rate in pricing units per item (seller's worst / buyer's bid).
    pub worst: Option<f64>,
    /// Traded volume on the pricing side.
    pub volume: i64,
    /// Traded volume on the item side.
    pub item_volume: i64,
}

/// Oriented hourly order-book stock ranges on each side of a market.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OrientedStock {
    /// Lowest listed item stock during the hour.
    pub item_low: i64,
    /// Highest listed item stock during the hour.
    pub item_high: i64,
    /// Lowest listed pricing-currency stock during the hour.
    pub pricing_low: i64,
    /// Highest listed pricing-currency stock during the hour.
    pub pricing_high: i64,
}

impl OrientedStock {
    /// Midpoint resting item stock listed on the ask side during the hour.
    pub fn item_midpoint(self) -> f64 {
        f64::midpoint(to_f64(self.item_low), to_f64(self.item_high))
    }

    /// Midpoint resting pricing-currency stock listed on the bid side during the hour.
    pub fn pricing_midpoint(self) -> f64 {
        f64::midpoint(to_f64(self.pricing_low), to_f64(self.pricing_high))
    }
}

/// Outlier judgement for one hour's `best` and `worst` rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OutlierFlags {
    /// `true` when `best` is more than `5x` away from the rolling traded price.
    #[serde(default)]
    pub best: bool,
    /// `true` when `worst` is more than `5x` away from the rolling traded price.
    #[serde(default)]
    pub worst: bool,
    /// `true` when a positive rolling traded price was available to judge against.
    #[serde(default)]
    pub judged: bool,
}

impl OutlierFlags {
    /// Returns `true` when judged and neither `best` nor `worst` is an outlier.
    pub const fn is_usual(self) -> bool {
        self.judged && !self.best && !self.worst
    }

    /// Returns `true` when either `best` or `worst` was flagged as an outlier.
    pub const fn any_outlier(self) -> bool {
        self.best || self.worst
    }
}

/// Orients a `(base, quote)` market pair so the highest-priority pricing
/// currency for `game` is on the pricing side.
pub fn orient(game: Game, base: &str, quote: &str) -> Orientation {
    for &currency in currencies(game) {
        if currency.path() == base {
            return Orientation {
                item: quote.to_owned(),
                pricing: base.to_owned(),
                currency: Some(currency),
                side: Side::Base,
            };
        }
        if currency.path() == quote {
            return Orientation {
                item: base.to_owned(),
                pricing: quote.to_owned(),
                currency: Some(currency),
                side: Side::Quote,
            };
        }
    }

    Orientation {
        item: quote.to_owned(),
        pricing: base.to_owned(),
        currency: None,
        side: Side::Base,
    }
}

/// Computes `n / d` as `Some(f64)` when both are strictly positive, else `None`.
pub fn ratio(numerator: i64, denominator: i64) -> Option<f64> {
    if numerator > 0 && denominator > 0 {
        Some(to_f64(numerator) / to_f64(denominator))
    } else {
        None
    }
}

/// Computes volume-weighted traded price `paid / bought` when both are positive.
pub fn traded_price(paid: i64, bought: i64) -> Option<f64> {
    ratio(paid, bought)
}

/// Extracts oriented hourly `best`, `worst`, `volume`, and `item_volume`.
pub fn price(orientation: &Orientation, figures: HourFigures) -> OrientedPrice {
    let (a, b, volume, item_volume) = match orientation.side {
        Side::Base => (
            ratio(figures.low_ratio_base, figures.low_ratio_quote),
            ratio(figures.high_ratio_base, figures.high_ratio_quote),
            figures.volume_base,
            figures.volume_quote,
        ),
        Side::Quote => (
            ratio(figures.low_ratio_quote, figures.low_ratio_base),
            ratio(figures.high_ratio_quote, figures.high_ratio_base),
            figures.volume_quote,
            figures.volume_base,
        ),
        Side::Unknown => (None, None, 0, 0),
    };

    let (best, worst) = match (a, b) {
        (Some(x), Some(y)) => (Some(x.max(y)), Some(x.min(y))),
        _ => (None, None),
    };

    OrientedPrice {
        best,
        worst,
        volume,
        item_volume,
    }
}

/// Extracts oriented hourly stock ranges on item and pricing sides.
pub const fn stock(orientation: &Orientation, figures: HourFigures) -> OrientedStock {
    match orientation.side {
        Side::Base => OrientedStock {
            item_low: figures.low_stock_quote,
            item_high: figures.high_stock_quote,
            pricing_low: figures.low_stock_base,
            pricing_high: figures.high_stock_base,
        },
        Side::Quote => OrientedStock {
            item_low: figures.low_stock_base,
            item_high: figures.high_stock_base,
            pricing_low: figures.low_stock_quote,
            pricing_high: figures.high_stock_quote,
        },
        Side::Unknown => OrientedStock {
            item_low: 0,
            item_high: 0,
            pricing_low: 0,
            pricing_high: 0,
        },
    }
}

/// Judges each hour in a chronologically ordered slice (`oldest first`) against
/// the traded price over the rolling window of up to 6 rated hours within 24h.
pub fn outliers(hours: &[(i64, OrientedPrice)]) -> Vec<OutlierFlags> {
    let mut window: Vec<(i64, OrientedPrice)> = Vec::with_capacity(OUTLIER_WINDOW);
    let mut out = Vec::with_capacity(hours.len());

    for &(hour, p) in hours {
        let (Some(best), Some(worst)) = (p.best, p.worst) else {
            out.push(OutlierFlags::default());
            continue;
        };

        let since = hour - WINDOW_23H_SECS;
        window.insert(0, (hour, p));
        window.truncate(OUTLIER_WINDOW);
        window.retain(|&(at, _)| at >= since);

        let paid: i64 = window.iter().map(|(_, h)| h.volume).sum();
        let bought: i64 = window.iter().map(|(_, h)| h.item_volume).sum();

        let Some(usual) = traded_price(paid, bought) else {
            out.push(OutlierFlags::default());
            continue;
        };

        out.push(OutlierFlags {
            best: is_outlier(best, usual),
            worst: is_outlier(worst, usual),
            judged: true,
        });
    }

    out
}

fn is_outlier(rate: f64, usual: f64) -> bool {
    (rate / usual).max(usual / rate) > OUTLIER_FACTOR
}

/// Computes the median of finite values, returning `None` if empty.
pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    if n % 2 == 1 {
        Some(sorted[n / 2])
    } else {
        Some(f64::midpoint(sorted[n / 2 - 1], sorted[n / 2]))
    }
}

/// Computes the Type-7 linear-interpolated quantile on a pre-sorted non-empty slice.
pub fn quantile_sorted(sorted: &[f64], share: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let last = sorted.len() - 1;
    let at = to_f64_usize(last) * share.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let below_idx = (at.floor() as usize).min(last);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let above_idx = (at.ceil() as usize).min(last);
    let below = sorted[below_idx];
    let above = sorted[above_idx];
    Some(below + (above - below) * (at - at.floor()))
}

/// Rounds `x` to 6 decimal places to scrub IEEE-754 representation artifacts.
pub fn round_6(x: f64) -> f64 {
    (x * 1.0e6).round() / 1.0e6
}

/// Truncates `round_6(x)` toward zero into a non-negative `u64`.
pub fn whole_u64(x: f64) -> u64 {
    let r = round_6(x);
    if !r.is_finite() || r <= 0.0 {
        0
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            r.trunc() as u64
        }
    }
}

/// Takes `ceil(round_6(x))` into a non-negative `u64`.
pub fn ceil_whole_u64(x: f64) -> u64 {
    let r = round_6(x);
    if !r.is_finite() || r <= 0.0 {
        0
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            r.ceil() as u64
        }
    }
}

/// Converts `i64` to `f64` for financial ratios and volumes.
#[allow(clippy::cast_precision_loss)]
pub const fn to_f64(v: i64) -> f64 {
    v as f64
}

/// Converts `u64` to `f64` for item quantities and counts.
#[allow(clippy::cast_precision_loss)]
pub const fn to_f64_u64(v: u64) -> f64 {
    v as f64
}

/// Converts `usize` to `f64` for sample counts and indices.
#[allow(clippy::cast_precision_loss)]
pub const fn to_f64_usize(v: usize) -> f64 {
    v as f64
}

/// Euclidean integer floor division (`div_euclid`).
pub const fn floor_div(a: i64, b: i64) -> i64 {
    a.div_euclid(b)
}

/// Non-negative remainder (`rem_euclid`).
pub const fn floor_mod(a: i64, b: i64) -> i64 {
    a.rem_euclid(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orient_respects_game_currency_priority() {
        let o1 = orient(Game::Poe1, DIVINE_PATH, CHAOS_PATH);
        assert_eq!(o1.currency, Some(CHAOS));
        assert_eq!(o1.side, Side::Quote);
        assert_eq!(o1.item, DIVINE_PATH);

        let o2 = orient(Game::Poe2, CHAOS_PATH, EXALTED_PATH);
        assert_eq!(o2.currency, Some(EXALTED));
        assert_eq!(o2.side, Side::Quote);
        assert_eq!(o2.item, CHAOS_PATH);

        let item_pair = orient(Game::Poe1, "Metadata/A", "Metadata/B");
        assert_eq!(item_pair.currency, None);
        assert_eq!(item_pair.side, Side::Base);
        assert_eq!(item_pair.pricing, "Metadata/A");
        assert_eq!(item_pair.item, "Metadata/B");
    }

    #[test]
    fn outliers_flags_rates_more_than_five_times_off_rolling_traded() {
        let normal = OrientedPrice {
            best: Some(11.0),
            worst: Some(9.0),
            volume: 100,
            item_volume: 10,
        };
        let spike = OrientedPrice {
            best: Some(60.0),
            worst: Some(10.0),
            volume: 100,
            item_volume: 10,
        };
        let missing = OrientedPrice {
            best: None,
            worst: None,
            volume: 0,
            item_volume: 0,
        };

        let flags = outliers(&[(0, normal), (3600, missing), (7200, spike)]);
        assert!(flags[0].is_usual());
        assert!(!flags[1].judged);
        assert!(flags[2].judged);
        assert!(flags[2].best);
        assert!(!flags[2].worst);
    }

    #[test]
    fn median_and_quantile_match_type7() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[1.0, 2.0, 3.0, 4.0]), Some(2.5));

        let sorted = [10.0, 20.0, 30.0, 40.0];
        assert!((quantile_sorted(&sorted, 0.25).unwrap() - 17.5).abs() < 1e-12);
        assert!((quantile_sorted(&sorted, 0.50).unwrap() - 25.0).abs() < 1e-12);
        assert!((quantile_sorted(&sorted, 0.75).unwrap() - 32.5).abs() < 1e-12);
    }

    #[test]
    fn pricing_currency_from_path_and_token() {
        assert_eq!(
            PricingCurrency::from_path(CHAOS_PATH),
            Some(PricingCurrency::Chaos)
        );
        assert_eq!(
            PricingCurrency::from_path(DIVINE_PATH),
            Some(PricingCurrency::Divine)
        );
        assert_eq!(
            PricingCurrency::from_path(EXALTED_PATH),
            Some(PricingCurrency::Exalted)
        );
        assert_eq!(PricingCurrency::from_path("Metadata/Items/Other"), None);
        assert_eq!(
            PricingCurrency::from_path_for_game(Game::Poe1, EXALTED_PATH),
            None
        );
        assert_eq!(
            PricingCurrency::from_path_for_game(Game::Poe2, EXALTED_PATH),
            Some(PricingCurrency::Exalted)
        );
        assert_eq!(
            PricingCurrency::from_path_for_game(Game::Poe1, CHAOS_PATH),
            Some(PricingCurrency::Chaos)
        );

        assert_eq!(
            PricingCurrency::from_token("c"),
            Some(PricingCurrency::Chaos)
        );
        assert_eq!(
            PricingCurrency::from_token(" CHAOS "),
            Some(PricingCurrency::Chaos)
        );
        assert_eq!(
            PricingCurrency::from_token("div"),
            Some(PricingCurrency::Divine)
        );
        assert_eq!(
            PricingCurrency::from_token("Divine"),
            Some(PricingCurrency::Divine)
        );
        assert_eq!(
            PricingCurrency::from_token("ex"),
            Some(PricingCurrency::Exalted)
        );
        assert_eq!(
            PricingCurrency::from_token("EXALTED"),
            Some(PricingCurrency::Exalted)
        );
        assert_eq!(PricingCurrency::from_token("mirror"), None);
    }

    #[test]
    fn pricing_currency_and_side_decode_unknown_variants_gracefully() {
        let ccy: PricingCurrency =
            serde_json::from_str(r#""mirror""#).expect("unknown pricing currency");
        assert_eq!(ccy, PricingCurrency::Unknown);
        assert_eq!(ccy.path(), "");
        assert_eq!(ccy.name(), "Unknown");
        assert_eq!(ccy.unit(), "?");
        assert_eq!(ccy.known_unit(), None);
        assert_eq!(PricingCurrency::Chaos.known_unit(), Some("c"));

        let dw: DivineWorth = serde_json::from_str(r#"{"rate": 150.0, "currency": "regal"}"#)
            .expect("divine worth with unknown currency");
        assert_eq!(dw.currency, PricingCurrency::Unknown);
        assert!((dw.rate - 150.0).abs() < 1e-12);

        let side: Side = serde_json::from_str(r#""synthetic""#).expect("unknown side");
        assert_eq!(side, Side::Unknown);

        let orientation: Orientation = serde_json::from_str(
            r#"{
                "item": "Metadata/Items/A",
                "pricing": "Metadata/Items/B",
                "currency": "regal",
                "side": "synthetic"
            }"#,
        )
        .expect("orientation with unknown currency and side");
        assert_eq!(orientation.currency, Some(PricingCurrency::Unknown));
        assert_eq!(orientation.side, Side::Unknown);

        let figures = HourFigures {
            volume_base: 100,
            volume_quote: 50,
            low_stock_base: 10,
            low_stock_quote: 20,
            high_stock_base: 30,
            high_stock_quote: 40,
            low_ratio_base: 2,
            low_ratio_quote: 1,
            high_ratio_base: 4,
            high_ratio_quote: 1,
        };
        let p = price(&orientation, figures);
        assert_eq!(p.best, None);
        assert_eq!(p.worst, None);
        assert_eq!(p.volume, 0);
        assert_eq!(p.item_volume, 0);
        assert_eq!(stock(&orientation, figures), OrientedStock::default());
    }
}

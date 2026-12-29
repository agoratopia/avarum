//! Pure formatting, freshness, league grouping, and item-label helpers.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use avarum_core::api::LeagueInfo;
pub use avarum_core::best_crafts::{craft_providers_for_game, craft_venues_for_game};
use avarum_core::pricing::{DivineWorth, PricingCurrency};
use avarum_core::{Game, ItemKey, Venue, is_permanent_league};
use chrono::{DateTime, Local, Offset, Utc};

/// Two hours in seconds: freshness threshold after which data reads as stale.
pub const STALE_AFTER_SECS: i64 = 2 * 3_600;

/// Unified fraction of one Divine Orb at which base-currency prices switch to `div`.
pub const DIVINE_SWITCH_RATIO: f64 = 0.90;

/// Formatted freshness summary for a board toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Freshness {
    /// Human-readable relative age (`"14 min ago"`, `"3 h ago"`, `"No data yet"`).
    pub label: String,
    /// `true` when the latest data is more than 2 hours old or missing.
    pub stale: bool,
}

/// Group of leagues for the sidebar league `<select>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeagueGroup {
    /// Group heading (challenge league base name, or `"Permanent"`).
    pub label: String,
    /// Leagues ordered Trade -> Hardcore -> Ruthless -> HC Ruthless.
    pub leagues: Vec<LeagueInfo>,
}

/// Errors returned by [`parse_decimal_input`] when normalizing and parsing user numeric text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecimalParseError {
    /// Input was empty or whitespace-only.
    Empty,
    /// Input used an ambiguous thousands comma (such as `"1,000"` or `"01,000"`),
    /// multiple commas, or mixed comma and dot separators.
    AmbiguousComma,
    /// Input was not a valid finite decimal number.
    Invalid,
}

/// Returns `true` when `int_part` (unsigned digits + commas) is strictly US thousands-grouped
/// (`"1,250"`, `"12,345,678"` - leading group 1-3 non-zero digits, every subsequent group 3 digits).
fn is_thousands_grouped(int_part: &str) -> bool {
    let mut parts = int_part.split(',');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty()
        || first.len() > 3
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let mut group_count = 0usize;
    for part in parts {
        if part.len() != 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        group_count += 1;
    }
    group_count >= 1
}

/// Parses a finite decimal number from user text, accepting dot decimals (`"2.5"`),
/// unambiguous US thousands-grouped numbers (`"1,250.5"`, `"-1,250.5"`, `"1,000,000"`),
/// and unambiguous single-comma decimals (`"0,5"`, `"2,5"`, `"0,125"`, `"-1,5"`, `",5"`, `"1,"`).
///
/// Rejects ambiguous single `,ddd` thousands groups (`"1,000"`, `"12,500"`, `"+1,000"`, `"01,000"`),
/// malformed multi-comma strings (`"1,2,3"`), and malformed mixed comma/dot separators (`"1,2.3"`).
///
/// # Errors
/// Returns [`DecimalParseError::Empty`] on blank input, [`DecimalParseError::AmbiguousComma`]
/// on ambiguous thousands/mixed commas, or [`DecimalParseError::Invalid`] otherwise.
pub fn parse_decimal_input(raw: &str) -> Result<f64, DecimalParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DecimalParseError::Empty);
    }
    let normalized = if trimmed.contains(',') {
        let (sign, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
            ("-", rest)
        } else if let Some(rest) = trimmed.strip_prefix('+') {
            ("+", rest)
        } else {
            ("", trimmed)
        };
        if !unsigned
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'.'))
        {
            return Err(DecimalParseError::Invalid);
        }
        if let Some((int_part, frac_part)) = unsigned.split_once('.') {
            if !frac_part.contains(',') && is_thousands_grouped(int_part) {
                if !frac_part.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(DecimalParseError::Invalid);
                }
                format!("{sign}{}.{frac_part}", int_part.replace(',', ""))
            } else {
                return Err(DecimalParseError::AmbiguousComma);
            }
        } else if unsigned.matches(',').count() > 1 {
            if is_thousands_grouped(unsigned) {
                format!("{sign}{}", unsigned.replace(',', ""))
            } else {
                return Err(DecimalParseError::AmbiguousComma);
            }
        } else {
            let Some((int_digits, frac_part)) = unsigned.split_once(',') else {
                return Err(DecimalParseError::Invalid);
            };
            if (int_digits.is_empty() && frac_part.is_empty())
                || !int_digits.bytes().all(|b| b.is_ascii_digit())
                || !frac_part.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(DecimalParseError::Invalid);
            }
            // Reject ambiguous `,ddd` thousands (e.g. "1,000", "12,500", "01,000"),
            // while allowing unambiguous zero-prefixed decimals like "0,125".
            if !int_digits.is_empty() && int_digits != "0" && frac_part.len() == 3 {
                return Err(DecimalParseError::AmbiguousComma);
            }
            format!("{sign}{int_digits}.{frac_part}")
        }
    } else {
        trimmed.to_owned()
    };
    let val = normalized
        .parse::<f64>()
        .map_err(|_| DecimalParseError::Invalid)?;
    if !val.is_finite() {
        return Err(DecimalParseError::Invalid);
    }
    Ok(if val == 0.0 { 0.0 } else { val })
}

/// Formats a non-negative currency or quantity figure with tabular-friendly
/// rounding and thousands separators.
pub fn format_amount(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let abs = value.abs();
    if abs < 0.00005 {
        return "0".to_owned();
    }
    let sign = if value < 0.0 { "−" } else { "" };
    if abs >= 99.95 {
        let rounded = format!("{abs:.0}");
        format!("{sign}{}", add_thousands_commas(&rounded))
    } else if abs >= 9.995 {
        format!("{sign}{abs:.1}")
    } else if abs >= 0.00995 {
        format!("{sign}{abs:.2}")
    } else {
        format!("{sign}{abs:.4}")
    }
}

/// Formats a currency amount like [`format_amount`] while stripping redundant
/// trailing fractional zeros (`"2.00"` -> `"2"`, `"2.50"` -> `"2.5"`, `"40.0"` -> `"40"`).
pub fn format_clean_amount(value: f64) -> String {
    let raw = format_amount(value);
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "−0" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats a signed profit/change figure with explicit `+` or `-` prefix.
pub fn format_signed(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    if value.abs() < 0.00005 {
        return "0".to_owned();
    }
    if value > 0.0 {
        format!("+{}", format_amount(value))
    } else {
        format!("−{}", format_amount(value.abs()))
    }
}

/// Formats a ratio (`0.184`) as a signed percentage (`"+18.4%"`, `"-4.2%"`).
pub fn format_signed_percent(ratio: f64) -> String {
    if !ratio.is_finite() {
        return "—".to_owned();
    }
    let pct = ratio * 100.0;
    if pct.abs() < 0.05 {
        return "0%".to_owned();
    }
    let sign = if pct > 0.0 { "+" } else { "−" };
    let abs = pct.abs();
    if abs >= 100.0 {
        format!("{sign}{abs:.0}%")
    } else {
        format!("{sign}{abs:.1}%")
    }
}

/// Formats a probability in `[0.0, 1.0]` as a clean percentage (`"100%"`, `"37.5%"`, `"<1%"`).
pub fn format_probability(chance: f64) -> String {
    if !chance.is_finite() {
        return "—".to_owned();
    }
    let pct = (chance * 100.0).clamp(0.0, 100.0);
    if pct >= 99.95 {
        "100%".to_owned()
    } else if pct > 0.0 && pct < 0.5 {
        "<1%".to_owned()
    } else if pct >= 10.0 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// Formats a probability in `[0.0, 1.0]` with precision suitable for detail outcome tables
/// (`"100%"`, `"12.5%"`, `"6.25%"`, `"0.25%"`, `"<0.01%"`).
pub fn format_exact_probability(chance: f64) -> String {
    if !chance.is_finite() || chance <= 0.0 {
        return "0%".to_owned();
    }
    let pct = (chance * 100.0).clamp(0.0, 100.0);
    if pct >= 99.995 {
        "100%".to_owned()
    } else if pct < 0.01 {
        "<0.01%".to_owned()
    } else if (pct - pct.round()).abs() < 0.005 {
        format!("{pct:.0}%")
    } else if (pct * 10.0 - (pct * 10.0).round()).abs() < 0.05 {
        format!("{pct:.1}%")
    } else {
        format!("{pct:.2}%")
    }
}

/// Formats an unsigned integer with thousands separators.
pub fn format_int(n: u64) -> String {
    add_thousands_commas(&n.to_string())
}

/// Formats a signed integer with thousands separators.
pub fn format_signed_int(n: i64) -> String {
    if n < 0 {
        format!("−{}", add_thousands_commas(&n.unsigned_abs().to_string()))
    } else {
        add_thousands_commas(&n.unsigned_abs().to_string())
    }
}

/// Formats a daily UTC bucket timestamp with an explicit `"UTC"` suffix (`"Nov 14 UTC"`).
pub fn format_utc_day(unix_secs: i64) -> String {
    let Some(dt) = DateTime::<Utc>::from_timestamp(unix_secs, 0) else {
        return "—".to_owned();
    };
    dt.format("%b %d UTC").to_string()
}

/// Formats a Unix timestamp in the user's local timezone (`"Nov 14 17:13"` or `"Nov 14"`).
pub fn format_local_timestamp(unix_secs: i64, include_time: bool) -> String {
    let Some(dt) = DateTime::<Utc>::from_timestamp(unix_secs, 0) else {
        return "—".to_owned();
    };
    let local = dt.with_timezone(&Local);
    if include_time {
        local.format("%b %d %H:%M").to_string()
    } else {
        local.format("%b %d").to_string()
    }
}

/// Returns the system's current local UTC offset in seconds (positive east of UTC).
pub fn local_utc_offset_secs() -> i32 {
    Local::now().offset().fix().local_minus_utc()
}

/// Converts a UTC hour (`0..24`) and UTC offset in seconds into local `(hour, minute)`.
pub const fn utc_hour_to_local_hm(utc_hour: u8, offset_secs: i32) -> (u8, u8) {
    let total_mins = (utc_hour as i32 % 24 * 60 + offset_secs / 60).rem_euclid(1_440);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    ((total_mins / 60) as u8, (total_mins % 60) as u8)
}

/// Formats a UTC hour (`0..24`) in local time for an explicit `offset_secs` (`"19:00"` or `"09:30"`).
pub fn format_local_hour_with_offset(utc_hour: u8, offset_secs: i32) -> String {
    let (h, m) = utc_hour_to_local_hm(utc_hour, offset_secs);
    format!("{h:02}:{m:02}")
}

/// Formats a UTC hour-of-day (`0..24`) in the user's local timezone.
pub fn format_local_hour(utc_hour: u8) -> String {
    format_local_hour_with_offset(utc_hour, local_utc_offset_secs())
}

/// Returns `true` when holding `wait_hours` from `buy_utc_hour` crosses local midnight (`+1d`).
pub const fn sell_wraps_next_day_with_offset(
    buy_utc_hour: u8,
    wait_hours: u8,
    offset_secs: i32,
) -> bool {
    let (buy_h, buy_m) = utc_hour_to_local_hm(buy_utc_hour, offset_secs);
    let buy_mins = buy_h as i32 * 60 + buy_m as i32;
    buy_mins + wait_hours as i32 * 60 >= 1_440
}

/// Returns `true` when holding `wait_hours` from `buy_utc_hour` crosses midnight in local time.
pub fn sell_wraps_next_day(buy_utc_hour: u8, wait_hours: u8) -> bool {
    sell_wraps_next_day_with_offset(buy_utc_hour, wait_hours, local_utc_offset_secs())
}

/// Formats gem experience without rounding sub-1M values down to `"0M XP"` or `"1,000k XP"`.
pub fn format_gem_xp(xp: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    if xp >= 999_500 {
        format!("{}M XP", format_amount(xp as f64 / 1_000_000.0))
    } else if xp >= 1_000 {
        format!("{}k XP", format_amount(xp as f64 / 1_000.0))
    } else {
        format!("{} XP", format_int(xp))
    }
}

/// Formats a weekday index (`0 = Mon .. 6 = Sun`) into its 3-letter abbreviation.
pub const fn weekday_short(day: u8) -> &'static str {
    match day % 7 {
        0 => "Mon",
        1 => "Tue",
        2 => "Wed",
        3 => "Thu",
        4 => "Fri",
        5 => "Sat",
        _ => "Sun",
    }
}

/// Formats a relative multiplier ratio (`2.84` -> `"2.8x"`).
pub fn format_ratio(ratio: f64) -> String {
    if !ratio.is_finite() {
        return "—".to_owned();
    }
    if ratio >= 10.0 {
        format!("{ratio:.1}×")
    } else {
        format!("{ratio:.2}×")
    }
}

/// Formats an estimated order-book queue fill duration in hours into a compact
/// tabular string (`"<1m"`, `"15m"`, `"1.4h"`, `"18h"`, `"2.5d"`, `"14d"`).
pub fn format_fill_time(hours: f64) -> String {
    if !hours.is_finite() || hours <= 0.0 {
        return "—".to_owned();
    }
    if hours < 1.0 / 60.0 {
        return "<1m".to_owned();
    }
    let mins = (hours * 60.0).round();
    if mins < 60.0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return format!("{}m", mins as u64);
    }
    if hours < 9.95 {
        return format!("{hours:.1}h");
    }
    if hours < 47.5 {
        return format!("{hours:.0}h");
    }
    let days = hours / 24.0;
    if days < 99.5 {
        format!("{days:.1}d")
    } else {
        format!("{days:.0}d")
    }
}

/// Formats a trailing 24h hourly order-book turnover velocity (`0.45x/h`, `12.5x/h`, `<0.01x/h`).
pub fn format_turnover_rate(turnover_per_hour: f64) -> String {
    if !turnover_per_hour.is_finite() || turnover_per_hour <= 0.0 {
        return "—".to_owned();
    }
    if turnover_per_hour < 0.01 {
        "<0.01×/h".to_owned()
    } else if turnover_per_hour < 10.0 {
        format!("{turnover_per_hour:.2}×/h")
    } else if turnover_per_hour < 100.0 {
        format!("{turnover_per_hour:.1}×/h")
    } else {
        format!("{}×/h", format_amount(turnover_per_hour))
    }
}

/// Converts a base-currency figure into Divine Orbs when a Divine rate is known
/// and the magnitude is at least `0.1` Divine.
pub fn format_divine_equiv(
    amount: f64,
    base_currency: PricingCurrency,
    divine_worth: Option<DivineWorth>,
) -> Option<String> {
    if base_currency == PricingCurrency::Unknown {
        return None;
    }
    let dw = divine_worth?;
    if dw.currency != base_currency || !dw.rate.is_finite() || dw.rate <= 0.0 {
        return None;
    }
    let divs = amount / dw.rate;
    if !divs.is_finite() || divs.abs() < 0.1 {
        return None;
    }
    Some(format!("{} div", format_signed(divs)))
}

/// Computes freshness relative to `now_unix` from an exact fetch timestamp.
pub fn format_timestamp_freshness(timestamp_unix: Option<i64>, now_unix: i64) -> Freshness {
    let Some(ts) = timestamp_unix else {
        return Freshness {
            label: "No data yet".to_owned(),
            stale: true,
        };
    };
    let age_secs = now_unix.saturating_sub(ts).max(0);
    let stale = age_secs > STALE_AFTER_SECS;

    let label = if age_secs < 60 {
        "Just now".to_owned()
    } else if age_secs < 3_600 {
        format!("{} min ago", age_secs / 60)
    } else if age_secs < 48 * 3_600 {
        let hours = age_secs / 3_600;
        if hours == 1 {
            "1 hr ago".to_owned()
        } else {
            format!("{hours} hr ago")
        }
    } else {
        format!("{} d ago", age_secs / 86_400)
    };

    Freshness { label, stale }
}

/// Computes freshness relative to `now_unix` from an exchange hour timestamp
/// (the hour closes 3,600 seconds after `hour_start_unix`).
pub fn format_freshness(newest_hour_unix: Option<i64>, now_unix: i64) -> Freshness {
    format_timestamp_freshness(newest_hour_unix.map(|h| h.saturating_add(3_600)), now_unix)
}

/// Groups a game's leagues as players recognize them: each challenge league
/// family ordered Trade -> Hardcore -> Ruthless -> HC Ruthless, followed by
/// `"Permanent"` (Standard / Hardcore / Ruthless).
pub fn group_leagues(leagues: &[LeagueInfo], game: Game) -> Vec<LeagueGroup> {
    let mut challenge_groups: Vec<(String, Vec<LeagueInfo>)> = Vec::new();
    let mut permanent: Vec<LeagueInfo> = Vec::new();

    for league in leagues.iter().filter(|l| l.game == game) {
        if is_permanent_league(&league.name) {
            permanent.push(league.clone());
        } else {
            let base = challenge_base_name(&league.name).to_owned();
            if let Some((_, list)) = challenge_groups.iter_mut().find(|(k, _)| *k == base) {
                list.push(league.clone());
            } else {
                challenge_groups.push((base, vec![league.clone()]));
            }
        }
    }

    let mut out = Vec::new();
    for (label, mut list) in challenge_groups {
        list.sort_by_key(|l| {
            (
                league_variant_rank(&l.name),
                std::cmp::Reverse(l.rated_markets),
            )
        });
        out.push(LeagueGroup {
            label,
            leagues: list,
        });
    }
    if !permanent.is_empty() {
        permanent.sort_by_key(|l| (permanent_rank(&l.name), std::cmp::Reverse(l.rated_markets)));
        out.push(LeagueGroup {
            label: "Permanent".to_owned(),
            leagues: permanent,
        });
    }
    out
}

/// Picks the best default league for `game`: remembered if still present,
/// else the first challenge trade league, else the first listed league.
pub fn pick_default_league(
    leagues: &[LeagueInfo],
    game: Game,
    remembered: Option<&str>,
) -> Option<String> {
    if let Some(rem) = remembered
        && leagues.iter().any(|l| l.game == game && l.name == rem)
    {
        return Some(rem.to_owned());
    }
    let groups = group_leagues(leagues, game);
    groups
        .first()
        .and_then(|g| g.leagues.first())
        .map(|l| l.name.clone())
}

/// Resolves the active league name for `game`, preferring live server leagues
/// via [`pick_default_league`] and falling back to the user's `remembered`
/// league while offline/reconnecting. Returns `None` when neither is known so
/// offline callers never silently fabricate `"Standard"`.
pub fn resolve_active_league(
    leagues: &[LeagueInfo],
    game: Game,
    remembered: Option<&str>,
) -> Option<String> {
    pick_default_league(leagues, game, remembered).or_else(|| {
        remembered
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

fn is_softcore_trade_league(name: &str) -> bool {
    if is_permanent_league(name) {
        permanent_rank(name) == 0
    } else {
        league_variant_rank(name) == 0
    }
}

fn pick_populated_in_groups(groups: &[LeagueGroup]) -> Option<&LeagueInfo> {
    groups
        .iter()
        .flat_map(|g| g.leagues.iter())
        .find(|l| l.rated_markets > 0 && is_softcore_trade_league(&l.name))
        .or_else(|| {
            groups
                .iter()
                .flat_map(|g| g.leagues.iter())
                .find(|l| l.rated_markets > 0)
        })
}

/// Finds the best populated fallback `(game, league_name)` when no active
/// league is available for `game`, preferring populated softcore trade leagues
/// in `game` first and then falling back to the other game.
pub fn pick_alternate_league(leagues: &[LeagueInfo], game: Game) -> Option<(Game, String)> {
    let same_game_groups = group_leagues(leagues, game);
    if let Some(best_same) = pick_populated_in_groups(&same_game_groups) {
        return Some((game, best_same.name.clone()));
    }
    let other_game = match game {
        Game::Poe1 => Game::Poe2,
        Game::Poe2 => Game::Poe1,
    };
    let other_groups = group_leagues(leagues, other_game);
    pick_populated_in_groups(&other_groups)
        .or_else(|| other_groups.first().and_then(|g| g.leagues.first()))
        .map(|best_other| (other_game, best_other.name.clone()))
}

/// Formats an [`ItemKey`] into a concise human-readable label.
pub fn item_key_label(key: &ItemKey) -> String {
    match key {
        ItemKey::Metadata { path } => {
            if let Some(rest) = path.strip_prefix("NinjaItem/") {
                rest.rsplit('/').next().unwrap_or(rest).to_owned()
            } else {
                short_metadata_path(path)
            }
        }
        ItemKey::Gem {
            name,
            level,
            quality,
            corrupted,
        } => {
            let mut s = format!("{name} {level}/{quality}");
            if *corrupted {
                s.push_str(" (corrupted)");
            }
            s
        }
        ItemKey::Unique {
            name,
            variant,
            links,
            corrupted,
            ..
        } => {
            let mut s = name.to_string();
            if let Some(v) = variant.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                let _ = write!(s, " ({v})");
            }
            if *links > 0 {
                let _ = write!(s, " {links}L");
            }
            if *corrupted {
                s.push_str(" (corrupted)");
            }
            s
        }
        ItemKey::Beast { name } => name.to_string(),
        ItemKey::CraftingBase {
            base_type,
            item_level,
            influence,
        } => match influence
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(inf) => format!("{base_type} ({inf}, iLvl {item_level})"),
            None => format!("{base_type} (iLvl {item_level})"),
        },
        ItemKey::Destroyed => "Destroyed".to_owned(),
    }
}

/// Returns `true` if `name` is an unresolved RePoE metadata path.
pub fn is_unnamed_path(name: &str) -> bool {
    name.starts_with("Metadata/")
}

/// Shortens an unnamed metadata path to its last two segments (`".../Currency/Foo"`).
pub fn short_metadata_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match parts.len() {
        0 => path.to_owned(),
        1 => parts[0].to_owned(),
        2 => format!("{}/{}", parts[0], parts[1]),
        n => format!("…/{}/{}", parts[n - 2], parts[n - 1]),
    }
}

/// Returns the human label for a [`Venue`].
pub const fn venue_label(venue: Venue) -> &'static str {
    match venue {
        Venue::Exchange => "Exchange",
        Venue::Hideout => "Hideout",
        Venue::ReforgingBench => "Reforge Bench",
        Venue::StackAssembly => "Stack Assembly",
        Venue::Harvest => "Harvest",
        Venue::Menagerie => "Menagerie",
        Venue::Temple => "Temple",
        Venue::TradeSite => "Trade Site",
        Venue::Unknown => "Other",
    }
}

/// Maps a provider ID to its concise display label.
pub fn provider_label(id: &str) -> &str {
    let map: BTreeMap<&str, &str> = craft_providers_for_game(Game::Poe1)
        .iter()
        .chain(craft_providers_for_game(Game::Poe2).iter())
        .copied()
        .collect();
    map.get(id).copied().unwrap_or(id)
}

fn add_thousands_commas(digits: &str) -> String {
    let bytes = digits.as_bytes();
    let len = bytes.len();
    if len <= 3 {
        return digits.to_owned();
    }
    let mut out = String::with_capacity(len + len / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(char::from(b));
    }
    out
}

fn permanent_rank(name: &str) -> u8 {
    match name {
        "Standard" => 0,
        "Hardcore" => 1,
        "Ruthless" => 2,
        "Hardcore Ruthless" | "HC Ruthless" => 3,
        _ => 4,
    }
}

fn challenge_base_name(name: &str) -> &str {
    for prefix in [
        "HC Ruthless ",
        "Hardcore Ruthless ",
        "Ruthless ",
        "Hardcore ",
        "HC ",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return rest;
        }
    }
    name
}

fn league_variant_rank(name: &str) -> u8 {
    if name.starts_with("HC Ruthless ") || name.starts_with("Hardcore Ruthless ") {
        3
    } else if name.starts_with("Ruthless ") {
        2
    } else {
        u8::from(name.starts_with("Hardcore ") || name.starts_with("HC "))
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::Realm;

    use super::*;

    fn league(id: i64, game: Game, name: &str, rated_markets: usize) -> LeagueInfo {
        LeagueInfo {
            id,
            game,
            realm: Realm::Pc,
            name: name.to_owned(),
            started_at: None,
            last_seen_at: None,
            ended_at: None,
            rated_markets,
        }
    }

    #[test]
    fn formats_amounts_signs_and_percentages() {
        assert_eq!(format_amount(0.0), "0");
        assert_eq!(format_amount(0.456), "0.46");
        assert_eq!(format_amount(3.25), "3.25");
        assert_eq!(format_amount(42.68), "42.7");
        assert_eq!(format_amount(99.96), "100");
        assert_eq!(format_amount(9.996), "10.0");
        assert_eq!(format_amount(-0.00001), "0");
        assert_eq!(format_amount(1_234.6), "1,235");
        assert_eq!(format_clean_amount(0.0), "0");
        assert_eq!(format_clean_amount(-0.00001), "0");
        assert_eq!(format_clean_amount(99.96), "100");
        assert_eq!(format_clean_amount(2.0), "2");
        assert_eq!(format_clean_amount(2.5), "2.5");
        assert_eq!(format_clean_amount(3.25), "3.25");
        assert_eq!(format_clean_amount(40.0), "40");
        assert_eq!(format_clean_amount(42.68), "42.7");
        assert_eq!(format_clean_amount(1_234.6), "1,235");
        assert_eq!(format_clean_amount(f64::NAN), "—");
        assert_eq!(format_signed(15.24), "+15.2");
        assert_eq!(format_signed(-15.24), "−15.2");
        assert_eq!(format_signed(0.00001), "0");
        assert_eq!(format_signed(-0.00001), "0");
        assert_eq!(format_signed_percent(0.184), "+18.4%");
        assert_eq!(format_signed_percent(-0.042), "−4.2%");
        assert_eq!(format_probability(1.0), "100%");
        assert_eq!(format_probability(0.002), "<1%");
        assert_eq!(format_probability(0.375), "38%");
        assert_eq!(format_exact_probability(0.125), "12.5%");
        assert_eq!(format_exact_probability(0.0625), "6.25%");
        assert_eq!(format_exact_probability(0.0025), "0.25%");
        assert_eq!(format_exact_probability(0.000_05), "<0.01%");
    }

    #[test]
    fn freshness_marks_stale_past_two_hours() {
        let hour_start = 1_700_000_000;
        let closed = hour_start + 3_600;
        let fresh = format_freshness(Some(hour_start), closed + 23 * 60);
        assert_eq!(fresh.label, "23 min ago");
        assert!(!fresh.stale);

        let stale = format_freshness(Some(hour_start), closed + 3 * 3_600);
        assert_eq!(stale.label, "3 hr ago");
        assert!(stale.stale);

        assert!(format_freshness(None, closed).stale);

        let exact = format_timestamp_freshness(Some(closed), closed + 45);
        assert_eq!(exact.label, "Just now");
        assert!(!exact.stale);
    }

    #[test]
    fn groups_challenge_and_permanent_leagues() {
        let leagues = vec![
            league(1, Game::Poe1, "Hardcore Settlers", 10),
            league(2, Game::Poe1, "Standard", 200),
            league(3, Game::Poe1, "Settlers", 500),
            league(4, Game::Poe1, "Ruthless Settlers", 3),
            league(5, Game::Poe1, "Hardcore", 40),
            league(6, Game::Poe2, "Dawn", 300),
        ];

        let groups = group_leagues(&leagues, Game::Poe1);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].label, "Settlers");
        let names: Vec<&str> = groups[0].leagues.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Settlers", "Hardcore Settlers", "Ruthless Settlers"]
        );

        assert_eq!(groups[1].label, "Permanent");
        let perm_names: Vec<&str> = groups[1].leagues.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(perm_names, vec!["Standard", "Hardcore"]);

        assert_eq!(
            pick_default_league(&leagues, Game::Poe1, None).as_deref(),
            Some("Settlers")
        );
        assert_eq!(
            pick_default_league(&leagues, Game::Poe1, Some("Standard")).as_deref(),
            Some("Standard")
        );
        // Offline fallback (empty leagues list) honors remembered league before "Standard".
        assert_eq!(
            resolve_active_league(&[], Game::Poe1, Some("Mirage")),
            Some("Mirage".to_owned())
        );
        assert_eq!(resolve_active_league(&[], Game::Poe1, Some("   ")), None);
        assert_eq!(resolve_active_league(&[], Game::Poe1, None), None);
    }

    #[test]
    fn formats_utc_times_weekdays_and_ratios() {
        assert_eq!(format_signed_int(0), "0");
        assert_eq!(format_signed_int(12_345), "12,345");
        assert_eq!(format_signed_int(-9_876), "−9,876");
        assert_eq!(weekday_short(0), "Mon");
        assert_eq!(weekday_short(6), "Sun");
        assert_eq!(format_ratio(2.84), "2.84×");
        assert_eq!(format_ratio(12.34), "12.3×");
        assert_eq!(format_utc_day(1_700_000_000), "Nov 14 UTC");
        assert_eq!(format_fill_time(0.0), "—");
        assert_eq!(format_fill_time(f64::NAN), "—");
        assert_eq!(format_fill_time(0.005), "<1m");
        assert_eq!(format_fill_time(0.25), "15m");
        assert_eq!(format_fill_time(0.999), "1.0h");
        assert_eq!(format_fill_time(2.35), "2.4h");
        assert_eq!(format_fill_time(14.2), "14h");
        assert_eq!(format_fill_time(72.0), "3.0d");
        assert_eq!(format_fill_time(3_000.0), "125d");
        assert_eq!(format_turnover_rate(0.0), "—");
        assert_eq!(format_turnover_rate(0.004), "<0.01×/h");
        assert_eq!(format_turnover_rate(0.456), "0.46×/h");
        assert_eq!(format_turnover_rate(12.34), "12.3×/h");
        assert_eq!(format_turnover_rate(150.2), "150×/h");
    }

    #[test]
    fn converts_local_hours_wraps_midnight_and_formats_gem_xp() {
        // UTC-5: 02:00 UTC -> 21:00 local; +5h wait -> 02:00 local (+1d).
        assert_eq!(utc_hour_to_local_hm(2, -5 * 3_600), (21, 0));
        assert_eq!(format_local_hour_with_offset(2, -5 * 3_600), "21:00");
        assert!(sell_wraps_next_day_with_offset(2, 5, -5 * 3_600));
        assert!(!sell_wraps_next_day_with_offset(2, 2, -5 * 3_600));

        // Half-hour offset (UTC+5:30): 18:00 UTC -> 23:30 local; +1h wait wraps midnight.
        assert_eq!(utc_hour_to_local_hm(18, 5 * 3_600 + 1_800), (23, 30));
        assert_eq!(
            format_local_hour_with_offset(18, 5 * 3_600 + 1_800),
            "23:30"
        );
        assert!(sell_wraps_next_day_with_offset(18, 1, 5 * 3_600 + 1_800));

        // Gem XP formatting avoids "0M XP" truncation and "1,000k XP" boundary rounding.
        assert_eq!(format_gem_xp(500), "500 XP");
        assert_eq!(format_gem_xp(420_000), "420k XP");
        assert_eq!(format_gem_xp(999_500), "1.00M XP");
        assert_eq!(format_gem_xp(1_500_000), "1.50M XP");
        assert_eq!(format_gem_xp(342_000_000), "342M XP");
    }

    #[test]
    fn picks_fallback_populated_league_in_same_or_other_game() {
        let leagues = vec![
            league(1, Game::Poe1, "Hardcore Settlers", 180),
            league(2, Game::Poe1, "Settlers", 250),
            league(3, Game::Poe2, "Dawn of the Hunt", 120),
        ];
        // Prefers the softcore challenge league in the requested game.
        assert_eq!(
            pick_alternate_league(&leagues, Game::Poe1),
            Some((Game::Poe1, "Settlers".to_owned()))
        );
        // When PoE 2 has no leagues, falls back to PoE 1's top league.
        let poe1_only = vec![league(2, Game::Poe1, "Settlers", 250)];
        assert_eq!(
            pick_alternate_league(&poe1_only, Game::Poe2),
            Some((Game::Poe1, "Settlers".to_owned()))
        );
        // When the requested game only has zero-market leagues, falls back to the other game.
        let poe2_empty = vec![
            league(1, Game::Poe2, "Dawn of the Hunt", 0),
            league(2, Game::Poe1, "Settlers", 250),
        ];
        assert_eq!(
            pick_alternate_league(&poe2_empty, Game::Poe2),
            Some((Game::Poe1, "Settlers".to_owned()))
        );
        // Prefers populated Standard over Hardcore when the softcore challenge league has no markets.
        let hc_vs_standard = vec![
            league(1, Game::Poe1, "Settlers", 0),
            league(2, Game::Poe1, "Hardcore Settlers", 5),
            league(3, Game::Poe1, "Standard", 200),
        ];
        assert_eq!(
            pick_alternate_league(&hc_vs_standard, Game::Poe1),
            Some((Game::Poe1, "Standard".to_owned()))
        );
        assert_eq!(pick_alternate_league(&[], Game::Poe1), None);
    }

    #[test]
    fn shortens_unnamed_metadata_paths() {
        assert!(is_unnamed_path(
            "Metadata/Items/Currency/CurrencyRerollRare"
        ));
        assert_eq!(
            short_metadata_path("Metadata/Items/Currency/CurrencyRerollRare"),
            "…/Currency/CurrencyRerollRare"
        );
    }

    #[test]
    fn item_key_label_trims_and_omits_blank_unique_variants() {
        use std::sync::Arc;

        let with_variant = ItemKey::Unique {
            name: Arc::from("Foulborn Cloak of Defiance"),
            base: Some(Arc::from("Lacquered Garb")),
            variant: Some(Arc::from(" Mana Shield ")),
            links: 6,
            corrupted: false,
        };
        assert_eq!(
            item_key_label(&with_variant),
            "Foulborn Cloak of Defiance (Mana Shield) 6L"
        );

        let blank_variant = ItemKey::Unique {
            name: Arc::from("Blank Variant Armour"),
            base: None,
            variant: Some(Arc::from("   ")),
            links: 0,
            corrupted: false,
        };
        assert_eq!(item_key_label(&blank_variant), "Blank Variant Armour");
    }

    #[test]
    fn parse_decimal_input_handles_dot_comma_and_rejects_ambiguous_thousands() {
        assert_eq!(parse_decimal_input("0"), Ok(0.0));
        assert_eq!(parse_decimal_input("-0.0"), Ok(0.0));
        assert_eq!(parse_decimal_input("  250.5 "), Ok(250.5));
        assert_eq!(parse_decimal_input(".5"), Ok(0.5));
        assert_eq!(parse_decimal_input("10."), Ok(10.0));
        assert_eq!(parse_decimal_input("0,5"), Ok(0.5));
        assert_eq!(parse_decimal_input("2,5"), Ok(2.5));
        assert_eq!(parse_decimal_input("  0,25 "), Ok(0.25));
        assert_eq!(parse_decimal_input("0,125"), Ok(0.125));
        assert_eq!(parse_decimal_input("-1,5"), Ok(-1.5));
        assert_eq!(parse_decimal_input(",5"), Ok(0.5));
        assert_eq!(parse_decimal_input("1,"), Ok(1.0));
        assert_eq!(parse_decimal_input("1000,50"), Ok(1000.5));
        // Unambiguous US thousands-grouped numbers (paired with dot decimal or 2+ comma groups).
        assert_eq!(parse_decimal_input("1,250.5"), Ok(1250.5));
        assert_eq!(parse_decimal_input("-1,250.5"), Ok(-1250.5));
        assert_eq!(parse_decimal_input("+1,250.00"), Ok(1250.0));
        assert_eq!(parse_decimal_input("1,250."), Ok(1250.0));
        assert_eq!(parse_decimal_input("1,000,000"), Ok(1_000_000.0));
        assert_eq!(parse_decimal_input("-1,000,000"), Ok(-1_000_000.0));
        assert_eq!(parse_decimal_input("1,250,000.75"), Ok(1_250_000.75));

        assert_eq!(parse_decimal_input(""), Err(DecimalParseError::Empty));
        assert_eq!(parse_decimal_input("   "), Err(DecimalParseError::Empty));

        assert_eq!(
            parse_decimal_input("1,000"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("12,500"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("+1,000"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("-1,000"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("01,000"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("1,2,3"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("1,2.3"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("1.2,3"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("1,250.abc"),
            Err(DecimalParseError::Invalid)
        );
        assert_eq!(
            parse_decimal_input("1,250.1.2"),
            Err(DecimalParseError::Invalid)
        );
        assert_eq!(
            parse_decimal_input("1,250,abc"),
            Err(DecimalParseError::Invalid)
        );
        assert_eq!(
            parse_decimal_input("foo,bar.5"),
            Err(DecimalParseError::Invalid)
        );
        assert_eq!(
            parse_decimal_input("--1,250.5"),
            Err(DecimalParseError::Invalid)
        );
        assert_eq!(
            parse_decimal_input("01,250.5"),
            Err(DecimalParseError::AmbiguousComma)
        );
        assert_eq!(
            parse_decimal_input("0,000,000"),
            Err(DecimalParseError::AmbiguousComma)
        );

        assert_eq!(parse_decimal_input("."), Err(DecimalParseError::Invalid));
        assert_eq!(parse_decimal_input(","), Err(DecimalParseError::Invalid));
        assert_eq!(parse_decimal_input("abc"), Err(DecimalParseError::Invalid));
        assert_eq!(parse_decimal_input("80+"), Err(DecimalParseError::Invalid));
        assert_eq!(
            parse_decimal_input("1,000e2"),
            Err(DecimalParseError::Invalid)
        );
        assert_eq!(parse_decimal_input("NaN"), Err(DecimalParseError::Invalid));
        assert_eq!(parse_decimal_input("inf"), Err(DecimalParseError::Invalid));
    }

    #[test]
    fn format_divine_equiv_rejects_unknown_pricing_currency() {
        let unknown_dw = Some(DivineWorth {
            rate: 150.0,
            currency: PricingCurrency::Unknown,
        });
        assert_eq!(
            format_divine_equiv(300.0, PricingCurrency::Unknown, unknown_dw),
            None
        );
        assert_eq!(
            format_divine_equiv(300.0, PricingCurrency::Chaos, unknown_dw),
            None
        );
        assert_eq!(
            format_divine_equiv(
                300.0,
                PricingCurrency::Chaos,
                Some(DivineWorth {
                    rate: 150.0,
                    currency: PricingCurrency::Chaos,
                })
            )
            .as_deref(),
            Some("+2.00 div")
        );
    }
}

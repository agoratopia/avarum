//! Shared Path of Exile domain types, wire DTOs, and stateless calculators.

pub mod api;
pub mod beasts;
pub mod best_crafts;
pub mod cards;
pub mod chromatics;
pub mod conversions;
pub mod encounters;
pub mod exchange;
pub mod faustus_ratio;
pub mod filter;
pub mod filter_economy;
pub mod filter_profile;
pub mod flips;
pub mod gambles;
pub mod gems;
pub mod instill_anoint;
pub mod invest;
pub mod item_parser;
pub mod league_curves;
pub mod links;
pub mod loops;
pub mod map_danger;
pub mod merchant;
pub mod orders;
pub mod poe2_corruption;
pub mod poe2_craft_inspector;
pub mod poe2_triage;
pub mod positions;
pub mod price_check;
pub mod pricing;
pub mod push;
pub mod quotes;
pub mod radar;
pub mod regex_builder;
pub mod remnant_pricer;
pub mod remnants;
pub mod router;
pub mod runeforging;
pub mod serde_util;
pub mod sessions;
pub mod shocks;
pub mod spreads;
pub mod swings;
pub mod tainted_fusing;
pub mod trade_data;
pub mod trade_query;
pub mod unid_unique;
pub mod update;
pub mod watchlist;

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A Path of Exile game tracked by `Avarum`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Game {
    /// Path of Exile 1.
    Poe1,
    /// Path of Exile 2.
    Poe2,
}

impl Game {
    /// All tracked games in canonical order.
    pub const ALL: [Self; 2] = [Self::Poe1, Self::Poe2];

    /// Returns the canonical wire and database slug (`"poe1"` or `"poe2"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Poe1 => "poe1",
            Self::Poe2 => "poe2",
        }
    }

    /// Returns the human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Poe1 => "PoE 1",
            Self::Poe2 => "PoE 2",
        }
    }
}

impl fmt::Display for Game {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Game {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "poe1" => Ok(Self::Poe1),
            "poe2" => Ok(Self::Poe2),
            other => Err(CoreError::UnknownGame(other.to_owned())),
        }
    }
}

/// A realm within a game (`pc`, `xbox`, `sony`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Realm {
    /// PC realm.
    Pc,
    /// Xbox realm.
    Xbox,
    /// PlayStation realm.
    Sony,
}

impl Realm {
    /// Returns the canonical wire and database slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pc => "pc",
            Self::Xbox => "xbox",
            Self::Sony => "sony",
        }
    }
}

impl fmt::Display for Realm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Realm {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pc" => Ok(Self::Pc),
            "xbox" => Ok(Self::Xbox),
            "sony" => Ok(Self::Sony),
            other => Err(CoreError::UnknownRealm(other.to_owned())),
        }
    }
}

/// Returns `true` when `name` is one of Path of Exile's permanent parent leagues
/// (Standard, Hardcore, Ruthless, and their SSF variants) rather than a challenge league.
pub fn is_permanent_league(name: &str) -> bool {
    matches!(
        name,
        "Standard"
            | "Hardcore"
            | "Ruthless"
            | "Hardcore Ruthless"
            | "HC Ruthless"
            | "SSF Standard"
            | "SSF Hardcore"
            | "SSF Ruthless"
            | "SSF Hardcore Ruthless"
            | "SSF HC Ruthless"
    )
}

/// Economy mode of a Path of Exile league for strict cross-league comparison.
///
/// Challenge leagues are only ever compared against prior challenge leagues of
/// the exact same game and mode (never against permanent Standard/Hardcore or
/// private leagues).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeagueMode {
    /// Trade softcore challenge league (e.g. `"Settlers"`, `"Covens"`).
    SoftcoreChallenge,
    /// Trade hardcore challenge league (e.g. `"Hardcore Settlers"`, `"HC Covens"`).
    HardcoreChallenge,
    /// Ruthless or SSF challenge variant (distinct economy from trade SC/HC).
    OtherChallenge,
    /// Permanent parent league (`Standard`, `Hardcore`, `Ruthless`, and SSF variants).
    Permanent,
    /// Private league (`(PL<digits>)`).
    Private,
}

impl LeagueMode {
    /// Returns the canonical wire slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SoftcoreChallenge => "softcore_challenge",
            Self::HardcoreChallenge => "hardcore_challenge",
            Self::OtherChallenge => "other_challenge",
            Self::Permanent => "permanent",
            Self::Private => "private",
        }
    }

    /// Returns a concise display label for UI tags.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SoftcoreChallenge => "Softcore",
            Self::HardcoreChallenge => "Hardcore",
            Self::OtherChallenge => "Special",
            Self::Permanent => "Permanent",
            Self::Private => "Private",
        }
    }

    /// Returns `true` when this mode supports cross-league challenge comparisons
    /// (trade Softcore or trade Hardcore challenge leagues only; never Permanent).
    #[must_use]
    pub const fn is_comparable_challenge(self) -> bool {
        matches!(self, Self::SoftcoreChallenge | Self::HardcoreChallenge)
    }
}

/// Classifies a Path of Exile league into its [`LeagueMode`].
#[must_use]
pub fn classify_league_mode(name: &str, private: bool) -> LeagueMode {
    let trimmed = name.trim();
    if private || is_private_league_name(trimmed) {
        return LeagueMode::Private;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "standard"
            | "hardcore"
            | "ruthless"
            | "hardcore ruthless"
            | "hc ruthless"
            | "ssf standard"
            | "ssf hardcore"
            | "ssf ruthless"
            | "ssf hardcore ruthless"
            | "ssf hc ruthless"
    ) {
        return LeagueMode::Permanent;
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    if tokens.contains(&"ssf") || tokens.contains(&"ruthless") {
        return LeagueMode::OtherChallenge;
    }
    if tokens.contains(&"hardcore") || tokens.contains(&"hc") {
        return LeagueMode::HardcoreChallenge;
    }
    LeagueMode::SoftcoreChallenge
}

/// Upstream source ingested by `Avarum`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// GGG Currency Exchange hourly digest API.
    Cx,
    /// poe.ninja overview endpoints.
    Ninja,
    /// RePoE item and gem data exports.
    Repoe,
    /// GGG CDN item art icons.
    Poecdn,
    /// Path of Building unique lists.
    Pob,
    /// GGG static trade catalog metadata (`/api/trade[2]/data/*`).
    Trade,
}

impl Source {
    /// Returns the canonical archive directory prefix and database slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cx => "cx",
            Self::Ninja => "ninja",
            Self::Repoe => "repoe",
            Self::Poecdn => "poecdn",
            Self::Pob => "pob",
            Self::Trade => "trade",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Source {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "cx" => Ok(Self::Cx),
            "ninja" => Ok(Self::Ninja),
            "repoe" => Ok(Self::Repoe),
            "poecdn" => Ok(Self::Poecdn),
            "pob" => Ok(Self::Pob),
            "trade" => Ok(Self::Trade),
            other => Err(CoreError::UnknownSource(other.to_owned())),
        }
    }
}

/// Overview endpoint category on poe.ninja.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NinjaEndpoint {
    /// Currency Exchange overview (`/economy/exchange/current/overview`).
    Exchange,
    /// Stash item overview (`/economy/stash/current/item/overview`).
    Item,
    /// Stash currency overview (`/economy/stash/current/currency/overview`, PoE 1 only).
    Currency,
}

impl NinjaEndpoint {
    /// Returns the canonical database and cursor slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exchange => "exchange",
            Self::Item => "item",
            Self::Currency => "currency",
        }
    }

    /// Returns the icon precedence rank (lower wins: exchange < currency < item).
    pub const fn icon_rank(self) -> i64 {
        match self {
            Self::Exchange => 0,
            Self::Currency => 1,
            Self::Item => 2,
        }
    }
}

impl fmt::Display for NinjaEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for NinjaEndpoint {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exchange" => Ok(Self::Exchange),
            "item" => Ok(Self::Item),
            "currency" => Ok(Self::Currency),
            other => Err(CoreError::UnknownNinjaEndpoint(other.to_owned())),
        }
    }
}

/// Primary socket colour of a skill gem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GemColour {
    /// Strength (red).
    Red,
    /// Dexterity (green).
    Green,
    /// Intelligence (blue).
    Blue,
}

impl GemColour {
    /// Returns the canonical database slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Green => "green",
            Self::Blue => "blue",
        }
    }
}

impl fmt::Display for GemColour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GemColour {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "red" => Ok(Self::Red),
            "green" => Ok(Self::Green),
            "blue" => Ok(Self::Blue),
            other => Err(CoreError::UnknownGemColour(other.to_owned())),
        }
    }
}

/// Category of an active skill gem in PoE 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GemKind {
    /// Standard base active gem.
    Base,
    /// Labyrinth transfigured gem.
    Transfigured,
    /// Trarthan gem (`... of Trarthus`).
    Trarthan,
    /// Vaal corrupted skill gem (`Vaal ...`).
    Vaal,
}

impl GemKind {
    /// Returns the canonical database slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Transfigured => "transfigured",
            Self::Trarthan => "trarthan",
            Self::Vaal => "vaal",
        }
    }
}

impl fmt::Display for GemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GemKind {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "base" => Ok(Self::Base),
            "transfigured" => Ok(Self::Transfigured),
            "trarthan" => Ok(Self::Trarthan),
            "vaal" => Ok(Self::Vaal),
            other => Err(CoreError::UnknownGemKind(other.to_owned())),
        }
    }
}

/// Returns `true` if a league name ends with GGG's private league suffix `(PL<digits>)`.
pub fn is_private_league_name(name: &str) -> bool {
    let Some(without_paren) = name.strip_suffix(')') else {
        return false;
    };
    let Some(pos) = without_paren.rfind("(PL") else {
        return false;
    };
    let digits = &without_paren[pos + 3..];
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Composite key identifying every league-scoped record in `Avarum`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LeagueKey {
    /// Game the league belongs to.
    pub game: Game,
    /// Realm the league runs on.
    pub realm: Realm,
    /// League name as reported by GGG / poe.ninja.
    pub name: String,
}

/// Universal strongly-typed item identifier shared across markets, crafts, and steps.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemKey {
    /// Any Currency Exchange / RePoE item identified by its metadata path.
    Metadata {
        /// RePoE metadata path (e.g. `Metadata/Items/Currency/CurrencyRerollRare`).
        path: Arc<str>,
    },
    /// A specific PoE 1 gem state priced on the trade site.
    Gem {
        /// Gem name as shown in-game and on poe.ninja.
        name: Arc<str>,
        /// Gem level.
        level: u8,
        /// Gem quality percentage.
        quality: u8,
        /// Whether the gem is corrupted.
        #[serde(default)]
        corrupted: bool,
    },
    /// A specific unique item state priced on the trade site.
    Unique {
        /// Unique item name.
        name: Arc<str>,
        /// Optional base item type name.
        base: Option<Arc<str>>,
        /// Optional poe.ninja variant label (disambiguates multi-variant uniques).
        #[serde(default)]
        variant: Option<Arc<str>>,
        /// Number of linked sockets (0 for unlinked / unspecified).
        #[serde(default)]
        links: u8,
        /// Whether the unique is corrupted.
        #[serde(default)]
        corrupted: bool,
    },
    /// A captured beast priced on the trade site.
    Beast {
        /// Beast name as listed on poe.ninja.
        name: Arc<str>,
    },
    /// A PoE 1 crafting base item priced on poe.ninja (`BaseType` overview).
    CraftingBase {
        /// Canonical base item type name (e.g. `"Opal Ring"`, `"Vaal Regalia"`).
        base_type: Arc<str>,
        /// Minimum item level bucket (e.g. `84`, `85`, `86`).
        item_level: u8,
        /// Optional single Atlas influence (e.g. `Some("Shaper")`, or `None` for plain).
        #[serde(default)]
        influence: Option<Arc<str>>,
    },
    /// Terminal zero-value outcome (for example, destroyed by Doryani's Institute).
    Destroyed,
}

/// Where a conversion or crafting step is executed in-game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Venue {
    /// Currency Exchange trade.
    Exchange,
    /// Hideout vendor or crafting bench.
    Hideout,
    /// PoE 2 Reforging Bench.
    ReforgingBench,
    /// Inventory splinter stack assembly.
    StackAssembly,
    /// Horticrafting Station (Harvest).
    Harvest,
    /// Menagerie (Bestiary).
    Menagerie,
    /// Temple of Atzoatl (Doryani's Institute).
    Temple,
    /// Trade site listing.
    TradeSite,
    /// Forward-compatibility fallback for venues added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Errors produced when parsing core domain values.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// Game slug was not `"poe1"` or `"poe2"`.
    #[error("unknown game: {0}")]
    UnknownGame(String),
    /// Realm slug was not `"pc"`, `"xbox"`, or `"sony"`.
    #[error("unknown realm: {0}")]
    UnknownRealm(String),
    /// Source slug was not one of the known upstream sources.
    #[error("unknown source: {0}")]
    UnknownSource(String),
    /// Ninja endpoint slug was not `"exchange"`, `"item"`, or `"currency"`.
    #[error("unknown ninja endpoint: {0}")]
    UnknownNinjaEndpoint(String),
    /// Gem colour slug was not `"red"`, `"green"`, or `"blue"`.
    #[error("unknown gem colour: {0}")]
    UnknownGemColour(String),
    /// Gem kind slug was not `"base"`, `"transfigured"`, `"trarthan"`, or `"vaal"`.
    #[error("unknown gem kind: {0}")]
    UnknownGemKind(String),
    /// Trade catalog kind slug was not `"stats"`, `"items"`, or `"static"`.
    #[error("unknown trade catalog kind: {0}")]
    UnknownTradeCatalogKind(String),
}

/// Wire protocol version spoken by this `avarum-core` release.
pub const WIRE_PROTOCOL_VERSION: u32 = 1;

/// Request header advertising the desktop client's semantic version.
pub const HEADER_CLIENT_VERSION: &str = "x-avarum-client-version";

/// Request/response header advertising the wire protocol version.
pub const HEADER_PROTOCOL_VERSION: &str = "x-avarum-protocol-version";

/// Response header advertising the minimum compatible desktop client semver.
pub const HEADER_MIN_CLIENT_VERSION: &str = "x-avarum-min-client-version";

/// Response header advertising the latest available client semver for soft update notices.
pub const HEADER_LATEST_CLIENT_VERSION: &str = "x-avarum-latest-client-version";

const MAX_SEMVER_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedSemver<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<&'a str>,
    normalized: &'a str,
}

fn parse_semver_number(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return None;
    }
    raw.parse::<u64>().ok()
}

fn is_valid_semver_build(raw: &str) -> bool {
    !raw.is_empty()
        && raw.split('.').all(|ident| {
            !ident.is_empty()
                && ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn is_valid_semver_prerelease(raw: &str) -> bool {
    !raw.is_empty()
        && raw.split('.').all(|ident| {
            if ident.is_empty()
                || !ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return false;
            }
            let all_digits = ident.bytes().all(|b| b.is_ascii_digit());
            !(all_digits && ident.len() > 1 && ident.starts_with('0'))
        })
}

fn parse_semver(raw: &str) -> Option<ParsedSemver<'_>> {
    let trimmed = raw.trim_matches([' ', '\t']);
    let stripped = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if stripped.is_empty() || stripped.len() > MAX_SEMVER_LEN {
        return None;
    }
    let (without_build, build_opt) = match stripped.split_once('+') {
        Some((before, build)) => (before, Some(build)),
        None => (stripped, None),
    };
    if let Some(build) = build_opt
        && !is_valid_semver_build(build)
    {
        return None;
    }
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if is_valid_semver_prerelease(pre) => (c, Some(pre)),
        Some(_) => return None,
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_semver_number(parts.next()?)?;
    let minor = parse_semver_number(parts.next()?)?;
    let patch = parse_semver_number(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedSemver {
        major,
        minor,
        patch,
        prerelease,
        normalized: stripped,
    })
}

fn cmp_prerelease_ident(a: &str, b: &str) -> std::cmp::Ordering {
    let a_num = a.bytes().all(|ch| ch.is_ascii_digit());
    let b_num = b.bytes().all(|ch| ch.is_ascii_digit());
    match (a_num, b_num) {
        (true, true) => {
            let a_trimmed = a.trim_start_matches('0');
            let b_trimmed = b.trim_start_matches('0');
            a_trimmed
                .len()
                .cmp(&b_trimmed.len())
                .then_with(|| a_trimmed.cmp(b_trimmed))
        }
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => a.cmp(b),
    }
}

fn cmp_semver(a: &ParsedSemver<'_>, b: &ParsedSemver<'_>) -> std::cmp::Ordering {
    (a.major, a.minor, a.patch)
        .cmp(&(b.major, b.minor, b.patch))
        .then_with(|| match (a.prerelease, b.prerelease) {
            (None, None) => std::cmp::Ordering::Equal,
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(ap), Some(bp)) => {
                let mut a_parts = ap.split('.');
                let mut b_parts = bp.split('.');
                loop {
                    match (a_parts.next(), b_parts.next()) {
                        (Some(ai), Some(bi)) => {
                            let ord = cmp_prerelease_ident(ai, bi);
                            if ord != std::cmp::Ordering::Equal {
                                return ord;
                            }
                        }
                        (None, None) => return std::cmp::Ordering::Equal,
                        (None, Some(_)) => return std::cmp::Ordering::Less,
                        (Some(_), None) => return std::cmp::Ordering::Greater,
                    }
                }
            }
        })
}

/// Parses a `major.minor.patch` semver string (with optional leading `v`,
/// `-prerelease`, and `+build` metadata) into `(major, minor, patch, is_prerelease)`.
#[must_use]
pub fn parse_semver_core(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let parsed = parse_semver(raw)?;
    Some((
        parsed.major,
        parsed.minor,
        parsed.patch,
        parsed.prerelease.is_some(),
    ))
}

/// Validates and normalizes a semver string by trimming surrounding whitespace
/// and stripping an optional leading `v`.
#[must_use]
pub fn normalize_semver(raw: &str) -> Option<String> {
    parse_semver(raw).map(|p| p.normalized.to_owned())
}

/// Compares two valid semver strings according to semver 2.0.0 precedence.
///
/// Returns `None` if either string is not valid semver.
#[must_use]
pub fn compare_semver(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let pa = parse_semver(a)?;
    let pb = parse_semver(b)?;
    Some(cmp_semver(&pa, &pb))
}

/// Returns `true` when both `current` and `min_required` parse as valid semver
/// strings and `current` is strictly older than `min_required`.
///
/// Unparseable version strings return `false` so malformed headers never falsely
/// lock out a client.
#[must_use]
pub fn is_client_version_below_min(current: &str, min_required: &str) -> bool {
    let Some(cur) = parse_semver(current) else {
        return false;
    };
    let Some(min) = parse_semver(min_required) else {
        return false;
    };
    cmp_semver(&cur, &min).is_lt()
}

/// Health check payload returned by `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// Service status string (`"ok"` when healthy).
    pub status: String,
    /// Running application version (included only for authenticated health checks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Wire protocol version spoken by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// Minimum compatible desktop client semver advertised by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_client_version: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_and_realm_slugs_match_contract() {
        assert_eq!(Game::Poe1.as_str(), "poe1");
        assert_eq!(Game::Poe2.as_str(), "poe2");
        assert_eq!(Game::Poe1.label(), "PoE 1");
        assert_eq!(Realm::Pc.as_str(), "pc");
        assert_eq!("poe1".parse::<Game>().unwrap(), Game::Poe1);
        assert_eq!("poe2".parse::<Game>().unwrap(), Game::Poe2);
        assert!("poe3".parse::<Game>().is_err());
        assert_eq!("pc".parse::<Realm>().unwrap(), Realm::Pc);
        assert!("switch".parse::<Realm>().is_err());
    }

    #[test]
    fn source_endpoint_and_gem_enums_round_trip() {
        for s in [
            Source::Cx,
            Source::Ninja,
            Source::Repoe,
            Source::Poecdn,
            Source::Pob,
            Source::Trade,
        ] {
            assert_eq!(s.as_str().parse::<Source>().unwrap(), s);
        }
        for ep in [
            NinjaEndpoint::Exchange,
            NinjaEndpoint::Item,
            NinjaEndpoint::Currency,
        ] {
            assert_eq!(ep.as_str().parse::<NinjaEndpoint>().unwrap(), ep);
        }
        assert!(NinjaEndpoint::Exchange.icon_rank() < NinjaEndpoint::Currency.icon_rank());
        assert!(NinjaEndpoint::Currency.icon_rank() < NinjaEndpoint::Item.icon_rank());

        for c in [GemColour::Red, GemColour::Green, GemColour::Blue] {
            assert_eq!(c.as_str().parse::<GemColour>().unwrap(), c);
        }
        for k in [
            GemKind::Base,
            GemKind::Transfigured,
            GemKind::Trarthan,
            GemKind::Vaal,
        ] {
            assert_eq!(k.as_str().parse::<GemKind>().unwrap(), k);
        }
    }

    #[test]
    fn classify_league_mode_distinguishes_sc_hc_permanent_and_private() {
        assert_eq!(
            classify_league_mode("Covens", false),
            LeagueMode::SoftcoreChallenge
        );
        assert_eq!(
            classify_league_mode("Hardcore Covens", false),
            LeagueMode::HardcoreChallenge
        );
        assert_eq!(
            classify_league_mode("HC Settlers", false),
            LeagueMode::HardcoreChallenge
        );
        assert_eq!(
            classify_league_mode("Standard", false),
            LeagueMode::Permanent
        );
        assert_eq!(
            classify_league_mode("standard", false),
            LeagueMode::Permanent
        );
        assert_eq!(
            classify_league_mode("HARDCORE", false),
            LeagueMode::Permanent
        );
        assert_eq!(
            classify_league_mode("Hardcore", false),
            LeagueMode::Permanent
        );
        assert_eq!(
            classify_league_mode("SSF Covens", false),
            LeagueMode::OtherChallenge
        );
        assert_eq!(
            classify_league_mode("Ruthless Covens", false),
            LeagueMode::OtherChallenge
        );
        assert_eq!(
            classify_league_mode("Settlers (PL49330)", false),
            LeagueMode::Private
        );
        assert_eq!(classify_league_mode("Covens", true), LeagueMode::Private);
        assert!(LeagueMode::SoftcoreChallenge.is_comparable_challenge());
        assert!(LeagueMode::HardcoreChallenge.is_comparable_challenge());
        assert!(!LeagueMode::Permanent.is_comparable_challenge());
        assert!(!LeagueMode::OtherChallenge.is_comparable_challenge());
        assert!(!LeagueMode::Private.is_comparable_challenge());
    }

    #[test]
    fn private_league_suffix_detection() {
        assert!(is_private_league_name("Settlers of Conflux (PL49330)"));
        assert!(is_private_league_name("(PL1)"));
        assert!(!is_private_league_name("Standard"));
        assert!(!is_private_league_name("Settlers (PL)"));
        assert!(!is_private_league_name("Settlers (PL49330) extra"));
        assert!(!is_private_league_name("Settlers (PL49a)"));
    }

    #[test]
    fn item_key_distinguishes_corrupted_gem_states() {
        let clean = ItemKey::Gem {
            name: Arc::from("Enlighten Support"),
            level: 3,
            quality: 0,
            corrupted: false,
        };
        let corrupted = ItemKey::Gem {
            name: Arc::from("Enlighten Support"),
            level: 3,
            quality: 0,
            corrupted: true,
        };

        assert_ne!(clean, corrupted);
    }

    #[test]
    fn item_key_variants_round_trip_json() {
        let cases = [
            ItemKey::Metadata {
                path: Arc::from("Metadata/Items/Currency/CurrencyRerollRare"),
            },
            ItemKey::Gem {
                name: Arc::from("Enlighten Support"),
                level: 4,
                quality: 20,
                corrupted: true,
            },
            ItemKey::Unique {
                name: Arc::from("Shavronne's Wrappings"),
                base: Some(Arc::from("Occultist's Vestment")),
                variant: None,
                links: 6,
                corrupted: false,
            },
            ItemKey::Beast {
                name: Arc::from("Wild Brambleback"),
            },
            ItemKey::CraftingBase {
                base_type: Arc::from("Opal Ring"),
                item_level: 86,
                influence: Some(Arc::from("Shaper")),
            },
            ItemKey::CraftingBase {
                base_type: Arc::from("Stygian Vise"),
                item_level: 86,
                influence: None,
            },
            ItemKey::Destroyed,
        ];

        for item in cases {
            let encoded = serde_json::to_string(&item).unwrap();
            let decoded: ItemKey = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, item);
        }
    }

    #[test]
    fn semver_parsing_normalization_and_comparison_handle_edge_cases() {
        assert_eq!(parse_semver_core("0.1.0"), Some((0, 1, 0, false)));
        assert_eq!(parse_semver_core("v1.2.3+build.4"), Some((1, 2, 3, false)));
        assert_eq!(parse_semver_core("1.2.3+build-1"), Some((1, 2, 3, false)));
        assert_eq!(parse_semver_core("1.2.3+01"), Some((1, 2, 3, false)));
        assert_eq!(parse_semver_core("1.2.3-rc.1"), Some((1, 2, 3, true)));
        assert_eq!(parse_semver_core("1.2.3-0a"), Some((1, 2, 3, true)));
        assert_eq!(parse_semver_core("1.2"), None);
        assert_eq!(parse_semver_core("1.2.3.4"), None);
        assert_eq!(parse_semver_core("01.2.3"), None);
        assert_eq!(parse_semver_core("1.02.3"), None);
        assert_eq!(parse_semver_core("1.2.03"), None);
        assert_eq!(parse_semver_core("1.2.3-01"), None);
        assert_eq!(parse_semver_core("1.2.3-rc.01"), None);
        assert_eq!(parse_semver_core("99999999999999999999999.0.0"), None);
        assert_eq!(parse_semver_core("+1.2.3"), None);
        assert_eq!(parse_semver_core("not-a-version"), None);
        assert_eq!(parse_semver_core("1.2.3-"), None);
        assert_eq!(parse_semver_core("1.2.3+"), None);
        assert_eq!(parse_semver_core("1.2.3-rc..1"), None);
        assert_eq!(parse_semver_core("1.2.3+a+b"), None);
        assert_eq!(parse_semver_core("1.2.3\r\n"), None);
        assert_eq!(parse_semver_core("1.2.3\r\nX-Test: 1"), None);

        let exact_cap = format!("1.2.3+{}", "a".repeat(MAX_SEMVER_LEN - 6));
        assert_eq!(exact_cap.len(), MAX_SEMVER_LEN);
        assert_eq!(parse_semver_core(&exact_cap), Some((1, 2, 3, false)));
        let over_cap = format!("1.2.3+{}", "a".repeat(MAX_SEMVER_LEN - 5));
        assert_eq!(over_cap.len(), MAX_SEMVER_LEN + 1);
        assert_eq!(parse_semver_core(&over_cap), None);

        assert_eq!(normalize_semver(" v0.2.0 "), Some("0.2.0".to_owned()));
        assert_eq!(
            normalize_semver("0.2.0-rc.1+sha.abc"),
            Some("0.2.0-rc.1+sha.abc".to_owned())
        );
        assert_eq!(normalize_semver("bad"), None);

        assert!(is_client_version_below_min("0.1.0", "0.2.0"));
        assert!(is_client_version_below_min("0.1.9", "0.2.0"));
        assert!(is_client_version_below_min("0.2.0-rc.1", "0.2.0"));
        assert!(is_client_version_below_min("0.2.0-rc.1", "0.2.0-rc.2"));
        assert!(is_client_version_below_min("0.2.0-rc.2", "0.2.0-rc.10"));
        assert!(is_client_version_below_min("0.2.0-alpha", "0.2.0-beta"));
        assert!(is_client_version_below_min("0.2.0-alpha", "0.2.0-alpha.1"));
        assert!(is_client_version_below_min("0.2.0-1", "0.2.0-alpha"));
        assert!(!is_client_version_below_min("0.2.0-rc.1", "0.2.0-rc.1"));
        assert!(!is_client_version_below_min("0.2.0-alpha", "0.2.0-1"));
        assert!(!is_client_version_below_min("0.2.0-alpha.1", "0.2.0-alpha"));
        assert!(!is_client_version_below_min("0.2.0", "0.2.0"));
        assert!(!is_client_version_below_min("0.2.0+build.9", "0.2.0"));
        assert!(!is_client_version_below_min("0.2.0", "0.2.0-rc.1"));
        assert!(!is_client_version_below_min("0.3.0", "v0.2.0"));
        assert!(!is_client_version_below_min("0.1.0", "garbage"));
        assert!(!is_client_version_below_min("garbage", "0.2.0"));
    }

    #[test]
    fn health_response_decodes_with_or_without_version_negotiation_fields() {
        let minimal: HealthResponse = serde_json::from_str(r#"{"status":"ok"}"#).unwrap();
        assert_eq!(minimal.status, "ok");
        assert_eq!(minimal.version, None);
        assert_eq!(minimal.protocol_version, None);
        assert_eq!(minimal.min_client_version, None);

        let full = HealthResponse {
            status: "ok".to_owned(),
            version: Some("0.61.0".to_owned()),
            protocol_version: Some(WIRE_PROTOCOL_VERSION),
            min_client_version: Some("0.2.0".to_owned()),
        };
        let encoded = serde_json::to_string(&full).unwrap();
        let decoded: HealthResponse = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, full);
    }

    #[test]
    fn unknown_venue_deserializes_to_unknown_variant() {
        let decoded: Venue = serde_json::from_str(r#""future_league_bench""#).unwrap();
        assert_eq!(decoded, Venue::Unknown);
    }
}

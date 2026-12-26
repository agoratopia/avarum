//! Client-side `poeprices.info` instant machine-learning price estimate helper
//! for identified Path of Exile 1 rare items.
//!
//! Runs strictly inside `avarum-desktop` (never on the Avarum backend),
//! queries `https://www.poeprices.info/api?l=<LEAGUE>&i=<BASE64_ITEM_TEXT>`
//! with a short timeout, and falls back silently on any network, rate-limit,
//! API, or decoding failure so live GGG Trade comps remain primary and never
//! block or fail.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use avarum_core::Game;
use avarum_core::item_parser::{ItemFlag, ItemRarity, ParsedItem};
use avarum_core::price_check::PriceIndexLookup;
use avarum_core::trade_query::normalize_trade_price_to_base_indexed;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, RETRY_AFTER};
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use url::Url;

/// Default `poeprices.info` prediction API endpoint.
pub const DEFAULT_POEPRICES_API_URL: &str = "https://www.poeprices.info/api";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const DEFAULT_RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(30);
const MAX_RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(300);
const CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_CACHE_ENTRIES: usize = 128;

/// Errors surfaced by [`PoePricesClient::fetch_estimate`] and
/// [`parse_poeprices_response`]; production callers use
/// [`PoePricesClient::estimate`] for silent `None` fallback.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PoePricesError {
    /// Endpoint URL could not be parsed.
    #[error("poeprices.info endpoint URL is invalid: {0}")]
    InvalidEndpoint(String),
    /// Item is not an identified Path of Exile 1 rare eligible for estimation.
    #[error("Item is not eligible for poeprices.info estimation.")]
    Ineligible,
    /// Active league name was empty or whitespace.
    #[error("League name is required for poeprices.info estimation.")]
    EmptyLeague,
    /// `poeprices.info` returned HTTP 429 rate-limit status.
    #[error("poeprices.info rate limit reached.")]
    RateLimited,
    /// `poeprices.info` returned another non-success HTTP status.
    #[error("poeprices.info returned HTTP {0}.")]
    HttpStatus(u16),
    /// Network, TLS, or timeout transport error.
    #[error("Could not reach poeprices.info: {0}")]
    Transport(String),
    /// Response body was not valid JSON.
    #[error("poeprices.info returned malformed JSON: {0}")]
    Decode(String),
    /// `poeprices.info` returned a non-zero API `error` code.
    #[error("poeprices.info error {code}: {message}")]
    ApiError {
        /// Non-zero error code from the payload.
        code: i64,
        /// Optional error description from `error_msg`.
        message: String,
    },
    /// Response lacked valid positive `min`/`max` bounds or a currency name.
    #[error("poeprices.info returned an incomplete estimate: {0}")]
    InvalidPayload(String),
}

impl PoePricesError {
    /// Returns a plain, actionable human-readable sentence suitable for UI
    /// surfaces without exposing transport, JSON, or API internals.
    #[allow(dead_code)]
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::InvalidEndpoint(_) => "The poeprices.info address is invalid.".to_owned(),
            Self::Ineligible => "Item is not eligible for poeprices.info estimation.".to_owned(),
            Self::EmptyLeague => {
                "Select an active league to estimate prices on poeprices.info.".to_owned()
            }
            Self::RateLimited => "poeprices.info rate limit reached. Try again shortly.".to_owned(),
            Self::HttpStatus(500..=599) => {
                "poeprices.info is temporarily unavailable. Try again shortly.".to_owned()
            }
            Self::HttpStatus(_) => "poeprices.info returned an error.".to_owned(),
            Self::Transport(_) => {
                "Could not reach poeprices.info. Check your internet connection.".to_owned()
            }
            Self::Decode(_) => "poeprices.info returned an unexpected response.".to_owned(),
            Self::ApiError { .. } => "poeprices.info could not estimate this item.".to_owned(),
            Self::InvalidPayload(_) => {
                "poeprices.info returned an incomplete estimate for this item.".to_owned()
            }
        }
    }
}

/// One modifier contribution entry from `poeprices.info`'s `pred_explanation`.
#[derive(Debug, Clone, PartialEq)]
pub struct PoePricesModContribution {
    /// Modifier text scored by the ML model.
    pub mod_text: String,
    /// Signed contribution weight (positive raises value, negative lowers it).
    pub weight: f64,
}

/// Parsed and base-currency-normalized instant ML price estimate from
/// `poeprices.info`.
#[derive(Debug, Clone, PartialEq)]
pub struct PoePricesEstimate {
    /// Lower bound in the original currency reported by `poeprices.info`.
    pub min_raw: f64,
    /// Upper bound in the original currency reported by `poeprices.info`.
    pub max_raw: f64,
    /// Canonical lowercase currency slug (e.g. `"chaos"`, `"divine"`).
    pub currency: String,
    /// Lower bound normalized to PoE 1 base currency (Chaos Orbs), when convertible.
    pub min_base: Option<f64>,
    /// Upper bound normalized to PoE 1 base currency (Chaos Orbs), when convertible.
    pub max_base: Option<f64>,
    /// Model confidence score (`0.0..=100.0`), when reported.
    pub confidence_pct: Option<f64>,
    /// Non-empty warning returned by `poeprices.info`, if any.
    pub warning_msg: Option<String>,
    /// Top modifier weight explanations parsed from `pred_explanation`.
    pub explanations: Vec<PoePricesModContribution>,
}

impl PoePricesEstimate {
    /// Returns `confidence_pct` rounded to a whole percentage (`0..=100`).
    pub fn rounded_confidence(&self) -> Option<u8> {
        let pct = self.confidence_pct?.clamp(0.0, 100.0).round();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(pct as u8)
    }

    /// Re-applies base-currency normalization using `price_index` when rates
    /// become available after the estimate was fetched.
    pub fn with_price_index(&self, price_index: Option<&PriceIndexLookup>) -> Self {
        let mut updated = self.clone();
        let (min_base, max_base) =
            normalize_estimate_bounds(self.min_raw, self.max_raw, &self.currency, price_index);
        updated.min_base = min_base;
        updated.max_base = max_base;
        updated
    }
}

/// Returns `true` when `item` is an identified Path of Exile 1 Rare item
/// eligible for an instant `poeprices.info` estimate.
///
/// Strictly excludes PoE 2 items, non-Rare rarities (currencies, commodities,
/// uniques, normal/magic items, gems, divination cards, quest items),
/// unidentified rares, maps/waystones/contracts/blueprints/logbooks/beasts/
/// tablets, stackable items, and items without raw clipboard text.
pub fn is_eligible_for_poeprices(game: Game, item: &ParsedItem) -> bool {
    if game != Game::Poe1 || item.game_hint == Some(Game::Poe2) {
        return false;
    }
    if item.rarity != ItemRarity::Rare || item.has_flag(ItemFlag::Unidentified) {
        return false;
    }
    if item.raw_text.trim().is_empty() {
        return false;
    }
    if item.is_commodity() || item.gem.is_some() || item.map.is_some() || item.stack_size.is_some()
    {
        return false;
    }
    !matches!(
        item.item_class.as_str(),
        "Maps"
            | "Waystones"
            | "Divination Cards"
            | "Skill Gems"
            | "Support Gems"
            | "Active Skill Gems"
            | "Contracts"
            | "Heist Contracts"
            | "Blueprints"
            | "Heist Blueprints"
            | "Heist Gear"
            | "Heist Brooches"
            | "Heist Cloak"
            | "Heist Cloaks"
            | "Heist Tool"
            | "Heist Tools"
            | "Trinkets"
            | "Expedition Logbooks"
            | "Captured Beasts"
            | "Precursor Tablets"
            | "Tablets"
            | "Tablet"
            | "Heist Targets"
            | "Itemised Corpses"
            | "Relics"
            | "Sanctified Relics"
            | "Sanctum Relics"
            | "Grafts"
    )
}

/// Strips private `Note:` stash lines and `Ctrl+Alt+C` advanced modifier
/// annotations (`{ ... }` header lines and inline `(min-max)` roll ranges)
/// while preserving modifier tags like `(implicit)`, `(fractured)`, `(crafted)`,
/// `(enchant)`, `(scourge)`, and `(augmented)` so clipboard payloads remain
/// compact, private, and compatible with `poeprices.info`.
pub fn sanitize_item_text_for_poeprices(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.replace("\r\n", "\n").lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("Note:") {
            continue;
        }
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            continue;
        }
        let cleaned = strip_inline_roll_ranges(raw_line);
        if cleaned.trim() == "--------" {
            if lines.is_empty() || lines.last().is_some_and(|l| l.trim() == "--------") {
                continue;
            }
            lines.push("--------".to_owned());
        } else {
            lines.push(cleaned);
        }
    }
    while lines.last().is_some_and(|l| l.trim() == "--------") {
        lines.pop();
    }
    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }
}

/// Removes inline `Ctrl+Alt+C` numeric roll range annotations such as `(90-99)`
/// or `(1.80-2.40)` while keeping non-numeric parenthetical tags intact.
fn strip_inline_roll_ranges(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('(') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inside = &after_open[..close];
        if is_numeric_roll_range(inside) {
            rest = &after_open[close + 1..];
        } else {
            out.push('(');
            out.push_str(inside);
            out.push(')');
            rest = &after_open[close + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn is_numeric_roll_range(inside: &str) -> bool {
    let trimmed = inside.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut has_digit = false;
    let mut has_dash = false;
    for (idx, ch) in trimmed.char_indices() {
        if ch.is_ascii_digit() {
            has_digit = true;
        } else if ch == '-' || ch == '–' || ch == '—' {
            if idx > 0 {
                has_dash = true;
            }
        } else if !matches!(ch, '.' | '+' | ' ') {
            return false;
        }
    }
    has_digit && has_dash
}

/// Canonicalizes a `poeprices.info` currency label into a GGG/trade currency
/// slug (`"chaos"`, `"divine"`, `"exalted"`, `"mirror"`, etc.).
pub fn canonical_poeprices_currency(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "c" | "chaos" | "chaos orb" | "chaos orbs" => "chaos",
        "div" | "divine" | "divine orb" | "divine orbs" => "divine",
        "ex" | "exa" | "exalt" | "exalted" | "exalted orb" | "exalted orbs" => "exalted",
        "mir" | "mirror" | "mirror of kalandra" => "mirror",
        "alch" | "alchemy" | "orb of alchemy" => "alch",
        "vaal" | "vaal orb" => "vaal",
        "regal" | "regal orb" => "regal",
        "fuse" | "fusing" | "orb of fusing" => "fuse",
        "annul" | "annulment" | "orb of annulment" => "annul",
        other => other,
    };
    Some(canonical.to_owned())
}

/// Builds the `poeprices.info` prediction URL with URL-safe league and
/// base64-encoded clipboard item text query parameters.
///
/// # Errors
/// Returns [`PoePricesError::EmptyLeague`] if `league` is blank or
/// [`PoePricesError::Ineligible`] if `item_text` is empty.
pub fn build_poeprices_url(
    api_url: &Url,
    league: &str,
    item_text: &str,
) -> Result<Url, PoePricesError> {
    let league_trimmed = league.trim();
    if league_trimmed.is_empty() {
        return Err(PoePricesError::EmptyLeague);
    }
    let sanitized = sanitize_item_text_for_poeprices(item_text);
    if sanitized.trim().is_empty() {
        return Err(PoePricesError::Ineligible);
    }
    let encoded_item = BASE64_STANDARD.encode(sanitized.as_bytes());
    let mut url = api_url.clone();
    url.query_pairs_mut()
        .clear()
        .append_pair("l", league_trimmed)
        .append_pair("i", &encoded_item);
    Ok(url)
}

#[derive(Debug, Deserialize)]
struct RawPoePricesResponse {
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    pred_confidence_score: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
    #[serde(default)]
    error_msg: Option<String>,
    #[serde(default)]
    warning_msg: Option<String>,
    #[serde(default)]
    pred_explanation: Option<Value>,
}

fn extract_confidence_score(raw: Option<&Value>) -> Option<f64> {
    let val = raw?;
    let parsed = match val {
        Value::Number(num) => num.as_f64(),
        Value::String(s) => {
            let trimmed = s.trim().trim_end_matches('%').trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    }?;
    parsed.is_finite().then(|| parsed.clamp(0.0, 100.0))
}

fn extract_error_code(raw: Option<&Value>) -> i64 {
    let Some(val) = raw else {
        return 0;
    };
    match val {
        Value::Null => 0,
        Value::Bool(b) => i64::from(*b),
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                i
            } else if let Some(u) = num.as_u64() {
                i64::try_from(u).unwrap_or(1)
            } else if let Some(f) = num.as_f64() {
                if f == 0.0 {
                    0
                } else {
                    #[allow(clippy::cast_possible_truncation)]
                    let code = f as i64;
                    if code == 0 { 1 } else { code }
                }
            } else {
                1
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("false") {
                0
            } else {
                trimmed.parse::<i64>().unwrap_or(1)
            }
        }
        Value::Array(_) | Value::Object(_) => 1,
    }
}

fn parse_explanations(raw: Option<&Value>) -> Vec<PoePricesModContribution> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in items {
        let Some(pair) = entry.as_array() else {
            continue;
        };
        if pair.len() < 2 {
            continue;
        }
        let Some(mod_text) = pair[0].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(weight) = pair[1].as_f64().filter(|w| w.is_finite()) else {
            continue;
        };
        out.push(PoePricesModContribution {
            mod_text: mod_text.to_owned(),
            weight,
        });
    }
    out
}

fn normalize_estimate_bounds(
    min_raw: f64,
    max_raw: f64,
    currency: &str,
    price_index: Option<&PriceIndexLookup>,
) -> (Option<f64>, Option<f64>) {
    let Some(unit_rate) =
        normalize_trade_price_to_base_indexed(1.0, currency, Game::Poe1, price_index)
            .filter(|r| r.is_finite() && *r > 0.0)
    else {
        return (None, None);
    };
    let lo = min_raw * unit_rate;
    let hi = max_raw * unit_rate;
    if lo.is_finite() && hi.is_finite() {
        (Some(lo), Some(hi))
    } else {
        (None, None)
    }
}

/// Parses a raw JSON body from `poeprices.info` and normalizes bounds into
/// PoE 1 base currency (Chaos Orbs) when rates are available in `price_index`.
///
/// # Errors
/// Returns [`PoePricesError`] when JSON decoding fails, `error != 0`, or
/// `min`/`max`/`currency` are missing or invalid.
pub fn parse_poeprices_response(
    body: &str,
    price_index: Option<&PriceIndexLookup>,
) -> Result<PoePricesEstimate, PoePricesError> {
    let raw: RawPoePricesResponse =
        serde_json::from_str(body).map_err(|e| PoePricesError::Decode(e.to_string()))?;

    let code = extract_error_code(raw.error.as_ref());
    if code != 0 {
        let message = raw
            .error_msg
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("prediction rejected")
            .to_owned();
        return Err(PoePricesError::ApiError { code, message });
    }

    let min_val = raw
        .min
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| PoePricesError::InvalidPayload("missing or invalid min".to_owned()))?;
    let max_val = raw
        .max
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| PoePricesError::InvalidPayload("missing or invalid max".to_owned()))?;
    let (min_raw, max_raw) = if min_val <= max_val {
        (min_val, max_val)
    } else {
        (max_val, min_val)
    };
    if max_raw <= 0.0 {
        return Err(PoePricesError::InvalidPayload(
            "estimate range must be positive".to_owned(),
        ));
    }

    let currency = raw
        .currency
        .as_deref()
        .and_then(canonical_poeprices_currency)
        .ok_or_else(|| PoePricesError::InvalidPayload("missing currency".to_owned()))?;

    let (min_base, max_base) = normalize_estimate_bounds(min_raw, max_raw, &currency, price_index);

    let confidence_pct = extract_confidence_score(raw.pred_confidence_score.as_ref());
    let warning_msg = raw
        .warning_msg
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let explanations = parse_explanations(raw.pred_explanation.as_ref());

    Ok(PoePricesEstimate {
        min_raw,
        max_raw,
        currency,
        min_base,
        max_base,
        confidence_pct,
        warning_msg,
        explanations,
    })
}

#[derive(Default)]
struct PoePricesClientState {
    rate_limited_until: Option<Instant>,
    cache: HashMap<(String, String), (Instant, PoePricesEstimate)>,
}

/// Client-side HTTP client for `poeprices.info` executed strictly from `avarum-desktop`.
#[derive(Clone)]
pub struct PoePricesClient {
    http: reqwest::Client,
    api_url: Url,
    state: Arc<Mutex<PoePricesClientState>>,
}

impl fmt::Debug for PoePricesClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoePricesClient")
            .field("api_url", &self.api_url.as_str())
            .finish_non_exhaustive()
    }
}

impl PartialEq for PoePricesClient {
    fn eq(&self, other: &Self) -> bool {
        self.api_url == other.api_url
    }
}

impl PoePricesClient {
    /// Creates a [`PoePricesClient`] targeting `https://www.poeprices.info/api`.
    ///
    /// # Errors
    /// Returns [`PoePricesError`] if the HTTP client fails to initialize.
    pub fn new() -> Result<Self, PoePricesError> {
        Self::with_api_url_and_timeout(DEFAULT_POEPRICES_API_URL, REQUEST_TIMEOUT)
    }

    /// Creates a [`PoePricesClient`] targeting a custom `api_url` (used in offline tests).
    ///
    /// # Errors
    /// Returns [`PoePricesError`] if `api_url` is invalid or client creation fails.
    #[cfg(test)]
    pub fn with_api_url(api_url: &str) -> Result<Self, PoePricesError> {
        Self::with_api_url_and_timeout(api_url, REQUEST_TIMEOUT)
    }

    /// Creates a [`PoePricesClient`] with a custom `api_url` and request `timeout`.
    ///
    /// # Errors
    /// Returns [`PoePricesError`] if `api_url` is invalid or client creation fails.
    pub fn with_api_url_and_timeout(
        api_url: &str,
        timeout: Duration,
    ) -> Result<Self, PoePricesError> {
        let parsed = Url::parse(api_url.trim())
            .map_err(|e| PoePricesError::InvalidEndpoint(e.to_string()))?;
        let user_agent = format!(
            "OAuth avarum/{} (contact: https://github.com/agoratopia/avarum)",
            env!("CARGO_PKG_VERSION")
        );
        let http = reqwest::Client::builder()
            .user_agent(user_agent)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT.min(timeout))
            .timeout(timeout)
            .build()
            .map_err(|e| PoePricesError::Transport(e.without_url().to_string()))?;
        Ok(Self {
            http,
            api_url: parsed,
            state: Arc::new(Mutex::new(PoePricesClientState::default())),
        })
    }

    /// Queries `poeprices.info` for `item` in `league`, returning structured
    /// errors for diagnostics and tests.
    ///
    /// # Errors
    /// Returns [`PoePricesError`] if the item is ineligible, `league` is empty,
    /// the client is cooling down after HTTP 429, the request fails/times out,
    /// the response exceeds [`MAX_RESPONSE_BYTES`], or the payload is invalid.
    pub async fn fetch_estimate(
        &self,
        game: Game,
        league: &str,
        item: &ParsedItem,
        price_index: Option<&PriceIndexLookup>,
    ) -> Result<PoePricesEstimate, PoePricesError> {
        if !is_eligible_for_poeprices(game, item) {
            return Err(PoePricesError::Ineligible);
        }
        let league_trimmed = league.trim();
        let cache_key = (league_trimmed.to_owned(), item.fingerprint.clone());
        let now = Instant::now();
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((cached_at, cached)) = state.cache.get(&cache_key) {
                if now.saturating_duration_since(*cached_at) < CACHE_TTL {
                    return Ok(cached.with_price_index(price_index));
                }
                state.cache.remove(&cache_key);
            }
            if state.rate_limited_until.is_some_and(|until| now < until) {
                return Err(PoePricesError::RateLimited);
            }
        }

        let url = build_poeprices_url(&self.api_url, league_trimmed, &item.raw_text)?;
        let mut resp = self
            .http
            .get(url)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| PoePricesError::Transport(e.without_url().to_string()))?;
        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let backoff = parse_retry_after(resp.headers().get(RETRY_AFTER));
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.rate_limited_until = Some(Instant::now() + backoff);
            return Err(PoePricesError::RateLimited);
        }
        if !status.is_success() {
            return Err(PoePricesError::HttpStatus(status.as_u16()));
        }
        if resp
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
        {
            return Err(PoePricesError::InvalidPayload(
                "response body exceeded size limit".to_owned(),
            ));
        }

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| PoePricesError::Transport(e.without_url().to_string()))?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(PoePricesError::InvalidPayload(
                    "response body exceeded size limit".to_owned(),
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(buf)
            .map_err(|e| PoePricesError::Decode(format!("invalid UTF-8 body: {e}")))?;
        let parsed = parse_poeprices_response(&body, price_index)?;

        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let inserted_at = Instant::now();
            state
                .cache
                .retain(|_, (ts, _)| inserted_at.saturating_duration_since(*ts) < CACHE_TTL);
            if state.cache.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest_key) = state
                    .cache
                    .iter()
                    .min_by_key(|(_, (ts, _))| *ts)
                    .map(|(k, _)| k.clone())
            {
                state.cache.remove(&oldest_key);
            }
            state.cache.insert(cache_key, (inserted_at, parsed.clone()));
        }

        Ok(parsed)
    }

    /// Queries `poeprices.info` with silent graceful fallback, returning `None`
    /// on timeout, HTTP/network failure, rate limit, non-zero API error, or
    /// malformed/incomplete response.
    pub async fn estimate(
        &self,
        game: Game,
        league: &str,
        item: &ParsedItem,
        price_index: Option<&PriceIndexLookup>,
    ) -> Option<PoePricesEstimate> {
        match self.fetch_estimate(game, league, item, price_index).await {
            Ok(est) => Some(est),
            Err(err) => {
                tracing::debug!(error = %err, league = %league, "poeprices.info estimate unavailable");
                None
            }
        }
    }
}

fn parse_retry_after(header: Option<&reqwest::header::HeaderValue>) -> Duration {
    header
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(DEFAULT_RATE_LIMIT_BACKOFF, |secs| {
            Duration::from_secs(secs.clamp(1, MAX_RATE_LIMIT_BACKOFF.as_secs()))
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use avarum_core::item_parser::parse_item_text;
    use avarum_core::price_check::{PriceIndexEntry, PriceIndexResponse};
    use axum::Router;
    use axum::extract::Query;
    use axum::http::{HeaderMap, StatusCode as AxumStatus};
    use axum::routing::get;

    use super::*;

    const SAMPLE_POE1_RARE_HELM: &str = "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Energy Shield: 312 (augmented)
--------
Item Level: 86
--------
+98 to maximum Life
+64 to maximum Energy Shield
+46% to Fire Resistance
+42% to Lightning Resistance
";

    const SAMPLE_POE1_RARE_JEWEL: &str = "\
Item Class: Jewels
Rarity: Rare
Blight Spark
Cobalt Jewel
--------
Item Level: 83
--------
7% increased maximum Life
+12% to Global Critical Strike Multiplier
";

    const SAMPLE_POE1_UNID_RARE: &str = "\
Item Class: Helmets
Rarity: Rare
Hubris Circlet
--------
Item Level: 86
--------
Unidentified
";

    const SAMPLE_POE1_RARE_MAP: &str = "\
Item Class: Maps
Rarity: Rare
Blighted Tomb
Cemetery Map
--------
Map Tier: 16
--------
Item Level: 83
--------
Monsters reflect 18% of Elemental Damage
";

    const SAMPLE_POE1_RARE_CONTRACT: &str = "\
Item Class: Contracts
Rarity: Rare
Silent Vault
Contract: Bunker
--------
Area Level: 83
--------
Item Level: 83
";

    const SAMPLE_POE1_RARE_BEAST: &str = "\
Item Class: Captured Beasts
Rarity: Rare
Wild Bristle Matron
--------
Monster Level: 83
";

    const SAMPLE_POE1_UNIQUE: &str = "\
Item Class: Belts
Rarity: Unique
Mageblood
Heavy Belt
--------
Item Level: 85
";

    const SAMPLE_POE1_MAGIC: &str = "\
Item Class: Helmets
Rarity: Magic
Resplendent Hubris Circlet of the Phoenix
--------
Item Level: 86
--------
+95 to maximum Life
+46% to Fire Resistance
";

    const SAMPLE_POE1_NORMAL: &str = "\
Item Class: Helmets
Rarity: Normal
Hubris Circlet
--------
Item Level: 86
";

    const SAMPLE_POE1_CURRENCY: &str = "\
Item Class: Stackable Currency
Rarity: Currency
Divine Orb
--------
Stack Size: 3/20
";

    const SAMPLE_POE1_DIV_CARD: &str = "\
Item Class: Divination Cards
Rarity: Divination Card
The Apothecary
--------
Stack Size: 1/5
--------
Mageblood
";

    const SAMPLE_POE1_GEM: &str = "\
Item Class: Skill Gems
Rarity: Gem
Enlighten Support
--------
Level: 4 (Max)
--------
Corrupted
";

    const SAMPLE_POE2_RARE: &str = "\
Item Class: Quarterstaves
Rarity: Rare
Storm Pillar
Gothic Quarterstaff
--------
Item Level: 82
--------
Adds 1 to 20 Lightning Damage (rune)
--------
164% increased Physical Damage
";

    fn sample_poe1_price_index() -> PriceIndexLookup {
        PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: Some(15.0),
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![PriceIndexEntry {
                lookup_key: "item:mirror of kalandra".to_owned(),
                display_name: "Mirror of Kalandra".to_owned(),
                base_type: None,
                variant: None,
                category: "Currency".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(120_000.0),
                divine_value: Some(800.0),
                exchange_buy: None,
                exchange_sell: None,
                listings: None,
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            }],
        })
    }

    #[test]
    fn eligibility_allows_only_poe1_identified_non_map_rares() {
        let helm = parse_item_text(SAMPLE_POE1_RARE_HELM).unwrap();
        let jewel = parse_item_text(SAMPLE_POE1_RARE_JEWEL).unwrap();
        assert!(is_eligible_for_poeprices(Game::Poe1, &helm));
        assert!(is_eligible_for_poeprices(Game::Poe1, &jewel));

        // PoE 2 always skipped - both by active game and by item game_hint.
        assert!(!is_eligible_for_poeprices(Game::Poe2, &helm));
        let poe2_rare = parse_item_text(SAMPLE_POE2_RARE).unwrap();
        assert!(!is_eligible_for_poeprices(Game::Poe2, &poe2_rare));
        assert!(!is_eligible_for_poeprices(Game::Poe1, &poe2_rare));

        // Unidentified, non-rares, maps, contracts, beasts, cards, gems, currencies all skipped.
        for raw in [
            SAMPLE_POE1_UNID_RARE,
            SAMPLE_POE1_RARE_MAP,
            SAMPLE_POE1_RARE_CONTRACT,
            SAMPLE_POE1_RARE_BEAST,
            SAMPLE_POE1_UNIQUE,
            SAMPLE_POE1_MAGIC,
            SAMPLE_POE1_NORMAL,
            SAMPLE_POE1_CURRENCY,
            SAMPLE_POE1_DIV_CARD,
            SAMPLE_POE1_GEM,
        ] {
            let parsed = parse_item_text(raw).unwrap();
            assert!(
                !is_eligible_for_poeprices(Game::Poe1, &parsed),
                "expected item to be ineligible: {raw}"
            );
        }

        // Empty raw_text is ineligible.
        let mut empty_raw = helm.clone();
        empty_raw.raw_text = "   ".to_owned();
        assert!(!is_eligible_for_poeprices(Game::Poe1, &empty_raw));

        // Non-gear PoE 1 Rare classes (Heist gear/contracts/blueprints, trinkets, relics, grafts) are skipped.
        for item_class in [
            "Heist Contracts",
            "Heist Blueprints",
            "Heist Gear",
            "Heist Brooches",
            "Heist Cloak",
            "Heist Cloaks",
            "Heist Tool",
            "Heist Tools",
            "Trinkets",
            "Sanctified Relics",
            "Sanctum Relics",
            "Grafts",
        ] {
            let mut non_gear = helm.clone();
            non_gear.item_class = item_class.to_owned();
            assert!(
                !is_eligible_for_poeprices(Game::Poe1, &non_gear),
                "expected item class {item_class} to be ineligible"
            );
        }
    }

    #[test]
    fn sanitize_strips_note_lines_and_advanced_ctrl_alt_c_annotations() {
        let advanced = "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Energy Shield: 312 (augmented)
--------
Item Level: 86
--------
{ Implicit Modifier }
10% increased Effect of Non-Curse Auras from your Skills (implicit)
--------
{ Prefix Modifier \"Resplendent\" (Tier: 1) }
+98(90-99) to maximum Life
{ Suffix Modifier \"of the Walrus\" (Tier: 2) }
+39(36-41)% to Cold Resistance (crafted)
--------
Note: ~price 5 divine secret-stash-note
";
        let base = Url::parse(DEFAULT_POEPRICES_API_URL).unwrap();
        let url = build_poeprices_url(&base, "Settlers", advanced).expect("url builds");
        let pairs: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let decoded = String::from_utf8(BASE64_STANDARD.decode(&pairs["i"]).unwrap()).unwrap();

        assert!(!decoded.contains("Note:"));
        assert!(!decoded.contains("secret-stash-note"));
        assert!(!decoded.contains("{ Prefix Modifier"));
        assert!(!decoded.contains("(90-99)"));
        assert!(!decoded.contains("(36-41)"));
        assert!(decoded.contains("Energy Shield: 312 (augmented)"));
        assert!(
            decoded.contains("10% increased Effect of Non-Curse Auras from your Skills (implicit)")
        );
        assert!(decoded.contains("+98 to maximum Life"));
        assert!(decoded.contains("+39% to Cold Resistance (crafted)"));
    }

    #[test]
    fn build_url_encodes_league_and_standard_base64_item_text() {
        let base = Url::parse(DEFAULT_POEPRICES_API_URL).unwrap();
        let url = build_poeprices_url(&base, "  Hardcore Settlers  ", SAMPLE_POE1_RARE_HELM)
            .expect("url builds");

        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("www.poeprices.info"));
        assert_eq!(url.path(), "/api");

        let pairs: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs.get("l").map(String::as_str),
            Some("Hardcore Settlers")
        );
        let b64 = pairs.get("i").expect("i param present");
        let decoded = BASE64_STANDARD.decode(b64).expect("valid standard base64");
        assert_eq!(String::from_utf8(decoded).unwrap(), SAMPLE_POE1_RARE_HELM);

        assert_eq!(
            build_poeprices_url(&base, "   ", SAMPLE_POE1_RARE_HELM),
            Err(PoePricesError::EmptyLeague)
        );
        assert_eq!(
            build_poeprices_url(&base, "Settlers", "  "),
            Err(PoePricesError::Ineligible)
        );
    }

    #[test]
    fn parses_chaos_and_divine_responses_and_normalizes_to_base_units() {
        let idx = sample_poe1_price_index();

        let chaos_json = r#"{
            "min": 45.2,
            "max": 68.5,
            "currency": "chaos",
            "pred_confidence_score": 82.6,
            "pred_explanation": [
                ["+98 to maximum Life", 0.42],
                ["+46% to Fire Resistance", 0.21],
                ["ignored_malformed"]
            ],
            "error": 0,
            "error_msg": "",
            "warning_msg": "Low sample size"
        }"#;
        let est = parse_poeprices_response(chaos_json, Some(&idx)).unwrap();
        assert!((est.min_raw - 45.2).abs() < 1e-6);
        assert!((est.max_raw - 68.5).abs() < 1e-6);
        assert_eq!(est.currency, "chaos");
        assert!((est.min_base.unwrap() - 45.2).abs() < 1e-6);
        assert!((est.max_base.unwrap() - 68.5).abs() < 1e-6);
        assert_eq!(est.rounded_confidence(), Some(83));
        assert_eq!(est.warning_msg.as_deref(), Some("Low sample size"));
        assert_eq!(est.explanations.len(), 2);
        assert_eq!(est.explanations[0].mod_text, "+98 to maximum Life");

        // Divine estimate normalizes with PriceIndexLookup and preserves raw currency when offline.
        let div_json = r#"{
            "min": 1.5,
            "max": 2.4,
            "currency": "div",
            "pred_confidence_score": 74.2,
            "error": 0
        }"#;
        let est_div = parse_poeprices_response(div_json, Some(&idx)).unwrap();
        assert_eq!(est_div.currency, "divine");
        assert!((est_div.min_raw - 1.5).abs() < 1e-6);
        assert!((est_div.max_raw - 2.4).abs() < 1e-6);
        assert!((est_div.min_base.unwrap() - 225.0).abs() < 1e-6);
        assert!((est_div.max_base.unwrap() - 360.0).abs() < 1e-6);

        let est_div_offline = parse_poeprices_response(div_json, None).unwrap();
        assert_eq!(est_div_offline.currency, "divine");
        assert!(est_div_offline.min_base.is_none());
        assert!(est_div_offline.max_base.is_none());
        let hydrated = est_div_offline.with_price_index(Some(&idx));
        assert!((hydrated.min_base.unwrap() - 225.0).abs() < 1e-6);
        assert!((hydrated.max_base.unwrap() - 360.0).abs() < 1e-6);

        // Swapped min/max and zero lower bound are handled cleanly.
        let swapped_json = r#"{"min": 30.0, "max": 0.0, "currency": "Chaos Orb", "error": 0}"#;
        let swapped = parse_poeprices_response(swapped_json, Some(&idx)).unwrap();
        assert!((swapped.min_raw - 0.0).abs() < 1e-6);
        assert!((swapped.max_raw - 30.0).abs() < 1e-6);
        assert!((swapped.min_base.unwrap() - 0.0).abs() < 1e-6);
        assert!((swapped.max_base.unwrap() - 30.0).abs() < 1e-6);
    }

    #[test]
    fn rejects_api_errors_malformed_json_and_incomplete_payloads() {
        let err_json = r#"{"error": 2, "error_msg": "Unknown league", "min": 10, "max": 20, "currency": "chaos"}"#;
        assert_eq!(
            parse_poeprices_response(err_json, None),
            Err(PoePricesError::ApiError {
                code: 2,
                message: "Unknown league".to_owned(),
            })
        );

        // Boolean, float, and non-zero string `error` values are all rejected as API errors.
        for truthy_err in [
            r#"{"error": true, "error_msg": "failed", "min": 10, "max": 20, "currency": "chaos"}"#,
            r#"{"error": 1.0, "error_msg": "float code", "min": 10, "max": 20, "currency": "chaos"}"#,
            r#"{"error": "rate_limited", "min": 10, "max": 20, "currency": "chaos"}"#,
        ] {
            assert!(
                matches!(
                    parse_poeprices_response(truthy_err, None),
                    Err(PoePricesError::ApiError { .. })
                ),
                "expected ApiError for {truthy_err}"
            );
        }

        // Overflowing multiplication into infinity yields None base bounds instead of inf.
        let overflow_est = parse_poeprices_response(
            r#"{"min": 1e308, "max": 1e308, "currency": "divine", "error": 0}"#,
            Some(&sample_poe1_price_index()),
        )
        .unwrap();
        assert!(overflow_est.min_base.is_none());
        assert!(overflow_est.max_base.is_none());

        assert!(matches!(
            parse_poeprices_response("not json at all", None),
            Err(PoePricesError::Decode(_))
        ));

        for bad in [
            r#"{"error": 0, "currency": "chaos"}"#,
            r#"{"error": 0, "min": 0, "max": 0, "currency": "chaos"}"#,
            r#"{"error": 0, "min": -5, "max": 10, "currency": "chaos"}"#,
            r#"{"error": 0, "min": 10, "max": 20, "currency": ""}"#,
            r#"{"error": 0, "min": 10, "max": 20}"#,
        ] {
            assert!(
                matches!(
                    parse_poeprices_response(bad, None),
                    Err(PoePricesError::InvalidPayload(_))
                ),
                "expected InvalidPayload for {bad}"
            );
        }
    }

    async fn spawn_mock_poeprices_server() -> (
        std::net::SocketAddr,
        Arc<Mutex<Option<String>>>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let seen_ua: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let seen_ua_clone = Arc::clone(&seen_ua);
        let ok_hits = Arc::new(AtomicUsize::new(0));
        let ok_hits_clone = Arc::clone(&ok_hits);
        let rl_hits = Arc::new(AtomicUsize::new(0));
        let rl_hits_clone = Arc::clone(&rl_hits);

        let app = Router::new()
            .route(
                "/ok",
                get(
                    move |headers: HeaderMap, Query(params): Query<HashMap<String, String>>| {
                        let ua_slot = Arc::clone(&seen_ua_clone);
                        let hits = Arc::clone(&ok_hits_clone);
                        async move {
                            hits.fetch_add(1, Ordering::Relaxed);
                            if let Some(ua) =
                                headers.get("user-agent").and_then(|v| v.to_str().ok())
                            {
                                *ua_slot.lock().unwrap() = Some(ua.to_owned());
                            }
                            let league = params.get("l").cloned().unwrap_or_default();
                            let decoded = params
                                .get("i")
                                .and_then(|v| BASE64_STANDARD.decode(v).ok())
                                .and_then(|bytes| String::from_utf8(bytes).ok())
                                .unwrap_or_default();
                            if league == "Settlers" && decoded.contains("Bramble Crown") {
                                (
                                    AxumStatus::OK,
                                    r#"{"min":1.2,"max":1.8,"currency":"divine","pred_confidence_score":86.4,"error":0}"#,
                                )
                            } else {
                                (
                                    AxumStatus::OK,
                                    r#"{"error":1,"error_msg":"unexpected request"}"#,
                                )
                            }
                        }
                    },
                ),
            )
            .route(
                "/rate-limit",
                get(move || {
                    let hits = Arc::clone(&rl_hits_clone);
                    async move {
                        hits.fetch_add(1, Ordering::Relaxed);
                        (AxumStatus::TOO_MANY_REQUESTS, [("retry-after", "60")], "slow down")
                    }
                }),
            )
            .route(
                "/huge",
                get(|| async {
                    let body = "x".repeat(MAX_RESPONSE_BYTES + 1024);
                    (AxumStatus::OK, body)
                }),
            )
            .route(
                "/server-err",
                get(|| async { (AxumStatus::INTERNAL_SERVER_ERROR, "oops") }),
            )
            .route(
                "/bad-json",
                get(|| async { (AxumStatus::OK, "<html>maintenance</html>") }),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    (
                        AxumStatus::OK,
                        r#"{"min":10,"max":20,"currency":"chaos","error":0}"#,
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, seen_ua, ok_hits, rl_hits, handle)
    }

    #[tokio::test]
    async fn local_mock_http_roundtrip_caches_normalizes_and_sets_user_agent() {
        let (addr, seen_ua, ok_hits, _rl_hits, server) = spawn_mock_poeprices_server().await;
        let item = parse_item_text(SAMPLE_POE1_RARE_HELM).unwrap();
        let idx = sample_poe1_price_index();

        let ok_client = PoePricesClient::with_api_url(&format!("http://{addr}/ok")).unwrap();
        let est = ok_client
            .estimate(Game::Poe1, "Settlers", &item, Some(&idx))
            .await
            .expect("estimate succeeds");
        assert_eq!(est.currency, "divine");
        assert!((est.min_base.unwrap() - 180.0).abs() < 1e-6);
        assert!((est.max_base.unwrap() - 270.0).abs() < 1e-6);
        assert_eq!(est.rounded_confidence(), Some(86));
        let ua = seen_ua.lock().unwrap().clone().unwrap_or_default();
        assert!(ua.starts_with("OAuth avarum/"));

        // Second lookup for the same (league, fingerprint) hits the in-memory cache.
        let cached = ok_client
            .estimate(Game::Poe1, "Settlers", &item, Some(&idx))
            .await
            .expect("cached estimate succeeds");
        assert_eq!(cached, est);
        assert_eq!(ok_hits.load(Ordering::Relaxed), 1);

        server.abort();
    }

    #[tokio::test]
    async fn local_mock_http_errors_backoff_oversized_and_timeouts_fall_back_silently() {
        let (addr, _seen_ua, _ok_hits, rl_hits, server) = spawn_mock_poeprices_server().await;
        let item = parse_item_text(SAMPLE_POE1_RARE_HELM).unwrap();
        let idx = sample_poe1_price_index();

        let rl_client =
            PoePricesClient::with_api_url(&format!("http://{addr}/rate-limit")).unwrap();
        assert_eq!(
            rl_client
                .fetch_estimate(Game::Poe1, "Settlers", &item, Some(&idx))
                .await,
            Err(PoePricesError::RateLimited)
        );
        // Cooldown prevents hammering upstream on subsequent checks.
        assert!(
            rl_client
                .estimate(Game::Poe1, "Settlers", &item, Some(&idx))
                .await
                .is_none()
        );
        assert_eq!(rl_hits.load(Ordering::Relaxed), 1);

        let huge_client = PoePricesClient::with_api_url(&format!("http://{addr}/huge")).unwrap();
        assert!(matches!(
            huge_client
                .fetch_estimate(Game::Poe1, "Settlers", &item, Some(&idx))
                .await,
            Err(PoePricesError::InvalidPayload(_))
        ));

        let err_client =
            PoePricesClient::with_api_url(&format!("http://{addr}/server-err")).unwrap();
        assert!(
            err_client
                .estimate(Game::Poe1, "Settlers", &item, Some(&idx))
                .await
                .is_none()
        );

        let bad_client = PoePricesClient::with_api_url(&format!("http://{addr}/bad-json")).unwrap();
        assert!(
            bad_client
                .estimate(Game::Poe1, "Settlers", &item, Some(&idx))
                .await
                .is_none()
        );

        let slow_client = PoePricesClient::with_api_url_and_timeout(
            &format!("http://{addr}/slow"),
            Duration::from_millis(60),
        )
        .unwrap();
        assert!(
            slow_client
                .estimate(Game::Poe1, "Settlers", &item, Some(&idx))
                .await
                .is_none()
        );

        let ok_client = PoePricesClient::with_api_url(&format!("http://{addr}/ok")).unwrap();
        assert!(
            ok_client
                .estimate(Game::Poe2, "Dawn of the Hunt", &item, Some(&idx))
                .await
                .is_none()
        );

        server.abort();
    }

    #[test]
    fn poeprices_error_user_message_hides_transport_and_json_details() {
        let transport = PoePricesError::Transport("dns error: failed to lookup address".to_owned());
        let t_msg = transport.user_message();
        assert!(!t_msg.contains("dns error"));
        assert!(t_msg.contains("poeprices.info"));

        let decode =
            PoePricesError::Decode("EOF while parsing a value at line 1 column 0".to_owned());
        let d_msg = decode.user_message();
        assert!(!d_msg.contains("EOF"));

        let api = PoePricesError::ApiError {
            code: 3,
            message: "internal traceback".to_owned(),
        };
        assert!(!api.user_message().contains("traceback"));
    }

    #[test]
    fn decodes_string_or_empty_confidence_and_clears_stale_base_bounds_when_index_missing() {
        let with_str_conf = parse_poeprices_response(
            r#"{"min":1.5,"max":2.5,"currency":"divine","pred_confidence_score":"82.4","error":0}"#,
            None,
        )
        .expect("string confidence must decode");
        assert_eq!(with_str_conf.confidence_pct, Some(82.4));

        let with_empty_conf = parse_poeprices_response(
            r#"{"min":1.5,"max":2.5,"currency":"divine","pred_confidence_score":"","error":0}"#,
            None,
        )
        .expect("empty string confidence must decode as None");
        assert_eq!(with_empty_conf.confidence_pct, None);

        let idx = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: Vec::new(),
        });
        let priced = with_str_conf.with_price_index(Some(&idx));
        assert_eq!(priced.min_base, Some(225.0));
        assert_eq!(priced.max_base, Some(375.0));

        let cleared = priced.with_price_index(None);
        assert_eq!(cleared.min_base, None);
        assert_eq!(cleared.max_base, None);
    }

    #[tokio::test]
    async fn poeprices_client_does_not_follow_redirects() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let target_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&target_hits);

        let app = Router::new()
            .route(
                "/api",
                get(|| async {
                    (
                        AxumStatus::FOUND,
                        [(reqwest::header::LOCATION, "/redirect-target")],
                    )
                }),
            )
            .route(
                "/redirect-target",
                get(move || {
                    let hits = Arc::clone(&hits_clone);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        r#"{"min":1.0,"max":2.0,"currency":"chaos","pred_confidence_score":90.0,"error":0}"#
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}/api", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client =
            PoePricesClient::with_api_url_and_timeout(&api_url, Duration::from_secs(3)).unwrap();
        let item = parse_item_text(SAMPLE_POE1_RARE_HELM).unwrap();
        let err = client
            .fetch_estimate(Game::Poe1, "Settlers", &item, None)
            .await
            .unwrap_err();
        assert!(matches!(err, PoePricesError::HttpStatus(302)));
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);

        server.abort();
    }
}

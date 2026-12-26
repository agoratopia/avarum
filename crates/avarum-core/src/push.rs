//! Pure mobile push notification types, `ntfy` validation/formatting, and API DTOs.
//!
//! Keeps `avarum-core` completely I/O-free while providing a single source of truth shared
//! by both `avarum-desktop` (local desktop push sink) and the Avarum API server (24/7
//! server-side market push).

use std::collections::hash_map::RandomState;
use std::fmt::{self, Write as _};
use std::hash::BuildHasher;
use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Game;

/// Default hosted `ntfy` server base URL.
pub const DEFAULT_NTFY_BASE_URL: &str = "https://ntfy.sh";

/// Maximum accepted `ntfy` base URL length in bytes.
pub const MAX_NTFY_BASE_URL_LEN: usize = 512;

/// Maximum accepted `ntfy` topic length in bytes.
pub const MAX_NTFY_TOPIC_LEN: usize = 64;

/// Maximum accepted `ntfy` bearer token length in bytes.
pub const MAX_NTFY_TOKEN_LEN: usize = 512;

/// Maximum UTF-8 byte length kept for `ntfy` notification titles.
pub const MAX_NTFY_TITLE_LEN: usize = 160;

/// Maximum UTF-8 byte length kept for `ntfy` notification bodies.
pub const MAX_NTFY_BODY_LEN: usize = 1_000;

/// Maximum tags attached to a single `ntfy` notification.
pub const MAX_NTFY_TAGS: usize = 8;

/// Supported outbound mobile push providers.
///
/// Additional providers (such as Discord webhooks or future native mobile
/// APNs/FCM) extend this enum without changing alert evaluators or routing policy.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PushProviderKind {
    /// `ntfy` HTTP push (`https://ntfy.sh` or self-hosted `ntfy`).
    #[default]
    Ntfy,
    /// Forward-compatibility fallback for push providers added by newer servers.
    #[serde(other)]
    Unknown,
}

impl PushProviderKind {
    /// Canonical database and wire slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Unknown => "unknown",
        }
    }

    /// Short UI display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Unknown => "Unknown",
        }
    }
}

impl fmt::Display for PushProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PushProviderKind {
    type Err = NtfyValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ntfy" => Ok(Self::Ntfy),
            _ => Err(NtfyValidationError::UnsupportedProvider),
        }
    }
}

/// Ordered severity tier for mobile push filtering and priority mapping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushSeverity {
    /// Routine informational notice.
    Info = 0,
    /// Actionable profit, watchlist trigger, or qualifying market dislocation.
    #[default]
    Opportunity = 1,
    /// Caution, order drift/undercut, or degraded state.
    Warning = 2,
    /// High-conviction extreme market move or urgent system failure.
    Critical = 3,
    /// Forward-compatibility fallback for severity tiers added by newer servers.
    ///
    /// Ordered below [`Self::Info`] via [`Ord`] so an unrecognized `min_severity`
    /// fails open rather than silently suppressing [`Self::Critical`] alerts.
    #[serde(other)]
    Unknown = 4,
}

impl PushSeverity {
    /// Ordering rank placing [`Self::Unknown`] below [`Self::Info`] so unrecognized
    /// `min_severity` thresholds fail open rather than suppressing [`Self::Critical`] alerts.
    const fn ord_rank(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Info => 1,
            Self::Opportunity => 2,
            Self::Warning => 3,
            Self::Critical => 4,
        }
    }
}

impl Ord for PushSeverity {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.ord_rank().cmp(&other.ord_rank())
    }
}

impl PartialOrd for PushSeverity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PushSeverity {
    /// All selectable minimum-severity thresholds exposed in push configuration UIs.
    pub const THRESHOLDS: [Self; 3] = [Self::Opportunity, Self::Warning, Self::Critical];

    /// Canonical wire and database slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Opportunity => "opportunity",
            Self::Warning => "warning",
            Self::Critical => "critical",
            Self::Unknown => "unknown",
        }
    }

    /// Concise UI display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Opportunity => "Opportunity+",
            Self::Warning => "Warning+",
            Self::Critical => "Critical only",
            Self::Unknown => "Unknown",
        }
    }

    /// Default `ntfy` delivery priority corresponding to this severity tier.
    pub const fn default_priority(self) -> PushPriority {
        match self {
            Self::Info => PushPriority::Low,
            Self::Opportunity | Self::Unknown => PushPriority::Default,
            Self::Warning => PushPriority::High,
            Self::Critical => PushPriority::Urgent,
        }
    }
}

impl fmt::Display for PushSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PushSeverity {
    type Err = NtfyValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "info" => Ok(Self::Info),
            "opportunity" => Ok(Self::Opportunity),
            "warning" => Ok(Self::Warning),
            "critical" => Ok(Self::Critical),
            _ => Err(NtfyValidationError::InvalidSeverity),
        }
    }
}

/// `ntfy` notification priority level (`1` = min .. `5` = urgent).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[repr(u8)]
pub enum PushPriority {
    /// Lowest priority (no sound/vibration, under fold).
    Min = 1,
    /// Low priority (no sound/vibration).
    Low = 2,
    /// Standard notification priority.
    #[default]
    Default = 3,
    /// High priority (prominent banner and sound).
    High = 4,
    /// Urgent priority (maximum alert prominence).
    Urgent = 5,
}

impl PushPriority {
    /// Numeric `ntfy` priority value (`1..=5`).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Provider-agnostic outbound mobile push payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushMessage {
    /// Concise headline shown as the push notification title.
    pub title: String,
    /// Single or multi-line alert body (never contains credentials or secrets).
    pub body: String,
    /// Delivery urgency tier mapped to provider priority (`1..=5` on `ntfy`).
    pub priority: PushPriority,
    /// Short ASCII/emoji tag slugs (`chart_with_upwards_trend`, `bell`, `rotating_light`, etc.).
    pub tags: Vec<String>,
    /// Optional stable deduplication key shared between desktop and server dispatchers.
    pub dedupe_key: Option<String>,
}

/// JSON request payload sent to `ntfy`'s JSON publish endpoint (`POST <base_url>/`).
///
/// Using JSON publish rather than HTTP headers preserves full UTF-8 characters (such as
/// Unicode minus U+2212, middle dot U+00B7, and arrows) cleanly on iOS and Android without
/// RFC 2047 header encoding issues.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NtfyJsonPayload {
    /// Target `ntfy` topic slug.
    pub topic: String,
    /// Notification headline.
    pub title: String,
    /// Notification message body.
    pub message: String,
    /// Numeric priority (`1..=5`).
    pub priority: u8,
    /// Optional `ntfy` tag/emoji shortcodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl fmt::Debug for NtfyJsonPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NtfyJsonPayload")
            .field("topic", &redacted_secret_str(&self.topic))
            .field("title", &self.title)
            .field("message", &self.message)
            .field("priority", &self.priority)
            .field("tags", &self.tags)
            .finish()
    }
}

/// Plain-sentence validation errors for mobile push configuration.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NtfyValidationError {
    /// Unsupported push provider identifier.
    #[error("Only ntfy mobile push is supported right now.")]
    UnsupportedProvider,
    /// Unknown minimum severity value.
    #[error("Minimum alert severity must be Opportunity, Warning, or Critical.")]
    InvalidSeverity,
    /// Empty `ntfy` base URL.
    #[error("Enter an ntfy server URL.")]
    EmptyBaseUrl,
    /// Invalid or non-HTTPS remote `ntfy` base URL.
    #[error("ntfy server URL must be a valid https:// address.")]
    InvalidBaseUrl,
    /// `ntfy` server URL targets a loopback, private, or non-public address.
    #[error("ntfy server URL must point to a public https:// server.")]
    PrivateAddressNotAllowed,
    /// Embedded credentials (`user:pass@`) in the `ntfy` base URL.
    #[error("Remove credentials from the ntfy server URL and use the Token field instead.")]
    UrlContainsCredentials,
    /// Query string or fragment included in the `ntfy` base URL.
    #[error("ntfy server URL must not include a query string or fragment.")]
    UrlContainsQueryOrFragment,
    /// Empty `ntfy` topic.
    #[error("Enter an ntfy topic name.")]
    EmptyTopic,
    /// Topic violates `ntfy`'s `[A-Za-z0-9_-]{1,64}` format.
    #[error("ntfy topic must be 1 to 64 letters, numbers, hyphens, or underscores.")]
    InvalidTopic,
    /// Bearer token exceeds [`MAX_NTFY_TOKEN_LEN`] or contains control characters or spaces.
    #[error("ntfy token must be at most 512 visible ASCII characters without spaces.")]
    InvalidToken,
}

/// Returns `true` when `ip` is globally routable on the public internet
/// (rejecting loopback, RFC 1918 private, link-local / cloud metadata `169.254.0.0/16`,
/// CGNAT `100.64.0.0/10`, ULA `fc00::/7`, deprecated site-local `fec0::/10`, NAT64
/// `64:ff9b::/96` & `64:ff9b:1::/48`, IPv4-compatible `::/96`, Teredo `2001::/32`,
/// 6to4 `2002::/16`, discard `0100::/64`, benchmarking `2001:2::/48`, `ORCHIDv2`
/// `2001:20::/28`, documentation `2001:db8::/32`, multicast, unspecified, broadcast,
/// and IPv4-mapped IPv6 equivalents).
pub fn is_globally_routable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_globally_routable_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_globally_routable_v4(mapped);
            }
            let s = v6.segments();
            let is_ipv4_compatible =
                s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0;
            let is_discard = s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0;
            let is_nat64_well_known = s[0] == 0x0064
                && s[1] == 0xff9b
                && s[2] == 0
                && s[3] == 0
                && s[4] == 0
                && s[5] == 0;
            let is_nat64_local = s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001;
            let is_teredo = s[0] == 0x2001 && s[1] == 0x0000;
            let is_benchmarking = s[0] == 0x2001 && s[1] == 0x0002 && s[2] == 0x0000;
            let is_orchidv2 = s[0] == 0x2001 && (s[1] & 0xfff0) == 0x0020;
            let is_documentation = s[0] == 0x2001 && s[1] == 0x0db8;
            let is_6to4 = s[0] == 0x2002;
            let is_ula = (s[0] & 0xfe00) == 0xfc00;
            let is_link_local = (s[0] & 0xffc0) == 0xfe80;
            let is_site_local = (s[0] & 0xffc0) == 0xfec0;
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !is_ipv4_compatible
                && !is_discard
                && !is_nat64_well_known
                && !is_nat64_local
                && !is_teredo
                && !is_benchmarking
                && !is_orchidv2
                && !is_documentation
                && !is_6to4
                && !is_ula
                && !is_link_local
                && !is_site_local
        }
    }
}

const fn is_globally_routable_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    let is_cgnat = a == 100 && (b & 0b1100_0000) == 64;
    let is_benchmark = a == 198 && (b == 18 || b == 19);
    let is_ietf_protocol = a == 192 && b == 0 && c == 0;
    let is_reserved = a >= 240;
    let is_this_network = a == 0;
    !v4.is_private()
        && !v4.is_loopback()
        && !v4.is_link_local()
        && !v4.is_broadcast()
        && !v4.is_documentation()
        && !v4.is_multicast()
        && !v4.is_unspecified()
        && !is_cgnat
        && !is_benchmark
        && !is_ietf_protocol
        && !is_reserved
        && !is_this_network
}

/// Parsed host, port, and normalized base URL for an `ntfy` endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNtfyEndpoint {
    /// Normalized base URL without trailing slash (for example `"https://ntfy.sh"`).
    pub base_url: String,
    /// Normalized JSON publish URL (`"<base_url>/"`).
    pub publish_url: String,
    /// Lowercase hostname (without IPv6 brackets) for DNS resolution and IP pinning.
    pub host: String,
    /// Effective TCP port (`443` for `https`, `80` for `http`, or explicit port).
    pub port: u16,
}

/// Validates and normalizes an `ntfy` server base URL for public production use.
///
/// Requires `https://` and rejects `localhost` as well as loopback, private,
/// link-local, CGNAT, and other non-public IP literals.
///
/// # Errors
/// Returns a plain-sentence [`NtfyValidationError`] when the URL is malformed or non-public.
pub fn normalize_ntfy_base_url(raw: &str) -> Result<String, NtfyValidationError> {
    parse_ntfy_endpoint(raw, false).map(|p| p.base_url)
}

/// Validates and parses an `ntfy` server base URL.
///
/// When `allow_private_endpoints` is `false` (default production policy), only `https://`
/// URLs with non-local public hostnames/IPs are accepted. When `true` (local tests or
/// explicit private-network opt-in), `http://` loopback and private-network addresses are
/// permitted.
///
/// # Errors
/// Returns a plain-sentence [`NtfyValidationError`] when the URL is invalid or disallowed.
pub fn parse_ntfy_endpoint(
    raw: &str,
    allow_private_endpoints: bool,
) -> Result<ParsedNtfyEndpoint, NtfyValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NtfyValidationError::EmptyBaseUrl);
    }
    if trimmed.len() > MAX_NTFY_BASE_URL_LEN
        || trimmed
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7F || !b.is_ascii())
    {
        return Err(NtfyValidationError::InvalidBaseUrl);
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err(NtfyValidationError::UrlContainsQueryOrFragment);
    }

    let (scheme, default_port, rest) =
        if let Some(rest) = strip_prefix_ascii_ci(trimmed, "https://") {
            ("https", 443u16, rest)
        } else if let Some(rest) = strip_prefix_ascii_ci(trimmed, "http://") {
            ("http", 80u16, rest)
        } else {
            return Err(NtfyValidationError::InvalidBaseUrl);
        };

    let (authority, raw_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(NtfyValidationError::InvalidBaseUrl);
    }
    if authority.contains('@') {
        return Err(NtfyValidationError::UrlContainsCredentials);
    }

    let (host, port_opt) = parse_host_and_port(authority)?;
    let port_num = match port_opt {
        Some(port_str) => {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(NtfyValidationError::InvalidBaseUrl);
            }
            let parsed = port_str
                .parse::<u16>()
                .map_err(|_| NtfyValidationError::InvalidBaseUrl)?;
            if parsed == 0 {
                return Err(NtfyValidationError::InvalidBaseUrl);
            }
            Some((port_str, parsed))
        }
        None => None,
    };

    let host_lower = host.to_ascii_lowercase();
    let bare_host = host_lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&host_lower);

    let is_loopback_name = bare_host == "localhost" || bare_host.ends_with(".localhost");
    let is_loopback_ip = bare_host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());

    if scheme == "http" && !(allow_private_endpoints && (is_loopback_name || is_loopback_ip)) {
        return Err(NtfyValidationError::InvalidBaseUrl);
    }

    if !allow_private_endpoints {
        if is_loopback_name {
            return Err(NtfyValidationError::PrivateAddressNotAllowed);
        }
        if let Ok(ip) = bare_host.parse::<IpAddr>()
            && !is_globally_routable_ip(ip)
        {
            return Err(NtfyValidationError::PrivateAddressNotAllowed);
        }
    }

    let clean_path = raw_path.trim_end_matches('/');
    if clean_path.split('/').any(|seg| seg == "..") {
        return Err(NtfyValidationError::InvalidBaseUrl);
    }

    let mut base_url = String::with_capacity(scheme.len() + 3 + authority.len() + clean_path.len());
    base_url.push_str(scheme);
    base_url.push_str("://");
    base_url.push_str(&host_lower);
    if let Some((port_str, _)) = port_num {
        base_url.push(':');
        base_url.push_str(port_str);
    }
    base_url.push_str(clean_path);

    let mut publish_url = String::with_capacity(base_url.len() + 1);
    publish_url.push_str(&base_url);
    publish_url.push('/');

    Ok(ParsedNtfyEndpoint {
        base_url,
        publish_url,
        host: bare_host.to_owned(),
        port: port_num.map_or(default_port, |(_, p)| p),
    })
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn parse_host_and_port(authority: &str) -> Result<(&str, Option<&str>), NtfyValidationError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open
            .find(']')
            .ok_or(NtfyValidationError::InvalidBaseUrl)?;
        let host = &authority[..=close + 1];
        let inner = &after_open[..close];
        if inner.is_empty()
            || !inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err(NtfyValidationError::InvalidBaseUrl);
        }
        let tail = &after_open[close + 1..];
        if tail.is_empty() {
            return Ok((host, None));
        }
        let port = tail
            .strip_prefix(':')
            .ok_or(NtfyValidationError::InvalidBaseUrl)?;
        return Ok((host, Some(port)));
    }

    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(NtfyValidationError::InvalidBaseUrl);
    }
    Ok((host, port_opt))
}

/// Validates and normalizes an `ntfy` topic slug (`1..=64` ASCII `[A-Za-z0-9_-]`).
///
/// # Errors
/// Returns [`NtfyValidationError::EmptyTopic`] or [`NtfyValidationError::InvalidTopic`].
pub fn normalize_ntfy_topic(raw: &str) -> Result<String, NtfyValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NtfyValidationError::EmptyTopic);
    }
    if trimmed.len() > MAX_NTFY_TOPIC_LEN
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(NtfyValidationError::InvalidTopic);
    }
    Ok(trimmed.to_owned())
}

/// Validates and normalizes an optional `ntfy` bearer token.
///
/// Empty/whitespace-only inputs become `Ok(None)`. Non-empty tokens must be at most
/// [`MAX_NTFY_TOKEN_LEN`] bytes and consist solely of visible ASCII bytes (`0x21..=0x7E`)
/// so they are safe inside HTTP `Authorization` headers.
///
/// # Errors
/// Returns [`NtfyValidationError::InvalidToken`] when the token exceeds [`MAX_NTFY_TOKEN_LEN`]
/// or contains whitespace or control bytes.
pub fn normalize_ntfy_token(raw: Option<&str>) -> Result<Option<String>, NtfyValidationError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_NTFY_TOKEN_LEN || !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(NtfyValidationError::InvalidToken);
    }
    Ok(Some(trimmed.to_owned()))
}

/// Builds a bounded, UTF-8-safe [`NtfyJsonPayload`] from `topic` and `msg`.
///
/// # Errors
/// Returns [`NtfyValidationError`] when `topic` is invalid.
pub fn build_ntfy_json_payload(
    topic: &str,
    msg: &PushMessage,
) -> Result<NtfyJsonPayload, NtfyValidationError> {
    let clean_topic = normalize_ntfy_topic(topic)?;
    let title = truncate_utf8_with_ellipsis(msg.title.trim(), MAX_NTFY_TITLE_LEN);
    let body = truncate_utf8_with_ellipsis(msg.body.trim(), MAX_NTFY_BODY_LEN);
    let tags: Vec<String> = msg
        .tags
        .iter()
        .filter_map(|tag| sanitize_ntfy_tag(tag))
        .take(MAX_NTFY_TAGS)
        .collect();

    Ok(NtfyJsonPayload {
        topic: clean_topic,
        title: if title.is_empty() {
            "Avarum".to_owned()
        } else {
            title
        },
        message: if body.is_empty() {
            "Alert triggered.".to_owned()
        } else {
            body
        },
        priority: msg.priority.as_u8(),
        tags,
    })
}

fn sanitize_ntfy_tag(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        .take(32)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn truncate_utf8_with_ellipsis(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    if max_bytes <= 3 {
        let mut end = max_bytes;
        while end > 0 && !input.is_char_boundary(end) {
            end -= 1;
        }
        return input[..end].to_owned();
    }
    let mut end = max_bytes - 3;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 3);
    out.push_str(&input[..end]);
    out.push_str("...");
    out
}

/// Generates a high-entropy private `ntfy` topic slug (`avarum-<24 lowercase hex>`).
///
/// Uses the operating system's cryptographic random number generator (`getrandom`)
/// for 96 bits of entropy.
pub fn generate_ntfy_topic() -> String {
    let mut bytes = [0u8; 12];
    if let Err(err) = getrandom::fill(&mut bytes) {
        tracing::error!(error = %err, "OS CSPRNG unavailable while generating ntfy topic");
        bytes = fallback_entropy_bytes();
    }
    let mut out = String::with_capacity("avarum-".len() + bytes.len() * 2);
    out.push_str("avarum-");
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cold]
fn fallback_entropy_bytes() -> [u8; 12] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let pid = u64::from(std::process::id());
    let hi = RandomState::new().hash_one((nanos, pid, 0x9E37_79B9_7F4A_7C15_u64));
    let lo = RandomState::new().hash_one((nanos.wrapping_mul(31), hi, 0xBF58_476D_1CE4_E5B9_u64));
    let mut out = [0u8; 12];
    out[..8].copy_from_slice(&hi.to_be_bytes());
    out[8..].copy_from_slice(&lo.to_be_bytes()[..4]);
    out
}

fn redacted_secret_str(value: &str) -> &'static str {
    if value.is_empty() {
        "<empty>"
    } else {
        "[REDACTED]"
    }
}

fn redacted_secret_opt(value: Option<&String>) -> Option<&'static str> {
    value.map(|s| redacted_secret_str(s))
}

/// Translates a non-2xx HTTP status from an `ntfy` server into a plain-sentence
/// user-facing error without exposing raw status codes.
pub const fn classify_ntfy_http_status(status: u16) -> &'static str {
    match status {
        401 | 403 => {
            "The ntfy server rejected the request. Check your topic permissions or access token."
        }
        404 => "The ntfy publish endpoint was not found. Check your ntfy server URL.",
        413 => "The notification message was too large for the ntfy server.",
        429 => "The ntfy server is rate-limiting notifications. Wait a moment and try again.",
        500..=599 => "The ntfy server encountered an error. Try again shortly.",
        _ => "The ntfy server rejected the notification. Check your server URL and topic.",
    }
}

/// Sanitized server-side push channel configuration returned by `/api/v1/push/channels`.
///
/// Secret bearer tokens are never echoed back over the API (`has_token` indicates whether
/// a token is stored).
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushChannelDto {
    /// Surrogate database ID (`push_channels.id`).
    pub id: i64,
    /// Outbound push provider (`ntfy`).
    pub provider: PushProviderKind,
    /// Whether 24/7 server-side market push delivery is active for this channel.
    #[serde(default)]
    pub enabled: bool,
    /// Normalized `ntfy` server base URL.
    pub base_url: String,
    /// Target `ntfy` topic slug.
    pub topic: String,
    /// `true` when an access token is stored for this channel.
    #[serde(default)]
    pub has_token: bool,
    /// Minimum alert severity dispatched to this channel.
    pub min_severity: PushSeverity,
    /// Whether high-conviction squeezes and abrupt supply dumps are pushed.
    #[serde(default)]
    pub notify_shocks: bool,
    /// Whether newly detected public challenge leagues are pushed.
    #[serde(default)]
    pub notify_new_leagues: bool,
    /// Games monitored for 24/7 server alerts.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub games: Vec<Game>,
    /// Last modification timestamp (Unix seconds).
    pub updated_at: i64,
}

impl fmt::Debug for PushChannelDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushChannelDto")
            .field("id", &self.id)
            .field("provider", &self.provider)
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field("topic", &redacted_secret_str(&self.topic))
            .field("has_token", &self.has_token)
            .field("min_severity", &self.min_severity)
            .field("notify_shocks", &self.notify_shocks)
            .field("notify_new_leagues", &self.notify_new_leagues)
            .field("games", &self.games)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// Response payload for `GET /api/v1/push/channels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushChannelsResponse {
    /// Configured push channels for the authenticated owner.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub channels: Vec<PushChannelDto>,
}

/// Request payload for `PUT /api/v1/push/channels`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertPushChannelRequest {
    /// Outbound push provider (`ntfy`).
    pub provider: PushProviderKind,
    /// Whether 24/7 server-side market push delivery is active for this channel.
    pub enabled: bool,
    /// `ntfy` server base URL (for example `https://ntfy.sh`).
    pub base_url: String,
    /// Target `ntfy` topic slug.
    pub topic: String,
    /// Optional new access token (`None` leaves any stored token unchanged unless `clear_token` is `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Explicitly clears any previously stored access token when `true`.
    #[serde(default)]
    pub clear_token: bool,
    /// Minimum alert severity dispatched to this channel.
    pub min_severity: PushSeverity,
    /// Whether high-conviction squeezes and abrupt supply dumps are pushed.
    #[serde(default)]
    pub notify_shocks: bool,
    /// Whether newly detected public challenge leagues are pushed.
    #[serde(default)]
    pub notify_new_leagues: bool,
    /// Games monitored for 24/7 server alerts.
    pub games: Vec<Game>,
}

impl fmt::Debug for UpsertPushChannelRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpsertPushChannelRequest")
            .field("provider", &self.provider)
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field("topic", &redacted_secret_str(&self.topic))
            .field("token", &redacted_secret_opt(self.token.as_ref()))
            .field("clear_token", &self.clear_token)
            .field("min_severity", &self.min_severity)
            .field("notify_shocks", &self.notify_shocks)
            .field("notify_new_leagues", &self.notify_new_leagues)
            .field("games", &self.games)
            .finish()
    }
}

/// Request payload for `POST /api/v1/push/test`.
///
/// When `base_url` and `topic` are omitted, the server tests the stored channel for
/// `provider`; when supplied, the server tests the draft configuration directly.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestPushRequest {
    /// Outbound push provider (`ntfy`).
    pub provider: PushProviderKind,
    /// Optional draft `ntfy` base URL to test before saving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Optional draft `ntfy` topic to test before saving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Optional draft `ntfy` bearer token to test before saving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl fmt::Debug for TestPushRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestPushRequest")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("topic", &redacted_secret_opt(self.topic.as_ref()))
            .field("token", &redacted_secret_opt(self.token.as_ref()))
            .finish()
    }
}

/// Response payload for `POST /api/v1/push/test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestPushResponse {
    /// Whether the test notification was accepted by the push server.
    #[serde(default)]
    pub ok: bool,
    /// Plain-sentence outcome message for Settings UI display.
    #[serde(default)]
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_ntfy_base_url_enforces_https_public_hosts_and_valid_ports() {
        assert_eq!(
            normalize_ntfy_base_url("https://ntfy.sh/").unwrap(),
            "https://ntfy.sh"
        );
        assert_eq!(
            normalize_ntfy_base_url("  HTTPS://NTFY.TEST.INVALID:8443/push/// ").unwrap(),
            "https://ntfy.test.invalid:8443/push"
        );

        // Strict public validator rejects loopback, private, link-local, CGNAT, and invalid ports.
        assert_eq!(
            normalize_ntfy_base_url("http://127.0.0.1:8080/").unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );
        assert_eq!(
            normalize_ntfy_base_url("https://localhost:2586").unwrap_err(),
            NtfyValidationError::PrivateAddressNotAllowed
        );
        assert_eq!(
            normalize_ntfy_base_url("https://127.0.0.1:2586").unwrap_err(),
            NtfyValidationError::PrivateAddressNotAllowed
        );
        assert_eq!(
            normalize_ntfy_base_url("https://169.254.169.254").unwrap_err(),
            NtfyValidationError::PrivateAddressNotAllowed
        );
        assert_eq!(
            normalize_ntfy_base_url("https://10.0.0.5").unwrap_err(),
            NtfyValidationError::PrivateAddressNotAllowed
        );
        assert_eq!(
            normalize_ntfy_base_url("https://100.64.0.1").unwrap_err(),
            NtfyValidationError::PrivateAddressNotAllowed
        );
        assert_eq!(
            normalize_ntfy_base_url("https://[::1]:2586").unwrap_err(),
            NtfyValidationError::PrivateAddressNotAllowed
        );
        assert_eq!(
            normalize_ntfy_base_url("https://ntfy.test.invalid:0").unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );
        assert_eq!(
            normalize_ntfy_base_url("https://ntfy.test.invalid:+443").unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );

        // Private/loopback opt-in permits local mock servers while still blocking non-loopback http://.
        let local = parse_ntfy_endpoint("http://127.0.0.1:8080/", true).unwrap();
        assert_eq!(local.base_url, "http://127.0.0.1:8080");
        assert_eq!(local.host, "127.0.0.1");
        assert_eq!(local.port, 8080);
        assert_eq!(
            parse_ntfy_endpoint("http://localhost:2586", true)
                .unwrap()
                .base_url,
            "http://localhost:2586"
        );
        assert_eq!(
            parse_ntfy_endpoint("http://[::1]:2586/", true)
                .unwrap()
                .base_url,
            "http://[::1]:2586"
        );
        assert_eq!(
            parse_ntfy_endpoint("http://ntfy.test.invalid", true).unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );

        assert_eq!(
            normalize_ntfy_base_url("").unwrap_err(),
            NtfyValidationError::EmptyBaseUrl
        );
        assert_eq!(
            normalize_ntfy_base_url("http://ntfy.test.invalid").unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );
        assert_eq!(
            normalize_ntfy_base_url("ftp://ntfy.test.invalid").unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );
        assert_eq!(
            normalize_ntfy_base_url("https://user:pass@ntfy.test.invalid").unwrap_err(),
            NtfyValidationError::UrlContainsCredentials
        );
        assert_eq!(
            normalize_ntfy_base_url("https://ntfy.test.invalid?foo=1").unwrap_err(),
            NtfyValidationError::UrlContainsQueryOrFragment
        );
        assert_eq!(
            normalize_ntfy_base_url("https://ntfy.test.invalid/../admin").unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );
    }

    #[test]
    fn is_globally_routable_ip_rejects_private_and_special_prefixes() {
        assert!(is_globally_routable_ip("1.1.1.1".parse().unwrap()));
        assert!(is_globally_routable_ip(
            "2606:4700:4700::1111".parse().unwrap()
        ));
        assert!(!is_globally_routable_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_globally_routable_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_globally_routable_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_globally_routable_ip("100.64.1.1".parse().unwrap()));
        assert!(!is_globally_routable_ip(
            "::ffff:127.0.0.1".parse().unwrap()
        ));
        assert!(!is_globally_routable_ip("::127.0.0.1".parse().unwrap()));
        assert!(!is_globally_routable_ip(
            "::169.254.169.254".parse().unwrap()
        ));
        assert!(!is_globally_routable_ip(
            "64:ff9b::127.0.0.1".parse().unwrap()
        ));
        assert!(!is_globally_routable_ip("64:ff9b:1::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("fec0::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("2002:7f00:1::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("2001::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("100::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("2001:2::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("2001:20::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("2001:db8::1".parse().unwrap()));
        assert!(!is_globally_routable_ip("fd00::1".parse().unwrap()));
    }

    #[test]
    fn normalize_topic_and_token_validate_strictly() {
        assert_eq!(
            normalize_ntfy_topic("  Avarum_abc123 ").unwrap(),
            "Avarum_abc123"
        );
        assert_eq!(
            normalize_ntfy_topic("").unwrap_err(),
            NtfyValidationError::EmptyTopic
        );
        assert_eq!(
            normalize_ntfy_topic("bad/topic").unwrap_err(),
            NtfyValidationError::InvalidTopic
        );
        assert_eq!(
            normalize_ntfy_topic("has space").unwrap_err(),
            NtfyValidationError::InvalidTopic
        );
        assert_eq!(
            normalize_ntfy_topic(&"a".repeat(MAX_NTFY_TOPIC_LEN + 1)).unwrap_err(),
            NtfyValidationError::InvalidTopic
        );

        assert_eq!(normalize_ntfy_token(None).unwrap(), None);
        assert_eq!(normalize_ntfy_token(Some("   ")).unwrap(), None);
        assert_eq!(
            normalize_ntfy_token(Some(" tk_secret123 ")).unwrap(),
            Some("tk_secret123".to_owned())
        );
        assert_eq!(
            normalize_ntfy_token(Some("bad\r\ntoken")).unwrap_err(),
            NtfyValidationError::InvalidToken
        );
        assert_eq!(
            normalize_ntfy_token(Some("bad token")).unwrap_err(),
            NtfyValidationError::InvalidToken
        );
    }

    #[test]
    fn build_ntfy_json_payload_preserves_utf8_and_truncates_safely() {
        let msg = PushMessage {
            title: "Veiled Orb · −22.5%".to_owned(),
            body: "Chaos Orb · 32 div · 3.4x vol".to_owned(),
            priority: PushPriority::Urgent,
            tags: vec![
                "rotating_light".to_owned(),
                "bad tag!".to_owned(),
                "  ".to_owned(),
            ],
            dedupe_key: Some("market:poe1:Mirage:dump:5:4600".to_owned()),
        };

        let payload = build_ntfy_json_payload("avarum-test", &msg).unwrap();
        assert_eq!(payload.topic, "avarum-test");
        assert_eq!(payload.title, "Veiled Orb · −22.5%");
        assert_eq!(payload.message, "Chaos Orb · 32 div · 3.4x vol");
        assert_eq!(payload.priority, 5);
        assert_eq!(payload.tags, vec!["rotating_light", "badtag"]);

        // Multi-byte UTF-8 truncation must land cleanly on char boundaries.
        let long_msg = PushMessage {
            title: "−".repeat(200),
            body: "·".repeat(800),
            priority: PushPriority::Default,
            tags: Vec::new(),
            dedupe_key: None,
        };
        let truncated = build_ntfy_json_payload("topic", &long_msg).unwrap();
        assert!(truncated.title.len() <= MAX_NTFY_TITLE_LEN);
        assert!(truncated.title.ends_with("..."));
        assert!(truncated.message.len() <= MAX_NTFY_BODY_LEN);
        assert!(truncated.message.ends_with("..."));
    }

    #[test]
    fn generate_ntfy_topic_produces_valid_unique_slugs() {
        let a = generate_ntfy_topic();
        let b = generate_ntfy_topic();
        assert!(a.starts_with("avarum-"));
        assert_eq!(a.len(), "avarum-".len() + 24);
        assert!(
            a["avarum-".len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(normalize_ntfy_topic(&a).is_ok());
        assert_ne!(a, b);
    }

    #[test]
    fn push_request_and_dto_debug_redacts_topic_and_token() {
        let upsert = UpsertPushChannelRequest {
            provider: PushProviderKind::Ntfy,
            enabled: true,
            base_url: "https://ntfy.example.invalid".to_owned(),
            topic: "avarum-super-secret-topic".to_owned(),
            token: Some("tk_super_secret_token".to_owned()),
            clear_token: false,
            min_severity: PushSeverity::Opportunity,
            notify_shocks: true,
            notify_new_leagues: true,
            games: vec![Game::Poe1],
        };
        let upsert_dbg = format!("{upsert:?}");
        assert!(upsert_dbg.contains("https://ntfy.example.invalid"));
        assert!(!upsert_dbg.contains("avarum-super-secret-topic"));
        assert!(!upsert_dbg.contains("tk_super_secret_token"));

        let test_req = TestPushRequest {
            provider: PushProviderKind::Ntfy,
            base_url: Some("https://ntfy.example.invalid".to_owned()),
            topic: Some("avarum-draft-secret-topic".to_owned()),
            token: Some("tk_draft_secret_token".to_owned()),
        };
        let test_dbg = format!("{test_req:?}");
        assert!(test_dbg.contains("https://ntfy.example.invalid"));
        assert!(!test_dbg.contains("avarum-draft-secret-topic"));
        assert!(!test_dbg.contains("tk_draft_secret_token"));

        let dto = PushChannelDto {
            id: 1,
            provider: PushProviderKind::Ntfy,
            enabled: true,
            base_url: "https://ntfy.example.invalid".to_owned(),
            topic: "avarum-dto-secret-topic".to_owned(),
            has_token: true,
            min_severity: PushSeverity::Warning,
            notify_shocks: true,
            notify_new_leagues: false,
            games: vec![Game::Poe2],
            updated_at: 1_700_000_000,
        };
        let dto_dbg = format!("{dto:?}");
        assert!(!dto_dbg.contains("avarum-dto-secret-topic"));

        let payload = NtfyJsonPayload {
            topic: "avarum-payload-secret-topic".to_owned(),
            title: "Price Alert".to_owned(),
            message: "Divine Orb hit target".to_owned(),
            priority: 3,
            tags: vec!["bell".to_owned()],
        };
        let payload_dbg = format!("{payload:?}");
        assert!(payload_dbg.contains("Price Alert"));
        assert!(!payload_dbg.contains("avarum-payload-secret-topic"));
    }

    #[test]
    fn severity_ordering_and_priority_mapping() {
        assert!(PushSeverity::Info < PushSeverity::Opportunity);
        assert!(PushSeverity::Opportunity < PushSeverity::Warning);
        assert!(PushSeverity::Warning < PushSeverity::Critical);
        assert_eq!(PushSeverity::Info.default_priority().as_u8(), 2);
        assert_eq!(PushSeverity::Opportunity.default_priority().as_u8(), 3);
        assert_eq!(PushSeverity::Warning.default_priority().as_u8(), 4);
        assert_eq!(PushSeverity::Critical.default_priority().as_u8(), 5);
    }

    #[test]
    fn ntfy_url_and_token_enforce_length_caps() {
        assert_eq!(MAX_NTFY_BASE_URL_LEN, 512);
        assert_eq!(MAX_NTFY_TOKEN_LEN, 512);

        let prefix = "https://ntfy.sh/";
        let max_url = format!(
            "{prefix}{}",
            "a".repeat(MAX_NTFY_BASE_URL_LEN - prefix.len())
        );
        assert_eq!(max_url.len(), MAX_NTFY_BASE_URL_LEN);
        assert_eq!(normalize_ntfy_base_url(&max_url).unwrap(), max_url);

        let too_long_url = format!("{max_url}a");
        assert_eq!(too_long_url.len(), MAX_NTFY_BASE_URL_LEN + 1);
        assert_eq!(
            normalize_ntfy_base_url(&too_long_url).unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );
        assert_eq!(
            parse_ntfy_endpoint(&too_long_url, true).unwrap_err(),
            NtfyValidationError::InvalidBaseUrl
        );

        let max_token = "t".repeat(MAX_NTFY_TOKEN_LEN);
        assert_eq!(
            normalize_ntfy_token(Some(&max_token)).unwrap(),
            Some(max_token)
        );
        let too_long_token = "t".repeat(MAX_NTFY_TOKEN_LEN + 1);
        assert_eq!(
            normalize_ntfy_token(Some(&too_long_token)).unwrap_err(),
            NtfyValidationError::InvalidToken
        );
    }
}

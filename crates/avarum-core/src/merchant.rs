//! Pure Merchant Tab sales ledger, sell-through analytics, stash note price
//! parser, trade-history JSON importer, and stale-listing repricer model.
//!
//! All records are keyed by `(game, realm, league)` and preserve full
//! [`ParsedItem`] snapshots permanently so item stats never roll off after
//! GGG's ~24h receipt retention window. Performs zero disk or network I/O.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::flips::{normalize_to_div, normalize_whisper_currency};
use crate::item_parser::{ItemFlag, ItemRarity, ParsedItem};
use crate::{Game, Realm};

/// Current JSON schema version for persisted local Merchant Tab stores.
pub const MERCHANT_SCHEMA_VERSION: u32 = 1;

/// Default unsold listing age threshold (hours) before flagging a listing as stale.
pub const DEFAULT_STALE_THRESHOLD_HOURS: u64 = 24;

/// Default relative over-floor drift (`+15%`) before flagging a listing for repricing.
pub const DEFAULT_FLOOR_DRIFT_PCT: f64 = 0.15;

/// Maximum item display name length in characters.
pub const MAX_MERCHANT_NAME_LEN: usize = 160;

/// Maximum craft/category tag length in characters.
pub const MAX_CRAFT_TAG_LEN: usize = 48;

/// Maximum stash tab name length in characters.
pub const MAX_TAB_NAME_LEN: usize = 64;

/// Maximum notes length in characters.
pub const MAX_MERCHANT_NOTES_LEN: usize = 240;

/// Maximum currency unit length in characters.
pub const MAX_MERCHANT_UNIT_LEN: usize = 32;

/// High-level item category used for Merchant Tab sell-through attribution.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MerchantCategory {
    /// Unique equipment, flasks, or jewels.
    Unique,
    /// Crafted or dropped rare gear.
    Rare,
    /// Skill or support gems.
    Gem,
    /// Currency, scarabs, fragments, essences, omens, catalysts, runes.
    Currency,
    /// Maps, waystones, tablets, contracts, logbooks.
    Map,
    /// Jewels and cluster jewels.
    Jewel,
    /// Divination cards.
    DivinationCard,
    /// Explicitly tagged crafting project output.
    Crafted,
    /// Any other item class.
    #[default]
    Other,
}

impl MerchantCategory {
    /// All categories in display order.
    pub const ALL: [Self; 9] = [
        Self::Unique,
        Self::Rare,
        Self::Crafted,
        Self::Gem,
        Self::Jewel,
        Self::Map,
        Self::Currency,
        Self::DivinationCard,
        Self::Other,
    ];

    /// Concise UI display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unique => "Unique",
            Self::Rare => "Rare",
            Self::Gem => "Gem",
            Self::Currency => "Currency",
            Self::Map => "Map",
            Self::Jewel => "Jewel",
            Self::DivinationCard => "Divination Card",
            Self::Crafted => "Crafted",
            Self::Other => "Other",
        }
    }

    /// Stable lowercase token for serialization and `<select>` option values.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unique => "unique",
            Self::Rare => "rare",
            Self::Gem => "gem",
            Self::Currency => "currency",
            Self::Map => "map",
            Self::Jewel => "jewel",
            Self::DivinationCard => "divination_card",
            Self::Crafted => "crafted",
            Self::Other => "other",
        }
    }

    /// Infers a [`MerchantCategory`] from a parsed Path of Exile clipboard item.
    #[must_use]
    pub fn infer_from_parsed(item: &ParsedItem) -> Self {
        let class_lc = item.item_class.to_ascii_lowercase();
        if class_lc.contains("jewel") {
            return Self::Jewel;
        }
        if class_lc.contains("map")
            || class_lc.contains("waystone")
            || class_lc.contains("tablet")
            || class_lc.contains("logbook")
            || class_lc.contains("contract")
        {
            return Self::Map;
        }
        match item.rarity {
            ItemRarity::DivinationCard => Self::DivinationCard,
            ItemRarity::Gem => Self::Gem,
            ItemRarity::Currency => Self::Currency,
            ItemRarity::Unique => Self::Unique,
            ItemRarity::Rare => {
                if item.has_flag(ItemFlag::Fractured)
                    || item.has_flag(ItemFlag::Synthesised)
                    || !item.influences.is_empty()
                {
                    Self::Crafted
                } else {
                    Self::Rare
                }
            }
            ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Quest => {
                if item.is_commodity() {
                    Self::Currency
                } else {
                    Self::Other
                }
            }
        }
    }
}

/// Lifecycle state of a tracked Merchant Tab listing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MerchantStatus {
    /// Currently listed for sale in a Merchant / public stash tab.
    #[default]
    Listed,
    /// Sold asynchronously or via trade with recorded proceeds & timestamp.
    Sold {
        /// UTC Unix timestamp (seconds) when sold.
        sold_at: i64,
        /// Realized sale price in `sold_unit`.
        sold_price: f64,
        /// Currency unit received (`"div"`, `"c"`, `"ex"`, etc.).
        sold_unit: String,
        /// Realized sale proceeds normalized in Divine Orbs, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sold_price_div: Option<f64>,
    },
    /// Pulled from sale (vendored, equipped, or abandoned unsold).
    Pulled {
        /// UTC Unix timestamp (seconds) when pulled.
        pulled_at: i64,
    },
}

/// One permanently persisted Merchant Tab listing or completed sale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MerchantEntry {
    /// Stable monotonic local identifier.
    pub id: u64,
    /// Optional upstream trade-history receipt ID for idempotent deduplication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Primary item display name.
    pub item_name: String,
    /// Base type name (when distinct from `item_name`).
    #[serde(default)]
    pub base_type: String,
    /// High-level item category for sell-through analytics.
    #[serde(default)]
    pub category: MerchantCategory,
    /// Optional user craft or sourcing tag (e.g. `"Harvest"`, `"Flip"`, `"Drop"`).
    #[serde(default)]
    pub craft_tag: String,
    /// Stack quantity (`>= 1`).
    pub quantity: f64,
    /// Listed asking price in `listed_unit`.
    pub listed_price: f64,
    /// Listed currency short unit (`"div"`, `"c"`, `"ex"`).
    pub listed_unit: String,
    /// Listed asking price normalized in Divine Orbs when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_price_div: Option<f64>,
    /// Divine rate (`base units per 1 div`) captured when first recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// UTC Unix timestamp (seconds) when listed (or imported).
    pub listed_at: i64,
    /// Optional Merchant / stash tab label.
    #[serde(default)]
    pub tab_name: String,
    /// Full permanent [`ParsedItem`] snapshot (never expires after 24h).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_snapshot: Option<ParsedItem>,
    /// Lifecycle status (`Listed`, `Sold`, or `Pulled`).
    #[serde(default)]
    pub status: MerchantStatus,
    /// Optional freeform note.
    #[serde(default)]
    pub notes: String,
}

impl MerchantEntry {
    /// Returns `true` when this listing is still unsold and active.
    #[must_use]
    pub const fn is_listed(&self) -> bool {
        matches!(self.status, MerchantStatus::Listed)
    }

    /// Returns `true` when this listing has sold.
    #[must_use]
    pub const fn is_sold(&self) -> bool {
        matches!(self.status, MerchantStatus::Sold { .. })
    }

    /// Returns time-to-sell in seconds for sold entries (`sold_at >= listed_at`).
    ///
    /// Note that [`MerchantStore::summarize`] excludes zero-second entries (such as
    /// receipts imported without a prior local listing) from `median_tts_secs`.
    #[must_use]
    pub fn time_to_sell_secs(&self) -> Option<u64> {
        match self.status {
            MerchantStatus::Sold { sold_at, .. } if sold_at >= self.listed_at => {
                u64::try_from(sold_at - self.listed_at).ok()
            }
            _ => None,
        }
    }

    /// Returns active listing age in seconds relative to `now_secs` (or time-to-sell if sold).
    #[must_use]
    pub fn age_secs(&self, now_secs: i64) -> u64 {
        let end = match self.status {
            MerchantStatus::Listed => now_secs,
            MerchantStatus::Sold { sold_at, .. } => sold_at,
            MerchantStatus::Pulled { pulled_at } => pulled_at,
        };
        u64::try_from(end.saturating_sub(self.listed_at).max(0)).unwrap_or(0)
    }

    /// Returns the realized sale proceeds in Divine Orbs, using `live_div_rate` as fallback.
    #[must_use]
    pub fn sold_div(&self, live_div_rate: Option<f64>) -> Option<f64> {
        match &self.status {
            MerchantStatus::Sold {
                sold_price,
                sold_unit,
                sold_price_div,
                ..
            } => (*sold_price_div).or_else(|| {
                normalize_to_div(
                    self.game,
                    *sold_price,
                    sold_unit,
                    self.divine_rate.or(live_div_rate),
                )
            }),
            _ => None,
        }
    }

    /// Returns the listed asking price in Divine Orbs, using `live_div_rate` as fallback.
    #[must_use]
    pub fn listed_div(&self, live_div_rate: Option<f64>) -> Option<f64> {
        self.listed_price_div.or_else(|| {
            normalize_to_div(
                self.game,
                self.listed_price,
                &self.listed_unit,
                self.divine_rate.or(live_div_rate),
            )
        })
    }
}

/// Input payload for recording a new Merchant Tab listing or completed sale.
#[derive(Debug, Clone, PartialEq)]
pub struct NewMerchantInput {
    /// Optional upstream receipt ID for deduplication.
    pub external_id: Option<String>,
    /// Game scope.
    pub game: Game,
    /// Realm scope.
    pub realm: Realm,
    /// League name.
    pub league: String,
    /// Item display name.
    pub item_name: String,
    /// Optional base item type.
    pub base_type: String,
    /// Category bucket.
    pub category: MerchantCategory,
    /// Optional craft/source tag.
    pub craft_tag: String,
    /// Quantity (`> 0`).
    pub quantity: f64,
    /// Listed asking price (`>= 0`).
    pub listed_price: f64,
    /// Listed currency unit (`"div"`, `"c"`, `"ex"`).
    pub listed_unit: String,
    /// Optional Divine conversion rate (`base units per 1 div`).
    pub divine_rate: Option<f64>,
    /// Optional custom listed timestamp (defaults to `now_secs`).
    pub listed_at: Option<i64>,
    /// Optional stash tab label.
    pub tab_name: String,
    /// Optional full [`ParsedItem`] snapshot.
    pub item_snapshot: Option<ParsedItem>,
    /// Optional immediate sale outcome (`Some((sold_price, sold_unit, sold_at))`).
    pub sold: Option<(f64, String, i64)>,
    /// Optional note.
    pub notes: String,
}

/// Editable fields supplied when updating or repricing a [`MerchantEntry`].
#[derive(Debug, Clone, PartialEq)]
pub struct MerchantUpdate {
    /// Updated item name.
    pub item_name: String,
    /// Updated category.
    pub category: MerchantCategory,
    /// Updated craft/source tag.
    pub craft_tag: String,
    /// Updated quantity (`> 0`).
    pub quantity: f64,
    /// Updated listed asking price (`>= 0`).
    pub listed_price: f64,
    /// Updated listed currency unit.
    pub listed_unit: String,
    /// Optional live Divine rate fallback.
    pub divine_rate: Option<f64>,
    /// Updated stash tab name.
    pub tab_name: String,
    /// Updated note.
    pub notes: String,
    /// When `true` and the listed price changed, resets `listed_at` to `now_secs` (reprice).
    pub reset_listed_clock: bool,
}

/// Repricing diagnostic computed for one active [`MerchantEntry`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RepriceCue {
    /// Listing age in seconds.
    pub age_secs: u64,
    /// `true` when unsold and `age_secs >= stale_threshold_hours * 3600`.
    pub is_stale: bool,
    /// Current `PriceIndex` floor price normalized to Divine Orbs (for the full stack), if matched.
    pub floor_div: Option<f64>,
    /// Signed relative drift `(listed_div - floor_div) / floor_div`.
    pub drift_pct: Option<f64>,
    /// `true` when unsold and listed at least `floor_drift_pct` above current market floor.
    pub is_above_floor: bool,
    /// `true` when either `is_stale` or `is_above_floor`.
    pub needs_reprice: bool,
}

/// Evaluates whether an entry is stale or overpriced relative to `floor_base` (per-unit base currency).
#[must_use]
pub fn evaluate_listing_repricer(
    entry: &MerchantEntry,
    now_secs: i64,
    stale_threshold_hours: u64,
    floor_unit_base: Option<f64>,
    floor_drift_pct: f64,
    live_div_rate: Option<f64>,
) -> RepriceCue {
    let age_secs = entry.age_secs(now_secs);
    if !entry.is_listed() {
        return RepriceCue {
            age_secs,
            ..RepriceCue::default()
        };
    }

    let stale_secs = stale_threshold_hours.max(1).saturating_mul(3_600);
    let is_stale = age_secs >= stale_secs;

    let eff_rate = live_div_rate.or(entry.divine_rate);
    let base_unit = match entry.game {
        Game::Poe1 => "c",
        Game::Poe2 => "ex",
    };
    let floor_div = floor_unit_base
        .filter(|v| v.is_finite() && *v > 0.0)
        .and_then(|unit_base| {
            let total_base = unit_base * entry.quantity;
            normalize_to_div(entry.game, total_base, base_unit, eff_rate)
        });
    // Normalize the active ask with the exact same live Divine rate as `floor_div` so
    // Chaos/Exalt FX moves never fabricate false over-floor or under-floor drift.
    let listed_div = normalize_to_div(entry.game, entry.listed_price, &entry.listed_unit, eff_rate);
    let drift_pct = match (listed_div, floor_div) {
        (Some(l), Some(f)) if f > 0.0 => Some((l - f) / f),
        _ => None,
    };
    let threshold = if floor_drift_pct.is_finite() && floor_drift_pct > 0.0 {
        floor_drift_pct
    } else {
        DEFAULT_FLOOR_DRIFT_PCT
    };
    let is_above_floor = drift_pct.is_some_and(|d| d >= threshold);

    RepriceCue {
        age_secs,
        is_stale,
        floor_div,
        drift_pct,
        is_above_floor,
        needs_reprice: is_stale || is_above_floor,
    }
}

/// Daily realized Merchant Tab earnings bucket (UTC calendar day).
#[derive(Debug, Clone, PartialEq)]
pub struct DailyEarningsPoint {
    /// UTC calendar date (`YYYY-MM-DD`).
    pub day_label: String,
    /// Number of completed sales on this UTC day.
    pub sold_count: usize,
    /// Realized revenue normalized in Divine Orbs.
    pub revenue_div: f64,
}

/// Category or craft-tag sell-through breakdown row.
#[derive(Debug, Clone, PartialEq)]
pub struct MerchantBreakdownRow {
    /// Display bucket label (`"Unique"`, `"Crafted"`, or craft tag).
    pub label: String,
    /// Currently listed count.
    pub listed_count: usize,
    /// Sold count.
    pub sold_count: usize,
    /// Pulled count.
    pub pulled_count: usize,
    /// Sell-through ratio `sold / (sold + listed + pulled)`.
    pub sell_through: Option<f64>,
    /// Total realized revenue in Divine Orbs.
    pub revenue_div: f64,
    /// Median time-to-sell in seconds among sold items with positive hold duration.
    pub median_tts_secs: Option<u64>,
}

/// Aggregated Merchant Tab analytics for one `(game, realm, league)`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MerchantSummary {
    /// Currently listed (unsold) items.
    pub listed_count: usize,
    /// Completed sales.
    pub sold_count: usize,
    /// Pulled/unsold items.
    pub pulled_count: usize,
    /// Active listings flagged as stale (`age >= stale_threshold_hours`).
    pub stale_count: usize,
    /// Active listings flagged as priced above live market floor.
    pub above_floor_count: usize,
    /// Unique active listings needing reprice (`stale || above_floor`).
    pub needs_reprice_count: usize,
    /// Overall sell-through rate `sold / (sold + listed + pulled)`.
    pub sell_through_rate: Option<f64>,
    /// Total realized revenue across sold items in Divine Orbs.
    pub total_revenue_div: f64,
    /// Total asking value across active listed items in Divine Orbs.
    pub listed_value_div: f64,
    /// Median time-to-sell in seconds (when at least one sale has recorded `listed_at <= sold_at`).
    pub median_tts_secs: Option<u64>,
    /// Realized sales velocity (sales per active day across observed sale span).
    pub sales_per_day: Option<f64>,
    /// Realized earnings grouped by UTC calendar day (most recent up to 14 days).
    pub earnings_by_day: Vec<DailyEarningsPoint>,
    /// Per-category sell-through & revenue breakdown sorted by `revenue_div DESC`.
    pub by_category: Vec<MerchantBreakdownRow>,
    /// Per-craft-tag breakdown (for non-empty `craft_tag` entries) sorted by `revenue_div DESC`.
    pub by_craft_tag: Vec<MerchantBreakdownRow>,
}

/// Parses an in-game Path of Exile stash tab price note (`~b/o 15 divine`, `~price 450 chaos`,
/// `~b/o 100/20 chaos`) into `(price, canonical_unit)`.
#[must_use]
pub fn parse_stash_price_note(note: &str) -> Option<(f64, String)> {
    let trimmed = note.trim();
    let without_prefix = trimmed
        .strip_prefix("Note:")
        .map_or(trimmed, str::trim)
        .trim();
    let rest = without_prefix
        .strip_prefix("~b/o ")
        .or_else(|| without_prefix.strip_prefix("~price "))
        .or_else(|| without_prefix.strip_prefix("~exact "))?
        .trim();

    let mut parts = rest.split_whitespace();
    let raw_num = parts.next()?;
    let raw_unit = parts.collect::<Vec<_>>().join(" ");
    if raw_unit.is_empty() {
        return None;
    }

    let amount = if let Some((num_s, den_s)) = raw_num.split_once('/') {
        let num: f64 = num_s.trim().replace(',', "").parse().ok()?;
        let den: f64 = den_s.trim().replace(',', "").parse().ok()?;
        if !num.is_finite() || !den.is_finite() || num < 0.0 || den <= 0.0 {
            return None;
        }
        num / den
    } else {
        let val: f64 = raw_num.trim().replace(',', "").parse().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        val
    };

    let unit = normalize_whisper_currency(&raw_unit);
    if unit.is_empty() {
        return None;
    }
    Some((amount, unit))
}

/// One completed sale parsed from a GGG `/trade/history` JSON payload or local receipt export.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedMerchantSale {
    /// Receipt identifier for deduplication.
    pub external_id: String,
    /// Item display name.
    pub item_name: String,
    /// Base item type.
    pub base_type: String,
    /// Inferred item category.
    pub category: MerchantCategory,
    /// Stack quantity (`>= 1`).
    pub quantity: f64,
    /// Sale price in `unit`.
    pub price: f64,
    /// Canonical short currency unit (`"div"`, `"c"`, `"ex"`).
    pub unit: String,
    /// Sale UTC Unix timestamp (seconds).
    pub sold_at: i64,
    /// Optional stash tab label or buyer note.
    pub notes: String,
}

/// Parses a GGG `/api/trade/history` or `/api/trade2/history` JSON response (or array of receipts)
/// into [`ImportedMerchantSale`] records.
///
/// Accepts both `{ "result": [...] }` and bare `[...]` payloads, handles both integer Unix
/// timestamps and RFC 3339 UTC date strings (`YYYY-MM-DDTHH:MM:SSZ`), and skips malformed entries
/// without crashing. Uses `fallback_now_secs` only when an entry omits a timestamp.
///
/// # Errors
/// Returns a plain-sentence error if `raw_json` is not valid JSON or lacks a recognizable receipt array.
pub fn parse_trade_history_json(
    raw_json: &str,
    fallback_now_secs: i64,
) -> Result<Vec<ImportedMerchantSale>, String> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        return Err("Paste a trade history JSON payload first.".to_owned());
    }
    let root: Value = serde_json::from_str(trimmed)
        .map_err(|_| "Trade history input is not valid JSON.".to_owned())?;

    let rows = if let Some(arr) = root.as_array() {
        arr.as_slice()
    } else if let Some(arr) = root.get("result").and_then(Value::as_array) {
        arr.as_slice()
    } else if let Some(arr) = root.get("entries").and_then(Value::as_array) {
        arr.as_slice()
    } else {
        return Err(
            "Trade history JSON does not contain a `result` or `entries` array.".to_owned(),
        );
    };

    let mut out = Vec::new();
    let mut synthetic_counts: HashMap<(i64, String, u64, String), usize> = HashMap::new();
    for row in rows {
        let Some(sale) = parse_single_history_row(row, fallback_now_secs, &mut synthetic_counts)
        else {
            continue;
        };
        out.push(sale);
    }
    Ok(out)
}

fn parse_single_history_row(
    row: &Value,
    fallback_now_secs: i64,
    synthetic_counts: &mut HashMap<(i64, String, u64, String), usize>,
) -> Option<ImportedMerchantSale> {
    let price_obj = row.get("price")?;
    let price = price_obj
        .get("amount")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let raw_currency = price_obj
        .get("currency")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let unit = normalize_whisper_currency(raw_currency);
    if unit.is_empty() {
        return None;
    }

    let item_obj = row.get("item");
    let raw_name = item_obj
        .and_then(|it| it.get("name"))
        .and_then(Value::as_str)
        .map_or("", str::trim);
    let type_line = item_obj
        .and_then(|it| it.get("typeLine"))
        .and_then(Value::as_str)
        .map_or("", str::trim);
    let base_type = item_obj
        .and_then(|it| it.get("baseType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(type_line);

    let item_name = if !raw_name.is_empty() && !type_line.is_empty() && raw_name != type_line {
        format!("{raw_name} {type_line}")
    } else if !raw_name.is_empty() {
        raw_name.to_owned()
    } else if !type_line.is_empty() {
        type_line.to_owned()
    } else {
        let flat = row.get("item_name").and_then(Value::as_str)?;
        flat.trim().to_owned()
    };
    if item_name.is_empty() {
        return None;
    }

    let quantity = item_obj
        .and_then(|it| it.get("stackSize"))
        .and_then(Value::as_f64)
        .or_else(|| row.get("quantity").and_then(Value::as_f64))
        .filter(|q| q.is_finite() && *q > 0.0)
        .unwrap_or(1.0);

    let sold_at = parse_history_timestamp(row.get("time"))
        .or_else(|| parse_history_timestamp(row.get("sold_at")))
        .or_else(|| parse_history_timestamp(row.get("timestamp")))
        .unwrap_or(fallback_now_secs);

    let category = infer_category_from_history_item(item_obj, &item_name);

    let external_id = row
        .get("id")
        .or_else(|| row.get("item_id"))
        .and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let base_key = (sold_at, item_name.clone(), price.to_bits(), unit.clone());
            let ordinal = synthetic_counts.entry(base_key).or_insert(0);
            let occ = *ordinal;
            *ordinal += 1;
            format!("hist:{sold_at}:{item_name}:{price:.4}:{unit}:{occ}")
        });

    let notes = row
        .get("note")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| "Imported from Trade History".to_owned(), str::to_owned);

    Some(ImportedMerchantSale {
        external_id,
        item_name,
        base_type: base_type.to_owned(),
        category,
        quantity,
        price,
        unit,
        sold_at,
        notes,
    })
}

fn parse_history_timestamp(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(secs) = v.as_i64() {
        // Normalize millisecond epochs into seconds.
        return Some(if secs > 10_000_000_000 {
            secs / 1_000
        } else {
            secs
        });
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if let Some(secs) = parse_rfc3339_utc(trimmed) {
            return Some(secs);
        }
        if let Ok(secs) = trimmed.parse::<i64>() {
            return Some(if secs > 10_000_000_000 {
                secs / 1_000
            } else {
                secs
            });
        }
    }
    None
}

/// Pure RFC 3339 parser (`YYYY-MM-DDTHH:MM:SS[(.frac)](Z|+HH:MM|-HH:MM)`) to Unix seconds.
fn parse_rfc3339_utc(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ' {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    let max_day = days_in_month(year, month)?;
    if !(1..=max_day).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let mut rem = s.get(19..)?;
    if let Some(after_dot) = rem.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rem = after_dot.get(digits..)?;
    }
    let offset_secs: i64 = if rem.eq_ignore_ascii_case("Z") {
        0
    } else if rem.len() == 6 && (rem.starts_with('+') || rem.starts_with('-')) {
        if rem.as_bytes()[3] != b':' {
            return None;
        }
        let sign = if rem.starts_with('+') { 1 } else { -1 };
        let oh: i64 = rem.get(1..3)?.parse().ok()?;
        let om: i64 = rem.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3_600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + min * 60 + sec - offset_secs)
}

fn days_in_month(year: i64, month: i64) -> Option<i64> {
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if leap { 29 } else { 28 }),
        _ => None,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (`YYYY-MM-DD` UTC).
fn format_utc_day(ts: i64) -> String {
    let z = ts.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

fn infer_category_from_history_item(item_obj: Option<&Value>, item_name: &str) -> MerchantCategory {
    let Some(obj) = item_obj else {
        return MerchantCategory::Other;
    };
    let frame_type = obj.get("frameType").and_then(Value::as_u64);
    let base_lc = obj
        .get("baseType")
        .and_then(Value::as_str)
        .unwrap_or(item_name)
        .to_ascii_lowercase();
    if base_lc.contains("jewel") {
        return MerchantCategory::Jewel;
    }
    if base_lc.contains("map") || base_lc.contains("waystone") || base_lc.contains("tablet") {
        return MerchantCategory::Map;
    }
    match frame_type {
        Some(2) => {
            let crafted = obj
                .get("fractured")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || obj
                    .get("synthesised")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            if crafted {
                MerchantCategory::Crafted
            } else {
                MerchantCategory::Rare
            }
        }
        Some(3 | 9 | 10) => MerchantCategory::Unique,
        Some(4) => MerchantCategory::Gem,
        Some(5) => MerchantCategory::Currency,
        Some(6) => MerchantCategory::DivinationCard,
        _ => MerchantCategory::Other,
    }
}

/// Persistent local Merchant Tab ledger store (`merchant.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MerchantStore {
    /// Persisted schema version (`MERCHANT_SCHEMA_VERSION`).
    pub schema_version: u32,
    /// Next monotonic entry ID (`>= 1`).
    pub next_id: u64,
    /// Configurable stale-listing age threshold in hours (`12`, `24`, `48`, `72`, etc.).
    pub stale_threshold_hours: u64,
    /// Configurable over-floor repricing alert threshold (e.g. `0.15` = +15% over floor).
    pub floor_drift_pct: f64,
    /// All tracked Merchant Tab listings and completed sales across leagues (newest first).
    pub entries: Vec<MerchantEntry>,
}

impl Default for MerchantStore {
    fn default() -> Self {
        Self {
            schema_version: MERCHANT_SCHEMA_VERSION,
            next_id: 1,
            stale_threshold_hours: DEFAULT_STALE_THRESHOLD_HOURS,
            floor_drift_pct: DEFAULT_FLOOR_DRIFT_PCT,
            entries: Vec::new(),
        }
    }
}

impl MerchantStore {
    /// Ensures `next_id` stays strictly above all persisted IDs and thresholds are valid.
    pub fn normalize_counters(&mut self) {
        let max_id = self.entries.iter().map(|e| e.id).max().unwrap_or(0);
        if self.next_id <= max_id {
            self.next_id = max_id.saturating_add(1);
        }
        if self.stale_threshold_hours == 0 {
            self.stale_threshold_hours = DEFAULT_STALE_THRESHOLD_HOURS;
        }
        if !self.floor_drift_pct.is_finite() || self.floor_drift_pct <= 0.0 {
            self.floor_drift_pct = DEFAULT_FLOOR_DRIFT_PCT;
        }
    }

    /// Returns all entries scoped to `(game, realm, league)`.
    #[must_use]
    pub fn entries_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&MerchantEntry> {
        self.entries
            .iter()
            .filter(|e| e.game == game && e.realm == realm && e.league == league)
            .collect()
    }

    /// Adds a new Merchant Tab listing (or immediately completed sale) to the ledger.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or capacity error.
    pub fn add_entry(&mut self, input: NewMerchantInput, now_secs: i64) -> Result<u64, String> {
        let clean_name: String = input
            .item_name
            .trim()
            .chars()
            .take(MAX_MERCHANT_NAME_LEN)
            .collect();
        if clean_name.is_empty() {
            return Err("Item name cannot be empty.".to_owned());
        }
        let clean_unit: String = input
            .listed_unit
            .trim()
            .chars()
            .take(MAX_MERCHANT_UNIT_LEN)
            .collect();
        if clean_unit.is_empty() {
            return Err("Currency unit cannot be empty.".to_owned());
        }
        if !input.quantity.is_finite() || input.quantity <= 0.0 {
            return Err("Quantity must be greater than zero.".to_owned());
        }
        if !input.listed_price.is_finite() || input.listed_price < 0.0 {
            return Err("Listed price must be zero or positive.".to_owned());
        }

        let divine_rate = input.divine_rate.filter(|r| r.is_finite() && *r > 0.0);
        let listed_price_div =
            normalize_to_div(input.game, input.listed_price, &clean_unit, divine_rate);
        let listed_at = input.listed_at.unwrap_or(now_secs);

        let status = build_initial_status(input.game, input.sold, divine_rate)?;

        self.normalize_counters();
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.entries.insert(
            0,
            MerchantEntry {
                id,
                external_id: input.external_id.filter(|s| !s.trim().is_empty()),
                game: input.game,
                realm: input.realm,
                league: input.league,
                item_name: clean_name,
                base_type: clamp_trimmed(&input.base_type, MAX_MERCHANT_NAME_LEN),
                category: input.category,
                craft_tag: clamp_trimmed(&input.craft_tag, MAX_CRAFT_TAG_LEN),
                quantity: input.quantity,
                listed_price: input.listed_price,
                listed_unit: clean_unit,
                listed_price_div,
                divine_rate,
                listed_at,
                tab_name: clamp_trimmed(&input.tab_name, MAX_TAB_NAME_LEN),
                item_snapshot: input.item_snapshot,
                status,
                notes: clamp_trimmed(&input.notes, MAX_MERCHANT_NOTES_LEN),
            },
        );
        Ok(id)
    }

    /// Marks an active listing as sold, preserving its historical `listed_at` for time-to-sell analytics.
    ///
    /// # Errors
    /// Returns a plain-sentence error if inputs are invalid or the entry is missing.
    pub fn mark_sold(
        &mut self,
        id: u64,
        sold_price: f64,
        sold_unit: &str,
        divine_rate_at_sale: Option<f64>,
        now_secs: i64,
    ) -> Result<(), String> {
        if !sold_price.is_finite() || sold_price < 0.0 {
            return Err("Sold price must be zero or positive.".to_owned());
        }
        let clean_unit: String = sold_unit
            .trim()
            .chars()
            .take(MAX_MERCHANT_UNIT_LEN)
            .collect();
        if clean_unit.is_empty() {
            return Err("Currency unit cannot be empty.".to_owned());
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Err("That merchant listing could not be found.".to_owned());
        };
        let eff_rate = divine_rate_at_sale
            .filter(|r| r.is_finite() && *r > 0.0)
            .or(entry.divine_rate);
        let sold_price_div = normalize_to_div(entry.game, sold_price, &clean_unit, eff_rate);
        entry.status = MerchantStatus::Sold {
            sold_at: now_secs,
            sold_price,
            sold_unit: clean_unit,
            sold_price_div,
        };
        Ok(())
    }

    /// Marks a listing as pulled/delisted without a sale.
    pub fn mark_pulled(&mut self, id: u64, now_secs: i64) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        if !matches!(entry.status, MerchantStatus::Pulled { .. }) {
            entry.status = MerchantStatus::Pulled {
                pulled_at: now_secs,
            };
            return true;
        }
        false
    }

    /// Re-lists a sold or pulled entry back to [`MerchantStatus::Listed`], clearing
    /// any previous sale `external_id` so a subsequent resale receipt matches cleanly.
    pub fn relist_entry(&mut self, id: u64, now_secs: i64) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        if !entry.is_listed() {
            entry.status = MerchantStatus::Listed;
            entry.listed_at = now_secs;
            entry.external_id = None;
            return true;
        }
        false
    }

    /// Updates editable metadata or reprices an existing [`MerchantEntry`].
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if inputs are invalid or entry is missing.
    pub fn update_entry(
        &mut self,
        id: u64,
        update: &MerchantUpdate,
        now_secs: i64,
    ) -> Result<(), String> {
        let item_name = update.item_name.trim();
        if item_name.is_empty() {
            return Err("Item name cannot be empty.".to_owned());
        }
        let listed_unit = update.listed_unit.trim();
        if listed_unit.is_empty() {
            return Err("Currency unit cannot be empty.".to_owned());
        }
        if !update.quantity.is_finite() || update.quantity <= 0.0 {
            return Err("Quantity must be greater than zero.".to_owned());
        }
        if !update.listed_price.is_finite() || update.listed_price < 0.0 {
            return Err("Listed price must be zero or positive.".to_owned());
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Err("That merchant listing could not be found.".to_owned());
        };

        let new_unit: String = listed_unit.chars().take(MAX_MERCHANT_UNIT_LEN).collect();
        let price_changed = (entry.listed_price - update.listed_price).abs() > 1.0e-12;
        let unit_changed = !entry.listed_unit.eq_ignore_ascii_case(&new_unit);

        entry.item_name = item_name.chars().take(MAX_MERCHANT_NAME_LEN).collect();
        entry.category = update.category;
        entry.craft_tag = update
            .craft_tag
            .trim()
            .chars()
            .take(MAX_CRAFT_TAG_LEN)
            .collect();
        entry.quantity = update.quantity;
        entry.listed_price = update.listed_price;
        entry.listed_unit = new_unit;
        entry.tab_name = update
            .tab_name
            .trim()
            .chars()
            .take(MAX_TAB_NAME_LEN)
            .collect();
        entry.notes = update
            .notes
            .trim()
            .chars()
            .take(MAX_MERCHANT_NOTES_LEN)
            .collect();

        let eff_rate = entry
            .divine_rate
            .filter(|r| r.is_finite() && *r > 0.0)
            .or_else(|| update.divine_rate.filter(|r| r.is_finite() && *r > 0.0));
        entry.divine_rate = eff_rate;

        if price_changed || unit_changed || entry.listed_price_div.is_none() {
            entry.listed_price_div =
                normalize_to_div(entry.game, entry.listed_price, &entry.listed_unit, eff_rate);
        }
        if update.reset_listed_clock && (price_changed || unit_changed) && entry.is_listed() {
            entry.listed_at = now_secs;
        }
        Ok(())
    }

    /// Removes a merchant entry by `id`, returning it for Undo support.
    pub fn remove_entry(&mut self, id: u64) -> Option<MerchantEntry> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Restores a previously removed entry while preserving newest-first order.
    pub fn restore_entry(&mut self, entry: MerchantEntry) {
        if self.entries.iter().any(|e| e.id == entry.id) {
            return;
        }
        self.entries.push(entry);
        self.entries
            .sort_by(|a, b| b.listed_at.cmp(&a.listed_at).then_with(|| b.id.cmp(&a.id)));
        self.normalize_counters();
    }

    /// Imports completed sales from a trade-history batch atomically, deduplicating by
    /// `external_id` and matching FIFO (oldest) open `Listed` entries with the same item
    /// name and stack quantity when possible.
    ///
    /// Returns `(added_or_matched_count, skipped_duplicates)`.
    ///
    /// # Errors
    /// Returns a validation error without mutating `self` if any imported sale is invalid.
    pub fn import_sales(
        &mut self,
        game: Game,
        realm: Realm,
        league: &str,
        sales: &[ImportedMerchantSale],
        divine_rate: Option<f64>,
        now_secs: i64,
    ) -> Result<(usize, usize), String> {
        let mut staged = self.clone();
        let mut imported = 0usize;
        let mut skipped_dupes = 0usize;

        for sale in sales {
            let already_seen = staged.entries.iter().any(|e| {
                e.game == game
                    && e.realm == realm
                    && e.league == league
                    && e.external_id.as_deref() == Some(sale.external_id.as_str())
            });
            if already_seen {
                skipped_dupes += 1;
                continue;
            }

            // Match FIFO (oldest eligible open listing with matching item name & quantity)
            // so full `item_snapshot` and `listed_at` time-to-sell are preserved accurately.
            let matched_id = staged
                .entries
                .iter()
                .filter(|e| {
                    e.game == game
                        && e.realm == realm
                        && e.league == league
                        && e.is_listed()
                        && e.external_id.is_none()
                        && e.item_name.eq_ignore_ascii_case(&sale.item_name)
                        && (e.quantity - sale.quantity).abs() < 1.0e-6
                        && e.listed_at <= sale.sold_at
                })
                .min_by_key(|e| (e.listed_at, e.id))
                .map(|e| e.id);

            if let Some(target_id) = matched_id
                && let Some(existing) = staged.entries.iter_mut().find(|e| e.id == target_id)
            {
                let eff_rate = divine_rate.or(existing.divine_rate);
                existing.external_id = Some(sale.external_id.clone());
                existing.status = MerchantStatus::Sold {
                    sold_at: sale.sold_at,
                    sold_price: sale.price,
                    sold_unit: sale.unit.clone(),
                    sold_price_div: normalize_to_div(game, sale.price, &sale.unit, eff_rate),
                };
                imported += 1;
                continue;
            }

            staged.add_entry(
                NewMerchantInput {
                    external_id: Some(sale.external_id.clone()),
                    game,
                    realm,
                    league: league.to_owned(),
                    item_name: sale.item_name.clone(),
                    base_type: sale.base_type.clone(),
                    category: sale.category,
                    craft_tag: String::new(),
                    quantity: sale.quantity,
                    listed_price: sale.price,
                    listed_unit: sale.unit.clone(),
                    divine_rate,
                    listed_at: Some(sale.sold_at),
                    tab_name: String::new(),
                    item_snapshot: None,
                    sold: Some((sale.price, sale.unit.clone(), sale.sold_at)),
                    notes: sale.notes.clone(),
                },
                now_secs,
            )?;
            imported += 1;
        }
        *self = staged;
        Ok((imported, skipped_dupes))
    }

    /// Computes sell-through velocity, realized earnings over time, category/craft
    /// breakdown, and stale/over-floor repricing counts for `(game, realm, league)`.
    #[must_use]
    pub fn summarize(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        live_div_rate: Option<f64>,
        now_secs: i64,
        cues_by_id: &HashMap<u64, RepriceCue>,
    ) -> MerchantSummary {
        let mut summary = MerchantSummary::default();
        let mut all_tts: Vec<u64> = Vec::new();
        let mut min_sold_at: Option<i64> = None;
        let mut max_sold_at: Option<i64> = None;
        let mut daily: BTreeMap<String, (usize, f64)> = BTreeMap::new();
        let mut cat_buckets: HashMap<String, BucketAcc> = HashMap::new();
        let mut tag_buckets: HashMap<String, BucketAcc> = HashMap::new();

        for entry in self.entries_for(game, realm, league) {
            let cat_key = entry.category.label().to_owned();
            let cat_acc = cat_buckets.entry(cat_key).or_default();
            let tag_key = (!entry.craft_tag.trim().is_empty()).then(|| entry.craft_tag.clone());

            match &entry.status {
                MerchantStatus::Listed => {
                    summary.listed_count += 1;
                    if let Some(ld) = entry.listed_div(live_div_rate) {
                        summary.listed_value_div += ld;
                    }
                    let cue = cues_by_id.get(&entry.id).copied().unwrap_or_else(|| {
                        evaluate_listing_repricer(
                            entry,
                            now_secs,
                            self.stale_threshold_hours,
                            None,
                            self.floor_drift_pct,
                            live_div_rate,
                        )
                    });
                    if cue.is_stale {
                        summary.stale_count += 1;
                    }
                    if cue.is_above_floor {
                        summary.above_floor_count += 1;
                    }
                    if cue.needs_reprice {
                        summary.needs_reprice_count += 1;
                    }
                    cat_acc.listed += 1;
                    if let Some(ref tk) = tag_key {
                        tag_buckets.entry(tk.clone()).or_default().listed += 1;
                    }
                }
                MerchantStatus::Sold { sold_at, .. } => {
                    summary.sold_count += 1;
                    min_sold_at = Some(min_sold_at.map_or(*sold_at, |m| m.min(*sold_at)));
                    max_sold_at = Some(max_sold_at.map_or(*sold_at, |m| m.max(*sold_at)));
                    let rev = entry.sold_div(live_div_rate).unwrap_or(0.0);
                    summary.total_revenue_div += rev;

                    if let Some(tts) = entry.time_to_sell_secs().filter(|&s| s > 0) {
                        all_tts.push(tts);
                        cat_acc.tts.push(tts);
                        if let Some(ref tk) = tag_key {
                            tag_buckets.entry(tk.clone()).or_default().tts.push(tts);
                        }
                    }

                    let day_key = format_utc_day(*sold_at);
                    let day_slot = daily.entry(day_key).or_insert((0, 0.0));
                    day_slot.0 += 1;
                    day_slot.1 += rev;

                    cat_acc.sold += 1;
                    cat_acc.revenue_div += rev;
                    if let Some(ref tk) = tag_key {
                        let t_acc = tag_buckets.entry(tk.clone()).or_default();
                        t_acc.sold += 1;
                        t_acc.revenue_div += rev;
                    }
                }
                MerchantStatus::Pulled { .. } => {
                    summary.pulled_count += 1;
                    cat_acc.pulled += 1;
                    if let Some(ref tk) = tag_key {
                        tag_buckets.entry(tk.clone()).or_default().pulled += 1;
                    }
                }
            }
        }

        finalize_summary(
            summary,
            &mut all_tts,
            min_sold_at,
            max_sold_at,
            daily,
            cat_buckets,
            tag_buckets,
        )
    }
}

fn clamp_trimmed(raw: &str, max_len: usize) -> String {
    raw.trim().chars().take(max_len).collect()
}

fn build_initial_status(
    game: Game,
    sold: Option<(f64, String, i64)>,
    divine_rate: Option<f64>,
) -> Result<MerchantStatus, String> {
    let Some((sold_price, sold_unit, sold_at)) = sold else {
        return Ok(MerchantStatus::Listed);
    };
    if !sold_price.is_finite() || sold_price < 0.0 {
        return Err("Sold price must be zero or positive.".to_owned());
    }
    let clean_sold_unit = clamp_trimmed(&sold_unit, MAX_MERCHANT_UNIT_LEN);
    if clean_sold_unit.is_empty() {
        return Err("Sold currency unit cannot be empty.".to_owned());
    }
    let sold_price_div = normalize_to_div(game, sold_price, &clean_sold_unit, divine_rate);
    Ok(MerchantStatus::Sold {
        sold_at,
        sold_price,
        sold_unit: clean_sold_unit,
        sold_price_div,
    })
}

fn finalize_summary(
    mut summary: MerchantSummary,
    all_tts: &mut [u64],
    min_sold_at: Option<i64>,
    max_sold_at: Option<i64>,
    daily: BTreeMap<String, (usize, f64)>,
    cat_buckets: HashMap<String, BucketAcc>,
    tag_buckets: HashMap<String, BucketAcc>,
) -> MerchantSummary {
    let total = summary.listed_count + summary.sold_count + summary.pulled_count;
    #[allow(clippy::cast_precision_loss)]
    if total > 0 {
        summary.sell_through_rate = Some(summary.sold_count as f64 / total as f64);
    }
    summary.median_tts_secs = median_u64(all_tts);

    #[allow(clippy::cast_precision_loss)]
    if let (Some(first), Some(last)) = (min_sold_at, max_sold_at)
        && summary.sold_count > 0
    {
        let span_days = (last.saturating_sub(first).max(86_400) as f64) / 86_400.0;
        summary.sales_per_day = Some(summary.sold_count as f64 / span_days);
    }

    let mut earnings: Vec<DailyEarningsPoint> = daily
        .into_iter()
        .map(
            |(day_label, (sold_count, revenue_div))| DailyEarningsPoint {
                day_label,
                sold_count,
                revenue_div,
            },
        )
        .collect();
    if earnings.len() > 14 {
        let drain_n = earnings.len() - 14;
        earnings.drain(0..drain_n);
    }
    summary.earnings_by_day = earnings;
    summary.by_category = finalize_breakdown(cat_buckets);
    summary.by_craft_tag = finalize_breakdown(tag_buckets);
    summary
}

#[derive(Default)]
struct BucketAcc {
    listed: usize,
    sold: usize,
    pulled: usize,
    revenue_div: f64,
    tts: Vec<u64>,
}

fn finalize_breakdown(map: HashMap<String, BucketAcc>) -> Vec<MerchantBreakdownRow> {
    let mut rows: Vec<MerchantBreakdownRow> = map
        .into_iter()
        .map(|(label, mut acc)| {
            let total = acc.listed + acc.sold + acc.pulled;
            #[allow(clippy::cast_precision_loss)]
            let sell_through = (total > 0).then_some(acc.sold as f64 / total as f64);
            MerchantBreakdownRow {
                label,
                listed_count: acc.listed,
                sold_count: acc.sold,
                pulled_count: acc.pulled,
                sell_through,
                revenue_div: acc.revenue_div,
                median_tts_secs: median_u64(&mut acc.tts),
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.revenue_div
            .total_cmp(&a.revenue_div)
            .then_with(|| b.sold_count.cmp(&a.sold_count))
            .then_with(|| a.label.cmp(&b.label))
    });
    rows
}

fn median_u64(values: &mut [u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some(values[mid - 1].midpoint(values[mid]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stash_price_notes_including_fractions_and_canonical_units() {
        assert_eq!(
            parse_stash_price_note("Note: ~b/o 15 divine"),
            Some((15.0, "div".to_owned()))
        );
        assert_eq!(
            parse_stash_price_note("~price 450 chaos"),
            Some((450.0, "c".to_owned()))
        );
        assert_eq!(
            parse_stash_price_note("~b/o 2.5 exalted"),
            Some((2.5, "ex".to_owned()))
        );
        let (frac, unit) = parse_stash_price_note("~b/o 100/20 chaos").expect("fraction note");
        assert!((frac - 5.0).abs() < 1e-6);
        assert_eq!(unit, "c");
        assert_eq!(parse_stash_price_note("random note without price"), None);
    }

    #[test]
    fn parses_trade_history_json_and_dedups_and_matches_open_listing() {
        let raw = r#"{
            "result": [
                {
                    "id": "sale-001",
                    "time": 1700010000,
                    "price": { "amount": 12.5, "currency": "divine" },
                    "item": { "name": "Viper Fang", "typeLine": "Amethyst Ring", "baseType": "Amethyst Ring", "frameType": 2, "fractured": true }
                },
                {
                    "id": "sale-002",
                    "time": "2026-05-02T14:30:00Z",
                    "price": { "amount": 300, "currency": "chaos" },
                    "item": { "typeLine": "Mageblood", "baseType": "Heavy Belt", "frameType": 3 }
                }
            ]
        }"#;
        let sales =
            parse_trade_history_json(raw, 1_700_000_000).expect("should parse trade history");
        assert_eq!(sales.len(), 2);
        assert_eq!(sales[0].external_id, "sale-001");
        assert_eq!(sales[0].item_name, "Viper Fang Amethyst Ring");
        assert_eq!(sales[0].category, MerchantCategory::Crafted);
        assert!((sales[0].price - 12.5).abs() < 1e-6);
        assert_eq!(sales[0].unit, "div");
        assert_eq!(sales[1].category, MerchantCategory::Unique);
        assert_eq!(sales[1].unit, "c");

        let mut store = MerchantStore::default();
        // Pre-list the crafted ring earlier so import matches it and preserves time-to-sell!
        let local_id = store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Viper Fang Amethyst Ring".to_owned(),
                    base_type: "Amethyst Ring".to_owned(),
                    category: MerchantCategory::Crafted,
                    craft_tag: "Harvest".to_owned(),
                    quantity: 1.0,
                    listed_price: 14.0,
                    listed_unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    listed_at: Some(1_700_000_000),
                    tab_name: "Merchant 1".to_owned(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_000_000,
            )
            .unwrap();

        let (imported, dupes) = store
            .import_sales(
                Game::Poe1,
                Realm::Pc,
                "Covens",
                &sales,
                Some(150.0),
                1_700_020_000,
            )
            .unwrap();
        assert_eq!((imported, dupes), (2, 0));
        assert_eq!(store.entries.len(), 2);

        let matched = store.entries.iter().find(|e| e.id == local_id).unwrap();
        assert!(matched.is_sold());
        assert_eq!(matched.time_to_sell_secs(), Some(10_000));
        assert_eq!(matched.craft_tag, "Harvest");

        // Re-importing the same batch deduplicates cleanly.
        let (imp2, dup2) = store
            .import_sales(
                Game::Poe1,
                Realm::Pc,
                "Covens",
                &sales,
                Some(150.0),
                1_700_020_000,
            )
            .unwrap();
        assert_eq!((imp2, dup2), (0, 2));
    }

    #[test]
    fn evaluates_stale_and_floor_drift_repricing_and_sell_through_summary() {
        let mut store = MerchantStore {
            stale_threshold_hours: 24,
            floor_drift_pct: 0.15,
            ..MerchantStore::default()
        };
        let stale_id = store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Ashes of the Stars".to_owned(),
                    base_type: "Onyx Amulet".to_owned(),
                    category: MerchantCategory::Unique,
                    craft_tag: "Boss".to_owned(),
                    quantity: 1.0,
                    listed_price: 20.0,
                    listed_unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    listed_at: Some(1_700_000_000),
                    tab_name: "Sales".to_owned(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_000_000,
            )
            .unwrap();

        let sold_id = store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Nimis".to_owned(),
                    base_type: "Topaz Ring".to_owned(),
                    category: MerchantCategory::Unique,
                    craft_tag: "Boss".to_owned(),
                    quantity: 1.0,
                    listed_price: 45.0,
                    listed_unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    listed_at: Some(1_700_000_000),
                    tab_name: "Sales".to_owned(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_000_000,
            )
            .unwrap();
        store
            .mark_sold(sold_id, 44.0, "div", Some(150.0), 1_700_007_200)
            .unwrap();

        let now = 1_700_100_000; // 100,000s (~27.8h) after listing
        let stale_entry = store.entries.iter().find(|e| e.id == stale_id).unwrap();
        // Floor dropped to 15 div (2250 c at 150 c/div); listed at 20 div = +33.3% above floor.
        let cue = evaluate_listing_repricer(
            stale_entry,
            now,
            store.stale_threshold_hours,
            Some(2_250.0),
            store.floor_drift_pct,
            Some(150.0),
        );
        assert!(cue.is_stale);
        assert!(cue.is_above_floor);
        assert!(cue.needs_reprice);
        assert!((cue.drift_pct.unwrap() - (1.0 / 3.0)).abs() < 1e-6);

        let mut cues = HashMap::new();
        cues.insert(stale_id, cue);
        let sum = store.summarize(Game::Poe1, Realm::Pc, "Covens", Some(150.0), now, &cues);
        assert_eq!(sum.listed_count, 1);
        assert_eq!(sum.sold_count, 1);
        assert_eq!(sum.stale_count, 1);
        assert_eq!(sum.above_floor_count, 1);
        assert_eq!(sum.needs_reprice_count, 1);
        assert!((sum.sell_through_rate.unwrap() - 0.5).abs() < 1e-6);
        assert!((sum.total_revenue_div - 44.0).abs() < 1e-6);
        assert!((sum.listed_value_div - 20.0).abs() < 1e-6);
        assert_eq!(sum.median_tts_secs, Some(7_200));
        assert_eq!(sum.by_category.len(), 1);
        assert_eq!(sum.by_craft_tag.len(), 1);
        assert_eq!(sum.by_craft_tag[0].label, "Boss");
    }

    #[test]
    fn repricer_uses_live_fx_for_both_ask_and_floor_and_rfc3339_rejects_bad_dates() {
        let mut store = MerchantStore::default();
        let id = store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Sacred Orb".to_owned(),
                    base_type: "Sacred Orb".to_owned(),
                    category: MerchantCategory::Currency,
                    craft_tag: String::new(),
                    quantity: 1.0,
                    listed_price: 150.0,
                    listed_unit: "c".to_owned(),
                    divine_rate: Some(150.0), // 1.0 div at listing time
                    listed_at: Some(1_700_000_000),
                    tab_name: String::new(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_000_000,
            )
            .unwrap();
        let entry = store.entries.iter().find(|e| e.id == id).unwrap();
        // Divine doubles to 300 c/div while floor stays at 150 c: drift must be 0%, NOT +100%.
        let cue =
            evaluate_listing_repricer(entry, 1_700_001_000, 24, Some(150.0), 0.15, Some(300.0));
        assert!(!cue.is_above_floor);
        assert!(cue.drift_pct.unwrap().abs() < 1e-9);

        // RFC 3339 validator rejects Feb 31, bad offset, and malformed fractional suffixes.
        assert_eq!(parse_rfc3339_utc("2026-02-31T12:00:00Z"), None);
        assert_eq!(parse_rfc3339_utc("2026-04-31T12:00:00Z"), None);
        assert_eq!(parse_rfc3339_utc("2026-05-01T12:00:00+99:00"), None);
        assert_eq!(parse_rfc3339_utc("2026-05-01T12:00:00123Z"), None);
        assert_eq!(parse_rfc3339_utc("2026-05-01T12:00:00.Z"), None);
        assert!(parse_rfc3339_utc("2024-02-29T12:00:00.500Z").is_some());
        assert_eq!(parse_rfc3339_utc("2025-02-29T12:00:00Z"), None);
    }

    fn sample_listing(name: &str, price: f64, listed_at: i64) -> NewMerchantInput {
        NewMerchantInput {
            external_id: None,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Covens".to_owned(),
            item_name: name.to_owned(),
            base_type: "Heavy Belt".to_owned(),
            category: MerchantCategory::Unique,
            craft_tag: String::new(),
            quantity: 1.0,
            listed_price: price,
            listed_unit: "div".to_owned(),
            divine_rate: Some(150.0),
            listed_at: Some(listed_at),
            tab_name: String::new(),
            item_snapshot: None,
            sold: None,
            notes: String::new(),
        }
    }

    #[test]
    fn import_sales_matches_fifo_and_quantity_and_dedups_shifted_indexless_rows() {
        let mut store = MerchantStore::default();
        let older_id = store
            .add_entry(
                sample_listing("Mageblood", 180.0, 1_700_000_000),
                1_700_000_000,
            )
            .unwrap();
        let newer_id = store
            .add_entry(
                sample_listing("Mageblood", 185.0, 1_700_050_000),
                1_700_050_000,
            )
            .unwrap();

        let batch1 = r#"[
            { "time": 1700060000, "price": { "amount": 180, "currency": "divine" }, "item": { "typeLine": "Mageblood", "frameType": 3 } }
        ]"#;
        let sales1 = parse_trade_history_json(batch1, 1_700_060_000).unwrap();
        let (imp1, _) = store
            .import_sales(
                Game::Poe1,
                Realm::Pc,
                "Covens",
                &sales1,
                Some(150.0),
                1_700_060_000,
            )
            .unwrap();
        assert_eq!(imp1, 1);
        assert!(
            store
                .entries
                .iter()
                .find(|e| e.id == older_id)
                .unwrap()
                .is_sold()
        );
        assert!(
            store
                .entries
                .iter()
                .find(|e| e.id == newer_id)
                .unwrap()
                .is_listed()
        );

        // Prepending a newer indexless sale shifts the old one to index 1, yet dedup must still catch it!
        let batch2 = r#"[
            { "time": 1700070000, "price": { "amount": 5, "currency": "divine" }, "item": { "typeLine": "Nimis", "frameType": 3 } },
            { "time": 1700060000, "price": { "amount": 180, "currency": "divine" }, "item": { "typeLine": "Mageblood", "frameType": 3 } }
        ]"#;
        let sales2 = parse_trade_history_json(batch2, 1_700_070_000).unwrap();
        let (imp2, dup2) = store
            .import_sales(
                Game::Poe1,
                Realm::Pc,
                "Covens",
                &sales2,
                Some(150.0),
                1_700_070_000,
            )
            .unwrap();
        assert_eq!((imp2, dup2), (1, 1));

        // Relisting clears external_id cleanly.
        assert!(store.relist_entry(older_id, 1_700_080_000));
        assert_eq!(
            store
                .entries
                .iter()
                .find(|e| e.id == older_id)
                .unwrap()
                .external_id,
            None
        );
    }
}

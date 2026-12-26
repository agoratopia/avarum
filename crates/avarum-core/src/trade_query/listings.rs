//! Live GGG Trade listing mod comparison, currency normalization, duplicate
//! seller collapsing, and stale/outlier statistical analysis.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item_parser::{ModKind, ParsedItem, ParsedMod};
use crate::price_check::{PriceIndexLookup, PriceIndexResponse};

use super::stat_index::{normalize_mod_template, skip_number};

/// Age threshold past which an underpriced listing is flagged as a suspected
/// stale price-fixer (48 hours).
const STALE_OUTLIER_AGE_SECS: i64 = 48 * 3_600;

/// Fraction of clean median below which a stale listing is flagged as an outlier.
const STALE_OUTLIER_PRICE_RATIO: f64 = 0.50;

fn default_seller_listing_count() -> usize {
    1
}

/// One structured modifier line extracted from a live GGG Trade listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingMod {
    /// Semantic modifier origin (implicit, fractured, explicit, crafted, enchant, etc.).
    pub kind: ModKind,
    /// Display text as returned by GGG Trade API.
    pub text: String,
}

/// Direction of a competing listing's modifier roll relative to the hovered item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaDirection {
    /// Competing listing rolled higher than the hovered item.
    Higher,
    /// Competing listing rolled lower than the hovered item.
    Lower,
    /// Competing listing matched the hovered item's roll.
    Equal,
}

/// Concise numeric roll comparison for a matched listing modifier.
#[derive(Debug, Clone, PartialEq)]
pub struct ModRollDelta {
    /// Listing value minus hovered-item value.
    pub diff: f64,
    /// Compact formatted sign/number label (e.g. `"+5"`, `"-17"`, `"="`).
    pub label: String,
    /// Semantic direction for color styling.
    pub direction: DeltaDirection,
}

/// Competing listing modifier paired with an optional roll delta against the hovered item.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparedListingMod {
    /// Semantic modifier kind (`Fractured`, `Crafted`, `Implicit`, `Explicit`, etc.).
    pub kind: ModKind,
    /// Competing listing modifier text.
    pub text: String,
    /// Numeric delta when the hovered item carries the same modifier template.
    pub delta: Option<ModRollDelta>,
}

/// Equipment defences and weapon DPS extracted from a live GGG Trade listing
/// (`item.extended` / `item.properties`) for competing-item comparison.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListingEquipmentStats {
    /// Listing Armour (Q20-normalized when provided by GGG `extended.ar`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armour: Option<u32>,
    /// Listing Evasion Rating (`extended.ev`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evasion: Option<u32>,
    /// Listing Energy Shield (`extended.es`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_shield: Option<u32>,
    /// Listing Ward (`extended.ward`, PoE 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ward: Option<u32>,
    /// Listing Block Chance percentage (`extended.block`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_chance: Option<u8>,
    /// Listing Spirit (`extended.spirit`, PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spirit: Option<u32>,
    /// Listing Total Weapon DPS (`extended.dps`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dps: Option<f64>,
    /// Listing Physical Weapon DPS (`extended.pdps`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdps: Option<f64>,
    /// Listing Elemental Weapon DPS (`extended.edps`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edps: Option<f64>,
}

impl ListingEquipmentStats {
    /// Returns `true` when no defence or weapon DPS values were populated.
    pub const fn is_empty(&self) -> bool {
        self.armour.is_none()
            && self.evasion.is_none()
            && self.energy_shield.is_none()
            && self.ward.is_none()
            && self.block_chance.is_none()
            && self.spirit.is_none()
            && self.dps.is_none()
            && self.pdps.is_none()
            && self.edps.is_none()
    }
}

/// One normalized live listing returned by GGG's `/api/trade[2]/fetch` endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeListing {
    /// Listing hash ID.
    pub id: String,
    /// Listed price amount in `price_currency`.
    pub price_amount: f64,
    /// GGG currency slug (`"chaos"`, `"divine"`, `"exalted"`, etc.).
    pub price_currency: String,
    /// Price normalized into the league's base unit (`Chaos` or `Exalted`), if convertible.
    pub normalized_base: Option<f64>,
    /// Seller account name.
    pub seller_account: String,
    /// Number of fetched listings collapsed from `seller_account` (`>= 1`).
    #[serde(default = "default_seller_listing_count")]
    pub seller_listing_count: usize,
    /// Listing indexed timestamp (Unix seconds).
    pub indexed_at: i64,
    /// Compact human-readable age (`"4m"`, `"2h"`, `"3d"`).
    pub age_label: String,
    /// Item level of the listed item.
    pub item_level: Option<u16>,
    /// Linked socket count of the listed item (`0` if unlinked / PoE 2).
    pub links: u8,
    /// Whether the listed item is corrupted.
    pub corrupted: bool,
    /// Ready-to-send whisper string from GGG Trade API, if present.
    pub whisper: Option<String>,
    /// Short-lived signed GGG instant-buyout token used by `POST /api/trade[2]/whisper`
    /// to teleport the authenticated game client directly to the seller's hideout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hideout_token: Option<String>,
    /// Short explicit/fractured mod summary lines for competing listing comparison.
    pub key_mods: Vec<String>,
    /// Structured mod lines preserving semantic [`ModKind`] (falls back to `key_mods` when empty).
    #[serde(default)]
    pub mod_details: Vec<ListingMod>,
    /// Optional open/full affix summary inferred from GGG `extended.mods` (e.g. `"Open Prefix"`, `"Full (3P·3S)"`).
    #[serde(default)]
    pub open_affix_hint: Option<String>,
    /// Extracted equipment defences and weapon DPS for competing gear comparisons.
    #[serde(default, skip_serializing_if = "ListingEquipmentStats::is_empty")]
    pub equipment: ListingEquipmentStats,
    /// `true` when listed `>48h` ago at `<50%` of the clean median (likely price-fixer).
    pub suspect_outlier: bool,
}

struct HoveredModEntry {
    kind: ModKind,
    is_header: bool,
    template: String,
    vals: Vec<f64>,
    used: bool,
}

/// Compares a competing [`TradeListing`]'s modifiers against the hovered
/// [`ParsedItem`], computing concise numeric roll deltas (`+5`, `-17`, `=`)
/// wherever a modifier template matches.
pub fn compare_listing_mods(item: &ParsedItem, listing: &TradeListing) -> Vec<ComparedListingMod> {
    let is_legacy_fallback = listing.mod_details.is_empty();
    let source_mods: Vec<(ModKind, &str)> = if is_legacy_fallback {
        listing
            .key_mods
            .iter()
            .map(|t| (ModKind::Explicit, t.as_str()))
            .collect()
    } else {
        listing
            .mod_details
            .iter()
            .map(|m| (m.kind, m.text.as_str()))
            .collect()
    };

    if source_mods.is_empty() {
        return Vec::new();
    }

    let mut hovered: Vec<HoveredModEntry> = item
        .mods
        .iter()
        .filter_map(|m| {
            let vals = parsed_mod_compare_values(m);
            if vals.is_empty() {
                return None;
            }
            let template = normalize_mod_template(strip_mod_origin_tag(&m.text));
            if template.is_empty() {
                return None;
            }
            Some(HoveredModEntry {
                kind: m.kind,
                is_header: matches!(m.kind, ModKind::Implicit | ModKind::Enchant),
                template,
                vals,
                used: false,
            })
        })
        .collect();

    source_mods
        .into_iter()
        .map(|(kind, raw_text)| {
            let clean = strip_mod_origin_tag(raw_text);
            let key = normalize_mod_template(clean);
            let is_header = matches!(kind, ModKind::Implicit | ModKind::Enchant);
            let listing_vals = extract_mod_values(clean);
            let delta = if listing_vals.is_empty() {
                None
            } else {
                let matched_idx = if is_legacy_fallback {
                    hovered
                        .iter()
                        .position(|e| !e.used && e.template == key)
                        .or_else(|| hovered.iter().position(|e| e.template == key))
                } else {
                    hovered
                        .iter()
                        .position(|e| !e.used && e.kind == kind && e.template == key)
                        .or_else(|| {
                            hovered.iter().position(|e| {
                                !e.used && e.is_header == is_header && e.template == key
                            })
                        })
                        .or_else(|| {
                            hovered
                                .iter()
                                .position(|e| e.kind == kind && e.template == key)
                        })
                        .or_else(|| {
                            hovered
                                .iter()
                                .position(|e| e.is_header == is_header && e.template == key)
                        })
                };
                matched_idx.and_then(|idx| {
                    hovered[idx].used = true;
                    let diff = compute_mod_values_diff(&key, &listing_vals, &hovered[idx].vals)?;
                    build_mod_roll_delta(diff)
                })
            };
            ComparedListingMod {
                kind,
                text: raw_text.to_owned(),
                delta,
            }
        })
        .collect()
}

fn compute_mod_values_diff(template: &str, listing: &[f64], hovered: &[f64]) -> Option<f64> {
    if listing.is_empty() || hovered.is_empty() {
        return None;
    }
    if template.contains("# to #") || listing.len() != hovered.len() {
        #[allow(clippy::cast_precision_loss)]
        let l_avg = listing.iter().sum::<f64>() / listing.len() as f64;
        #[allow(clippy::cast_precision_loss)]
        let h_avg = hovered.iter().sum::<f64>() / hovered.len() as f64;
        return Some(l_avg - h_avg);
    }
    let diffs: Vec<f64> = listing
        .iter()
        .zip(hovered.iter())
        .map(|(&l, &h)| l - h)
        .filter(|d| d.abs() >= 1e-9)
        .collect();
    if diffs.is_empty() {
        Some(0.0)
    } else {
        #[allow(clippy::cast_precision_loss)]
        Some(diffs.iter().sum::<f64>() / diffs.len() as f64)
    }
}

fn strip_mod_origin_tag(raw: &str) -> &str {
    let trimmed = raw.trim();
    for suffix in [
        " (implicit)",
        " (fractured)",
        " (crafted)",
        " (enchant)",
        " (desecrated)",
        " (rune)",
        " (scourge)",
    ] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            return stripped.trim_end();
        }
    }
    trimmed
}

fn parsed_mod_compare_values(m: &ParsedMod) -> Vec<f64> {
    if !m.values.is_empty() {
        let valid: Vec<f64> = m.values.iter().copied().filter(|v| v.is_finite()).collect();
        if !valid.is_empty() {
            return valid;
        }
    }
    extract_mod_values(strip_mod_origin_tag(&m.text))
}

fn extract_mod_values(raw: &str) -> Vec<f64> {
    let bytes = raw.as_bytes();
    let mut vals = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let starts_signed = (bytes[i] == b'+' || bytes[i] == b'-')
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
        if starts_signed || bytes[i].is_ascii_digit() {
            let start = i;
            if starts_signed {
                i += 1;
            }
            skip_number(bytes, &mut i);
            if let Ok(v) = raw[start..i].parse::<f64>()
                && v.is_finite()
            {
                vals.push(v);
            }
            continue;
        }
        i += 1;
    }
    vals
}

fn build_mod_roll_delta(diff: f64) -> Option<ModRollDelta> {
    if !diff.is_finite() {
        return None;
    }
    if diff.abs() < 0.05 {
        return Some(ModRollDelta {
            diff: 0.0,
            label: "=".to_owned(),
            direction: DeltaDirection::Equal,
        });
    }
    let abs = diff.abs();
    let mag = if (abs - abs.round()).abs() < 0.05 {
        format!("{:.0}", abs.round())
    } else {
        format!("{abs:.1}").trim_end_matches(".0").to_owned()
    };
    let (direction, label) = if diff > 0.0 {
        (DeltaDirection::Higher, format!("+{mag}"))
    } else {
        (DeltaDirection::Lower, format!("-{mag}"))
    };
    Some(ModRollDelta {
        diff,
        label,
        direction,
    })
}

/// One bucket in the Workbench listing price distribution histogram.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistogramBucket {
    /// Lower bound of this bucket in base currency.
    pub min_base: f64,
    /// Upper bound of this bucket in base currency.
    pub max_base: f64,
    /// Number of listings falling in this bucket.
    pub count: usize,
}

/// Aggregated live Trade API result with outlier flagging and price distribution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListingSummary {
    /// Total matching listings reported by GGG `/search`.
    pub total: u64,
    /// GGG query ID (used for `Open on Trade` and paginating additional fetches).
    pub query_id: String,
    /// Direct browser URL for this search on `pathofexile.com`.
    pub trade_url: String,
    /// Remaining unfetched listing hash IDs (for "Load 10 more" in Workbench).
    pub remaining_ids: Vec<String>,
    /// Fetched and analyzed listings.
    pub listings: Vec<TradeListing>,
    /// Median price in base currency across non-outlier listings.
    pub median_base: Option<f64>,
    /// Fallback median price in the dominant listed currency when `median_base`
    /// is unavailable (for example Divine-priced listings without a server rate).
    #[serde(default)]
    pub native_median_amount: Option<f64>,
    /// GGG currency slug corresponding to `native_median_amount` (`"divine"`, etc.).
    #[serde(default)]
    pub native_median_currency: Option<String>,
    /// Lowest non-outlier price in base currency.
    pub min_clean_base: Option<f64>,
    /// Highest non-outlier price in base currency.
    pub max_clean_base: Option<f64>,
    /// Up to 8 distribution buckets for `PriceHistogramSvg`.
    pub histogram: Vec<HistogramBucket>,
}

/// Builds a lowercase GGG currency slug -> canonical `PriceIndex` lookup key
/// map from `/api/trade[2]/data/static` (`TradeCatalogResponse::currencies`).
pub fn build_currency_lookup_map(
    currencies: &[crate::price_check::TradeCurrencyEntry],
) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(currencies.len());
    for entry in currencies {
        let slug = entry.id.trim().to_ascii_lowercase();
        let text = entry.text.trim();
        if !slug.is_empty() && !text.is_empty() {
            map.insert(slug, crate::price_check::named_lookup_key(text));
        }
    }
    map
}

/// Normalizes a GGG currency slug (`"chaos"`, `"divine"`, `"exalted"`, `"alch"`,
/// `"vaal"`, `"regal"`, `"fuse"`, `"annul"`, `"mirror"`, etc.) into the league's
/// base pricing currency using [`PriceIndexResponse`].
pub fn normalize_trade_price_to_base(
    amount: f64,
    currency: &str,
    game: Game,
    price_index: Option<&PriceIndexResponse>,
) -> Option<f64> {
    normalize_trade_price_impl(amount, currency, game, price_index, None, |idx, key| {
        idx.entries
            .iter()
            .find(|e| e.lookup_key == key)
            .and_then(|e| e.base_value)
    })
}

/// Indexed O(1) counterpart of [`normalize_trade_price_to_base`] using
/// [`PriceIndexLookup`].
pub fn normalize_trade_price_to_base_indexed(
    amount: f64,
    currency: &str,
    game: Game,
    price_index: Option<&PriceIndexLookup>,
) -> Option<f64> {
    normalize_trade_price_to_base_with_currencies(amount, currency, game, price_index, None)
}

/// Indexed O(1) currency normalizer that also consults a `/api/trade[2]/data/static`
/// currency slug map so PoE 2 orbs (`greater-exalted-orb`, `perfect-jewellers-orb`,
/// etc.) and newly added currencies normalize without hardcoded slug tables.
#[allow(clippy::implicit_hasher)]
pub fn normalize_trade_price_to_base_with_currencies(
    amount: f64,
    currency: &str,
    game: Game,
    price_index: Option<&PriceIndexLookup>,
    catalog_currencies: Option<&HashMap<String, String>>,
) -> Option<f64> {
    let response = price_index.map(PriceIndexLookup::response);
    normalize_trade_price_impl(
        amount,
        currency,
        game,
        response,
        catalog_currencies,
        |_idx, key| {
            price_index
                .and_then(|lookup| lookup.find_by_key(key))
                .and_then(|e| e.base_value)
        },
    )
}

fn normalize_trade_price_impl<F>(
    amount: f64,
    currency: &str,
    game: Game,
    price_index: Option<&PriceIndexResponse>,
    catalog_currencies: Option<&HashMap<String, String>>,
    mut find_rate: F,
) -> Option<f64>
where
    F: FnMut(&PriceIndexResponse, &str) -> Option<f64>,
{
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let lower = currency.trim().to_ascii_lowercase();
    let valid_rate = |r: f64| r.is_finite() && r > 0.0;
    let base_is_chaos = price_index.map_or(game == Game::Poe1, |idx| {
        idx.base_unit.eq_ignore_ascii_case("c")
    });
    let base_is_exalted = price_index.map_or(game == Game::Poe2, |idx| {
        idx.base_unit.eq_ignore_ascii_case("ex")
    });

    let rate = match lower.as_str() {
        "chaos" | "chaos-orb" if base_is_chaos => Some(1.0),
        "exalted" | "exalted-orb" if base_is_exalted => Some(1.0),
        "divine" | "divine-orb" => price_index.and_then(|idx| {
            idx.divine_rate
                .filter(|&r| valid_rate(r))
                .or_else(|| find_rate(idx, "item:divine orb").filter(|&r| valid_rate(r)))
        }),
        "exalted" | "exalted-orb" => price_index.and_then(|idx| {
            idx.exalted_rate
                .filter(|&r| valid_rate(r))
                .or_else(|| find_rate(idx, "item:exalted orb").filter(|&r| valid_rate(r)))
        }),
        _ => price_index.and_then(|idx| {
            catalog_currencies
                .and_then(|m| m.get(&lower).map(String::as_str))
                .and_then(|key| find_rate(idx, key).filter(|&r| valid_rate(r)))
                .or_else(|| {
                    currency_slug_to_lookup_key(&lower)
                        .and_then(|key| find_rate(idx, key).filter(|&r| valid_rate(r)))
                })
        }),
    }?;
    let total = amount * rate;
    total.is_finite().then_some(total)
}

fn currency_slug_to_lookup_key(slug: &str) -> Option<&'static str> {
    match slug {
        "chaos" | "chaos-orb" => Some("item:chaos orb"),
        "exalted" | "exalted-orb" => Some("item:exalted orb"),
        "divine" | "divine-orb" => Some("item:divine orb"),
        "alch" | "alchemy" | "orb-of-alchemy" => Some("item:orb of alchemy"),
        "vaal" | "vaal-orb" => Some("item:vaal orb"),
        "regal" | "regal-orb" => Some("item:regal orb"),
        "fuse" | "fusing" | "orb-of-fusing" => Some("item:orb of fusing"),
        "annul" | "annulment" | "orb-of-annulment" => Some("item:orb of annulment"),
        "mirror" | "mirror-of-kalandra" => Some("item:mirror of kalandra"),
        "alt" | "alteration" | "orb-of-alteration" => Some("item:orb of alteration"),
        "chrom" | "chromatic" | "chromatic-orb" => Some("item:chromatic orb"),
        "jew" | "jewellers" | "jewellers-orb" => Some("item:jeweller's orb"),
        "scour" | "scouring" | "orb-of-scouring" => Some("item:orb of scouring"),
        "chance" | "chance-orb" | "orb-of-chance" => Some("item:orb of chance"),
        "blessed" | "blessed-orb" => Some("item:blessed orb"),
        "regret" | "orb-of-regret" => Some("item:orb of regret"),
        "gcp" | "gemcutters-prism" => Some("item:gemcutter's prism"),
        "chisel" | "cartographers-chisel" => Some("item:cartographer's chisel"),
        "aug" | "orb-of-augmentation" => Some("item:orb of augmentation"),
        "transmute" | "orb-of-transmutation" => Some("item:orb of transmutation"),
        "ancient" | "ancient-orb" => Some("item:ancient orb"),
        "harbinger" | "harbingers-orb" => Some("item:harbinger's orb"),
        "horizon" | "orb-of-horizons" => Some("item:orb of horizons"),
        "mirror-shard" => Some("item:mirror shard"),
        "fracturing-orb" => Some("item:fracturing orb"),
        "hinekora" | "hinekoras-lock" => Some("item:hinekora's lock"),
        "veiled-orb" => Some("item:veiled orb"),
        "sacred-orb" => Some("item:sacred orb"),
        "unmaking" | "orb-of-unmaking" => Some("item:orb of unmaking"),
        "orb-of-conflict" => Some("item:orb of conflict"),
        "eldritch-chaos-orb" => Some("item:eldritch chaos orb"),
        "eldritch-exalted-orb" => Some("item:eldritch exalted orb"),
        "eldritch-orb-of-annulment" => Some("item:eldritch orb of annulment"),
        "greater-exalted-orb" => Some("item:greater exalted orb"),
        "perfect-exalted-orb" => Some("item:perfect exalted orb"),
        "greater-chaos-orb" => Some("item:greater chaos orb"),
        "perfect-chaos-orb" => Some("item:perfect chaos orb"),
        "lesser-jewellers-orb" => Some("item:lesser jeweller's orb"),
        "greater-jewellers-orb" => Some("item:greater jeweller's orb"),
        "perfect-jewellers-orb" => Some("item:perfect jeweller's orb"),
        "artificers-orb" => Some("item:artificer's orb"),
        "armourers-scrap" => Some("item:armourer's scrap"),
        "blacksmiths-whetstone" => Some("item:blacksmith's whetstone"),
        "glassblowers-bauble" => Some("item:glassblower's bauble"),
        "arcanists-etcher" => Some("item:arcanist's etcher"),
        _ => None,
    }
}

/// Collapses duplicate listings from the same seller account so a single
/// price-fixer posting many copies counts once in median/histogram statistics
/// and occupies one table row with `seller_listing_count > 1`.
fn collapse_duplicate_sellers(listings: Vec<TradeListing>) -> Vec<TradeListing> {
    let mut out: Vec<TradeListing> = Vec::with_capacity(listings.len());
    let mut seller_idx: HashMap<String, usize> = HashMap::new();

    for mut l in listings {
        l.suspect_outlier = false;
        let count = l.seller_listing_count.max(1);
        l.seller_listing_count = count;
        let key = l.seller_account.trim().to_ascii_lowercase();
        if key.is_empty() || key == "unknown" {
            out.push(l);
            continue;
        }
        if let Some(&idx) = seller_idx.get(&key) {
            let existing = &mut out[idx];
            let next_count = existing.seller_listing_count.saturating_add(count);
            let incoming_cheaper = match (l.normalized_base, existing.normalized_base) {
                (Some(a), Some(b)) => a < b,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => {
                    l.price_currency
                        .eq_ignore_ascii_case(&existing.price_currency)
                        && l.price_amount < existing.price_amount
                }
            };
            if incoming_cheaper {
                *existing = l;
            }
            existing.seller_listing_count = next_count;
        } else {
            seller_idx.insert(key, out.len());
            out.push(l);
        }
    }
    out
}

fn compute_outlier_anchor(priced: &[f64], fresh_priced: &[f64]) -> Option<f64> {
    if priced.len() >= 5 {
        if fresh_priced.len() >= 2 && fresh_priced.len() * 2 >= priced.len() {
            median_of_slice(fresh_priced)
        } else {
            median_of_slice(&priced[3..])
        }
    } else if fresh_priced.len() >= 2 {
        median_of_slice(fresh_priced)
    } else {
        None
    }
}

/// Analyzes fetched [`TradeListing`]s: collapses duplicate same-seller listings,
/// flags stale whisper-only underpriced outliers (`>48h` old, exempting
/// `InstantBuyout` listings with `hideout_token`, and `<50%` of the fresh or
/// untruncated `4..end` consensus median) across both normalized and
/// per-currency unnormalized pools, requires `>= 80%` normalized coverage
/// before emitting `median_base` (otherwise falling back to
/// `dominant_native_median` with currency-prestige tie-breaking), computes
/// clean median and bounds, and builds up to 8 histogram buckets.
#[allow(clippy::too_many_lines)]
pub fn analyze_listings(
    listings: Vec<TradeListing>,
    total: u64,
    query_id: String,
    trade_url: String,
    remaining_ids: Vec<String>,
    now: i64,
) -> ListingSummary {
    let mut listings = collapse_duplicate_sellers(listings);
    let mut priced: Vec<f64> = listings
        .iter()
        .filter_map(|l| l.normalized_base)
        .filter(|&v| v.is_finite() && v > 0.0)
        .collect();
    priced.sort_by(f64::total_cmp);

    let is_stale_whisper = |l: &TradeListing| {
        l.hideout_token.is_none() && now.saturating_sub(l.indexed_at) > STALE_OUTLIER_AGE_SECS
    };

    let mut fresh_priced: Vec<f64> = listings
        .iter()
        .filter(|l| !is_stale_whisper(l))
        .filter_map(|l| l.normalized_base)
        .filter(|&v| v.is_finite() && v > 0.0)
        .collect();
    fresh_priced.sort_by(f64::total_cmp);

    let anchor = compute_outlier_anchor(&priced, &fresh_priced);

    if let Some(ref_median) = anchor {
        for l in &mut listings {
            if is_stale_whisper(l)
                && l.normalized_base
                    .is_some_and(|p| p < ref_median * STALE_OUTLIER_PRICE_RATIO)
            {
                l.suspect_outlier = true;
            }
        }
    }

    // Run per-currency stale-outlier detection for unnormalized listings so
    // `dominant_native_median` also excludes stale price-fixers.
    let mut unnorm_by_cur: HashMap<String, (Vec<f64>, Vec<f64>)> = HashMap::new();
    for l in &listings {
        if l.normalized_base.is_none() && l.price_amount.is_finite() && l.price_amount > 0.0 {
            let slug = l.price_currency.trim().to_ascii_lowercase();
            if !slug.is_empty() {
                let entry = unnorm_by_cur.entry(slug).or_default();
                entry.0.push(l.price_amount);
                if !is_stale_whisper(l) {
                    entry.1.push(l.price_amount);
                }
            }
        }
    }
    let unnorm_anchors: HashMap<String, f64> = unnorm_by_cur
        .into_iter()
        .filter_map(|(slug, (mut all, mut fresh))| {
            all.sort_by(f64::total_cmp);
            fresh.sort_by(f64::total_cmp);
            compute_outlier_anchor(&all, &fresh).map(|v| (slug, v))
        })
        .collect();
    if !unnorm_anchors.is_empty() {
        for l in &mut listings {
            if l.normalized_base.is_none()
                && is_stale_whisper(l)
                && l.price_amount.is_finite()
                && l.price_amount > 0.0
            {
                let slug = l.price_currency.trim().to_ascii_lowercase();
                if let Some(&ref_median) = unnorm_anchors.get(&slug)
                    && l.price_amount < ref_median * STALE_OUTLIER_PRICE_RATIO
                {
                    l.suspect_outlier = true;
                }
            }
        }
    }

    let mut clean: Vec<f64> = listings
        .iter()
        .filter(|l| !l.suspect_outlier)
        .filter_map(|l| l.normalized_base)
        .filter(|&v| v.is_finite() && v > 0.0)
        .collect();
    clean.sort_by(f64::total_cmp);

    let total_clean_priced = listings
        .iter()
        .filter(|l| !l.suspect_outlier && l.price_amount.is_finite() && l.price_amount > 0.0)
        .count();
    // Require at least 80% normalized coverage before reporting a base median so
    // mixed batches (e.g. 5 Chaos + 5 Divine when rates are absent) never silently
    // drop half the market and report the 25th percentile.
    let insufficient_normalization =
        total_clean_priced > 0 && clean.len() * 5 < total_clean_priced * 4;

    let (median_base, native_median_amount, native_median_currency) = if insufficient_normalization
    {
        let (amt, cur) = dominant_native_median(&listings);
        (None, amt, cur)
    } else {
        let med = median_of_slice(&clean);
        if med.is_none() {
            let (amt, cur) = dominant_native_median(&listings);
            (None, amt, cur)
        } else {
            (med, None, None)
        }
    };
    let (min_clean_base, max_clean_base, histogram) = if median_base.is_some() {
        (
            clean.first().copied(),
            clean.last().copied(),
            build_histogram(&clean, 8),
        )
    } else {
        (None, None, Vec::new())
    };

    ListingSummary {
        total,
        query_id,
        trade_url,
        remaining_ids,
        listings,
        median_base,
        native_median_amount,
        native_median_currency,
        min_clean_base,
        max_clean_base,
        histogram,
    }
}

fn native_currency_tie_rank(slug: &str) -> u8 {
    match slug {
        "mirror" | "mirror-of-kalandra" => 4,
        "divine" | "divine-orb" => 3,
        "chaos" | "chaos-orb" => 2,
        "exalted" | "exalted-orb" => 1,
        _ => 0,
    }
}

/// Computes a fallback median in the most frequent listed currency when
/// listings cannot be reliably normalized into the league's base currency.
fn dominant_native_median(listings: &[TradeListing]) -> (Option<f64>, Option<String>) {
    let mut by_currency: HashMap<String, Vec<f64>> = HashMap::new();
    for l in listings {
        if !l.suspect_outlier && l.price_amount.is_finite() && l.price_amount > 0.0 {
            let slug = l.price_currency.trim().to_ascii_lowercase();
            if !slug.is_empty() {
                by_currency.entry(slug).or_default().push(l.price_amount);
            }
        }
    }
    let best = by_currency.into_iter().max_by(|(ca, va), (cb, vb)| {
        va.len()
            .cmp(&vb.len())
            .then_with(|| native_currency_tie_rank(ca).cmp(&native_currency_tie_rank(cb)))
            .then_with(|| cb.cmp(ca))
    });
    match best {
        Some((currency, values)) => (median_of_slice(&values), Some(currency)),
        None => (None, None),
    }
}

fn median_of_slice(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[mid])
    } else {
        Some(f64::midpoint(sorted[mid - 1], sorted[mid]))
    }
}

fn build_histogram(sorted_clean: &[f64], max_buckets: usize) -> Vec<HistogramBucket> {
    if sorted_clean.is_empty() || max_buckets == 0 {
        return Vec::new();
    }
    let lo = sorted_clean[0];
    let hi = sorted_clean[sorted_clean.len() - 1];
    if (hi - lo).abs() < 1.0e-9 {
        return vec![HistogramBucket {
            min_base: lo,
            max_base: hi,
            count: sorted_clean.len(),
        }];
    }
    let n = max_buckets.min(sorted_clean.len()).max(2);
    #[allow(clippy::cast_precision_loss)]
    let width = (hi - lo) / (n as f64);
    let mut counts = vec![0usize; n];
    for &v in sorted_clean {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let idx = (((v - lo) / width).floor() as usize).min(n - 1);
        counts[idx] += 1;
    }
    counts
        .into_iter()
        .enumerate()
        .map(|(i, count)| {
            #[allow(clippy::cast_precision_loss)]
            let min_base = lo + width * (i as f64);
            #[allow(clippy::cast_precision_loss)]
            let max_base = lo + width * ((i + 1) as f64);
            HistogramBucket {
                min_base,
                max_base,
                count,
            }
        })
        .collect()
}

/// Formats a listing age delta (in seconds) into a compact label (`"4m"`, `"2h"`, `"3d"`).
pub fn format_listing_age(age_secs: i64) -> String {
    let secs = age_secs.max(0);
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3_600 {
        return format!("{}m", secs / 60);
    }
    if secs < 86_400 {
        return format!("{}h", secs / 3_600);
    }
    format!("{}d", secs / 86_400)
}

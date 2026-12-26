//! Pure PoE 2 Remnant / Runeshape OCR reward parser, lexicon matcher, and
//! immediate-liquidation pricer.
//!
//! Performs zero I/O so it runs deterministically on Linux and Windows CI and
//! evaluates OCR lines directly against a cached [`PriceIndexLookup`].

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::price_check::{
    PriceIndexEntry, PriceIndexLookup, PriceIndexResponse, normalize_lookup_name,
};

/// Vertical tolerance (`px`) for collapsing duplicate OCR reads of the same visual row.
const SAME_ROW_Y_TOLERANCE_PX: f32 = 16.0;

/// Minimum combined fuzzy similarity required to accept a non-exact OCR match.
const MIN_FUZZY_SCORE: f32 = 0.84;

/// Stash listing count below which an entry is flagged thin.
const THIN_LISTING_THRESHOLD: i64 = 5;

/// Minimum 24-hour volume (in Divine Orbs) for non-exchange entries when volume is reported.
const THIN_VOLUME_THRESHOLD: f64 = 1.0;

/// UI chrome phrases in PoE 2 Remnant / Runeshape windows that must never match an item.
const IGNORED_UI_PHRASES: &[&str] = &[
    "reward",
    "rewards",
    "runeshape",
    "runeshapes",
    "runeshape combinations",
    "remnant",
    "remnants",
    "ezomyte remnant",
    "verisium remnant",
    "invoke",
    "shatter",
    "cancel",
    "confirm",
    "close",
    "slots",
    "empty slot",
    "wave",
    "waves",
    "modifiers",
    "monster modifiers",
    "search",
    "filter",
    "recipes",
    "tome",
    "runeshape tome",
];

/// Broad unweighted category / pool reward phrases that are shown honestly as
/// unpriced rather than matched to a random named item or fabricated EV.
const BUILTIN_POOL_LABELS: &[&str] = &[
    "unique item",
    "unique weapon",
    "unique martial weapon",
    "unique caster weapon",
    "unique armour",
    "unique body armour",
    "unique helmet",
    "unique gloves",
    "unique boots",
    "unique shield",
    "unique buckler",
    "unique quiver",
    "unique focus",
    "unique ring",
    "unique amulet",
    "unique belt",
    "unique jewel",
    "unique flask",
    "unique charm",
    "unique relic",
    "unique tablet",
    "unique talisman",
    "unique jewellery",
    "unique staff",
    "unique quarterstaff",
    "unique wand",
    "unique sceptre",
    "unique bow",
    "unique crossbow",
    "unique spear",
    "unique mace",
    "unique one hand mace",
    "unique two hand mace",
    "unique axe",
    "unique one hand axe",
    "unique two hand axe",
    "unique sword",
    "unique one hand sword",
    "unique two hand sword",
    "unique dagger",
    "unique claw",
    "unique flail",
    "unique trap",
    "very rare unique",
    "very rare unique item",
    "rare unique",
    "rare unique item",
    "random unique",
    "random unique item",
    "high tier unique",
    "high-tier unique",
    "rare item",
    "rare weapon",
    "rare martial weapon",
    "rare caster weapon",
    "rare armour",
    "rare body armour",
    "rare helmet",
    "rare gloves",
    "rare boots",
    "rare shield",
    "rare buckler",
    "rare focus",
    "rare quiver",
    "rare jewellery",
    "rare ring",
    "rare amulet",
    "rare belt",
    "rare jewel",
    "rare charm",
    "rare talisman",
    "rare waystone",
    "rare tablet",
    "valuable currency",
    "currency item",
    "currency items",
    "random currency",
    "random rune",
    "random soul core",
    "random essence",
    "random omen",
    "random catalyst",
    "random distilled emotion",
    "random waystone",
    "random precursor tablet",
    "random gem",
    "random skill gem",
    "random spirit gem",
    "random support gem",
    "random alloy",
];

/// Known PoE 2 item slots and reward categories used to classify generic
/// `"Unique <slot>"`, `"Rare <slot>"`, and `"Random <category>"` pool rewards.
const GENERIC_POOL_SLOTS: &[&str] = &[
    "item",
    "weapon",
    "martial weapon",
    "caster weapon",
    "armour",
    "body armour",
    "helmet",
    "gloves",
    "boots",
    "shield",
    "buckler",
    "focus",
    "quiver",
    "jewellery",
    "ring",
    "amulet",
    "belt",
    "jewel",
    "flask",
    "charm",
    "relic",
    "tablet",
    "precursor tablet",
    "talisman",
    "staff",
    "quarterstaff",
    "wand",
    "sceptre",
    "bow",
    "crossbow",
    "spear",
    "mace",
    "one hand mace",
    "two hand mace",
    "one-hand mace",
    "two-hand mace",
    "one-handed mace",
    "two-handed mace",
    "axe",
    "one hand axe",
    "two hand axe",
    "one-hand axe",
    "two-hand axe",
    "sword",
    "one hand sword",
    "two hand sword",
    "one-hand sword",
    "two-hand sword",
    "dagger",
    "claw",
    "flail",
    "trap",
    "currency",
    "currency item",
    "rune",
    "soul core",
    "essence",
    "omen",
    "catalyst",
    "distilled emotion",
    "waystone",
    "gem",
    "skill gem",
    "spirit gem",
    "support gem",
    "alloy",
];

/// One OCR text line with bounding box coordinates relative to the captured region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrTextLine {
    /// Recognized text string.
    pub text: String,
    /// Left X offset in captured-region pixels.
    pub x: f32,
    /// Top Y offset in captured-region pixels.
    pub y: f32,
    /// Bounding box width in pixels.
    pub width: f32,
    /// Bounding box height in pixels.
    pub height: f32,
}

/// Immediate-liquidation valuation classification for a recognized Remnant reward row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemnantValuation {
    /// Exact named item matched in [`PriceIndexResponse`].
    Priced {
        /// Canonical [`PriceIndexEntry::lookup_key`].
        entry_key: String,
        /// Canonical human-readable item display name.
        display_name: String,
        /// Optional cached icon filename served at `/icons/<file>`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon_file: Option<String>,
        /// Unit liquidation value in the league's base pricing currency (`ex` in PoE 2).
        unit_base: f64,
        /// Total value (`unit_base * quantity`) in base pricing currency.
        total_base: f64,
        /// Total value normalized to Divine Orbs when the league's Divine rate is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_divine: Option<f64>,
        /// `true` when `unit_base` came from Currency Exchange instant-sell bid (`exchange_sell`).
        from_exchange_bid: bool,
        /// `true` when market depth is thin (`listings < 5` or minimal reported volume).
        thin: bool,
        /// `true` when the underlying exchange/ninja snapshot is older than 2 hours.
        stale: bool,
        /// Optional stash listing count from poe.ninja.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listings: Option<i64>,
        /// Optional 24-hour exchange volume in Divine Orbs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volume_24h: Option<f64>,
    },
    /// Broad category or unweighted pool reward (e.g. `"Unique Belt"`).
    UnpricedPool {
        /// Human-readable pool description.
        label: String,
    },
}

/// One parsed, matched, and ranked Remnant reward row produced from OCR lines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricedRemnantRow {
    /// Original raw OCR line text.
    pub raw_text: String,
    /// Parsed reward stack quantity (`>= 1`).
    pub quantity: u32,
    /// Match confidence in `0.0..=1.0` (`1.0` for exact matches).
    pub match_confidence: f32,
    /// Immediate liquidation valuation or unpriced pool marker.
    pub valuation: RemnantValuation,
    /// Top vertical coordinate from the source OCR line in captured-region pixels.
    pub source_y: f32,
    /// Bounding-box height of the source OCR line in captured-region pixels (`0.0` if unavailable).
    #[serde(default)]
    pub source_height: f32,
}

/// Extracted quantity and cleaned item phrase from one raw OCR line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOcrReward {
    /// Parsed stack quantity (`1` when no multiplier prefix/suffix was present).
    pub quantity: u32,
    /// Cleaned display phrase with multiplier and edge chrome stripped.
    pub label: String,
    /// Lowercase canonical form used for matching.
    pub normalized: String,
    /// Extracted gem/item level when present (for example `19` on Uncut Gems).
    pub level: Option<u8>,
}

#[derive(Debug, Clone)]
struct LexiconCandidate<'a> {
    entry: &'a PriceIndexEntry,
    display_name: String,
    unit_base: f64,
    from_exchange_bid: bool,
    thin: bool,
    normalized_name: String,
    ocr_folded_name: String,
    tokens: Vec<String>,
    level: Option<u8>,
}

/// Pre-indexed lexicon derived from a [`PriceIndexResponse`] for fast,
/// deterministic Remnant OCR matching.
#[derive(Debug)]
struct RemnantLexicon<'a> {
    exact: HashMap<String, usize>,
    ocr_folded_exact: HashMap<String, usize>,
    candidates: Vec<LexiconCandidate<'a>>,
    divine_rate: Option<f64>,
}

impl<'a> RemnantLexicon<'a> {
    /// Builds a deduplicated, exact + OCR-folded lookup index over a league's
    /// [`PriceIndexResponse`], preferring Currency Exchange bids over Ninja
    /// fallbacks, preferring base `0%` quality for cut leveled gems, and
    /// inserting all real item names before synthetic aliases.
    fn build(response: &'a PriceIndexResponse) -> Self {
        // Collapse multi-base / multi-variant uniques by normalized display name to
        // their guaranteed uncorrupted floor (minimum positive price), while keeping
        // distinct commodities and leveled cut/uncut gems intact.
        let mut best_by_name: HashMap<String, LexiconCandidate<'a>> = HashMap::new();

        for entry in &response.entries {
            if entry.corrupted {
                continue;
            }
            if entry.links.is_some_and(|l| l >= 5) {
                continue;
            }
            let Some((unit_base, from_exchange_bid)) = immediate_sell_value(entry) else {
                continue;
            };
            let raw_norm = canonicalize_item_phrase(&entry.display_name);
            if raw_norm.len() < 3 {
                continue;
            }
            let name_level = extract_level_from_phrase(&raw_norm);
            let (norm, level, display_name) = match (entry.gem_level, name_level) {
                (Some(lvl), None) if (1..=30).contains(&lvl) => (
                    format!("{raw_norm} (level {lvl})"),
                    Some(lvl),
                    format!("{} (Level {lvl})", entry.display_name),
                ),
                (Some(lvl), Some(_)) if (1..=30).contains(&lvl) => {
                    (raw_norm, Some(lvl), entry.display_name.clone())
                }
                (_, explicit) => (raw_norm, explicit, entry.display_name.clone()),
            };
            let thin = is_entry_thin(entry, from_exchange_bid);
            let ocr_folded_name = fold_ocr_confusables(&norm);
            let tokens = split_tokens(&ocr_folded_name);

            let candidate = LexiconCandidate {
                entry,
                display_name,
                unit_base,
                from_exchange_bid,
                thin,
                normalized_name: norm.clone(),
                ocr_folded_name,
                tokens,
                level,
            };

            match best_by_name.get(&norm) {
                None => {
                    best_by_name.insert(norm, candidate);
                }
                Some(existing) if prefer_lexicon_candidate(&candidate, existing) => {
                    best_by_name.insert(norm, candidate);
                }
                Some(_) => {}
            }
        }

        let mut candidates: Vec<LexiconCandidate<'a>> = best_by_name.into_values().collect();
        candidates.sort_by(|a, b| a.normalized_name.cmp(&b.normalized_name));

        let mut exact = HashMap::with_capacity(candidates.len() * 2);
        let mut ocr_folded_exact = HashMap::with_capacity(candidates.len() * 2);

        // Pass 1: real item names take strict precedence over synthetic singular/plural aliases.
        for (idx, cand) in candidates.iter().enumerate() {
            exact.entry(cand.normalized_name.clone()).or_insert(idx);
            ocr_folded_exact
                .entry(cand.ocr_folded_name.clone())
                .or_insert(idx);
        }

        // Pass 2: synthetic singular/plural and shortened Uncut Gem aliases fill only unoccupied keys.
        for (idx, cand) in candidates.iter().enumerate() {
            if let Some(singular) = singularize_phrase(&cand.normalized_name) {
                exact.entry(singular.clone()).or_insert(idx);
                ocr_folded_exact
                    .entry(fold_ocr_confusables(&singular))
                    .or_insert(idx);
            }
            let plural = pluralize_phrase(&cand.normalized_name);
            exact.entry(plural.clone()).or_insert(idx);
            ocr_folded_exact
                .entry(fold_ocr_confusables(&plural))
                .or_insert(idx);
            if let Some(short_gem) = cand.normalized_name.strip_prefix("uncut ") {
                exact.entry(short_gem.to_owned()).or_insert(idx);
                ocr_folded_exact
                    .entry(fold_ocr_confusables(short_gem))
                    .or_insert(idx);
            }
        }

        Self {
            exact,
            ocr_folded_exact,
            candidates,
            divine_rate: response.divine_rate.filter(|&r| r.is_finite() && r > 0.0),
        }
    }

    /// Resolves one parsed OCR reward line against exact, OCR-folded, and
    /// fuzzy lexicon candidates while enforcing strict Uncut Gem level parity.
    fn match_reward(&self, parsed: &ParsedOcrReward) -> Option<(&LexiconCandidate<'a>, f32)> {
        if let Some(&idx) = self.exact.get(&parsed.normalized) {
            return Some((&self.candidates[idx], 1.0));
        }
        if let Some(sing) = singularize_phrase(&parsed.normalized)
            && let Some(&idx) = self.exact.get(&sing)
        {
            return Some((&self.candidates[idx], 1.0));
        }

        let folded = fold_ocr_confusables(&parsed.normalized);
        if let Some(&idx) = self.ocr_folded_exact.get(&folded) {
            return Some((&self.candidates[idx], 0.98));
        }
        if let Some(sing_folded) = singularize_phrase(&folded)
            && let Some(&idx) = self.ocr_folded_exact.get(&sing_folded)
        {
            return Some((&self.candidates[idx], 0.98));
        }

        let query_tokens = split_tokens(&folded);
        if query_tokens.is_empty() {
            return None;
        }
        let query_len = folded.chars().count();
        let query_sing = singularize_phrase(&folded);
        let query_sing_tokens = query_sing.as_deref().map(split_tokens);

        let mut best: Option<(usize, f32)> = None;
        for (idx, cand) in self.candidates.iter().enumerate() {
            // Never cross-match distinct explicit levels (e.g. Level 18 vs Level 19 Uncut Gem).
            if parsed.level.is_some() && cand.level != parsed.level {
                continue;
            }
            if parsed.level.is_none() && cand.level.is_some() {
                continue;
            }

            let cand_len = cand.ocr_folded_name.chars().count();
            if cand_len == 0 {
                continue;
            }
            let min_len = query_len.min(cand_len);
            let max_len = query_len.max(cand_len);
            if min_len * 3 < max_len * 2 {
                continue;
            }

            let mut score =
                combined_similarity(&folded, &query_tokens, &cand.ocr_folded_name, &cand.tokens);
            if let (Some(qs), Some(qt)) = (query_sing.as_deref(), query_sing_tokens.as_deref()) {
                score = score.max(combined_similarity(
                    qs,
                    qt,
                    &cand.ocr_folded_name,
                    &cand.tokens,
                ));
            }

            if score >= MIN_FUZZY_SCORE {
                let is_better = best.is_none_or(|(best_idx, best_score)| {
                    score > best_score + 1e-4
                        || ((score - best_score).abs() <= 1e-4
                            && self.candidates[idx].normalized_name
                                < self.candidates[best_idx].normalized_name)
                });
                if is_better {
                    best = Some((idx, score));
                }
            }
        }

        best.map(|(idx, score)| (&self.candidates[idx], score))
    }
}

/// Evaluates raw OCR lines from a PoE 2 Remnant / Runeshape window against `index`
/// and returns deduplicated rows ranked by immediate liquidation value.
///
/// Ranking order:
/// 1. Liquid priced items descending by `total_base`.
/// 2. Thin priced items descending by `total_base`.
/// 3. Unpriced category/pool rewards ordered top-to-bottom (`source_y`).
pub fn price_remnant_ocr_lines(
    lines: &[OcrTextLine],
    index: &PriceIndexLookup,
    extra_pool_labels: &[&str],
) -> Vec<PricedRemnantRow> {
    price_remnant_ocr_lines_from_response(lines, index.response(), extra_pool_labels)
}

/// Evaluates raw OCR lines directly against a [`PriceIndexResponse`].
pub fn price_remnant_ocr_lines_from_response(
    lines: &[OcrTextLine],
    response: &PriceIndexResponse,
    extra_pool_labels: &[&str],
) -> Vec<PricedRemnantRow> {
    let lexicon = RemnantLexicon::build(response);
    let extra_pools: Vec<String> = extra_pool_labels
        .iter()
        .map(|s| canonicalize_item_phrase(s))
        .filter(|s| !s.is_empty())
        .collect();

    let mut priced_rows: Vec<(String, u32, PricedRemnantRow)> = Vec::new();
    let mut pool_rows: Vec<(String, u32, PricedRemnantRow)> = Vec::new();

    for line in lines {
        let Some(parsed) = parse_ocr_reward_line(&line.text) else {
            continue;
        };

        if let Some(pool_label) = match_pool_label(&parsed, &extra_pools) {
            push_pool_row(&mut pool_rows, line, parsed.quantity, pool_label);
            continue;
        }

        let matched = lexicon.match_reward(&parsed);
        let Some((cand, confidence)) = matched else {
            if is_unleveled_generic_gem_pool(&parsed) {
                push_pool_row(&mut pool_rows, line, parsed.quantity, parsed.label.clone());
            }
            continue;
        };

        let total_base = cand.unit_base * f64::from(parsed.quantity);
        let total_divine = lexicon.divine_rate.map(|dr| total_base / dr);
        let entry_key = cand.entry.lookup_key.clone();
        let row = PricedRemnantRow {
            raw_text: line.text.trim().to_owned(),
            quantity: parsed.quantity,
            match_confidence: confidence,
            valuation: RemnantValuation::Priced {
                entry_key: entry_key.clone(),
                display_name: cand.display_name.clone(),
                icon_file: cand.entry.icon_file.clone(),
                unit_base: cand.unit_base,
                total_base,
                total_divine,
                from_exchange_bid: cand.from_exchange_bid,
                thin: cand.thin,
                stale: cand.entry.stale,
                listings: cand.entry.listings,
                volume_24h: cand.entry.volume_24h,
            },
            source_y: line.y,
            source_height: line.height,
        };

        if let Some((_, _, existing)) = priced_rows.iter_mut().find(|(k, q, r)| {
            *k == entry_key
                && *q == parsed.quantity
                && (r.source_y - row.source_y).abs() <= SAME_ROW_Y_TOLERANCE_PX
        }) {
            if row.match_confidence > existing.match_confidence {
                *existing = row;
            }
        } else {
            priced_rows.push((entry_key, parsed.quantity, row));
        }
    }

    let mut rows: Vec<PricedRemnantRow> = priced_rows
        .into_iter()
        .map(|(_, _, r)| r)
        .chain(pool_rows.into_iter().map(|(_, _, r)| r))
        .collect();

    rows.sort_by(compare_remnant_rows);
    rows
}

/// Inserts an `UnpricedPool` row unless an identical pool/quantity already sits
/// within [`SAME_ROW_Y_TOLERANCE_PX`] vertically.
fn push_pool_row(
    pool_rows: &mut Vec<(String, u32, PricedRemnantRow)>,
    line: &OcrTextLine,
    quantity: u32,
    label: String,
) {
    let norm_key = normalize_lookup_name(&label);
    let same_row = pool_rows.iter().any(|(k, q, r)| {
        *k == norm_key && *q == quantity && (r.source_y - line.y).abs() <= SAME_ROW_Y_TOLERANCE_PX
    });
    if !same_row {
        pool_rows.push((
            norm_key,
            quantity,
            PricedRemnantRow {
                raw_text: line.text.trim().to_owned(),
                quantity,
                match_confidence: 1.0,
                valuation: RemnantValuation::UnpricedPool { label },
                source_y: line.y,
                source_height: line.height,
            },
        ));
    }
}

/// Parses one raw OCR line into a stack quantity and normalized item label,
/// returning `None` for empty strings, pure numbers, short noise, or UI chrome.
pub fn parse_ocr_reward_line(raw: &str) -> Option<ParsedOcrReward> {
    let cleaned_raw = sanitize_edges(raw);
    if cleaned_raw.len() < 4 {
        return None;
    }

    let (quantity, remainder) = extract_quantity(&cleaned_raw);
    let label = sanitize_edges(&remainder);
    if label.chars().filter(char::is_ascii_alphabetic).count() < 4 {
        return None;
    }

    let normalized = canonicalize_item_phrase(&label);
    if normalized.len() < 4 || is_ignored_ui_phrase(&normalized) {
        return None;
    }

    let level = extract_level_from_phrase(&normalized);
    Some(ParsedOcrReward {
        quantity,
        label,
        normalized,
        level,
    })
}

/// Chooses whether `candidate` supersedes `existing` for the same canonical key:
/// lowest quality (`0q`) wins for leveled `SkillGem`s, Exchange bids win over
/// stash fallbacks, multi-base uniques take their guaranteed floor, else highest listings.
fn prefer_lexicon_candidate(
    candidate: &LexiconCandidate<'_>,
    existing: &LexiconCandidate<'_>,
) -> bool {
    let cand_q = candidate.entry.gem_quality.unwrap_or(0);
    let exist_q = existing.entry.gem_quality.unwrap_or(0);
    if candidate.entry.gem_level.is_some()
        && existing.entry.gem_level.is_some()
        && cand_q != exist_q
    {
        cand_q < exist_q
    } else if candidate.from_exchange_bid != existing.from_exchange_bid {
        candidate.from_exchange_bid
    } else if candidate.entry.lookup_key.starts_with("unique:")
        && existing.entry.lookup_key.starts_with("unique:")
    {
        candidate.unit_base < existing.unit_base
    } else {
        candidate.entry.listings.unwrap_or(0) > existing.entry.listings.unwrap_or(0)
    }
}

fn immediate_sell_value(entry: &PriceIndexEntry) -> Option<(f64, bool)> {
    if let Some(bid) = entry.exchange_sell.filter(|&v| v.is_finite() && v > 0.0) {
        return Some((bid, true));
    }
    entry
        .base_value
        .filter(|&v| v.is_finite() && v > 0.0)
        .map(|v| (v, false))
}

fn is_entry_thin(entry: &PriceIndexEntry, from_exchange_bid: bool) -> bool {
    if from_exchange_bid && let Some(v) = entry.volume_24h.filter(|v| v.is_finite()) {
        return v < THIN_VOLUME_THRESHOLD;
    }
    if entry.listings.is_some_and(|n| n < THIN_LISTING_THRESHOLD) {
        return true;
    }
    if entry
        .volume_24h
        .is_some_and(|v| v.is_finite() && v < THIN_VOLUME_THRESHOLD)
    {
        return true;
    }
    false
}

fn compare_remnant_rows(a: &PricedRemnantRow, b: &PricedRemnantRow) -> std::cmp::Ordering {
    let rank_bucket = |row: &PricedRemnantRow| match &row.valuation {
        RemnantValuation::Priced { thin: false, .. } => 0u8,
        RemnantValuation::Priced { thin: true, .. } => 1u8,
        RemnantValuation::UnpricedPool { .. } => 2u8,
    };

    rank_bucket(a)
        .cmp(&rank_bucket(b))
        .then_with(|| match (&a.valuation, &b.valuation) {
            (
                RemnantValuation::Priced {
                    total_base: ta,
                    display_name: na,
                    ..
                },
                RemnantValuation::Priced {
                    total_base: tb,
                    display_name: nb,
                    ..
                },
            ) => tb.total_cmp(ta).then_with(|| na.cmp(nb)),
            (
                RemnantValuation::UnpricedPool { label: la },
                RemnantValuation::UnpricedPool { label: lb },
            ) => a.source_y.total_cmp(&b.source_y).then_with(|| la.cmp(lb)),
            _ => std::cmp::Ordering::Equal,
        })
}

fn sanitize_edges(raw: &str) -> String {
    let replaced = raw
        .replace(['\u{2018}', '\u{2019}', '`'], "'")
        .replace(['\u{00d7}', '\u{2715}'], "x")
        .replace(['\u{2022}', '\u{00b7}', '\u{2013}', '\u{2014}'], " ");
    let trimmed = replaced.trim().trim_matches(|c: char| {
        matches!(
            c,
            ':' | ';' | '.' | ',' | '[' | ']' | '{' | '}' | '|' | '-' | '_' | '*' | '/' | '\\'
        )
    });
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts a leading (`3x Item`, `x3 Item`, `3 Item`), OCR-garbled `1x`
/// (`Ix Item`), rune-icon-prefixed (`o 2x Item`), or trailing (`Item x3`)
/// stack multiplier from a sanitized OCR line, defaulting to `1`.
fn extract_quantity(s: &str) -> (u32, String) {
    if let Some((qty, rest)) = extract_leading_quantity(s) {
        return (qty, rest);
    }

    // Rune-icon OCR prefix before an explicit `<qty>x ` marker (e.g. `o 2x Divine Orb`).
    let mut prefix_tokens = 0usize;
    let mut cursor = s;
    while prefix_tokens < 2 {
        let Some(ws) = cursor.find(char::is_whitespace) else {
            break;
        };
        let tok = &cursor[..ws];
        if tok.chars().count() > 2
            || tok.eq_ignore_ascii_case("of")
            || tok.eq_ignore_ascii_case("in")
            || tok.eq_ignore_ascii_case("to")
        {
            break;
        }
        let next = cursor[ws..].trim_start();
        if let Some((qty, rest)) = extract_leading_x_quantity(next) {
            return (qty, rest);
        }
        prefix_tokens += 1;
        cursor = next;
    }

    // Trailing quantity: `Exalted Orb x3`, `Divine Orb x 2`.
    if let Some(pos) = s.rfind(['x', 'X'])
        && pos > 2
        && s.as_bytes()[pos - 1].is_ascii_whitespace()
    {
        let trailing = s[pos + 1..].trim();
        if (1..=3).contains(&trailing.len())
            && trailing.bytes().all(|b| b.is_ascii_digit())
            && let Ok(qty) = trailing.parse::<u32>()
            && qty > 0
        {
            return (qty, s[..pos].trim_end().to_owned());
        }
    }

    (1, s.to_owned())
}

fn extract_leading_x_quantity(s: &str) -> Option<(u32, String)> {
    // Leading numeric quantity with `x`: `3x Exalted Orb`, `10 x Divine Orb`.
    let bytes = s.as_bytes();
    let digit_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=3).contains(&digit_end) {
        let rest_after_digits = s[digit_end..].trim_start();
        if let Some(after_x) = rest_after_digits
            .strip_prefix('x')
            .or_else(|| rest_after_digits.strip_prefix('X'))
            && after_x.starts_with(char::is_whitespace)
            && let Ok(qty) = s[..digit_end].parse::<u32>()
            && qty > 0
        {
            return Some((qty, after_x.trim_start().to_owned()));
        }
    }

    // Leading `x3 Exalted Orb` or `X 3 Exalted Orb`.
    if let Some(after_x) = s.strip_prefix('x').or_else(|| s.strip_prefix('X')) {
        let trimmed = after_x.trim_start();
        let d_end = trimmed
            .as_bytes()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if (1..=3).contains(&d_end)
            && trimmed[d_end..].starts_with(char::is_whitespace)
            && let Ok(qty) = trimmed[..d_end].parse::<u32>()
            && qty > 0
        {
            return Some((qty, trimmed[d_end..].trim_start().to_owned()));
        }
    }

    // Common Fontin OCR misreads of `1x`: `Ix`, `lx`, `Lx`, `|x`.
    if let Some(first_tok_end) = s.find(char::is_whitespace) {
        let first_tok = &s[..first_tok_end];
        if matches!(
            first_tok,
            "Ix" | "IX" | "lx" | "lX" | "Lx" | "LX" | "ix" | "|x" | "!x"
        ) {
            return Some((1, s[first_tok_end..].trim_start().to_owned()));
        }
    }

    None
}

fn extract_leading_quantity(s: &str) -> Option<(u32, String)> {
    if let Some(hit) = extract_leading_x_quantity(s) {
        return Some(hit);
    }

    // Bare leading count: `2 Divine Orbs`, `3 Exalted Orbs` (skip UI counters like `7 Slots`).
    let digit_end = s
        .as_bytes()
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if (1..=3).contains(&digit_end)
        && s[digit_end..].starts_with(char::is_whitespace)
        && let Ok(qty) = s[..digit_end].parse::<u32>()
        && qty > 0
    {
        let rest = s[digit_end..].trim_start();
        let next_word = rest
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_ui_counter = matches!(
            next_word.as_str(),
            "slot" | "slots" | "wave" | "waves" | "tier" | "level" | "lvl" | "lv"
        );
        if !is_ui_counter && rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return Some((qty, rest.to_owned()));
        }
    }

    None
}

fn canonicalize_item_phrase(raw: &str) -> String {
    let base = normalize_lookup_name(&sanitize_edges(raw));
    normalize_leveled_phrase(&base)
}

/// Identifies a canonical PoE 2 Uncut Gem family even with Fontin OCR confusables.
fn detect_uncut_gem_kind(norm: &str) -> Option<&'static str> {
    let folded = fold_ocr_confusables(norm);
    [
        ("uncut skill gem", "uncut skiii gem"),
        ("uncut spirit gem", "uncut spirit gem"),
        ("uncut support gem", "uncut support gem"),
    ]
    .into_iter()
    .find(|(plain, fold_pat)| norm.contains(plain) || folded.contains(fold_pat))
    .map(|(plain, _)| plain)
}

/// Returns `true` when `word` is a level keyword (`level`, `lvl`, `lv`, or
/// OCR-confused `leve1`/`1evel`/`lv1`), optionally accepting `tier`.
fn is_level_keyword(word: &str, allow_tier: bool) -> bool {
    if matches!(word, "level" | "lvl" | "lv") {
        return true;
    }
    if allow_tier && word == "tier" {
        return true;
    }
    let folded = fold_ocr_confusables(word);
    matches!(folded.as_str(), "ievei" | "ivi" | "iv")
}

/// Parses an inline glued level token such as `level19`, `lvl20`, `lv19`, or `tier3`.
fn parse_glued_level_token(word: &str, allow_tier: bool) -> Option<u8> {
    let prefixes: &[&str] = if allow_tier {
        &["level", "lvl", "lv", "tier"]
    } else {
        &["level", "lvl", "lv"]
    };
    let folded = fold_ocr_confusables(word);
    let folded_prefixes: &[&str] = if allow_tier {
        &["ievei", "ivi", "iv", "tier"]
    } else {
        &["ievei", "ivi", "iv"]
    };
    for &prefix in prefixes {
        if let Some(rest) = word.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = rest.parse::<u8>()
            && (1..=30).contains(&n)
        {
            return Some(n);
        }
    }
    for &prefix in folded_prefixes {
        if let Some(rest) = folded.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = rest.parse::<u8>()
            && (1..=30).contains(&n)
        {
            return Some(n);
        }
    }
    None
}

/// Normalizes Uncut Gem and leveled cut Skill Gem orderings (`"level 19 uncut skill gem"`,
/// `"uncut skill gem 20"`, `"uncut support gem (tier 3)"`, `"level 20 detonate living"`,
/// `"detonate living lv 20"`) into the canonical `"<name> (level N)"` form.
fn normalize_leveled_phrase(norm: &str) -> String {
    if let Some(gem_kind) = detect_uncut_gem_kind(norm) {
        return if let Some(lvl) = extract_level_with_options(norm, true, true) {
            format!("{gem_kind} (level {lvl})")
        } else {
            gem_kind.to_owned()
        };
    }

    let cleaned = norm.replace(['(', ')', ',', ':'], " ");
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.is_empty() {
        return norm.to_owned();
    }

    let is_gem_phrase = words.contains(&"gem");
    let allow_tier = is_gem_phrase;

    let mut level: Option<u8> = None;
    let mut kept: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0usize;
    while i < words.len() {
        if level.is_none()
            && i + 1 < words.len()
            && is_level_keyword(words[i], allow_tier)
            && let Ok(n) = words[i + 1].parse::<u8>()
            && (1..=30).contains(&n)
        {
            level = Some(n);
            i += 2;
            continue;
        }
        if level.is_none()
            && let Some(n) = parse_glued_level_token(words[i], allow_tier)
        {
            level = Some(n);
            i += 1;
            continue;
        }
        kept.push(words[i]);
        i += 1;
    }

    // Trailing bare level on generic gem slots (`"skill gem 20"`, `"Skil1 Gem 20"`, `"support gem (3)"`).
    if level.is_none()
        && is_gem_phrase
        && kept.len() >= 3
        && let Some(last) = kept.last().copied()
        && let Ok(n) = last.parse::<u8>()
        && (1..=30).contains(&n)
    {
        let base_candidate = kept[..kept.len() - 1].join(" ");
        let canonical_base = match fold_ocr_confusables(&base_candidate).as_str() {
            "skiii gem" => Some("skill gem"),
            "spirit gem" => Some("spirit gem"),
            "support gem" => Some("support gem"),
            _ => None,
        };
        if let Some(canon) = canonical_base {
            return format!("{canon} (level {n})");
        }
    }

    let Some(lvl) = level else {
        return norm.to_owned();
    };
    if kept.is_empty() {
        return norm.to_owned();
    }
    let base = kept.join(" ");
    format!("{base} (level {lvl})")
}

/// Extracts an explicit gem/item level (`1..=30`) from a canonicalized phrase.
fn extract_level_from_phrase(norm: &str) -> Option<u8> {
    let allow_tier = norm.contains("gem");
    extract_level_with_options(norm, allow_tier, allow_tier)
}

fn extract_level_with_options(
    norm: &str,
    allow_tier: bool,
    allow_trailing_bare: bool,
) -> Option<u8> {
    let cleaned = norm.replace(['(', ')', ',', ':'], " ");
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    for pair in words.windows(2) {
        if is_level_keyword(pair[0], allow_tier)
            && let Ok(n) = pair[1].parse::<u8>()
            && (1..=30).contains(&n)
        {
            return Some(n);
        }
    }
    for word in &words {
        if let Some(n) = parse_glued_level_token(word, allow_tier) {
            return Some(n);
        }
    }
    if allow_trailing_bare
        && words.len() >= 2
        && let Some(last) = words.last().copied()
        && let Ok(n) = last.parse::<u8>()
        && (1..=30).contains(&n)
    {
        return Some(n);
    }
    None
}

fn is_unleveled_generic_gem_pool(parsed: &ParsedOcrReward) -> bool {
    parsed.level.is_none()
        && matches!(
            parsed.normalized.as_str(),
            "uncut skill gem"
                | "uncut spirit gem"
                | "uncut support gem"
                | "skill gem"
                | "spirit gem"
                | "support gem"
        )
}

fn is_ignored_ui_phrase(norm: &str) -> bool {
    if IGNORED_UI_PHRASES.contains(&norm) {
        return true;
    }
    // Reject wave headers (`wave 3`, `4 slots`, `area level 79`).
    let words: Vec<&str> = norm.split_whitespace().collect();
    words.len() == 2
        && (matches!(words[0], "wave" | "slot" | "slots" | "tier" | "level")
            && words[1].bytes().all(|b| b.is_ascii_digit())
            || matches!(words[1], "slot" | "slots" | "wave" | "waves")
                && words[0].bytes().all(|b| b.is_ascii_digit()))
}

/// Matches generic unweighted reward categories (such as `"Unique Belt"` or
/// `"Very Rare Unique Item"`), applying OCR-confusable folding and slot-pattern
/// matching so Fontin misreads never fall through to fuzzy single-item matching.
fn match_pool_label(parsed: &ParsedOcrReward, extra_pools: &[String]) -> Option<String> {
    let norm = &parsed.normalized;
    let folded = fold_ocr_confusables(norm);
    let matches_any = |candidate: &str, candidate_folded: &str| {
        BUILTIN_POOL_LABELS
            .iter()
            .any(|&p| p == candidate || fold_ocr_confusables(p) == candidate_folded)
            || extra_pools
                .iter()
                .any(|p| p == candidate || fold_ocr_confusables(p) == candidate_folded)
            || is_generic_pool_pattern(candidate, candidate_folded)
    };
    if matches_any(norm, &folded) {
        return Some(parsed.label.clone());
    }
    if let Some(sing) = singularize_phrase(norm)
        && matches_any(&sing, &fold_ocr_confusables(&sing))
    {
        return Some(parsed.label.clone());
    }
    None
}

fn is_generic_pool_pattern(norm: &str, folded: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "very rare unique ",
        "rare unique ",
        "random unique ",
        "high tier unique ",
        "high-tier unique ",
        "unique ",
        "rare ",
        "random ",
    ];
    for &prefix in PREFIXES {
        let rest_opt = norm
            .strip_prefix(prefix)
            .map(|r| (r.to_owned(), fold_ocr_confusables(r)))
            .or_else(|| {
                let fp = fold_ocr_confusables(prefix);
                folded
                    .strip_prefix(&fp)
                    .map(|r| (r.to_owned(), r.to_owned()))
            });
        let Some((rest, rest_folded)) = rest_opt else {
            continue;
        };
        let rest_sing = singularize_phrase(&rest);
        let rest_sing_folded = rest_sing.as_deref().map(fold_ocr_confusables);
        if GENERIC_POOL_SLOTS.iter().any(|&slot| {
            let sf = fold_ocr_confusables(slot);
            slot == rest
                || sf == rest_folded
                || rest_sing.as_deref() == Some(slot)
                || rest_sing_folded.as_deref() == Some(sf.as_str())
        }) {
            return true;
        }
    }
    false
}

/// Folds common Fontin OCR confusions (`0` -> `o`, `1`/`l` -> `i` when
/// embedded inside alphabetic words, apostrophe drops) for comparison only.
fn fold_ocr_confusables(norm: &str) -> String {
    let chars: Vec<char> = norm.chars().collect();
    let mut out = String::with_capacity(norm.len());
    for (i, &ch) in chars.iter().enumerate() {
        let prev_alpha = i > 0 && chars[i - 1].is_ascii_alphabetic();
        let next_alpha = i + 1 < chars.len() && chars[i + 1].is_ascii_alphabetic();
        let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
        let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
        let in_word = prev_alpha || next_alpha;
        let in_number = prev_digit || next_digit;
        match ch {
            '0' if in_word && !in_number => out.push('o'),
            '1' if in_word && !in_number => out.push('i'),
            'l' if in_word => out.push('i'),
            '\'' => {}
            other => out.push(other),
        }
    }
    out
}

fn singularize_phrase(norm: &str) -> Option<String> {
    if norm.len() > 4 && norm.ends_with('s') && !norm.ends_with("ss") && !norm.ends_with("us") {
        Some(norm[..norm.len() - 1].to_owned())
    } else {
        None
    }
}

fn pluralize_phrase(norm: &str) -> String {
    if norm.ends_with('s') {
        norm.to_owned()
    } else {
        format!("{norm}s")
    }
}

fn split_tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Blends full-string Damerau-Levenshtein similarity (`70%`) with symmetric
/// token-level similarity (`30%`) for multi-word item names.
fn combined_similarity(a: &str, a_tokens: &[String], b: &str, b_tokens: &[String]) -> f32 {
    let lev = normalized_levenshtein(a, b);
    if a_tokens.len() <= 1 && b_tokens.len() <= 1 {
        return lev;
    }
    let soft_tok = soft_token_similarity(a_tokens, b_tokens);
    0.70 * lev + 0.30 * soft_tok
}

/// Computes symmetric average best-token Damerau-Levenshtein similarity in `[0.0, 1.0]`.
fn soft_token_similarity(a: &[String], b: &[String]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let avg_best = |src: &[String], dst: &[String]| -> f32 {
        let sum: f32 = src
            .iter()
            .map(|s| {
                dst.iter()
                    .map(|d| normalized_levenshtein(s, d))
                    .fold(0.0_f32, f32::max)
            })
            .sum();
        #[allow(clippy::cast_precision_loss)]
        let denom = src.len() as f32;
        sum / denom
    };
    f32::midpoint(avg_best(a, b), avg_best(b, a))
}

/// Computes normalized restricted Damerau-Levenshtein similarity in `[0.0, 1.0]`
/// where adjacent transpositions count as a single edit.
fn normalized_levenshtein(a: &str, b: &str) -> f32 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let max_len = a_chars.len().max(b_chars.len());
    if max_len == 0 {
        return 1.0;
    }

    let b_len = b_chars.len();
    let mut prev_prev = vec![0usize; b_len + 1];
    let mut prev: Vec<usize> = (0..=b_len).collect();
    let mut curr = vec![0usize; b_len + 1];

    for (i, &ac) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            let mut val = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
            if i > 0 && j > 0 && ac == b_chars[j - 1] && a_chars[i - 1] == bc {
                val = val.min(prev_prev[j - 1] + 1);
            }
            curr[j + 1] = val;
        }
        std::mem::swap(&mut prev_prev, &mut prev);
        std::mem::swap(&mut prev, &mut curr);
    }

    let dist = prev[b_len];
    #[allow(clippy::cast_precision_loss)]
    let ratio = 1.0 - (dist as f32 / max_len as f32);
    ratio.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Game;
    use crate::price_check::{named_lookup_key, unique_base_lookup_key};

    fn sample_poe2_index() -> PriceIndexLookup {
        let mk_cx = |name: &str, bid: f64, mid: f64, vol: f64, stale: bool| PriceIndexEntry {
            lookup_key: named_lookup_key(name),
            display_name: name.to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: Some(format!(
                "{}.png",
                normalize_lookup_name(name).replace(' ', "_")
            )),
            base_value: Some(mid),
            divine_value: Some(mid / 200.0),
            exchange_buy: Some(mid * 1.02),
            exchange_sell: Some(bid),
            listings: None,
            volume_24h: Some(vol),
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: Some(1),
            stale,
            profit_hooks: Vec::new(),
        };

        let mk_stash = |key: String, name: &str, base: Option<&str>, val: f64, listings: i64| {
            PriceIndexEntry {
                lookup_key: key,
                display_name: name.to_owned(),
                base_type: base.map(str::to_owned),
                variant: None,
                category: "UniqueArmours".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(val),
                divine_value: Some(val / 200.0),
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(listings),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            }
        };

        let response = PriceIndexResponse {
            game: Game::Poe2,
            league: "Runes of Aldur".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_734_100_000),
            ninja_updated_at: Some(1_734_100_000),
            entries: vec![
                mk_cx("Exalted Orb", 1.0, 1.0, 5000.0, false),
                mk_cx("Divine Orb", 196.0, 200.0, 3000.0, false),
                mk_cx("Chaos Orb", 14.0, 15.0, 1200.0, false),
                mk_cx("Orb of Annulment", 18.0, 20.0, 300.0, false),
                mk_cx("Runic Alloy", 42.0, 45.0, 90.0, false),
                mk_cx("Runefather's Alloy", 160.0, 175.0, 25.0, true),
                mk_cx("Greater Iron Rune", 6.0, 7.0, 400.0, false),
                mk_cx("Uncut Skill Gem (Level 19)", 55.0, 60.0, 120.0, false),
                mk_cx("Uncut Skill Gem (Level 18)", 8.0, 9.0, 200.0, false),
                mk_stash(
                    unique_base_lookup_key("Temporalis", "Silk Robe", 0, false),
                    "Temporalis",
                    Some("Silk Robe"),
                    10_000.0,
                    15,
                ),
                mk_stash(
                    unique_base_lookup_key("Temporalis", "Runemastered Silk Robe", 0, false),
                    "Temporalis",
                    Some("Runemastered Silk Robe"),
                    14_000.0,
                    6,
                ),
                mk_stash(
                    named_lookup_key("Thin Forgemark"),
                    "Thin Forgemark",
                    None,
                    900.0,
                    2,
                ),
            ],
        };
        PriceIndexLookup::from_response(response)
    }

    fn ocr_line(text: &str, y: f32) -> OcrTextLine {
        OcrTextLine {
            text: text.to_owned(),
            x: 100.0,
            y,
            width: 240.0,
            height: 22.0,
        }
    }

    #[test]
    fn parses_quantities_ocr_glitches_and_filters_chrome() {
        let p1 = parse_ocr_reward_line("3x Orb of Annulment").unwrap();
        assert_eq!(p1.quantity, 3);
        assert_eq!(p1.normalized, "orb of annulment");

        let p2 = parse_ocr_reward_line("Ix Runic Alloy").unwrap();
        assert_eq!(p2.quantity, 1);
        assert_eq!(p2.normalized, "runic alloy");

        let p3 = parse_ocr_reward_line("Exalted Orb x10").unwrap();
        assert_eq!(p3.quantity, 10);
        assert_eq!(p3.normalized, "exalted orb");

        let p4 = parse_ocr_reward_line("Level 19 Uncut Skill Gem").unwrap();
        assert_eq!(p4.quantity, 1);
        assert_eq!(p4.level, Some(19));
        assert_eq!(p4.normalized, "uncut skill gem (level 19)");

        assert!(parse_ocr_reward_line("Ezomyte Remnant").is_none());
        assert!(parse_ocr_reward_line("Wave 4").is_none());
        assert!(parse_ocr_reward_line("7 Slots").is_none());
        assert!(parse_ocr_reward_line("Invoke").is_none());
        assert!(parse_ocr_reward_line("12345").is_none());
    }

    #[test]
    fn values_at_exchange_bid_ranks_thin_below_liquid_and_marks_pools() {
        let index = sample_poe2_index();
        let lines = vec![
            ocr_line("Ezomyte Remnant", 10.0),
            ocr_line("3x Orb of Annulment", 50.0),
            ocr_line("2x Divine Orbs", 90.0),
            ocr_line("1x Thin Forgemark", 130.0),
            ocr_line("1x Unique Belt", 170.0),
            ocr_line("Wave 5", 210.0),
        ];

        let rows = price_remnant_ocr_lines(&lines, &index, &[]);
        assert_eq!(rows.len(), 4);

        // 2x Divine Orb = 2 * 196 ex (exchange_sell bid, NOT 200 mid).
        match &rows[0].valuation {
            RemnantValuation::Priced {
                display_name,
                unit_base,
                total_base,
                from_exchange_bid,
                thin,
                ..
            } => {
                assert_eq!(display_name, "Divine Orb");
                assert_eq!(rows[0].quantity, 2);
                assert!((unit_base - 196.0).abs() < 1e-6);
                assert!((total_base - 392.0).abs() < 1e-6);
                assert!(*from_exchange_bid);
                assert!(!*thin);
            }
            other @ RemnantValuation::UnpricedPool { .. } => {
                panic!("expected priced divine row, got {other:?}")
            }
        }

        // 3x Orb of Annulment = 3 * 18 = 54 ex.
        match &rows[1].valuation {
            RemnantValuation::Priced {
                display_name,
                total_base,
                thin,
                ..
            } => {
                assert_eq!(display_name, "Orb of Annulment");
                assert!((total_base - 54.0).abs() < 1e-6);
                assert!(!*thin);
            }
            other @ RemnantValuation::UnpricedPool { .. } => {
                panic!("expected priced annulment row, got {other:?}")
            }
        }

        // Thin Forgemark (900 ex, listings=2) is ranked AFTER liquid items.
        match &rows[2].valuation {
            RemnantValuation::Priced {
                display_name,
                total_base,
                thin,
                ..
            } => {
                assert_eq!(display_name, "Thin Forgemark");
                assert!((total_base - 900.0).abs() < 1e-6);
                assert!(*thin);
            }
            other @ RemnantValuation::UnpricedPool { .. } => {
                panic!("expected thin forgemark row, got {other:?}")
            }
        }

        // Unique Belt stays explicitly UnpricedPool.
        match &rows[3].valuation {
            RemnantValuation::UnpricedPool { label } => {
                assert_eq!(label, "Unique Belt");
            }
            other @ RemnantValuation::Priced { .. } => {
                panic!("expected unpriced pool row, got {other:?}")
            }
        }
    }

    #[test]
    fn fuzzy_matches_fontin_typos_and_never_cross_matches_gem_levels() {
        let index = sample_poe2_index();
        let lines = vec![
            ocr_line("1x Runefathers A1loy", 40.0),
            ocr_line("2x Greater lron Rune", 80.0),
            ocr_line("3x Chaso Orb", 100.0),
            ocr_line("Uncut Skill Gem Level 19", 120.0),
            ocr_line("Uncut Skill Gem Level 17", 160.0),
            ocr_line("Random Unrelated UI Text", 200.0),
        ];

        let rows = price_remnant_ocr_lines(&lines, &index, &[]);
        let names: Vec<(&str, u32)> = rows
            .iter()
            .filter_map(|r| match &r.valuation {
                RemnantValuation::Priced { display_name, .. } => {
                    Some((display_name.as_str(), r.quantity))
                }
                RemnantValuation::UnpricedPool { .. } => None,
            })
            .collect();

        assert_eq!(
            names,
            vec![
                ("Runefather's Alloy", 1),
                ("Uncut Skill Gem (Level 19)", 1),
                ("Chaos Orb", 3),
                ("Greater Iron Rune", 2),
            ]
        );
    }

    #[test]
    fn multi_base_unique_uses_guaranteed_floor_price() {
        let index = sample_poe2_index();
        let rows = price_remnant_ocr_lines(&[ocr_line("1x Temporalis", 50.0)], &index, &[]);
        assert_eq!(rows.len(), 1);
        match &rows[0].valuation {
            RemnantValuation::Priced {
                display_name,
                unit_base,
                ..
            } => {
                assert_eq!(display_name, "Temporalis");
                assert!((unit_base - 10_000.0).abs() < 1e-6);
            }
            other @ RemnantValuation::UnpricedPool { .. } => {
                panic!("expected floor-priced Temporalis, got {other:?}")
            }
        }
    }

    #[test]
    fn flags_low_turnover_exchange_entry_thin_and_preserves_exact_real_names_and_folded_pools() {
        let mk_cx = |name: &str, bid: f64, mid: f64, vol: f64| PriceIndexEntry {
            lookup_key: named_lookup_key(name),
            display_name: name.to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(mid),
            divine_value: Some(mid / 200.0),
            exchange_buy: Some(mid * 1.02),
            exchange_sell: Some(bid),
            listings: None,
            volume_24h: Some(vol),
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: Some(1),
            stale: false,
            profit_hooks: Vec::new(),
        };

        let index = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe2,
            league: "Runes of Aldur".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_745_000_000),
            ninja_updated_at: Some(1_745_000_000),
            entries: vec![
                // Low-turnover (< 1 div 24h) Currency Exchange entry must be flagged thin.
                mk_cx("Illiquid Rune", 400.0, 450.0, 0.4),
                // Synthetic plural of `"Core"` (`"cores"`) must never shadow real `"Cores"`.
                mk_cx("Core", 10.0, 12.0, 20.0),
                mk_cx("Cores", 60.0, 65.0, 20.0),
            ],
        });

        let lines = vec![
            ocr_line("1x Illiquid Rune", 20.0),
            ocr_line("1x Cores", 60.0),
            ocr_line("Unique Be1t", 100.0),
        ];
        let rows = price_remnant_ocr_lines(&lines, &index, &[]);
        assert_eq!(rows.len(), 3);

        // Liquid real item `"Cores"` beats higher-priced thin Exchange entry `"Illiquid Rune"`.
        match &rows[0].valuation {
            RemnantValuation::Priced {
                display_name,
                unit_base,
                thin,
                ..
            } => {
                assert_eq!(display_name, "Cores");
                assert!((unit_base - 60.0).abs() < 1e-6);
                assert!(!thin);
            }
            other @ RemnantValuation::UnpricedPool { .. } => {
                panic!("expected real item Cores first, got {other:?}")
            }
        }

        // Low-turnover Exchange item is flagged `thin: true`.
        match &rows[1].valuation {
            RemnantValuation::Priced {
                display_name, thin, ..
            } => {
                assert_eq!(display_name, "Illiquid Rune");
                assert!(*thin);
            }
            other @ RemnantValuation::UnpricedPool { .. } => {
                panic!("expected thin Illiquid Rune second, got {other:?}")
            }
        }

        // OCR-confused `"Unique Be1t"` resolves as UnpricedPool instead of fuzzy item match.
        match &rows[2].valuation {
            RemnantValuation::UnpricedPool { label } => {
                assert_eq!(label, "Unique Be1t");
            }
            other @ RemnantValuation::Priced { .. } => {
                panic!("expected UnpricedPool for Unique Be1t, got {other:?}")
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn matches_runeshape_leveled_cut_and_uncut_gems_quantities_and_pools() {
        let mk_cx = |name: &str, bid: f64| PriceIndexEntry {
            lookup_key: named_lookup_key(name),
            display_name: name.to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(bid),
            divine_value: Some(bid / 200.0),
            exchange_buy: Some(bid * 1.02),
            exchange_sell: Some(bid),
            listings: None,
            volume_24h: Some(50.0),
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: Some(1),
            stale: false,
            profit_hooks: Vec::new(),
        };
        let mk_cut_gem = |name: &str, lvl: u8, qual: u8, val: f64| PriceIndexEntry {
            lookup_key: format!("gem:{}:{lvl}:{qual}", normalize_lookup_name(name)),
            display_name: name.to_owned(),
            base_type: None,
            variant: Some(format!("{lvl}/{qual}")),
            category: "SkillGem".to_owned(),
            links: None,
            corrupted: false,
            gem_level: Some(lvl),
            gem_quality: Some(qual),
            item_level: None,
            icon_file: None,
            base_value: Some(val),
            divine_value: Some(val / 200.0),
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(25),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let index = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe2,
            league: "Runes of Aldur".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_745_000_000),
            ninja_updated_at: Some(1_745_000_000),
            entries: vec![
                mk_cx("Divine Orb", 200.0),
                // Bare numeric Uncut Gem naming used by poe.ninja Exchange overview.
                mk_cx("Uncut Skill Gem 20", 180.0),
                mk_cx("Uncut Spirit Gem (Level 19)", 70.0),
                mk_cx("Uncut Support Gem 3", 12.0),
                // Cut leveled SkillGem with 0q and 20q entries (must pick 0q = 120 ex).
                mk_cut_gem("Detonate Living", 20, 0, 120.0),
                mk_cut_gem("Detonate Living", 20, 20, 380.0),
            ],
        });

        let lines = vec![
            // Rune-icon OCR prefix + quantity
            ocr_line("o 2x Divine Orb", 20.0),
            // Shortened Runeshape gem label without "Uncut" + OCR confusable "Leve1"
            ocr_line("Skill Gem (Leve1 20)", 60.0),
            // Shortened OCR-confused bare numeric gem label ("Skil1 Gem 20")
            ocr_line("2x Skil1 Gem 20", 80.0),
            // Cut leveled SkillGem in "Level N Name" order
            ocr_line("Level 20 Detonate Living", 100.0),
            // Bare leading count + Spirit Gem level
            ocr_line("2 Uncut Spirit Gem 19", 140.0),
            // Support Gem Tier wording
            ocr_line("Support Gem (Tier 3)", 180.0),
            // Runeshape pool labels from Expedition2Recipes
            ocr_line("Very Rare Unique Item", 220.0),
            ocr_line("Unique Two Hand Mace", 260.0),
            ocr_line("Unique Talisman", 300.0),
            // Extra catalog pool label + OCR-confusable variant
            ocr_line("Custom League Pool", 320.0),
            ocr_line("Cust0m League Poo1", 330.0),
            // Unlevelled generic gem label stays explicitly unpriced pool rather than guessing Level 20
            ocr_line("Uncut Skill Gem", 340.0),
        ];

        let rows = price_remnant_ocr_lines(&lines, &index, &["Custom League Pool"]);
        assert_eq!(rows.len(), 12);

        // 2x Divine Orb = 400 ex
        assert_eq!(rows[0].quantity, 2);
        assert!(matches!(
            &rows[0].valuation,
            RemnantValuation::Priced { display_name, total_base, .. }
                if display_name == "Divine Orb" && (*total_base - 400.0).abs() < 1e-6
        ));

        // 2x Skil1 Gem 20 -> 2 * Uncut Skill Gem 20 = 360 ex
        assert_eq!(rows[1].quantity, 2);
        assert!(matches!(
            &rows[1].valuation,
            RemnantValuation::Priced { total_base, .. } if (*total_base - 360.0).abs() < 1e-6
        ));

        // Skill Gem (Leve1 20) -> Uncut Skill Gem 20 = 180 ex
        assert!(matches!(
            &rows[2].valuation,
            RemnantValuation::Priced { unit_base, .. } if (*unit_base - 180.0).abs() < 1e-6
        ));

        // 2 Uncut Spirit Gem 19 -> 2 * 70 = 140 ex
        assert_eq!(rows[3].quantity, 2);
        assert!(matches!(
            &rows[3].valuation,
            RemnantValuation::Priced { total_base, .. } if (*total_base - 140.0).abs() < 1e-6
        ));

        // Level 20 Detonate Living -> 0q price (120 ex, NOT 20q 380 ex)
        assert!(matches!(
            &rows[4].valuation,
            RemnantValuation::Priced { display_name, unit_base, .. }
                if display_name == "Detonate Living (Level 20)"
                    && (*unit_base - 120.0).abs() < 1e-6
        ));

        // Support Gem (Tier 3) -> Uncut Support Gem 3 = 12 ex
        assert!(matches!(
            &rows[5].valuation,
            RemnantValuation::Priced { unit_base, .. } if (*unit_base - 12.0).abs() < 1e-6
        ));

        // All six pool labels (including extra_pool_labels & OCR-folded variant) stay UnpricedPool
        let pool_labels: Vec<&str> = rows[6..]
            .iter()
            .filter_map(|r| match &r.valuation {
                RemnantValuation::UnpricedPool { label } => Some(label.as_str()),
                RemnantValuation::Priced { .. } => None,
            })
            .collect();
        assert_eq!(
            pool_labels,
            vec![
                "Very Rare Unique Item",
                "Unique Two Hand Mace",
                "Unique Talisman",
                "Custom League Pool",
                "Cust0m League Poo1",
                "Uncut Skill Gem",
            ]
        );
    }

    #[test]
    fn preserves_source_height_and_separate_rows_while_deduping_same_row_reads() {
        let index = sample_poe2_index();
        let lines = vec![
            // Two same-row OCR reads of a priced item within 16px: higher-confidence exact match wins.
            OcrTextLine {
                text: "2x Chaso Orb".to_owned(),
                x: 40.0,
                y: 40.0,
                width: 180.0,
                height: 22.0,
            },
            OcrTextLine {
                text: "2x Chaos Orb".to_owned(),
                x: 42.0,
                y: 48.0,
                width: 180.0,
                height: 25.0,
            },
            // Distinct lower row for the same priced item (>16px apart) stays separate for rail alignment.
            OcrTextLine {
                text: "2x Chaos Orb".to_owned(),
                x: 40.0,
                y: 160.0,
                width: 180.0,
                height: 23.0,
            },
            OcrTextLine {
                text: "1x Unique Belt".to_owned(),
                x: 40.0,
                y: 220.0,
                width: 180.0,
                height: 24.0,
            },
            // Same-row duplicate pool read within 16px collapses.
            OcrTextLine {
                text: "1x Unique Belt".to_owned(),
                x: 42.0,
                y: 226.0,
                width: 180.0,
                height: 24.0,
            },
            // Distinct lower pool row stays separate for rail alignment.
            OcrTextLine {
                text: "1x Unique Belt".to_owned(),
                x: 40.0,
                y: 340.0,
                width: 180.0,
                height: 26.0,
            },
        ];

        let rows = price_remnant_ocr_lines(&lines, &index, &[]);
        assert_eq!(rows.len(), 4);

        // Two priced rows survive with exact confidence & source_height preserved.
        let priced: Vec<&PricedRemnantRow> = rows
            .iter()
            .filter(|r| matches!(r.valuation, RemnantValuation::Priced { .. }))
            .collect();
        assert_eq!(priced.len(), 2);
        let mut priced_ys: Vec<(f32, f32, f32)> = priced
            .iter()
            .map(|r| (r.source_y, r.source_height, r.match_confidence))
            .collect();
        priced_ys.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Higher-confidence exact read (y=48, h=25, conf=1.0) replaced fuzzy read (y=40).
        assert!((priced_ys[0].0 - 48.0).abs() < 1e-3);
        assert!((priced_ys[0].1 - 25.0).abs() < 1e-3);
        assert!((priced_ys[0].2 - 1.0).abs() < 1e-3);
        // Second distinct priced row kept intact.
        assert!((priced_ys[1].0 - 160.0).abs() < 1e-3);
        assert!((priced_ys[1].1 - 23.0).abs() < 1e-3);

        // Two distinct pool rows survive with source_height preserved.
        let pools: Vec<&PricedRemnantRow> = rows
            .iter()
            .filter(|r| matches!(r.valuation, RemnantValuation::UnpricedPool { .. }))
            .collect();
        assert_eq!(pools.len(), 2);
        assert!((pools[0].source_y - 220.0).abs() < 1e-3);
        assert!((pools[0].source_height - 24.0).abs() < 1e-3);
        assert!((pools[1].source_y - 340.0).abs() < 1e-3);
        assert!((pools[1].source_height - 26.0).abs() < 1e-3);
    }

    #[test]
    fn liquid_cx_entry_is_not_thin_and_glued_ocr_levels_10_to_19_parse_accurately() {
        let entry = PriceIndexEntry {
            lookup_key: crate::price_check::named_lookup_key("Divine Orb"),
            display_name: "Divine Orb".to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(100.0),
            divine_value: Some(1.0),
            exchange_buy: Some(101.0),
            exchange_sell: Some(100.0),
            listings: Some(1),
            volume_24h: Some(250.0),
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: Some(1),
            stale: false,
            profit_hooks: Vec::new(),
        };
        assert!(
            !is_entry_thin(&entry, true),
            "liquid CX entry with 250 div 24h volume must not be demoted by low stash listings"
        );
        assert!(is_entry_thin(&entry, false));

        assert_eq!(parse_glued_level_token("1v19", false), Some(19));
        assert_eq!(parse_glued_level_token("1evel19", false), Some(19));
        assert_eq!(parse_glued_level_token("1v10", false), Some(10));
        assert_eq!(parse_glued_level_token("lv20", false), Some(20));
        assert!(is_level_keyword("lv1", false));
        assert!(is_level_keyword("1evel", false));
    }
}

//! GGG Trade catalog indexing, mod template normalization, and stat matching.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::item_parser::{
    ItemFlag, ItemRarity, ModKind, ParsedItem, ParsedMod, apply_magic_prefix_flags,
    match_magic_base_type_span,
};
use crate::price_check::{TradeCatalogResponse, TradeStatEntry, normalize_lookup_name};

use super::pseudo::{is_count_or_slot_pseudo, strip_pseudo_total_word};

/// One resolved GGG trade stat match for a [`ParsedMod`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedStat {
    /// Primary GGG stat ID (e.g. `"explicit.stat_3299347043"`).
    pub stat_id: String,
    /// Additional GGG stat IDs sharing the exact same template and winning
    /// `(stat_type, is_local)` group as [`Self::stat_id`] (e.g. PoE 2's three
    /// identical `#% more Spell Damage` explicit stats).
    pub alt_stat_ids: Vec<String>,
    /// Optional enumerated option ID (for Cluster notables, Forbidden jewels, etc.).
    pub option_id: Option<i64>,
    /// Canonical GGG stat template text.
    pub template: String,
    /// Whether the matched catalog entry is explicitly tagged `(Local)`.
    pub is_local: bool,
    /// Whether the match required polarity inversion (`reduced` -> `increased`,
    /// `less` -> `more`, `slower` -> `faster`), meaning rolled values must be negated.
    pub inverted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexedStat {
    id: String,
    text: String,
    template_sig: String,
    stat_type: String,
    is_local: bool,
    options: Vec<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OptionStatEntry {
    prefix: String,
    suffix: String,
    stat: IndexedStat,
}

/// Compiled in-memory index over [`TradeCatalogResponse::stats`] and
/// [`TradeCatalogResponse::items`] for `<0.1ms` mod-line matching, Magic
/// item canonical base-type resolution, and Transfigured gem discriminators.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatIndex {
    by_template: HashMap<String, Vec<IndexedStat>>,
    option_stats: Vec<OptionStatEntry>,
    /// Loaded `pseudo.*` stat IDs -> canonical template text.
    pseudo_by_id: HashMap<String, String>,
    /// Normalized `pseudo.*` template key -> GGG stat ID.
    pseudo_by_template: HashMap<String, String>,
    /// `(normalized_key, template_sig)` for exact non-local, non-option,
    /// `#`-containing, non-count `pseudo.*` entries.
    pseudo_by_mod_template: HashMap<(String, String), String>,
    /// Same as [`Self::pseudo_by_mod_template`] with the `"total"` qualifier
    /// stripped; checked only when verbatim lookup misses so catalog ordering
    /// can never let a stripped alias shadow an exact `pseudo.*` match.
    pseudo_by_stripped_mod_template: HashMap<(String, String), String>,
    /// Deduplicated `(canonical, lowercase)` equipment/map/jewel base types sorted longest-first.
    base_types: Vec<(String, String)>,
    /// Lowercase gem display name -> `(base_gem_option, discriminator)` for Transfigured/Trarthan gems.
    gem_discriminators: HashMap<String, (String, String)>,
    /// Lowercase Incursion temple room label -> `(stat_id, option_id)` (e.g. `"doryani's institute (tier 3)"`).
    temple_room_stats: HashMap<String, (String, Option<i64>)>,
    /// Normalized base item type -> deduplicated unique names on that base (from `/data/items`).
    uniques_by_base: HashMap<String, Vec<String>>,
}

impl StatIndex {
    /// Builds a [`StatIndex`] from a [`TradeCatalogResponse`].
    pub fn from_catalog(catalog: &TradeCatalogResponse) -> Self {
        let mut by_template: HashMap<String, Vec<IndexedStat>> = HashMap::new();
        let mut option_stats: Vec<OptionStatEntry> = Vec::new();
        let mut pseudo_by_id: HashMap<String, String> = HashMap::new();
        let mut pseudo_by_template: HashMap<String, String> = HashMap::new();
        let mut pseudo_by_mod_template: HashMap<(String, String), String> = HashMap::new();
        let mut pseudo_by_stripped_mod_template: HashMap<(String, String), String> = HashMap::new();
        let mut temple_room_stats: HashMap<String, (String, Option<i64>)> = HashMap::new();

        for group in &catalog.stats {
            for entry in &group.entries {
                index_entry(entry, &mut by_template, &mut option_stats);
                index_pseudo_entry(
                    entry,
                    &mut pseudo_by_id,
                    &mut pseudo_by_template,
                    &mut pseudo_by_mod_template,
                    &mut pseudo_by_stripped_mod_template,
                );
                index_temple_room_entry(entry, &mut temple_room_stats);
            }
        }

        let mut seen_bases = HashSet::new();
        let mut base_types: Vec<(String, String)> = Vec::new();
        let mut gem_discriminators: HashMap<String, (String, String)> = HashMap::new();
        let mut uniques_by_base_raw: HashMap<String, HashMap<String, String>> = HashMap::new();
        for item in &catalog.items {
            let trimmed = item.base_type.trim();
            if trimmed.is_empty() {
                continue;
            }
            if item.unique
                && let Some(uname) = item
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let base_key = normalize_lookup_name(trimmed);
                let name_key = normalize_lookup_name(uname);
                if !base_key.is_empty() && !name_key.is_empty() {
                    uniques_by_base_raw
                        .entry(base_key)
                        .or_default()
                        .entry(name_key)
                        .or_insert_with(|| uname.to_owned());
                }
            }
            if let Some(disc) = item
                .disc
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && item.category.eq_ignore_ascii_case("Gems")
            {
                let display = item
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(trimmed);
                gem_discriminators.insert(
                    display.to_ascii_lowercase(),
                    (trimmed.to_owned(), disc.to_owned()),
                );
            }
            if is_non_gear_catalog_category(&item.category) {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if seen_bases.insert(lower.clone()) {
                base_types.push((trimmed.to_owned(), lower));
            }
        }
        // Longest base type first so specific bases beat shorter substrings.
        base_types.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.1.cmp(&b.1)));
        let uniques_by_base: HashMap<String, Vec<String>> = uniques_by_base_raw
            .into_iter()
            .map(|(base_key, names_map)| {
                let mut names: Vec<String> = names_map.into_values().collect();
                names.sort();
                (base_key, names)
            })
            .collect();

        Self {
            by_template,
            option_stats,
            pseudo_by_id,
            pseudo_by_template,
            pseudo_by_mod_template,
            pseudo_by_stripped_mod_template,
            base_types,
            gem_discriminators,
            temple_room_stats,
            uniques_by_base,
        }
    }

    /// Returns `true` when no stat entries have been indexed yet.
    pub fn is_empty(&self) -> bool {
        self.by_template.is_empty() && self.option_stats.is_empty()
    }

    /// Returns `true` when the loaded trade catalog exposed at least one `pseudo.*` stat.
    pub fn has_pseudo_stats(&self) -> bool {
        !self.pseudo_by_id.is_empty()
    }

    /// Resolves a native `pseudo.*` stat ID from the loaded catalog, matching
    /// exact `canonical_ids` first and then normalized `template_keys`.
    pub fn resolve_pseudo(&self, canonical_ids: &[&str], template_keys: &[&str]) -> Option<String> {
        for &id in canonical_ids {
            if self.pseudo_by_id.contains_key(id) {
                return Some(id.to_owned());
            }
        }
        for &tmpl in template_keys {
            let key = normalize_mod_template(tmpl);
            if let Some(id) = self.pseudo_by_template.get(&key) {
                return Some(id.clone());
            }
        }
        None
    }

    /// Resolves a native `pseudo.*` stat ID for a normalized non-pseudo mod
    /// template key and digit-preserving template signature (checking exact
    /// non-option numeric `pseudo.*` templates first, then `"total"`-stripped
    /// aliases).
    pub fn resolve_pseudo_for_mod_template(
        &self,
        normalized_key: &str,
        template_sig: &str,
    ) -> Option<String> {
        let lookup = (normalized_key.to_owned(), template_sig.to_owned());
        self.pseudo_by_mod_template
            .get(&lookup)
            .or_else(|| self.pseudo_by_stripped_mod_template.get(&lookup))
            .cloned()
    }

    /// Resolves non-local weighted-sum constituent stat terms from non-pseudo
    /// stat groups (`explicit`, `implicit`, `crafted`, `fractured`, `rune`,
    /// `augment`, `desecrated`, `enchant`, `scourge`) so aggregate pseudo
    /// filters still work when a game's catalog lacks a native `pseudo.*` entry.
    pub fn resolve_weighted_terms(
        &self,
        templates: &[(&str, f64)],
        stat_types: &[&str],
    ) -> Vec<WeightedStatTerm> {
        let mut seen = HashSet::new();
        let mut terms = Vec::new();
        for &(tmpl, weight) in templates {
            let key = normalize_mod_template(tmpl);
            let sig = template_signature(tmpl);
            let Some(candidates) = self.by_template.get(&key) else {
                continue;
            };
            for &ty in stat_types {
                for hit in candidates.iter().filter(|c| {
                    c.stat_type == ty
                        && !c.is_local
                        && c.options.is_empty()
                        && c.template_sig == sig
                }) {
                    if seen.insert(hit.id.clone()) {
                        terms.push(WeightedStatTerm {
                            stat_id: hit.id.clone(),
                            weight,
                        });
                    }
                }
            }
        }
        terms
    }

    /// Returns `true` when the loaded trade catalog exposed at least one unique entry.
    pub fn has_unique_catalog(&self) -> bool {
        !self.uniques_by_base.is_empty()
    }

    /// Returns all known catalog unique names sharing `base_type` (sorted
    /// alphabetically), or an empty slice when none are indexed.
    pub fn uniques_for_base(&self, base_type: &str) -> &[String] {
        let key = normalize_lookup_name(base_type);
        self.uniques_by_base.get(&key).map_or(&[], Vec::as_slice)
    }

    /// Resolves a Transfigured or Trarthan gem's display name (e.g.
    /// `"Eye of Winter of Transience"`) to its GGG Trade `(option, discriminator)`
    /// pair (`("Eye of Winter", "alt_y")`).
    pub fn resolve_gem_type(&self, name: &str) -> Option<(&str, &str)> {
        let lower = name.trim().to_ascii_lowercase();
        self.gem_discriminators
            .get(&lower)
            .map(|(base, disc)| (base.as_str(), disc.as_str()))
    }

    /// Resolves an Incursion temple room name (for example
    /// `"Doryani's Institute (Tier 3)"`) to its GGG Trade `(stat_id, option_id)`
    /// pair from the loaded static trade catalog.
    pub fn resolve_temple_room_stat(&self, room_name: &str) -> Option<(&str, Option<i64>)> {
        let lower = collapse_whitespace_lower(room_name);
        if lower.is_empty() {
            return None;
        }
        if let Some((id, opt)) = self.temple_room_stats.get(&lower) {
            return Some((id.as_str(), *opt));
        }
        let stripped = lower
            .strip_prefix("has room:")
            .map_or(lower.as_str(), str::trim);
        if let Some((id, opt)) = self.temple_room_stats.get(stripped) {
            return Some((id.as_str(), *opt));
        }
        None
    }

    /// Resolves a Magic item's affix-decorated name (for example
    /// `"Experimenter's Quicksilver Flask of the Cheetah"`) to its canonical
    /// catalog base type (`"Quicksilver Flask"`) at whitespace token boundaries.
    pub fn resolve_base_type(&self, raw: &str) -> Option<&str> {
        let raw_lower = raw.trim().to_ascii_lowercase();
        if raw_lower.is_empty() {
            return None;
        }
        for (canonical, needle) in &self.base_types {
            if match_magic_base_type_span(&raw_lower, needle).is_some() {
                return Some(canonical.as_str());
            }
        }
        None
    }

    /// Resolves an identified Magic [`ParsedItem`]'s `base_type` in place using
    /// the pre-indexed catalog base types, updating mid-name item flags
    /// (`Synthesised`, `Blighted`, `BlightRavaged`) when discovered and never
    /// shortening a `base_type` that is already cleanly stripped.
    ///
    /// Returns `true` if `item.base_type` was updated.
    pub fn resolve_magic_item_base_type(&self, item: &mut ParsedItem) -> bool {
        if item.rarity != ItemRarity::Magic
            || item.has_flag(ItemFlag::Unidentified)
            || item.base_type.is_empty()
            || item.has_clean_base_type()
        {
            return false;
        }
        let raw_lower = item.base_type.trim().to_ascii_lowercase();
        if raw_lower.is_empty() {
            return false;
        }
        for (canonical, needle) in &self.base_types {
            if let Some((before_idx, _end)) = match_magic_base_type_span(&raw_lower, needle) {
                apply_magic_prefix_flags(&raw_lower[..before_idx], canonical, &mut item.flags);
                if item.base_type == *canonical {
                    return false;
                }
                canonical.clone_into(&mut item.base_type);
                return true;
            }
        }
        false
    }

    /// Matches a [`ParsedMod`] against the indexed GGG stat catalog.
    pub fn match_mod(&self, m: &ParsedMod, prefer_local: bool) -> Option<MatchedStat> {
        let preferred_types = preferred_stat_types(m.kind);

        // 1. Direct normalized numeric template match.
        let key = normalize_mod_template(&m.text);
        if let Some(hit) = self.lookup_template(&key, &m.text, preferred_types, prefer_local) {
            return Some(hit);
        }

        // 2. Fallback template keys (negative rolls on `+#` stats, singular/plural, "an additional").
        for alt in template_fallback_keys(&key) {
            if let Some(hit) = self.lookup_template(&alt, &m.text, preferred_types, prefer_local) {
                return Some(hit);
            }
        }

        // 2b. Polarity inversion fallback (`reduced` -> `increased`, `less` -> `more`,
        //     `slower` -> `faster`) for GGG stats indexed as negative values on positive templates.
        for inv in polarity_inverted_keys(&key) {
            if let Some(mut hit) =
                self.lookup_template(&inv, &m.text, preferred_types, prefer_local)
            {
                hit.inverted = true;
                return Some(hit);
            }
        }

        // 3. Option-based stat match respecting `preferred_types` priority
        //    (e.g. `enchant` beats `implicit` for Anointed Amulets).
        let lower_line = collapse_whitespace_lower(&m.text);
        for &ty in preferred_types {
            for entry in &self.option_stats {
                if entry.stat.stat_type != ty {
                    continue;
                }
                let Some(after_prefix) = strip_option_prefix(&lower_line, &entry.prefix) else {
                    continue;
                };
                let Some(between) = strip_option_suffix(after_prefix, &entry.suffix) else {
                    continue;
                };
                let candidate_opt = between.trim();
                if let Some((_, opt_id)) = entry
                    .stat
                    .options
                    .iter()
                    .find(|(opt_norm, _)| opt_norm == candidate_opt)
                {
                    return Some(MatchedStat {
                        stat_id: entry.stat.id.clone(),
                        alt_stat_ids: Vec::new(),
                        option_id: Some(*opt_id),
                        template: entry.stat.text.clone(),
                        is_local: entry.stat.is_local,
                        inverted: false,
                    });
                }
            }
        }

        // 4. Fallback for standalone tablet uses-remaining lines (e.g. Unique or corrupted
        //    tablets whose mechanic line does not merge into a combined `implicit.*` stat)
        //    via the official `pseudo.pseudo_number_of_uses_remaining` stat.
        if m.kind == ModKind::Implicit
            && matches!(key.as_str(), "# uses remaining" | "# use remaining")
            && let Some(stat_id) = self.resolve_pseudo(
                &["pseudo.pseudo_number_of_uses_remaining"],
                &["# uses remaining (tablets)"],
            )
        {
            let template = self
                .pseudo_by_id
                .get(&stat_id)
                .cloned()
                .unwrap_or_else(|| "# uses remaining (Tablets)".to_owned());
            return Some(MatchedStat {
                stat_id,
                alt_stat_ids: Vec::new(),
                option_id: None,
                template,
                is_local: false,
                inverted: false,
            });
        }

        None
    }

    fn lookup_template(
        &self,
        key: &str,
        mod_text: &str,
        preferred_types: &[&str],
        prefer_local: bool,
    ) -> Option<MatchedStat> {
        let candidates = self.by_template.get(key)?;
        let matched = pick_best_candidates(candidates, mod_text, preferred_types, prefer_local);
        let first = matched.first()?;
        let alt_stat_ids = matched[1..].iter().map(|c| c.id.clone()).collect();
        Some(MatchedStat {
            stat_id: first.id.clone(),
            alt_stat_ids,
            option_id: None,
            template: first.text.clone(),
            is_local: first.is_local,
            inverted: false,
        })
    }
}

fn is_non_gear_catalog_category(category: &str) -> bool {
    let lower = category.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "cards"
            | "divination cards"
            | "currency"
            | "gems"
            | "fragments"
            | "map fragments"
            | "scarabs"
            | "fossils"
            | "essences"
            | "oils"
            | "catalysts"
            | "runes"
            | "socketables"
            | "socketable"
            | "omens"
            | "soul cores"
            | "incubators"
            | "resonators"
            | "delirium orbs"
            | "monsters"
    )
}

fn collapse_whitespace_lower(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn strip_option_prefix<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        return Some(line);
    }
    let rest = line.strip_prefix(prefix)?;
    if rest.is_empty()
        || rest.starts_with(char::is_whitespace)
        || prefix.ends_with(|c: char| !c.is_ascii_alphanumeric())
    {
        Some(rest)
    } else {
        None
    }
}

fn strip_option_suffix<'a>(line: &'a str, suffix: &str) -> Option<&'a str> {
    if suffix.is_empty() {
        return Some(line);
    }
    let rest = line.strip_suffix(suffix)?;
    if rest.is_empty()
        || rest.ends_with(char::is_whitespace)
        || suffix.starts_with(|c: char| !c.is_ascii_alphanumeric())
    {
        Some(rest)
    } else {
        None
    }
}

fn template_fallback_keys(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |cand: String| {
        if cand != key && !out.contains(&cand) {
            out.push(cand);
        }
    };

    if key.contains("-#") {
        let unsigned = key.replace("-#", "#");
        let plural_unsigned = pluralize_template_nouns(&unsigned);
        push_unique(unsigned);
        push_unique(plural_unsigned);
    }

    if key.contains("an additional ") {
        let numbered = replace_word_phrase(key, "an additional", "# additional");
        let plural_numbered = pluralize_template_nouns(&numbered);
        push_unique(numbered);
        push_unique(plural_numbered);
    }

    if key.contains("uses remaining") {
        push_unique(replace_word_phrase(key, "uses remaining", "use remaining"));
    }
    if key.contains("use remaining") {
        push_unique(replace_word_phrase(key, "use remaining", "uses remaining"));
    }

    let plural = pluralize_template_nouns(key);
    push_unique(plural);
    out
}

fn polarity_inverted_keys(key: &str) -> Vec<String> {
    const PAIRS: [(&str, &str); 3] = [
        ("reduced", "increased"),
        ("less", "more"),
        ("slower", "faster"),
    ];
    if !key.contains('#') {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (neg, pos) in PAIRS {
        if key.contains(neg) {
            let flipped = replace_word_phrase(key, neg, pos);
            if flipped != key && !out.contains(&flipped) {
                out.push(flipped.clone());
                let plural = pluralize_template_nouns(&flipped);
                if plural != flipped && !out.contains(&plural) {
                    out.push(plural);
                }
            }
        }
    }
    out
}

fn replace_word_phrase(haystack: &str, needle: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(haystack.len() + 8);
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let before_ok = idx == 0
            || haystack[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric());
        let after_ok = end == haystack.len()
            || haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            out.push_str(&haystack[start..idx]);
            out.push_str(replacement);
            start = end;
        } else {
            let step = haystack[idx..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&haystack[start..idx + step]);
            start = idx + step;
        }
    }
    out.push_str(&haystack[start..]);
    out
}

fn pluralize_template_nouns(key: &str) -> String {
    const PAIRS: [(&str, &str); 13] = [
        ("abyssal socket", "abyssal sockets"),
        ("jewel socket", "jewel sockets"),
        ("passive skill", "passive skills"),
        ("socket", "sockets"),
        ("arrow", "arrows"),
        ("curse", "curses"),
        ("projectile", "projectiles"),
        ("totem", "totems"),
        ("mine", "mines"),
        ("trap", "traps"),
        ("target", "targets"),
        ("brand", "brands"),
        ("second", "seconds"),
    ];
    let mut cur = key.to_owned();
    for (singular, plural) in PAIRS {
        if cur.contains(singular) {
            cur = replace_word_phrase(&cur, singular, plural);
        }
    }
    cur
}

fn index_entry(
    entry: &TradeStatEntry,
    by_template: &mut HashMap<String, Vec<IndexedStat>>,
    option_stats: &mut Vec<OptionStatEntry>,
) {
    let is_local = entry.text.contains("(Local)");
    let cleaned = entry.text.replace("(Local)", "");
    let stat = IndexedStat {
        id: entry.id.clone(),
        text: entry.text.clone(),
        template_sig: template_signature(&cleaned),
        stat_type: entry.stat_type.to_ascii_lowercase(),
        is_local,
        options: entry
            .options
            .iter()
            .map(|o| (collapse_whitespace_lower(&o.text), o.id))
            .collect(),
    };

    if !stat.options.is_empty()
        && let Some((prefix, suffix)) = cleaned.split_once('#')
    {
        let norm_prefix = collapse_whitespace_lower(prefix);
        let norm_suffix = collapse_whitespace_lower(suffix);
        if !norm_prefix.is_empty() || !norm_suffix.is_empty() {
            option_stats.push(OptionStatEntry {
                prefix: norm_prefix,
                suffix: norm_suffix,
                stat: stat.clone(),
            });
        }
    }

    let key = normalize_mod_template(&cleaned);
    by_template.entry(key).or_default().push(stat);
}

fn index_pseudo_entry(
    entry: &TradeStatEntry,
    pseudo_by_id: &mut HashMap<String, String>,
    pseudo_by_template: &mut HashMap<String, String>,
    pseudo_by_mod_template: &mut HashMap<(String, String), String>,
    pseudo_by_stripped_mod_template: &mut HashMap<(String, String), String>,
) {
    if !entry.stat_type.eq_ignore_ascii_case("pseudo") && !entry.id.starts_with("pseudo.") {
        return;
    }
    pseudo_by_id
        .entry(entry.id.clone())
        .or_insert_with(|| entry.text.clone());
    let key = normalize_mod_template(&entry.text);
    if key.is_empty() {
        return;
    }
    pseudo_by_template
        .entry(key.clone())
        .or_insert_with(|| entry.id.clone());
    let is_local = entry.text.contains("(Local)");
    if !is_local
        && !is_count_or_slot_pseudo(&entry.id)
        && entry.options.is_empty()
        && entry.text.contains('#')
    {
        let sig = template_signature(&entry.text);
        pseudo_by_mod_template
            .entry((key.clone(), sig.clone()))
            .or_insert_with(|| entry.id.clone());
        let stripped_key = strip_pseudo_total_word(&key);
        let stripped_sig = strip_pseudo_total_word(&sig);
        if !stripped_key.is_empty() && (stripped_key != key || stripped_sig != sig) {
            pseudo_by_stripped_mod_template
                .entry((stripped_key, stripped_sig))
                .or_insert_with(|| entry.id.clone());
        }
    }
}

fn index_temple_room_entry(
    entry: &TradeStatEntry,
    temple_room_stats: &mut HashMap<String, (String, Option<i64>)>,
) {
    let lower_text = collapse_whitespace_lower(&entry.text);
    let stat_type = entry.stat_type.to_ascii_lowercase();
    if !matches!(stat_type.as_str(), "pseudo" | "explicit" | "implicit") {
        return;
    }

    if let Some(rest) = lower_text.strip_prefix("has room:") {
        if !entry.options.is_empty() {
            for opt in &entry.options {
                let opt_key = collapse_whitespace_lower(&opt.text);
                if !opt_key.is_empty() {
                    temple_room_stats
                        .entry(opt_key)
                        .or_insert_with(|| (entry.id.clone(), Some(opt.id)));
                }
            }
            return;
        }
        let room = rest.trim();
        if !room.is_empty() {
            let prefer_new = stat_type == "pseudo";
            if prefer_new || !temple_room_stats.contains_key(room) {
                temple_room_stats.insert(room.to_owned(), (entry.id.clone(), None));
            }
        }
        return;
    }

    if lower_text.contains("(tier ") && !lower_text.contains('#') {
        temple_room_stats
            .entry(lower_text)
            .or_insert_with(|| (entry.id.clone(), None));
    }
}

fn preferred_stat_types(kind: ModKind) -> &'static [&'static str] {
    match kind {
        ModKind::Implicit => &["implicit", "explicit"],
        ModKind::Fractured => &["fractured", "explicit"],
        ModKind::Crafted => &["crafted", "explicit"],
        ModKind::Enchant => &["enchant", "implicit"],
        ModKind::Scourge => &["scourge", "explicit"],
        ModKind::Rune => &["rune", "augment", "enchant", "explicit"],
        ModKind::Desecrated => &["desecrated", "explicit"],
        ModKind::Explicit => &["explicit", "crafted", "fractured"],
    }
}

/// Numeric token extracted from a mod template or signature (`#` placeholder vs literal).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SigNumToken<'a> {
    Placeholder,
    Literal(&'a str),
}

/// Scans numeric placeholders (`#`) and fixed numeric literals from a signature string.
pub(super) fn scan_signature_numeric_tokens(s: &str) -> Vec<SigNumToken<'_>> {
    let bytes = s.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let is_signed = (bytes[i] == b'+' || bytes[i] == b'-')
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'#')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
        if is_signed {
            let neg = bytes[i] == b'-';
            let start = if neg { i } else { i + 1 };
            i += 1;
            if bytes[i] == b'#' {
                tokens.push(SigNumToken::Placeholder);
                i += 1;
            } else {
                skip_number(bytes, &mut i);
                tokens.push(SigNumToken::Literal(&s[start..i]));
            }
            continue;
        }
        if bytes[i] == b'#' {
            tokens.push(SigNumToken::Placeholder);
            i += 1;
            continue;
        }
        if bytes[i].is_ascii_digit() {
            let start = i;
            skip_number(bytes, &mut i);
            tokens.push(SigNumToken::Literal(&s[start..i]));
            continue;
        }
        let ch = s[i..].chars().next().unwrap_or('\0');
        i += ch.len_utf8();
    }

    tokens
}

/// Returns `true` when a catalog template signature's placeholders and fixed
/// literals match the scanned numeric tokens of an item modifier.
pub(super) fn template_sig_matches_mod_tokens(
    template_sig: &str,
    mod_tokens: &[SigNumToken<'_>],
) -> bool {
    let tmpl_tokens = scan_signature_numeric_tokens(template_sig);
    if tmpl_tokens.len() != mod_tokens.len() {
        return false;
    }
    tmpl_tokens
        .iter()
        .zip(mod_tokens.iter())
        .all(|(tmpl, actual)| match (tmpl, actual) {
            (SigNumToken::Placeholder, _) => true,
            (SigNumToken::Literal(t), SigNumToken::Literal(a)) => t == a,
            (SigNumToken::Literal(_), SigNumToken::Placeholder) => false,
        })
}

fn collect_same_signature<'a>(
    candidates: &'a [IndexedStat],
    first: &'a IndexedStat,
) -> Vec<&'a IndexedStat> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for cand in candidates {
        if cand.stat_type == first.stat_type
            && cand.is_local == first.is_local
            && cand.options.is_empty()
            && cand.template_sig == first.template_sig
            && seen.insert(cand.id.as_str())
        {
            out.push(cand);
        }
    }
    out
}

/// Returns all unique non-option catalog entries matching the highest-priority
/// `(stat_type, is_local)` tier and exact digit-preserving template signature,
/// preferring candidates whose fixed numeric literals match `mod_text`.
fn pick_best_candidates<'a>(
    candidates: &'a [IndexedStat],
    mod_text: &str,
    preferred_types: &[&str],
    prefer_local: bool,
) -> Vec<&'a IndexedStat> {
    let mod_tokens = scan_signature_numeric_tokens(mod_text);
    let is_numeric_stat = |c: &&IndexedStat| c.options.is_empty();
    let is_literal_match =
        |c: &&IndexedStat| template_sig_matches_mod_tokens(&c.template_sig, &mod_tokens);

    // Pass 1: exact fixed-literal matches across preferred stat types (`prefer_local` first).
    for &ty in preferred_types {
        if let Some(exact) = candidates.iter().find(|c| {
            is_numeric_stat(c)
                && c.stat_type == ty
                && c.is_local == prefer_local
                && is_literal_match(c)
        }) {
            return collect_same_signature(candidates, exact);
        }
        if let Some(any_local) = candidates
            .iter()
            .find(|c| is_numeric_stat(c) && c.stat_type == ty && is_literal_match(c))
        {
            return collect_same_signature(candidates, any_local);
        }
    }
    if let Some(any_exact) = candidates
        .iter()
        .find(|c| is_numeric_stat(c) && is_literal_match(c))
    {
        return collect_same_signature(candidates, any_exact);
    }

    // Pass 2: only fall back to candidates without conflicting fixed numeric literals
    // (never silently match `per 15 Intelligence` against `per 10 Intelligence`).
    let has_no_fixed_literals = |c: &&IndexedStat| {
        !scan_signature_numeric_tokens(&c.template_sig)
            .iter()
            .any(|t| matches!(t, SigNumToken::Literal(_)))
    };
    for &ty in preferred_types {
        if let Some(exact) = candidates.iter().find(|c| {
            is_numeric_stat(c)
                && c.stat_type == ty
                && c.is_local == prefer_local
                && has_no_fixed_literals(c)
        }) {
            return collect_same_signature(candidates, exact);
        }
        if let Some(any_local) = candidates
            .iter()
            .find(|c| is_numeric_stat(c) && c.stat_type == ty && has_no_fixed_literals(c))
        {
            return collect_same_signature(candidates, any_local);
        }
    }
    candidates
        .iter()
        .find(|c| is_numeric_stat(c) && has_no_fixed_literals(c))
        .map_or_else(Vec::new, |first| collect_same_signature(candidates, first))
}

/// Normalizes a catalog stat template while preserving fixed numeric literals
/// separately from `#` placeholders, so distinct fixed-constant stats (such as
/// `per 15 Intelligence` vs `per 10 Intelligence` or `+10` vs `+#`) never merge
/// as duplicate stat IDs.
pub(super) fn template_signature(raw: &str) -> String {
    let trimmed = raw.trim().replace("(Local)", "");
    let bytes = trimmed.as_bytes();
    let mut out = String::with_capacity(trimmed.len());
    let mut i = 0;

    while i < bytes.len() {
        let is_plus_placeholder = bytes[i] == b'+'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'#'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
        if is_plus_placeholder {
            out.push('#');
            i += 2;
            continue;
        }
        let ch = trimmed[i..].chars().next().unwrap_or('\0');
        out.push(ch.to_ascii_lowercase());
        i += ch.len_utf8();
    }

    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalizes a modifier text or GGG stat template into a canonical lookup key
/// by replacing numeric literals and `#` placeholders with `#` and collapsing whitespace.
pub fn normalize_mod_template(raw: &str) -> String {
    let trimmed = raw.trim().replace("(Local)", "");
    let bytes = trimmed.as_bytes();
    let mut out = String::with_capacity(trimmed.len());
    let mut i = 0;

    while i < bytes.len() {
        let is_signed_num = (bytes[i] == b'+' || bytes[i] == b'-')
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'#')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());

        if is_signed_num {
            if bytes[i] == b'-' {
                out.push('-');
            }
            i += 1;
            if bytes[i] == b'#' {
                out.push('#');
                i += 1;
            } else {
                skip_number(bytes, &mut i);
                out.push('#');
            }
            continue;
        }

        if bytes[i].is_ascii_digit() {
            skip_number(bytes, &mut i);
            out.push('#');
            continue;
        }

        let ch = trimmed[i..].chars().next().unwrap_or('\0');
        out.push(ch.to_ascii_lowercase());
        i += ch.len_utf8();
    }

    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn skip_number(bytes: &[u8], i: &mut usize) {
    let mut seen_dot = false;
    while *i < bytes.len() {
        if bytes[*i].is_ascii_digit() {
            *i += 1;
        } else if bytes[*i] == b'.'
            && !seen_dot
            && *i + 1 < bytes.len()
            && bytes[*i + 1].is_ascii_digit()
        {
            seen_dot = true;
            *i += 1;
        } else {
            break;
        }
    }
}

/// One weighted stat entry inside a GGG Trade `weight` (Weighted Sum) filter group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeightedStatTerm {
    /// GGG stat ID (e.g. `"explicit.stat_3372524247"`).
    pub stat_id: String,
    /// Weight multiplier applied to this stat inside the `weight` group.
    pub weight: f64,
}

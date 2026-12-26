//! Shared live GGG Trade floor verification engine, 3-minute in-memory quote
//! cache, and pure profit recomputation helpers for crafting boards.
//!
//! All live trade queries execute strictly client-side via [`TradeClient`] on
//! explicit user clicks (never auto-fired on row selection and never through
//! the Avarum API server).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use avarum_core::price_check::{
    PriceIndexEntry, PriceIndexLookup, base_type_lookup_key, gem_lookup_key, named_lookup_key,
    normalize_lookup_name, unique_base_lookup_key, unique_lookup_key,
};
use avarum_core::trade_query::{
    CraftTradeTarget, ListingSummary, StatIndex, TradeListing, TradeStatus, analyze_listings,
    build_craft_trade_payload, format_listing_age, normalize_trade_price_to_base_with_currencies,
};
use avarum_core::{Game, ItemKey};
use chrono::Utc;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::notifications::NotificationSender;
use crate::notifications::system::poesessid_expired_alert;
use crate::trade_catalog::{
    CATALOG_REFRESH_TTL_SECS, default_trade_catalog_cache_path, load_or_fetch_trade_catalog,
};
use crate::trade_client::{TradeClient, TradeClientError, TradeRequestStatus, TradeSearchOptions};

/// Duration a verified live trade quote remains fresh in desktop memory (`3` minutes).
pub const FLOOR_VERIFY_CACHE_TTL: Duration = Duration::from_secs(180);

/// Maximum number of verified quotes retained in memory across boards.
const MAX_CACHE_ENTRIES: usize = 256;

/// Number of lowest listings fetched per GGG Trade `/fetch` batch.
const LIVE_VERIFY_FETCH_LIMIT: usize = 10;

/// Cached result of one live GGG Trade `/search` + `/fetch` verification.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedFloorQuote {
    /// Analyzed listing summary (clean median, bounds, outlier flags, listing tape).
    pub summary: ListingSummary,
    /// Monotonic capture instant used for TTL expiry.
    pub fetched_at: Instant,
    /// Wall-clock capture timestamp (Unix seconds) used for compact age labels.
    pub fetched_at_unix: i64,
}

impl VerifiedFloorQuote {
    /// Returns `true` while this quote is younger than [`FLOOR_VERIFY_CACHE_TTL`].
    pub fn is_fresh(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.fetched_at) < FLOOR_VERIFY_CACHE_TTL
    }

    /// Clean median price in the league's base currency (drives verified profit).
    pub const fn live_price_base(&self) -> Option<f64> {
        self.summary.median_base
    }

    /// Lowest non-outlier listing price in the league's base currency.
    pub const fn min_clean_base(&self) -> Option<f64> {
        self.summary.min_clean_base
    }

    /// Number of fetched listings not flagged as suspect stale price-fixers.
    pub fn clean_listing_count(&self) -> usize {
        self.summary
            .listings
            .iter()
            .filter(|l| !l.suspect_outlier)
            .count()
    }

    /// Number of fetched listings flagged as suspect stale price-fixers.
    pub fn outlier_count(&self) -> usize {
        self.summary
            .listings
            .iter()
            .filter(|l| l.suspect_outlier)
            .count()
    }
}

#[derive(Debug, Clone)]
struct CachedFloorQuote {
    quote: VerifiedFloorQuote,
    price_index_rev: Option<u64>,
}

/// Bounded in-memory TTL cache of verified live trade quotes shared across all boards.
#[derive(Debug, Default)]
pub struct FloorVerifyCache {
    entries: HashMap<String, CachedFloorQuote>,
}

impl FloorVerifyCache {
    /// Returns a cloned quote if present and younger than [`FLOOR_VERIFY_CACHE_TTL`].
    #[cfg(test)]
    pub fn get_fresh(&self, key: &str, now: Instant) -> Option<VerifiedFloorQuote> {
        self.get_fresh_entry(key, now).map(|(quote, _)| quote)
    }

    /// Returns a cloned quote alongside the `price_index_rev` it was normalized
    /// against if present and younger than [`FLOOR_VERIFY_CACHE_TTL`].
    pub fn get_fresh_entry(
        &self,
        key: &str,
        now: Instant,
    ) -> Option<(VerifiedFloorQuote, Option<u64>)> {
        self.entries
            .get(key)
            .filter(|entry| entry.quote.is_fresh(now))
            .map(|entry| (entry.quote.clone(), entry.price_index_rev))
    }

    /// Inserts or replaces a quote, pruning expired entries and evicting the oldest
    /// entry if the cache reaches [`MAX_CACHE_ENTRIES`].
    #[cfg(test)]
    pub fn insert(&mut self, key: String, quote: VerifiedFloorQuote, now: Instant) {
        self.insert_with_rev(key, quote, None, now);
    }

    /// Inserts or replaces a quote tagged with the `price_index_rev` used to
    /// normalize its listings.
    pub fn insert_with_rev(
        &mut self,
        key: String,
        quote: VerifiedFloorQuote,
        price_index_rev: Option<u64>,
        now: Instant,
    ) {
        if self.entries.len() >= MAX_CACHE_ENTRIES && !self.entries.contains_key(&key) {
            self.entries.retain(|_, v| v.quote.is_fresh(now));
            if self.entries.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.quote.fetched_at)
                    .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            key,
            CachedFloorQuote {
                quote,
                price_index_rev,
            },
        );
    }

    /// Returns the number of stored entries (used in tests).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Re-normalizes every listing in `quote` against `price_index` (and optional
/// `/data/static` `catalog_currencies`) and re-runs [`analyze_listings`] so
/// cached quotes track updated `divine_rate` / `exalted_rate` exchange rates
/// without spending GGG Trade API quota.
pub fn renormalize_floor_quote(
    mut quote: VerifiedFloorQuote,
    game: Game,
    price_index: Option<&PriceIndexLookup>,
    catalog_currencies: Option<&HashMap<String, String>>,
    now_unix: i64,
) -> VerifiedFloorQuote {
    let listings: Vec<TradeListing> = quote
        .summary
        .listings
        .into_iter()
        .map(|mut listing| {
            listing.suspect_outlier = false;
            listing.age_label =
                format_listing_age(now_unix.saturating_sub(listing.indexed_at).max(0));
            listing.normalized_base = normalize_trade_price_to_base_with_currencies(
                listing.price_amount,
                &listing.price_currency,
                game,
                price_index,
                catalog_currencies,
            );
            listing
        })
        .collect();
    quote.summary = analyze_listings(
        listings,
        quote.summary.total,
        quote.summary.query_id,
        quote.summary.trade_url,
        quote.summary.remaining_ids,
        now_unix,
    );
    quote
}

/// Role a trade-site leg plays in a craft row's profit calculation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FloorLegRole {
    /// Purchased trade-site input (higher live price reduces profit).
    Buy,
    /// Sold deterministic trade-site output (higher live price increases profit).
    Sell,
    /// Weighted stochastic outcome (higher live price increases EV by `chance * delta`).
    Outcome {
        /// Branch probability in `(0.0, 1.0]`.
        chance: f64,
    },
    /// Informational live check shown alongside the row without altering headline profit.
    Reference,
}

/// One verifiable trade-site leg in a board detail pane.
#[derive(Debug, Clone, PartialEq)]
pub struct FloorLegSpec {
    /// Stable leg identifier within the row (e.g. `"buy-base"`, `"sell-6l"`).
    pub id: String,
    /// Economic role in the craft.
    pub role: FloorLegRole,
    /// Concise display label shown in the verification row.
    pub label: String,
    /// Structured GGG Trade target used to build the search query.
    pub target: CraftTradeTarget,
    /// `poe.ninja` baseline unit price in the league's base currency, if known.
    pub estimate_base: Option<f64>,
    /// Multiplier for this leg per craft execution (default `1.0`).
    pub qty: f64,
    /// Whether the one-click `"Verify Live Floor"` button queries this leg.
    pub primary: bool,
}

/// Headline comparison mode rendered above the per-leg verification list.
#[derive(Debug, Clone, PartialEq)]
pub enum FloorHeadlineMode {
    /// Profit-denominated crafting or card board.
    Profit {
        /// Current `poe.ninja` profit figure in `unit`.
        estimate: f64,
        /// Display unit (`"c"`, `"ex"`, or `"div"`).
        unit: String,
        /// Scale converting base-currency leg deltas into `unit` (`1.0` for `c`/`ex`, `1.0 / div_rate` for `div`).
        delta_scale: f64,
    },
}

/// Computed headline comparison once one or more legs have been verified live.
#[derive(Debug, Clone, PartialEq)]
pub enum FloorEvaluation {
    /// Recomputed profit vs. `poe.ninja` estimate.
    Profit {
        /// Original `poe.ninja` profit in `unit`.
        estimate: f64,
        /// Live-adjusted profit in `unit`.
        verified: f64,
        /// Change (`verified - estimate`) in `unit`.
        delta: f64,
        /// Display unit (`"c"`, `"ex"`, or `"div"`).
        unit: String,
        /// `true` when every primary leg with a baseline estimate has been verified.
        all_primary_verified: bool,
    },
}

/// Purely computes the live-adjusted profit from `mode`, `legs`, and the
/// verified quotes map (`leg.id -> VerifiedFloorQuote`).
///
/// Returns `None` until at least one leg with a usable live base median contributes
/// to the calculation.
pub fn evaluate_live_floor(
    mode: &FloorHeadlineMode,
    legs: &[FloorLegSpec],
    verified_quotes: &HashMap<String, VerifiedFloorQuote>,
) -> Option<FloorEvaluation> {
    match mode {
        FloorHeadlineMode::Profit {
            estimate,
            unit,
            delta_scale,
        } => {
            if !estimate.is_finite() || !delta_scale.is_finite() || *delta_scale <= 0.0 {
                return None;
            }
            let mut delta_base = 0.0_f64;
            let mut applied_any = false;
            let mut primary_with_est = 0usize;
            let mut primary_verified = 0usize;

            for leg in legs {
                let valid_qty = leg.qty.is_finite() && leg.qty > 0.0;
                let valid_role = match leg.role {
                    FloorLegRole::Buy | FloorLegRole::Sell => true,
                    FloorLegRole::Outcome { chance } => chance.is_finite() && chance > 0.0,
                    FloorLegRole::Reference => false,
                };
                let est = leg.estimate_base.filter(|v| v.is_finite());
                let has_math = est.is_some() && valid_qty && valid_role;
                if leg.primary && has_math {
                    primary_with_est += 1;
                }
                if !has_math {
                    continue;
                }
                let Some(est) = est else {
                    continue;
                };
                let Some(live) = verified_quotes
                    .get(&leg.id)
                    .and_then(VerifiedFloorQuote::live_price_base)
                    .filter(|v| v.is_finite())
                else {
                    continue;
                };
                let leg_delta = match leg.role {
                    FloorLegRole::Buy => (est - live) * leg.qty,
                    FloorLegRole::Sell => (live - est) * leg.qty,
                    FloorLegRole::Outcome { chance } => (live - est) * chance * leg.qty,
                    FloorLegRole::Reference => continue,
                };
                if !leg_delta.is_finite() {
                    continue;
                }
                delta_base += leg_delta;
                applied_any = true;
                if leg.primary {
                    primary_verified += 1;
                }
            }

            if !applied_any {
                return None;
            }

            let delta = delta_base * *delta_scale;
            let verified = *estimate + delta;
            if !delta.is_finite() || !verified.is_finite() {
                return None;
            }
            Some(FloorEvaluation::Profit {
                estimate: *estimate,
                verified,
                delta,
                unit: unit.clone(),
                all_primary_verified: primary_with_est > 0 && primary_verified >= primary_with_est,
            })
        }
    }
}

/// Parses a `Cards` board `LoopLegKind::TradeSite` key (`"site:unique:<name>"` or
/// `"site:gem:<name>:<level>:<quality>:<0|1>"`) into a [`CraftTradeTarget`].
pub fn parse_card_trade_site_target(leg_from: &str) -> Option<CraftTradeTarget> {
    if let Some(name) = leg_from.strip_prefix("site:unique:") {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        return Some(CraftTradeTarget::Unique {
            name: trimmed.to_owned(),
            base_type: None,
            variant: None,
            min_links: None,
            max_links: None,
            corrupted: Some(false),
            relic: false,
        });
    }
    if let Some(rest) = leg_from.strip_prefix("site:gem:") {
        let mut parts = rest.rsplitn(4, ':');
        let corr = parts.next()? == "1";
        let qual: u8 = parts.next()?.parse().ok()?;
        let lvl: u8 = parts.next()?.parse().ok()?;
        let name = parts.next()?.trim();
        if name.is_empty() {
            return None;
        }
        return Some(CraftTradeTarget::gem_exact(name, lvl, qual, corr));
    }
    None
}

/// Resolves a baseline `poe.ninja` unit price in base currency for a crafting
/// [`ItemKey`] from the league's cached [`PriceIndexLookup`].
pub fn lookup_item_key_estimate(lookup: &PriceIndexLookup, key: &ItemKey) -> Option<f64> {
    match key {
        ItemKey::Unique {
            name,
            base,
            variant,
            links,
            corrupted,
        } => {
            let var = variant.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let base_opt = base.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if let Some(bt) = base_opt {
                let scoped = unique_base_lookup_key(name, bt, *links, *corrupted);
                if let Some(val) = lookup
                    .find_by_key_variant(&scoped, var)
                    .and_then(|e| e.base_value)
                    .filter(|v| v.is_finite())
                {
                    return Some(val);
                }
            }
            let generic = unique_lookup_key(name, *links, *corrupted);
            if let Some(val) = lookup
                .find_by_key_variant(&generic, var)
                .and_then(|e| e.base_value)
                .filter(|v| v.is_finite())
            {
                return Some(val);
            }
            if base_opt.is_none() {
                let norm_var = var.map(normalize_lookup_name);
                let mut best: Option<&PriceIndexEntry> = None;
                for entry in lookup.unique_variants(name) {
                    if entry.corrupted != *corrupted {
                        continue;
                    }
                    if *links >= 5 {
                        if entry.links != Some(*links) {
                            continue;
                        }
                    } else if entry.links.unwrap_or(0) >= 5 {
                        continue;
                    }
                    let entry_var = entry
                        .variant
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(normalize_lookup_name);
                    if entry_var != norm_var {
                        continue;
                    }
                    let Some(candidate_price) =
                        entry.base_value.filter(|v| v.is_finite() && *v > 0.0)
                    else {
                        continue;
                    };
                    let is_better = best.is_none_or(|cur| {
                        let cur_val = cur.base_value.unwrap_or(f64::INFINITY);
                        match candidate_price.total_cmp(&cur_val) {
                            std::cmp::Ordering::Less => true,
                            std::cmp::Ordering::Greater => false,
                            std::cmp::Ordering::Equal => {
                                let e_list = entry.listings.unwrap_or(0);
                                let c_list = cur.listings.unwrap_or(0);
                                e_list > c_list
                                    || (e_list == c_list && entry.lookup_key < cur.lookup_key)
                            }
                        }
                    });
                    if is_better {
                        best = Some(entry);
                    }
                }
                return best.and_then(|e| e.base_value);
            }
            None
        }
        ItemKey::Gem {
            name,
            level,
            quality,
            corrupted,
        } => {
            let k = gem_lookup_key(name, *level, *quality, *corrupted);
            lookup.find_by_key(&k).and_then(|e| e.base_value)
        }
        ItemKey::Beast { name } => {
            let k = named_lookup_key(name);
            lookup.find_by_key(&k).and_then(|e| e.base_value)
        }
        ItemKey::CraftingBase {
            base_type,
            item_level,
            influence,
        } => {
            let k = base_type_lookup_key(base_type, *item_level, influence.as_deref());
            lookup.find_by_key(&k).and_then(|e| e.base_value)
        }
        ItemKey::Metadata { .. } | ItemKey::Destroyed => None,
    }
}

/// Returns `true` when `quote` should be stored in the 3-minute cross-board cache.
///
/// Skips caching quotes with any un-normalized priced listings when `price_index`
/// was transiently unavailable so partial-normalization bias is never cached and
/// recovery of `price_index` immediately restores accurate live profit math.
pub fn should_cache_quote(has_price_index: bool, quote: &VerifiedFloorQuote) -> bool {
    if has_price_index {
        return true;
    }
    let has_unnormalized_priced =
        quote.summary.listings.iter().any(|l| {
            l.normalized_base.is_none() && l.price_amount.is_finite() && l.price_amount > 0.0
        });
    !(has_unnormalized_priced
        || (quote.summary.median_base.is_none() && quote.summary.native_median_amount.is_some()))
}

#[derive(Clone)]
struct CachedStatIndex {
    index: Arc<StatIndex>,
    updated_at: Option<i64>,
}

impl CachedStatIndex {
    fn is_fresh_complete(&self, now_unix: i64) -> bool {
        !self.index.is_empty()
            && self.updated_at.is_some_and(|ts| {
                let age = now_unix.saturating_sub(ts);
                (0..CATALOG_REFRESH_TTL_SECS).contains(&age)
            })
    }
}

#[derive(Clone)]
struct CachedPriceIndex {
    game: Game,
    league: String,
    rev: u64,
    lookup: Arc<PriceIndexLookup>,
}

/// App-wide context handle shared by all crafting board detail panes for
/// user-triggered live GGG Trade verification and 3-minute cross-board quote caching.
#[derive(Clone)]
pub struct FloorVerifyHandle {
    trade_client: Memo<Option<TradeClient>>,
    api_client: Memo<Option<ApiClient>>,
    price_index_rev: Signal<u64>,
    cache: Arc<Mutex<FloorVerifyCache>>,
    cache_rev: Signal<u64>,
    stat_indices: Arc<Mutex<[Option<CachedStatIndex>; 2]>>,
    price_index_cache: Arc<Mutex<Option<CachedPriceIndex>>>,
    notif_sender: NotificationSender,
}

impl FloorVerifyHandle {
    /// Creates a new app-scoped [`FloorVerifyHandle`].
    pub fn new(
        trade_client: Memo<Option<TradeClient>>,
        api_client: Memo<Option<ApiClient>>,
        price_index_rev: Signal<u64>,
        cache_rev: Signal<u64>,
        notif_sender: NotificationSender,
    ) -> Self {
        Self {
            trade_client,
            api_client,
            price_index_rev,
            cache: Arc::new(Mutex::new(FloorVerifyCache::default())),
            cache_rev,
            stat_indices: Arc::new(Mutex::new([None, None])),
            price_index_cache: Arc::new(Mutex::new(None)),
            notif_sender,
        }
    }

    const fn game_slot(game: Game) -> usize {
        match game {
            Game::Poe1 => 0,
            Game::Poe2 => 1,
        }
    }

    /// Updates the shared [`StatIndex`] for `game` (invoked when Price Check or
    /// the overlay refreshes its local catalog).
    pub fn set_stat_index(&self, game: Game, idx: Arc<StatIndex>) {
        if let Ok(mut guard) = self.stat_indices.lock() {
            guard[Self::game_slot(game)] = Some(CachedStatIndex {
                index: idx,
                updated_at: Some(Utc::now().timestamp()),
            });
        }
    }

    /// Returns the currently loaded [`StatIndex`] for `game`, if warmed.
    pub fn stat_index(&self, game: Game) -> Option<Arc<StatIndex>> {
        self.stat_indices.lock().ok().and_then(|guard| {
            guard[Self::game_slot(game)]
                .as_ref()
                .map(|c| Arc::clone(&c.index))
        })
    }

    /// Returns the cached [`PriceIndexLookup`] for `(game, league)` when it matches
    /// the current `price_index_rev` (subscribing reactively to SSE price-index updates).
    pub fn cached_price_index(&self, game: Game, league: &str) -> Option<Arc<PriceIndexLookup>> {
        let rev = (self.price_index_rev)();
        self.price_index_cache.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|c| c.game == game && c.league == league && c.rev == rev)
                .map(|c| Arc::clone(&c.lookup))
        })
    }

    /// Subscribes the calling component to SSE `price_index_rev` updates.
    pub fn price_index_revision(&self) -> u64 {
        (self.price_index_rev)()
    }

    /// Returns the currently cached `price_index_rev` for `(game, league)` when
    /// `price_index_cache` is populated for the active revision, or `None`.
    pub fn cached_price_index_rev(&self, game: Game, league: &str) -> Option<u64> {
        let rev = *self.price_index_rev.peek();
        self.price_index_cache.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|c| c.game == game && c.league == league && c.rev == rev)
                .map(|c| c.rev)
        })
    }

    /// Subscribes the calling component to cross-board quote cache updates.
    pub fn cache_revision(&self) -> u64 {
        (self.cache_rev)()
    }

    /// Returns a fresh cached quote (`< 3` minutes old) for `(game, league, status, target)`,
    /// re-normalizing automatically against the current `price_index_rev` when
    /// `cached_price_index` has updated (and withholding stale-FX quotes until
    /// `price_index` refreshes).
    pub fn get_cached(
        &self,
        game: Game,
        league: &str,
        status: TradeStatus,
        target: &CraftTradeTarget,
    ) -> Option<VerifiedFloorQuote> {
        let current_rev = (self.price_index_rev)();
        let key = target.cache_key(game, league, status);
        let now = Instant::now();
        let (hit, cached_rev) = self
            .cache
            .lock()
            .ok()
            .and_then(|guard| guard.get_fresh_entry(&key, now))?;
        if cached_rev == Some(current_rev) {
            return Some(hit);
        }
        if let Some(idx) = self.cached_price_index(game, league) {
            let currencies = self
                .trade_client()
                .and_then(|tc| tc.currency_catalog_snapshot(game));
            let refreshed = renormalize_floor_quote(
                hit,
                game,
                Some(&idx),
                currencies.as_ref(),
                Utc::now().timestamp(),
            );
            if let Ok(mut guard) = self.cache.lock() {
                guard.insert_with_rev(key, refreshed.clone(), Some(current_rev), now);
            }
            return Some(refreshed);
        }
        cached_rev.is_none().then_some(hit)
    }

    /// Resolves a component-local quote against TTL expiry and `price_index_rev`,
    /// re-normalizing against the current cached [`PriceIndexLookup`] when
    /// available and withholding stale-FX or expired quotes.
    pub fn resolve_local_quote(
        &self,
        game: Game,
        league: &str,
        quote: VerifiedFloorQuote,
        captured_rev: Option<u64>,
    ) -> Option<VerifiedFloorQuote> {
        if !quote.is_fresh(Instant::now()) {
            return None;
        }
        let current_rev = (self.price_index_rev)();
        if captured_rev == Some(current_rev) {
            return Some(quote);
        }
        if let Some(idx) = self.cached_price_index(game, league) {
            let currencies = self
                .trade_client()
                .and_then(|tc| tc.currency_catalog_snapshot(game));
            return Some(renormalize_floor_quote(
                quote,
                game,
                Some(&idx),
                currencies.as_ref(),
                Utc::now().timestamp(),
            ));
        }
        captured_rev.is_none().then_some(quote)
    }

    /// Returns `true` when a [`TradeClient`] is currently configured (reactive subscription).
    pub fn has_trade_client(&self) -> bool {
        self.trade_client.read().is_some()
    }

    /// Returns the currently active [`TradeClient`], if configured.
    pub fn trade_client(&self) -> Option<TradeClient> {
        self.trade_client.peek().clone()
    }

    /// Ensures a fresh, complete [`StatIndex`] for `game` is loaded via
    /// [`load_or_fetch_trade_catalog`] (returns immediately from fresh complete
    /// disk cache without hitting GGG, and refreshes when missing, stale, or partial).
    pub async fn ensure_stat_index(&self, game: Game) -> Option<Arc<StatIndex>> {
        let now_unix = Utc::now().timestamp();
        if let Ok(guard) = self.stat_indices.lock()
            && let Some(cached) = guard[Self::game_slot(game)].as_ref()
            && cached.is_fresh_complete(now_unix)
        {
            return Some(Arc::clone(&cached.index));
        }

        let tc = self.trade_client();
        let path = default_trade_catalog_cache_path(game);
        if let Ok(resolved) = load_or_fetch_trade_catalog(tc.as_ref(), game, &path, false).await {
            if let Ok(mut guard) = self.stat_indices.lock() {
                guard[Self::game_slot(game)] = Some(CachedStatIndex {
                    index: Arc::clone(&resolved.stat_index),
                    updated_at: resolved.catalog.updated_at,
                });
            }
            return Some(resolved.stat_index);
        }
        self.stat_index(game)
    }

    fn bump_cache_rev(&self) {
        let mut rev_sig = self.cache_rev;
        let next_rev = rev_sig.peek().wrapping_add(1);
        rev_sig.set(next_rev);
    }

    /// Ensures a compiled [`PriceIndexLookup`] for `(game, league)` is cached in memory
    /// so live Divine/Exalted/Chaos listings normalize into the league's base currency.
    pub async fn ensure_price_index(
        &self,
        game: Game,
        league: &str,
    ) -> Option<Arc<PriceIndexLookup>> {
        self.ensure_price_index_with_rev(game, league)
            .await
            .map(|(lookup, _)| lookup)
    }

    async fn ensure_price_index_with_rev(
        &self,
        game: Game,
        league: &str,
    ) -> Option<(Arc<PriceIndexLookup>, u64)> {
        let rev = *self.price_index_rev.peek();
        if let Ok(guard) = self.price_index_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.game == game
            && cached.league == league
            && cached.rev == rev
        {
            return Some((Arc::clone(&cached.lookup), rev));
        }

        let api = self.api_client.peek().clone()?;
        let resp = api.price_index(game, league).await.ok()?;
        let lookup = Arc::new(PriceIndexLookup::new(resp));
        if let Ok(mut guard) = self.price_index_cache.lock() {
            if let Some(existing) = guard.as_ref()
                && existing.game == game
                && existing.league == league
                && existing.rev > rev
            {
                return Some((Arc::clone(&existing.lookup), existing.rev));
            }
            *guard = Some(CachedPriceIndex {
                game,
                league: league.to_owned(),
                rev,
                lookup: Arc::clone(&lookup),
            });
        }
        self.bump_cache_rev();
        Some((lookup, rev))
    }

    /// Verifies a single [`CraftTradeTarget`] against the live GGG Trade API
    /// (or returns a fresh 3-minute cache hit when `force_refresh` is `false`).
    ///
    /// Always refreshes `price_index_cache` for the current `price_index_rev`
    /// before serving a cache hit so board views never downgrade `buy-from` legs
    /// and cached quotes re-normalize against updated FX rates without spending
    /// GGG Trade API quota.
    ///
    /// # Errors
    /// Returns a human-readable error sentence when the trade client is unavailable,
    /// query construction fails, or GGG returns an error / rate-limit block.
    pub async fn verify_target<F>(
        &self,
        game: Game,
        league: &str,
        status: TradeStatus,
        target: &CraftTradeTarget,
        force_refresh: bool,
        mut on_status: F,
    ) -> Result<VerifiedFloorQuote, String>
    where
        F: FnMut(TradeRequestStatus),
    {
        let ensured_index = self.ensure_price_index_with_rev(game, league).await;
        let price_index = ensured_index.as_ref().map(|(idx, _)| Arc::clone(idx));
        let price_index_rev = ensured_index.as_ref().map(|(_, rev)| *rev);
        let current_rev = price_index_rev.unwrap_or_else(|| *self.price_index_rev.peek());

        let key = target.cache_key(game, league, status);
        if !force_refresh
            && let Some((hit, cached_rev)) = self
                .cache
                .lock()
                .ok()
                .and_then(|guard| guard.get_fresh_entry(&key, Instant::now()))
        {
            if let Some(ref idx) = price_index {
                if cached_rev != price_index_rev {
                    let currencies = self
                        .trade_client()
                        .and_then(|tc| tc.currency_catalog_snapshot(game));
                    let refreshed = renormalize_floor_quote(
                        hit,
                        game,
                        Some(idx),
                        currencies.as_ref(),
                        Utc::now().timestamp(),
                    );
                    if let Ok(mut guard) = self.cache.lock() {
                        guard.insert_with_rev(
                            key,
                            refreshed.clone(),
                            price_index_rev,
                            Instant::now(),
                        );
                    }
                    self.bump_cache_rev();
                    return Ok(refreshed);
                }
                return Ok(hit);
            }
            if cached_rev.is_none() || cached_rev == Some(current_rev) {
                return Ok(hit);
            }
            // `price_index` fetch transiently failed after an SSE rev bump: strip stale
            // non-base FX values without overwriting the cache or spending GGG quota.
            let currencies = self
                .trade_client()
                .and_then(|tc| tc.currency_catalog_snapshot(game));
            return Ok(renormalize_floor_quote(
                hit,
                game,
                None,
                currencies.as_ref(),
                Utc::now().timestamp(),
            ));
        }

        let tc = self.trade_client().ok_or_else(|| {
            "Trade client is unavailable. Check your POESESSID in Settings.".to_owned()
        })?;

        let stat_index = if target.requires_catalog() {
            self.ensure_stat_index(game).await
        } else {
            self.stat_index(game)
        };

        let payload = build_craft_trade_payload(target, game, status, stat_index.as_deref())
            .map_err(|e| {
                tracing::warn!(error = %e, "failed to build live floor verification trade query");
                e.user_message()
            })?;

        let res = tc
            .search_and_fetch_with_status(
                game,
                league,
                &payload,
                price_index.as_deref(),
                TradeSearchOptions::new(LIVE_VERIFY_FETCH_LIMIT)
                    .with_force_refresh(force_refresh)
                    .with_max_cache_age(FLOOR_VERIFY_CACHE_TTL),
                &mut on_status,
            )
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "live floor verification trade search failed");
                if matches!(err, TradeClientError::SessionRequired) {
                    self.notif_sender.emit(poesessid_expired_alert());
                }
                err.user_message()
            })?;

        let quote = VerifiedFloorQuote {
            summary: res.summary,
            fetched_at: res.fetched_at,
            fetched_at_unix: res.fetched_at_unix,
        };

        if should_cache_quote(price_index.is_some(), &quote) {
            if let Ok(mut guard) = self.cache.lock() {
                guard.insert_with_rev(key, quote.clone(), price_index_rev, Instant::now());
            }
            self.bump_cache_rev();
        }

        Ok(quote)
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::price_check::{PriceIndexEntry, PriceIndexResponse};
    use avarum_core::trade_query::{ListingEquipmentStats, TradeListing, analyze_listings};

    use super::*;

    fn sample_quote(prices: &[f64], now: Instant) -> VerifiedFloorQuote {
        let listings: Vec<TradeListing> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| TradeListing {
                id: format!("id-{i}"),
                price_amount: p,
                price_currency: "chaos".to_owned(),
                normalized_base: Some(p),
                seller_account: format!("Seller{i}"),
                seller_listing_count: 1,
                indexed_at: 1_700_000_000,
                age_label: "5m".to_owned(),
                item_level: Some(80),
                links: 0,
                corrupted: false,
                whisper: None,
                hideout_token: None,
                key_mods: Vec::new(),
                mod_details: Vec::new(),
                open_affix_hint: None,
                equipment: ListingEquipmentStats::default(),
                suspect_outlier: false,
            })
            .collect();
        let summary = analyze_listings(
            listings,
            prices.len() as u64,
            "q1".to_owned(),
            "https://www.pathofexile.com/trade/search/Mirage/q1".to_owned(),
            Vec::new(),
            1_700_000_300,
        );
        VerifiedFloorQuote {
            summary,
            fetched_at: now,
            fetched_at_unix: 1_700_000_300,
        }
    }

    #[test]
    fn cache_expires_after_three_minutes_and_evicts_oldest() {
        let mut cache = FloorVerifyCache::default();
        let t0 = Instant::now();
        cache.insert("k1".to_owned(), sample_quote(&[100.0], t0), t0);
        assert!(
            cache
                .get_fresh("k1", t0 + Duration::from_secs(179))
                .is_some()
        );
        assert!(
            cache
                .get_fresh("k1", t0 + Duration::from_secs(180))
                .is_none()
        );

        let mut full = FloorVerifyCache::default();
        for i in 0..MAX_CACHE_ENTRIES {
            let ts = t0 + Duration::from_millis(i as u64);
            full.insert(format!("k-{i}"), sample_quote(&[10.0], ts), ts);
        }
        assert_eq!(full.len(), MAX_CACHE_ENTRIES);
        let newest = t0 + Duration::from_secs(1);
        full.insert(
            "k-overflow".to_owned(),
            sample_quote(&[20.0], newest),
            newest,
        );
        assert_eq!(full.len(), MAX_CACHE_ENTRIES);
        assert!(full.get_fresh("k-0", newest).is_none());
        assert!(full.get_fresh("k-overflow", newest).is_some());
    }

    #[test]
    fn evaluate_live_floor_recomputes_buy_sell_and_stochastic_deltas() {
        let t0 = Instant::now();
        let legs = vec![
            FloorLegSpec {
                id: "buy".to_owned(),
                role: FloorLegRole::Buy,
                label: "Unlinked Shavronne's".to_owned(),
                target: CraftTradeTarget::Unique {
                    name: "Shavronne's Wrappings".to_owned(),
                    base_type: None,
                    variant: None,
                    min_links: None,
                    max_links: Some(5),
                    corrupted: Some(false),
                    relic: false,
                },
                estimate_base: Some(50.0),
                qty: 1.0,
                primary: true,
            },
            FloorLegSpec {
                id: "sell".to_owned(),
                role: FloorLegRole::Sell,
                label: "6L Shavronne's".to_owned(),
                target: CraftTradeTarget::Unique {
                    name: "Shavronne's Wrappings".to_owned(),
                    base_type: None,
                    variant: None,
                    min_links: Some(6),
                    max_links: None,
                    corrupted: Some(false),
                    relic: false,
                },
                estimate_base: Some(400.0),
                qty: 1.0,
                primary: true,
            },
        ];
        let mode = FloorHeadlineMode::Profit {
            estimate: 100.0,
            unit: "c".to_owned(),
            delta_scale: 1.0,
        };

        // Partial: buy rose from 50c to 75c (-25c profit).
        let mut quotes = HashMap::new();
        quotes.insert("buy".to_owned(), sample_quote(&[70.0, 75.0, 80.0], t0));
        let partial = evaluate_live_floor(&mode, &legs, &quotes).unwrap();
        assert_eq!(
            partial,
            FloorEvaluation::Profit {
                estimate: 100.0,
                verified: 75.0,
                delta: -25.0,
                unit: "c".to_owned(),
                all_primary_verified: false,
            }
        );

        // Complete: sell dropped from 400c to 340c (-60c more -> +15c net profit).
        quotes.insert("sell".to_owned(), sample_quote(&[330.0, 340.0, 350.0], t0));
        let full = evaluate_live_floor(&mode, &legs, &quotes).unwrap();
        assert_eq!(
            full,
            FloorEvaluation::Profit {
                estimate: 100.0,
                verified: 15.0,
                delta: -85.0,
                unit: "c".to_owned(),
                all_primary_verified: true,
            }
        );

        // Stochastic outcome weighted by 0.125 chance: +80c median jump adds +10c EV.
        let stoch_legs = vec![FloorLegSpec {
            id: "out-21".to_owned(),
            role: FloorLegRole::Outcome { chance: 0.125 },
            label: "Spark 21/20c".to_owned(),
            target: CraftTradeTarget::gem_exact("Spark", 21, 20, true),
            estimate_base: Some(200.0),
            qty: 1.0,
            primary: true,
        }];
        let mut sq = HashMap::new();
        sq.insert("out-21".to_owned(), sample_quote(&[280.0], t0));
        let stoch_eval = evaluate_live_floor(&mode, &stoch_legs, &sq).unwrap();
        assert_eq!(
            stoch_eval,
            FloorEvaluation::Profit {
                estimate: 100.0,
                verified: 110.0,
                delta: 10.0,
                unit: "c".to_owned(),
                all_primary_verified: true,
            }
        );
    }

    #[test]
    fn parse_card_trade_site_target_handles_uniques_gems_and_rejects_invalid() {
        assert_eq!(
            parse_card_trade_site_target("site:unique:Headhunter"),
            Some(CraftTradeTarget::Unique {
                name: "Headhunter".to_owned(),
                base_type: None,
                variant: None,
                min_links: None,
                max_links: None,
                corrupted: Some(false),
                relic: false,
            })
        );
        assert_eq!(
            parse_card_trade_site_target("site:gem:Enlighten Support:4:0:1"),
            Some(CraftTradeTarget::gem_exact("Enlighten Support", 4, 0, true))
        );
        assert!(parse_card_trade_site_target("Metadata/Items/Currency/Div").is_none());
    }

    fn sample_price_entry(
        lookup_key: String,
        display_name: &str,
        base_type: Option<&str>,
        variant: Option<&str>,
        category: &str,
        base_value: f64,
    ) -> PriceIndexEntry {
        PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: variant.map(str::to_owned),
            category: category.to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(base_value),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(25),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }
    }

    #[test]
    fn lookup_item_key_estimate_matches_uniques_gems_and_beasts() {
        let resp = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: Some(15.0),
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![
                sample_price_entry(
                    unique_base_lookup_key(
                        "Shavronne's Wrappings",
                        "Occultist's Vestment",
                        0,
                        false,
                    ),
                    "Shavronne's Wrappings",
                    Some("Occultist's Vestment"),
                    None,
                    "UniqueArmour",
                    42.0,
                ),
                sample_price_entry(
                    gem_lookup_key("Spark", 20, 20, false),
                    "Spark",
                    None,
                    Some("20/20"),
                    "SkillGem",
                    18.0,
                ),
                sample_price_entry(
                    unique_base_lookup_key(
                        "Shavronne's Wrappings",
                        "Occultist's Vestment",
                        0,
                        false,
                    ),
                    "Shavronne's Wrappings",
                    Some("Occultist's Vestment"),
                    Some("Alt Art"),
                    "UniqueArmour",
                    999.0,
                ),
                sample_price_entry(
                    named_lookup_key("Black Mórrigan"),
                    "Black Mórrigan",
                    None,
                    None,
                    "Beast",
                    120.0,
                ),
            ],
        };
        let lookup = PriceIndexLookup::from_response(resp);
        let uniq = ItemKey::Unique {
            name: Arc::from("Shavronne's Wrappings"),
            base: Some(Arc::from("Occultist's Vestment")),
            variant: None,
            links: 0,
            corrupted: false,
        };
        assert_eq!(lookup_item_key_estimate(&lookup, &uniq), Some(42.0));
        let uniq_variant = ItemKey::Unique {
            name: Arc::from("Shavronne's Wrappings"),
            base: Some(Arc::from("Occultist's Vestment")),
            variant: Some(Arc::from("Alt Art")),
            links: 0,
            corrupted: false,
        };
        assert_eq!(
            lookup_item_key_estimate(&lookup, &uniq_variant),
            Some(999.0)
        );
        let uniq_missing_variant = ItemKey::Unique {
            name: Arc::from("Shavronne's Wrappings"),
            base: Some(Arc::from("Occultist's Vestment")),
            variant: Some(Arc::from("2 Jewels")),
            links: 0,
            corrupted: false,
        };
        assert_eq!(
            lookup_item_key_estimate(&lookup, &uniq_missing_variant),
            None
        );
        let gem = ItemKey::Gem {
            name: Arc::from("Spark"),
            level: 20,
            quality: 20,
            corrupted: false,
        };
        assert_eq!(lookup_item_key_estimate(&lookup, &gem), Some(18.0));
        let beast = ItemKey::Beast {
            name: Arc::from("Black Mórrigan"),
        };
        assert_eq!(lookup_item_key_estimate(&lookup, &beast), Some(120.0));
    }

    #[test]
    fn evaluate_live_floor_handles_reference_scale_qty_non_finite_and_cache_guard() {
        let t0 = Instant::now();
        // Reference leg never alters headline profit.
        let ref_leg = FloorLegSpec {
            id: "ref".to_owned(),
            role: FloorLegRole::Reference,
            label: "Doryani's Institute (Tier 3)".to_owned(),
            target: CraftTradeTarget::IncursionTemple {
                room_name: "Doryani's Institute (Tier 3)".to_owned(),
            },
            estimate_base: Some(50.0),
            qty: 1.0,
            primary: false,
        };
        let mut quotes = HashMap::new();
        quotes.insert("ref".to_owned(), sample_quote(&[80.0], t0));
        let mode = FloorHeadlineMode::Profit {
            estimate: 20.0,
            unit: "c".to_owned(),
            delta_scale: 1.0,
        };
        assert!(evaluate_live_floor(&mode, &[ref_leg], &quotes).is_none());

        // Non-unit qty (4x beasts) and Divine delta_scale (1 / 150.0).
        let multi_leg = FloorLegSpec {
            id: "sell-cards".to_owned(),
            role: FloorLegRole::Sell,
            label: "Headhunter".to_owned(),
            target: CraftTradeTarget::Unique {
                name: "Headhunter".to_owned(),
                base_type: None,
                variant: None,
                min_links: None,
                max_links: None,
                corrupted: Some(false),
                relic: false,
            },
            estimate_base: Some(300.0),
            qty: 2.0,
            primary: true,
        };
        let mut div_quotes = HashMap::new();
        div_quotes.insert("sell-cards".to_owned(), sample_quote(&[375.0], t0));
        let div_mode = FloorHeadlineMode::Profit {
            estimate: 1.0,
            unit: "div".to_owned(),
            delta_scale: 1.0 / 150.0,
        };
        assert_eq!(
            evaluate_live_floor(&div_mode, &[multi_leg], &div_quotes),
            Some(FloorEvaluation::Profit {
                estimate: 1.0,
                verified: 2.0,
                delta: 1.0,
                unit: "div".to_owned(),
                all_primary_verified: true,
            })
        );

        // Non-finite mode inputs return None safely.
        let nan_mode = FloorHeadlineMode::Profit {
            estimate: f64::NAN,
            unit: "c".to_owned(),
            delta_scale: 1.0,
        };
        assert!(evaluate_live_floor(&nan_mode, &[], &quotes).is_none());

        // Un-normalized quote when price_index is None must not be cached.
        let unnorm_listing = TradeListing {
            id: "div-only".to_owned(),
            price_amount: 2.0,
            price_currency: "divine".to_owned(),
            normalized_base: None,
            seller_account: "SellerDiv".to_owned(),
            seller_listing_count: 1,
            indexed_at: 1_700_000_000,
            age_label: "2m".to_owned(),
            item_level: None,
            links: 0,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: ListingEquipmentStats::default(),
            suspect_outlier: false,
        };
        let unnorm_summary = analyze_listings(
            vec![unnorm_listing],
            1,
            "q2".to_owned(),
            "https://www.pathofexile.com/trade/search/Mirage/q2".to_owned(),
            Vec::new(),
            1_700_000_300,
        );
        let unnorm_quote = VerifiedFloorQuote {
            summary: unnorm_summary,
            fetched_at: t0,
            fetched_at_unix: 1_700_000_300,
        };
        assert!(!should_cache_quote(false, &unnorm_quote));
        assert!(should_cache_quote(true, &unnorm_quote));
        assert!(should_cache_quote(false, &sample_quote(&[100.0], t0)));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn partial_norm_cache_guard_renormalization_non_finite_legs_and_unique_base_none_lookup() {
        let t0 = Instant::now();
        let mode = FloorHeadlineMode::Profit {
            estimate: 20.0,
            unit: "c".to_owned(),
            delta_scale: 1.0,
        };
        let unnorm_quote = VerifiedFloorQuote {
            summary: analyze_listings(
                vec![TradeListing {
                    id: "div-only".to_owned(),
                    price_amount: 2.0,
                    price_currency: "divine".to_owned(),
                    normalized_base: None,
                    seller_account: "SellerDiv".to_owned(),
                    seller_listing_count: 1,
                    indexed_at: 1_700_000_000,
                    age_label: "2m".to_owned(),
                    item_level: None,
                    links: 0,
                    corrupted: false,
                    whisper: None,
                    hideout_token: None,
                    key_mods: Vec::new(),
                    mod_details: Vec::new(),
                    open_affix_hint: None,
                    equipment: ListingEquipmentStats::default(),
                    suspect_outlier: false,
                }],
                1,
                "q2".to_owned(),
                "https://www.pathofexile.com/trade/search/Mirage/q2".to_owned(),
                Vec::new(),
                1_700_000_300,
            ),
            fetched_at: t0,
            fetched_at_unix: 1_700_000_300,
        };

        // Partial normalization (9 Chaos normalized + 1 Divine unnormalized) when price_index
        // is None must NOT be cached even though median_base is Some.
        let mut partial_listings: Vec<TradeListing> = (0..9)
            .map(|i| TradeListing {
                id: format!("c-{i}"),
                price_amount: 100.0,
                price_currency: "chaos".to_owned(),
                normalized_base: Some(100.0),
                seller_account: format!("ChaosSeller{i}"),
                seller_listing_count: 1,
                indexed_at: 1_700_000_000,
                age_label: "2m".to_owned(),
                item_level: None,
                links: 0,
                corrupted: false,
                whisper: None,
                hideout_token: None,
                key_mods: Vec::new(),
                mod_details: Vec::new(),
                open_affix_hint: None,
                equipment: ListingEquipmentStats::default(),
                suspect_outlier: false,
            })
            .collect();
        partial_listings.push(TradeListing {
            id: "div-tail".to_owned(),
            price_amount: 2.0,
            price_currency: "divine".to_owned(),
            normalized_base: None,
            seller_account: "DivTail".to_owned(),
            seller_listing_count: 1,
            indexed_at: 1_700_000_000,
            age_label: "2m".to_owned(),
            item_level: None,
            links: 0,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: ListingEquipmentStats::default(),
            suspect_outlier: false,
        });
        let partial_quote = VerifiedFloorQuote {
            summary: analyze_listings(
                partial_listings,
                10,
                "q-partial".to_owned(),
                "https://www.pathofexile.com/trade/search/Mirage/q-partial".to_owned(),
                Vec::new(),
                1_700_000_300,
            ),
            fetched_at: t0,
            fetched_at_unix: 1_700_000_300,
        };
        assert!(partial_quote.summary.median_base.is_some());
        assert!(!should_cache_quote(false, &partial_quote));
        assert!(should_cache_quote(true, &partial_quote));

        // Rev-tagged cache entries round-trip cleanly with `insert_with_rev` / `get_fresh_entry`.
        let mut rev_cache = FloorVerifyCache::default();
        rev_cache.insert_with_rev("k-rev".to_owned(), unnorm_quote.clone(), Some(42), t0);
        let (cached_q, cached_rev) = rev_cache
            .get_fresh_entry("k-rev", t0 + Duration::from_secs(10))
            .unwrap();
        assert_eq!(cached_rev, Some(42));
        assert_eq!(cached_q.summary.query_id, "q2");

        // Renormalizing a cached Divine quote updates its median_base when divine_rate shifts
        // (180c -> 210c) and drops stale non-base FX when price_index is None.
        let idx_180 = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(180.0),
            exalted_rate: Some(15.0),
            exchange_updated_at: Some(1_700_000_400),
            ninja_updated_at: Some(1_700_000_400),
            entries: Vec::new(),
        });
        let renorm_180 = renormalize_floor_quote(
            unnorm_quote,
            Game::Poe1,
            Some(&idx_180),
            None,
            1_700_000_500,
        );
        assert_eq!(renorm_180.live_price_base(), Some(360.0));

        let idx_210 = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(210.0),
            exalted_rate: Some(15.0),
            exchange_updated_at: Some(1_700_000_600),
            ninja_updated_at: Some(1_700_000_600),
            entries: Vec::new(),
        });
        let renorm_210 = renormalize_floor_quote(
            renorm_180.clone(),
            Game::Poe1,
            Some(&idx_210),
            None,
            1_700_000_700,
        );
        assert_eq!(renorm_210.live_price_base(), Some(420.0));

        let renorm_none =
            renormalize_floor_quote(renorm_180, Game::Poe1, None, None, 1_700_000_700);
        assert_eq!(renorm_none.live_price_base(), None);

        // Renormalizing with `/data/static` `catalog_currencies` normalizes PoE 2 custom slugs.
        let poe2_idx = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_700_000_400),
            ninja_updated_at: Some(1_700_000_400),
            entries: vec![sample_price_entry(
                "item:greater exalted orb".to_owned(),
                "Greater Exalted Orb",
                None,
                None,
                "Currency",
                12.0,
            )],
        });
        let mut cat_currencies = HashMap::new();
        cat_currencies.insert(
            "custom-greater-ex".to_owned(),
            "item:greater exalted orb".to_owned(),
        );
        let poe2_quote = VerifiedFloorQuote {
            summary: analyze_listings(
                vec![TradeListing {
                    id: "poe2-cur".to_owned(),
                    price_amount: 3.0,
                    price_currency: "custom-greater-ex".to_owned(),
                    normalized_base: None,
                    seller_account: "SellerPoe2".to_owned(),
                    seller_listing_count: 1,
                    indexed_at: 1_700_000_000,
                    age_label: "2m".to_owned(),
                    item_level: None,
                    links: 0,
                    corrupted: false,
                    whisper: None,
                    hideout_token: None,
                    key_mods: Vec::new(),
                    mod_details: Vec::new(),
                    open_affix_hint: None,
                    equipment: ListingEquipmentStats::default(),
                    suspect_outlier: true,
                }],
                1,
                "q-poe2".to_owned(),
                "https://www.pathofexile.com/trade2/search/poe2/q-poe2".to_owned(),
                Vec::new(),
                1_700_000_300,
            ),
            fetched_at: t0,
            fetched_at_unix: 1_700_000_300,
        };
        let poe2_renorm = renormalize_floor_quote(
            poe2_quote,
            Game::Poe2,
            Some(&poe2_idx),
            Some(&cat_currencies),
            1_700_000_500,
        );
        assert_eq!(poe2_renorm.live_price_base(), Some(36.0));
        assert!(!poe2_renorm.summary.listings[0].suspect_outlier);

        // Non-finite leg estimate / qty / Outcome chance are safely ignored without poisoning delta.
        let bad_legs = vec![
            FloorLegSpec {
                id: "bad-est".to_owned(),
                role: FloorLegRole::Buy,
                label: "Bad Est".to_owned(),
                target: CraftTradeTarget::Beast {
                    name: "Craicic Chimeral".to_owned(),
                },
                estimate_base: Some(f64::NAN),
                qty: 1.0,
                primary: true,
            },
            FloorLegSpec {
                id: "bad-qty".to_owned(),
                role: FloorLegRole::Sell,
                label: "Bad Qty".to_owned(),
                target: CraftTradeTarget::Beast {
                    name: "Craicic Chimeral".to_owned(),
                },
                estimate_base: Some(100.0),
                qty: f64::INFINITY,
                primary: true,
            },
            FloorLegSpec {
                id: "bad-chance".to_owned(),
                role: FloorLegRole::Outcome { chance: f64::NAN },
                label: "Bad Chance".to_owned(),
                target: CraftTradeTarget::Beast {
                    name: "Craicic Chimeral".to_owned(),
                },
                estimate_base: Some(100.0),
                qty: 1.0,
                primary: true,
            },
        ];
        let mut bad_quotes = HashMap::new();
        bad_quotes.insert("bad-est".to_owned(), sample_quote(&[80.0], t0));
        bad_quotes.insert("bad-qty".to_owned(), sample_quote(&[120.0], t0));
        bad_quotes.insert("bad-chance".to_owned(), sample_quote(&[150.0], t0));
        assert!(evaluate_live_floor(&mode, &bad_legs, &bad_quotes).is_none());

        // ItemKey::Unique { base: None } resolves base-scoped PriceIndex entries by links/corrupted/variant.
        let mut six_l_entry = sample_price_entry(
            unique_base_lookup_key("Shavronne's Wrappings", "Occultist's Vestment", 6, false),
            "Shavronne's Wrappings",
            Some("Occultist's Vestment"),
            None,
            "UniqueArmour",
            650.0,
        );
        six_l_entry.links = Some(6);
        let uniq_lookup = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![
                sample_price_entry(
                    unique_base_lookup_key(
                        "Shavronne's Wrappings",
                        "Occultist's Vestment",
                        0,
                        false,
                    ),
                    "Shavronne's Wrappings",
                    Some("Occultist's Vestment"),
                    None,
                    "UniqueArmour",
                    42.0,
                ),
                six_l_entry,
            ],
        });
        assert_eq!(
            lookup_item_key_estimate(
                &uniq_lookup,
                &ItemKey::Unique {
                    name: Arc::from("Shavronne's Wrappings"),
                    base: None,
                    variant: None,
                    links: 0,
                    corrupted: false,
                }
            ),
            Some(42.0)
        );
        assert_eq!(
            lookup_item_key_estimate(
                &uniq_lookup,
                &ItemKey::Unique {
                    name: Arc::from("Shavronne's Wrappings"),
                    base: None,
                    variant: None,
                    links: 6,
                    corrupted: false,
                }
            ),
            Some(650.0)
        );
        // Multi-base Unique { base: None } selects the cheapest positive finite floor
        // even when a pricier base has more listings (matching `compute_unique_floor`).
        let mut pricey_base = sample_price_entry(
            unique_base_lookup_key("Precursor's Emblem", "Two-Stone Ring", 0, false),
            "Precursor's Emblem",
            Some("Two-Stone Ring"),
            None,
            "UniqueAccessory",
            500.0,
        );
        pricey_base.listings = Some(80);
        let mut cheap_base = sample_price_entry(
            unique_base_lookup_key("Precursor's Emblem", "Sapphire Ring", 0, false),
            "Precursor's Emblem",
            Some("Sapphire Ring"),
            None,
            "UniqueAccessory",
            50.0,
        );
        cheap_base.listings = Some(10);
        let multi_base_lookup = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![pricey_base, cheap_base],
        });
        assert_eq!(
            lookup_item_key_estimate(
                &multi_base_lookup,
                &ItemKey::Unique {
                    name: Arc::from("Precursor's Emblem"),
                    base: None,
                    variant: None,
                    links: 0,
                    corrupted: false,
                }
            ),
            Some(50.0)
        );
    }
}

//! Currency retry planning, numeric bound loosening, and empty-search filter
//! relaxation.

use crate::Game;
use crate::item_parser::{ItemFlag, ItemRarity, ModKind, ParsedItem};
use crate::poe2_triage::{
    is_sekhema_relic_item, relic_mod_priority_rank, tablet_mod_priority_rank,
};

use super::desirability::{ModDesirability, gear_mod_desirability};
use super::smart_filters::{
    is_discrete_tier_mod, is_ilvl_crafting_base, is_locked_tablet_uses, is_tablet_item_class,
};
use super::{ActiveFilters, EquipmentStatKind, ModFilter, TradeRarityFilter};

/// Returns the default GGG Trade `price.option` currency filter for `game`:
/// - **PoE 1:** `Some("chaos_divine")` (Chaos or Divine).
/// - **PoE 2:** `None` (GGG "Relative" / Any currency so Exalted, Chaos, and
///   Divine listings all appear and normalize accurately).
pub const fn default_price_currency_for_game(game: Game) -> Option<&'static str> {
    match game {
        Game::Poe1 => Some("chaos_divine"),
        Game::Poe2 => None,
    }
}

/// Returns GGG Trade's compound primary-currency filter slug for `game`
/// (`"chaos_divine"` in PoE 1, `"exalted_divine"` in PoE 2).
pub const fn compound_price_currency(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "chaos_divine",
        Game::Poe2 => "exalted_divine",
    }
}

/// Returns `true` when `currency` matches `game`'s compound currency filter
/// (`"chaos_divine"` in PoE 1, `"exalted_divine"` in PoE 2).
pub fn is_compound_price_currency(currency: Option<&str>, game: Game) -> bool {
    currency
        .map(str::trim)
        .is_some_and(|c| c.eq_ignore_ascii_case(compound_price_currency(game)))
}

/// Returns `true` when `currency` is unrestricted (`None` / empty) or matches
/// `game`'s compound primary-currency filter rather than a single currency slice.
pub fn is_broad_price_currency(currency: Option<&str>, game: Game) -> bool {
    currency.is_none_or(|c| c.trim().is_empty()) || is_compound_price_currency(currency, game)
}

/// Broadens a restrictive `price_currency` filter when an initial search
/// returns zero listings:
/// - **PoE 1:** single currency (`"chaos"`, `"divine"`, etc.) -> `"chaos_divine"`,
///   and `"chaos_divine"` -> `None` (Any, covering mirror-tier listings).
/// - **PoE 2:** any explicit currency filter (`"exalted"`, `"chaos"`, `"divine"`,
///   `"exalted_divine"`) -> `None` (Any / Relative).
///
/// Returns `None` when already unrestricted (`None` or empty).
pub fn fallback_price_currency_for_empty_search(
    filters: &ActiveFilters,
    game: Game,
) -> Option<ActiveFilters> {
    let cur = filters
        .price_currency
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())?;
    let mut next = filters.clone();
    next.price_currency = match game {
        Game::Poe1 if !cur.eq_ignore_ascii_case("chaos_divine") => Some("chaos_divine".to_owned()),
        Game::Poe1 | Game::Poe2 => None,
    };
    Some(next)
}

/// Plans the single automatic retry after an empty live trade search, returning
/// `(next_filters, marks_relaxed)`:
/// 1. When `filters.price_currency` is restricted to a narrow single currency
///    (not broad), widens currency first (`marks_relaxed = false`) so
///    adjacent-currency listings surface without loosening mods.
/// 2. Otherwise (already on PoE 1 `"chaos_divine"`, PoE 2 `"exalted_divine"`,
///    or `None`), relaxes tight Rare/Magic mod/property filters first
///    (`marks_relaxed = true`) so default PoE 1 Rare searches relax tight mods
///    instead of burning the single retry slot on `"chaos_divine"` -> `None`.
/// 3. If filter relaxation returns `None` (e.g. mirror-tier Uniques,
///    commodities, or already-relaxed gear), widens broad currency to `None`
///    (Any) (`marks_relaxed = false`).
pub fn plan_empty_search_retry(
    item: &ParsedItem,
    filters: &ActiveFilters,
    game: Game,
) -> Option<(ActiveFilters, bool)> {
    if !is_broad_price_currency(filters.price_currency.as_deref(), game) {
        return fallback_price_currency_for_empty_search(filters, game).map(|f| (f, false));
    }
    relax_filters_for_empty_search(item, filters)
        .map(|f| (f, true))
        .or_else(|| fallback_price_currency_for_empty_search(filters, game).map(|f| (f, false)))
}

/// Returns `true` when a Unique item has special links, corruption, synthesis,
/// or a high-percentile variable roll (`>= 75%`) where live listings can differ
/// materially from the baseline `PriceIndex` average.
pub fn is_roll_sensitive_unique(item: &ParsedItem) -> bool {
    if item.rarity != ItemRarity::Unique {
        return false;
    }
    item.max_links() >= 5
        || item.has_flag(ItemFlag::Corrupted)
        || item.has_flag(ItemFlag::Synthesised)
        || item.mods.iter().any(|m| {
            m.tier
                .as_ref()
                .and_then(|t| t.roll_percentile)
                .is_some_and(|p| p >= 0.75)
        })
}

/// Default numeric loosening ratio (`15%`) used by [`relax_filters_for_empty_search`].
pub const AUTO_RELAX_LOOSEN_PCT: f64 = 0.15;

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn loosen_factor(pct: f64) -> f64 {
    (1.0 - pct.clamp(0.01, 0.5)).clamp(0.5, 0.99)
}

fn loosen_dps_bound(dps: f64, factor: f64) -> f64 {
    if dps <= 1.0 {
        normalize_zero(dps)
    } else {
        normalize_zero((dps * factor).floor().max(1.0))
    }
}

fn loosen_equipment_bounds(
    kind: EquipmentStatKind,
    lo: Option<f64>,
    hi: Option<f64>,
    factor: f64,
) -> (Option<f64>, Option<f64>) {
    let clamp_upper = |v: f64| match kind {
        EquipmentStatKind::Block => v.min(100.0),
        EquipmentStatKind::EnergyShield
        | EquipmentStatKind::Armour
        | EquipmentStatKind::Evasion
        | EquipmentStatKind::Ward
        | EquipmentStatKind::Spirit => v.min(f64::from(u32::MAX)),
        EquipmentStatKind::TotalDps | EquipmentStatKind::PhysDps | EquipmentStatKind::EleDps => v,
    };
    let next_lo = lo.map(|v| loosen_dps_bound(v, factor));
    let next_hi = if lo.is_none() {
        hi.map(|h| clamp_upper(loosen_mod_max(h, factor)))
    } else {
        hi
    };
    (next_lo, next_hi)
}

fn is_locked_empty_affix_pseudo(m: &ModFilter) -> bool {
    m.stat_id
        .as_deref()
        .is_some_and(|id| id.starts_with("pseudo.pseudo_number_of_empty_"))
}

/// Returns `true` when a mod's lower bound is a small discrete integer tier
/// that should stay locked during numeric loosening.
pub(super) fn is_locked_discrete_mod_bound(m: &ModFilter) -> bool {
    let Some(lo) = m.min else {
        return false;
    };
    if lo <= 0.0 || (lo - lo.round()).abs() > 1e-6 {
        return false;
    }
    let lower = m.label.to_ascii_lowercase();
    lo <= 3.0 || (lo <= 10.0 && is_discrete_tier_mod(&lower))
}

/// Relaxes a modifier `min` bound by `factor`, guaranteeing at least one step
/// of movement for positive bounds above `1.0`.
pub(super) fn loosen_mod_min(lo: f64, factor: f64) -> f64 {
    let relaxed = if lo > 0.0 {
        if (lo - 1.0).abs() < 1e-6 {
            return 1.0;
        }
        let scaled = (lo * factor).floor();
        if (scaled - lo).abs() < 1e-6 && lo > 1.0 {
            lo - 1.0
        } else if lo >= 1.0 {
            scaled.max(1.0)
        } else {
            ((lo * factor * 10.0).floor() / 10.0).max(0.1).min(lo)
        }
    } else {
        (lo / factor).floor()
    };
    normalize_zero(relaxed)
}

fn loosen_mod_max(hi: f64, factor: f64) -> f64 {
    let relaxed = if hi < 0.0 {
        let scaled = (hi * factor).ceil();
        if (scaled - hi).abs() < 1e-6 && hi < -1.0 {
            hi + 1.0
        } else {
            scaled.min(0.0)
        }
    } else {
        (hi / factor).ceil()
    };
    normalize_zero(relaxed)
}

#[allow(clippy::float_cmp)]
fn f64_changed(before: f64, after: f64) -> bool {
    before != after
}

fn is_locked_exact_enchant(m: &ModFilter) -> bool {
    m.kind == ModKind::Enchant
        && matches!((m.min, m.max), (Some(lo), Some(hi)) if (lo - hi).abs() < 1e-6)
}

/// Returns `true` when [`loosen_filter_bounds`] at `10%` would actually relax
/// at least one bound, without cloning `filters`.
pub fn has_loosable_bounds(filters: &ActiveFilters) -> bool {
    let factor = loosen_factor(0.10);
    if EquipmentStatKind::ALL.iter().any(|&kind| {
        let (lo, hi) = filters.equipment_bounds(kind);
        let (next_lo, next_hi) = loosen_equipment_bounds(kind, lo, hi, factor);
        match (lo, next_lo) {
            (Some(a), Some(b)) if f64_changed(a, b) => return true,
            _ => {}
        }
        matches!((hi, next_hi), (Some(a), Some(b)) if f64_changed(a, b))
    }) {
        return true;
    }
    filters.mods.iter().any(|m| {
        if !m.enabled
            || !m.is_searchable()
            || m.option_id.is_some()
            || is_locked_exact_enchant(m)
            || is_locked_empty_affix_pseudo(m)
            || is_locked_tablet_uses(m)
            || is_locked_discrete_mod_bound(m)
        {
            return false;
        }
        if m.min
            .is_some_and(|lo| f64_changed(lo, loosen_mod_min(lo, factor)))
        {
            return true;
        }
        m.min.is_none()
            && m.max
                .is_some_and(|hi| f64_changed(hi, loosen_mod_max(hi, factor)))
    })
}

/// Loosens all active numeric bounds in `filters` by `pct` (e.g. `0.10` for 10%)
/// so zero-listing or overly tight searches broaden in one click.
///
/// Exact-count enchants (such as Cluster Jewel passive counts where `min == max`),
/// empty-affix count pseudos, option-based mods, and unmapped mods are left
/// untouched so loosening never mutates ignored bounds or matches the wrong slot count.
pub fn loosen_filter_bounds(filters: &ActiveFilters, pct: f64) -> ActiveFilters {
    let factor = loosen_factor(pct);
    let mut next = filters.clone();
    for kind in EquipmentStatKind::ALL {
        let (lo, hi) = next.equipment_bounds(kind);
        if lo.is_some() || hi.is_some() {
            let (next_lo, next_hi) = loosen_equipment_bounds(kind, lo, hi, factor);
            next.set_equipment_bounds(kind, next_lo, next_hi);
        }
    }
    for m in &mut next.mods {
        if !m.enabled
            || !m.is_searchable()
            || m.option_id.is_some()
            || is_locked_exact_enchant(m)
            || is_locked_empty_affix_pseudo(m)
            || is_locked_tablet_uses(m)
            || is_locked_discrete_mod_bound(m)
        {
            continue;
        }
        if let Some(lo) = m.min {
            m.min = Some(loosen_mod_min(lo, factor));
        }
        if let Some(hi) = m.max
            && m.min.is_none()
        {
            m.max = Some(loosen_mod_max(hi, factor));
        }
    }
    next
}

fn is_poe2_sekhema_relic_for_relax(item: &ParsedItem) -> bool {
    is_sekhema_relic_item(&item.item_class, &item.base_type)
        && item.game_hint != Some(Game::Poe1)
        && (item.game_hint == Some(Game::Poe2)
            || item
                .mods
                .iter()
                .any(|m| relic_mod_priority_rank(&m.text.to_ascii_lowercase()) < 2))
}

fn is_special_implicit_base_for_relax(base_type: &str) -> bool {
    matches!(
        base_type.trim(),
        "Simplex Amulet"
            | "Astrolabe Amulet"
            | "Focused Amulet"
            | "Helical Ring"
            | "Cogwork Ring"
            | "Geodesic Ring"
            | "Manifold Ring"
            | "Composite Ring"
            | "Stygian Vise"
            | "Crystal Belt"
            | "Vanguard Belt"
            | "Opal Ring"
            | "Steel Ring"
            | "Vermillion Ring"
            | "Iolite Ring"
            | "Cerulean Ring"
            | "Bone Ring"
            | "Breach Ring"
            | "Stellar Amulet"
    )
}

/// Returns `true` when `item`'s base type is identity-defining and must not be
/// cleared during automatic empty-search relaxation.
pub(super) fn is_identity_base_for_relax(item: &ParsedItem) -> bool {
    item.base_type.contains("Cluster Jewel")
        || item.cluster_passives.is_some()
        || is_special_implicit_base_for_relax(&item.base_type)
        || item.item_class.ends_with("Flasks")
        || is_tablet_item_class(&item.item_class)
        || is_poe2_sekhema_relic_for_relax(item)
        || matches!(
            item.item_class.as_str(),
            "Tinctures" | "Charms" | "Maps" | "Waystones" | "Captured Beasts" | "Abyss Jewels"
        )
}

/// Parses a tier badge (`P1`, `S2`, `T4`, etc.) into a numeric tier rank,
/// defaulting untiered badges to mid-tier (`3`).
pub(super) fn parsed_tier_number(badge: &str) -> u8 {
    let trimmed = badge.trim();
    let digits = trimmed
        .strip_prefix(['P', 'S', 'T', 'p', 's', 't'])
        .unwrap_or(trimmed);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return digits.parse::<u8>().unwrap_or(3);
    }
    // Untiered mods (Essence, Delve, Veiled, Influenced, or standard Ctrl+C)
    // rank mid-tier rather than worst (`99`) so low-tier T4+ junk drops first.
    3
}

/// Picks the single lowest-priority enabled modifier to drop during automatic
/// `0`-result relaxation while preserving identity mods (`Fractured`, locked
/// `Enchant`s, and the final remaining active mod).
fn pick_weakest_droppable_mod_index(
    item: &ParsedItem,
    mods: &[ModFilter],
    is_cluster: bool,
    is_tablet: bool,
    is_relic: bool,
) -> Option<usize> {
    let active_mapped = mods
        .iter()
        .filter(|m| m.enabled && m.is_searchable())
        .count();
    if active_mapped < 2 {
        return None;
    }

    mods.iter()
        .enumerate()
        .filter(|(_, m)| {
            m.enabled
                && m.is_searchable()
                && m.kind != ModKind::Fractured
                && !is_locked_tablet_uses(m)
                && !is_locked_exact_enchant(m)
                && !(is_cluster && m.kind == ModKind::Enchant)
        })
        .max_by(|(idx_a, a), (idx_b, b)| {
            // Higher sort key = lower priority = drop first:
            // 1. On Precursor Tablets and Sekhema Relics, drop lower-priority
            //    synergy mods before core value multipliers; on regular gear,
            //    drop Low/Standard desirability mods before High-value stats.
            // 2. Drop individual explicit/implicit mods before broad pseudo totals.
            // 3. Drop higher tier numbers (T2/T3/unknown) before T1.
            // 4. Drop lower roll percentiles first.
            // 5. Tie-break by later row index.
            let key = |idx: usize, m: &ModFilter| -> (u8, u8, u8, i32, usize) {
                let item_priority_rank = if is_tablet && m.kind == ModKind::Explicit {
                    tablet_mod_priority_rank(&m.label.to_ascii_lowercase())
                } else if is_relic && m.kind == ModKind::Explicit {
                    relic_mod_priority_rank(&m.label.to_ascii_lowercase())
                } else if is_cluster && m.kind == ModKind::Explicit {
                    u8::from(
                        !m.label
                            .to_ascii_lowercase()
                            .starts_with("1 added passive skill is "),
                    )
                } else if !m.is_pseudo {
                    match gear_mod_desirability(item, &m.label.to_ascii_lowercase()) {
                        ModDesirability::High => 0,
                        ModDesirability::Standard => 1,
                        ModDesirability::Low => 2,
                    }
                } else {
                    0
                };
                let non_pseudo = u8::from(!m.is_pseudo);
                let tier_rank = parsed_tier_number(&m.tier_badge);
                #[allow(clippy::cast_possible_truncation)]
                let neg_pct = m
                    .roll_percentile
                    // Fixed-value chase mods (`+1 Skill Gems`, `Tailwind`, etc.) carry no
                    // roll range; rank them as top-rolled (`-1000`) so low-rolled mods drop first.
                    .map_or(-1_000, |p| -((p.clamp(0.0, 1.0) * 1_000.0).round() as i32));
                (item_priority_rank, non_pseudo, tier_rank, neg_pct, idx)
            };
            key(*idx_a, a).cmp(&key(*idx_b, b))
        })
        .map(|(idx, _)| idx)
}

/// Broadens overly tight initial Rare/Magic gear filters after a `0`-listing
/// trade search so one automatic retry can surface real comps without manual
/// checkbox toggling.
///
/// Strategy:
/// - Skips non-gear items (commodities, gems, maps/waystones, uniques, and
///   normal crafting bases whose identity is the base + iLvl).
/// - Loosens active numeric bounds by [`AUTO_RELAX_LOOSEN_PCT`] (`15%`) while
///   keeping locked exact enchants (such as Cluster Jewel passive counts) and
///   discrete small-integer bounds (`1`, `2`, `3` like `+1/+2/+3 Skill Gems`)
///   intact.
/// - Drops `min_ilvl` on non-cluster Rare/Magic gear unless the item is an
///   iLvl crafting base (e.g. `ilvl >= 84` Fractured/Synthesised/Influenced).
/// - If numeric bounds and `min_ilvl` produced no change and `rarity` is narrower
///   than `NonUnique` (for example a Magic Cluster Jewel with option-only mods),
///   broadens `rarity` to `NonUnique` before disabling any modifier.
/// - When `>= 4` mapped mods are active, or when the earlier steps still produced
///   no change, disables the single lowest-priority non-fractured/non-enchant mod
///   (preserving fixed-value chase mods ahead of low-tier rolls).
/// - Falls back to clearing `match_base_type` when a broader slot `category`
///   exists and the base is not an identity base (Cluster Jewel, Flask, Abyss
///   Jewel, or special-implicit base such as Simplex Amulet / Helical Ring /
///   Stygian Vise / Breach Ring).
///
/// Returns `None` when the item is ineligible or no filter can be relaxed.
pub fn relax_filters_for_empty_search(
    item: &ParsedItem,
    filters: &ActiveFilters,
) -> Option<ActiveFilters> {
    if !matches!(item.rarity, ItemRarity::Rare | ItemRarity::Magic)
        || item.is_commodity()
        || item.map.is_some()
    {
        return None;
    }

    let is_cluster = item.base_type.contains("Cluster Jewel") || item.cluster_passives.is_some();
    let mut next = loosen_filter_bounds(filters, AUTO_RELAX_LOOSEN_PCT);
    if !is_cluster && !is_ilvl_crafting_base(item) {
        next.min_ilvl = None;
    }

    if next == *filters
        && next
            .rarity
            .is_some_and(|r| r != TradeRarityFilter::NonUnique)
    {
        next.rarity = Some(TradeRarityFilter::NonUnique);
    }

    let active_mapped = next
        .mods
        .iter()
        .filter(|m| m.enabled && m.is_searchable())
        .count();
    let changed_so_far = next != *filters;

    if (active_mapped >= 4 || !changed_so_far)
        && let Some(drop_idx) = pick_weakest_droppable_mod_index(
            item,
            &next.mods,
            is_cluster,
            is_tablet_item_class(&item.item_class),
            is_poe2_sekhema_relic_for_relax(item),
        )
    {
        next.mods[drop_idx].enabled = false;
    }

    if next == *filters
        && next.match_base_type
        && next.category.is_some()
        && !is_identity_base_for_relax(item)
    {
        next.match_base_type = false;
    }

    (next != *filters).then_some(next)
}

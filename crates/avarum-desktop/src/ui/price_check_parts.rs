//! Shared price-checker UI components reused by both the in-app
//! Price Check Workbench and the native floating overlay.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use avarum_core::Game;
use avarum_core::item_parser::{
    ItemFlag, ItemRarity, ModKind, ParsedItem, count_rare_affix_slots, count_rare_high_tiers,
};
use avarum_core::map_danger::{DangerModConfig, is_map_or_waystone, match_danger_mod_text};
use avarum_core::poe2_corruption::PriceCheckUniqueVaalHook;
use avarum_core::poe2_triage::{TabletRelicTriage, TriageModTier, TriageVerdict};
use avarum_core::price_check::ProfitHook;
use avarum_core::trade_query::{
    ActiveFilters, DEFAULT_ROLL_TOLERANCE_PCT, EquipmentStatKind, HistogramBucket, IronRuneTier,
    ListingEquipmentStats, ListingSummary, ModFilter, Poe2UpgradeEstimate, TradeListing,
    TradeRarityFilter, TradeStatus, WhatIfPreset, can_normalize_q20, canonical_trade_base_type,
    equipment_filter_specs, normalize_q20_u32, normalize_weapon_dps_q20,
    poe2_normal_max_rune_sockets,
};
pub use avarum_core::trade_query::{has_loosable_bounds, loosen_filter_bounds};
use avarum_core::unid_unique::{IdVerdict, UnidIdAssessment, UnidIdMode, UnidUniqueCandidate};
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{DIVINE_SWITCH_RATIO, format_clean_amount, format_int};
use crate::poeprices::PoePricesEstimate;
use crate::routes::{MarketNavTarget, Poe2CorruptionPrefill, ToolId};
use crate::trade_client::{TradeClient, TradeSearchResult};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, FigureSize, ItemArtTile, ItemArtWell, PriceFigure, SignedFigure,
    SignedPercent, focus_dom_field, is_activation_key, next_modal_uid, use_presence,
};

/// Maps a [`ParsedItem`] rarity (and corrupted state) to a `data-rarity` CSS slug.
pub fn rarity_slug(item: &ParsedItem) -> &'static str {
    match item.rarity {
        ItemRarity::Unique => "unique",
        ItemRarity::Rare => "rare",
        ItemRarity::Magic => "magic",
        ItemRarity::Currency | ItemRarity::DivinationCard => "currency",
        ItemRarity::Gem => "gem",
        ItemRarity::Normal | ItemRarity::Quest => {
            if item.has_flag(ItemFlag::Corrupted) {
                "corrupted"
            } else {
                "normal"
            }
        }
    }
}

/// Maps an [`ItemRarity`] to its WCAG-compliant rarity text color class.
pub const fn rarity_text_class(rarity: ItemRarity) -> &'static str {
    match rarity {
        ItemRarity::Unique => "text-unique-text",
        ItemRarity::Rare => "text-rare-text",
        ItemRarity::Magic => "text-magic-text",
        ItemRarity::Currency | ItemRarity::DivinationCard => "text-currency-text",
        ItemRarity::Gem => "text-gem-text",
        ItemRarity::Normal | ItemRarity::Quest => "text-normal",
    }
}

/// Maps a [`TradeRarityFilter`] to its WCAG-compliant rarity text color class.
pub const fn trade_rarity_text_class(rarity: TradeRarityFilter) -> &'static str {
    match rarity {
        TradeRarityFilter::Normal => "text-normal",
        TradeRarityFilter::Magic => "text-magic-text",
        TradeRarityFilter::Rare => "text-rare-text",
        TradeRarityFilter::NonUnique => "text-body",
    }
}

/// Maps a [`ProfitHook`] to its destination [`MarketNavTarget`] in `avarum-desktop`.
pub fn profit_hook_target(hook: &ProfitHook, game: Game) -> MarketNavTarget {
    let tool = match hook.tool.as_str() {
        "exchange" => ToolId::Exchange,
        "gems" => ToolId::Gems,
        "links" => ToolId::Links,
        "cards" => ToolId::Cards,
        "conversions" => ToolId::Conversions,
        "reforge" => ToolId::Reforge,
        "beasts" => ToolId::Beasts,
        _ => ToolId::BestCrafts,
    }
    .fallback_for(game);
    MarketNavTarget {
        tool,
        market_id: hook.market_id,
    }
}

/// Copies `text` to the system clipboard natively on Windows (avoiding WebView2
/// `navigator.clipboard` user-gesture / origin restrictions), falling back to
/// the `WebView` clipboard API on other platforms. Returns `true` on success.
pub fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        arboard::Clipboard::new()
            .and_then(|mut cb| cb.set_text(text.to_owned()))
            .is_ok()
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(encoded) = serde_json::to_string(text) {
            let script = format!("navigator.clipboard?.writeText({encoded}).catch(() => {{}});");
            let _ = document::eval(&script);
            return true;
        }
        false
    }
}

/// Opens a validated canonical `https://www.pathofexile.com/trade` (or `/trade2`)
/// URL in the default browser.
///
/// # Errors
/// Returns an error sentence if `url` contains control/whitespace characters, does
/// not parse as a clean `https` URL on `www.pathofexile.com` under `/trade` or
/// `/trade2`, or if launching the browser fails.
pub fn open_trade_url(url: &str) -> Result<(), String> {
    let canonical = validate_trade_url(url)?;
    webbrowser::open(&canonical).map_err(|e| format!("Could not open browser: {e}"))
}

fn validate_trade_url(raw: &str) -> Result<String, String> {
    if raw.is_empty()
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("Refused to open an unexpected trade URL.".to_owned());
    }
    let parsed =
        url::Url::parse(raw).map_err(|_| "Refused to open an unexpected trade URL.".to_owned())?;
    let path = parsed.path();
    let valid_path = path == "/trade"
        || path == "/trade2"
        || path.starts_with("/trade/")
        || path.starts_with("/trade2/");
    let valid = parsed.scheme() == "https"
        && parsed.host_str() == Some("www.pathofexile.com")
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && valid_path;
    if !valid {
        return Err("Refused to open an unexpected trade URL.".to_owned());
    }
    Ok(parsed.into())
}

/// Splits a native GGG currency listing value into `(clean_number, short_unit)`
/// with trailing `.0`/`.00` noise removed (for example `("2.5", "div")`).
pub fn format_native_price_parts(amount: f64, currency_slug: &str) -> (String, String) {
    (
        format_clean_amount(amount),
        short_currency_tag(currency_slug).to_owned(),
    )
}

/// Formats a native GGG currency listing value cleanly (for example `2.5 div`).
pub fn format_native_price(amount: f64, currency_slug: &str) -> String {
    let (num, unit) = format_native_price_parts(amount, currency_slug);
    format!("{num} {unit}")
}

/// Splits a base-currency price into `(clean_number, unit, secondary_equiv)`,
/// switching to `div` at [`DIVINE_SWITCH_RATIO`] (`0.90`) of one Divine Orb.
pub fn format_dual_price_parts(
    base_value: f64,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> (String, String, Option<String>) {
    if let Some(div_rate) = divine_in_base
        && div_rate.is_finite()
        && div_rate > 0.0
        && base_value >= div_rate * DIVINE_SWITCH_RATIO
    {
        let divs = base_value / div_rate;
        return (
            format_clean_amount(divs),
            "div".to_owned(),
            Some(format!("{} {base_unit}", format_clean_amount(base_value))),
        );
    }
    (format_clean_amount(base_value), base_unit.to_owned(), None)
}

/// Formats a base-currency price cleanly, switching to `div` at [`DIVINE_SWITCH_RATIO`].
pub fn format_dual_price(
    base_value: f64,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> (String, Option<String>) {
    let (num, unit, sec) = format_dual_price_parts(base_value, base_unit, divine_in_base);
    (format!("{num} {unit}"), sec)
}

/// Scales a non-negative base-currency price into `div` when its magnitude
/// reaches [`DIVINE_SWITCH_RATIO`] (`0.90`) Divine, returning `(scaled_value, unit_label)`.
pub fn scale_dual_price(
    base_value: f64,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> (f64, String) {
    if let Some(div_rate) = divine_in_base
        && div_rate.is_finite()
        && div_rate > 0.0
        && base_value >= div_rate * DIVINE_SWITCH_RATIO
    {
        return (base_value / div_rate, "div".to_owned());
    }
    (base_value, base_unit.to_owned())
}

/// Formats a compact material list for a PoE 2 What-If upgrade estimate
/// (e.g. `"2x Artificer's Orb · 2x Greater Iron Rune"`).
pub fn format_poe2_upgrade_materials(estimate: &Poe2UpgradeEstimate) -> String {
    estimate
        .materials
        .iter()
        .map(|m| format!("{}× {}", m.count, m.name))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Compact PoE 2 upgrade-cost, Iron Rune tier selector, and net flip margin strip
/// shown beneath active PoE 2 What-If upgrade presets (`20% Quality`, `Artificer + Iron Runes`).
#[component]
pub fn Poe2UpgradeStrip(
    preset: WhatIfPreset,
    rune_tier: IronRuneTier,
    #[props(default = [true, true, true])] upgradable_tiers: [bool; 3],
    estimate: Option<Poe2UpgradeEstimate>,
    baseline_median: Option<f64>,
    current_median: Option<f64>,
    loading: bool,
    cooldown_secs: u64,
    divine_rate: Option<f64>,
    base_unit: String,
    #[props(default = false)] compact: bool,
    on_select_tier: EventHandler<IronRuneTier>,
) -> Element {
    let net_margin = if loading {
        None
    } else {
        match (&estimate, baseline_median, current_median) {
            (Some(est), Some(item_price), Some(finished_med)) => {
                Some(est.net_flip_margin_base(finished_med, item_price))
            }
            _ => None,
        }
    };
    let pad_cls = if compact {
        "px-2.5 py-1.5"
    } else {
        "px-3 py-2"
    };

    rsx! {
        div {
            class: "space-y-1.5 rounded-sm border border-bronze-edge bg-open {pad_cls}",
            "data-poe2-upgrade-strip": "true",
            if preset == WhatIfPreset::Poe2ArtificerIronRunes {
                div { class: "flex flex-wrap items-center justify-between gap-2",
                    span { class: "label-sc", "Iron Rune" }
                    div {
                        class: "seg seg-sm",
                        role: "group",
                        aria_label: "Iron Rune tier",
                        for (idx, tier) in IronRuneTier::ALL.into_iter().enumerate() {
                            {
                                let selected = rune_tier == tier;
                                let upgradable = upgradable_tiers[idx];
                                let blocked = !selected && (!upgradable || cooldown_secs > 0);
                                let lbl = if compact { tier.short_label() } else { tier.label() };
                                let full_tier = format!(
                                    "{} (+{}%)",
                                    tier.item_name(),
                                    tier.bonus_pct()
                                );
                                rsx! {
                                    button {
                                        key: "{tier.item_name()}",
                                        r#type: "button",
                                        class: "seg-btn nums",
                                        disabled: blocked,
                                        aria_label: "{full_tier}",
                                        title: if !upgradable && !selected {
                                            format!("{full_tier} — already met or exceeded")
                                        } else if blocked {
                                            format!("Wait {cooldown_secs}s")
                                        } else {
                                            full_tier.clone()
                                        },
                                        aria_pressed: selected.to_string(),
                                        onclick: move |_| {
                                            if !selected && !blocked {
                                                on_select_tier.call(tier);
                                            }
                                        },
                                        "{lbl}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "flex flex-wrap items-center justify-between gap-x-3 gap-y-1",
                div { class: "flex shrink-0 items-baseline gap-1.5",
                    span { class: "label-sc", "Upgrade Cost" }
                    if let Some(ref est) = estimate {
                        {
                            let (cost_val, cost_unit) = scale_dual_price(
                                est.total_cost_base,
                                &est.base_unit,
                                divine_rate,
                            );
                            rsx! {
                                PriceFigure {
                                    value: cost_val,
                                    unit: cost_unit,
                                    size: FigureSize::Cell,
                                }
                            }
                        }
                    } else {
                        span { class: "nums text-xs text-faint", "—" }
                    }
                }
                if let Some(margin_base) = net_margin {
                    {
                        let (m_val, m_unit) =
                            scale_signed_dual_price(margin_base, &base_unit, divine_rate);
                        rsx! {
                            div { class: "flex shrink-0 items-baseline gap-1.5",
                                span { class: "label-sc", "Net Margin" }
                                SignedFigure {
                                    value: m_val,
                                    unit: m_unit,
                                    size: FigureSize::Cell,
                                }
                            }
                        }
                    }
                }
            }
            if let Some(mats) = estimate
                .as_ref()
                .map(format_poe2_upgrade_materials)
                .filter(|s| !s.is_empty())
            {
                div {
                    class: "nums truncate text-xs text-muted",
                    title: "{mats}",
                    "{mats}"
                }
            }
        }
    }
}

/// Scales a signed base-currency delta into `div` when its magnitude reaches
/// [`DIVINE_SWITCH_RATIO`] (`0.90`) Divine, returning `(scaled_value, unit_label)`.
pub fn scale_signed_dual_price(
    diff_base: f64,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> (f64, String) {
    if let Some(div_rate) = divine_in_base
        && div_rate.is_finite()
        && div_rate > 0.0
        && diff_base.abs() >= div_rate * DIVINE_SWITCH_RATIO
    {
        return (diff_base / div_rate, "div".to_owned());
    }
    (diff_base, base_unit.to_owned())
}

/// Formats a What-If comparison locked to the hero figure's unit so the Glance
/// band renders `"2.8 div  ▲ +0.6 div  from 2.2"` without repeating units 3x.
pub fn format_what_if_delta_and_base(
    what_if_base: f64,
    baseline_base: f64,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> (f64, String, String) {
    if let Some(div_rate) = divine_in_base
        && div_rate.is_finite()
        && div_rate > 0.0
        && what_if_base >= div_rate * DIVINE_SWITCH_RATIO
    {
        let diff_div = (what_if_base - baseline_base) / div_rate;
        let base_div = baseline_base / div_rate;
        return (
            diff_div,
            "div".to_owned(),
            format!("from {}", format_clean_amount(base_div)),
        );
    }
    (
        what_if_base - baseline_base,
        base_unit.to_owned(),
        format!("from {}", format_clean_amount(baseline_base)),
    )
}

/// Formats a histogram bucket tooltip using the same `0.90` divine switchover
/// threshold as the histogram axis labels so tooltip units never disagree.
pub fn format_histogram_range_tooltip(
    min_base: f64,
    max_base: f64,
    count: usize,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> String {
    let noun = if count == 1 { "listing" } else { "listings" };
    if let Some(div_rate) = divine_in_base
        && div_rate.is_finite()
        && div_rate > 0.0
        && max_base >= div_rate * DIVINE_SWITCH_RATIO
    {
        let lo = format_clean_amount(min_base / div_rate);
        let hi = format_clean_amount(max_base / div_rate);
        if lo == hi {
            return format!("{lo} div: {count} {noun}");
        }
        return format!("{lo}–{hi} div: {count} {noun}");
    }
    let lo = format_clean_amount(min_base);
    let hi = format_clean_amount(max_base);
    if lo == hi {
        format!("{lo} {base_unit}: {count} {noun}")
    } else {
        format!("{lo}–{hi} {base_unit}: {count} {noun}")
    }
}

fn percentile_25(sorted: &[f64]) -> Option<f64> {
    percentile_at(sorted, 0.25)
}

fn percentile_75(sorted: &[f64]) -> Option<f64> {
    percentile_at(sorted, 0.75)
}

fn percentile_at(sorted: &[f64], q: f64) -> Option<f64> {
    let n = sorted.len();
    match n {
        0 => None,
        1 => Some(sorted[0]),
        _ => {
            #[allow(clippy::cast_precision_loss)]
            let pos = q * (n - 1) as f64;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let lo = pos.floor() as usize;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let hi = (pos.ceil() as usize).min(n - 1);
            #[allow(clippy::cast_precision_loss)]
            let frac = pos - lo as f64;
            Some(sorted[lo] + (sorted[hi] - sorted[lo]) * frac)
        }
    }
}

/// Resolves stack total valuation matching the Glance headline precedence:
/// `live_median` -> `native_live` -> `index_val`.
pub fn resolve_stack_total(
    live_median: Option<f64>,
    native_live: Option<(f64, &str)>,
    index_val: Option<f64>,
    stack_current: u32,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> Option<String> {
    let unit_base = live_median.or_else(|| index_val.filter(|_| native_live.is_none()));
    format_stack_total(
        unit_base,
        native_live,
        stack_current,
        base_unit,
        divine_in_base,
    )
}

/// Formats a stack total valuation label (e.g. `"14x = 2.10 div"`) when
/// `stack_current > 1` and a unit price is available.
pub fn format_stack_total(
    unit_base: Option<f64>,
    native: Option<(f64, &str)>,
    stack_current: u32,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> Option<String> {
    if stack_current <= 1 {
        return None;
    }
    let qty = f64::from(stack_current);
    if let Some(val) = unit_base.filter(|v| v.is_finite() && *v > 0.0) {
        let (total, _) = format_dual_price(val * qty, base_unit, divine_in_base);
        return Some(format!("{stack_current}× = {total}"));
    }
    if let Some((amt, slug)) = native.filter(|(a, _)| a.is_finite() && *a > 0.0) {
        let total = format_native_price(amt * qty, slug);
        return Some(format!("{stack_current}× = {total}"));
    }
    None
}

/// Visual confidence tier for a `poeprices.info` prediction score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoePricesConfidenceTier {
    /// `>= 70%` model confidence.
    High,
    /// `40%..70%` model confidence.
    Medium,
    /// `< 40%` model confidence.
    Low,
}

/// Classifies a rounded `poeprices.info` confidence percentage (`0..=100`).
pub const fn poeprices_confidence_tier(pct: u8) -> PoePricesConfidenceTier {
    if pct >= 70 {
        PoePricesConfidenceTier::High
    } else if pct >= 40 {
        PoePricesConfidenceTier::Medium
    } else {
        PoePricesConfidenceTier::Low
    }
}

/// Formats a `poeprices.info` `min-max` range using `PriceIndexLookup` base
/// units (switching cleanly to `div` at [`DIVINE_SWITCH_RATIO`]), falling back
/// to the raw reported currency when base normalization is unavailable.
pub fn format_poeprices_range(
    estimate: &PoePricesEstimate,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> String {
    if let (Some(lo), Some(hi)) = (estimate.min_base, estimate.max_base)
        && lo.is_finite()
        && hi.is_finite()
    {
        if let Some(div_rate) = divine_in_base
            && div_rate.is_finite()
            && div_rate > 0.0
            && hi >= div_rate * DIVINE_SWITCH_RATIO
        {
            let lo_txt = format_clean_amount(lo / div_rate);
            let hi_txt = format_clean_amount(hi / div_rate);
            if lo_txt == hi_txt {
                return format!("{lo_txt} div");
            }
            return format!("{lo_txt}–{hi_txt} div");
        }
        let lo_txt = format_clean_amount(lo);
        let hi_txt = format_clean_amount(hi);
        if lo_txt == hi_txt {
            return format!("{lo_txt} {base_unit}");
        }
        return format!("{lo_txt}–{hi_txt} {base_unit}");
    }
    let unit = short_currency_tag(&estimate.currency);
    let lo_txt = format_clean_amount(estimate.min_raw);
    let hi_txt = format_clean_amount(estimate.max_raw);
    if lo_txt == hi_txt {
        format!("{lo_txt} {unit}")
    } else {
        format!("{lo_txt}–{hi_txt} {unit}")
    }
}

/// Formats a concise tooltip for [`PoePricesEstimateStrip`], including
/// confidence, top model feature weights when present, and any API warning.
pub fn format_poeprices_tooltip(estimate: &PoePricesEstimate) -> String {
    let mut parts = Vec::new();
    if let Some(pct) = estimate.rounded_confidence() {
        parts.push(format!("poeprices.info ML estimate ({pct}% confidence)"));
    } else {
        parts.push("poeprices.info ML estimate".to_owned());
    }
    if !estimate.explanations.is_empty() {
        let mut ranked = estimate.explanations.clone();
        ranked.sort_by(|a, b| b.weight.abs().total_cmp(&a.weight.abs()));
        let top: Vec<String> = ranked
            .into_iter()
            .take(3)
            .map(|c| {
                let sign = if c.weight >= 0.0 { "+" } else { "" };
                format!("{} ({sign}{:.2})", c.mod_text, c.weight)
            })
            .collect();
        if !top.is_empty() {
            parts.push(top.join(", "));
        }
    }
    if let Some(ref warn) = estimate.warning_msg {
        parts.push(format!("Note: {warn}"));
    }
    parts.join(" · ")
}

/// Visually subordinate secondary row displaying an instant `poeprices.info`
/// ML estimate (range in `.nums` + rounded confidence with glyph cue).
#[component]
pub fn PoePricesEstimateStrip(
    estimate: Option<PoePricesEstimate>,
    loading: bool,
    base_unit: String,
    #[props(default = None)] divine_in_base: Option<f64>,
    #[props(default = false)] compact: bool,
) -> Element {
    let top_pad = if compact { "pt-1.5" } else { "pt-2" };

    if let Some(est) = estimate {
        let range_txt = format_poeprices_range(&est, &base_unit, divine_in_base);
        let conf = est
            .rounded_confidence()
            .map(|pct| (pct, poeprices_confidence_tier(pct)));
        let tooltip = format_poeprices_tooltip(&est);
        return rsx! {
            div {
                class: "flex items-center justify-between gap-2 border-t border-line {top_pad}",
                title: "{tooltip}",
                span { class: "label-sc shrink-0 text-faint", "poeprices.info" }
                div { class: "nums flex min-w-0 items-center gap-1.5 text-xs",
                    span { class: "truncate font-medium text-body", "{range_txt}" }
                    if let Some((pct, tier)) = conf {
                        span { class: "text-faint/60 shrink-0", "aria-hidden": "true", "·" }
                        {
                            let (tone, glyph) = match tier {
                                PoePricesConfidenceTier::High => {
                                    ("text-profit", Some(GlyphKind::Check))
                                }
                                PoePricesConfidenceTier::Medium => ("text-muted", None),
                                PoePricesConfidenceTier::Low => {
                                    ("text-warn", Some(GlyphKind::Warn))
                                }
                            };
                            rsx! {
                                span {
                                    class: "inline-flex shrink-0 items-center gap-0.5 {tone}",
                                    if let Some(kind) = glyph {
                                        Glyph { kind, size: 10 }
                                    }
                                    span { "{pct}%" }
                                }
                            }
                        }
                    }
                }
            }
        };
    }

    if loading {
        return rsx! {
            div {
                class: "flex items-center justify-between gap-2 border-t border-line {top_pad}",
                "aria-busy": "true",
                span { class: "label-sc shrink-0 text-faint", "poeprices.info" }
                div {
                    class: "skeleton-bar h-3.5 w-20",
                    "aria-label": "Fetching poeprices.info estimate",
                }
            }
        };
    }

    rsx! {}
}

/// Flat item header accented with a solid 2px top rarity border.
#[component]
pub fn RarityHeader(
    item: ParsedItem,
    icon_file: Option<String>,
    client: Option<ApiClient>,
    #[props(default = None)] resolved_unique_name: Option<String>,
    #[props(default = false)] unidentified_preselect: bool,
    #[props(default = false)] compact: bool,
    #[props(default = false)] narrow: bool,
    #[props(default = false)] sheet_top: bool,
    #[props(default = false)] is_page_heading: bool,
    #[props(default = Vec::new())] danger_tags: Vec<String>,
    #[props(default = None)] actions: Option<Element>,
) -> Element {
    let rarity_attr = rarity_slug(&item);
    let name_cls = rarity_text_class(item.rarity);
    let is_unique = item.rarity == ItemRarity::Unique;
    let is_unid_unique = is_unique && item.has_flag(ItemFlag::Unidentified);
    let icon_src = icon_file
        .as_deref()
        .filter(|f| !f.is_empty())
        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
    let show_art_well = icon_src.is_some() || is_unid_unique;
    let display_title = resolved_unique_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(item.name.as_str());
    let show_base = !item.base_type.is_empty() && item.base_type != display_title;
    let (stat_specs, flag_specs) = item_meta_specs_split(&item);
    let pad_cls = if compact { "px-3 py-2" } else { "px-4 py-3" };
    let radius_cls = if sheet_top {
        "rounded-t-[14px] min-[1120px]:rounded-none"
    } else {
        ""
    };
    let title_cls = if compact {
        "font-nums text-[15px] font-semibold leading-5 tracking-[0.005em] truncate"
    } else {
        "font-nums text-base font-semibold leading-6 tracking-[0.005em] truncate"
    };
    let art_px: u32 = if narrow {
        34
    } else if compact {
        40
    } else {
        44
    };
    let preselect_badge = (unidentified_preselect && is_unid_unique).then(|| "?".to_owned());
    let base_cls = if compact {
        "nums truncate text-xs text-muted"
    } else {
        "nums truncate text-[13px] text-muted"
    };
    let specs_cls = if compact {
        "nums mt-1.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-xs text-muted"
    } else {
        "nums mt-2 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[13px] text-muted"
    };
    let row_align = if show_base {
        "flex items-start justify-between gap-2.5"
    } else {
        "flex items-center justify-between gap-2.5"
    };

    rsx! {
        header {
            class: "rarity-head shrink-0 {pad_cls} {radius_cls}",
            "data-rarity": "{rarity_attr}",
            div { class: "{row_align}",
                div { class: "flex min-w-0 items-center gap-2.5",
                    if show_art_well {
                        ItemArtWell {
                            src: icon_src,
                            size: art_px,
                            unique: is_unique,
                            lazy: false,
                            badge: preselect_badge,
                        }
                    }
                    div { class: "min-w-0",
                        if is_page_heading {
                            h1 {
                                class: "{title_cls} {name_cls}",
                                title: "{display_title}",
                                "{display_title}"
                            }
                        } else {
                            h2 {
                                class: "{title_cls} {name_cls}",
                                title: "{display_title}",
                                "{display_title}"
                            }
                        }
                        if show_base {
                            div {
                                class: "{base_cls}",
                                title: "{item.base_type}",
                                "{item.base_type}"
                            }
                        }
                    }
                }
                if let Some(slot) = actions {
                    div { class: "flex shrink-0 items-center gap-1", {slot} }
                }
            }
            if !stat_specs.is_empty() || !flag_specs.is_empty() {
                div { class: "{specs_cls}",
                    for (idx, (label, tone)) in stat_specs.iter().enumerate() {
                        if idx > 0 {
                            span { class: "text-faint/60", "aria-hidden": "true", "·" }
                        }
                        span { class: "{tone}", "{label}" }
                    }
                    if !stat_specs.is_empty() && !flag_specs.is_empty() {
                        span {
                            class: "mx-0.5 inline-block h-3 w-px shrink-0 bg-line-strong",
                            "aria-hidden": "true",
                        }
                    }
                    for (idx, (label, tone)) in flag_specs.iter().enumerate() {
                        if idx > 0 {
                            span { class: "text-faint/60", "aria-hidden": "true", "·" }
                        }
                        span { class: "text-xs {tone}", "{label}" }
                    }
                }
            }
            if !danger_tags.is_empty() {
                div {
                    class: if compact {
                        "mt-1.5 flex items-start gap-1.5 text-xs font-medium text-corrupted-text"
                    } else {
                        "mt-2 flex items-start gap-1.5 text-[13px] font-medium text-corrupted-text"
                    },
                    role: "status",
                    Glyph {
                        kind: GlyphKind::Warn,
                        size: if compact { 12 } else { 13 },
                        class: "mt-0.5 shrink-0".to_owned(),
                    }
                    div { class: "flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-0.5",
                        for (idx, tag) in danger_tags.into_iter().enumerate() {
                            if idx > 0 {
                                span { class: "text-corrupted-text/55", "aria-hidden": "true", "·" }
                            }
                            span { "{tag}" }
                        }
                    }
                }
            }
        }
    }
}

/// Metadata spec `(label, tone_class)` pair for [`RarityHeader`] and `LedgerTable`.
pub type MetaSpec = (String, &'static str);

/// Splits concise metadata specs into `(stat_specs, semantic_flags)` for
/// [`RarityHeader`] so numeric specs and semantic flags sit on opposite sides
/// of a `1px` vertical divider without `·` separator collisions.
pub fn item_meta_specs_split(item: &ParsedItem) -> (Vec<MetaSpec>, Vec<MetaSpec>) {
    let mut stats = Vec::new();
    if let Some(tier) = item
        .map
        .as_ref()
        .and_then(|m| m.map_tier.or(m.waystone_tier))
    {
        stats.push((format!("T{tier}"), "text-value font-medium"));
    }
    if let Some(ilvl) = item.item_level {
        stats.push((format!("iLvl {ilvl}"), ""));
    }
    if let Some(links) = item.sockets.as_ref().map(|s| s.max_links)
        && links >= 5
    {
        stats.push((format!("{links}L"), "text-value font-medium"));
    }
    if let Some(rune_sockets) = item.sockets.as_ref().map(|s| s.rune_sockets)
        && rune_sockets > 0
    {
        let is_exceptional_sockets = poe2_normal_max_rune_sockets(&item.item_class)
            .is_some_and(|normal_max| rune_sockets > normal_max);
        let tone = if is_exceptional_sockets {
            "text-value font-medium"
        } else {
            ""
        };
        stats.push((format!("{rune_sockets}S"), tone));
    }
    if let Some(gem) = item.gem.as_ref() {
        stats.push((format!("Lv{}", gem.level), "text-gem-text"));
        if gem.quality > 0 {
            stats.push((format!("Q+{}%", gem.quality), "text-gem-text"));
        }
    } else if let Some(q) = item.quality
        && q > 0
    {
        let tone = if q > 20 { "text-value font-medium" } else { "" };
        stats.push((format!("Q+{q}%"), tone));
    }
    if let Some(stack) = item.stack_size {
        stats.push((format!("{}/{}", stack.current, stack.max), ""));
    }
    if let Some(dps) = item.weapon.as_ref()
        && dps.total_dps > 0.0
    {
        stats.push((format!("{} DPS", format_clean_amount(dps.total_dps)), ""));
    }
    if let Some(def) = item.defences.as_ref() {
        if let Some(ar) = def.armour.filter(|&v| v > 0) {
            stats.push((format!("{ar} AR"), ""));
        }
        if let Some(ev) = def.evasion.filter(|&v| v > 0) {
            stats.push((format!("{ev} EV"), ""));
        }
        if let Some(es) = def.energy_shield.filter(|&v| v > 0) {
            stats.push((format!("{es} ES"), ""));
        }
    }
    if let Some((prefixes, suffixes, has_open)) = count_rare_affix_slots(item) {
        let tone = if has_open { "text-value" } else { "" };
        stats.push((format!("{prefixes}P/{suffixes}S"), tone));
    }
    let (t1_count, t2_count) = count_rare_high_tiers(item);
    if t1_count > 0 {
        let tone = if t1_count >= 2 {
            "text-value font-medium"
        } else {
            "text-value"
        };
        stats.push((format!("{t1_count}× T1"), tone));
    }
    if t2_count > 0 {
        stats.push((format!("{t2_count}× T2"), ""));
    }

    (stats, item_meta_flag_specs(item))
}

fn item_meta_flag_specs(item: &ParsedItem) -> Vec<MetaSpec> {
    let mut flags = Vec::new();
    if let Some(support) = item.gem.as_ref().and_then(|g| g.imbued_support.as_deref()) {
        flags.push((format!("Imbued: {support}"), "text-gem-text font-medium"));
    }
    if item.has_flag(ItemFlag::Unidentified) {
        flags.push(("Unidentified".to_owned(), "text-warn font-medium"));
    }
    if item.has_flag(ItemFlag::Fractured) {
        flags.push(("Fractured".to_owned(), "text-mod-fractured"));
    }
    if item.has_flag(ItemFlag::Corrupted) {
        flags.push(("Corrupted".to_owned(), "text-corrupted-text font-medium"));
    }
    if item.has_flag(ItemFlag::Synthesised) {
        flags.push(("Synthesised".to_owned(), "text-value"));
    }
    if item.has_flag(ItemFlag::Split) {
        flags.push(("Split".to_owned(), "text-muted"));
    }
    if item.has_flag(ItemFlag::Mirrored) {
        flags.push(("Mirrored".to_owned(), "text-muted"));
    }
    if item.has_flag(ItemFlag::Sanctified) {
        flags.push(("Sanctified".to_owned(), "text-value"));
    }
    if item.has_flag(ItemFlag::Exceptional) && !item.name.starts_with("Exceptional ") {
        flags.push(("Exceptional".to_owned(), "text-value font-medium"));
    }
    flags
}

/// Concise plain-text metadata specs for [`RarityHeader`] and `LedgerTable` rows.
pub fn item_meta_specs(item: &ParsedItem) -> Vec<(String, &'static str)> {
    let (mut stats, flags) = item_meta_specs_split(item);
    stats.extend(flags);
    stats
}

/// Pure-Rust inline SVG trend sparkline (`72x24px` compact / `88x28px` standard)
/// with centered flat baseline, dashed start-value reference line, and terminal dot.
#[component]
pub fn SparklineSvg(
    points: Vec<Option<f64>>,
    #[props(default = 96)] width: u32,
    #[props(default = 28)] height: u32,
    #[props(default = None)] change_24h: Option<f64>,
    #[props(default = String::new())] unit: String,
) -> Element {
    let geom = compute_sparkline(&points, f64::from(width), f64::from(height), change_24h);
    if geom.segments.is_empty() && geom.dots.is_empty() {
        return rsx! {};
    }
    let stroke = match geom.trend {
        SparkTrend::Up => "var(--profit)",
        SparkTrend::Down => "var(--loss)",
        SparkTrend::Flat => "var(--text-muted)",
    };
    let unit_suffix = if unit.is_empty() {
        String::new()
    } else {
        format!(" {unit}")
    };
    let tip = format!(
        "48h: {}–{} (now {}{unit_suffix})",
        format_clean_amount(geom.min_val),
        format_clean_amount(geom.max_val),
        format_clean_amount(geom.last_val),
    );
    let pad = 3.0_f64;
    let x_end = (f64::from(width) - pad).max(pad);

    rsx! {
        svg {
            width: "{width}",
            height: "{height}",
            view_box: "0 0 {width} {height}",
            fill: "none",
            class: "shrink-0",
            role: "img",
            "aria-label": "{tip}",
            title { "{tip}" }
            if let Some(sy) = geom.start_y {
                line {
                    x1: "{pad:.1}",
                    y1: "{sy:.1}",
                    x2: "{x_end:.1}",
                    y2: "{sy:.1}",
                    stroke: "var(--chart-axis)",
                    stroke_width: "1",
                    stroke_dasharray: "2 2",
                }
            }
            for seg in geom.segments {
                polyline {
                    points: "{seg}",
                    stroke: "{stroke}",
                    stroke_width: "1.6",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
            }
            for (cx, cy) in geom.dots {
                circle {
                    cx: "{cx:.1}",
                    cy: "{cy:.1}",
                    r: "1.6",
                    fill: "{stroke}",
                }
            }
            if let Some((lx, ly)) = geom.terminal_dot {
                circle {
                    cx: "{lx:.1}",
                    cy: "{ly:.1}",
                    r: "2.2",
                    fill: "{stroke}",
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SparkTrend {
    Up,
    Down,
    Flat,
}

struct SparklineGeometry {
    segments: Vec<String>,
    dots: Vec<(f64, f64)>,
    start_y: Option<f64>,
    terminal_dot: Option<(f64, f64)>,
    min_val: f64,
    max_val: f64,
    last_val: f64,
    trend: SparkTrend,
}

#[allow(clippy::cast_precision_loss)]
fn compute_sparkline(
    points: &[Option<f64>],
    width: f64,
    height: f64,
    change_24h: Option<f64>,
) -> SparklineGeometry {
    let valid: Vec<f64> = points
        .iter()
        .flatten()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if valid.is_empty() {
        return SparklineGeometry {
            segments: Vec::new(),
            dots: Vec::new(),
            start_y: None,
            terminal_dot: None,
            min_val: 0.0,
            max_val: 0.0,
            last_val: 0.0,
            trend: SparkTrend::Flat,
        };
    }
    let min_v = valid.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = valid.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let is_flat = (max_v - min_v).abs() <= max_v.abs() * 1e-6;
    let span = (max_v - min_v).max(max_v * 0.05).max(1e-6);

    let first = valid.first().copied().unwrap_or(0.0);
    let last = valid.last().copied().unwrap_or(first);
    let trend = if let Some(ch) = change_24h.filter(|v| v.is_finite()) {
        if ch > 0.0005 {
            SparkTrend::Up
        } else if ch < -0.0005 {
            SparkTrend::Down
        } else {
            SparkTrend::Flat
        }
    } else {
        let change = if first > 0.0 {
            (last - first) / first
        } else {
            0.0
        };
        if change > 0.015 {
            SparkTrend::Up
        } else if change < -0.015 {
            SparkTrend::Down
        } else {
            SparkTrend::Flat
        }
    };

    let pad = 3.0;
    let inner_w = (width - pad * 2.0).max(1.0);
    let inner_h = (height - pad * 2.0).max(1.0);
    let total = points.len();

    let mut segments = Vec::new();
    let mut dots = Vec::new();
    let mut run: Vec<(f64, f64)> = Vec::new();
    let mut start_y = None;
    let mut terminal_dot = None;

    for (idx, val_opt) in points.iter().enumerate() {
        if let Some(val) = val_opt.filter(|v| v.is_finite() && *v > 0.0) {
            let px = if total <= 1 {
                width * 0.5
            } else {
                pad + (idx as f64 / (total - 1) as f64) * inner_w
            };
            let py = if is_flat {
                height * 0.5
            } else {
                let frac = ((val - min_v) / span).clamp(0.0, 1.0);
                pad + inner_h * (1.0 - frac)
            };
            if start_y.is_none() {
                start_y = Some(py);
            }
            terminal_dot = Some((px, py));
            run.push((px, py));
        } else {
            flush_spark_run(&mut run, &mut segments, &mut dots);
        }
    }
    flush_spark_run(&mut run, &mut segments, &mut dots);

    SparklineGeometry {
        segments,
        dots,
        start_y,
        terminal_dot,
        min_val: min_v,
        max_val: max_v,
        last_val: last,
        trend,
    }
}

fn flush_spark_run(
    run: &mut Vec<(f64, f64)>,
    segments: &mut Vec<String>,
    dots: &mut Vec<(f64, f64)>,
) {
    if run.len() == 1 {
        dots.push(run[0]);
    } else if run.len() > 1 {
        let mut s = String::new();
        for (idx, (x, y)) in run.iter().enumerate() {
            if idx > 0 {
                s.push(' ');
            }
            let _ = write!(s, "{x:.1},{y:.1}");
        }
        segments.push(s);
    }
    run.clear();
}

/// Computes the formatted `(mid_label, iqr_tooltip)` center axis readout for
/// [`PriceHistogramSvg`] using the clean listing interquartile range (`p25-p75`).
pub fn format_histogram_mid_label(
    summary: &ListingSummary,
    base_unit: &str,
    divine_in_base: Option<f64>,
) -> Option<(String, String)> {
    let mut clean: Vec<f64> = summary
        .listings
        .iter()
        .filter(|l| !l.suspect_outlier)
        .filter_map(|l| l.normalized_base)
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    clean.sort_by(f64::total_cmp);

    if clean.len() >= 2
        && let (Some(p25), Some(p75)) = (percentile_25(&clean), percentile_75(&clean))
    {
        if let Some(div_rate) = divine_in_base
            && div_rate.is_finite()
            && div_rate > 0.0
            && p75 >= div_rate * DIVINE_SWITCH_RATIO
        {
            let lo = format_clean_amount(p25 / div_rate);
            let hi = format_clean_amount(p75 / div_rate);
            let range = if lo == hi {
                format!("{lo} div")
            } else {
                format!("{lo}–{hi} div")
            };
            return Some((format!("Mid {range}"), format!("IQR (p25–p75): {range}")));
        }
        let lo = format_clean_amount(p25);
        let hi = format_clean_amount(p75);
        let range = if lo == hi {
            format!("{lo} {base_unit}")
        } else {
            format!("{lo}–{hi} {base_unit}")
        };
        return Some((format!("Mid {range}"), format!("IQR (p25–p75): {range}")));
    }

    summary.median_base.map(|m| {
        let med = format_dual_price(m, base_unit, divine_in_base).0;
        (format!("Mid {med}"), format!("Median: {med}"))
    })
}

/// Computes the pixel height for a single histogram bar.
///
/// Empty bins (`count == 0`) render as a `1px` baseline tick instead of
/// inheriting the `3px` populated-bar floor so price gaps remain honest.
pub fn histogram_bar_height(count: usize, max_count: usize, chart_height: f64) -> f64 {
    if count == 0 {
        return 1.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let scaled = (count as f64 / max_count.max(1) as f64) * chart_height;
    scaled.round().max(3.0)
}

/// Returns the single populated histogram bucket index containing `median` (so
/// boundary values equal to both `b[i].max_base` and `b[i+1].min_base` never
/// double-highlight two adjacent bars).
pub fn histogram_median_bucket_index(
    buckets: &[HistogramBucket],
    median: Option<f64>,
) -> Option<usize> {
    let m = median?;
    buckets
        .iter()
        .position(|b| b.count > 0 && m >= b.min_base && m <= b.max_base + 1e-6)
}

/// Chooses the initial bucket index when keyboard focus enters [`PriceHistogramSvg`].
///
/// Prefers the populated bucket containing `median`, falling back to the peak-count
/// bucket and finally index `0`.
pub fn default_histogram_inspect_index(
    buckets: &[HistogramBucket],
    median: Option<f64>,
) -> Option<usize> {
    if buckets.is_empty() {
        return None;
    }
    if let Some(idx) = histogram_median_bucket_index(buckets, median) {
        return Some(idx);
    }
    buckets
        .iter()
        .enumerate()
        .reduce(|best, cur| {
            if cur.1.count > best.1.count {
                cur
            } else {
                best
            }
        })
        .map(|(idx, _)| idx)
}

/// Merges newly fetched pagination listings into `existing`, re-normalizes every
/// listing against the current `price_index` and `/data/static`
/// `catalog_currencies` (preventing unnormalized page-1 listings from being
/// dropped when `price_index` loads before page 2), and recomputes
/// [`ListingSummary`].
#[allow(clippy::too_many_arguments)]
pub fn merge_and_renormalize_listings(
    mut existing: Vec<avarum_core::trade_query::TradeListing>,
    incoming: Vec<avarum_core::trade_query::TradeListing>,
    game: Game,
    price_index: Option<&avarum_core::price_check::PriceIndexLookup>,
    catalog_currencies: Option<&std::collections::HashMap<String, String>>,
    total: u64,
    query_id: String,
    trade_url: String,
    remaining_ids: Vec<String>,
    now_unix: i64,
) -> ListingSummary {
    let mut seen: std::collections::HashSet<String> =
        existing.iter().map(|l| l.id.clone()).collect();
    for listing in incoming {
        if seen.insert(listing.id.clone()) {
            existing.push(listing);
        }
    }
    let normalized: Vec<avarum_core::trade_query::TradeListing> = existing
        .into_iter()
        .map(|mut listing| {
            listing.suspect_outlier = false;
            listing.age_label = avarum_core::trade_query::format_listing_age(
                now_unix.saturating_sub(listing.indexed_at).max(0),
            );
            listing.normalized_base =
                avarum_core::trade_query::normalize_trade_price_to_base_with_currencies(
                    listing.price_amount,
                    &listing.price_currency,
                    game,
                    price_index,
                    catalog_currencies,
                );
            listing
        })
        .collect();
    avarum_core::trade_query::analyze_listings(
        normalized,
        total,
        query_id,
        trade_url,
        remaining_ids,
        now_unix,
    )
}

/// Computes the next histogram bucket index for keyboard navigation keys
/// (`ArrowLeft`, `ArrowRight`, `Home`, `End`).
#[must_use]
pub fn histogram_nav_target(key: &Key, current: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let last = count - 1;
    match key {
        Key::ArrowLeft => Some(current.saturating_sub(1)),
        Key::ArrowRight => Some((current + 1).min(last)),
        Key::Home => Some(0),
        Key::End => Some(last),
        _ => None,
    }
}

/// Formats an accessible label for one price histogram bucket bar.
#[must_use]
pub fn format_histogram_bar_aria_label(
    idx: usize,
    total: usize,
    tip: &str,
    is_median: bool,
) -> String {
    if is_median {
        format!("Bucket {} of {}: {tip}, median bucket", idx + 1, total)
    } else {
        format!("Bucket {} of {}: {tip}", idx + 1, total)
    }
}

/// Full-bleed pixel-crisp price distribution histogram for live trade listings.
#[component]
pub fn PriceHistogramSvg(
    buckets: Vec<HistogramBucket>,
    summary: ListingSummary,
    base_unit: String,
    divine_in_base: Option<f64>,
    #[props(default = false)] compact: bool,
) -> Element {
    let histo_uid = use_hook(next_modal_uid);
    let bucket_count = buckets.len();
    let max_count = buckets.iter().map(|b| b.count).max().unwrap_or(1).max(1);
    let median = summary.median_base;
    let median_idx = histogram_median_bucket_index(&buckets, median);
    let default_idx = default_histogram_inspect_index(&buckets, median);
    let scope_key = (
        bucket_count,
        max_count,
        summary.min_clean_base.map(f64::to_bits),
        summary.max_clean_base.map(f64::to_bits),
    );
    let mut active_idx = use_signal(|| Option::<usize>::None);
    let mut kbd_focused = use_signal(|| false);
    let mut last_scope = use_signal(|| scope_key);
    if *last_scope.peek() != scope_key {
        last_scope.set(scope_key);
        active_idx.set(None);
    }

    if buckets.is_empty() {
        return rsx! {};
    }
    let h = if compact { 30.0_f64 } else { 44.0_f64 };
    let h_int = if compact { 30 } else { 44 };

    let min_lbl = summary
        .min_clean_base
        .map_or_default(|v| format_dual_price(v, &base_unit, divine_in_base).0);
    let mid_readout = format_histogram_mid_label(&summary, &base_unit, divine_in_base);
    let max_lbl = summary
        .max_clean_base
        .map_or_default(|v| format_dual_price(v, &base_unit, divine_in_base).0);
    let pad_cls = if compact { "px-2" } else { "px-3" };

    let inspected = active_idx().filter(|&i| i < bucket_count);
    let roving_idx = inspected.or(default_idx).unwrap_or(0);
    let inspected_tip = inspected.map(|i| {
        let b = &buckets[i];
        let tip = format_histogram_range_tooltip(
            b.min_base,
            b.max_base,
            b.count,
            &base_unit,
            divine_in_base,
        );
        let is_med = median_idx == Some(i);
        (i, tip, is_med)
    });

    rsx! {
        div {
            class: "well comp-swap-fade pt-1.5 pb-1.5 space-y-1",
            role: "group",
            aria_label: "Live listing price distribution, peak {max_count} listings. Use Left and Right arrows to move across buckets.",
            onmouseleave: move |_| {
                if !*kbd_focused.peek() {
                    active_idx.set(None);
                }
            },
            div {
                class: "nums flex items-center justify-between gap-2 {pad_cls} text-xs text-faint",
                if let Some((_, ref tip, _)) = inspected_tip {
                    span { class: "truncate text-value", "{tip}" }
                } else {
                    span { class: "truncate", "" }
                }
                span { class: "shrink-0", "Peak {max_count}" }
            }
            div {
                class: "flex w-full items-end gap-[2px] {pad_cls}",
                style: "height: {h_int}px;",
                for (idx, b) in buckets.iter().enumerate() {
                    {
                        let is_empty = b.count == 0;
                        let bh = histogram_bar_height(b.count, max_count, h);
                        let is_med = median_idx == Some(idx);
                        let is_active = inspected == Some(idx);
                        let tip = format_histogram_range_tooltip(
                            b.min_base,
                            b.max_base,
                            b.count,
                            &base_unit,
                            divine_in_base,
                        );
                        let bar_aria =
                            format_histogram_bar_aria_label(idx, bucket_count, &tip, is_med);
                        let bar_id = format!("poe-histo-{histo_uid}-{idx}");
                        rsx! {
                            div {
                                key: "hb-{idx}",
                                id: "{bar_id}",
                                class: "histo-bar-hit",
                                tabindex: if idx == roving_idx { "0" } else { "-1" },
                                role: "button",
                                aria_label: "{bar_aria}",
                                aria_pressed: is_active.to_string(),
                                title: "{tip}",
                                onmouseenter: move |_| active_idx.set(Some(idx)),
                                onpointerdown: move |_| active_idx.set(Some(idx)),
                                onfocus: move |_| {
                                    kbd_focused.set(true);
                                    active_idx.set(Some(idx));
                                },
                                onblur: move |_| {
                                    kbd_focused.set(false);
                                    if *active_idx.peek() == Some(idx) {
                                        active_idx.set(None);
                                    }
                                },
                                onclick: move |_| active_idx.set(Some(idx)),
                                onkeydown: move |ev| {
                                    if ev.modifiers().alt()
                                        || ev.modifiers().ctrl()
                                        || ev.modifiers().meta()
                                    {
                                        return;
                                    }
                                    let key = ev.key();
                                    if is_activation_key(&key) {
                                        ev.prevent_default();
                                        active_idx.set(Some(idx));
                                    } else if let Some(target_idx) =
                                        histogram_nav_target(&key, idx, bucket_count)
                                    {
                                        ev.prevent_default();
                                        active_idx.set(Some(target_idx));
                                        if target_idx != idx {
                                            focus_dom_field(&format!(
                                                "poe-histo-{histo_uid}-{target_idx}"
                                            ));
                                        }
                                    } else if key == Key::Escape && active_idx.peek().is_some() {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        active_idx.set(None);
                                    }
                                },
                                div {
                                    class: "histo-bar-col",
                                    "data-empty": is_empty.to_string(),
                                    "data-median": is_med.to_string(),
                                    "data-active": is_active.to_string(),
                                    style: "height: {bh:.0}px;",
                                }
                            }
                        }
                    }
                }
            }
            div {
                class: "nums flex items-center justify-between gap-2 {pad_cls} text-xs text-faint",
                span { class: "truncate", "{min_lbl}" }
                if let Some((mid_lbl, mid_tip)) = mid_readout {
                    span {
                        class: "shrink-0 font-medium text-value",
                        title: "{mid_tip}",
                        "{mid_lbl}"
                    }
                }
                span { class: "truncate text-right", "{max_lbl}" }
            }
        }
    }
}

/// Compact single-line `Avarum` profit hook navigation strip with optional
/// split `"+N more"` action segment separated by a `1px` vertical hairline.
#[component]
pub fn ProfitHookStrip(
    hook: ProfitHook,
    base_unit: String,
    #[props(default = None)] divine_in_base: Option<f64>,
    #[props(default = 0)] extra_hooks: usize,
    #[props(default = None)] on_open_more: Option<EventHandler<()>>,
    on_open: EventHandler<ProfitHook>,
) -> Element {
    let hook_click = hook.clone();
    let (scaled_profit, profit_unit) =
        scale_signed_dual_price(hook.profit_base, &base_unit, divine_in_base);

    if extra_hooks > 0
        && let Some(more_cb) = on_open_more
    {
        return rsx! {
            div { class: "hook-strip-group",
                button {
                    r#type: "button",
                    class: "hook-strip-main",
                    onclick: move |_| on_open.call(hook_click.clone()),
                    div { class: "flex min-w-0 items-center gap-2",
                        Glyph { kind: GlyphKind::Anvil, size: 14, class: "text-bronze-hi".to_owned() }
                        span {
                            class: "truncate text-xs font-medium text-value",
                            title: "{hook.label}",
                            "{hook.label}"
                        }
                    }
                    div { class: "flex shrink-0 items-center gap-2",
                        SignedFigure {
                            value: scaled_profit,
                            unit: profit_unit,
                            size: FigureSize::Cell,
                        }
                        if let Some(roi) = hook.roi {
                            SignedPercent { ratio: roi, size: FigureSize::Cell }
                        }
                        Glyph { kind: GlyphKind::ArrowRight, size: 13, class: "text-muted".to_owned() }
                    }
                }
                button {
                    r#type: "button",
                    class: "hook-strip-more nums",
                    title: "View all crafting & market hooks in Workbench",
                    onclick: move |_| more_cb.call(()),
                    "{extra_hooks} more"
                }
            }
        };
    }

    rsx! {
        button {
            r#type: "button",
            class: "hook-strip",
            onclick: move |_| on_open.call(hook_click.clone()),
            div { class: "flex min-w-0 items-center gap-2.5",
                Glyph { kind: GlyphKind::Anvil, size: 15, class: "text-bronze-hi".to_owned() }
                span {
                    class: "truncate text-sm font-medium text-value",
                    title: "{hook.label}",
                    "{hook.label}"
                }
            }
            div { class: "flex shrink-0 items-center gap-2.5",
                SignedFigure {
                    value: scaled_profit,
                    unit: profit_unit,
                    size: FigureSize::Cell,
                }
                if let Some(roi) = hook.roi {
                    SignedPercent { ratio: roi, size: FigureSize::Cell }
                }
                Glyph { kind: GlyphKind::ArrowRight, size: 14, class: "text-muted".to_owned() }
            }
        }
    }
}

/// Compact candidate-unique selector for unidentified uniques whose base type
/// is shared by multiple unique items (e.g. `Prismatic Jewel`, `Heavy Belt`,
/// `Crimson Jewel`, PoE 2 `Diamond`). Displays cached 2D icons and reference
/// prices so the player can match the hovered unique art in one click.
#[component]
pub fn UnidUniquePickerStrip(
    candidates: Vec<UnidUniqueCandidate>,
    selected: Option<String>,
    base_unit: String,
    #[props(default = None)] divine_in_base: Option<f64>,
    #[props(default = None)] client: Option<ApiClient>,
    #[props(default = false)] compact: bool,
    on_select: EventHandler<String>,
) -> Element {
    const INITIAL_VISIBLE: usize = 6;
    if candidates.len() <= 1 {
        return rsx! {};
    }
    let mut expanded = use_signal(|| false);
    let mut last_base = use_signal(|| {
        candidates
            .first()
            .map_or_else(String::new, |c| c.base_type.clone())
    });
    let cur_base = candidates.first().map_or("", |c| c.base_type.as_str());
    if last_base.peek().as_str() != cur_base {
        last_base.set(cur_base.to_owned());
        expanded.set(false);
    }

    let selected_norm = selected.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let show_all = expanded() || candidates.len() <= INITIAL_VISIBLE;
    let visible_len = if show_all {
        candidates.len()
    } else {
        INITIAL_VISIBLE
    };
    let hidden_count = candidates.len().saturating_sub(visible_len);
    let pad_cls = if compact {
        "px-2.5 py-2"
    } else {
        "px-3 py-2.5"
    };

    rsx! {
        div {
            class: "well space-y-2 {pad_cls}",
            "data-unid-unique-picker": "true",
            div { class: "flex items-center justify-between gap-2",
                span { class: "label-sc shrink-0", "Select Unique" }
                span { class: "nums truncate text-xs text-faint", "{candidates.len()} on {cur_base}" }
            }
            div {
                class: "grid grid-cols-2 gap-1.5",
                role: "group",
                aria_label: "Unidentified unique candidates",
                for cand in candidates.iter().take(visible_len) {
                    {
                        let is_selected = selected_norm
                            .as_deref()
                            .is_some_and(|s| s == cand.name.to_ascii_lowercase());
                        let name_for_click = cand.name.clone();
                        let icon_src = cand
                            .icon_file
                            .as_deref()
                            .filter(|f| !f.is_empty())
                            .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                        let price_lbl = cand
                            .identified_max_value
                            .or(cand.identified_base_value)
                            .map(|v| format_dual_price(v, &base_unit, divine_in_base).0);
                        let btn_tip = match (&price_lbl, cand.has_exact_ev) {
                            (Some(p), true) => format!("{} · up to {p} · Exact ID EV", cand.name),
                            (Some(p), false) => format!("{} · {p}", cand.name),
                            (None, true) => format!("{} · Exact ID EV", cand.name),
                            (None, false) => cand.name.clone(),
                        };
                        rsx! {
                            ItemArtTile {
                                key: "{cand.name}",
                                name: cand.name.clone(),
                                price_label: price_lbl,
                                empty_price_dash: true,
                                icon_src,
                                art_size: 40,
                                selected: is_selected,
                                multi_select: false,
                                toggleable: true,
                                semibold_title: true,
                                title: Some(btn_tip),
                                onclick: move |()| on_select.call(name_for_click.clone()),
                            }
                        }
                    }
                }
            }
            if hidden_count > 0 || (expanded() && candidates.len() > INITIAL_VISIBLE) {
                div { class: "flex justify-end",
                    if hidden_count > 0 {
                        button {
                            r#type: "button",
                            class: "pill-toggle nums text-faint",
                            onclick: move |_| expanded.set(true),
                            "+{hidden_count} more"
                        }
                    } else {
                        button {
                            r#type: "button",
                            class: "pill-toggle text-faint",
                            onclick: move |_| expanded.set(false),
                            "Fewer"
                        }
                    }
                }
            }
        }
    }
}

/// Formats an outcome probability (`0.0..=1.0`) concisely for the ID-EV table.
fn format_ev_probability(prob: f64) -> String {
    let pct = (prob * 100.0).clamp(0.0, 100.0);
    if pct < 10.0 {
        format!("{pct:.1}%")
    } else {
        format!("{pct:.0}%")
    }
}

/// Compact identify-vs-sell-unid valuation strip shared between the floating
/// Price Check overlay and the Workbench detail pane.
#[allow(clippy::too_many_lines)]
#[component]
pub fn UnidIdWorthStrip(
    assessment: UnidIdAssessment,
    base_unit: String,
    #[props(default = None)] divine_in_base: Option<f64>,
    #[props(default = None)] client: Option<ApiClient>,
    #[props(default = None)] fallback_icon_file: Option<String>,
    #[props(default = false)] compact: bool,
) -> Element {
    let mut expanded = use_signal(|| false);
    let mut last_name = use_signal(|| assessment.unique_name.clone());
    if *last_name.peek() != assessment.unique_name {
        last_name.set(assessment.unique_name.clone());
        expanded.set(false);
    }
    let expand_phase = use_presence(expanded(), DEFAULT_EXIT_MS);
    let pad_cls = if compact {
        "px-2.5 py-1.5"
    } else {
        "px-3 py-2"
    };

    let verdict_el = assessment.verdict.map(|v| match v {
        IdVerdict::Identify => rsx! {
            span { class: "inline-flex shrink-0 items-center gap-0.5 text-xs font-medium text-profit",
                Glyph { kind: GlyphKind::ArrowUp, size: 11 }
                span { "{v.label()}" }
            }
        },
        IdVerdict::SellUnid => rsx! {
            span { class: "inline-flex shrink-0 items-center gap-0.5 text-xs font-medium text-sell",
                Glyph { kind: GlyphKind::ArrowDown, size: 11 }
                span { "{v.label()}" }
            }
        },
        IdVerdict::Even => rsx! {
            span { class: "inline-flex shrink-0 items-center text-xs font-medium text-muted",
                "{v.label()}"
            }
        },
    });

    match assessment.mode {
        UnidIdMode::ExactEv {
            pool_label,
            expected_value_base,
            net_profit_base,
            roi,
            beat_unid_chance,
            floor_base,
            jackpot_base,
            priced_outcomes,
            total_outcomes,
            thin,
            outcomes,
        } => {
            let can_expand = outcomes.len() > 1;
            let (ev_val, ev_unit) =
                scale_dual_price(expected_value_base, &base_unit, divine_in_base);
            let net_scaled =
                net_profit_base.map(|n| scale_signed_dual_price(n, &base_unit, divine_in_base));
            let (floor_txt, _) = format_dual_price(floor_base, &base_unit, divine_in_base);
            let (jack_txt, _) = format_dual_price(jackpot_base, &base_unit, divine_in_base);
            let mut tip_parts = vec![format!(
                "ID EV ({pool_label}): {floor_txt}–{jack_txt} ({priced_outcomes}/{total_outcomes} priced)"
            )];
            if let Some(r) = roi {
                tip_parts.push(format!("ROI {:+.0}%", r * 100.0));
            }
            if let Some(beat) = beat_unid_chance {
                tip_parts.push(format!(
                    "{} chance to beat unid price",
                    format_ev_probability(beat)
                ));
            }
            if thin {
                tip_parts.push("Thin listings (<5) or missing outcomes".to_owned());
            }
            let tip = tip_parts.join(" · ");

            let show_all_rows = outcomes.len() <= 7;
            let visible_rows = if show_all_rows {
                outcomes.len()
            } else {
                5.min(outcomes.len())
            };
            let unid_ref = assessment.unid_price_base;

            let btn_cls = if can_expand {
                format!(
                    "flex w-full cursor-pointer items-center justify-between gap-2 text-left transition-colors duration-fast hover:bg-control/50 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus {pad_cls}"
                )
            } else {
                format!("flex w-full items-center justify-between gap-2 text-left {pad_cls}")
            };

            rsx! {
                div {
                    class: "well bg-raised",
                    "data-unid-id-strip": "exact_ev",
                    button {
                        r#type: "button",
                        class: "{btn_cls}",
                        disabled: !can_expand,
                        aria_expanded: if can_expand { Some(expanded().to_string()) } else { None },
                        title: "{tip}",
                        onclick: move |_| {
                            if can_expand {
                                expanded.toggle();
                            }
                        },
                        div { class: "flex min-w-0 items-center gap-1.5",
                            Glyph {
                                kind: GlyphKind::Stochastic,
                                size: if compact { 12 } else { 13 },
                                class: "text-unique-text".to_owned(),
                            }
                            span { class: "shrink-0 text-xs font-medium text-value", "ID EV" }
                            span { class: "nums truncate text-xs text-muted", "{pool_label}" }
                            if thin {
                                span {
                                    class: "inline-flex shrink-0 text-warn",
                                    title: "Thin listings (<5) or missing pool outcomes",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                }
                            }
                        }
                        div { class: "nums flex shrink-0 items-center gap-2",
                            if let Some(v_el) = verdict_el {
                                {v_el}
                            }
                            PriceFigure {
                                value: ev_val,
                                unit: ev_unit,
                                size: FigureSize::Cell,
                            }
                            if let Some((nv, nu)) = net_scaled {
                                SignedFigure {
                                    value: nv,
                                    unit: nu,
                                    size: FigureSize::Cell,
                                }
                            }
                            if let Some(beat) = beat_unid_chance
                                && !compact
                            {
                                span {
                                    class: "text-xs text-muted",
                                    title: "Chance of rolling an outcome worth at least the unid price",
                                    "{format_ev_probability(beat)} beat"
                                }
                            }
                            if can_expand {
                                span {
                                    class: if expanded() {
                                        "shrink-0 text-muted rotate-180 transition-transform motion-reduce:transition-none"
                                    } else {
                                        "shrink-0 text-faint transition-transform motion-reduce:transition-none"
                                    },
                                    Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                }
                            }
                        }
                    }

                    if can_expand && expand_phase.is_mounted() {
                        div {
                            class: "collapse-slot",
                            "data-state": expand_phase.data_state(),
                            aria_hidden: if expand_phase.is_exiting() { Some("true") } else { None },
                            "inert": expand_phase.is_exiting().then_some(""),
                            div { class: "collapse-slot-inner",
                                div { class: "collapse-reveal border-t border-line bg-sunken divide-y divide-line",
                                    for row in outcomes.iter().take(visible_rows) {
                                        {
                                            let beats_unid = match (row.value_base, unid_ref) {
                                                (Some(v), Some(u)) => v >= u,
                                                _ => false,
                                            };
                                            let label_cls = if beats_unid {
                                                "truncate text-xs text-value"
                                            } else {
                                                "truncate text-xs text-muted"
                                            };
                                            let price_el = if let Some(val) = row.value_base {
                                                let (pv, pu) = scale_dual_price(
                                                    val,
                                                    &base_unit,
                                                    divine_in_base,
                                                );
                                                rsx! {
                                                    PriceFigure {
                                                        value: pv,
                                                        unit: pu,
                                                        size: FigureSize::Cell,
                                                        muted: !beats_unid && unid_ref.is_some(),
                                                    }
                                                }
                                            } else {
                                                rsx! { span { class: "nums text-xs text-faint", "—" } }
                                            };
                                            let row_icon_src = row
                                                .icon_file
                                                .as_deref()
                                                .filter(|f| !f.is_empty())
                                                .or_else(|| {
                                                    fallback_icon_file
                                                        .as_deref()
                                                        .filter(|f| !f.is_empty())
                                                })
                                                .and_then(|f| {
                                                    client.as_ref().map(|c| c.icon_url(f))
                                                });
                                            rsx! {
                                                div {
                                                    key: "{row.label}",
                                                    class: if compact {
                                                        "flex items-center justify-between gap-2 px-2.5 py-1.5"
                                                    } else {
                                                        "flex items-center justify-between gap-3 px-3 py-1.5"
                                                    },
                                                    div { class: "flex min-w-0 items-center gap-2",
                                                        ItemArtWell {
                                                            src: row_icon_src,
                                                            size: 28,
                                                            unique: true,
                                                            lazy: false,
                                                        }
                                                        span {
                                                            class: "{label_cls}",
                                                            title: "{row.label}",
                                                            "{row.label}"
                                                        }
                                                        if row.thin {
                                                            span {
                                                                class: "inline-flex shrink-0 text-warn",
                                                                title: "Thin listings (<5)",
                                                                Glyph { kind: GlyphKind::Warn, size: 10 }
                                                            }
                                                        }
                                                    }
                                                    div { class: "nums flex shrink-0 items-baseline gap-2.5",
                                                        span { class: "text-xs text-faint", "{format_ev_probability(row.probability)}" }
                                                        {price_el}
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if !show_all_rows {
                                        div {
                                            class: if compact {
                                                "flex items-center justify-between gap-2 px-2.5 py-1 text-xs text-faint"
                                            } else {
                                                "flex items-center justify-between gap-3 px-3 py-1.5 text-xs text-faint"
                                            },
                                            span { class: "nums", "Floor · {priced_outcomes}/{total_outcomes} priced" }
                                            span { class: "nums text-muted", "{floor_txt}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        UnidIdMode::StandardSpread {
            identified_base,
            identified_listings,
            net_profit_base,
            roi,
            thin,
        } => {
            let (id_val, id_unit) = scale_dual_price(identified_base, &base_unit, divine_in_base);
            let net_scaled =
                net_profit_base.map(|n| scale_signed_dual_price(n, &base_unit, divine_in_base));
            let mut tip_parts = vec![format!(
                "Identified index price for {}",
                assessment.unique_name
            )];
            if let Some(n) = identified_listings {
                tip_parts.push(format!("{n} listings"));
            }
            if let Some(r) = roi {
                tip_parts.push(format!("Spread {:+.0}%", r * 100.0));
            }
            let tip = tip_parts.join(" · ");

            rsx! {
                div {
                    class: "well flex flex-wrap items-center justify-between gap-2 bg-raised {pad_cls}",
                    "data-unid-id-strip": "standard_spread",
                    title: "{tip}",
                    div { class: "flex min-w-0 items-center gap-1.5",
                        Glyph {
                            kind: GlyphKind::Spread,
                            size: if compact { 12 } else { 13 },
                            class: "text-unique-text".to_owned(),
                        }
                        span { class: "text-xs font-medium text-value", "ID'd Index" }
                        if thin {
                            span {
                                class: "inline-flex shrink-0 text-warn",
                                title: "Thin identified listings (<5)",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                            }
                        }
                    }
                    div { class: "nums flex shrink-0 items-center gap-2",
                        if let Some(v_el) = verdict_el {
                            {v_el}
                        }
                        PriceFigure {
                            value: id_val,
                            unit: id_unit,
                            size: FigureSize::Cell,
                        }
                        if let Some((nv, nu)) = net_scaled {
                            SignedFigure {
                                value: nv,
                                unit: nu,
                                size: FigureSize::Cell,
                            }
                        }
                    }
                }
            }
        }
        UnidIdMode::UnmodeledModPool {
            pool_label,
            floor_base,
            floor_listings,
        } => {
            let mut tip_parts = vec![format!(
                "{}: value depends on rolled mod combinations (not modeled by poe.ninja)",
                assessment.unique_name
            )];
            if let Some(n) = floor_listings {
                tip_parts.push(format!("ID floor from {n} listings"));
            }
            let tip = tip_parts.join(" · ");

            rsx! {
                div {
                    class: "well flex flex-wrap items-center justify-between gap-2 bg-raised {pad_cls}",
                    "data-unid-id-strip": "unmodeled_mod_pool",
                    title: "{tip}",
                    div { class: "flex min-w-0 items-center gap-1.5",
                        Glyph {
                            kind: GlyphKind::Stochastic,
                            size: if compact { 12 } else { 13 },
                            class: "text-muted".to_owned(),
                        }
                        span { class: "text-xs font-medium text-body", "ID Floor" }
                        span { class: "nums truncate text-xs text-faint", "{pool_label}" }
                    }
                    div { class: "nums flex shrink-0 items-center gap-2",
                        if let Some(floor) = floor_base {
                            {
                                let (fv, fu) = scale_dual_price(floor, &base_unit, divine_in_base);
                                rsx! {
                                    PriceFigure {
                                        value: fv,
                                        unit: fu,
                                        size: FigureSize::Cell,
                                        muted: true,
                                    }
                                }
                            }
                        } else {
                            span { class: "text-xs text-faint", "—" }
                        }
                    }
                }
            }
        }
    }
}

/// Compact inline PoE 2 Unique Vaal / Omen EV crossover strip shared between
/// the floating Price Check overlay (`>= 1 Div`) and Workbench detail pane
/// (any priced uncorrupted PoE 2 unique), with 1-click jump to the Corruption
/// calculator's Uniques tab prefilled with the item's price and slot pool.
#[component]
pub fn UniqueVaalHookStrip(
    hook: PriceCheckUniqueVaalHook,
    base_unit: String,
    #[props(default = None)] divine_in_base: Option<f64>,
    #[props(default = false)] compact: bool,
    on_open: EventHandler<Poe2CorruptionPrefill>,
) -> Element {
    let prefill = Poe2CorruptionPrefill {
        item_name: hook.item_name.clone(),
        pool: hook.pool,
        base_price: hook.base_price,
        base_unit: Some(base_unit.clone()),
    };
    let pool_lbl = hook.pool.short_label();

    let (title_text, right_el) = if let Some(ref ev) = hook.evaluation {
        let (cross_primary, _) = format_dual_price(ev.omen_crossover, &base_unit, divine_in_base);
        let (be_primary, _) =
            format_dual_price(ev.best().expected_cost_per_hit, &base_unit, divine_in_base);
        let tip = format!(
            "Omen crossover < {cross_primary} · 1-target break-even {be_primary} · Open in Corruption calculator"
        );
        let verdict = if ev.omen_recommended {
            rsx! {
                span { class: "inline-flex items-center gap-1 text-xs font-medium text-profit",
                    Glyph { kind: GlyphKind::Check, size: 11 }
                    "Use Omen"
                }
            }
        } else {
            rsx! {
                span { class: "inline-flex items-center gap-1 text-xs font-medium text-body",
                    Glyph { kind: GlyphKind::Check, size: 11 }
                    "Raw Vaal"
                }
            }
        };
        (
            tip,
            rsx! {
                {verdict}
                span { class: "nums text-xs text-muted", "max {cross_primary}" }
            },
        )
    } else {
        (
            "Open uncorrupted unique in PoE 2 Corruption calculator".to_owned(),
            rsx! {
                span { class: "text-xs text-muted", "Corruption EV" }
            },
        )
    };

    rsx! {
        button {
            r#type: "button",
            class: if compact { "hook-strip py-1.5 px-2.5" } else { "hook-strip" },
            title: "{title_text}",
            onclick: move |_| on_open.call(prefill.clone()),
            div { class: "flex min-w-0 items-center gap-2",
                Glyph {
                    kind: GlyphKind::Corrupt,
                    size: if compact { 13 } else { 14 },
                    class: "text-unique-text".to_owned(),
                }
                span {
                    class: if compact {
                        "truncate text-xs font-medium text-value"
                    } else {
                        "truncate text-sm font-medium text-value"
                    },
                    "Vaal / Omen"
                }
                span { class: "nums text-xs text-muted", "{pool_lbl}" }
            }
            div { class: "flex shrink-0 items-center gap-2",
                {right_el}
                Glyph {
                    kind: GlyphKind::ArrowRight,
                    size: if compact { 12 } else { 13 },
                    class: "text-muted".to_owned(),
                }
            }
        }
    }
}

/// Compact inline PoE 2 Precursor Tablet & Sekhema Relic mod-combo triage strip
/// shared between the floating Price Check overlay and Workbench detail pane.
#[component]
pub fn TabletRelicTriageStrip(
    triage: TabletRelicTriage,
    #[props(default = false)] compact: bool,
) -> Element {
    let (verdict_cls, verdict_glyph) = match triage.verdict {
        TriageVerdict::Sell => ("tag tag-profit", Some(GlyphKind::Check)),
        TriageVerdict::Run => ("tag", None),
        TriageVerdict::Reforge => ("tag tag-warn", Some(GlyphKind::Warn)),
    };
    let pad_cls = if compact {
        "px-2.5 py-1.5"
    } else {
        "px-3 py-2"
    };

    rsx! {
        div {
            class: "flex flex-wrap items-center justify-between gap-2 rounded-sm border border-line-strong bg-raised {pad_cls}",
            role: "region",
            aria_label: "{triage.kind.label()} triage",
            div { class: "flex min-w-0 flex-wrap items-center gap-1.5",
                span { class: "label-sc shrink-0", "{triage.kind.label()}" }
                span { class: "{verdict_cls} shrink-0",
                    if let Some(gk) = verdict_glyph {
                        Glyph { kind: gk, size: 11 }
                    }
                    "{triage.verdict.label()}"
                }
                if let Some(uses) = triage.uses_remaining {
                    span { class: "tag nums shrink-0",
                        if uses == 1 {
                            "1 use"
                        } else {
                            "{uses} uses"
                        }
                    }
                }
            }
            if !triage.highlights.is_empty() {
                div { class: "flex flex-wrap items-center gap-1",
                    for (idx, hit) in triage.highlights.iter().enumerate() {
                        span {
                            key: "{idx}-{hit.label}",
                            class: if hit.tier == TriageModTier::Core {
                                "tag nums text-value"
                            } else {
                                "tag nums text-muted"
                            },
                            "{hit.chip_text()}"
                        }
                    }
                }
            }
        }
    }
}

/// Interaction category emitted by [`ModFilterDeck`] so callers can apply
/// split debounce delays or wait for further edits without firing mid-selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterChangeKind {
    /// Bulk action (`-10%`, `Smart`) - fire immediately (`0ms`).
    Immediate,
    /// Discrete checkbox, filter pill, or select toggle - reactive debounce (`900ms`)
    /// so multi-mod checkbox picks coalesce into a single GGG trade search.
    Toggle,
    /// Typed numeric `min`/`max` bound edit - medium debounce (`750ms`).
    NumericEdit,
    /// Clears active mod checks without auto-firing a search; waits for the
    /// user's next mod pick or an explicit `Search` / `Ctrl+Enter`.
    Manual,
}

impl FilterChangeKind {
    /// Debounce delay in milliseconds, or `None` when the edit should not
    /// auto-trigger a live trade search.
    pub const fn debounce_ms(self) -> Option<u64> {
        match self {
            Self::Immediate => Some(0),
            Self::Toggle => Some(900),
            Self::NumericEdit => Some(750),
            Self::Manual => None,
        }
    }
}

/// Payload emitted by [`ModFilterDeck`] pairing the updated [`ActiveFilters`]
/// with the [`FilterChangeKind`] that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct FilterChange {
    /// Updated interactive filter state.
    pub filters: ActiveFilters,
    /// Interaction category governing search debounce.
    pub kind: FilterChangeKind,
}

impl FilterChange {
    /// Creates an immediate (`0ms`) filter change.
    pub const fn immediate(filters: ActiveFilters) -> Self {
        Self {
            filters,
            kind: FilterChangeKind::Immediate,
        }
    }

    /// Creates a discrete toggle (`900ms`) filter change.
    pub const fn toggle(filters: ActiveFilters) -> Self {
        Self {
            filters,
            kind: FilterChangeKind::Toggle,
        }
    }

    /// Creates a numeric-edit (`750ms`) filter change.
    pub const fn numeric(filters: ActiveFilters) -> Self {
        Self {
            filters,
            kind: FilterChangeKind::NumericEdit,
        }
    }

    /// Creates a manual-only filter change that does not auto-fire a search.
    pub const fn manual(filters: ActiveFilters) -> Self {
        Self {
            filters,
            kind: FilterChangeKind::Manual,
        }
    }
}

/// Returns `true` when any enabled modifier or equipment filter has an inverted numeric range (`min > max`).
pub fn has_invalid_mod_range(filters: &ActiveFilters) -> bool {
    filters.has_invalid_equipment_range()
        || filters
            .mods
            .iter()
            .any(|m| m.enabled && matches!((m.min, m.max), (Some(lo), Some(hi)) if lo > hi))
}
fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

/// Counts enabled non-pseudo modifier rows for the Mods section header.
fn active_regular_mod_count(mods: &[ModFilter]) -> usize {
    mods.iter().filter(|m| !m.is_pseudo && m.enabled).count()
}

/// Disables all modifier and pseudo-modifier filters while leaving item-property filters intact.
pub fn clear_all_mod_filters(filters: &ActiveFilters) -> ActiveFilters {
    let mut next = filters.clone();
    for m in &mut next.mods {
        m.enabled = false;
    }
    next
}

/// Steps a modifier numeric bound by `delta`, initializing from `default_val`
/// when empty and clamping to optional `min_cap`/`max_cap` bounds.
pub fn step_mod_bound(
    current: Option<f64>,
    default_val: Option<f64>,
    delta: f64,
    min_cap: Option<f64>,
    max_cap: Option<f64>,
) -> f64 {
    let base = current.or(default_val).unwrap_or(0.0);
    let mut next = (base + delta).round();
    if let Some(lo) = min_cap {
        next = next.max(lo);
    }
    if let Some(hi) = max_cap {
        next = next.min(hi);
    }
    next
}

/// Returns the Glance headline fallback label when no live or index price is available.
pub fn glance_empty_status(
    searching: bool,
    queued_secs: Option<u64>,
    live_total: Option<u64>,
) -> std::borrow::Cow<'static, str> {
    if let Some(secs) = queued_secs {
        return std::borrow::Cow::Owned(format!("Queued {secs}s…"));
    }
    if searching {
        return std::borrow::Cow::Borrowed("Searching…");
    }
    match live_total {
        Some(0) => std::borrow::Cow::Borrowed("No listings"),
        Some(_) => std::borrow::Cow::Borrowed("No priced listings"),
        None => std::borrow::Cow::Borrowed("Ready to search"),
    }
}

/// Column layout flags derived from a slice of modifier filter rows so
/// checkboxes and tier/kind badges align cleanly across sibling rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModListLayout {
    /// Whether at least one row can be toggled ([`ModFilter::is_searchable`]).
    pub has_toggleable: bool,
    /// Whether at least one row displays a tier or kind badge (`mod_tier_badge`).
    pub has_tier_column: bool,
}

/// Computes shared column alignment flags across a sequence of modifier rows.
pub fn mod_list_layout<'a>(rows: impl IntoIterator<Item = &'a ModFilter>) -> ModListLayout {
    let mut has_toggleable = false;
    let mut has_tier_column = false;
    for m in rows {
        if m.is_searchable() {
            has_toggleable = true;
        }
        if mod_tier_badge(m).is_some() {
            has_tier_column = true;
        }
    }
    ModListLayout {
        has_toggleable,
        has_tier_column,
    }
}

/// Compact-mode threshold above which unchecked modifiers fold behind an
/// in-well toggle button rather than introducing a nested scroll container.
pub const COMPACT_MOD_FOLD_LIMIT: usize = 5;

/// Compact-mode threshold above which unchecked pseudo-mods fold behind an
/// in-well toggle button while keeping all enabled/pinned pseudos visible.
pub const COMPACT_PSEUDO_FOLD_LIMIT: usize = 3;

/// Selects visible modifier row indices for compact mode (`<480px`),
/// keeping **all enabled mods** and any `pinned_visible` (previously interacted)
/// rows visible so unchecking a row never teleports it out from under the cursor.
/// Returns `(visible_indices, hidden_count)` in stable item order.
pub fn select_compact_mod_rows(
    indices: &[usize],
    mods: &[ModFilter],
    pinned_visible: &HashSet<usize>,
    expanded: bool,
) -> (Vec<usize>, usize) {
    select_compact_rows_with_limit(
        indices,
        mods,
        pinned_visible,
        expanded,
        COMPACT_MOD_FOLD_LIMIT,
    )
}

/// Returns the subset of row indices newly revealed when expanding `"Show +N more"`
/// from `visible_before_expand` to `all_indices`, so already-mounted rows stay
/// stationary even if filters are later cleared or unchecked while expanded.
pub fn compute_newly_revealed_rows(
    all_indices: &[usize],
    visible_before_expand: &[usize],
) -> HashSet<usize> {
    let visible_set: HashSet<usize> = visible_before_expand.iter().copied().collect();
    all_indices
        .iter()
        .copied()
        .filter(|idx| !visible_set.contains(idx))
        .collect()
}

fn select_compact_rows_with_limit(
    indices: &[usize],
    mods: &[ModFilter],
    pinned_visible: &HashSet<usize>,
    expanded: bool,
    limit: usize,
) -> (Vec<usize>, usize) {
    if expanded || indices.len() <= limit {
        return (indices.to_vec(), 0);
    }
    let keep_count = indices
        .iter()
        .filter(|&&idx| mods.get(idx).is_some_and(|m| m.enabled) || pinned_visible.contains(&idx))
        .count();
    let mut unchecked_budget = limit.saturating_sub(keep_count);
    let mut visible = Vec::with_capacity(indices.len().min(keep_count + unchecked_budget));
    for &idx in indices {
        if mods.get(idx).is_some_and(|m| m.enabled) || pinned_visible.contains(&idx) {
            visible.push(idx);
        } else if unchecked_budget > 0 {
            visible.push(idx);
            unchecked_budget -= 1;
        }
    }
    let hidden = indices.len().saturating_sub(visible.len());
    (visible, hidden)
}

/// Resolves the promoted quick-filter controls `(canonical_base, show_rarity, item_ilvl)`
/// for [`ModFilterDeck`], hiding no-op base/rarity/iLvl toggles on gems and commodities.
fn quick_filter_controls(
    item: &ParsedItem,
    filters: &ActiveFilters,
) -> (Option<String>, bool, Option<u16>) {
    let is_gem = item.rarity == ItemRarity::Gem;
    let is_commodity = item.is_commodity();
    let canonical_base = (!is_gem && !is_commodity)
        .then(|| canonical_trade_base_type(item, filters))
        .flatten()
        .map(str::to_owned);
    let show_rarity = !is_commodity
        && matches!(
            item.rarity,
            ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Rare
        );
    let item_ilvl = (!is_gem && !is_commodity)
        .then_some(item.item_level)
        .flatten();
    (canonical_base, show_rarity, item_ilvl)
}

/// Interactive collapsible property filters, editable Q20 equipment-total and
/// pseudo-mod rows, and flat full-row clickable modifier filter deck.
#[allow(clippy::too_many_lines)]
#[component]
pub fn ModFilterDeck(
    game: Game,
    item: ParsedItem,
    filters: ActiveFilters,
    onchange: EventHandler<FilterChange>,
    #[props(default = DEFAULT_ROLL_TOLERANCE_PCT)] roll_tolerance_pct: u8,
    #[props(default = false)] compact: bool,
    #[props(default = true)] catalog_loaded: bool,
    #[props(default = false)] catalog_retrying: bool,
    #[props(default = None)] danger_mods: Option<DangerModConfig>,
    #[props(default = None)] on_submit_search: Option<EventHandler<()>>,
    #[props(default = None)] on_reset_smart: Option<EventHandler<()>>,
    #[props(default = None)] on_retry_catalog: Option<EventHandler<()>>,
) -> Element {
    let mut filters_open = use_signal(|| false);
    let filters_phase = use_presence(filters_open(), DEFAULT_EXIT_MS);
    let mut mods_expanded = use_signal(|| false);
    let mut pseudos_expanded = use_signal(|| false);
    let mut revealed_mod_rows = use_signal(HashSet::<usize>::new);
    let mut revealed_pseudo_rows = use_signal(HashSet::<usize>::new);
    let mut pinned_visible_mods = use_signal(HashSet::<usize>::new);
    let mut pinned_visible_pseudos = use_signal(HashSet::<usize>::new);
    let mut eq_expanded_max = use_signal(HashSet::<EquipmentStatKind>::new);
    let mut active_eq = use_signal(|| {
        EquipmentStatKind::ALL
            .into_iter()
            .filter(|&k| {
                let (lo, hi) = filters.equipment_bounds(k);
                lo.is_some() || hi.is_some()
            })
            .collect::<HashSet<_>>()
    });
    let mut resync_eq_on_next_filters = use_signal(|| false);
    let mut last_item_fp = use_signal(|| item.fingerprint.clone());
    if *last_item_fp.peek() != item.fingerprint {
        last_item_fp.set(item.fingerprint.clone());
        mods_expanded.set(false);
        pseudos_expanded.set(false);
        revealed_mod_rows.write().clear();
        revealed_pseudo_rows.write().clear();
        pinned_visible_mods.write().clear();
        pinned_visible_pseudos.write().clear();
        eq_expanded_max.write().clear();
        active_eq.set(
            EquipmentStatKind::ALL
                .into_iter()
                .filter(|&k| {
                    let (lo, hi) = filters.equipment_bounds(k);
                    lo.is_some() || hi.is_some()
                })
                .collect(),
        );
        resync_eq_on_next_filters.set(false);
    }
    let expanded_max = use_signal(HashSet::<usize>::new);
    let range_err_id = use_hook(|| format!("mod-range-err-{}", next_mod_deck_id()));
    // Keep one synced copy of `filters` so event closures read it lazily on
    // interaction instead of deep-cloning `ActiveFilters` dozens of times per render.
    let mut filters_sig = use_signal(|| filters.clone());
    if *resync_eq_on_next_filters.peek() {
        resync_eq_on_next_filters.set(false);
        filters_sig.set(filters.clone());
        eq_expanded_max.write().clear();
        active_eq.set(
            EquipmentStatKind::ALL
                .into_iter()
                .filter(|&k| {
                    let (lo, hi) = filters.equipment_bounds(k);
                    lo.is_some() || hi.is_some()
                })
                .collect(),
        );
    } else if *filters_sig.peek() != filters {
        filters_sig.set(filters.clone());
        let mut active_set = active_eq.write();
        for kind in EquipmentStatKind::ALL {
            let (lo, hi) = filters.equipment_bounds(kind);
            if lo.is_some() || hi.is_some() {
                active_set.insert(kind);
            }
        }
    }

    let (canonical_base, show_rarity_filter, item_ilvl) = quick_filter_controls(&item, &filters);
    let has_quick_pills = canonical_base.is_some() || show_rarity_filter || item_ilvl.is_some();
    let item_links = item
        .sockets
        .as_ref()
        .map(|s| s.max_links)
        .filter(|l| *l >= 5);
    let item_rune_sockets = (game == Game::Poe2)
        .then(|| {
            filters.min_sockets.or_else(|| {
                item.sockets
                    .as_ref()
                    .map(|s| s.rune_sockets)
                    .filter(|&n| n > 0)
            })
        })
        .flatten();
    let item_gear_qual = (game == Game::Poe2 && item.gem.is_none() && !item.is_commodity())
        .then(|| {
            filters
                .min_quality
                .or_else(|| item.quality.filter(|&q| q > 20))
        })
        .flatten();
    let item_gem_lvl = item.gem.as_ref().map(|g| g.level);
    let item_gem_qual = item.gem.as_ref().map(|g| g.quality).filter(|&q| q > 0);
    let item_gem_sockets = (game == Game::Poe2 && item.rarity == ItemRarity::Gem)
        .then(|| {
            filters
                .min_gem_sockets
                .or_else(|| item.sockets.as_ref().map(|s| s.count).filter(|&c| c >= 3))
        })
        .flatten();
    let eq_specs = equipment_filter_specs(&item, game, roll_tolerance_pct);
    let has_fractured = item.has_flag(ItemFlag::Fractured) || filters.fractured.is_some();
    let has_synthesised = game == Game::Poe1
        && (item.has_flag(ItemFlag::Synthesised) || filters.synthesised.is_some());

    let filter_summary = summarize_property_filters(&filters);
    let filter_select_cls = if compact {
        "field field-select h-6 py-0 pl-2 pr-6 text-xs"
    } else {
        "field field-select h-[26px] py-0 pl-2 pr-6 text-xs"
    };

    let pseudo_indices: Vec<usize> = filters
        .mods
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.is_pseudo.then_some(i))
        .collect();
    let regular_indices: Vec<usize> = filters
        .mods
        .iter()
        .enumerate()
        .filter_map(|(i, m)| (!m.is_pseudo).then_some(i))
        .collect();
    let regular_active_mod_count = active_regular_mod_count(&filters.mods);
    let has_active_mod_or_pseudo = filters.mods.iter().any(|m| m.enabled);
    let has_mappable_mods =
        filters.mods.iter().any(ModFilter::is_searchable) || !eq_specs.is_empty();
    let can_loosen = has_loosable_bounds(&filters);
    let has_totals_well = !eq_specs.is_empty() || !pseudo_indices.is_empty();
    let pad_l = if compact { "pl-2" } else { "pl-3" };
    let pad_r = if compact { "pr-2" } else { "pr-3" };

    let check_map_danger = is_map_or_waystone(&item) && danger_mods.is_some();
    let render_mod_list = |row_indices: &[usize],
                           revealed_indices: &HashSet<usize>,
                           cur_filters: &ActiveFilters,
                           exp_max: Signal<HashSet<usize>>,
                           hidden_count: usize,
                           show_collapse: bool| {
        let mut exp_max = exp_max;
        let ModListLayout {
            has_toggleable: has_toggleable_row,
            has_tier_column,
        } = mod_list_layout(row_indices.iter().map(|&idx| &cur_filters.mods[idx]));
        let danger_hits: Vec<Option<String>> =
            if check_map_danger && let Some(cfg) = danger_mods.as_ref() {
                row_indices
                    .iter()
                    .map(|&idx| {
                        let m = &cur_filters.mods[idx];
                        (!m.is_pseudo)
                            .then(|| match_danger_mod_text(&m.label, cfg))
                            .flatten()
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let has_danger_column = danger_hits.iter().any(Option::is_some);
        rsx! {
            div { class: "well mod-deck-well",
                for (row_pos, &idx) in row_indices.iter().enumerate() {
                    {
                        let m = &cur_filters.mods[idx];
                        let next_explicit = row_pos + 1 < row_indices.len()
                            && !is_implicit_section_mod(cur_filters.mods[row_indices[row_pos + 1]].kind);
                        let is_revealed = revealed_indices.contains(&idx);
                        let reveal_cls = if is_revealed { " mod-row-reveal" } else { "" };
                        let section_sep_cls = if is_implicit_section_mod(m.kind) && next_explicit {
                            format!("mod-row mod-row-section-end{reveal_cls}")
                        } else {
                            format!("mod-row{reveal_cls}")
                        };
                        let danger_label = danger_hits.get(row_pos).and_then(Option::as_deref);
                        let can_toggle = m.is_searchable();
                        let tier_txt = mod_tier_badge(m);
                        let is_top_tier = matches!(m.tier_badge.as_str(), "T1" | "P1" | "S1")
                            || matches!(m.kind, ModKind::Fractured);
                        let is_danger = danger_label.is_some();
                        let (tier_sem_cls, text_cls) =
                            mod_semantic_classes(m.kind, m.enabled, can_toggle, is_danger);
                        let range_invalid = matches!((m.min, m.max), (Some(lo), Some(hi)) if lo > hi);
                        let show_max = m.max.is_some() || exp_max().contains(&idx);
                        let mut row_tip = build_mod_row_tooltip(m, can_toggle);
                        if let Some(dlbl) = danger_label {
                            let _ = write!(row_tip, " — Danger: {dlbl}");
                        }
                        let roll_tip_opt = build_roll_tooltip(m);
                        let min_aria = format!("Minimum {}", m.label);
                        let max_aria = format!("Maximum {}", m.label);
                        let reveal_max_aria = format!("Set maximum for {}", m.label);

                        rsx! {
                            div {
                                key: "mod-{idx}",
                                class: "{section_sep_cls}",
                                "data-active": m.enabled.to_string(),
                                "data-danger": is_danger.to_string(),
                                title: "{row_tip}",
                                button {
                                    r#type: "button",
                                    role: "checkbox",
                                    aria_checked: m.enabled.to_string(),
                                    aria_label: "{m.label}",
                                    disabled: !can_toggle,
                                    class: if can_toggle {
                                        "flex min-w-0 flex-1 self-stretch cursor-pointer items-start gap-2 py-2 {pad_l} pr-2 text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
                                    } else {
                                        "flex min-w-0 flex-1 self-stretch cursor-default items-start gap-2 py-2 {pad_l} pr-2 text-left"
                                    },
                                    onclick: move |_| {
                                        pinned_visible_mods.write().insert(idx);
                                        let mut next = filters_sig.peek().clone();
                                        if let Some(slot) = next.mods.get_mut(idx) {
                                            slot.enabled = !slot.enabled;
                                        }
                                        onchange.call(FilterChange::toggle(next));
                                    },
                                    if has_toggleable_row {
                                        if can_toggle {
                                            span {
                                                class: "mod-check",
                                                "data-checked": m.enabled.to_string(),
                                                Glyph {
                                                    kind: GlyphKind::Check,
                                                    size: if compact { 10 } else { 11 },
                                                    class: "check-glyph".to_owned(),
                                                }
                                            }
                                        } else {
                                            span {
                                                class: "inline-flex h-4 w-4 shrink-0 items-center justify-center text-xs leading-4 text-faint",
                                                "aria-hidden": "true",
                                                "—"
                                            }
                                        }
                                    }
                                    if has_tier_column {
                                        if let Some(badge) = tier_txt {
                                            span {
                                                class: "mod-tier {tier_sem_cls}",
                                                "data-top": (is_top_tier && tier_sem_cls.is_empty()).to_string(),
                                                "{badge}"
                                            }
                                        } else {
                                            span {
                                                class: "mod-tier",
                                                "aria-hidden": "true",
                                                if !can_toggle && !has_toggleable_row { "—" }
                                            }
                                        }
                                    }
                                    if has_danger_column {
                                        if is_danger {
                                            Glyph {
                                                kind: GlyphKind::Warn,
                                                size: if compact { 11 } else { 12 },
                                                class: "mt-0.5 shrink-0 text-corrupted-text".to_owned(),
                                            }
                                        } else {
                                            span {
                                                class: if compact {
                                                    "inline-block h-[11px] w-[11px] shrink-0"
                                                } else {
                                                    "inline-block h-3 w-3 shrink-0"
                                                },
                                                "aria-hidden": "true",
                                            }
                                        }
                                    }
                                    span {
                                        class: if m.enabled {
                                            "nums min-w-0 flex-1 break-words text-xs leading-4 {text_cls}"
                                        } else {
                                            "nums min-w-0 flex-1 line-clamp-2 break-words text-xs leading-4 {text_cls}"
                                        },
                                        "{m.label}"
                                    }
                                }

                                if m.enabled && m.option_id.is_none() {
                                    div { class: "mod-row-wells comp-swap-fade flex shrink-0 items-center gap-1 {pad_r}",
                                        ModNumericWell {
                                            value: m.min,
                                            default_value: m.rolled_value,
                                            max_cap: m.max,
                                            placeholder: "min".to_owned(),
                                            aria_label: min_aria,
                                            aria_describedby: range_invalid.then(|| range_err_id.clone()),
                                            roll_tooltip: roll_tip_opt.clone(),
                                            invalid: range_invalid,
                                            on_enter: on_submit_search,
                                            onchange: move |val| {
                                                let mut next = filters_sig.peek().clone();
                                                if let Some(slot) = next.mods.get_mut(idx) {
                                                    slot.min = val;
                                                }
                                                onchange.call(FilterChange::numeric(next));
                                            },
                                        }
                                        if show_max {
                                            span { class: "comp-swap-fade inline-flex items-center gap-1",
                                                span {
                                                    class: "select-none text-xs text-muted",
                                                    "aria-hidden": "true",
                                                    "–"
                                                }
                                                ModNumericWell {
                                                    value: m.max,
                                                    default_value: m.rolled_value,
                                                    min_cap: m.min,
                                                    placeholder: "max".to_owned(),
                                                    aria_label: max_aria,
                                                    aria_describedby: range_invalid.then(|| range_err_id.clone()),
                                                    roll_tooltip: roll_tip_opt,
                                                    invalid: range_invalid,
                                                    on_enter: on_submit_search,
                                                    onchange: move |val| {
                                                        let mut next = filters_sig.peek().clone();
                                                        if let Some(slot) = next.mods.get_mut(idx) {
                                                            slot.max = val;
                                                        }
                                                        onchange.call(FilterChange::numeric(next));
                                                    },
                                                }
                                            }
                                        } else {
                                            button {
                                                r#type: "button",
                                                class: "mod-max-btn nums",
                                                title: "Add maximum bound",
                                                aria_label: "{reveal_max_aria}",
                                                onclick: move |_| {
                                                    exp_max.write().insert(idx);
                                                },
                                                "+"
                                            }
                                        }
                                        if range_invalid {
                                            span {
                                                class: "text-danger-text",
                                                title: "Minimum value cannot exceed maximum value.",
                                                Glyph { kind: GlyphKind::Warn, size: 12 }
                                            }
                                        }
                                    }
                                } else if let Some(pct_f) = m.roll_percentile {
                                    {
                                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                                        let clamped = (pct_f.clamp(0.0, 1.0) * 100.0).round() as u8;
                                        let roll_cls = if clamped >= 85 {
                                            "text-value font-medium"
                                        } else {
                                            "text-muted"
                                        };
                                        rsx! {
                                            span {
                                                class: "nums shrink-0 py-2 {pad_r} text-right text-xs leading-4 {roll_cls}",
                                                title: roll_tip_opt,
                                                "{clamped}%"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if hidden_count > 0 {
                    {
                        let visible_now = row_indices.to_vec();
                        let all_reg = regular_indices.clone();
                        rsx! {
                            button {
                                r#type: "button",
                                class: "nums flex h-7 w-full cursor-pointer items-center justify-center border-t border-line bg-raised/60 text-xs font-medium text-muted transition-colors duration-fast hover:bg-control hover:text-value active:bg-sunken active:shadow-none",
                                onclick: move |_| {
                                    revealed_mod_rows.set(compute_newly_revealed_rows(
                                        &all_reg,
                                        &visible_now,
                                    ));
                                    mods_expanded.set(true);
                                },
                                if hidden_count == 1 {
                                    "Show +1 more mod"
                                } else {
                                    "Show +{hidden_count} more mods"
                                }
                            }
                        }
                    }
                } else if show_collapse {
                    button {
                        r#type: "button",
                        class: "nums flex h-7 w-full cursor-pointer items-center justify-center border-t border-line bg-raised/60 text-xs font-medium text-muted transition-colors duration-fast hover:bg-control hover:text-value active:bg-sunken active:shadow-none",
                        onclick: move |_| {
                            pinned_visible_mods.write().clear();
                            revealed_mod_rows.write().clear();
                            mods_expanded.set(false);
                        },
                        "Show fewer mods"
                    }
                }
            }
        }
    };

    rsx! {
        div { class: if compact { "mod-deck-compact space-y-2.5" } else { "space-y-3" },
            // Promoted 1-click base type, rarity, and item level controls
            if has_quick_pills {
                div {
                    class: "flex flex-wrap items-center gap-1.5",
                    role: "group",
                    aria_label: "Base type, rarity, and item level filters",
                    if let Some(ref base_name) = canonical_base {
                        {
                            let active = filters.match_base_type;
                            let base_tip = if active {
                                format!("Matching exact base type: {base_name}")
                            } else {
                                format!("Match exact base type: {base_name}")
                            };
                            let max_w_cls = if compact { "max-w-[180px]" } else { "max-w-[230px]" };
                            let prefix_cls = if active {
                                "shrink-0 text-body"
                            } else {
                                "shrink-0 text-muted"
                            };
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "pill-toggle {max_w_cls}",
                                    title: "{base_tip}",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = filters_sig.peek().clone();
                                        next.match_base_type = !next.match_base_type;
                                        onchange.call(FilterChange::toggle(next));
                                    },
                                    span { class: "{prefix_cls}", "Base" }
                                    span { class: "truncate", "{base_name}" }
                                }
                            }
                        }
                    }
                    if show_rarity_filter {
                        {
                            let active_rarity =
                                filters.rarity.unwrap_or(TradeRarityFilter::NonUnique);
                            let rarity_val = active_rarity.api_option();
                            let rarity_cls = trade_rarity_text_class(active_rarity);
                            rsx! {
                                div { class: "relative inline-flex items-center",
                                    select {
                                        class: "{filter_select_cls} {rarity_cls}",
                                        aria_label: "Item rarity filter",
                                        title: "Filter Trade listings by item rarity",
                                        value: "{rarity_val}",
                                        onchange: move |ev| {
                                            let mut next = filters_sig.peek().clone();
                                            next.rarity = TradeRarityFilter::from_api_option(&ev.value());
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        for opt in TradeRarityFilter::ALL {
                                            option {
                                                key: "{opt.api_option()}",
                                                value: "{opt.api_option()}",
                                                selected: active_rarity == opt,
                                                "{opt.label()}"
                                            }
                                        }
                                    }
                                    span { class: "pointer-events-none absolute right-1.5 text-faint",
                                        Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(ilvl) = item_ilvl {
                        {
                            let active = filters.min_ilvl.is_some() || filters.max_ilvl.is_some();
                            let ilvl_lbl = match (filters.min_ilvl, filters.max_ilvl) {
                                (Some(lo), Some(hi)) if lo == hi => format!("iLvl {lo}"),
                                (Some(lo), Some(hi)) => format!("iLvl {lo}–{hi}"),
                                (Some(lo), None) => format!("iLvl ≥ {lo}"),
                                (None, Some(hi)) => format!("iLvl ≤ {hi}"),
                                (None, None) => format!("iLvl ≥ {ilvl}"),
                            };
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "pill-toggle nums",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = filters_sig.peek().clone();
                                        if next.min_ilvl.is_some() || next.max_ilvl.is_some() {
                                            next.min_ilvl = None;
                                            next.max_ilvl = None;
                                        } else if let Some(ref uname) = next.selected_unique_name {
                                            let (lo, hi) = avarum_core::unid_unique::ilvl_bounds_for_unid_unique(
                                                game,
                                                uname,
                                                Some(ilvl),
                                            );
                                            if lo.is_some() || hi.is_some() {
                                                next.min_ilvl = lo;
                                                next.max_ilvl = hi;
                                            } else {
                                                next.min_ilvl = Some(ilvl);
                                            }
                                        } else {
                                            next.min_ilvl = Some(ilvl);
                                        }
                                        onchange.call(FilterChange::toggle(next));
                                    },
                                    "{ilvl_lbl}"
                                }
                            }
                        }
                    }
                }
            }

            // Collapsible item-property filters bar (.filters pattern)
            div {
                button {
                    r#type: "button",
                    class: "filters-bar-btn",
                    aria_expanded: filters_open().to_string(),
                    onclick: move |_| filters_open.toggle(),
                    div { class: "flex min-w-0 items-center gap-2",
                        Glyph {
                            kind: GlyphKind::Sliders,
                            size: if compact { 12 } else { 14 },
                            class: "text-label".to_owned(),
                        }
                        span {
                            class: "label-sc",
                            "Filters"
                        }
                        if !filter_summary.is_empty() {
                            span {
                                class: if compact {
                                    "nums truncate text-xs text-muted"
                                } else {
                                    "nums truncate text-sm text-muted"
                                },
                                "{filter_summary}"
                            }
                        }
                    }
                    span {
                        class: if filters_open() {
                            "shrink-0 text-muted rotate-180 transition-transform motion-reduce:transition-none"
                        } else {
                            "shrink-0 text-faint transition-transform motion-reduce:transition-none"
                        },
                        Glyph {
                            kind: GlyphKind::ChevronDown,
                            size: if compact { 12 } else { 14 },
                        }
                    }
                }

                if filters_phase.is_mounted() {
                    div {
                        class: "collapse-slot",
                        "data-state": filters_phase.data_state(),
                        aria_hidden: if filters_phase.is_exiting() { Some("true") } else { None },
                        "inert": filters_phase.is_exiting().then_some(""),
                        div { class: "collapse-slot-inner",
                            div { class: "collapse-reveal flex flex-wrap items-center gap-1.5 pt-2.5",
                        if let Some(links) = item_links {
                            {
                                let active = filters.min_links.is_some();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.min_links = if next.min_links.is_some() { None } else { Some(links) };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "{links}L"
                                    }
                                }
                            }
                        }
                        if let Some(sockets) = item_rune_sockets {
                            {
                                let active = filters.min_sockets.is_some();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.min_sockets = if next.min_sockets.is_some() {
                                                None
                                            } else {
                                                Some(sockets)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "{sockets}S"
                                    }
                                }
                            }
                        }
                        if let Some(qual) = item_gear_qual {
                            {
                                let active = filters.min_quality.is_some();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.min_quality = if next.min_quality.is_some() {
                                                None
                                            } else {
                                                Some(qual)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "Q ≥ {qual}%"
                                    }
                                }
                            }
                        }
                        if let Some(glvl) = item_gem_lvl {
                            {
                                let active = filters.min_gem_level.is_some();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.min_gem_level = if next.min_gem_level.is_some() {
                                                None
                                            } else {
                                                Some(glvl)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "Lvl ≥ {glvl}"
                                    }
                                }
                            }
                        }
                        if let Some(gqual) = item_gem_qual {
                            {
                                let active = filters.min_gem_quality.is_some();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.min_gem_quality = if next.min_gem_quality.is_some() {
                                                None
                                            } else {
                                                Some(gqual)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "Q ≥ {gqual}%"
                                    }
                                }
                            }
                        }
                        if let Some(gsock) = item_gem_sockets {
                            {
                                let active = filters.min_gem_sockets.is_some();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle nums",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.min_gem_sockets = if next.min_gem_sockets.is_some() {
                                                None
                                            } else {
                                                Some(gsock)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "{gsock}S"
                                    }
                                }
                            }
                        }
                        if has_fractured {
                            {
                                let active = filters.fractured == Some(true);
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.fractured = if next.fractured == Some(true) {
                                                None
                                            } else {
                                                Some(true)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "Fractured"
                                    }
                                }
                            }
                        }
                        if has_synthesised {
                            {
                                let active = filters.synthesised == Some(true);
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = filters_sig.peek().clone();
                                            next.synthesised = if next.synthesised == Some(true) {
                                                None
                                            } else {
                                                Some(true)
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        "Synthesised"
                                    }
                                }
                            }
                        }
                        if item.has_flag(ItemFlag::Unidentified) || filters.identified.is_some() {
                            {
                                let id_val = match filters.identified {
                                    Some(false) => "false",
                                    Some(true) => "true",
                                    None => "any",
                                };
                                rsx! {
                                    div { class: "relative inline-flex items-center",
                                        select {
                                            class: "{filter_select_cls}",
                                            aria_label: "Identification filter",
                                            value: "{id_val}",
                                            onchange: move |ev| {
                                                let mut next = filters_sig.peek().clone();
                                                next.identified = match ev.value().as_str() {
                                                    "false" => Some(false),
                                                    "true" => Some(true),
                                                    _ => None,
                                                };
                                                onchange.call(FilterChange::toggle(next));
                                            },
                                            option { value: "false", selected: id_val == "false", "Unidentified" }
                                            option { value: "true", selected: id_val == "true", "Identified" }
                                            option { value: "any", selected: id_val == "any", "ID: Any" }
                                        }
                                        span { class: "pointer-events-none absolute right-1.5 text-faint",
                                            Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                        }
                                    }
                                }
                            }
                        }
                        {
                            let corr_val = match filters.corrupted {
                                None => "any",
                                Some(false) => "false",
                                Some(true) => "true",
                            };
                            rsx! {
                                div { class: "relative inline-flex items-center",
                                    select {
                                        class: "{filter_select_cls}",
                                        aria_label: "Corruption filter",
                                        value: "{corr_val}",
                                        onchange: move |ev| {
                                            let mut next = filters_sig.peek().clone();
                                            next.corrupted = match ev.value().as_str() {
                                                "false" => Some(false),
                                                "true" => Some(true),
                                                _ => None,
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        option { value: "any", selected: corr_val == "any", "Corr: Any" }
                                        option { value: "false", selected: corr_val == "false", "Uncorrupted" }
                                        option { value: "true", selected: corr_val == "true", "Corrupted" }
                                    }
                                    span { class: "pointer-events-none absolute right-1.5 text-faint",
                                        Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                    }
                                }
                            }
                        }
                        {
                            let status_val = filters.status.api_option();
                            rsx! {
                                div { class: "relative inline-flex items-center",
                                    select {
                                        class: "{filter_select_cls}",
                                        aria_label: "Seller availability filter",
                                        value: "{status_val}",
                                        onchange: move |ev| {
                                            let mut next = filters_sig.peek().clone();
                                            next.status = match ev.value().as_str() {
                                                "available" => TradeStatus::Available,
                                                "online" => TradeStatus::Online,
                                                "any" => TradeStatus::Any,
                                                _ => TradeStatus::InstantBuyout,
                                            };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        option { value: "securable", selected: status_val == "securable", "{TradeStatus::InstantBuyout.label()}" }
                                        option { value: "available", selected: status_val == "available", "{TradeStatus::Available.label()}" }
                                        option { value: "online", selected: status_val == "online", "{TradeStatus::Online.label()}" }
                                        option { value: "any", selected: status_val == "any", "{TradeStatus::Any.label()}" }
                                    }
                                    span { class: "pointer-events-none absolute right-1.5 text-faint",
                                        Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                    }
                                }
                            }
                        }
                        {
                            let cur_val = filters.price_currency.as_deref().unwrap_or("");
                            let options = price_currency_options(game);
                            let has_cur_opt = options.iter().any(|&(opt_val, _)| opt_val == cur_val);
                            rsx! {
                                div { class: "relative inline-flex items-center",
                                    select {
                                        class: "{filter_select_cls}",
                                        aria_label: "Listing currency filter",
                                        value: "{cur_val}",
                                        onchange: move |ev| {
                                            let mut next = filters_sig.peek().clone();
                                            let v = ev.value();
                                            next.price_currency = if v.is_empty() { None } else { Some(v) };
                                            onchange.call(FilterChange::toggle(next));
                                        },
                                        for &(opt_val, opt_lbl) in options {
                                            option {
                                                key: "{opt_val}",
                                                value: "{opt_val}",
                                                selected: cur_val == opt_val,
                                                "{opt_lbl}"
                                            }
                                        }
                                        if !cur_val.is_empty() && !has_cur_opt {
                                            option {
                                                key: "{cur_val}",
                                                value: "{cur_val}",
                                                selected: true,
                                                "{cur_val}"
                                            }
                                        }
                                    }
                                    span { class: "pointer-events-none absolute right-1.5 text-faint",
                                        Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                    }
                                }
                            }
                        }
                            }
                        }
                    }
                }
            }

            // Promoted editable equipment totals (Q20-normalized ES/AR/EV/WD/BK/SP/DPS)
            // and editable pseudo-mod rows in one flat well.
            if has_totals_well {
                {
                    let pinned_ps = pinned_visible_pseudos();
                    let (visible_pseudos, hidden_pseudos) = if compact {
                        select_compact_rows_with_limit(
                            &pseudo_indices,
                            &filters.mods,
                            &pinned_ps,
                            pseudos_expanded(),
                            COMPACT_PSEUDO_FOLD_LIMIT,
                        )
                    } else {
                        (pseudo_indices.clone(), 0)
                    };
                    let revealed_pseudos = if compact && pseudos_expanded() {
                        revealed_pseudo_rows()
                    } else {
                        HashSet::new()
                    };
                    let empty_ps_pins = HashSet::new();
                    let show_pseudo_collapse = compact
                        && pseudos_expanded()
                        && pseudo_indices.len() > COMPACT_PSEUDO_FOLD_LIMIT
                        && select_compact_rows_with_limit(
                            &pseudo_indices,
                            &filters.mods,
                            &empty_ps_pins,
                            false,
                            COMPACT_PSEUDO_FOLD_LIMIT,
                        )
                        .1 > 0;
                    let eq_count = eq_specs.len();
                    let has_visible_pseudos = !visible_pseudos.is_empty();
                    let mut exp_max_ps = expanded_max;
                    rsx! {
                        div { class: "well mod-deck-well",
                            for (eq_pos, spec) in eq_specs.iter().enumerate() {
                                {
                                    let kind = spec.kind;
                                    let (cur_min, cur_max) = filters.equipment_bounds(kind);
                                    let active = cur_min.is_some()
                                        || cur_max.is_some()
                                        || active_eq().contains(&kind);
                                    let range_invalid = matches!((cur_min, cur_max), (Some(lo), Some(hi)) if lo > hi);
                                    let show_max = cur_max.is_some() || eq_expanded_max().contains(&kind);
                                    let default_min = spec.default_min;
                                    let eff_fmt = format_clean_amount(spec.effective_value);
                                    let raw_fmt = format_clean_amount(spec.raw_value);
                                    let unit = kind.unit();
                                    let row_label = format!("{} ({eff_fmt}{unit})", kind.label());
                                    let row_tip = if spec.q20_normalized {
                                        format!(
                                            "{}: {raw_fmt}{unit} current → {eff_fmt}{unit} at 20% quality",
                                            kind.label()
                                        )
                                    } else {
                                        row_label.clone()
                                    };
                                    let min_aria = format!("Minimum {}", kind.label());
                                    let max_aria = format!("Maximum {}", kind.label());
                                    let reveal_max_aria = format!("Set maximum for {}", kind.label());
                                    let row_cls = if eq_pos + 1 == eq_count && has_visible_pseudos {
                                        "mod-row mod-row-section-end"
                                    } else {
                                        "mod-row"
                                    };
                                    rsx! {
                                        div {
                                            key: "eq-{kind.badge()}",
                                            class: "{row_cls}",
                                            "data-active": active.to_string(),
                                            title: "{row_tip}",
                                            button {
                                                r#type: "button",
                                                role: "checkbox",
                                                aria_checked: active.to_string(),
                                                aria_label: "{row_label}",
                                                class: "flex min-w-0 flex-1 self-stretch cursor-pointer items-start gap-2 py-2 {pad_l} pr-2 text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                                                onclick: move |_| {
                                                    let mut next = filters_sig.peek().clone();
                                                    let (lo, hi) = next.equipment_bounds(kind);
                                                    let was_active = lo.is_some()
                                                        || hi.is_some()
                                                        || active_eq.peek().contains(&kind);
                                                    if was_active {
                                                        active_eq.write().remove(&kind);
                                                        eq_expanded_max.write().remove(&kind);
                                                        if lo.is_some() || hi.is_some() {
                                                            next.set_equipment_bounds(kind, None, None);
                                                            onchange.call(FilterChange::toggle(next));
                                                        }
                                                    } else {
                                                        active_eq.write().insert(kind);
                                                        next.set_equipment_bounds(kind, Some(default_min), None);
                                                        onchange.call(FilterChange::toggle(next));
                                                    }
                                                },
                                                span {
                                                    class: "mod-check",
                                                    "data-checked": active.to_string(),
                                                    Glyph {
                                                        kind: GlyphKind::Check,
                                                        size: if compact { 10 } else { 11 },
                                                        class: "check-glyph".to_owned(),
                                                    }
                                                }
                                                span {
                                                    class: "mod-tier",
                                                    "data-top": active.to_string(),
                                                    "{kind.badge()}"
                                                }
                                                span {
                                                    class: if active {
                                                        "nums min-w-0 flex-1 break-words text-xs leading-4 text-value"
                                                    } else {
                                                        "nums min-w-0 flex-1 truncate text-xs leading-4 text-body"
                                                    },
                                                    "{row_label}"
                                                    if spec.q20_normalized {
                                                        span {
                                                            class: "ml-1.5 text-xs font-medium text-faint",
                                                            "Q20"
                                                        }
                                                    }
                                                }
                                            }
                                            if active {
                                                div { class: "mod-row-wells comp-swap-fade flex shrink-0 items-center gap-1 {pad_r}",
                                                    ModNumericWell {
                                                        value: cur_min,
                                                        default_value: Some(spec.effective_value),
                                                        min_cap: Some(0.0),
                                                        max_cap: cur_max,
                                                        placeholder: "min".to_owned(),
                                                        aria_label: min_aria,
                                                        aria_describedby: range_invalid.then(|| range_err_id.clone()),
                                                        invalid: range_invalid,
                                                        on_enter: on_submit_search,
                                                        onchange: move |val| {
                                                            let mut next = filters_sig.peek().clone();
                                                            let (_, hi) = next.equipment_bounds(kind);
                                                            next.set_equipment_bounds(kind, val, hi);
                                                            onchange.call(FilterChange::numeric(next));
                                                        },
                                                    }
                                                    if show_max {
                                                        span { class: "comp-swap-fade inline-flex items-center gap-1",
                                                            span {
                                                                class: "select-none text-xs text-muted",
                                                                "aria-hidden": "true",
                                                                "–"
                                                            }
                                                            ModNumericWell {
                                                                value: cur_max,
                                                                default_value: Some(spec.effective_value),
                                                                min_cap: cur_min.or(Some(0.0)),
                                                                placeholder: "max".to_owned(),
                                                                aria_label: max_aria,
                                                                aria_describedby: range_invalid.then(|| range_err_id.clone()),
                                                                invalid: range_invalid,
                                                                on_enter: on_submit_search,
                                                                onchange: move |val| {
                                                                    let mut next = filters_sig.peek().clone();
                                                                    let (lo, _) = next.equipment_bounds(kind);
                                                                    next.set_equipment_bounds(kind, lo, val);
                                                                    onchange.call(FilterChange::numeric(next));
                                                                },
                                                            }
                                                        }
                                                    } else {
                                                        button {
                                                            r#type: "button",
                                                            class: "mod-max-btn nums",
                                                            title: "Add maximum bound",
                                                            aria_label: "{reveal_max_aria}",
                                                            onclick: move |_| {
                                                                eq_expanded_max.write().insert(kind);
                                                            },
                                                            "+"
                                                        }
                                                    }
                                                    if range_invalid {
                                                        span {
                                                            class: "text-danger-text",
                                                            title: "Minimum value cannot exceed maximum value.",
                                                            Glyph { kind: GlyphKind::Warn, size: 12 }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            for &idx in &visible_pseudos {
                                {
                                    let pm = &filters.mods[idx];
                                    let can_toggle = pm.is_searchable();
                                    let range_invalid = matches!((pm.min, pm.max), (Some(lo), Some(hi)) if lo > hi);
                                    let show_max = pm.max.is_some() || exp_max_ps().contains(&idx);
                                    let row_tip = build_mod_row_tooltip(pm, can_toggle);
                                    let min_aria = format!("Minimum {}", pm.label);
                                    let max_aria = format!("Maximum {}", pm.label);
                                    let reveal_max_aria = format!("Set maximum for {}", pm.label);
                                    let pseudo_row_cls = if revealed_pseudos.contains(&idx) {
                                        "mod-row mod-row-reveal"
                                    } else {
                                        "mod-row"
                                    };
                                    rsx! {
                                        div {
                                            key: "pseudo-{idx}",
                                            class: "{pseudo_row_cls}",
                                            "data-active": pm.enabled.to_string(),
                                            title: "{row_tip}",
                                            button {
                                                r#type: "button",
                                                role: "checkbox",
                                                aria_checked: pm.enabled.to_string(),
                                                aria_label: "{pm.label}",
                                                disabled: !can_toggle,
                                                class: if can_toggle {
                                                    "flex min-w-0 flex-1 self-stretch cursor-pointer items-start gap-2 py-2 {pad_l} pr-2 text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
                                                } else {
                                                    "flex min-w-0 flex-1 self-stretch cursor-default items-start gap-2 py-2 {pad_l} pr-2 text-left"
                                                },
                                                onclick: move |_| {
                                                    pinned_visible_pseudos.write().insert(idx);
                                                    let mut next = filters_sig.peek().clone();
                                                    if let Some(slot) = next.mods.get_mut(idx) {
                                                        slot.enabled = !slot.enabled;
                                                    }
                                                    onchange.call(FilterChange::toggle(next));
                                                },
                                                span {
                                                    class: "mod-check",
                                                    "data-checked": pm.enabled.to_string(),
                                                    Glyph {
                                                        kind: GlyphKind::Check,
                                                        size: if compact { 10 } else { 11 },
                                                        class: "check-glyph".to_owned(),
                                                    }
                                                }
                                                span {
                                                    class: "mod-tier",
                                                    "data-top": pm.enabled.to_string(),
                                                    "{pm.tier_badge}"
                                                }
                                                span {
                                                    class: if pm.enabled {
                                                        "nums min-w-0 flex-1 break-words text-xs leading-4 text-value"
                                                    } else if can_toggle {
                                                        "nums min-w-0 flex-1 truncate text-xs leading-4 text-body"
                                                    } else {
                                                        "nums min-w-0 flex-1 truncate text-xs leading-4 text-faint"
                                                    },
                                                    "{pm.label}"
                                                }
                                            }
                                            if pm.enabled {
                                                div { class: "mod-row-wells comp-swap-fade flex shrink-0 items-center gap-1 {pad_r}",
                                                    ModNumericWell {
                                                        value: pm.min,
                                                        default_value: pm.rolled_value,
                                                        max_cap: pm.max,
                                                        placeholder: "min".to_owned(),
                                                        aria_label: min_aria,
                                                        aria_describedby: range_invalid.then(|| range_err_id.clone()),
                                                        invalid: range_invalid,
                                                        on_enter: on_submit_search,
                                                        onchange: move |val| {
                                                            let mut next = filters_sig.peek().clone();
                                                            if let Some(slot) = next.mods.get_mut(idx) {
                                                                slot.min = val;
                                                            }
                                                            onchange.call(FilterChange::numeric(next));
                                                        },
                                                    }
                                                    if show_max {
                                                        span { class: "comp-swap-fade inline-flex items-center gap-1",
                                                            span {
                                                                class: "select-none text-xs text-muted",
                                                                "aria-hidden": "true",
                                                                "–"
                                                            }
                                                            ModNumericWell {
                                                                value: pm.max,
                                                                default_value: pm.rolled_value,
                                                                min_cap: pm.min,
                                                                placeholder: "max".to_owned(),
                                                                aria_label: max_aria,
                                                                aria_describedby: range_invalid.then(|| range_err_id.clone()),
                                                                invalid: range_invalid,
                                                                on_enter: on_submit_search,
                                                                onchange: move |val| {
                                                                    let mut next = filters_sig.peek().clone();
                                                                    if let Some(slot) = next.mods.get_mut(idx) {
                                                                        slot.max = val;
                                                                    }
                                                                    onchange.call(FilterChange::numeric(next));
                                                                },
                                                            }
                                                        }
                                                    } else {
                                                        button {
                                                            r#type: "button",
                                                            class: "mod-max-btn nums",
                                                            title: "Add maximum bound",
                                                            aria_label: "{reveal_max_aria}",
                                                            onclick: move |_| {
                                                                exp_max_ps.write().insert(idx);
                                                            },
                                                            "+"
                                                        }
                                                    }
                                                    if range_invalid {
                                                        span {
                                                            class: "text-danger-text",
                                                            title: "Minimum value cannot exceed maximum value.",
                                                            Glyph { kind: GlyphKind::Warn, size: 12 }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if hidden_pseudos > 0 {
                                {
                                    let visible_ps_now = visible_pseudos.clone();
                                    let all_ps = pseudo_indices.clone();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "nums flex h-7 w-full cursor-pointer items-center justify-center border-t border-line bg-raised/60 text-xs font-medium text-muted transition-colors duration-fast hover:bg-control hover:text-value active:bg-sunken active:shadow-none",
                                            onclick: move |_| {
                                                revealed_pseudo_rows.set(
                                                    compute_newly_revealed_rows(
                                                        &all_ps,
                                                        &visible_ps_now,
                                                    ),
                                                );
                                                pseudos_expanded.set(true);
                                            },
                                            if hidden_pseudos == 1 {
                                                "Show +1 more pseudo"
                                            } else {
                                                "Show +{hidden_pseudos} more pseudos"
                                            }
                                        }
                                    }
                                }
                            } else if show_pseudo_collapse {
                                button {
                                    r#type: "button",
                                    class: "nums flex h-7 w-full cursor-pointer items-center justify-center border-t border-line bg-raised/60 text-xs font-medium text-muted transition-colors duration-fast hover:bg-control hover:text-value active:bg-sunken active:shadow-none",
                                    onclick: move |_| {
                                        pinned_visible_pseudos.write().clear();
                                        revealed_pseudo_rows.write().clear();
                                        pseudos_expanded.set(false);
                                    },
                                    "Show fewer pseudos"
                                }
                            }
                        }
                    }
                }
            }

            // Quick mod-deck actions (Loosen / Clear / Smart) without row-jump splitting
            if !filters.mods.is_empty() || !eq_specs.is_empty() {
                div { class: "flex items-center justify-between gap-2 pt-0.5",
                    div { class: "flex items-center gap-2",
                        span {
                            class: "label-sc",
                            "Mods"
                        }
                        if regular_active_mod_count > 0 {
                            span {
                                class: "nums text-xs text-muted",
                                "· {regular_active_mod_count} active"
                            }
                        }
                        if !catalog_loaded {
                            span {
                                class: "text-xs text-faint",
                                title: "Trade stat catalog has not loaded yet.",
                                "· Catalog unavailable"
                            }
                            if let Some(retry_cb) = on_retry_catalog {
                                button {
                                    r#type: "button",
                                    class: "link text-xs disabled:cursor-default disabled:no-underline disabled:text-muted",
                                    disabled: catalog_retrying,
                                    onclick: move |_| retry_cb.call(()),
                                    if catalog_retrying { "Retrying…" } else { "Retry" }
                                }
                            }
                        }
                    }
                    div { class: "flex items-center gap-1.5",
                        if can_loosen {
                            button {
                                r#type: "button",
                                class: "inline-action-btn nums",
                                title: "Loosen active numeric minimums by 10%",
                                onclick: move |_| {
                                    onchange.call(FilterChange::immediate(loosen_filter_bounds(
                                        &filters_sig.peek(),
                                        0.10,
                                    )));
                                },
                                "-10%"
                            }
                        }
                        if has_active_mod_or_pseudo {
                            button {
                                r#type: "button",
                                class: "inline-action-btn",
                                title: "Uncheck all modifier and pseudo filters",
                                onclick: move |_| {
                                    onchange.call(FilterChange::manual(clear_all_mod_filters(
                                        &filters_sig.peek(),
                                    )));
                                },
                                "Clear"
                            }
                        }
                        if has_mappable_mods && let Some(reset_cb) = on_reset_smart {
                            button {
                                r#type: "button",
                                class: "inline-action-btn",
                                title: "Reset filters to smart defaults",
                                onclick: move |_| {
                                    resync_eq_on_next_filters.set(true);
                                    reset_cb.call(());
                                },
                                "Smart"
                            }
                        }
                    }
                }
            }

            // Stable-order modifier rows (toggling never teleports rows under the cursor).
            // Compact mode folds excess unchecked mods behind an in-well toggle (zero nested scrollbox).
            if !regular_indices.is_empty() {
                {
                    let pinned_vis = pinned_visible_mods();
                    let (visible_rows, hidden_count) = if compact {
                        select_compact_rows_with_limit(
                            &regular_indices,
                            &filters.mods,
                            &pinned_vis,
                            mods_expanded(),
                            COMPACT_MOD_FOLD_LIMIT,
                        )
                    } else {
                        (regular_indices.clone(), 0)
                    };
                    let revealed_rows = if compact && mods_expanded() {
                        revealed_mod_rows()
                    } else {
                        HashSet::new()
                    };
                    let empty_pins = HashSet::new();
                    let show_collapse = compact
                        && mods_expanded()
                        && regular_indices.len() > COMPACT_MOD_FOLD_LIMIT
                        && select_compact_mod_rows(
                            &regular_indices,
                            &filters.mods,
                            &empty_pins,
                            false,
                        )
                        .1 > 0;
                    render_mod_list(
                        &visible_rows,
                        &revealed_rows,
                        &filters,
                        expanded_max,
                        hidden_count,
                        show_collapse,
                    )
                }
            }

            if has_invalid_mod_range(&filters) {
                div {
                    id: "{range_err_id}",
                    class: "flex items-center gap-1.5 text-xs text-danger-text",
                    role: "alert",
                    Glyph { kind: GlyphKind::Warn, size: 12 }
                    span { "Minimum value cannot exceed maximum value." }
                }
            }
        }
    }
}

fn price_currency_filter_label(currency: Option<&str>) -> &'static str {
    match currency {
        Some("chaos_divine") => "c/div",
        Some("exalted_divine") => "ex/div",
        Some("chaos") => "Chaos",
        Some("exalted") => "Exalted",
        Some("divine") => "Divine",
        Some(_) => "Currency",
        None => "Cur: Any",
    }
}

const fn price_currency_options(game: Game) -> &'static [(&'static str, &'static str)] {
    match game {
        Game::Poe1 => &[
            ("chaos_divine", "Chaos / Divine"),
            ("chaos", "Chaos"),
            ("divine", "Divine"),
            ("", "Any currency"),
        ],
        Game::Poe2 => &[
            ("", "Any currency"),
            ("exalted_divine", "Exalted / Divine"),
            ("exalted", "Exalted"),
            ("chaos", "Chaos"),
            ("divine", "Divine"),
        ],
    }
}

/// Compact segmented currency options `(slug, short_label, accessible_name)`
/// for the listings header.
pub const fn price_currency_segments(
    game: Game,
) -> &'static [(Option<&'static str>, &'static str, &'static str)] {
    match game {
        Game::Poe1 => &[
            (Some("chaos_divine"), "c/div", "Chaos or Divine"),
            (Some("chaos"), "c", "Chaos Orb"),
            (Some("divine"), "div", "Divine Orb"),
            (None, "Any", "Any currency"),
        ],
        Game::Poe2 => &[
            (None, "Any", "Any currency"),
            (Some("exalted_divine"), "ex/div", "Exalted or Divine"),
            (Some("exalted"), "ex", "Exalted Orb"),
            (Some("chaos"), "c", "Chaos Orb"),
            (Some("divine"), "div", "Divine Orb"),
        ],
    }
}

fn summarize_property_filters(filters: &ActiveFilters) -> String {
    let mut parts = Vec::new();
    if let Some(glvl) = filters.min_gem_level {
        parts.push(format!("Lvl ≥ {glvl}"));
    }
    if let Some(gqual) = filters.min_gem_quality {
        parts.push(format!("Q ≥ {gqual}%"));
    }
    if let Some(gsock) = filters.min_gem_sockets {
        parts.push(format!("{gsock}S"));
    }
    if let Some(links) = filters.min_links {
        parts.push(format!("{links}L"));
    }
    if let Some(sockets) = filters.min_sockets {
        parts.push(format!("{sockets}S"));
    }
    if let Some(qual) = filters.min_quality {
        parts.push(format!("Q ≥ {qual}%"));
    }
    if filters.fractured == Some(true) {
        parts.push("Fractured".to_owned());
    }
    if filters.synthesised == Some(true) {
        parts.push("Synthesised".to_owned());
    }
    match filters.identified {
        Some(false) => parts.push("Unid".to_owned()),
        Some(true) => parts.push("Identified".to_owned()),
        None => {}
    }
    match filters.corrupted {
        Some(true) => parts.push("Corrupted".to_owned()),
        Some(false) => parts.push("Uncorrupted".to_owned()),
        None => {}
    }
    parts.push(filters.status.label().to_owned());
    if let Some(cur) = filters.price_currency.as_deref() {
        parts.push(price_currency_filter_label(Some(cur)).to_owned());
    }
    parts.join(" · ")
}

/// Formats the single highest-priority equipment figure for compact listing
/// table rows (e.g. `"342 ES"`, `"742 DPS"`, `"1,420 AR"`).
pub fn format_listing_primary_stat(eq: &ListingEquipmentStats) -> Option<String> {
    if let Some(es) = eq.energy_shield {
        return Some(format!("{} ES", format_int(u64::from(es))));
    }
    if let Some(dps) = eq.dps {
        return Some(format!("{} DPS", format_clean_amount(dps.round())));
    }
    if let Some(ar) = eq.armour {
        return Some(format!("{} AR", format_int(u64::from(ar))));
    }
    if let Some(ev) = eq.evasion {
        return Some(format!("{} EV", format_int(u64::from(ev))));
    }
    if let Some(ward) = eq.ward {
        return Some(format!("{} WD", format_int(u64::from(ward))));
    }
    if let Some(spirit) = eq.spirit {
        return Some(format!("{} SP", format_int(u64::from(spirit))));
    }
    eq.block_chance.map(|b| format!("{b}% Block"))
}

fn format_equipment_delta_spec(
    label: &str,
    listing_val: f64,
    hovered_val: Option<f64>,
    unit: &str,
) -> (String, &'static str) {
    let listing_rounded = listing_val.round();
    let val_txt = format!("{}{unit} {label}", format_clean_amount(listing_rounded));
    let Some(h_val) = hovered_val.filter(|v| v.is_finite() && *v > 0.0) else {
        return (val_txt, "text-value font-medium");
    };
    let diff = listing_rounded - h_val.round();
    if diff.abs() < 1.0 {
        (val_txt, "text-value font-medium")
    } else if diff > 0.0 {
        (
            format!("{val_txt} (+{})", format_clean_amount(diff)),
            "text-value font-medium",
        )
    } else {
        (
            format!("{val_txt} (−{})", format_clean_amount(diff.abs())),
            "text-muted",
        )
    }
}

/// Formats full equipment defence and weapon DPS specs for the hover comparison
/// drawer header, annotated with factual deltas against the hovered item's
/// Q20-normalized values when present.
pub fn format_listing_equipment_summary(
    eq: &ListingEquipmentStats,
    hovered: Option<&ParsedItem>,
) -> Vec<(String, &'static str)> {
    let mut specs = Vec::new();
    let (
        hovered_es,
        hovered_armour,
        hovered_evasion,
        hovered_ward,
        hovered_block,
        hovered_spirit,
        hovered_dps,
    ) = if let Some(item) = hovered {
        let cur_q = item.quality.unwrap_or(0);
        let eligible = can_normalize_q20(item);
        let es = item
            .defences
            .as_ref()
            .and_then(|d| d.energy_shield)
            .map(|v| f64::from(normalize_q20_u32(v, cur_q, eligible).0));
        let ar = item
            .defences
            .as_ref()
            .and_then(|d| d.armour)
            .map(|v| f64::from(normalize_q20_u32(v, cur_q, eligible).0));
        let ev = item
            .defences
            .as_ref()
            .and_then(|d| d.evasion)
            .map(|v| f64::from(normalize_q20_u32(v, cur_q, eligible).0));
        let ward = item
            .defences
            .as_ref()
            .and_then(|d| d.ward)
            .map(|v| f64::from(normalize_q20_u32(v, cur_q, eligible).0));
        let block = item
            .defences
            .as_ref()
            .and_then(|d| d.block_chance)
            .map(f64::from);
        let spirit = item.defences.as_ref().and_then(|d| d.spirit).map(f64::from);
        let dps = item
            .weapon
            .as_ref()
            .map(|w| normalize_weapon_dps_q20(w, cur_q, eligible).total_dps);
        (es, ar, ev, ward, block, spirit, dps)
    } else {
        (None, None, None, None, None, None, None)
    };

    if let Some(es) = eq.energy_shield {
        specs.push(format_equipment_delta_spec(
            "ES",
            f64::from(es),
            hovered_es,
            "",
        ));
    }
    if let Some(ar) = eq.armour {
        specs.push(format_equipment_delta_spec(
            "AR",
            f64::from(ar),
            hovered_armour,
            "",
        ));
    }
    if let Some(ev) = eq.evasion {
        specs.push(format_equipment_delta_spec(
            "EV",
            f64::from(ev),
            hovered_evasion,
            "",
        ));
    }
    if let Some(ward) = eq.ward {
        specs.push(format_equipment_delta_spec(
            "WD",
            f64::from(ward),
            hovered_ward,
            "",
        ));
    }
    if let Some(block) = eq.block_chance {
        specs.push(format_equipment_delta_spec(
            "Block",
            f64::from(block),
            hovered_block,
            "%",
        ));
    }
    if let Some(spirit) = eq.spirit {
        specs.push(format_equipment_delta_spec(
            "Spirit",
            f64::from(spirit),
            hovered_spirit,
            "",
        ));
    }
    if let Some(dps) = eq.dps {
        specs.push(format_equipment_delta_spec("DPS", dps, hovered_dps, ""));
    }
    specs
}

/// Builds a concise multi-line hover preview of a competing listing's seller
/// account, equipment stats, and parsed item modifiers.
pub fn build_listing_row_tooltip(listing: &TradeListing) -> String {
    let mut lines = Vec::new();
    if listing.seller_listing_count > 1 {
        lines.push(format!(
            "Seller: {} ({} listings)",
            listing.seller_account, listing.seller_listing_count
        ));
    } else if !listing.seller_account.is_empty() {
        lines.push(format!("Seller: {}", listing.seller_account));
    }
    let eq_parts: Vec<String> = format_listing_equipment_summary(&listing.equipment, None)
        .into_iter()
        .map(|(txt, _)| txt)
        .collect();
    if !eq_parts.is_empty() {
        lines.push(eq_parts.join(" · "));
    }
    for m in &listing.key_mods {
        lines.push(m.clone());
    }
    lines.join("\n")
}

fn build_roll_tooltip(m: &ModFilter) -> Option<String> {
    let pct_f = m.roll_percentile?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let clamped = (pct_f.clamp(0.0, 1.0) * 100.0).round() as u8;
    Some(match m.roll_range {
        Some((lo, hi)) => format!(
            "Roll {clamped}% ({}–{})",
            format_input_num(lo),
            format_input_num(hi)
        ),
        None => format!("Roll {clamped}%"),
    })
}

fn build_mod_row_tooltip(m: &ModFilter, can_toggle: bool) -> String {
    let mut tip = m.label.clone();
    if let Some(roll) = build_roll_tooltip(m) {
        let _ = write!(tip, " — {roll}");
    }
    if m.is_pseudo && m.stat_id.is_none() && !m.weighted_terms.is_empty() {
        tip.push_str(" (weighted sum)");
    } else if !can_toggle {
        tip.push_str(" (unmapped trade stat)");
    }
    tip
}

/// Unified step multiplier for `ModNumericWell` keyboard arrows and mouse wheel:
/// `Shift = x10`, `Ctrl = x5`, default `x1`.
pub const fn mod_step_multiplier(shift: bool, ctrl: bool) -> f64 {
    if shift {
        10.0
    } else if ctrl {
        5.0
    } else {
        1.0
    }
}

/// Resolves the active wheel scroll delta for `ModNumericWell`, falling back to
/// `delta_x` when `Shift` is held because Windows Chromium/WebView2 translates
/// `Shift + vertical wheel` into horizontal scroll (`deltaY == 0`).
pub fn resolve_wheel_step_delta(delta_x: f64, delta_y: f64, shift: bool) -> Option<f64> {
    if delta_y.abs() >= 1e-6 {
        Some(delta_y)
    } else if shift && delta_x.abs() >= 1e-6 {
        Some(delta_x)
    } else {
        None
    }
}

const MOD_WELL_TICK_MS: u64 = 120;
static MOD_DECK_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_mod_deck_id() -> u64 {
    MOD_DECK_ID_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Focuses the first invalid `.mod-num-well` in the active document when a user
/// attempts to trigger a trade search while `min > max`.
pub fn focus_first_invalid_mod_well() {
    let _ =
        document::eval("document.querySelector('.mod-num-well[aria-invalid=\"true\"]')?.focus();");
}

#[component]
fn ModNumericWell(
    value: Option<f64>,
    #[props(default = None)] default_value: Option<f64>,
    #[props(default = None)] min_cap: Option<f64>,
    #[props(default = None)] max_cap: Option<f64>,
    placeholder: String,
    aria_label: String,
    #[props(default = None)] aria_describedby: Option<String>,
    #[props(default = None)] roll_tooltip: Option<String>,
    #[props(default = false)] invalid: bool,
    #[props(default = None)] on_enter: Option<EventHandler<()>>,
    onchange: EventHandler<Option<f64>>,
) -> Element {
    let mut draft = use_signal(|| value.map_or_default(format_input_num));
    let mut last_prop = use_signal(|| value);
    let mut focused = use_signal(|| false);
    let mut tick_active = use_signal(|| false);
    let mut tick_seq = use_signal(|| 0u64);
    if *last_prop.peek() != value {
        last_prop.set(value);
        // Only overwrite the draft if the external value differs from what the draft currently parses to,
        // preserving intermediate editing states like `"10."` or `"-"`.
        if parse_opt_f64(&draft.peek()) != value {
            draft.set(value.map_or_default(format_input_num));
        }
    }
    let mut pulse_tick = move || {
        let seq = tick_seq.peek().wrapping_add(1);
        tick_seq.set(seq);
        tick_active.set(true);
        spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(MOD_WELL_TICK_MS)).await;
            if *tick_seq.peek() == seq {
                tick_active.set(false);
            }
        });
    };
    let title_str = match roll_tooltip {
        Some(roll) => {
            format!("{roll} · ↑/↓ or Shift/Ctrl+scroll (Shift ×10, Ctrl ×5) · Right-click to clear")
        }
        None => "↑/↓ or Shift/Ctrl+scroll to step (Shift ×10, Ctrl ×5) · Right-click to clear"
            .to_owned(),
    };

    let draft_now = draft();
    let well_invalid = invalid || is_unparseable_mod_draft(&draft_now);

    rsx! {
        input {
            r#type: "text",
            inputmode: "decimal",
            class: if well_invalid { "mod-num-well field-error" } else { "mod-num-well" },
            "data-esc-revert": "true",
            "data-esc-dirty": (draft() != last_prop().map_or_default(format_input_num)).to_string(),
            "data-tick": tick_active().to_string(),
            placeholder: "{placeholder}",
            title: "{title_str}",
            aria_label: "{aria_label}",
            aria_describedby: aria_describedby.as_deref(),
            aria_invalid: well_invalid.to_string(),
            value: "{draft_now}",
            onfocus: move |_| focused.set(true),
            onwheel: move |ev| {
                let mods = ev.modifiers();
                // Gate wheel stepping strictly on focused input OR Shift/Ctrl held so normal
                // vertical scrolling over the overlay never mutates bounds or cancels What-If.
                if !(*focused.peek() || mods.shift() || mods.ctrl()) {
                    return;
                }
                let raw_delta = ev.delta().strip_units();
                let Some(d) = resolve_wheel_step_delta(raw_delta.x, raw_delta.y, mods.shift())
                else {
                    return;
                };
                ev.prevent_default();
                ev.stop_propagation();
                let dir = if d < 0.0 { 1.0 } else { -1.0 };
                let mag = mod_step_multiplier(mods.shift(), mods.ctrl());
                let cur = parse_opt_f64(&draft.peek()).or(*last_prop.peek());
                let next = step_mod_bound(cur, default_value, dir * mag, min_cap, max_cap);
                draft.set(format_input_num(next));
                last_prop.set(Some(next));
                pulse_tick();
                onchange.call(Some(next));
            },
            oncontextmenu: move |ev| {
                ev.prevent_default();
                ev.stop_propagation();
                draft.set(String::new());
                last_prop.set(None);
                onchange.call(None);
            },
            oninput: move |ev| {
                let raw = ev.value();
                draft.set(raw.clone());
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    last_prop.set(None);
                    onchange.call(None);
                } else if let Some(parsed) = parse_opt_f64(trimmed) {
                    last_prop.set(Some(parsed));
                    onchange.call(Some(parsed));
                }
            },
            onkeydown: move |ev| {
                match ev.key() {
                    Key::ArrowUp | Key::ArrowDown => {
                        let mods = ev.modifiers();
                        if mods.alt() || mods.meta() {
                            return;
                        }
                        ev.prevent_default();
                        let dir = if ev.key() == Key::ArrowUp { 1.0 } else { -1.0 };
                        let mag = mod_step_multiplier(mods.shift(), mods.ctrl());
                        let cur = parse_opt_f64(&draft.peek()).or(*last_prop.peek());
                        let next = step_mod_bound(cur, default_value, dir * mag, min_cap, max_cap);
                        draft.set(format_input_num(next));
                        last_prop.set(Some(next));
                        pulse_tick();
                        onchange.call(Some(next));
                    }
                    Key::Enter => {
                        if !can_submit_mod_well_draft(&draft.peek()) {
                            ev.prevent_default();
                            return;
                        }
                        if let Some(cb) = &on_enter {
                            ev.prevent_default();
                            cb.call(());
                        }
                    }
                    Key::Escape => {
                        let committed = last_prop.peek().map_or_default(format_input_num);
                        if draft.peek().as_str() != committed.as_str() {
                            ev.prevent_default();
                            ev.stop_propagation();
                            draft.set(committed);
                        }
                    }
                    _ => {}
                }
            },
            onblur: move |_| {
                focused.set(false);
                let (next_val, formatted, changed) =
                    resolve_mod_well_blur(&draft.peek(), *last_prop.peek());
                draft.set(formatted);
                if changed {
                    last_prop.set(next_val);
                    onchange.call(next_val);
                }
            },
        }
    }
}

/// Returns `true` for item-header implicit/enchant modifiers separated from
/// explicit, fractured, and crafted modifiers by a hairline rule.
pub const fn is_implicit_section_mod(kind: ModKind) -> bool {
    matches!(kind, ModKind::Implicit | ModKind::Enchant)
}

/// Returns `(tier_class, label_class)` semantic PoE modifier color utilities
/// for the overlay palette.
pub const fn mod_semantic_classes(
    kind: ModKind,
    enabled: bool,
    can_toggle: bool,
    is_danger: bool,
) -> (&'static str, &'static str) {
    if is_danger {
        return (
            "text-corrupted-text font-medium",
            "text-corrupted-text font-medium",
        );
    }
    if !can_toggle {
        return match kind {
            ModKind::Fractured => ("text-mod-fractured font-medium", "text-mod-fractured"),
            ModKind::Crafted => ("text-mod-crafted font-medium", "text-mod-crafted"),
            ModKind::Implicit | ModKind::Enchant => ("text-mod-implicit", "text-mod-implicit"),
            _ => ("", "text-faint"),
        };
    }
    match kind {
        ModKind::Fractured => ("text-mod-fractured font-medium", "text-mod-fractured"),
        ModKind::Crafted => ("text-mod-crafted font-medium", "text-mod-crafted"),
        ModKind::Implicit | ModKind::Enchant => {
            if enabled {
                ("text-mod-implicit", "text-value")
            } else {
                ("text-mod-implicit", "text-mod-implicit")
            }
        }
        ModKind::Explicit | ModKind::Rune | ModKind::Desecrated | ModKind::Scourge => {
            if enabled {
                ("", "text-value")
            } else {
                ("", "text-body")
            }
        }
    }
}

fn mod_tier_badge(m: &ModFilter) -> Option<String> {
    if !m.tier_badge.is_empty() && m.tier_badge != "E" {
        return Some(m.tier_badge.to_ascii_uppercase());
    }
    match m.kind {
        ModKind::Implicit => Some("IMP".to_owned()),
        ModKind::Fractured => Some("FRAC".to_owned()),
        ModKind::Crafted => Some("CRFT".to_owned()),
        ModKind::Enchant => Some("ENCH".to_owned()),
        ModKind::Rune => Some("RUNE".to_owned()),
        ModKind::Desecrated => Some("DESC".to_owned()),
        ModKind::Scourge => Some("SCRG".to_owned()),
        ModKind::Explicit => None,
    }
}

fn format_input_num(v: f64) -> String {
    let clean = normalize_zero(v);
    if (clean - clean.round()).abs() < 1e-6 {
        format!("{:.0}", normalize_zero(clean.round()))
    } else {
        format!("{clean:.1}")
    }
}

/// Parses an optional numeric bound from a `ModNumericWell`, accepting plain
/// numbers, dot decimals (`"1.5"`), and single decimal commas (`"1,5"`, `"-1,5"`),
/// while rejecting ambiguous thousands separators (`"1,000"`) and invalid text.
pub fn parse_opt_f64(raw: &str) -> Option<f64> {
    crate::format::parse_decimal_input(raw).ok()
}

/// Returns `true` when a non-empty `ModNumericWell` draft is unparseable and
/// is not an in-progress numeric sign or decimal prefix (`"-"`, `"."`, `","`).
pub fn is_unparseable_mod_draft(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || matches!(trimmed, "-" | "+" | "." | "," | "-." | "-," | "+." | "+,") {
        return false;
    }
    parse_opt_f64(trimmed).is_none()
}

/// Returns `true` when pressing `Enter` in a `ModNumericWell` is allowed to
/// submit a search (empty cleared draft or a valid finite bound).
pub fn can_submit_mod_well_draft(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || parse_opt_f64(trimmed).is_some()
}

/// Resolves a `ModNumericWell` blur into `(next_committed, formatted_draft, changed)`.
///
/// Empty drafts clear the bound to `None`, valid numeric drafts (including
/// single decimal commas) commit and format cleanly, and non-empty unparseable
/// typos (such as `"80+"`) revert non-destructively to `last_committed`.
pub fn resolve_mod_well_blur(
    raw_draft: &str,
    last_committed: Option<f64>,
) -> (Option<f64>, String, bool) {
    let trimmed = raw_draft.trim();
    if trimmed.is_empty() {
        return (None, String::new(), last_committed.is_some());
    }
    if let Some(parsed) = parse_opt_f64(trimmed) {
        let changed = last_committed != Some(parsed);
        return (Some(parsed), format_input_num(parsed), changed);
    }
    (
        last_committed,
        last_committed.map_or_default(format_input_num),
        false,
    )
}

/// Typed error reported by [`ListingsTape`] when clipboard or browser actions fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListingsTapeError {
    /// Failed to write a trade whisper to the OS clipboard.
    Clipboard,
    /// Failed to open the GGG trade search URL in the user's browser.
    Browser(String),
}

/// Per-listing terminal outcome for an instant-buyout hideout travel request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HideoutOutcome {
    /// Hideout-travel request accepted by GGG.
    Sent,
    /// Hideout-travel request failed with a human-readable error sentence.
    Error(String),
}

/// Per-listing in-flight and transient feedback state shared by all listing
/// surfaces (`ListingsTape`, `CompDrawerApp`, and `CompactListingTape`).
///
/// Tracks in-flight sends in a `HashSet` keyed by listing ID so clicking a
/// second row or copying a whisper never re-enables an in-flight row or drops
/// its error callback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HideoutTravelState {
    in_flight: HashSet<String>,
    outcomes: HashMap<String, (u64, HideoutOutcome)>,
    last_announcement: String,
    next_seq: u64,
    epoch: u64,
}

impl HideoutTravelState {
    /// Clears all per-listing state and advances the epoch so stale in-flight
    /// requests from a previous query/scope do not update the new view.
    pub fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.in_flight.clear();
        self.outcomes.clear();
        self.last_announcement.clear();
    }

    /// Returns `true` while a hideout-travel request for `listing_id` is in flight.
    pub fn is_sending(&self, listing_id: &str) -> bool {
        self.in_flight.contains(listing_id)
    }

    /// Returns the active transient outcome for `listing_id`, if any.
    pub fn outcome(&self, listing_id: &str) -> Option<&HideoutOutcome> {
        self.outcomes.get(listing_id).map(|(_, out)| out)
    }

    /// Latest screen-reader status announcement produced by hideout travel actions.
    pub fn last_announcement(&self) -> &str {
        &self.last_announcement
    }

    /// Attempts to start an in-flight travel send for `listing_id`, returning
    /// `Some((epoch, seq))` on success or `None` if already in flight.
    pub fn begin(&mut self, listing_id: &str) -> Option<(u64, u64)> {
        if !self.in_flight.insert(listing_id.to_owned()) {
            return None;
        }
        self.outcomes.remove(listing_id);
        self.next_seq = self.next_seq.wrapping_add(1);
        "Sending hideout travel request.".clone_into(&mut self.last_announcement);
        Some((self.epoch, self.next_seq))
    }

    /// Completes an in-flight send if `epoch` still matches the active view,
    /// returning `true` when state was updated and callbacks should fire.
    pub fn finish(
        &mut self,
        epoch: u64,
        seq: u64,
        listing_id: &str,
        outcome: HideoutOutcome,
    ) -> bool {
        if self.epoch != epoch {
            return false;
        }
        self.in_flight.remove(listing_id);
        match &outcome {
            HideoutOutcome::Sent => {
                "Hideout travel request sent.".clone_into(&mut self.last_announcement);
            }
            HideoutOutcome::Error(msg) => {
                msg.clone_into(&mut self.last_announcement);
            }
        }
        self.outcomes.insert(listing_id.to_owned(), (seq, outcome));
        true
    }

    /// Clears a listing's transient outcome only when both `epoch` and `seq` match.
    pub fn clear_if_matching(&mut self, epoch: u64, seq: u64, listing_id: &str) -> bool {
        if self.epoch == epoch
            && self
                .outcomes
                .get(listing_id)
                .is_some_and(|(s, _)| *s == seq)
        {
            self.outcomes.remove(listing_id);
            return true;
        }
        false
    }
}

/// Shared UI presentation attributes for a Travel to Hideout button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HideoutButtonMeta {
    /// Tooltip and `aria-label` text.
    pub tooltip: String,
    /// Concise button label (used by wide action buttons such as `CompDrawerApp`).
    pub label: &'static str,
    /// Icon glyph reflecting current state (`Hideout`, `Check`, or `Warn`).
    pub glyph: GlyphKind,
    /// `true` while the request for this listing is in flight.
    pub sending: bool,
    /// `true` during the brief post-success confirmation tint.
    pub sent: bool,
    /// Active error sentence for this listing, if any.
    pub error: Option<String>,
}

/// Computes unified tooltip, label, and glyph presentation for a listing's
/// Travel to Hideout button across all desktop surfaces.
pub fn hideout_button_meta(
    state: &HideoutTravelState,
    listing_id: &str,
    has_session: bool,
) -> HideoutButtonMeta {
    let sending = state.is_sending(listing_id);
    let outcome = state.outcome(listing_id);
    let sent = !sending && matches!(outcome, Some(HideoutOutcome::Sent));
    let error = if sending {
        None
    } else if let Some(HideoutOutcome::Error(msg)) = outcome {
        Some(msg.clone())
    } else {
        None
    };

    let (tooltip, label, glyph) = if sending {
        (
            "Traveling to seller's hideout…".to_owned(),
            "Sending…",
            GlyphKind::Hideout,
        )
    } else if sent {
        ("Hideout travel sent".to_owned(), "Sent", GlyphKind::Check)
    } else if let Some(ref err) = error {
        (err.clone(), "Failed", GlyphKind::Warn)
    } else if has_session {
        (
            "Travel to seller's hideout".to_owned(),
            "Hideout",
            GlyphKind::Hideout,
        )
    } else {
        (
            "Travel to seller's hideout (requires POESESSID in Settings)".to_owned(),
            "Hideout",
            GlyphKind::Hideout,
        )
    };

    HideoutButtonMeta {
        tooltip,
        label,
        glyph,
        sending,
        sent,
        error,
    }
}

/// Dispatches an authenticated instant-buyout hideout travel request with
/// per-listing in-flight locking and automatic transient feedback cleanup.
pub fn spawn_hideout_travel(
    mut state: Signal<HideoutTravelState>,
    tc: TradeClient,
    game: Game,
    listing_id: String,
    token: String,
    on_success: Option<EventHandler<()>>,
    on_error: Option<EventHandler<String>>,
) {
    let Some((epoch, seq)) = state.write().begin(&listing_id) else {
        return;
    };

    spawn(async move {
        let res = tc.travel_to_hideout(game, &token).await;
        match res {
            Ok(()) => {
                if !state
                    .write()
                    .finish(epoch, seq, &listing_id, HideoutOutcome::Sent)
                {
                    return;
                }
                if let Some(cb) = &on_success {
                    cb.call(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(HIDEOUT_SENT_TTL_MS)).await;
                state.write().clear_if_matching(epoch, seq, &listing_id);
            }
            Err(err) => {
                tracing::warn!(error = %err, "trade hideout travel request failed");
                let msg = err.user_message();
                if !state.write().finish(
                    epoch,
                    seq,
                    &listing_id,
                    HideoutOutcome::Error(msg.clone()),
                ) {
                    return;
                }
                if let Some(cb) = &on_error {
                    cb.call(msg);
                }
                tokio::time::sleep(std::time::Duration::from_millis(HIDEOUT_ERR_TTL_MS)).await;
                state.write().clear_if_matching(epoch, seq, &listing_id);
            }
        }
    });
}

const LISTING_COPY_TTL_MS: u64 = 1_400;
const HIDEOUT_SENT_TTL_MS: u64 = 2_000;
const HIDEOUT_ERR_TTL_MS: u64 = 3_000;
const LISTINGS_TAPE_WINDOW_STEP: usize = 40;

/// Pointer or keyboard focus event emitted by a `ListingsTape` row to drive the
/// paired floating `CompDrawer`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListingHoverEvent {
    /// Hovered or focused competing listing.
    pub listing: TradeListing,
    /// Exact `tr.getBoundingClientRect().top` in logical overlay viewport pixels.
    pub row_top_logical: f64,
    /// Previous pointer coordinates `(x, y)` in logical overlay viewport pixels, if mouse-driven.
    pub prev_pointer: Option<(f64, f64)>,
    /// Current pointer coordinates `(x, y)` in logical overlay viewport pixels, if mouse-driven.
    pub pointer: Option<(f64, f64)>,
}

/// Estimates a listing row's viewport `top` directly from mouse event coordinates
/// (`clientY - offsetY`) without spawning a `WebView` DOM IPC scan.
#[must_use]
pub fn estimate_mouse_row_top(client_y: f64, element_y: f64) -> f64 {
    if client_y.is_finite() && element_y.is_finite() && (0.0..=64.0).contains(&element_y) {
        (client_y - element_y).max(0.0)
    } else if client_y.is_finite() {
        client_y.max(0.0)
    } else {
        0.0
    }
}

/// Reads the live `tr.getBoundingClientRect().top` in logical viewport pixels for
/// a rendered `ListingsTape` row via a single escaped selector lookup, falling
/// back to `fallback_y` if not found.
pub async fn measure_listing_row_top(listing_id: &str, fallback_y: f64) -> f64 {
    let id_json = serde_json::to_string(listing_id).unwrap_or_else(|_| "\"\"".to_owned());
    let script = format!(
        r#"(function(id) {{
            if (!id) return null;
            const esc = (window.CSS && CSS.escape) ? CSS.escape(id) : id.replace(/["\\]/g, '\\$&');
            const row = document.querySelector('tr[data-listing-id="' + esc + '"]');
            return row ? row.getBoundingClientRect().top : null;
        }})({id_json});"#
    );
    document::eval(&script)
        .await
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(fallback_y)
}

fn focus_listing_row(listing_id: &str) {
    let id_json = serde_json::to_string(listing_id).unwrap_or_else(|_| "\"\"".to_owned());
    let script = format!(
        r#"(function(id) {{
            if (!id) return;
            const esc = (window.CSS && CSS.escape) ? CSS.escape(id) : id.replace(/["\\]/g, '\\$&');
            const row = document.querySelector('tr[data-listing-id="' + esc + '"]');
            if (row) {{
                row.focus();
            }}
        }})({id_json});"#
    );
    let _ = document::eval(&script);
}

fn sync_comp_lit_dom(listing_id: Option<&str>) {
    let id_json = serde_json::to_string(&listing_id).unwrap_or_else(|_| "null".to_owned());
    let script = format!(
        r#"(function(id) {{
            var prev = window.__poeCompLitRow;
            if (prev && prev.isConnected) {{
                prev.setAttribute('data-comp-lit', 'false');
            }} else {{
                var stale = document.querySelectorAll('tr[data-comp-lit="true"]');
                for (var i = 0; i < stale.length; i++) {{
                    stale[i].setAttribute('data-comp-lit', 'false');
                }}
            }}
            window.__poeCompLitRow = null;
            if (!id) return;
            var esc = (window.CSS && CSS.escape) ? CSS.escape(id) : id.replace(/["\\]/g, '\\$&');
            var row = document.querySelector('tr[data-listing-id="' + esc + '"]');
            if (row) {{
                row.setAttribute('data-comp-lit', 'true');
                window.__poeCompLitRow = row;
            }}
        }})({id_json});"#
    );
    let _ = document::eval(&script);
}

/// Builds ordered `(label, tone_class)` spec badges for a `ListingsTape` row's
/// dedicated `Specs` column (`6L`, primary defence/DPS stat, `Corr`, `i86`).
pub fn format_listing_spec_badges(listing: &TradeListing) -> Vec<(String, &'static str)> {
    let mut specs = Vec::new();
    if listing.links >= 5 {
        specs.push((format!("{}L", listing.links), "font-medium text-value"));
    }
    if let Some(primary_stat) = format_listing_primary_stat(&listing.equipment) {
        specs.push((primary_stat, "font-medium text-value"));
    }
    if listing.corrupted {
        specs.push(("Corr".to_owned(), "text-corrupted-text"));
    }
    if let Some(ilvl) = listing.item_level {
        specs.push((format!("i{ilvl}"), "text-muted"));
    }
    specs
}

/// Joins spec badges into a single-line tooltip for truncated `Specs` cells.
pub fn format_listing_specs_tooltip(specs: &[(String, &str)]) -> String {
    specs
        .iter()
        .map(|(lbl, _)| lbl.as_str())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Live GGG trade listings tape with histogram, outlier flagging, instant-buyout
/// hideout travel / whisper copy, pagination, and `"Open on Trade"`.
#[allow(clippy::too_many_lines)]
#[component]
pub fn ListingsTape(
    result: TradeSearchResult,
    base_unit: String,
    #[props(default = None)] divine_in_base: Option<f64>,
    #[props(default = false)] compact: bool,
    #[props(default = true)] show_trade_button: bool,
    #[props(default = None)] travel_ctx: Option<(TradeClient, Game)>,
    #[props(default = None)] currency_filter: Option<(Game, Option<String>)>,
    #[props(default = None)] on_currency_change: Option<EventHandler<Option<String>>>,
    #[props(default = None)] hovered_listing_id: Option<Signal<Option<String>>>,
    #[props(default = None)] locked_listing_id: Option<String>,
    #[props(default = None)] on_hover_listing: Option<EventHandler<Option<ListingHoverEvent>>>,
    #[props(default = None)] on_lock_listing: Option<EventHandler<Option<(TradeListing, f64)>>>,
    #[props(default = None)] preview_limit: Option<usize>,
    #[props(default = false)] loading_more: bool,
    #[props(default = None)] loading_more_queued_secs: Option<u64>,
    #[props(default = 0)] cooldown_secs: u64,
    #[props(default = false)] relaxed: bool,
    #[props(default = None)] on_load_more: Option<EventHandler<()>>,
    #[props(default = None)] on_loosen_filters: Option<EventHandler<()>>,
    #[props(default = None)] on_error: Option<EventHandler<ListingsTapeError>>,
    #[props(default = None)] on_travel_error: Option<EventHandler<String>>,
    #[props(default = None)] on_travel_success: Option<EventHandler<()>>,
) -> Element {
    let mut show_all_compact = use_signal(|| false);
    let mut non_compact_limit = use_signal(|| LISTINGS_TAPE_WINDOW_STEP);
    let mut hideout_state = use_signal(HideoutTravelState::default);
    let mut copied_whisper = use_signal(|| Option::<String>::None);
    let mut copied_whisper_seq = use_signal(|| 0u64);
    let mut last_pointer = use_signal(|| Option::<(f64, f64)>::None);
    let mut hover_gen = use_signal(|| 0u64);
    let mut last_query_id = use_signal(|| result.query_id.clone());
    let mut last_travel_ctx = use_signal(|| travel_ctx.clone());
    let query_changed = *last_query_id.peek() != result.query_id;
    let ctx_changed = *last_travel_ctx.peek() != travel_ctx;
    if query_changed || ctx_changed {
        if query_changed {
            last_query_id.set(result.query_id.clone());
            non_compact_limit.set(LISTINGS_TAPE_WINDOW_STEP);
            let next_gen = hover_gen.peek().wrapping_add(1);
            hover_gen.set(next_gen);
            let next_w = copied_whisper_seq.peek().wrapping_add(1);
            copied_whisper_seq.set(next_w);
            copied_whisper.set(None);
        }
        if ctx_changed {
            last_travel_ctx.set(travel_ctx.clone());
        }
        hideout_state.write().reset();
    }

    // Update `data-comp-lit` directly on the single hovered `<tr>` so neither
    // `OverlayBody` nor `ListingsTape` re-renders on pointer hover.
    use_effect(move || {
        let Some(sig) = hovered_listing_id else {
            return;
        };
        let hovered = sig();
        sync_comp_lit_dom(hovered.as_deref());
    });

    let trade_url = result.trade_url.clone();
    let has_more = result.fetched_count < result.all_ids.len();

    let compact_cap = if show_all_compact() {
        10
    } else {
        preview_limit.unwrap_or(10)
    };
    let visible_limit = if compact {
        compact_cap
    } else {
        non_compact_limit()
    };
    let shown = &result.listings[..result.listings.len().min(visible_limit)];
    let hidden_compact_count = if compact {
        result.listings.len().min(10).saturating_sub(shown.len())
    } else {
        0
    };
    let hidden_non_compact_count = if compact {
        0
    } else {
        result.listings.len().saturating_sub(shown.len())
    };
    let stale_outliers = result.listings.iter().filter(|l| l.suspect_outlier).count();

    let show_histogram = (!compact && !result.summary.histogram.is_empty())
        || (compact && result.summary.histogram.len() >= 2);
    let hideout_snap = hideout_state();
    let active_copied_whisper = copied_whisper();
    let sr_copy_msg = if active_copied_whisper.is_some() {
        "Copied trade whisper.".to_owned()
    } else {
        hideout_snap.last_announcement().to_owned()
    };

    rsx! {
        div { class: if compact { "space-y-2.5" } else { "space-y-3" },
            span {
                class: "sr-only",
                role: "status",
                aria_live: "polite",
                "{sr_copy_msg}"
            }
            // Summary + quick action bar
            div { class: "flex flex-wrap items-center justify-between gap-2",
                div { class: "flex items-center gap-2",
                    span {
                        class: if compact {
                            "nums text-xs font-medium text-value"
                        } else {
                            "nums text-sm font-medium text-value"
                        },
                        "{format_int(result.total)} listings"
                    }
                    if relaxed {
                        span {
                            class: "tag tag-warn inline-flex items-center gap-1",
                            title: "Filters were broadened after 0 initial listings",
                            Glyph {
                                kind: GlyphKind::Sliders,
                                size: if compact { 10 } else { 11 },
                            }
                            span { "Relaxed" }
                        }
                    }
                    if stale_outliers > 0 {
                        span {
                            class: "nums inline-flex items-center gap-1 text-xs text-stale",
                            title: "Listings older than 48h priced under half of median",
                            Glyph {
                                kind: GlyphKind::Clock,
                                size: if compact { 11 } else { 12 },
                            }
                            span { "{stale_outliers} stale" }
                        }
                    }
                }
                div { class: "flex items-center gap-1.5",
                    if let (Some((cur_game, active_cur)), Some(on_cur)) =
                        (currency_filter, on_currency_change)
                    {
                        div {
                            class: "seg seg-sm",
                            role: "group",
                            aria_label: "Filter listings by currency",
                            for &(opt_slug, opt_lbl, opt_name) in price_currency_segments(cur_game) {
                                {
                                    let is_active = active_cur.as_deref() == opt_slug;
                                    let next_cur = opt_slug.map(str::to_owned);
                                    rsx! {
                                        button {
                                            key: "{opt_lbl}",
                                            r#type: "button",
                                            class: "seg-btn nums",
                                            title: "{opt_name}",
                                            aria_label: "{opt_name}",
                                            aria_pressed: is_active.to_string(),
                                            onclick: move |_| {
                                                if !is_active {
                                                    on_cur.call(next_cur.clone());
                                                }
                                            },
                                            "{opt_lbl}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if show_trade_button {
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            onclick: move |_| {
                                if let Err(err) = open_trade_url(&trade_url)
                                    && let Some(cb) = &on_error
                                {
                                    cb.call(ListingsTapeError::Browser(err));
                                }
                            },
                            Glyph { kind: GlyphKind::External, size: 12 }
                            span { "Trade" }
                        }
                    }
                }
            }

            if show_histogram {
                div { class: if compact { "py-0.5" } else { "py-1" },
                    for histo_key in [format!("histo-{}-{}", result.query_id, result.listings.len())] {
                        PriceHistogramSvg {
                            key: "{histo_key}",
                            buckets: result.summary.histogram.clone(),
                            summary: result.summary.clone(),
                            base_unit: base_unit.clone(),
                            divine_in_base,
                            compact,
                        }
                    }
                }
            }

            if shown.is_empty() {
                div {
                    class: if compact {
                        "well flex flex-col items-center gap-2 px-3 py-3.5 text-center text-xs text-muted"
                    } else {
                        "well flex flex-col items-center gap-2.5 px-4 py-4 text-center text-sm text-muted"
                    },
                    span { "No priced listings matched these filters." }
                    if let Some(loosen_cb) = on_loosen_filters {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm nums",
                            disabled: cooldown_secs > 0,
                            "data-cooldown": (cooldown_secs > 0).to_string(),
                            title: if cooldown_secs > 0 {
                                "Trade site rate limit active"
                            } else {
                                "Loosen active numeric minimums by 10%"
                            },
                            onclick: move |_| loosen_cb.call(()),
                            if cooldown_secs > 0 {
                                "Wait {cooldown_secs}s"
                            } else {
                                "Loosen bounds (-10%)"
                            }
                        }
                    }
                }
            } else {
                div { class: "well well-sticky",
                    table { class: "w-full table-fixed border-separate border-spacing-0",
                        colgroup {
                            if compact {
                                col { class: "w-[84px]" }
                                col { class: "w-auto" }
                                col { class: "w-16" }
                                col { class: "w-9" }
                            } else {
                                col { class: "w-[96px]" }
                                col { class: "w-[128px]" }
                                col { class: "w-auto" }
                                col { class: "w-16" }
                                col { class: "w-11" }
                            }
                        }
                        thead {
                            tr {
                                class: "label-sc bg-raised",
                                th {
                                    class: if compact {
                                        "sticky top-0 z-[var(--z-sticky-head)] rounded-tl-[4px] border-b border-line-strong bg-raised py-1.5 pl-2.5 pr-2 text-right font-medium"
                                    } else {
                                        "sticky top-0 z-[var(--z-sticky-head)] rounded-tl-[4px] border-b border-line-strong bg-raised py-2 pl-3 pr-2 text-right font-medium"
                                    },
                                    "Price"
                                }
                                th {
                                    class: if compact {
                                        "sticky top-0 z-[var(--z-sticky-head)] border-b border-line-strong bg-raised px-2 py-1.5 text-left font-medium"
                                    } else {
                                        "sticky top-0 z-[var(--z-sticky-head)] border-b border-line-strong bg-raised px-2 py-2 text-left font-medium"
                                    },
                                    "Specs"
                                }
                                if !compact {
                                    th { class: "sticky top-0 z-[var(--z-sticky-head)] border-b border-line-strong bg-raised px-2 py-2 text-left font-medium", "Seller" }
                                }
                                th {
                                    class: if compact {
                                        "sticky top-0 z-[var(--z-sticky-head)] border-b border-line-strong bg-raised px-2 py-1.5 text-right font-medium"
                                    } else {
                                        "sticky top-0 z-[var(--z-sticky-head)] border-b border-line-strong bg-raised px-2 py-2 text-right font-medium"
                                    },
                                    "Age"
                                }
                                th {
                                    class: if compact {
                                        "sticky top-0 z-[var(--z-sticky-head)] rounded-tr-[4px] border-b border-line-strong bg-raised py-1.5 pl-1 pr-2 text-right font-medium"
                                    } else {
                                        "sticky top-0 z-[var(--z-sticky-head)] rounded-tr-[4px] border-b border-line-strong bg-raised py-2 pl-1 pr-2 text-right font-medium"
                                    },
                                    span { class: "sr-only", "Action" }
                                }
                            }
                        }
                        tbody {
                            class: "[&_tr:not(:last-child)_td]:border-b [&_tr:not(:last-child)_td]:border-line",
                            onmousemove: move |ev| {
                                let c = ev.client_coordinates();
                                last_pointer.set(Some((c.x, c.y)));
                            },
                            for (row_idx, listing) in shown.iter().enumerate() {
                                {
                                    let prev_row_id = row_idx
                                        .checked_sub(1)
                                        .and_then(|i| shown.get(i))
                                        .map(|l| l.id.clone());
                                    let next_row_id =
                                        shown.get(row_idx + 1).map(|l| l.id.clone());
                                    let first_row_id = shown.first().map(|l| l.id.clone());
                                    let last_row_id = shown.last().map(|l| l.id.clone());
                                    let age = listing.age_label.clone();
                                    let row_h = if compact { "h-8" } else { "h-9" };
                                    let interactive_row =
                                        on_hover_listing.is_some() || on_lock_listing.is_some();
                                    let cursor_cls = if on_lock_listing.is_some() {
                                        " cursor-pointer"
                                    } else {
                                        ""
                                    };
                                    let row_cls = if listing.suspect_outlier {
                                        format!("group listing-row {row_h}{cursor_cls} text-stale")
                                    } else {
                                        format!("group listing-row {row_h}{cursor_cls}")
                                    };
                                    let price_txt = format_native_price(
                                        listing.price_amount,
                                        &listing.price_currency,
                                    );
                                    let row_tip = if on_hover_listing.is_some() {
                                        None
                                    } else {
                                        Some(build_listing_row_tooltip(listing))
                                    };
                                    let is_comp_locked = locked_listing_id
                                        .as_deref()
                                        .is_some_and(|id| id == listing.id);
                                    let whisper_copied = active_copied_whisper
                                        .as_deref()
                                        .is_some_and(|id| id == listing.id);
                                    let listing_for_hover = listing.clone();
                                    let listing_for_focus = listing.clone();
                                    let listing_for_click = listing.clone();
                                    let listing_for_key = listing.clone();
                                    let listing_id_action = listing.id.clone();
                                    let hideout_token = listing.hideout_token.clone();
                                    let travel_ctx_row = travel_ctx.clone();
                                    let whisper = listing.whisper.clone();
                                    let prefer_hideout = hideout_token.is_some()
                                        && travel_ctx_row.as_ref().is_some_and(|(tc, _)| {
                                            tc.has_session() || whisper.is_none()
                                        });
                                    let price_val_cls = if compact {
                                        "price-cell-val price-cell-val-compact"
                                    } else {
                                        "price-cell-val"
                                    };
                                    rsx! {
                                        tr {
                                            key: "{listing.id}",
                                            class: "{row_cls}",
                                            tabindex: interactive_row.then_some("0"),
                                            aria_current: (on_lock_listing.is_some() && is_comp_locked)
                                                .then_some("true"),
                                            "data-listing-id": "{listing.id}",
                                            "data-comp-lit": "false",
                                            "data-comp-locked": is_comp_locked.to_string(),
                                            title: row_tip,
                                            onmouseenter: move |ev| {
                                                if let Some(cb) = on_hover_listing {
                                                    let gen_id = hover_gen.peek().wrapping_add(1);
                                                    hover_gen.set(gen_id);
                                                    let c = ev.client_coordinates();
                                                    let e = ev.element_coordinates();
                                                    let curr_pt = (c.x, c.y);
                                                    let prev_pt = *last_pointer.peek();
                                                    last_pointer.set(Some(curr_pt));
                                                    let row_top = estimate_mouse_row_top(c.y, e.y);
                                                    cb.call(Some(ListingHoverEvent {
                                                        listing: listing_for_hover.clone(),
                                                        row_top_logical: row_top,
                                                        prev_pointer: prev_pt,
                                                        pointer: Some(curr_pt),
                                                    }));
                                                }
                                            },
                                            onmouseleave: move |_| {
                                                if let Some(cb) = &on_hover_listing {
                                                    let gen_id = hover_gen.peek().wrapping_add(1);
                                                    hover_gen.set(gen_id);
                                                    cb.call(None);
                                                }
                                            },
                                            onfocus: move |_| {
                                                if let Some(cb) = on_hover_listing {
                                                    let gen_id = hover_gen.peek().wrapping_add(1);
                                                    hover_gen.set(gen_id);
                                                    let item = listing_for_focus.clone();
                                                    spawn(async move {
                                                        let row_top =
                                                            measure_listing_row_top(&item.id, 180.0)
                                                                .await;
                                                        if *hover_gen.peek() == gen_id {
                                                            cb.call(Some(ListingHoverEvent {
                                                                listing: item,
                                                                row_top_logical: row_top,
                                                                prev_pointer: None,
                                                                pointer: None,
                                                            }));
                                                        }
                                                    });
                                                }
                                            },
                                            onblur: move |_| {
                                                if let Some(cb) = &on_hover_listing {
                                                    let gen_id = hover_gen.peek().wrapping_add(1);
                                                    hover_gen.set(gen_id);
                                                    cb.call(None);
                                                }
                                            },
                                            onclick: move |ev| {
                                                if let Some(cb) = on_lock_listing {
                                                    let c = ev.client_coordinates();
                                                    let e = ev.element_coordinates();
                                                    let row_top = estimate_mouse_row_top(c.y, e.y);
                                                    cb.call(Some((listing_for_click.clone(), row_top)));
                                                }
                                            },
                                            onkeydown: move |ev| {
                                                if !interactive_row
                                                    || ev.modifiers().alt()
                                                    || ev.modifiers().ctrl()
                                                    || ev.modifiers().meta()
                                                {
                                                    return;
                                                }
                                                let key = ev.key();
                                                if is_activation_key(&key) {
                                                    ev.prevent_default();
                                                    if let Some(cb) = on_lock_listing {
                                                        let gen_id = *hover_gen.peek();
                                                        let item = listing_for_key.clone();
                                                        spawn(async move {
                                                            let row_top = measure_listing_row_top(
                                                                &item.id, 180.0,
                                                            )
                                                            .await;
                                                            if *hover_gen.peek() == gen_id {
                                                                cb.call(Some((item, row_top)));
                                                            }
                                                        });
                                                    }
                                                    return;
                                                }
                                                match key {
                                                    Key::ArrowDown => {
                                                        if let Some(ref target) = next_row_id {
                                                            ev.prevent_default();
                                                            focus_listing_row(target);
                                                        }
                                                    }
                                                    Key::ArrowUp => {
                                                        if let Some(ref target) = prev_row_id {
                                                            ev.prevent_default();
                                                            focus_listing_row(target);
                                                        }
                                                    }
                                                    Key::Home => {
                                                        if let Some(ref target) = first_row_id {
                                                            ev.prevent_default();
                                                            focus_listing_row(target);
                                                        }
                                                    }
                                                    Key::End => {
                                                        if let Some(ref target) = last_row_id {
                                                            ev.prevent_default();
                                                            focus_listing_row(target);
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            },
                                            td {
                                                class: if compact {
                                                    "nums overflow-hidden py-1 pl-2.5 pr-2 text-right text-xs font-medium whitespace-nowrap"
                                                } else {
                                                    "nums overflow-hidden py-1.5 pl-3 pr-2 text-right text-sm font-medium whitespace-nowrap"
                                                },
                                                span {
                                                    class: if listing.suspect_outlier {
                                                        "{price_val_cls} text-stale line-through decoration-faint"
                                                    } else {
                                                        "{price_val_cls} text-value"
                                                    },
                                                    span { class: "truncate", "{price_txt}" }
                                                }
                                            }
                                            td {
                                                class: if compact {
                                                    "nums overflow-hidden px-2 py-1 text-xs whitespace-nowrap"
                                                } else {
                                                    "nums overflow-hidden px-2 py-1.5 text-xs whitespace-nowrap"
                                                },
                                                {
                                                    let spec_badges = format_listing_spec_badges(listing);
                                                    let specs_title = format_listing_specs_tooltip(&spec_badges);
                                                    rsx! {
                                                        div { class: "flex min-w-0 items-center gap-1.5",
                                                            if is_comp_locked {
                                                                span {
                                                                    class: "inline-flex shrink-0 items-center text-bronze-hi",
                                                                    title: "Comparison drawer locked to this listing",
                                                                    Glyph { kind: GlyphKind::Lock, size: 11 }
                                                                }
                                                            }
                                                            if listing.seller_listing_count > 1 {
                                                                span {
                                                                    class: "inline-flex shrink-0 items-center gap-0.5 text-muted",
                                                                    title: "{listing.seller_listing_count} listings from {listing.seller_account}",
                                                                    Glyph { kind: GlyphKind::Layers, size: 11 }
                                                                    span { "{listing.seller_listing_count}" }
                                                                }
                                                            }
                                                            if !spec_badges.is_empty() {
                                                                span {
                                                                    class: "block min-w-0 flex-1 truncate",
                                                                    title: "{specs_title}",
                                                                    for (spec_idx, (label, tone)) in spec_badges.into_iter().enumerate() {
                                                                        if spec_idx > 0 {
                                                                            span {
                                                                                class: "mx-1 text-faint/60",
                                                                                "aria-hidden": "true",
                                                                                "·"
                                                                            }
                                                                        }
                                                                        span { class: "{tone}", "{label}" }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            if !compact {
                                                td { class: "truncate px-2 py-1.5 text-[13px] text-body",
                                                    title: "{listing.seller_account}",
                                                    "{listing.seller_account}"
                                                }
                                            }
                                            td {
                                                class: if compact {
                                                    "nums px-1.5 py-1 text-right text-xs whitespace-nowrap"
                                                } else {
                                                    "nums px-2 py-1.5 text-right text-sm whitespace-nowrap"
                                                },
                                                if listing.suspect_outlier {
                                                    span {
                                                        class: "inline-flex items-center justify-end gap-1 text-stale",
                                                        title: "Stale outlier listing",
                                                        Glyph {
                                                            kind: GlyphKind::Clock,
                                                            size: if compact { 11 } else { 12 },
                                                        }
                                                        span { "{age}" }
                                                    }
                                                } else {
                                                    span { class: "text-muted", "{age}" }
                                                }
                                            }
                                            td {
                                                class: "py-0.5 pl-1 pr-2 text-right",
                                                if prefer_hideout
                                                    && let (Some(token), Some((tc, game))) =
                                                        (hideout_token, travel_ctx_row)
                                                {
                                                    {
                                                        let meta = hideout_button_meta(
                                                            &hideout_snap,
                                                            &listing_id_action,
                                                            tc.has_session(),
                                                        );
                                                        let btn_size = if compact { "h-6 w-6" } else { "h-7 w-7" };
                                                        let btn_cls = if meta.sent {
                                                            format!("icon-btn {btn_size} text-profit opacity-100")
                                                        } else if meta.error.is_some() {
                                                            format!("icon-btn {btn_size} text-loss opacity-100")
                                                        } else if meta.sending {
                                                            format!("icon-btn {btn_size} text-bronze-hi opacity-100")
                                                        } else {
                                                            format!(
                                                                "icon-btn {btn_size} text-muted hover:text-value active:text-value"
                                                            )
                                                        };
                                                        rsx! {
                                                            button {
                                                                r#type: "button",
                                                                class: "{btn_cls}",
                                                                disabled: meta.sending,
                                                                "aria-busy": meta.sending.to_string(),
                                                                title: "{meta.tooltip}",
                                                                aria_label: "{meta.tooltip}",
                                                                onclick: move |ev| {
                                                                    ev.stop_propagation();
                                                                    spawn_hideout_travel(
                                                                        hideout_state,
                                                                        tc.clone(),
                                                                        game,
                                                                        listing_id_action.clone(),
                                                                        token.clone(),
                                                                        on_travel_success,
                                                                        on_travel_error,
                                                                    );
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if ev.key() == Key::Enter
                                                                        || ev.key() == Key::Character(" ".to_owned())
                                                                    {
                                                                        ev.stop_propagation();
                                                                    }
                                                                },
                                                                Glyph {
                                                                    kind: meta.glyph,
                                                                    size: if compact { 12 } else { 13 },
                                                                }
                                                            }
                                                        }
                                                    }
                                                } else if let Some(w) = whisper {
                                                    button {
                                                        r#type: "button",
                                                        class: if compact {
                                                            if whisper_copied {
                                                                "icon-btn copy-confirm-btn h-6 w-6 opacity-100"
                                                            } else {
                                                                "icon-btn copy-confirm-btn h-6 w-6 text-muted hover:text-value active:text-value"
                                                            }
                                                        } else if whisper_copied {
                                                            "icon-btn copy-confirm-btn h-7 w-7 opacity-100"
                                                        } else {
                                                            "icon-btn copy-confirm-btn h-7 w-7 text-muted hover:text-value active:text-value"
                                                        },
                                                        "data-copied": whisper_copied.to_string(),
                                                        title: if whisper_copied {
                                                            "Copied trade whisper"
                                                        } else {
                                                            "Copy trade whisper"
                                                        },
                                                        aria_label: if whisper_copied {
                                                            "Copied trade whisper"
                                                        } else {
                                                            "Copy trade whisper"
                                                        },
                                                        onclick: move |ev| {
                                                            ev.stop_propagation();
                                                            let copied = copy_to_clipboard(&w);
                                                            if copied {
                                                                let seq = copied_whisper_seq.peek().wrapping_add(1);
                                                                copied_whisper_seq.set(seq);
                                                                copied_whisper.set(Some(listing_id_action.clone()));
                                                                spawn(async move {
                                                                    tokio::time::sleep(
                                                                        std::time::Duration::from_millis(
                                                                            LISTING_COPY_TTL_MS,
                                                                        ),
                                                                    )
                                                                    .await;
                                                                    if *copied_whisper_seq.peek() == seq {
                                                                        copied_whisper.set(None);
                                                                    }
                                                                });
                                                            } else if let Some(cb) = &on_error {
                                                                cb.call(ListingsTapeError::Clipboard);
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if ev.key() == Key::Enter
                                                                || ev.key() == Key::Character(" ".to_owned())
                                                            {
                                                                ev.stop_propagation();
                                                            }
                                                        },
                                                        crate::ui::primitives::CopyStateGlyph {
                                                            copied: whisper_copied,
                                                            size: if compact { 12 } else { 13 },
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if hidden_compact_count > 0 {
                {
                    let listing_noun = if hidden_compact_count == 1 {
                        "listing"
                    } else {
                        "listings"
                    };
                    rsx! {
                        button {
                            r#type: "button",
                            class: "w-full cursor-pointer rounded-sm py-1 text-center text-xs text-muted transition-colors duration-fast hover:bg-hover hover:text-value active:bg-sunken",
                            onclick: move |_| show_all_compact.set(true),
                            "Show {hidden_compact_count} more {listing_noun}"
                        }
                    }
                }
            }

            if hidden_non_compact_count > 0 {
                {
                    let step = hidden_non_compact_count.min(LISTINGS_TAPE_WINDOW_STEP);
                    let total_loaded = result.listings.len();
                    rsx! {
                        div { class: "flex items-center justify-between gap-2 text-xs text-muted",
                            span { class: "nums",
                                "Showing {shown.len()} of {total_loaded} loaded"
                            }
                            div { class: "flex items-center gap-2",
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm nums",
                                    onclick: move |_| {
                                        let next = non_compact_limit.peek().saturating_add(LISTINGS_TAPE_WINDOW_STEP);
                                        non_compact_limit.set(next);
                                    },
                                    "Show {step} more"
                                }
                                if hidden_non_compact_count > LISTINGS_TAPE_WINDOW_STEP {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm nums",
                                        onclick: move |_| non_compact_limit.set(total_loaded),
                                        "Show all ({total_loaded})"
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !compact && has_more
                && let Some(cb) = on_load_more
            {
                {
                    let loaded_len = result.listings.len();
                    let next_limit = loaded_len.saturating_add(10);
                    rsx! {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm nums w-full",
                            disabled: loading_more || loading_more_queued_secs.is_some() || cooldown_secs > 0,
                            "data-cooldown": (loading_more_queued_secs.is_some() || cooldown_secs > 0).to_string(),
                            title: if loading_more_queued_secs.is_some() {
                                "Queued for next trade API slot"
                            } else if cooldown_secs > 0 {
                                "Trade site rate limit active"
                            } else {
                                "Load next 10 trade listings"
                            },
                            onclick: move |_| {
                                if *non_compact_limit.peek() < next_limit {
                                    non_compact_limit.set(next_limit);
                                }
                                cb.call(());
                            },
                            if let Some(q) = loading_more_queued_secs {
                                "Queued {q}s"
                            } else if loading_more {
                                "Loading…"
                            } else if cooldown_secs > 0 {
                                "Wait {cooldown_secs}s"
                            } else {
                                "Load 10 more"
                            }
                        }
                    }
                }
            }
        }
    }
}

fn short_currency_tag(slug: &str) -> &str {
    match slug {
        "chaos" => "c",
        "divine" => "div",
        "exalted" => "ex",
        "alch" | "alchemy" => "alch",
        "vaal" => "vaal",
        "mirror" | "mir" => "mir",
        "annul" | "annulment" => "annul",
        "chrom" | "chromatic" => "chrom",
        "fuse" | "fusing" => "fuse",
        "scour" | "scouring" => "scour",
        "regal" => "regal",
        "gcp" => "gcp",
        "alt" | "alteration" => "alt",
        "chance" => "chance",
        "jew" | "jewellers" => "jew",
        "regret" => "regret",
        "blessed" => "bless",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dual_prices_and_native_prices() {
        let (p, sec) = format_dual_price(300.0, "c", Some(150.0));
        assert_eq!(p, "2 div");
        assert_eq!(sec.as_deref(), Some("300 c"));

        let (p_edge, sec_edge) = format_dual_price(135.0, "c", Some(150.0));
        assert_eq!(p_edge, "0.9 div");
        assert_eq!(sec_edge.as_deref(), Some("135 c"));

        let (p_below, sec_below) = format_dual_price(134.0, "c", Some(150.0));
        assert_eq!(p_below, "134 c");
        assert!(sec_below.is_none());

        let (p2, sec2) = format_dual_price(40.0, "c", Some(150.0));
        assert_eq!(p2, "40 c");
        assert!(sec2.is_none());

        assert_eq!(format_native_price(2.5, "divine"), "2.5 div");
        assert_eq!(format_native_price(2.0, "divine"), "2 div");
        assert_eq!(
            format_what_if_delta_and_base(420.0, 330.0, "c", Some(150.0)),
            (0.6, "div".to_owned(), "from 2.2".to_owned())
        );
        assert_eq!(
            format_what_if_delta_and_base(90.0, 60.0, "c", Some(150.0)),
            (30.0, "c".to_owned(), "from 60".to_owned())
        );
    }

    #[test]
    fn formats_poeprices_range_confidence_tiers_and_tooltip() {
        let chaos_est = PoePricesEstimate {
            min_raw: 45.2,
            max_raw: 68.5,
            currency: "chaos".to_owned(),
            min_base: Some(45.2),
            max_base: Some(68.5),
            confidence_pct: Some(82.6),
            warning_msg: None,
            explanations: vec![
                crate::poeprices::PoePricesModContribution {
                    mod_text: "+98 to maximum Life".to_owned(),
                    weight: 0.42,
                },
                crate::poeprices::PoePricesModContribution {
                    mod_text: "+46% to Fire Resistance".to_owned(),
                    weight: 0.21,
                },
            ],
        };
        assert_eq!(
            format_poeprices_range(&chaos_est, "c", Some(150.0)),
            "45.2–68.5 c"
        );
        // Chaos-denominated boundary checks around DIVINE_SWITCH_RATIO (0.90 * 150 = 135 c).
        let below_switch = PoePricesEstimate {
            min_raw: 100.0,
            max_raw: 134.0,
            min_base: Some(100.0),
            max_base: Some(134.0),
            ..chaos_est.clone()
        };
        assert_eq!(
            format_poeprices_range(&below_switch, "c", Some(150.0)),
            "100–134 c"
        );
        let at_switch = PoePricesEstimate {
            min_raw: 120.0,
            max_raw: 135.0,
            min_base: Some(120.0),
            max_base: Some(135.0),
            ..chaos_est.clone()
        };
        assert_eq!(
            format_poeprices_range(&at_switch, "c", Some(150.0)),
            "0.8–0.9 div"
        );
        let tip = format_poeprices_tooltip(&chaos_est);
        assert!(tip.contains("83% confidence"));
        assert!(tip.contains("+98 to maximum Life (+0.42)"));

        // High chaos range switches to div at DIVINE_SWITCH_RATIO (0.90).
        let div_est = PoePricesEstimate {
            min_raw: 1.5,
            max_raw: 2.4,
            currency: "divine".to_owned(),
            min_base: Some(225.0),
            max_base: Some(360.0),
            confidence_pct: Some(34.4),
            warning_msg: Some("Thin data".to_owned()),
            explanations: Vec::new(),
        };
        assert_eq!(
            format_poeprices_range(&div_est, "c", Some(150.0)),
            "1.5–2.4 div"
        );
        assert!(format_poeprices_tooltip(&div_est).contains("Note: Thin data"));

        // Without base conversion rate, preserves raw native currency.
        let offline_div = PoePricesEstimate {
            min_base: None,
            max_base: None,
            ..div_est
        };
        assert_eq!(
            format_poeprices_range(&offline_div, "c", None),
            "1.5–2.4 div"
        );

        assert_eq!(poeprices_confidence_tier(85), PoePricesConfidenceTier::High);
        assert_eq!(poeprices_confidence_tier(70), PoePricesConfidenceTier::High);
        assert_eq!(
            poeprices_confidence_tier(69),
            PoePricesConfidenceTier::Medium
        );
        assert_eq!(
            poeprices_confidence_tier(40),
            PoePricesConfidenceTier::Medium
        );
        assert_eq!(poeprices_confidence_tier(39), PoePricesConfidenceTier::Low);
    }

    #[test]
    fn validates_trade_urls_strictly() {
        assert_eq!(
            validate_trade_url("https://www.pathofexile.com/trade").unwrap(),
            "https://www.pathofexile.com/trade"
        );
        assert_eq!(
            validate_trade_url("https://www.pathofexile.com/trade2").unwrap(),
            "https://www.pathofexile.com/trade2"
        );
        assert_eq!(
            validate_trade_url("https://www.pathofexile.com/trade/search/Settlers/abc123").unwrap(),
            "https://www.pathofexile.com/trade/search/Settlers/abc123"
        );
        assert_eq!(
            validate_trade_url("https://www.pathofexile.com/trade2/search/poe2/Dawn/xyz").unwrap(),
            "https://www.pathofexile.com/trade2/search/poe2/Dawn/xyz"
        );
        // Host normalization returns canonical lowercase URL.
        assert_eq!(
            validate_trade_url("https://WWW.PATHOFEXILE.COM/trade/search/Settlers/abc123").unwrap(),
            "https://www.pathofexile.com/trade/search/Settlers/abc123"
        );
        let q_url = avarum_core::trade_query::trade_query_browser_url(
            Game::Poe1,
            "Keepers",
            &serde_json::json!({ "query": { "status": { "option": "online" } } }),
        );
        assert!(validate_trade_url(&q_url).is_ok());
        assert!(validate_trade_url("http://www.pathofexile.com/trade/search/Settlers/a").is_err());
        assert!(validate_trade_url("https://evil.invalid/trade/search/Settlers/a").is_err());
        assert!(validate_trade_url("https://www.pathofexile.com/account/view-profile").is_err());
        assert!(validate_trade_url("https://www.pathofexile.com/trade-evil").is_err());
        assert!(validate_trade_url("https://www.pathofexile.com/trade2evil/search").is_err());
        assert!(validate_trade_url("https://www.pathofexile.com/trade/../account").is_err());
        assert!(
            validate_trade_url("https://user@www.pathofexile.com/trade/search/Settlers/a").is_err()
        );
        assert!(
            validate_trade_url("https://www.pathofexile.com/trade/search/Settlers/a\t").is_err()
        );
        assert!(
            validate_trade_url("https://www.pathofexile.com/trade/search/Settlers/a\nb").is_err()
        );
        assert!(
            validate_trade_url("https://www.pathofexile.com/trade/search/Settlers/a b").is_err()
        );
        assert!(
            validate_trade_url("https://www.pathofexile.com/trade/search/Settlers/a\0").is_err()
        );
    }

    #[test]
    fn formats_meta_specs_filter_summary_tooltips_and_currency_tags() {
        let raw = "\
Item Class: Body Armours
Rarity: Rare
Bramble Shroud
Vaal Regalia
--------
Quality: +20% (augmented)
Energy Shield: 620 (augmented)
--------
Sockets: B-B-B-B-B-B
--------
Item Level: 86
--------
+95 to maximum Life (fractured)
--------
Corrupted
";
        let item = avarum_core::item_parser::parse_item_text(raw).unwrap();
        let labels: Vec<String> = item_meta_specs(&item).into_iter().map(|(l, _)| l).collect();
        assert_eq!(
            labels,
            vec!["iLvl 86", "6L", "Q+20%", "620 ES", "Fractured", "Corrupted"]
        );

        let mut filters = avarum_core::trade_query::build_smart_filters(
            &item,
            &avarum_core::trade_query::StatIndex::default(),
            Game::Poe1,
            80,
        );
        filters.match_base_type = true;
        filters.min_ilvl = Some(86);
        filters.min_links = Some(6);
        filters.corrupted = Some(true);
        filters.min_es = None;
        filters.status = TradeStatus::Available;
        filters.mods.clear();
        assert_eq!(
            summarize_property_filters(&filters),
            "6L · Fractured · Corrupted · Available · c/div"
        );
        filters.status = TradeStatus::Online;
        assert_eq!(
            summarize_property_filters(&filters),
            "6L · Fractured · Corrupted · In Person · c/div"
        );
        filters.status = TradeStatus::InstantBuyout;
        filters.price_currency = Some("divine".to_owned());
        assert_eq!(
            summarize_property_filters(&filters),
            "6L · Fractured · Corrupted · Instant · Divine"
        );
        filters.price_currency = None;
        assert_eq!(
            summarize_property_filters(&filters),
            "6L · Fractured · Corrupted · Instant"
        );
        assert!(!has_invalid_mod_range(&filters));

        let m = ModFilter {
            id: 0,
            stat_id: Some("explicit.stat_life".to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "+95 to maximum Life".to_owned(),
            kind: ModKind::Fractured,
            tier_badge: "T1".to_owned(),
            roll_percentile: Some(0.85),
            roll_range: Some((90.0, 99.0)),
            rolled_value: Some(95.0),
            enabled: true,
            min: Some(98.0),
            max: Some(90.0),
            is_pseudo: false,
            weighted_terms: Vec::new(),
        };
        assert_eq!(
            build_mod_row_tooltip(&m, true),
            "+95 to maximum Life — Roll 85% (90–99)"
        );
        assert_eq!(
            build_mod_row_tooltip(&m, false),
            "+95 to maximum Life — Roll 85% (90–99) (unmapped trade stat)"
        );
        filters.mods.push(m);
        assert!(has_invalid_mod_range(&filters));

        assert_eq!(short_currency_tag("annulment"), "annul");
        assert_eq!(short_currency_tag("chromatic"), "chrom");
        assert_eq!(short_currency_tag("fusing"), "fuse");
        assert_eq!(short_currency_tag("scouring"), "scour");
        assert_eq!(short_currency_tag("alteration"), "alt");
        assert_eq!(short_currency_tag("jewellers"), "jew");
        assert_eq!(short_currency_tag("blessed"), "bless");
    }

    #[test]
    fn summarizes_uncorrupted_normal_filters_and_rarity_text_classes() {
        let white_belt = avarum_core::item_parser::parse_item_text(
            "Item Class: Belts\nRarity: Normal\nHeavy Belt\n--------\nItem Level: 78\n",
        )
        .unwrap();
        let mut filters = avarum_core::trade_query::build_smart_filters(
            &white_belt,
            &avarum_core::trade_query::StatIndex::default(),
            Game::Poe2,
            85,
        );
        assert_eq!(
            summarize_property_filters(&filters),
            "Uncorrupted · Instant"
        );
        filters.price_currency = Some("exalted_divine".to_owned());
        assert_eq!(
            summarize_property_filters(&filters),
            "Uncorrupted · Instant · ex/div"
        );
        filters.price_currency = None;
        assert_eq!(
            trade_rarity_text_class(TradeRarityFilter::Normal),
            "text-normal"
        );
        assert_eq!(
            trade_rarity_text_class(TradeRarityFilter::Magic),
            "text-magic-text"
        );
        assert_eq!(
            trade_rarity_text_class(TradeRarityFilter::Rare),
            "text-rare-text"
        );
        assert_eq!(
            trade_rarity_text_class(TradeRarityFilter::NonUnique),
            "text-body"
        );

        // Quick-filter control visibility: hidden on commodities & gems, shown appropriately on gear.
        let empty_idx = avarum_core::trade_query::StatIndex::default();
        assert_eq!(
            quick_filter_controls(&white_belt, &filters),
            (Some("Heavy Belt".to_owned()), true, Some(78))
        );

        let divine = avarum_core::item_parser::parse_item_text(
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 2/20\n",
        )
        .unwrap();
        let divine_f =
            avarum_core::trade_query::build_smart_filters(&divine, &empty_idx, Game::Poe1, 85);
        assert_eq!(
            quick_filter_controls(&divine, &divine_f),
            (None, false, None)
        );

        let waystone = avarum_core::item_parser::parse_item_text(
            "Item Class: Waystones\nRarity: Normal\nWaystone (Tier 15)\n--------\nWaystone Tier: 15\nItem Level: 79\n",
        )
        .unwrap();
        let ws_f =
            avarum_core::trade_query::build_smart_filters(&waystone, &empty_idx, Game::Poe2, 85);
        assert_eq!(quick_filter_controls(&waystone, &ws_f), (None, false, None));

        let gem = avarum_core::item_parser::parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\n",
        )
        .unwrap();
        let gem_f = avarum_core::trade_query::build_smart_filters(&gem, &empty_idx, Game::Poe1, 85);
        assert_eq!(quick_filter_controls(&gem, &gem_f), (None, false, None));

        let unique_belt = avarum_core::item_parser::parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeadhunter\nHeavy Belt\n--------\nItem Level: 84\n",
        )
        .unwrap();
        let unique_f =
            avarum_core::trade_query::build_smart_filters(&unique_belt, &empty_idx, Game::Poe2, 85);
        assert_eq!(
            quick_filter_controls(&unique_belt, &unique_f),
            (Some("Heavy Belt".to_owned()), false, Some(84))
        );
    }

    #[test]
    fn formats_stack_totals_and_loosens_filter_bounds() {
        let raw = "\
Item Class: Body Armours
Rarity: Rare
Bramble Shroud
Vaal Regalia
--------
Energy Shield: 620 (augmented)
--------
Item Level: 86
--------
+95 to maximum Life (fractured)
";
        let item = avarum_core::item_parser::parse_item_text(raw).unwrap();
        let mut filters = avarum_core::trade_query::build_smart_filters(
            &item,
            &avarum_core::trade_query::StatIndex::default(),
            Game::Poe1,
            80,
        );
        filters.mods.clear();
        filters.mods.push(ModFilter {
            id: 0,
            stat_id: Some("explicit.stat_life".to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "+95 to maximum Life".to_owned(),
            kind: ModKind::Fractured,
            tier_badge: "T1".to_owned(),
            roll_percentile: Some(0.85),
            roll_range: Some((90.0, 99.0)),
            rolled_value: Some(95.0),
            enabled: true,
            min: Some(90.0),
            max: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        });

        // Stack total formatting & headline precedence (live_median -> native_live -> index_val)
        assert_eq!(
            format_stack_total(Some(10.0), None, 1, "c", Some(150.0)),
            None
        );
        assert_eq!(
            format_stack_total(Some(15.0), None, 20, "c", Some(150.0)).as_deref(),
            Some("20× = 2 div")
        );
        assert_eq!(
            format_stack_total(None, Some((4.5, "chaos")), 10, "c", None).as_deref(),
            Some("10× = 45 c")
        );
        assert_eq!(
            resolve_stack_total(None, Some((2.0, "divine")), Some(50.0), 3, "c", Some(150.0))
                .as_deref(),
            Some("3× = 6 div")
        );
        assert_eq!(
            resolve_stack_total(
                Some(30.0),
                Some((2.0, "divine")),
                Some(50.0),
                2,
                "c",
                Some(150.0)
            )
            .as_deref(),
            Some("2× = 60 c")
        );

        // Wheel stepping respects caps and default values
        assert_eq!(
            step_mod_bound(Some(80.0), None, 5.0, None, Some(82.0)),
            82.0
        );
        assert_eq!(step_mod_bound(None, Some(40.0), -1.0, None, None), 39.0);
        assert_eq!(
            step_mod_bound(Some(20.0), None, -5.0, Some(18.0), None),
            18.0
        );
    }

    #[test]
    fn loosens_equipment_and_mod_filter_bounds_safely() {
        let raw = "\
Item Class: Body Armours
Rarity: Rare
Bramble Shroud
Vaal Regalia
--------
Energy Shield: 620 (augmented)
--------
Item Level: 86
--------
+95 to maximum Life (fractured)
";
        let item = avarum_core::item_parser::parse_item_text(raw).unwrap();
        let mut filters = avarum_core::trade_query::build_smart_filters(
            &item,
            &avarum_core::trade_query::StatIndex::default(),
            Game::Poe1,
            80,
        );
        filters.mods.clear();
        filters.mods.push(ModFilter {
            id: 0,
            stat_id: Some("explicit.stat_life".to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "+95 to maximum Life".to_owned(),
            kind: ModKind::Fractured,
            tier_badge: "T1".to_owned(),
            roll_percentile: Some(0.85),
            roll_range: Some((90.0, 99.0)),
            rolled_value: Some(95.0),
            enabled: true,
            min: Some(90.0),
            max: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        });

        // Loosen & clear helpers (including weapon/defence bounds, negative max bounds, -0.0 normalization, and floor no-ops)
        let mut f_loosen = filters.clone();
        f_loosen.min_es = Some(500);
        f_loosen.min_armour = Some(1000);
        f_loosen.min_evasion = Some(800);
        f_loosen.min_ward = Some(200);
        f_loosen.min_block = Some(30);
        f_loosen.min_spirit = Some(60);
        f_loosen.min_pdps = Some(400.0);
        f_loosen.min_edps = Some(200.0);
        f_loosen.mods[0].min = Some(90.0);
        f_loosen.mods[0].max = None;
        assert!(has_loosable_bounds(&f_loosen));
        let loosened = loosen_filter_bounds(&f_loosen, 0.10);
        assert_eq!(loosened.min_es, Some(450));
        assert_eq!(loosened.min_armour, Some(900));
        assert_eq!(loosened.min_evasion, Some(720));
        assert_eq!(loosened.min_ward, Some(180));
        assert_eq!(loosened.min_block, Some(27));
        assert_eq!(loosened.min_spirit, Some(54));
        assert_eq!(loosened.min_pdps, Some(360.0));
        assert_eq!(loosened.min_edps, Some(180.0));
        assert_eq!(loosened.mods[0].min, Some(81.0));

        let mut f_neg = filters.clone();
        f_neg.min_es = None;
        f_neg.min_dps = None;
        f_neg.mods[0].min = None;
        f_neg.mods[0].max = Some(-1.0);
        let loosened_neg = loosen_filter_bounds(&f_neg, 0.10);
        assert_eq!(loosened_neg.mods[0].max, Some(0.0));
        assert!(!loosened_neg.mods[0].max.unwrap().is_sign_negative());
        assert_eq!(format_input_num(-0.0), "0");

        let mut f_floor = filters.clone();
        f_floor.min_es = Some(1);
        f_floor.min_dps = Some(1.0);
        f_floor.mods[0].min = Some(0.0);
        f_floor.mods[0].max = Some(10.0);
        assert!(!has_loosable_bounds(&f_floor));

        let cleared = clear_all_mod_filters(&loosened);
        assert!(cleared.mods.iter().all(|m| !m.enabled));
    }

    #[test]
    fn counts_rare_affix_slots_with_hybrid_dedupe_and_formats_listing_tooltips() {
        let hybrid_rare = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Bows
Rarity: Rare
Wind Splitter
Spine Bow
--------
Item Level: 86
--------
{ Prefix Modifier \"Dictator's\" (Tier: 1) }
75(75-79)% increased Physical Damage
+180(175-200) to Accuracy Rating
{ Prefix Modifier \"Flaring\" (Tier: 1) }
Adds 40(35-46) to 82(74-86) Physical Damage
{ Suffix Modifier \"of Celebration\" (Tier: 1) }
26(26-27)% increased Attack Speed
",
        )
        .unwrap();
        assert_eq!(count_rare_affix_slots(&hybrid_rare), Some((2, 1, true)));

        let full_jewel = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Jewels
Rarity: Rare
Bramble Shard
Crimson Jewel
--------
Item Level: 84
--------
{ Prefix Modifier \"Vivid\" }
7% increased maximum Life
{ Prefix Modifier \"Flaming\" }
12% increased Fire Damage
{ Suffix Modifier \"of Speed\" }
4% increased Attack Speed
{ Suffix Modifier \"of Resistance\" }
+12% to Fire Resistance
",
        )
        .unwrap();
        assert_eq!(count_rare_affix_slots(&full_jewel), Some((2, 2, false)));

        // Consecutive Master Crafted affixes sharing the generic "Upgraded" / "of Craft"
        // names must count as distinct affixes via per-header group IDs.
        let multimod_rare = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Rings
Rarity: Rare
Fate Coil
Amethyst Ring
--------
Item Level: 85
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+75(70-79) to maximum Life
{ Master Crafted Prefix Modifier \"Upgraded\" }
+10(8-12) to maximum Energy Shield (crafted)
{ Master Crafted Prefix Modifier \"Upgraded\" }
Non-Channelling Skills have -7(-7--6) to Total Mana Cost (crafted)
{ Suffix Modifier \"of Craft\" }
Can have up to 3 Crafted Modifiers (crafted)
{ Master Crafted Suffix Modifier \"of Craft\" }
+15(13-16)% to Fire and Chaos Resistances (crafted)
{ Master Crafted Suffix Modifier \"of Craft\" }
+15(13-16)% to Cold and Chaos Resistances (crafted)
",
        )
        .unwrap();
        assert_eq!(count_rare_affix_slots(&multimod_rare), Some((3, 3, false)));

        let listing = TradeListing {
            id: "l1".to_owned(),
            price_amount: 2.5,
            price_currency: "divine".to_owned(),
            normalized_base: Some(375.0),
            seller_account: "ExileShop".to_owned(),
            seller_listing_count: 3,
            indexed_at: 0,
            age_label: "4m".to_owned(),
            item_level: Some(86),
            links: 6,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: vec!["+95 to maximum Life".to_owned()],
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: ListingEquipmentStats::default(),
            suspect_outlier: false,
        };
        assert_eq!(
            build_listing_row_tooltip(&listing),
            "Seller: ExileShop (3 listings)\n+95 to maximum Life"
        );
    }

    #[test]
    fn formats_listing_equipment_primary_stat_and_q20_comp_deltas() {
        let mut es_listing = mk_test_listing("eq1", 2.0, "divine", Some(300.0), false);
        es_listing.equipment.energy_shield = Some(342);
        assert_eq!(
            format_listing_primary_stat(&es_listing.equipment).as_deref(),
            Some("342 ES")
        );
        assert!(build_listing_row_tooltip(&es_listing).contains("342 ES"));
        let hovered_q0 = avarum_core::item_parser::parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nCrown\nHubris Circlet\n--------\nEnergy Shield: 255 (augmented)\n--------\nItem Level: 86",
        )
        .unwrap();
        // 255 Q0 -> 306 Q20, so a 342 ES competing listing shows +36 ES,
        // and a lower 280 ES listing uses Unicode minus (U+2212) before 26.
        let summary_specs =
            format_listing_equipment_summary(&es_listing.equipment, Some(&hovered_q0));
        assert_eq!(
            summary_specs,
            vec![("342 ES (+36)".to_owned(), "text-value font-medium")]
        );
        let lower_eq = ListingEquipmentStats {
            energy_shield: Some(280),
            ..ListingEquipmentStats::default()
        };
        assert_eq!(
            format_listing_equipment_summary(&lower_eq, Some(&hovered_q0)),
            vec![("280 ES (−26)".to_owned(), "text-muted")]
        );

        // Rounding delta uses displayed rounded values (742.4 vs 741.8 both display 742 -> no `(+1)`).
        assert_eq!(
            format_equipment_delta_spec("DPS", 742.4, Some(741.8), ""),
            ("742 DPS".to_owned(), "text-value font-medium")
        );

        // Compact pseudo folding respects `COMPACT_PSEUDO_FOLD_LIMIT` while keeping enabled/pinned rows.
        let mk_pseudo = |id: usize, enabled: bool| ModFilter {
            id,
            stat_id: Some(format!("pseudo.p_{id}")),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: format!("Pseudo {id}"),
            kind: ModKind::Explicit,
            tier_badge: "PS".to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(10.0),
            enabled,
            min: Some(8.0),
            max: None,
            is_pseudo: true,
            weighted_terms: Vec::new(),
        };
        let pseudo_mods = vec![
            mk_pseudo(0, false),
            mk_pseudo(1, true),
            mk_pseudo(2, false),
            mk_pseudo(3, false),
            mk_pseudo(4, false),
        ];
        let indices: Vec<usize> = (0..pseudo_mods.len()).collect();
        let (vis, hidden) = select_compact_rows_with_limit(
            &indices,
            &pseudo_mods,
            &HashSet::new(),
            false,
            COMPACT_PSEUDO_FOLD_LIMIT,
        );
        assert_eq!(vis, vec![0, 1, 2]);
        assert_eq!(hidden, 2);
    }

    #[test]
    fn price_currency_options_match_game_currencies() {
        assert_eq!(
            price_currency_options(Game::Poe1),
            &[
                ("chaos_divine", "Chaos / Divine"),
                ("chaos", "Chaos"),
                ("divine", "Divine"),
                ("", "Any currency"),
            ]
        );
        assert_eq!(
            price_currency_options(Game::Poe2),
            &[
                ("", "Any currency"),
                ("exalted_divine", "Exalted / Divine"),
                ("exalted", "Exalted"),
                ("chaos", "Chaos"),
                ("divine", "Divine"),
            ]
        );
        assert_eq!(
            price_currency_segments(Game::Poe1),
            &[
                (Some("chaos_divine"), "c/div", "Chaos or Divine"),
                (Some("chaos"), "c", "Chaos Orb"),
                (Some("divine"), "div", "Divine Orb"),
                (None, "Any", "Any currency"),
            ]
        );
        assert_eq!(
            price_currency_segments(Game::Poe2),
            &[
                (None, "Any", "Any currency"),
                (Some("exalted_divine"), "ex/div", "Exalted or Divine"),
                (Some("exalted"), "ex", "Exalted Orb"),
                (Some("chaos"), "c", "Chaos Orb"),
                (Some("divine"), "div", "Divine Orb"),
            ]
        );
    }

    fn mk_test_listing(
        id: &str,
        amt: f64,
        cur: &str,
        norm: Option<f64>,
        outlier: bool,
    ) -> TradeListing {
        TradeListing {
            id: id.to_owned(),
            price_amount: amt,
            price_currency: cur.to_owned(),
            normalized_base: norm,
            seller_account: format!("seller_{id}"),
            seller_listing_count: 1,
            indexed_at: 100,
            age_label: "5m".to_owned(),
            item_level: Some(84),
            links: 0,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: ListingEquipmentStats::default(),
            suspect_outlier: outlier,
        }
    }

    fn mk_test_summary(
        listings: Vec<TradeListing>,
        median_base: Option<f64>,
        min_clean_base: Option<f64>,
        max_clean_base: Option<f64>,
        native: Option<(f64, &str)>,
    ) -> ListingSummary {
        ListingSummary {
            total: listings.len() as u64,
            query_id: "q".to_owned(),
            trade_url: String::new(),
            remaining_ids: Vec::new(),
            listings,
            median_base,
            native_median_amount: native.map(|(a, _)| a),
            native_median_currency: native.map(|(_, s)| s.to_owned()),
            min_clean_base,
            max_clean_base,
            histogram: Vec::new(),
        }
    }

    #[test]
    fn hideout_travel_state_transitions_dedupe_isolate_rows_and_guard_epoch_and_seq() {
        let mut st = HideoutTravelState::default();
        let idle_auth = hideout_button_meta(&st, "a", true);
        assert_eq!(idle_auth.label, "Hideout");
        assert_eq!(idle_auth.glyph, GlyphKind::Hideout);
        assert_eq!(idle_auth.tooltip, "Travel to seller's hideout");
        assert!(
            hideout_button_meta(&st, "a", false)
                .tooltip
                .contains("POESESSID")
        );

        // Duplicate clicks while row A is in flight are ignored; row B runs independently.
        let (first_ep, first_seq) = st.begin("a").expect("first begin succeeds");
        assert!(st.begin("a").is_none());
        assert_eq!(st.last_announcement(), "Sending hideout travel request.");
        let (other_ep, other_seq) = st.begin("b").expect("row b starts independently");
        assert_eq!(first_ep, other_ep);
        assert!(hideout_button_meta(&st, "a", true).sending);
        assert_eq!(hideout_button_meta(&st, "a", true).label, "Sending…");
        assert!(hideout_button_meta(&st, "b", true).sending);

        // Finishing row B leaves row A still sending; error on A leaves B's Sent intact.
        assert!(st.finish(other_ep, other_seq, "b", HideoutOutcome::Sent));
        assert!(hideout_button_meta(&st, "a", true).sending);
        assert!(hideout_button_meta(&st, "b", true).sent);

        assert!(st.finish(
            first_ep,
            first_seq,
            "a",
            HideoutOutcome::Error("Item sold".to_owned())
        ));
        let err_a = hideout_button_meta(&st, "a", true);
        assert_eq!(err_a.label, "Failed");
        assert_eq!(err_a.glyph, GlyphKind::Warn);
        assert_eq!(err_a.error.as_deref(), Some("Item sold"));
        assert!(hideout_button_meta(&st, "b", true).sent);

        // Stale TTL timer from first_seq cannot clear a newer retry outcome on row A.
        let (retry_ep, retry_seq) = st.begin("a").expect("retry after finish succeeds");
        assert!(st.finish(retry_ep, retry_seq, "a", HideoutOutcome::Sent));
        assert!(!st.clear_if_matching(first_ep, first_seq, "a"));
        assert!(hideout_button_meta(&st, "a", true).sent);
        assert!(st.clear_if_matching(retry_ep, retry_seq, "a"));
        assert!(!hideout_button_meta(&st, "a", true).sent);

        // Reset advances epoch so stale in-flight completions are discarded.
        let (old_ep, old_seq) = st.begin("c").expect("row c starts");
        st.reset();
        assert!(!st.is_sending("c"));
        assert!(st.outcome("b").is_none());
        assert_eq!(st.last_announcement(), "");
        assert!(!st.finish(old_ep, old_seq, "c", HideoutOutcome::Sent));
        assert!(st.outcome("c").is_none());
    }

    #[test]
    fn scales_signed_dual_prices_at_divine_threshold() {
        assert_eq!(
            scale_signed_dual_price(45.0, "c", Some(150.0)),
            (45.0, "c".to_owned())
        );
        assert_eq!(
            scale_signed_dual_price(-300.0, "c", Some(150.0)),
            (-2.0, "div".to_owned())
        );
        assert_eq!(
            scale_signed_dual_price(135.0, "c", Some(150.0)),
            (0.9, "div".to_owned())
        );
        assert_eq!(
            scale_signed_dual_price(134.9, "c", Some(150.0)),
            (134.9, "c".to_owned())
        );
        for bad_rate in [Some(0.0), Some(-10.0), Some(f64::NAN), None] {
            assert_eq!(
                scale_signed_dual_price(500.0, "c", bad_rate),
                (500.0, "c".to_owned())
            );
        }
    }

    #[test]
    fn glance_empty_status_distinguishes_queued_unsearched_zero_and_unpriced_results() {
        assert_eq!(glance_empty_status(false, Some(3), None), "Queued 3s…");
        assert_eq!(glance_empty_status(true, Some(2), Some(0)), "Queued 2s…");
        assert_eq!(glance_empty_status(true, None, None), "Searching…");
        assert_eq!(glance_empty_status(true, None, Some(0)), "Searching…");
        assert_eq!(glance_empty_status(false, None, None), "Ready to search");
        assert_eq!(glance_empty_status(false, None, Some(0)), "No listings");
        assert_eq!(
            glance_empty_status(false, None, Some(12)),
            "No priced listings"
        );
    }

    #[test]
    fn mod_list_layout_tracks_toggleable_and_tier_columns() {
        let mk = |stat_id: Option<&str>, kind: ModKind, tier_badge: &str| ModFilter {
            id: 0,
            stat_id: stat_id.map(str::to_owned),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "+40 to maximum Life".to_owned(),
            kind,
            tier_badge: tier_badge.to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(40.0),
            enabled: false,
            min: None,
            max: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        };

        // Empty catalog with an implicit + explicit rows: no checkbox gutter, shared tier column.
        let unmapped_mixed = vec![
            mk(None, ModKind::Implicit, "I"),
            mk(None, ModKind::Explicit, "E"),
        ];
        assert_eq!(
            mod_list_layout(&unmapped_mixed),
            ModListLayout {
                has_toggleable: false,
                has_tier_column: true,
            }
        );

        // Plain mapped explicit rows without tier headers: checkbox column, no tier gutter.
        let plain_mapped = vec![
            mk(Some("explicit.stat_1"), ModKind::Explicit, "E"),
            mk(Some("explicit.stat_2"), ModKind::Explicit, "E"),
        ];
        assert_eq!(
            mod_list_layout(&plain_mapped),
            ModListLayout {
                has_toggleable: true,
                has_tier_column: false,
            }
        );
    }

    #[test]
    fn mod_semantic_classes_and_implicit_section_match_anodized_hairline() {
        assert_eq!(rarity_text_class(ItemRarity::Rare), "text-rare-text");
        assert_eq!(rarity_text_class(ItemRarity::Unique), "text-unique-text");
        assert_eq!(rarity_text_class(ItemRarity::Magic), "text-magic-text");
        assert_eq!(
            rarity_text_class(ItemRarity::Currency),
            "text-currency-text"
        );
        assert_eq!(
            rarity_text_class(ItemRarity::DivinationCard),
            "text-currency-text"
        );
        assert_eq!(rarity_text_class(ItemRarity::Gem), "text-gem-text");
        assert_eq!(rarity_text_class(ItemRarity::Normal), "text-normal");
        assert_eq!(rarity_text_class(ItemRarity::Quest), "text-normal");
        assert!(is_implicit_section_mod(ModKind::Implicit));
        assert!(is_implicit_section_mod(ModKind::Enchant));
        assert!(!is_implicit_section_mod(ModKind::Explicit));
        assert!(!is_implicit_section_mod(ModKind::Fractured));
        assert!(!is_implicit_section_mod(ModKind::Crafted));

        assert_eq!(
            mod_semantic_classes(ModKind::Fractured, false, true, false),
            ("text-mod-fractured font-medium", "text-mod-fractured")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Fractured, false, false, false),
            ("text-mod-fractured font-medium", "text-mod-fractured")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Crafted, false, true, false),
            ("text-mod-crafted font-medium", "text-mod-crafted")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Crafted, false, false, false),
            ("text-mod-crafted font-medium", "text-mod-crafted")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Implicit, false, true, false),
            ("text-mod-implicit", "text-mod-implicit")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Implicit, true, true, false),
            ("text-mod-implicit", "text-value")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Implicit, false, false, false),
            ("text-mod-implicit", "text-mod-implicit")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Enchant, false, false, false),
            ("text-mod-implicit", "text-mod-implicit")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Explicit, false, true, false),
            ("", "text-body")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Explicit, true, true, false),
            ("", "text-value")
        );
        assert_eq!(
            mod_semantic_classes(ModKind::Explicit, false, false, false),
            ("", "text-faint")
        );
        for extra_kind in [ModKind::Rune, ModKind::Desecrated, ModKind::Scourge] {
            assert_eq!(
                mod_semantic_classes(extra_kind, false, true, false),
                ("", "text-body")
            );
            assert_eq!(
                mod_semantic_classes(extra_kind, true, true, false),
                ("", "text-value")
            );
            assert_eq!(
                mod_semantic_classes(extra_kind, false, false, false),
                ("", "text-faint")
            );
        }
        for danger_kind in [ModKind::Explicit, ModKind::Fractured, ModKind::Crafted] {
            assert_eq!(
                mod_semantic_classes(danger_kind, false, true, true),
                (
                    "text-corrupted-text font-medium",
                    "text-corrupted-text font-medium"
                )
            );
        }
    }

    #[test]
    fn compact_mod_folding_preserves_all_enabled_mods_and_stable_order() {
        let mk_mod = |id: usize, enabled: bool| ModFilter {
            id,
            stat_id: Some(format!("stat_{id}")),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: format!("Mod {id}"),
            kind: ModKind::Explicit,
            tier_badge: "T1".to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(10.0),
            enabled,
            min: None,
            max: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        };
        let mods = vec![
            mk_mod(0, false),
            mk_mod(1, false),
            mk_mod(2, true),
            mk_mod(3, false),
            mk_mod(4, false),
            mk_mod(5, true),
            mk_mod(6, false),
            mk_mod(7, true),
        ];
        let indices: Vec<usize> = (0..mods.len()).collect();
        let empty = HashSet::new();
        // 3 enabled mods -> keep all 3 enabled + 2 earliest unchecked = 5 visible, 3 folded.
        let (vis, hidden) = select_compact_mod_rows(&indices, &mods, &empty, false);
        assert_eq!(vis, vec![0, 1, 2, 5, 7]);
        assert_eq!(hidden, 3);

        // Unchecking a visible mod (pinned_visible) keeps it in place instead of teleporting rows.
        let mut after_uncheck = mods.clone();
        after_uncheck[7].enabled = false;
        let pinned: HashSet<usize> = [7].into_iter().collect();
        let (vis_pin, hidden_pin) =
            select_compact_mod_rows(&indices, &after_uncheck, &pinned, false);
        assert_eq!(vis_pin, vec![0, 1, 2, 5, 7]);
        assert_eq!(hidden_pin, 3);

        // Expanded shows all 8 rows with 0 folded.
        let (vis_exp, hidden_exp) = select_compact_mod_rows(&indices, &mods, &empty, true);
        assert_eq!(vis_exp, indices);
        assert_eq!(hidden_exp, 0);

        // When 6 mods are enabled, keep ALL 6 enabled mods visible and fold only unchecked mods.
        let mostly_enabled: Vec<ModFilter> = (0..8).map(|i| mk_mod(i, i < 6)).collect();
        let (vis6, hidden6) = select_compact_mod_rows(&indices, &mostly_enabled, &empty, false);
        assert_eq!(vis6, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(hidden6, 2);
    }

    #[test]
    fn histogram_tooltips_and_mid_label_share_divine_threshold_and_units() {
        assert_eq!(
            format_histogram_range_tooltip(300.0, 375.0, 4, "c", Some(150.0)),
            "2–2.5 div: 4 listings"
        );
        assert_eq!(
            format_histogram_range_tooltip(40.0, 55.0, 1, "c", Some(150.0)),
            "40–55 c: 1 listing"
        );
        let div_sum = mk_test_summary(
            vec![
                mk_test_listing("1", 1.8, "divine", Some(270.0), false),
                mk_test_listing("2", 2.0, "divine", Some(300.0), false),
                mk_test_listing("3", 2.4, "divine", Some(360.0), false),
                mk_test_listing("4", 2.5, "divine", Some(375.0), false),
                mk_test_listing("5", 3.0, "divine", Some(450.0), false),
            ],
            Some(360.0),
            Some(270.0),
            Some(450.0),
            None,
        );
        let (mid, tip) = format_histogram_mid_label(&div_sum, "c", Some(150.0)).unwrap();
        assert_eq!(mid, "Mid 2–2.5 div");
        assert_eq!(tip, "IQR (p25–p75): 2–2.5 div");
    }

    #[test]
    fn item_meta_specs_includes_map_tier_gem_parity_and_compact_affix_slash() {
        let map_item = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Maps
Rarity: Rare
Grim Atoll
Strand Map
--------
Map Tier: 16
--------
Item Level: 83
--------
Corrupted
",
        )
        .unwrap();
        let (stats, flags) = item_meta_specs_split(&map_item);
        assert_eq!(
            stats.into_iter().map(|(s, _)| s).collect::<Vec<_>>(),
            vec!["T16", "iLvl 83"]
        );
        assert_eq!(
            flags.into_iter().map(|(s, _)| s).collect::<Vec<_>>(),
            vec!["Corrupted"]
        );

        let gem_item = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Awakened Multistrike Support
--------
Level: 5
Quality: +20% (augmented)
--------
Corrupted
",
        )
        .unwrap();
        let (gem_stats, gem_flags) = item_meta_specs_split(&gem_item);
        assert_eq!(
            gem_stats.into_iter().map(|(s, _)| s).collect::<Vec<_>>(),
            vec!["Lv5", "Q+20%"]
        );
        assert_eq!(
            gem_flags.into_iter().map(|(s, _)| s).collect::<Vec<_>>(),
            vec!["Corrupted"]
        );

        let imbued_gem = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Arc
--------
Level: 20 (Max)
Quality: +20% (augmented)
--------
Supported by Level 1 Returning Projectiles (enchant)
--------
Corrupted
",
        )
        .unwrap();
        let (imbued_stats, imbued_flags) = item_meta_specs_split(&imbued_gem);
        assert_eq!(
            imbued_stats.into_iter().map(|(s, _)| s).collect::<Vec<_>>(),
            vec!["Lv20", "Q+20%"]
        );
        assert_eq!(
            imbued_flags.into_iter().map(|(s, _)| s).collect::<Vec<_>>(),
            vec!["Imbued: Returning Projectiles", "Corrupted"]
        );

        let flat_spark = compute_sparkline(&[Some(50.0), Some(50.0), Some(50.0)], 72.0, 24.0, None);
        assert_eq!(flat_spark.start_y, Some(12.0));
        assert_eq!(flat_spark.terminal_dot, Some((69.0, 12.0)));
        assert_eq!(flat_spark.trend, SparkTrend::Flat);

        let synced_spark = compute_sparkline(&[Some(50.0), Some(50.0)], 72.0, 24.0, Some(-0.08));
        assert_eq!(synced_spark.trend, SparkTrend::Down);
    }

    #[test]
    fn mod_step_multiplier_unifies_keyboard_and_wheel_modifiers() {
        assert_eq!(mod_step_multiplier(false, false), 1.0);
        assert_eq!(mod_step_multiplier(false, true), 5.0);
        assert_eq!(mod_step_multiplier(true, false), 10.0);
        assert_eq!(mod_step_multiplier(true, true), 10.0);
        // Shift+wheel on Windows Chromium reports horizontal deltaX with deltaY == 0.
        assert_eq!(resolve_wheel_step_delta(0.0, -100.0, false), Some(-100.0));
        assert_eq!(resolve_wheel_step_delta(-100.0, 0.0, false), None);
        assert_eq!(resolve_wheel_step_delta(-100.0, 0.0, true), Some(-100.0));
        assert_eq!(resolve_wheel_step_delta(0.0, 0.0, true), None);
    }

    #[test]
    fn filter_change_kind_debounce_and_rare_triage_specs_cover_armour_evasion_and_tiers() {
        assert_eq!(FilterChangeKind::Immediate.debounce_ms(), Some(0));
        assert_eq!(FilterChangeKind::Toggle.debounce_ms(), Some(900));
        assert_eq!(FilterChangeKind::NumericEdit.debounce_ms(), Some(750));
        assert_eq!(FilterChangeKind::Manual.debounce_ms(), None);

        let rare_chest = avarum_core::item_parser::parse_item_text(
            "\
Item Class: Body Armours
Rarity: Rare
Fate Shell
Conquest Lamellar
--------
Armour: 1420 (augmented)
Evasion Rating: 980 (augmented)
--------
Item Level: 86
--------
{ Prefix Modifier \"Impregnable\" (Tier: 1) }
105(101-110)% increased Armour and Evasion
+24(20-26) to maximum Life
{ Prefix Modifier \"Prime\" (Tier: 1) }
+124(120-129) to maximum Life
{ Suffix Modifier \"of the Tempest\" (Tier: 2) }
+43(42-45)% to Lightning Resistance
{ Suffix Modifier \"of Craft\" (Tier: 1) }
+36(31-36)% to Fire Resistance (crafted)
",
        )
        .unwrap();
        // Hybrid prefix counts once as T1, crafted mod is excluded from rolled high-tier summary.
        assert_eq!(count_rare_high_tiers(&rare_chest), (2, 1));
        let (stats, _flags) = item_meta_specs_split(&rare_chest);
        let labels: Vec<String> = stats.into_iter().map(|(l, _)| l).collect();
        assert_eq!(
            labels,
            vec!["iLvl 86", "1420 AR", "980 EV", "2P/2S", "2× T1", "1× T2"]
        );
    }

    #[test]
    fn compute_newly_revealed_rows_snapshots_only_previously_hidden_indices() {
        let make_mod = |idx: usize, enabled: bool| ModFilter {
            id: idx,
            label: format!("Mod {idx}"),
            kind: ModKind::Explicit,
            tier_badge: String::new(),
            stat_id: Some(format!("explicit.stat_{idx}")),
            alt_stat_ids: Vec::new(),
            option_id: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
            enabled,
            min: None,
            max: None,
            rolled_value: None,
            roll_range: None,
            roll_percentile: None,
        };
        let mods = vec![
            make_mod(0, false),
            make_mod(1, true),
            make_mod(2, false),
            make_mod(3, false),
            make_mod(4, true),
            make_mod(5, false),
        ];
        let all: Vec<usize> = (0..mods.len()).collect();
        let pinned = HashSet::new();

        // Collapsed with limit 3 keeps enabled (1, 4) + first unchecked (0).
        let (vis_c, hidden_c) = select_compact_rows_with_limit(&all, &mods, &pinned, false, 3);
        assert_eq!(vis_c, vec![0, 1, 4]);
        assert_eq!(hidden_c, 3);

        // Expanding snapshots only the previously hidden rows (2, 3, 5) so already-mounted
        // rows (1, 4) never replay reveal animations if "Clear" unchecks them while expanded.
        let revealed = compute_newly_revealed_rows(&all, &vis_c);
        assert_eq!(revealed, HashSet::from([2, 3, 5]));
        assert!(!revealed.contains(&1));
        assert!(!revealed.contains(&4));
    }

    #[test]
    fn poe2_upgrade_helpers_format_materials_scale_dual_price_and_summarize_sockets() {
        let est = Poe2UpgradeEstimate {
            preset: WhatIfPreset::Poe2ArtificerIronRunes,
            rune_tier: IronRuneTier::Greater,
            materials: vec![
                avarum_core::trade_query::Poe2UpgradeMaterial {
                    name: "Artificer's Orb".to_owned(),
                    count: 2,
                    unit_cost_base: 8.0,
                    total_cost_base: 16.0,
                },
                avarum_core::trade_query::Poe2UpgradeMaterial {
                    name: "Greater Iron Rune".to_owned(),
                    count: 2,
                    unit_cost_base: 12.0,
                    total_cost_base: 24.0,
                },
            ],
            total_cost_base: 40.0,
            total_cost_div: Some(0.4),
            base_unit: "ex".to_owned(),
        };
        assert_eq!(
            format_poe2_upgrade_materials(&est),
            "2× Artificer's Orb · 2× Greater Iron Rune"
        );
        assert_eq!(
            scale_dual_price(40.0, "ex", Some(100.0)),
            (40.0, "ex".to_owned())
        );
        assert_eq!(
            scale_dual_price(95.0, "ex", Some(100.0)),
            (0.95, "div".to_owned())
        );

        let body = avarum_core::item_parser::parse_item_text(
            "Item Class: Body Armours\nRarity: Rare\nDread Shroud\nExpert Hexer's Robe\n--------\nEnergy Shield: 400\n--------\nItem Level: 82\n",
        )
        .unwrap();
        let mut f = avarum_core::trade_query::build_smart_filters(
            &body,
            &avarum_core::trade_query::StatIndex::default(),
            Game::Poe2,
            85,
        );
        f.min_sockets = Some(2);
        assert!(summarize_property_filters(&f).contains("2S"));
        f.min_sockets = None;
        f.min_gem_sockets = Some(5);
        assert!(summarize_property_filters(&f).contains("5S"));

        let sanctified = avarum_core::item_parser::parse_item_text(
            "Item Class: Rings\nRarity: Rare\nTest Band\nGold Ring\n--------\nItem Level: 82\n--------\nSanctified",
        )
        .unwrap();
        let (_stats, sanc_flags) = item_meta_specs_split(&sanctified);
        assert!(sanc_flags.iter().any(|(lbl, _)| lbl == "Sanctified"));
    }

    #[test]
    fn unid_header_flag_probability_formatting_and_property_summary() {
        let unid_unique = avarum_core::item_parser::parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 86\n--------\nUnidentified",
        )
        .unwrap();
        let (_stats, flags) = item_meta_specs_split(&unid_unique);
        assert!(flags.iter().any(|(lbl, _)| lbl == "Unidentified"));

        let mut f = avarum_core::trade_query::build_smart_filters(
            &unid_unique,
            &avarum_core::trade_query::StatIndex::default(),
            Game::Poe1,
            85,
        );
        assert!(summarize_property_filters(&f).contains("Unid"));
        f.identified = Some(true);
        assert!(summarize_property_filters(&f).contains("Identified"));

        assert_eq!(format_ev_probability(0.005), "0.5%");
        assert_eq!(format_ev_probability(0.025), "2.5%");
        assert_eq!(format_ev_probability(0.30), "30%");
    }

    #[test]
    fn histogram_bar_height_keeps_zero_count_bins_at_1px_baseline() {
        assert!((histogram_bar_height(0, 10, 44.0) - 1.0).abs() < f64::EPSILON);
        assert!((histogram_bar_height(0, 1, 30.0) - 1.0).abs() < f64::EPSILON);
        // Tiny non-zero bin respects the 3px populated floor.
        assert!((histogram_bar_height(1, 100, 44.0) - 3.0).abs() < f64::EPSILON);
        // Max bin fills the full chart height.
        assert!((histogram_bar_height(10, 10, 44.0) - 44.0).abs() < f64::EPSILON);
    }

    #[test]
    fn mod_numeric_well_parses_decimal_comma_and_reverts_typos_non_destructively() {
        assert_eq!(parse_opt_f64("1,5"), Some(1.5));
        assert_eq!(parse_opt_f64("-1,5"), Some(-1.5));
        assert_eq!(parse_opt_f64("0,25"), Some(0.25));
        assert_eq!(parse_opt_f64("10,"), Some(10.0));
        assert_eq!(parse_opt_f64(",5"), Some(0.5));
        assert_eq!(parse_opt_f64("1,000"), None);
        assert_eq!(parse_opt_f64("1,2,3"), None);
        assert_eq!(parse_opt_f64("80+"), None);
        assert_eq!(parse_opt_f64("NaN"), None);

        assert!(!is_unparseable_mod_draft(""));
        assert!(!is_unparseable_mod_draft("-"));
        assert!(!is_unparseable_mod_draft("1,5"));
        assert!(is_unparseable_mod_draft("80+"));
        assert!(is_unparseable_mod_draft("1,000"));

        assert!(can_submit_mod_well_draft(""));
        assert!(can_submit_mod_well_draft("   "));
        assert!(can_submit_mod_well_draft("1,5"));
        assert!(!can_submit_mod_well_draft("-"));
        assert!(!can_submit_mod_well_draft("80+"));
        assert!(!can_submit_mod_well_draft("1,000"));

        // Non-empty typo reverts to last committed value without emitting None.
        assert_eq!(
            resolve_mod_well_blur("80+", Some(75.0)),
            (Some(75.0), "75".to_owned(), false)
        );
        // Decimal comma commits and formats with dot decimal.
        assert_eq!(
            resolve_mod_well_blur("1,5", Some(1.0)),
            (Some(1.5), "1.5".to_owned(), true)
        );
        // Empty draft explicitly clears the bound to None.
        assert_eq!(
            resolve_mod_well_blur("   ", Some(75.0)),
            (None, String::new(), true)
        );
        assert_eq!(
            resolve_mod_well_blur("", None),
            (None, String::new(), false)
        );
    }

    #[test]
    fn listing_spec_badges_format_and_join_for_specs_column() {
        let listing = TradeListing {
            id: "l1".to_owned(),
            seller_account: "Exile".to_owned(),
            seller_listing_count: 1,
            price_amount: 5.0,
            price_currency: "divine".to_owned(),
            normalized_base: Some(750.0),
            indexed_at: 0,
            age_label: "4m".to_owned(),
            item_level: Some(86),
            links: 6,
            corrupted: true,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            suspect_outlier: false,
            equipment: ListingEquipmentStats {
                energy_shield: Some(312),
                ..ListingEquipmentStats::default()
            },
        };
        let badges = format_listing_spec_badges(&listing);
        assert_eq!(
            format_listing_specs_tooltip(&badges),
            "6L · 312 ES · Corr · i86"
        );
    }

    #[test]
    fn default_histogram_inspect_index_prefers_median_then_peak() {
        let buckets = vec![
            HistogramBucket {
                min_base: 10.0,
                max_base: 20.0,
                count: 2,
            },
            HistogramBucket {
                min_base: 20.0,
                max_base: 30.0,
                count: 5,
            },
            HistogramBucket {
                min_base: 30.0,
                max_base: 40.0,
                count: 3,
            },
        ];
        assert_eq!(
            default_histogram_inspect_index(&buckets, Some(35.0)),
            Some(2)
        );
        assert_eq!(default_histogram_inspect_index(&buckets, None), Some(1));
        assert_eq!(default_histogram_inspect_index(&[], Some(15.0)), None);

        // Ties and all-zero buckets pick the leftmost bucket (index 0).
        let tied = vec![
            HistogramBucket {
                min_base: 10.0,
                max_base: 20.0,
                count: 4,
            },
            HistogramBucket {
                min_base: 20.0,
                max_base: 30.0,
                count: 4,
            },
        ];
        assert_eq!(default_histogram_inspect_index(&tied, None), Some(0));

        let zeros = vec![
            HistogramBucket {
                min_base: 10.0,
                max_base: 20.0,
                count: 0,
            },
            HistogramBucket {
                min_base: 20.0,
                max_base: 30.0,
                count: 0,
            },
        ];
        assert_eq!(default_histogram_inspect_index(&zeros, None), Some(0));

        // Boundary median equal to both b[0].max_base and b[1].min_base selects a single bucket.
        assert_eq!(histogram_median_bucket_index(&tied, Some(20.0)), Some(0));
    }

    #[test]
    fn merge_and_renormalize_listings_renormalizes_page_one_when_price_index_arrives() {
        let now = 1_700_000_300;
        let mk = |id: &str, amt: f64, norm: Option<f64>| avarum_core::trade_query::TradeListing {
            id: id.to_owned(),
            price_amount: amt,
            price_currency: "divine".to_owned(),
            normalized_base: norm,
            seller_account: format!("seller-{id}"),
            seller_listing_count: 1,
            indexed_at: now - 300,
            age_label: "5m".to_owned(),
            item_level: Some(84),
            links: 0,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: avarum_core::trade_query::ListingEquipmentStats::default(),
            suspect_outlier: false,
        };
        let page1 = vec![mk("p1-a", 2.0, None), mk("p1-b", 2.0, None)];
        let page2 = vec![mk("p2-a", 3.0, Some(450.0)), mk("p2-b", 3.0, Some(450.0))];
        let idx = avarum_core::price_check::PriceIndexLookup::from_response(
            avarum_core::price_check::PriceIndexResponse {
                game: Game::Poe1,
                league: "Mirage".to_owned(),
                base_unit: "c".to_owned(),
                divine_rate: Some(150.0),
                exalted_rate: Some(15.0),
                exchange_updated_at: Some(now),
                ninja_updated_at: Some(now),
                entries: Vec::new(),
            },
        );
        let summary = merge_and_renormalize_listings(
            page1,
            page2,
            Game::Poe1,
            Some(&idx),
            None,
            4,
            "q1".to_owned(),
            "https://example.com".to_owned(),
            Vec::new(),
            now,
        );
        // Page 1 (300c, 300c) + Page 2 (450c, 450c) -> median 375c (not 450c from dropping page 1!).
        assert_eq!(summary.median_base, Some(375.0));
        assert_eq!(summary.listings.len(), 4);
    }

    #[test]
    fn estimate_mouse_row_top_subtracts_element_offset_and_clamps() {
        assert!((estimate_mouse_row_top(140.0, 12.0) - 128.0).abs() < f64::EPSILON);
        assert!((estimate_mouse_row_top(5.0, 20.0) - 0.0).abs() < f64::EPSILON);
        assert!((estimate_mouse_row_top(f64::NAN, 10.0) - 0.0).abs() < f64::EPSILON);
        assert!((estimate_mouse_row_top(100.0, f64::INFINITY) - 100.0).abs() < f64::EPSILON);
        assert!((estimate_mouse_row_top(100.0, 96.0) - 100.0).abs() < f64::EPSILON);
    }

    #[test]
    fn exceptional_item_meta_specs_and_property_summary_surface_sockets_and_quality() {
        let sword = avarum_core::item_parser::parse_item_text(
            "Item Class: Two Hand Swords\nRarity: Normal\nExceptional Holy Longsword\n--------\nSockets: S S S \n--------\nItem Level: 82",
        )
        .unwrap();
        let (stats, flags) = item_meta_specs_split(&sword);
        assert!(stats.contains(&("3S".to_owned(), "text-value font-medium")));
        assert!(!flags.iter().any(|(label, _)| label == "Exceptional"));

        let rare_over_q = avarum_core::item_parser::parse_item_text(
            "Item Class: Two Hand Swords\nRarity: Rare\nDoom Edge\nExceptional Holy Longsword\n--------\nQuality: +24% (augmented)\n--------\nItem Level: 82",
        )
        .unwrap();
        let (rare_stats, rare_flags) = item_meta_specs_split(&rare_over_q);
        assert!(rare_stats.contains(&("Q+24%".to_owned(), "text-value font-medium")));
        assert!(rare_flags.contains(&("Exceptional".to_owned(), "text-value font-medium")));

        let idx = avarum_core::trade_query::StatIndex::from_catalog(
            &avarum_core::price_check::TradeCatalogResponse {
                game: Game::Poe2,
                updated_at: None,
                stats: Vec::new(),
                items: Vec::new(),
                currencies: Vec::new(),
            },
        );
        let mut filters = avarum_core::trade_query::build_smart_filters(
            &sword,
            &idx,
            Game::Poe2,
            DEFAULT_ROLL_TOLERANCE_PCT,
        );
        filters.min_quality = Some(24);
        let summary = summarize_property_filters(&filters);
        assert!(summary.contains("3S"), "summary={summary}");
        assert!(summary.contains("Q ≥ 24%"), "summary={summary}");
    }

    #[test]
    fn active_regular_mod_count_excludes_pseudos_while_clear_resets_both() {
        let mk = |id: usize, is_pseudo: bool, enabled: bool| ModFilter {
            id,
            stat_id: Some(format!("stat_{id}")),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: format!("Mod {id}"),
            kind: avarum_core::item_parser::ModKind::Explicit,
            tier_badge: if is_pseudo { "PS" } else { "P1" }.to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(10.0),
            enabled,
            min: Some(8.0),
            max: None,
            is_pseudo,
            weighted_terms: Vec::new(),
        };

        let helmet = avarum_core::item_parser::parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nRage Veil\nGuardian Greathelm\n--------\nItem Level: 82",
        )
        .unwrap();
        let idx = avarum_core::trade_query::StatIndex::from_catalog(
            &avarum_core::price_check::TradeCatalogResponse {
                game: Game::Poe2,
                updated_at: None,
                stats: Vec::new(),
                items: Vec::new(),
                currencies: Vec::new(),
            },
        );
        let mut filters = avarum_core::trade_query::build_smart_filters(
            &helmet,
            &idx,
            Game::Poe2,
            DEFAULT_ROLL_TOLERANCE_PCT,
        );
        filters.mods = vec![
            mk(0, true, true),
            mk(1, true, true),
            mk(2, false, false),
            mk(3, false, false),
        ];
        assert_eq!(active_regular_mod_count(&filters.mods), 0);
        assert!(filters.mods.iter().any(|m| m.enabled));

        filters.mods[2].enabled = true;
        assert_eq!(active_regular_mod_count(&filters.mods), 1);

        let cleared = clear_all_mod_filters(&filters);
        assert_eq!(active_regular_mod_count(&cleared.mods), 0);
        assert!(cleared.mods.iter().all(|m| !m.enabled));
    }

    #[test]
    fn histogram_nav_target_and_aria_labels_cover_bounds_and_median() {
        assert_eq!(histogram_nav_target(&Key::ArrowLeft, 0, 5), Some(0));
        assert_eq!(histogram_nav_target(&Key::ArrowLeft, 2, 5), Some(1));
        assert_eq!(histogram_nav_target(&Key::ArrowRight, 2, 5), Some(3));
        assert_eq!(histogram_nav_target(&Key::ArrowRight, 4, 5), Some(4));
        assert_eq!(histogram_nav_target(&Key::Home, 3, 5), Some(0));
        assert_eq!(histogram_nav_target(&Key::End, 1, 5), Some(4));
        assert_eq!(histogram_nav_target(&Key::Enter, 1, 5), None);
        assert_eq!(histogram_nav_target(&Key::ArrowRight, 0, 0), None);

        assert_eq!(
            format_histogram_bar_aria_label(2, 6, "2–2.5 div: 4 listings", true),
            "Bucket 3 of 6: 2–2.5 div: 4 listings, median bucket"
        );
        assert_eq!(
            format_histogram_bar_aria_label(0, 6, "1–1.5 div: 1 listing", false),
            "Bucket 1 of 6: 1–1.5 div: 1 listing"
        );
    }
}

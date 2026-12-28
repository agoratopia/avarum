//! Embedded PoE 2 rare craft-state inspector strip for the Price Check
//! Workbench **Mod Lab** (Omen of Whittling, Sinistral/Dextral Omens,
//! Fracturing Orb, Conqueror Bloodvials, and Forgemarks).

use avarum_core::item_parser::{AffixSlot, ModKind};
use avarum_core::poe2_craft_inspector::{
    CraftActionState, CraftActionStep, InspectedAffix, Poe2CraftInspection, Poe2CraftReport,
    ResolvedIlvl, WhittlingTarget,
};
use dioxus::prelude::*;

use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::format_dual_price;

/// Formats a [`ResolvedIlvl`] into a compact tabular badge (`"ilvl 5"`, `"ilvl 11-18"`, or `"ilvl ?"`).
#[must_use]
pub fn format_resolved_ilvl(ilvl: ResolvedIlvl) -> String {
    match ilvl {
        ResolvedIlvl::Exact(exact) => format!("ilvl {exact}"),
        ResolvedIlvl::Ambiguous { min, max } => format!("ilvl {min}–{max}"),
        ResolvedIlvl::Unknown => "ilvl ?".to_owned(),
    }
}

/// Formats a compact slot+tier code for an affix (`"P1"`, `"S7"`, `"P"`, `"S"`).
#[must_use]
pub fn format_affix_code(affix: &InspectedAffix) -> String {
    match affix.tier {
        Some(t) => format!("{}{t}", affix.slot),
        None => affix.slot.to_string(),
    }
}

/// Summarizes the overall [`WhittlingTarget`] for the header chip.
/// Returns `(label, is_warning)`.
#[must_use]
pub fn format_whittling_badge(report: &Poe2CraftReport) -> (String, bool) {
    match &report.whittling {
        WhittlingTarget::NoRemovableAffixes => ("No removable mods".to_owned(), true),
        WhittlingTarget::Deterministic {
            indices,
            required_level,
            tied,
        } => {
            if *tied {
                (
                    format!("Whittle tie · 1/{} · ilvl {required_level}", indices.len()),
                    true,
                )
            } else {
                let name = indices
                    .first()
                    .and_then(|&i| report.affixes.get(i))
                    .map_or("affix", |a| a.name.as_str());
                (format!("Whittle: {name} (ilvl {required_level})"), false)
            }
        }
        WhittlingTarget::Uncertain {
            min_known_level, ..
        } => {
            let suffix = min_known_level.map_or_default(|l| format!(" · min ilvl {l}"));
            (format!("Whittle uncertain{suffix}"), true)
        }
    }
}

/// Embedded PoE 2 rare craft-state inspector rendered inside the Workbench Mod Lab.
#[component]
pub fn Poe2CraftInspectorStrip(
    inspection: Poe2CraftInspection,
    base_unit: String,
    divine_rate: Option<f64>,
    #[props(default = false)] mod_levels_loading: bool,
    on_navigate: EventHandler<MarketNavTarget>,
) -> Element {
    let mut expanded = use_signal(|| true);

    match inspection {
        Poe2CraftInspection::NeedsAdvancedCopy => rsx! {
            div {
                class: "flex items-center justify-between gap-2 rounded-sm border border-line bg-sunken/70 px-3 py-2 text-xs text-muted",
                role: "status",
                div { class: "flex min-w-0 items-center gap-2",
                    Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0 text-warn".to_owned() }
                    span { class: "truncate", "Copy with Ctrl+Alt+C in PoE 2 for affix tiers" }
                }
                span { class: "label-sc shrink-0 text-faint", "Craft Inspector" }
            }
        },
        Poe2CraftInspection::Unmodifiable { reason } => {
            let tone = if reason == "Corrupted" {
                "text-corrupted-text"
            } else {
                "text-warn"
            };
            rsx! {
                div {
                    class: "flex items-center justify-between gap-2 rounded-sm border border-line bg-sunken/70 px-3 py-2 text-xs text-muted",
                    role: "status",
                    div { class: "flex min-w-0 items-center gap-2",
                        Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0 {tone}".to_owned() }
                        span { class: "font-medium {tone}", "{reason}" }
                        span { class: "text-faint", "·" }
                        span { "Unmodifiable" }
                    }
                    span { class: "label-sc shrink-0 text-faint", "Craft Inspector" }
                }
            }
        }
        Poe2CraftInspection::Ready(report) => {
            let is_open = expanded();
            let (badge_text, badge_warn) = format_whittling_badge(&report);
            let slot_summary = format!(
                "P {}/{} · S {}/{}",
                report.prefix_count, report.slot_cap, report.suffix_count, report.slot_cap
            );
            let ilvl_text = report.item_level.map(|lvl| format!("i{lvl}"));
            let whittle_tied = matches!(
                report.whittling,
                WhittlingTarget::Deterministic { tied: true, .. }
            );
            let whittle_uncertain = matches!(report.whittling, WhittlingTarget::Uncertain { .. });

            rsx! {
                section {
                    class: "rounded-sm border border-line bg-sunken/70",
                    "aria-label": "PoE 2 Craft Inspector",
                    div { class: "flex flex-wrap items-center justify-between gap-2 px-3 py-2",
                        button {
                            r#type: "button",
                            class: "flex min-w-0 items-center gap-2 rounded-xs text-left hover:text-value focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                            aria_expanded: "{is_open}",
                            onclick: move |_| expanded.set(!is_open),
                            Glyph {
                                kind: if is_open { GlyphKind::ChevronDown } else { GlyphKind::ChevronRight },
                                size: 12,
                                class: "shrink-0 text-muted".to_owned(),
                            }
                            span { class: "label-sc shrink-0 text-body", "Craft Inspector" }
                            span { class: "nums shrink-0 text-xs text-muted", "{slot_summary}" }
                            if let Some(ilvl) = ilvl_text {
                                span { class: "text-faint/60", "aria-hidden": "true", "·" }
                                span { class: "nums shrink-0 text-xs text-faint", "{ilvl}" }
                            }
                        }
                        div {
                            class: if badge_warn {
                                "tag tag-warn nums inline-flex max-w-full items-center gap-1 text-xs"
                            } else {
                                "nums inline-flex max-w-full items-center gap-1 rounded-sm border border-bronze-edge bg-open px-2 py-0.5 text-xs text-value"
                            },
                            Glyph {
                                kind: if badge_warn { GlyphKind::Warn } else { GlyphKind::Anvil },
                                size: 11,
                                class: "shrink-0".to_owned(),
                            }
                            span { class: "truncate", "{badge_text}" }
                        }
                    }

                    if is_open {
                        div { class: "border-t border-line",
                            if report.catalog_missing {
                                div {
                                    class: "flex items-center gap-2 border-b border-line px-3 py-1.5 text-xs text-warn",
                                    role: "status",
                                    Glyph { kind: GlyphKind::Warn, size: 12, class: "shrink-0".to_owned() }
                                    span {
                                        if mod_levels_loading {
                                            "Loading PoE 2 mod level catalog…"
                                        } else {
                                            "PoE 2 mod level catalog unavailable; Whittling ilvl targets unverified."
                                        }
                                    }
                                }
                            }

                            if !report.affixes.is_empty() {
                                div { class: "px-3 py-2",
                                    div { class: "label-sc mb-1.5 text-faint", "Affix Levels" }
                                    div { class: "divide-y divide-line/60",
                                        for (idx, affix) in report.affixes.iter().enumerate() {
                                            CraftAffixRow {
                                                key: "affix-{idx}",
                                                affix: affix.clone(),
                                                whittle_tied,
                                                whittle_uncertain,
                                            }
                                        }
                                    }
                                }
                            }

                            if !report.actions.is_empty() {
                                div { class: "border-t border-line px-3 py-2",
                                    div { class: "label-sc mb-1.5 text-faint", "Omen & Craft Steps" }
                                    div { class: "divide-y divide-line/60",
                                        for (idx, step) in report.actions.iter().enumerate() {
                                            CraftActionRow {
                                                key: "action-{idx}",
                                                step: step.clone(),
                                                base_unit: base_unit.clone(),
                                                divine_rate,
                                                on_navigate,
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

#[component]
fn CraftAffixRow(affix: InspectedAffix, whittle_tied: bool, whittle_uncertain: bool) -> Element {
    let code = format_affix_code(&affix);
    let ilvl_label = format_resolved_ilvl(affix.ilvl);
    let ilvl_unknown = !matches!(affix.ilvl, ResolvedIlvl::Exact(_));
    let preview = affix.lines.join(" / ");
    let slot_cls = match affix.slot {
        AffixSlot::Prefix => "text-magic-text",
        AffixSlot::Suffix => "text-rare-text",
    };
    let show_sinistral_only =
        affix.slot == AffixSlot::Prefix && affix.slot_whittling_target && !affix.whittling_target;
    let show_dextral_only =
        affix.slot == AffixSlot::Suffix && affix.slot_whittling_target && !affix.whittling_target;

    rsx! {
        div {
            class: "flex items-center justify-between gap-2 py-1 text-xs",
            title: "{preview}",
            div { class: "flex min-w-0 flex-1 items-center gap-1.5",
                span { class: "nums w-6 shrink-0 font-semibold {slot_cls}", "{code}" }
                span { class: "shrink-0 font-medium text-value", "{affix.name}" }
                span { class: "truncate text-muted", "{preview}" }
            }
            div { class: "flex shrink-0 items-center gap-1.5",
                if affix.locked {
                    span { class: "label-sc rounded-sm border border-line-strong bg-open px-1.5 py-0.5 text-muted",
                        "Fractured"
                    }
                } else if affix.kind == ModKind::Desecrated {
                    span { class: "label-sc rounded-sm border border-line bg-open px-1.5 py-0.5 text-muted",
                        "Desecrated"
                    }
                }
                if affix.whittling_target {
                    span {
                        class: "tag tag-warn inline-flex items-center gap-1 text-xs",
                        Glyph { kind: GlyphKind::Warn, size: 11, class: "shrink-0".to_owned() }
                        span {
                            if whittle_uncertain {
                                "Whittle?"
                            } else if whittle_tied {
                                "Whittle · Tie"
                            } else {
                                "Whittle"
                            }
                        }
                    }
                } else if show_sinistral_only {
                    span { class: "label-sc rounded-sm border border-bronze-edge bg-open px-1.5 py-0.5 text-value",
                        "Sinistral"
                    }
                } else if show_dextral_only {
                    span { class: "label-sc rounded-sm border border-bronze-edge bg-open px-1.5 py-0.5 text-value",
                        "Dextral"
                    }
                }
                span {
                    class: if ilvl_unknown {
                        "nums inline-flex items-center gap-1 text-warn"
                    } else {
                        "nums text-muted"
                    },
                    if ilvl_unknown {
                        Glyph { kind: GlyphKind::Warn, size: 10, class: "shrink-0".to_owned() }
                    }
                    span { "{ilvl_label}" }
                }
            }
        }
    }
}

#[component]
fn CraftActionRow(
    step: CraftActionStep,
    base_unit: String,
    divine_rate: Option<f64>,
    on_navigate: EventHandler<MarketNavTarget>,
) -> Element {
    let price_text = step.total_cost_base.map(|cost| {
        let (primary, _) = format_dual_price(cost, &base_unit, divine_rate);
        primary
    });
    let is_warn_state = matches!(
        step.state,
        CraftActionState::Tied | CraftActionState::Uncertain | CraftActionState::Blocked
    );
    let effect_cls = match step.state {
        CraftActionState::Ready => "text-muted",
        CraftActionState::Tied | CraftActionState::Uncertain => "text-warn",
        CraftActionState::Blocked => "text-faint",
    };

    rsx! {
        div { class: "flex items-center justify-between gap-2 py-1.5 text-xs",
            div { class: "flex min-w-0 flex-1 items-center gap-1.5",
                Glyph {
                    kind: if is_warn_state { GlyphKind::Warn } else { GlyphKind::Anvil },
                    size: 11,
                    class: if is_warn_state {
                        "shrink-0 text-warn".to_owned()
                    } else {
                        "shrink-0 text-value".to_owned()
                    },
                }
                span {
                    class: if step.state == CraftActionState::Blocked {
                        "shrink-0 font-medium text-muted"
                    } else {
                        "shrink-0 font-medium text-value"
                    },
                    "{step.label}"
                }
                span { class: "text-faint/60", "aria-hidden": "true", "·" }
                span { class: "truncate {effect_cls}", title: "{step.effect}", "{step.effect}" }
            }
            div { class: "flex shrink-0 items-center gap-1.5",
                if step.thin {
                    span { class: "tag tag-warn inline-flex items-center gap-1 text-xs",
                        Glyph { kind: GlyphKind::Warn, size: 11, class: "shrink-0".to_owned() }
                        span { "Thin" }
                    }
                }
                if let Some(price) = price_text {
                    span {
                        class: "nums font-medium text-body",
                        title: step.cost_detail.as_deref().unwrap_or(""),
                        "{price}"
                    }
                } else {
                    span { class: "nums text-faint", "—" }
                }
                if let Some(mid) = step.market_id {
                    button {
                        r#type: "button",
                        class: "btn-ghost h-7 w-7 shrink-0 p-0",
                        title: "Open in Exchange",
                        "aria-label": "Open {step.label} in Exchange",
                        onclick: move |_| {
                            on_navigate.call(MarketNavTarget {
                                tool: ToolId::Exchange,
                                market_id: Some(mid),
                            });
                        },
                        Glyph { kind: GlyphKind::Chart, size: 12 }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avarum_core::poe2_craft_inspector::{CraftActionKind, Poe2CraftReport};

    #[test]
    fn format_resolved_ilvl_covers_exact_ambiguous_and_unknown() {
        assert_eq!(format_resolved_ilvl(ResolvedIlvl::Exact(5)), "ilvl 5");
        assert_eq!(
            format_resolved_ilvl(ResolvedIlvl::Ambiguous { min: 11, max: 24 }),
            "ilvl 11–24"
        );
        assert_eq!(format_resolved_ilvl(ResolvedIlvl::Unknown), "ilvl ?");
    }

    #[test]
    fn format_whittling_badge_flags_ties_and_uncertainty() {
        let affix = InspectedAffix {
            slot: AffixSlot::Suffix,
            kind: ModKind::Explicit,
            tier: Some(1),
            name: "of the Sun".to_owned(),
            lines: vec!["12% increased Light Radius".to_owned()],
            ilvl: ResolvedIlvl::Exact(5),
            locked: false,
            whittling_target: true,
            slot_whittling_target: true,
        };
        let mut report = Poe2CraftReport {
            item_class: "Rings".to_owned(),
            item_level: Some(82),
            slot_cap: 3,
            prefix_count: 1,
            suffix_count: 1,
            has_fractured: false,
            catalog_missing: false,
            affixes: vec![affix],
            whittling: WhittlingTarget::Deterministic {
                indices: vec![0],
                required_level: 5,
                tied: false,
            },
            whittling_sinistral: WhittlingTarget::NoRemovableAffixes,
            whittling_dextral: WhittlingTarget::Deterministic {
                indices: vec![0],
                required_level: 5,
                tied: false,
            },
            actions: vec![CraftActionStep {
                kind: CraftActionKind::Whittling,
                label: "Whittling".to_owned(),
                effect: "Removes of the Sun (ilvl 5)".to_owned(),
                state: CraftActionState::Ready,
                total_cost_base: Some(328.0),
                cost_detail: None,
                market_id: Some(201),
                thin: false,
            }],
        };

        assert_eq!(
            format_whittling_badge(&report),
            ("Whittle: of the Sun (ilvl 5)".to_owned(), false)
        );

        report.whittling = WhittlingTarget::Deterministic {
            indices: vec![0, 1],
            required_level: 11,
            tied: true,
        };
        assert_eq!(
            format_whittling_badge(&report),
            ("Whittle tie · 1/2 · ilvl 11".to_owned(), true)
        );

        report.whittling = WhittlingTarget::Uncertain {
            candidate_indices: vec![0],
            min_known_level: Some(11),
        };
        assert_eq!(
            format_whittling_badge(&report),
            ("Whittle uncertain · min ilvl 11".to_owned(), true)
        );
    }
}

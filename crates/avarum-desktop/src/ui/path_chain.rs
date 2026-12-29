//! Shared multi-hop path presentation primitives for Loops and Router boards
//! and detail-pane leg cards.

use avarum_core::loops::{LoopLeg, LoopLegKind, LoopRow};
use avarum_core::router::RouteOption;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{is_unnamed_path, short_metadata_path};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::ItemIcon;

/// Visual emphasis role for one item node in a multi-hop path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathHopRole {
    /// Starting anchor of a loop or endpoint of a direct 1-leg route.
    Anchor,
    /// Shared start or end item on a multi-leg router path.
    Endpoint,
    /// Intermediate hop along a multi-leg loop or router path.
    Intermediate,
}

/// One resolved item hop rendered inside a [`PathChain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathHop {
    /// Display name (shortened when the raw name is an unresolved `Metadata/...` path).
    pub name: String,
    /// Full unshortened item name exposed in hover tooltips.
    pub full_name: String,
    /// Resolved icon URL when available from the API client.
    pub icon: Option<String>,
    /// Visual emphasis role for this node.
    pub role: PathHopRole,
}

/// Structured multi-hop sequence rendered in Loops and Router board rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSequence {
    /// Ordered hops to render left-to-right.
    pub hops: Vec<PathHop>,
    /// Whether the final leg closes back to `hops[0]` (omits the duplicate trailing anchor).
    pub closes_to_anchor: bool,
}

/// Returns a readable display label for an item name, shortening unresolved
/// `Metadata/...` paths while preserving normal item names.
pub fn display_hop_name(name: &str) -> String {
    if is_unnamed_path(name) {
        short_metadata_path(name)
    } else {
        name.to_owned()
    }
}

/// Resolves `(from_icon, to_icon)` filenames from a `LoopLeg`'s attached exchange market.
pub fn loop_leg_icons(leg: &LoopLeg) -> (Option<&str>, Option<&str>) {
    let Some(market) = leg.market.as_ref() else {
        return (None, None);
    };
    let item_icon = market.item_icon.as_deref().filter(|s| !s.is_empty());
    let pricing_icon = market.pricing_icon.as_deref().filter(|s| !s.is_empty());

    let resolve_path = |path: &str, is_from: bool| -> Option<&str> {
        if path == market.orientation.item {
            item_icon
        } else if path == market.orientation.pricing {
            pricing_icon
        } else {
            match (leg.kind, is_from) {
                (LoopLegKind::Buy, true) | (LoopLegKind::Sell, false) => pricing_icon,
                (LoopLegKind::Buy, false) | (LoopLegKind::Sell, true) => item_icon,
                _ => None,
            }
        }
    };

    (resolve_path(&leg.from, true), resolve_path(&leg.to, false))
}

fn icon_url_opt(file: Option<&str>, client: Option<&ApiClient>) -> Option<String> {
    match (file, client) {
        (Some(f), Some(api)) if !f.is_empty() => Some(api.icon_url(f)),
        _ => None,
    }
}

/// Returns whether a loop's final leg closes back onto its starting item.
pub fn is_closed_loop(row: &LoopRow) -> bool {
    row.legs
        .first()
        .zip(row.legs.last())
        .is_some_and(|(first, last)| !first.from.is_empty() && first.from == last.to)
}

/// Formats a readable path summary for a loop without repeating the starting
/// currency at the end of closed cycles, appending a cycle marker when closed.
pub fn loop_path_summary(row: &LoopRow) -> String {
    if row.legs.is_empty() {
        return row.id.clone();
    }
    let closed = is_closed_loop(row);
    let end_idx = if closed {
        row.legs.len().saturating_sub(1)
    } else {
        row.legs.len()
    };
    let mut parts = Vec::with_capacity(end_idx + 1);
    parts.push(display_hop_name(&row.legs[0].from_name));
    for leg in &row.legs[..end_idx] {
        parts.push(display_hop_name(&leg.to_name));
    }
    let joined = parts.join(" → ");
    if closed {
        format!("{joined} (loop)")
    } else {
        joined
    }
}

/// Returns whether `needle` (already lowercased) matches any raw or display item
/// name or leg sequence anywhere in `row`.
pub fn loop_matches_query(row: &LoopRow, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if loop_path_summary(row)
        .to_ascii_lowercase()
        .contains(needle_lower)
    {
        return true;
    }
    if !row.legs.is_empty() {
        let mut full_parts = Vec::with_capacity(row.legs.len() + 1);
        full_parts.push(display_hop_name(&row.legs[0].from_name));
        for leg in &row.legs {
            full_parts.push(display_hop_name(&leg.to_name));
        }
        if full_parts
            .join(" → ")
            .to_ascii_lowercase()
            .contains(needle_lower)
        {
            return true;
        }
    }
    row.legs.iter().any(|leg| {
        leg.from_name.to_ascii_lowercase().contains(needle_lower)
            || leg.to_name.to_ascii_lowercase().contains(needle_lower)
    })
}

/// Builds a [`PathSequence`] for an arbitrage loop row.
///
/// Closed cycles omit the duplicate trailing anchor node and set
/// `closes_to_anchor = true` so the UI renders a compact cycle-return mark.
pub fn loop_path_sequence(row: &LoopRow, client: Option<&ApiClient>) -> PathSequence {
    if row.legs.is_empty() {
        return PathSequence {
            hops: vec![PathHop {
                name: row.id.clone(),
                full_name: row.id.clone(),
                icon: None,
                role: PathHopRole::Anchor,
            }],
            closes_to_anchor: false,
        };
    }

    let closed = is_closed_loop(row);
    let end_idx = if closed {
        row.legs.len().saturating_sub(1)
    } else {
        row.legs.len()
    };
    let mut hops = Vec::with_capacity(end_idx + 1);

    let first_icon = loop_leg_icons(&row.legs[0]).0.or_else(|| {
        if closed {
            row.legs.last().and_then(|l| loop_leg_icons(l).1)
        } else {
            None
        }
    });
    hops.push(PathHop {
        name: display_hop_name(&row.legs[0].from_name),
        full_name: row.legs[0].from_name.clone(),
        icon: icon_url_opt(first_icon, client),
        role: PathHopRole::Anchor,
    });

    for (idx, leg) in row.legs[..end_idx].iter().enumerate() {
        let icon_file = loop_leg_icons(leg)
            .1
            .or_else(|| row.legs.get(idx + 1).and_then(|n| loop_leg_icons(n).0));
        hops.push(PathHop {
            name: display_hop_name(&leg.to_name),
            full_name: leg.to_name.clone(),
            icon: icon_url_opt(icon_file, client),
            role: PathHopRole::Intermediate,
        });
    }

    PathSequence {
        hops,
        closes_to_anchor: closed,
    }
}

/// Builds a [`PathSequence`] for a Faustus router option.
///
/// Multi-leg routes emphasize the varying intermediate hops while keeping the
/// shared `From` and `To` endpoints quieter; direct 1-leg routes give both
/// endpoints equal primary weight.
pub fn route_path_sequence(route: &RouteOption, client: Option<&ApiClient>) -> PathSequence {
    if route.legs.is_empty() {
        return PathSequence {
            hops: vec![PathHop {
                name: route.id.clone(),
                full_name: route.id.clone(),
                icon: None,
                role: PathHopRole::Anchor,
            }],
            closes_to_anchor: false,
        };
    }

    let is_direct = route.legs.len() == 1;
    let endpoint_role = if is_direct {
        PathHopRole::Anchor
    } else {
        PathHopRole::Endpoint
    };

    let mut hops = Vec::with_capacity(route.legs.len() + 1);
    let first_leg = &route.legs[0];
    hops.push(PathHop {
        name: display_hop_name(&first_leg.from_name),
        full_name: first_leg.from_name.clone(),
        icon: icon_url_opt(first_leg.from_icon.as_deref(), client),
        role: endpoint_role,
    });

    let last_idx = route.legs.len() - 1;
    for (idx, leg) in route.legs.iter().enumerate() {
        let icon_file = leg
            .to_icon
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                route
                    .legs
                    .get(idx + 1)
                    .and_then(|next| next.from_icon.as_deref())
                    .filter(|s| !s.is_empty())
            });
        let role = if idx == last_idx {
            endpoint_role
        } else {
            PathHopRole::Intermediate
        };
        hops.push(PathHop {
            name: display_hop_name(&leg.to_name),
            full_name: leg.to_name.clone(),
            icon: icon_url_opt(icon_file, client),
            role,
        });
    }

    PathSequence {
        hops,
        closes_to_anchor: false,
    }
}

/// Wrapping multi-hop path chain with icons, SVG arrows, optional cycle return
/// indicator, and trailing metadata tags.
#[component]
pub fn PathChain(
    sequence: PathSequence,
    #[props(default = false)] is_loop_style: bool,
    children: Element,
) -> Element {
    let anchor_label = sequence.hops.first().map_or_default(|h| h.name.clone());

    rsx! {
        div { class: "path-chain",
            for (idx, hop) in sequence.hops.iter().enumerate() {
                {
                    let hop_cls = match (is_loop_style, hop.role) {
                        (true, PathHopRole::Anchor) => "path-hop path-hop-anchor",
                        (false, PathHopRole::Intermediate) => "path-hop path-hop-via",
                        (false, PathHopRole::Endpoint) => "path-hop path-hop-endpoint",
                        _ => "path-hop",
                    };
                    let title = if hop.full_name == hop.name {
                        None
                    } else {
                        Some(hop.full_name.clone())
                    };
                    if idx == 0 {
                        rsx! {
                            span { class: "{hop_cls}", title: title,
                                if let Some(src) = hop.icon.clone() {
                                    ItemIcon {
                                        src,
                                        size: 16,
                                        lazy: true,
                                        class: "h-4 w-4 shrink-0".to_owned(),
                                    }
                                }
                                span { class: "path-hop-name", "{hop.name}" }
                            }
                        }
                    } else {
                        rsx! {
                            span { class: "path-step",
                                Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "path-sep".to_owned() }
                                span { class: "{hop_cls}", title: title,
                                    if let Some(src) = hop.icon.clone() {
                                        ItemIcon {
                                            src,
                                            size: 16,
                                            lazy: true,
                                            class: "h-4 w-4 shrink-0".to_owned(),
                                        }
                                    }
                                    span { class: "path-hop-name", "{hop.name}" }
                                }
                            }
                        }
                    }
                }
            }
            if sequence.closes_to_anchor {
                span { class: "path-step",
                    Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "path-sep".to_owned() }
                    span {
                        class: "path-loop-return",
                        role: "img",
                        title: "Returns to {anchor_label}",
                        aria_label: "Returns to {anchor_label}",
                        Glyph { kind: GlyphKind::Loop, size: 12 }
                    }
                }
            }
            span { class: "path-meta",
                {children}
            }
        }
    }
}

/// Full-width wrapping `from -> to` item pair for Loops and Router detail-pane leg cards.
#[component]
pub fn LegItemPair(
    from_name: String,
    from_full: String,
    #[props(default = None)] from_icon: Option<String>,
    to_name: String,
    to_full: String,
    #[props(default = None)] to_icon: Option<String>,
) -> Element {
    rsx! {
        div { class: "leg-pair",
            span { class: "leg-item", title: "{from_full}",
                if let Some(src) = from_icon {
                    ItemIcon {
                        src,
                        size: 16,
                        lazy: false,
                        class: "h-4 w-4 shrink-0".to_owned(),
                    }
                }
                span { class: "leg-item-name", "{from_name}" }
            }
            span { class: "path-step",
                Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "path-sep".to_owned() }
                span { class: "leg-item", title: "{to_full}",
                    if let Some(src) = to_icon {
                        ItemIcon {
                            src,
                            size: 16,
                            lazy: false,
                            class: "h-4 w-4 shrink-0".to_owned(),
                        }
                    }
                    span { class: "leg-item-name", "{to_name}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::loops::LegRates;
    use avarum_core::pricing::{Orientation, PricingCurrency, Side};
    use avarum_core::quotes::{GoldCost, RateKind};
    use avarum_core::router::{RouteLeg, RouteLegSide};

    use super::*;

    fn mk_market(
        item_path: &str,
        item_name: &str,
        item_icon: Option<&str>,
        pricing_path: &str,
        pricing_name: &str,
        pricing_icon: Option<&str>,
    ) -> ResolvedMarket {
        ResolvedMarket {
            id: 1,
            ggg_id: format!("{item_path}|{pricing_path}"),
            orientation: Orientation {
                item: item_path.to_owned(),
                pricing: pricing_path.to_owned(),
                currency: Some(PricingCurrency::Divine),
                side: Side::Quote,
            },
            item: item_name.to_owned(),
            pricing: pricing_name.to_owned(),
            item_icon: item_icon.map(str::to_owned),
            pricing_icon: pricing_icon.map(str::to_owned),
        }
    }

    fn mk_loop_leg(
        kind: LoopLegKind,
        from: &str,
        from_name: &str,
        to: &str,
        to_name: &str,
        market: Option<ResolvedMarket>,
    ) -> LoopLeg {
        LoopLeg {
            kind,
            from: from.to_owned(),
            to: to.to_owned(),
            from_name: from_name.to_owned(),
            to_name: to_name.to_owned(),
            market,
            latest: LegRates {
                best: 1.0,
                worst: 1.0,
            },
            day: LegRates {
                best: 1.0,
                worst: 1.0,
            },
            turnover: None,
            listed: None,
            history: HashMap::new(),
            at: None,
            stack: 1,
            count: 1,
            listings: None,
            receive_gold_fee: None,
        }
    }

    fn mk_loop_row(id: &str, legs: Vec<LoopLeg>) -> LoopRow {
        LoopRow {
            id: id.to_owned(),
            legs,
            instant: 0.05,
            conversion: 1.05,
            start_worth: 1.0,
            turnover: None,
            listed: None,
            entry: 1.0,
            run: None,
            profit: Some(0.5),
            gold: GoldCost::default(),
            gold_capped_out: false,
            hours: 24,
            held: 12,
            is_new: false,
        }
    }

    fn mk_route_leg(
        from: &str,
        from_name: &str,
        from_icon: Option<&str>,
        to: &str,
        to_name: &str,
        to_icon: Option<&str>,
    ) -> RouteLeg {
        RouteLeg {
            market_id: 1,
            side: RouteLegSide::Buy,
            from: from.to_owned(),
            to: to.to_owned(),
            from_name: from_name.to_owned(),
            to_name: to_name.to_owned(),
            from_icon: from_icon.map(str::to_owned),
            to_icon: to_icon.map(str::to_owned),
            rate: 1.0,
            market_best: 1.0,
            market_worst: 1.0,
            in_amount: 10,
            out_amount: 10,
            cap_units: 100.0,
            cap_div: Some(10.0),
            turnover_div: Some(100.0),
            exceeds_cap: false,
            thin: false,
            coarse: false,
            stale: false,
            rate_kind: RateKind::Live,
            hour: 0,
            gold: Some(100),
        }
    }

    fn mk_route(id: &str, legs: Vec<RouteLeg>) -> RouteOption {
        RouteOption {
            id: id.to_owned(),
            legs,
            in_amount: 10,
            out_amount: 100,
            continuous_out: 100.0,
            continuous_rate: 10.0,
            effective_rate: 10.0,
            min_input_units: 1,
            savings_units: None,
            savings_pct: None,
            savings_div: None,
            savings_base: None,
            bottleneck_cap_units: 100.0,
            bottleneck_cap_div: Some(10.0),
            exceeds_cap: false,
            thin: false,
            coarse: false,
            stale: false,
            items_moved: 100,
            gold: Some(100),
        }
    }

    #[test]
    fn closed_loop_deduplicates_trailing_anchor_and_marks_cycle() {
        let row = mk_loop_row(
            "loop-3",
            vec![
                mk_loop_leg(
                    LoopLegKind::Buy,
                    "div",
                    "Divine Orb",
                    "chaos",
                    "Chaos Orb",
                    None,
                ),
                mk_loop_leg(
                    LoopLegKind::Buy,
                    "chaos",
                    "Chaos Orb",
                    "ex",
                    "Exalted Orb",
                    None,
                ),
                mk_loop_leg(
                    LoopLegKind::Sell,
                    "ex",
                    "Exalted Orb",
                    "div",
                    "Divine Orb",
                    None,
                ),
            ],
        );
        let seq = loop_path_sequence(&row, None);
        assert!(seq.closes_to_anchor);
        assert_eq!(seq.hops.len(), 3);
        assert_eq!(seq.hops[0].name, "Divine Orb");
        assert_eq!(seq.hops[0].role, PathHopRole::Anchor);
        assert_eq!(seq.hops[1].name, "Chaos Orb");
        assert_eq!(seq.hops[1].role, PathHopRole::Intermediate);
        assert_eq!(seq.hops[2].name, "Exalted Orb");
        assert_eq!(seq.hops[2].role, PathHopRole::Intermediate);
        assert_eq!(
            loop_path_summary(&row),
            "Divine Orb → Chaos Orb → Exalted Orb (loop)"
        );
        assert!(loop_matches_query(&row, "exalted orb → divine orb"));
    }

    #[test]
    fn open_chain_preserves_final_destination_and_shortens_metadata_paths() {
        let raw_meta = "Metadata/Items/Currency/CurrencySpecialShard";
        let row = mk_loop_row(
            "open-2",
            vec![
                mk_loop_leg(
                    LoopLegKind::Buy,
                    "div",
                    "Divine Orb",
                    raw_meta,
                    raw_meta,
                    None,
                ),
                mk_loop_leg(
                    LoopLegKind::Sell,
                    raw_meta,
                    raw_meta,
                    "chaos",
                    "Chaos Orb",
                    None,
                ),
            ],
        );
        let seq = loop_path_sequence(&row, None);
        assert!(!seq.closes_to_anchor);
        assert_eq!(seq.hops.len(), 3);
        assert_eq!(seq.hops[1].name, short_metadata_path(raw_meta));
        assert_eq!(seq.hops[1].full_name, raw_meta);
        assert_eq!(seq.hops[2].name, "Chaos Orb");
        assert!(loop_matches_query(&row, "currencyspecialshard"));
    }

    #[test]
    fn loop_leg_icons_map_orientation_for_buy_and_sell_legs() {
        let mkt = mk_market(
            "ancient",
            "Ancient Orb",
            Some("ancient.png"),
            "div",
            "Divine Orb",
            Some("div.png"),
        );
        let buy = mk_loop_leg(
            LoopLegKind::Buy,
            "div",
            "Divine Orb",
            "ancient",
            "Ancient Orb",
            Some(mkt.clone()),
        );
        assert_eq!(loop_leg_icons(&buy), (Some("div.png"), Some("ancient.png")));

        let sell = mk_loop_leg(
            LoopLegKind::Sell,
            "ancient",
            "Ancient Orb",
            "div",
            "Divine Orb",
            Some(mkt),
        );
        assert_eq!(
            loop_leg_icons(&sell),
            (Some("ancient.png"), Some("div.png"))
        );
    }

    #[test]
    fn route_path_sequence_distinguishes_direct_and_multi_hop_roles() {
        let direct = mk_route(
            "r1",
            vec![mk_route_leg(
                "div",
                "Divine Orb",
                Some("div.png"),
                "c",
                "Chaos Orb",
                Some("c.png"),
            )],
        );
        let direct_seq = route_path_sequence(&direct, None);
        assert!(!direct_seq.closes_to_anchor);
        assert_eq!(direct_seq.hops.len(), 2);
        assert_eq!(direct_seq.hops[0].role, PathHopRole::Anchor);
        assert_eq!(direct_seq.hops[1].role, PathHopRole::Anchor);

        let three_leg = mk_route(
            "r3",
            vec![
                mk_route_leg("div", "Divine Orb", None, "anc", "Ancient Orb", None),
                mk_route_leg("anc", "Ancient Orb", None, "ex", "Exalted Orb", None),
                mk_route_leg("ex", "Exalted Orb", None, "c", "Chaos Orb", None),
            ],
        );
        let multi_seq = route_path_sequence(&three_leg, None);
        assert_eq!(multi_seq.hops.len(), 4);
        assert_eq!(multi_seq.hops[0].role, PathHopRole::Endpoint);
        assert_eq!(multi_seq.hops[1].role, PathHopRole::Intermediate);
        assert_eq!(multi_seq.hops[2].role, PathHopRole::Intermediate);
        assert_eq!(multi_seq.hops[3].role, PathHopRole::Endpoint);
    }
}

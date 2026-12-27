//! Crisp inline SVG glyphs in `currentColor`.

use dioxus::prelude::*;

use crate::routes::ToolId;

/// Returns the canonical sidebar and quick-switcher [`GlyphKind`] for `tool`.
pub const fn tool_glyph(tool: ToolId) -> GlyphKind {
    match tool {
        ToolId::Invest => GlyphKind::Invest,
        ToolId::BestCrafts => GlyphKind::Anvil,
        ToolId::Runeforging => GlyphKind::Runeforge,
        ToolId::PriceCheck => GlyphKind::PriceCheck,
        ToolId::Sessions => GlyphKind::Sessions,
        ToolId::Ledger => GlyphKind::Ledger,
        ToolId::Watchlist => GlyphKind::Bell,
        ToolId::Filter => GlyphKind::Filter,
        ToolId::Exchange => GlyphKind::Chart,
        ToolId::Spreads => GlyphKind::Spread,
        ToolId::Loops => GlyphKind::Loop,
        ToolId::Router => GlyphKind::Route,
        ToolId::Swings => GlyphKind::Swing,
        ToolId::Shocks => GlyphKind::Shock,
        ToolId::Conversions | ToolId::Reforge => GlyphKind::Convert,
        ToolId::Remnants => GlyphKind::Stochastic,
        ToolId::Encounters => GlyphKind::Encounter,
        ToolId::Gambles => GlyphKind::Chance,
        ToolId::Gems => GlyphKind::Gem,
        ToolId::Links => GlyphKind::Link,
        ToolId::CorruptedLinks => GlyphKind::CorruptedLink,
        ToolId::Beasts => GlyphKind::Beast,
        ToolId::Cards => GlyphKind::Card,
        ToolId::Chromatics => GlyphKind::Sockets,
        ToolId::Poe2Corruption => GlyphKind::Corrupt,
        ToolId::RegexBuilder => GlyphKind::Regex,
        ToolId::Settings => GlyphKind::Settings,
    }
}

/// Inline SVG glyph variants used across controls, states, and figures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphKind {
    /// Right arrow (onward links, pair separator).
    ArrowRight,
    /// Up arrow (profit/increase).
    ArrowUp,
    /// Down arrow (loss/decrease).
    ArrowDown,
    /// Small downward sort caret (rotates 180deg in CSS when ascending).
    SortDown,
    /// Dual stacked up/down carets indicating an unsorted interactive column header.
    SortIdle,
    /// Checkmark (switches, active filter).
    Check,
    /// Close `x` inside close disc or clear button.
    Close,
    /// Clock (stale freshness).
    Clock,
    /// Warning triangle (thin liquidity, lottery, validation error).
    Warn,
    /// Magnifier (search field).
    Search,
    /// Sidebar menu / collapse toggle.
    Menu,
    /// Settings gear.
    Settings,
    /// Manual refresh arrows.
    Refresh,
    /// Select dropdown caret.
    ChevronDown,
    /// Previous / back navigation chevron.
    ChevronLeft,
    /// Next / forward navigation chevron.
    ChevronRight,
    /// Multi-step chain link icon.
    Chain,
    /// Stochastic / EV diamond-dice mark.
    Stochastic,
    /// Boss & encounter crossed-blades mark.
    Encounter,
    /// Crafts board icon.
    Anvil,
    /// Exchange chart / trend line icon.
    Chart,
    /// Spreads / bidirectional arrows icon.
    Spread,
    /// Arbitrage loop / cycle icon.
    Loop,
    /// Multi-hop execution router path icon.
    Route,
    /// Seasonal swings / wave icon.
    Swing,
    /// Demand-squeeze shock / bolt icon.
    Shock,
    /// Skill gem facet icon.
    Gem,
    /// Six-link / socket link icon.
    Link,
    /// Corrupted 6-link / Tainted Fusing icon (linked sockets pierced by Vaal slash).
    CorruptedLink,
    /// Bestiary claw / paw icon.
    Beast,
    /// Divination card icon.
    Card,
    /// Chromatics / sockets icon.
    Sockets,
    /// Reforge / conversion cycle icon.
    Convert,
    /// Price checker scale / tag icon.
    PriceCheck,
    /// Pin overlay above game window icon.
    Pin,
    /// Locked comparison drawer padlock icon.
    Lock,
    /// Unlocked comparison drawer padlock icon.
    Unlock,
    /// Star outline (unstarred ledger item).
    Star,
    /// Star filled (starred ledger item).
    StarFilled,
    /// External browser link arrow.
    External,
    /// Framed split-pane Workbench app window icon.
    Workbench,
    /// Stacked layers icon (multiple listings from same seller).
    Layers,
    /// Copy to clipboard icon.
    Copy,
    /// Paste from clipboard icon.
    Paste,
    /// Sliders / mod filter lab icon.
    Sliders,
    /// Custom title bar minimize icon.
    WindowMinimize,
    /// Custom title bar maximize icon.
    WindowMaximize,
    /// Custom title bar restore-down icon.
    WindowRestore,
    /// Notification history bell icon.
    Bell,
    /// Do Not Disturb / muted bell icon.
    BellOff,
    /// Audio volume speaker icon.
    Volume,
    /// Informational circle-i icon.
    Info,
    /// Loot filter funnel icon.
    Filter,
    /// Instant-buyout travel to seller's hideout portal/door icon.
    Hideout,
    /// PoE 2 Vaal corruption faceted prism/shard icon.
    Corrupt,
    /// PoE search-box regex pattern icon.
    Regex,
    /// PoE 2 Verisium Anvil runeforging rune-shield icon.
    Runeforge,
    /// Unified `Invest` capital-deployment compass/trend-bar icon.
    Invest,
    /// Four-way move arrows icon (draggable HUD reposition handle).
    Move,
    /// Orb of Chance / Tainted Mythic Orb spark-in-orb icon.
    Chance,
    /// Map & waystone farming session stopwatch icon.
    Sessions,
    /// Realized flip & P&L ledger book/columns icon.
    Ledger,
}

/// Optically scales SVG stroke width so strokes stay crisp across 10-20px icons.
fn optical_stroke_width(size: u32) -> &'static str {
    if size <= 11 {
        "1.75"
    } else if size <= 14 {
        "1.55"
    } else {
        "1.45"
    }
}

/// Renders an inline SVG glyph sized to `size` px in `currentColor`.
#[component]
pub fn Glyph(
    kind: GlyphKind,
    #[props(default = 14)] size: u32,
    #[props(default = String::new())] class: String,
    #[props(default = None)] label: Option<String>,
) -> Element {
    let aria_hidden = if label.is_some() { "false" } else { "true" };
    let aria_label = label.unwrap_or_default();
    let stroke_width = optical_stroke_width(size);

    rsx! {
        svg {
            width: "{size}",
            height: "{size}",
            view_box: "0 0 16 16",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "{stroke_width}",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            class: "inline-block shrink-0 {class}",
            "aria-hidden": "{aria_hidden}",
            "aria-label": "{aria_label}",
            match kind {
                GlyphKind::ArrowRight => rsx! {
                    path { d: "M3 8h10M9 4l4 4-4 4" }
                },
                GlyphKind::ArrowUp => rsx! {
                    path { d: "M8 13V3M4.5 6.5 8 3l3.5 3.5" }
                },
                GlyphKind::ArrowDown => rsx! {
                    path { d: "M8 3v10M4.5 9.5 8 13l3.5-3.5" }
                },
                GlyphKind::SortDown => rsx! {
                    path { d: "M4.5 6.5 8 10.5l3.5-4z", fill: "currentColor", stroke: "none" }
                },
                GlyphKind::SortIdle => rsx! {
                    path { d: "M5 6.2 8 2.8l3 3.4z", fill: "currentColor", stroke: "none" }
                    path { d: "M5 9.8 8 13.2l3-3.4z", fill: "currentColor", stroke: "none" }
                },
                GlyphKind::Check => rsx! {
                    path { d: "M3.5 8.5 6.5 11.5 12.5 4.5" }
                },
                GlyphKind::Close => rsx! {
                    path { d: "M4 4l8 8M12 4l-8 8" }
                },
                GlyphKind::Clock => rsx! {
                    circle { cx: "8", cy: "8", r: "6" }
                    path { d: "M8 4.5V8l2.5 1.5" }
                },
                GlyphKind::Warn => rsx! {
                    path { d: "M8 2.5 14 13H2L8 2.5Z" }
                    path { d: "M8 6v2.6" }
                    circle { cx: "8", cy: "11.2", r: "0.75", fill: "currentColor", stroke: "none" }
                },
                GlyphKind::Search => rsx! {
                    circle { cx: "7", cy: "7", r: "4.5" }
                    path { d: "M10.5 10.5 14 14" }
                },
                GlyphKind::Menu => rsx! {
                    path { d: "M2.5 4.5h11M2.5 8h11M2.5 11.5h11" }
                },
                GlyphKind::Settings => rsx! {
                    circle { cx: "8", cy: "8", r: "2.3" }
                    path { d: "M8 2v1.6M8 12.4V14M2 8h1.6M12.4 8H14M3.8 3.8l1.1 1.1M11.1 11.1l1.1 1.1M12.2 3.8l-1.1 1.1M4.9 11.1l-1.1 1.1" }
                },
                GlyphKind::Refresh => rsx! {
                    path { d: "M13 4.5v3h-3" }
                    path { d: "M12.8 7.5A5.2 5.2 0 1 0 11.5 12" }
                },
                GlyphKind::ChevronDown => rsx! {
                    path { d: "M4 6l4 4 4-4" }
                },
                GlyphKind::ChevronLeft => rsx! {
                    path { d: "M10 4 6 8l4 4" }
                },
                GlyphKind::ChevronRight => rsx! {
                    path { d: "M6 4l4 4-4 4" }
                },
                GlyphKind::Chain => rsx! {
                    path { d: "M6.5 9.5 9.5 6.5" }
                    path { d: "M8.5 4.5 10 3a2.5 2.5 0 0 1 3.5 3.5L12 8" }
                    path { d: "M7.5 11.5 6 13a2.5 2.5 0 0 1-3.5-3.5L4 8" }
                },
                GlyphKind::Stochastic => rsx! {
                    rect { x: "3", y: "3", width: "10", height: "10", rx: "2" }
                    circle { cx: "6", cy: "6", r: "0.9", fill: "currentColor", stroke: "none" }
                    circle { cx: "10", cy: "10", r: "0.9", fill: "currentColor", stroke: "none" }
                    circle { cx: "8", cy: "8", r: "0.9", fill: "currentColor", stroke: "none" }
                },
                GlyphKind::Anvil => rsx! {
                    path { d: "M2.5 5h11l-1.5 3.5H4L2.5 5Z" }
                    path { d: "M5 8.5v2.5l-1.5 2h9l-1.5-2V8.5" }
                },
                GlyphKind::Chart => rsx! {
                    path { d: "M2.5 12.5h11" }
                    path { d: "M3 10l3-3.5 3 2.5 4-5" }
                },
                GlyphKind::Spread => rsx! {
                    path { d: "M3 5.5h10M10.5 3 13 5.5 10.5 8" }
                    path { d: "M13 10.5H3M5.5 8 3 10.5 5.5 13" }
                },
                GlyphKind::Loop => rsx! {
                    path { d: "M12.5 6.5A4.5 4.5 0 0 0 4.8 4.8L3.5 6" }
                    path { d: "M3.5 3.5V6H6" }
                    path { d: "M3.5 9.5a4.5 4.5 0 0 0 7.7 1.7l1.3-1.2" }
                    path { d: "M12.5 12.5V10H10" }
                },
                GlyphKind::Route => rsx! {
                    circle { cx: "3.5", cy: "12", r: "1.6" }
                    circle { cx: "12.5", cy: "4", r: "1.6" }
                    path { d: "M5.1 12H8.5a2 2 0 0 0 2-2V6a2 2 0 0 1 2-2" }
                    path { d: "M3.5 10.4V5.5a2 2 0 0 1 2-2h3.5" }
                },
                GlyphKind::Swing => rsx! {
                    path { d: "M2 9.5c1.5-4 3-4 4.5 0s3 4 4.5 0 2-4 3-3" }
                },
                GlyphKind::Shock => rsx! {
                    path { d: "M9 2 3.5 9H8l-1 5 5.5-7H8l1-5Z" }
                },
                GlyphKind::Gem => rsx! {
                    polygon { points: "8,2 13.5,6.5 11,13.5 5,13.5 2.5,6.5" }
                },
                GlyphKind::Link => rsx! {
                    circle { cx: "5", cy: "5", r: "2" }
                    circle { cx: "11", cy: "5", r: "2" }
                    circle { cx: "5", cy: "11", r: "2" }
                    circle { cx: "11", cy: "11", r: "2" }
                    path { d: "M7 5h2M5 7v2M11 7v2M7 11h2" }
                },
                GlyphKind::CorruptedLink => rsx! {
                    circle { cx: "4.2", cy: "8", r: "2.1" }
                    circle { cx: "11.8", cy: "8", r: "2.1" }
                    path { d: "M6.3 8h3.4" }
                    path { d: "M9.8 2.8 6.2 13.2" }
                },
                GlyphKind::Beast => rsx! {
                    circle { cx: "5", cy: "5", r: "1.2" }
                    circle { cx: "8", cy: "3.8", r: "1.2" }
                    circle { cx: "11", cy: "5", r: "1.2" }
                    path { d: "M5 10.5c0-2 1.3-3 3-3s3 1 3 3-1.2 2.5-3 2.5-3-.5-3-2.5Z" }
                },
                GlyphKind::Card => rsx! {
                    rect { x: "3.5", y: "2", width: "9", height: "12", rx: "1.5" }
                    path { d: "M6 6h4M6 9.5h4" }
                },
                GlyphKind::Sockets => rsx! {
                    circle { cx: "5.5", cy: "5.5", r: "2.3" }
                    circle { cx: "10.5", cy: "5.5", r: "2.3" }
                    circle { cx: "8", cy: "10.8", r: "2.3" }
                },
                GlyphKind::Convert => rsx! {
                    circle { cx: "4.5", cy: "4.5", r: "2.2" }
                    path { d: "M8.5 4.5h2a1.5 1.5 0 0 1 1.5 1.5v1" }
                    path { d: "M10.6 5.8 12 7.2 13.4 5.8" }
                    polygon { points: "11.5,8.8 14.2,11.5 11.5,14.2 8.8,11.5" }
                },
                GlyphKind::PriceCheck => rsx! {
                    path { d: "M2.5 8.5V3.5a1 1 0 0 1 1-1h5l5.5 5.5-5 5-6.5-4.5Z" }
                    circle { cx: "6", cy: "6", r: "1", fill: "currentColor", stroke: "none" }
                },
                GlyphKind::Pin => rsx! {
                    path { d: "M6 2.5h4l-.6 4.2 2.1 2.1H4.5l2.1-2.1L6 2.5Z" }
                    path { d: "M8 8.8V14" }
                },
                GlyphKind::Lock => rsx! {
                    rect { x: "3.5", y: "7", width: "9", height: "6.5", rx: "1.2" }
                    path { d: "M5.5 7V5a2.5 2.5 0 0 1 5 0v2" }
                },
                GlyphKind::Unlock => rsx! {
                    rect { x: "3.5", y: "7", width: "9", height: "6.5", rx: "1.2" }
                    path { d: "M5.5 7V5a2.5 2.5 0 0 1 4.6-1.3" }
                },
                GlyphKind::Star => rsx! {
                    polygon { points: "8,2.2 9.8,5.8 13.8,6.4 10.9,9.2 11.6,13.2 8,11.3 4.4,13.2 5.1,9.2 2.2,6.4 6.2,5.8" }
                },
                GlyphKind::StarFilled => rsx! {
                    polygon {
                        points: "8,2.2 9.8,5.8 13.8,6.4 10.9,9.2 11.6,13.2 8,11.3 4.4,13.2 5.1,9.2 2.2,6.4 6.2,5.8",
                        fill: "currentColor",
                    }
                },
                GlyphKind::External => rsx! {
                    path { d: "M9.5 2.5H13.5V6.5" }
                    path { d: "M7.5 8.5 13.5 2.5" }
                    path { d: "M12 9.5V12.5A1 1 0 0 1 11 13.5H3.5A1 1 0 0 1 2.5 12.5V5A1 1 0 0 1 3.5 4H6.5" }
                },
                GlyphKind::Workbench => rsx! {
                    rect { x: "2", y: "2.5", width: "12", height: "11", rx: "1.5" }
                    path { d: "M2 5.5h12" }
                    path { d: "M6.5 5.5v8" }
                },
                GlyphKind::Layers => rsx! {
                    polygon { points: "8,2.5 14,5.5 8,8.5 2,5.5" }
                    path { d: "M2 8.5 8 11.5 14 8.5" }
                    path { d: "M2 11.2 8 14.2 14 11.2" }
                },
                GlyphKind::Copy => rsx! {
                    rect { x: "5.5", y: "5.5", width: "8", height: "8", rx: "1" }
                    path { d: "M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2" }
                },
                GlyphKind::Paste => rsx! {
                    rect { x: "3.5", y: "4", width: "9", height: "10", rx: "1" }
                    path { d: "M6 4V2.5h4V4" }
                    path { d: "M6 8h4M6 10.8h3" }
                },
                GlyphKind::Sliders => rsx! {
                    path { d: "M2.5 4.5h1.5M7 4.5h6.5M2.5 8h6.5M12 8h1.5M2.5 11.5h2.5M8 11.5h5.5" }
                    circle { cx: "5.5", cy: "4.5", r: "1.5", fill: "none" }
                    circle { cx: "10.5", cy: "8", r: "1.5", fill: "none" }
                    circle { cx: "6.5", cy: "11.5", r: "1.5", fill: "none" }
                },
                GlyphKind::WindowMinimize => rsx! {
                    path { d: "M3 8h10" }
                },
                GlyphKind::WindowMaximize => rsx! {
                    rect { x: "3.5", y: "3.5", width: "9", height: "9", rx: "0.75" }
                },
                GlyphKind::WindowRestore => rsx! {
                    rect { x: "3", y: "5.5", width: "7.5", height: "7.5", rx: "0.75" }
                    path { d: "M5.5 5.5V3.75A.75.75 0 0 1 6.25 3h6a.75.75 0 0 1 .75.75v6a.75.75 0 0 1-.75.75H10.5" }
                },
                GlyphKind::Bell => rsx! {
                    path { d: "M4.5 6.5a3.5 3.5 0 0 1 7 0c0 3 1.2 4 1.5 4.5H3c.3-.5 1.5-1.5 1.5-4.5Z" }
                    path { d: "M6.5 13a1.7 1.7 0 0 0 3 0" }
                },
                GlyphKind::BellOff => rsx! {
                    path { d: "M5.2 5.2A3.5 3.5 0 0 1 11.5 6.5c0 1.8.4 2.9.8 3.6" }
                    path { d: "M4.5 7.5c0 2.2-1 3.1-1.5 3.5h7.8" }
                    path { d: "M6.5 13a1.7 1.7 0 0 0 3 0" }
                    path { d: "M2.5 2.5 13.5 13.5" }
                },
                GlyphKind::Volume => rsx! {
                    path { d: "M2.5 6.2h2.6l3.4-2.7v9l-3.4-2.7H2.5V6.2Z" }
                    path { d: "M10.8 5.8a3.2 3.2 0 0 1 0 4.4" }
                    path { d: "M12.6 4.2a5.5 5.5 0 0 1 0 7.6" }
                },
                GlyphKind::Info => rsx! {
                    circle { cx: "8", cy: "8", r: "5.8" }
                    path { d: "M8 7.5v3.5" }
                    circle { cx: "8", cy: "5.2", r: "0.75", fill: "currentColor", stroke: "none" }
                },
                GlyphKind::Filter => rsx! {
                    path { d: "M2.5 3.5h11L9.5 8.5v4l-3 1.5v-5.5L2.5 3.5Z" }
                },
                GlyphKind::Hideout => rsx! {
                    path { d: "M9 2.5h3.5a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H9" }
                    path { d: "M2.5 8h7.5M7.2 5.2 10 8l-2.8 2.8" }
                },
                GlyphKind::Corrupt => rsx! {
                    polygon { points: "8,1.75 13.75,8 8,14.25 2.25,8" }
                    path { d: "M8 4.75v6.5M5.25 8h5.5" }
                },
                GlyphKind::Regex => rsx! {
                    path { d: "M5 3 2.5 13M13.5 3 11 13" }
                    circle { cx: "6.5", cy: "10.5", r: "1", fill: "currentColor", stroke: "none" }
                    path { d: "M9.5 5v4M7.8 6l3.4 2M11.2 6 7.8 8" }
                },
                GlyphKind::Runeforge => rsx! {
                    path { d: "M8 2 13 4.2v4.3c0 2.9-2 4.8-5 5.8-3-1-5-2.9-5-5.8V4.2L8 2Z" }
                    path { d: "M8 4.8v6.4M6 6.8 8 4.8l2 2M6.2 9.4 8 7.8l1.8 1.6" }
                },
                GlyphKind::Invest => rsx! {
                    path { d: "M2.5 13h11" }
                    path { d: "M4 10.5V8.5M8 10.5V6M12 10.5V3.5" }
                    path { d: "M9.5 3.5H12V6" }
                },
                GlyphKind::Move => rsx! {
                    path { d: "M8 2v12M2 8h12" }
                    path { d: "M6 4 8 2l2 2M6 12l2 2 2-2M4 6 2 8l2 2M12 6l2 2-2 2" }
                },
                GlyphKind::Chance => rsx! {
                    circle { cx: "8", cy: "8", r: "5.75" }
                    path { d: "M8 4.75 9.1 6.9 11.25 8 9.1 9.1 8 11.25 6.9 9.1 4.75 8 6.9 6.9Z" }
                },
                GlyphKind::Sessions => rsx! {
                    circle { cx: "8", cy: "9", r: "5" }
                    path { d: "M6.25 2h3.5M8 2v2M8 9V6.5M8 9l2 1.25M12 4.25l1.25 1.25" }
                },
                GlyphKind::Ledger => rsx! {
                    rect { x: "3", y: "2.25", width: "10", height: "11.5", rx: "1.25" }
                    path { d: "M5.5 5.5h5M5.5 8.25h5M5.5 11h3" }
                },
                GlyphKind::Encounter => rsx! {
                    path { d: "M3 3l10 10M13 3 3 13M2.5 10.5l3 3M13.5 10.5l-3 3" }
                },
            }
        }
    }
}

/// Renders the `Avarum` interlocking exchange-diamond wordmark emblem.
#[component]
pub fn WordmarkDiamonds() -> Element {
    rsx! {
        svg {
            width: "18",
            height: "18",
            view_box: "26 26 204 204",
            fill: "none",
            class: "shrink-0",
            "aria-hidden": "true",
            polygon {
                points: "42,128 128,42 175.18,128 151.22,128 123.05,76.65 71.7,128",
                fill: "var(--trim-gold)",
            }
            polygon {
                points: "214,128 128,214 80.82,128 104.78,128 132.95,179.35 184.3,128",
                fill: "var(--trim-gold)",
            }
            polygon {
                class: "wordmark-diamond-buy",
                points: "148.21,62.21 214,128 184.3,128",
                fill: "var(--buy)",
            }
            polygon {
                class: "wordmark-diamond-sell",
                points: "107.79,193.79 42,128 71.7,128",
                fill: "var(--sell)",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::optical_stroke_width;

    #[test]
    fn optical_stroke_width_scales_by_icon_size() {
        assert_eq!(optical_stroke_width(10), "1.75");
        assert_eq!(optical_stroke_width(11), "1.75");
        assert_eq!(optical_stroke_width(12), "1.55");
        assert_eq!(optical_stroke_width(13), "1.55");
        assert_eq!(optical_stroke_width(14), "1.55");
        assert_eq!(optical_stroke_width(16), "1.45");
        assert_eq!(optical_stroke_width(20), "1.45");
    }
}

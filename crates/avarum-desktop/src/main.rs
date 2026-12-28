//! `avarum-desktop`: native Windows Dioxus desktop client for `Avarum`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app_icon;
mod boss_tracker;
mod client_log;
mod comp_drawer;
mod config;
mod db;
mod diagnostics;
mod dpapi;
mod filter_sync;
mod flips;
mod floor_verify;
mod format;
mod hotkey;
mod hotkey_hook;
mod local_path;
mod merchant;
mod notifications;
mod orders;
mod overlay;
mod poeprices;
mod positions;
mod price_history;
mod remnant_ocr;
mod remnant_overlay;
mod routes;
mod sessions;
mod single_instance;
mod trade_catalog;
mod trade_client;
mod triage;
mod ui;
mod updater;
mod views;
mod watchlist;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use avarum_core::api::{BoardEventKind, BoardInvalidationEvent, LeagueInfo};
use avarum_core::tainted_fusing::Prices as TaintedPrices;
use avarum_core::{Game, Realm};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use dioxus::core::Task;
use dioxus::desktop::Config as DesktopConfig;
use dioxus::prelude::*;
use tokio::sync::watch;

use crate::api::{ApiClient, ConnectionState, ServerEvent};
use crate::boss_tracker::use_boss_tracker;
use crate::client_log::use_client_log_watcher;
use crate::config::{
    AppConfig, NotificationCategory, default_config_path, format_cleared_credentials_warning,
    load_config_with_recovery, save_config_to,
};
use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::filter_sync::{
    FilterSyncTrigger, resolve_pinned_filter_league, use_filter_sync_controller,
};
use crate::flips::{FlipsControllerArgs, use_flips_controller};
use crate::floor_verify::FloorVerifyHandle;
use crate::format::{group_leagues, pick_default_league, resolve_active_league};
use crate::merchant::use_merchant_controller;
use crate::notifications::market_radar::{NewLeagueTracker, ShocksRadarEvaluator};
use crate::notifications::system::{
    SseAlertTracker, config_credentials_recovered_alert, config_load_error_alert,
    config_save_error_alert, ephemeral_info, price_history_save_error_alert, system_warning,
};
use crate::notifications::ui::{NotificationHistoryDrawer, NotificationToastStack};
use crate::notifications::{
    DeliveryOverride, HudPositionUpdate, MetricTone, NotificationAction, NotificationBus,
    NotificationChannel, NotificationControllerArgs, NotificationMetric, NotificationNavTarget,
    NotificationRequest, NotificationSender, NotificationSeverity, PushSyncCommit,
    use_notification_controller,
};
use crate::orders::{OrderFocusTarget, OrdersControllerArgs, use_orders_controller};
use crate::overlay::{OverlayHandoffSnapshot, OverlayRuntimeSignals, use_overlay_controller};
use crate::poeprices::PoePricesClient;
use crate::positions::{PositionsControllerArgs, use_positions_controller};
use crate::price_history::{PriceHistoryEntry, PriceHistoryHandle, PriceHistoryStore};
use crate::routes::{
    InvestTab, MarketNavTarget, NavEntry, NavHistory, NavSubTab, Poe2CorruptionPrefill,
    SettingsTab, ToolCategory, ToolId, ViewMemoryHandle, sidebar_sections,
};
use crate::sessions::{SessionsControllerArgs, use_sessions_controller};
use crate::trade_client::TradeClient;
use crate::ui::chrome::{
    TitleBar, WindowResizeHandles, build_window_builder, use_window_chrome, window_frame_classes,
};
use crate::ui::glyphs::{Glyph, GlyphKind, tool_glyph};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, DetailPaneDismissSignals, LeagueSwitchHandle, use_presence,
};
use crate::ui::quick_switcher::{QuickSwitcher, QuickSwitcherAction};
use crate::ui::sidebar::{
    RAIL_MENU_HOVER_CLOSE_MS, RailCategoryMenu, RailFlyoutState, category_glyph,
    cleanup_rail_category_menu_positioning, ensure_tool_category_expanded, focus_rail_trigger,
    focus_rail_trigger_if_pinned_or_contained, format_rail_flyout_label,
    position_rail_category_menu, rail_category_has_active, rail_menu_id, rail_trigger_id,
    sidebar_group_is_folded, sidebar_shows_expanded_nav,
};
use crate::views::beasts::BeastsView;
use crate::views::best_crafts::BestCraftsView;
use crate::views::cards::CardsView;
use crate::views::chromatics::ChromaticsView;
use crate::views::conversions::{ConversionsView, ReforgeView};
use crate::views::corrupted_links::CorruptedLinksView;
use crate::views::encounters::EncountersView;
use crate::views::exchange::ExchangeView;
use crate::views::filter::FilterView;
use crate::views::gambles::GamblesView;
use crate::views::gems::GemsView;
use crate::views::invest::InvestView;
use crate::views::ledger::LedgerView;
use crate::views::links::LinksView;
use crate::views::loops::LoopsView;
use crate::views::onboarding::{OnboardingMode, OnboardingView, pending_onboarding_steps};
use crate::views::poe2_corruption::Poe2CorruptionView;
use crate::views::price_check::PriceCheckView;
use crate::views::regex_builder::RegexBuilderView;
use crate::views::remnants::RemnantsView;
use crate::views::router::RouterView;
use crate::views::runeforging::RuneforgingView;
use crate::views::sessions::SessionsView;
use crate::views::settings::{NotificationTestTrigger, SettingsView};
use crate::views::shocks::ShocksView;
use crate::views::spreads::SpreadsView;
use crate::views::swings::SwingsView;
use crate::views::watchlist::WatchlistView;
use crate::watchlist::{WatchlistControllerArgs, use_watchlist_controller};

const RAW_TAILWIND_CSS: &str = include_str!("../assets/css/tailwind.css");
const EMBEDDED_FONTS: &[(&str, &str, &[u8])] = &[
    (
        "../fonts/MarcellusSC-Regular.ttf",
        "font/ttf",
        include_bytes!("../assets/fonts/MarcellusSC-Regular.ttf"),
    ),
    (
        "../fonts/instrument-sans-latin-ext.woff2",
        "font/woff2",
        include_bytes!("../assets/fonts/instrument-sans-latin-ext.woff2"),
    ),
    (
        "../fonts/instrument-sans-latin.woff2",
        "font/woff2",
        include_bytes!("../assets/fonts/instrument-sans-latin.woff2"),
    ),
    (
        "../fonts/IBMPlexMono-Regular.woff2",
        "font/woff2",
        include_bytes!("../assets/fonts/IBMPlexMono-Regular.woff2"),
    ),
];
/// Minimal Instrument Sans subset for auxiliary overlays (`hud.rs`, `comp_drawer.rs`)
/// that never render display serif headings or monospace raw-chips.
const AUXILIARY_OVERLAY_FONT_PATHS: &[&str] = &[
    "../fonts/instrument-sans-latin-ext.woff2",
    "../fonts/instrument-sans-latin.woff2",
];
static CACHED_STYLESHEET: OnceLock<String> = OnceLock::new();
static CACHED_AUXILIARY_STYLESHEET: OnceLock<String> = OnceLock::new();

/// Strips `@font-face { ... }` blocks whose `src` references a local font path
/// outside `keep_paths` so auxiliary overlay windows avoid parsing unused base64 fonts.
fn strip_unused_font_faces(css: &str, keep_paths: &[&str]) -> String {
    let mut out = String::with_capacity(css.len());
    let mut cursor = 0;
    while let Some(rel_at) = css[cursor..].find("@font-face") {
        let start = cursor + rel_at;
        let Some(rel_open) = css[start..].find('{') else {
            break;
        };
        let open = start + rel_open;
        let Some(rel_close) = css[open..].find('}') else {
            break;
        };
        let end = open + rel_close + 1;
        let block = &css[start..end];
        let keep = keep_paths.iter().any(|p| block.contains(p));
        out.push_str(&css[cursor..start]);
        if keep {
            out.push_str(block);
        }
        cursor = end;
    }
    out.push_str(&css[cursor..]);
    out
}

/// Replaces local `url(...)` font references with base64 `data:` URIs in a
/// single left-to-right scan instead of repeated full-stylesheet allocations.
fn inline_fonts_in_css(css: &str, fonts: &[(&str, &str, &[u8])]) -> String {
    let encoded_fonts: Vec<(&str, String)> = fonts
        .iter()
        .map(|(path, mime, bytes)| {
            let encoded = BASE64_STANDARD.encode(bytes);
            (*path, format!("url(\"data:{mime};base64,{encoded}\")"))
        })
        .collect();
    let extra_bytes: usize = encoded_fonts.iter().map(|(_, r)| r.len()).sum();
    let mut out = String::with_capacity(css.len() + extra_bytes);
    let mut cursor = 0;
    let bytes = css.as_bytes();
    while let Some(rel_url) = css[cursor..].find("url(") {
        let url_start = cursor + rel_url;
        let inner_start = url_start + 4;
        let Some(rel_close) = css[inner_start..].find(')') else {
            break;
        };
        let url_end = inner_start + rel_close + 1;
        let raw_arg = css[inner_start..inner_start + rel_close].trim();
        let unquoted = if (raw_arg.starts_with('"') && raw_arg.ends_with('"') && raw_arg.len() >= 2)
            || (raw_arg.starts_with('\'') && raw_arg.ends_with('\'') && raw_arg.len() >= 2)
        {
            &raw_arg[1..raw_arg.len() - 1]
        } else {
            raw_arg
        };
        if let Some((_, replacement)) = encoded_fonts.iter().find(|(p, _)| *p == unquoted) {
            out.push_str(&css[cursor..url_start]);
            out.push_str(replacement);
            cursor = url_end;
        } else {
            // Advance past `"url("` so nested or subsequent URLs are still scanned.
            let next_pos = (url_start + 4).min(bytes.len());
            out.push_str(&css[cursor..next_pos]);
            cursor = next_pos;
        }
    }
    out.push_str(&css[cursor..]);
    out
}

/// Builds the self-contained Tailwind CSS stylesheet with Marcellus SC,
/// Instrument Sans, and IBM Plex Mono font files inlined as base64 data URIs
/// and SIL OFL 1.1 copyright headers preserved after Tailwind comment stripping.
fn embedded_stylesheet() -> String {
    let inlined = inline_fonts_in_css(RAW_TAILWIND_CSS, EMBEDDED_FONTS);
    format!(
        "{}{inlined}",
        crate::views::about_licenses::EMBEDDED_FONT_LICENSE_HEADER
    )
}

/// Builds a slimmer stylesheet for auxiliary overlays (`hud.rs`, `comp_drawer.rs`)
/// containing only the Instrument Sans font faces they render.
fn embedded_auxiliary_stylesheet() -> String {
    let subset: Vec<(&str, &str, &[u8])> = EMBEDDED_FONTS
        .iter()
        .copied()
        .filter(|(path, _, _)| AUXILIARY_OVERLAY_FONT_PATHS.contains(path))
        .collect();
    let trimmed = strip_unused_font_faces(RAW_TAILWIND_CSS, AUXILIARY_OVERLAY_FONT_PATHS);
    let inlined = inline_fonts_in_css(&trimmed, &subset);
    format!(
        "{}{inlined}",
        crate::views::about_licenses::EMBEDDED_AUXILIARY_FONT_LICENSE_HEADER
    )
}

fn shared_stylesheet() -> &'static str {
    CACHED_STYLESHEET.get_or_init(embedded_stylesheet).as_str()
}

fn shared_auxiliary_stylesheet() -> &'static str {
    CACHED_AUXILIARY_STYLESHEET
        .get_or_init(embedded_auxiliary_stylesheet)
        .as_str()
}

fn main() {
    let single_instance_guard = match crate::single_instance::acquire_or_focus_existing() {
        crate::single_instance::SingleInstanceOutcome::Primary(guard) => guard,
        crate::single_instance::SingleInstanceOutcome::AlreadyRunning => return,
    };

    let startup_diagnostics = crate::diagnostics::init_startup_diagnostics();
    if crate::diagnostics::ensure_webview2_runtime(&startup_diagnostics).is_err() {
        drop(single_instance_guard);
        std::process::exit(1);
    }

    let mut single_instance_guard = Some(single_instance_guard);
    let desktop_cfg = crate::ui::chrome::harden_desktop_config(
        DesktopConfig::new()
            .with_window(build_window_builder())
            .with_background_color((18, 17, 16, 255))
            .with_tray_icon_show_window_on_click(false)
            .with_custom_head(crate::ui::chrome::custom_head_html(shared_stylesheet()))
            .with_custom_event_handler(move |event, _| {
                if matches!(event, dioxus::desktop::tao::event::Event::LoopDestroyed) {
                    drop(single_instance_guard.take());
                    if let Some(staged) = crate::updater::take_pending_update_handoff()
                        && let Err(err) = crate::updater::launch_verified_installer(&staged)
                    {
                        tracing::error!(
                            version = %staged.version,
                            error = %err,
                            "failed to launch verified update installer"
                        );
                    }
                }
            }),
    );

    #[cfg(target_os = "windows")]
    let desktop_cfg =
        desktop_cfg.with_windows_browser_args(crate::ui::chrome::WINDOWS_WEBVIEW_BROWSER_ARGS);

    #[cfg(not(target_os = "macos"))]
    let desktop_cfg = desktop_cfg.with_menu(None);

    dioxus::LaunchBuilder::desktop()
        .with_cfg(desktop_cfg)
        .launch(App);
}

fn bump(mut sig: Signal<u64>) {
    let next = sig.peek().wrapping_add(1);
    sig.set(next);
}

/// Persists `next` to disk and updates in-memory state.
///
/// When `explicit_save` is `false` and a startup config load error occurred,
/// updates only in-memory state so a damaged config file is never overwritten
/// until the user explicitly clicks Save in Settings.
fn persist_cfg(
    config_path: Signal<std::path::PathBuf>,
    mut cfg: Signal<AppConfig>,
    mut auto_persist_blocked: Signal<bool>,
    notif_sender: &NotificationSender,
    next: &AppConfig,
    explicit_save: bool,
) -> bool {
    if !explicit_save && *auto_persist_blocked.peek() {
        cfg.set(next.clone());
        return false;
    }
    if let Err(err) = save_config_to(&config_path.peek(), next) {
        tracing::warn!(error = %err, explicit_save, "failed to save desktop config");
        notif_sender.emit(config_save_error_alert(err.user_message(), explicit_save));
        return false;
    }
    cfg.set(next.clone());
    if explicit_save {
        auto_persist_blocked.set(false);
    }
    true
}

/// Computes the keyed workspace transition identity for tool and game switches.
///
/// Keeps `Settings` stable across game changes while distinguishing every other
/// `(game, tool)` pair so switching tools, games, or stepping `Alt+Left`/`Alt+Right`
/// history runs the fast workspace settle transition without re-triggering on
/// league or SSE refreshes.
fn workspace_settle_key(tool: ToolId, game: Game) -> String {
    if tool == ToolId::Settings {
        "settings".to_owned()
    } else {
        format!("{game}:{}", tool.slug())
    }
}

/// Formats the polite `aria-live` announcement spoken on SPA route switches.
fn format_route_announcement(tool: ToolId, game: Game) -> String {
    if tool == ToolId::Settings {
        tool.label().to_owned()
    } else {
        format!("{} — {}", tool.label_for(game), game.label())
    }
}

/// Root desktop application shell with collapsible sidebar, live SSE updates,
/// Settings, Best Crafts, Market boards, Crafting boards, and local Calculators.
#[component]
fn App() -> Element {
    use_hook(crate::diagnostics::mark_ui_launched);
    let db_ctx = use_context_provider(DesktopDbContext::open_default);
    let config_path = use_signal(default_config_path);
    let mut focus_price_entry_id = use_signal(|| Option::<u64>::None);
    let focus_price_entry_seq = use_signal(|| 0u64);
    let mut focus_price_market_tab = use_signal(|| false);
    let mut focus_price_handoff = use_signal(|| Option::<OverlayHandoffSnapshot>::None);
    let mut hotkey_recording = use_signal(|| false);
    let (initial_cfg, load_err, cleared_creds_msg) = use_hook(|| {
        match load_config_with_recovery(&config_path.peek()) {
            Ok(loaded) => {
                let recovery_msg = (!loaded.cleared_credentials.is_empty())
                    .then(|| format_cleared_credentials_warning(&loaded.cleared_credentials));
                (loaded.config, None, recovery_msg)
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to load desktop config; falling back to defaults");
                (AppConfig::default(), Some(err.user_message()), None)
            }
        }
    });
    let initial_history_scope = (
        initial_cfg.last_game,
        initial_cfg
            .remembered_league(initial_cfg.last_game)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    );
    let (initial_history, history_startup_err) = use_hook({
        let db_init = db_ctx.clone();
        let (init_game, init_lg) = initial_history_scope.clone();
        move || {
            if let Some(err) = db_init.startup_error_for(StoreKind::PriceHistory) {
                return (PriceHistoryStore::default(), Some(err));
            }
            let Some(handle) = &db_init.db else {
                return (PriceHistoryStore::default(), None);
            };
            let handle_clone = handle.clone();
            match handle.block_on(async move {
                match init_lg {
                    Some(lg) => {
                        handle_clone
                            .load_price_history_for(init_game, Realm::Pc, &lg)
                            .await
                    }
                    None => handle_clone.load_all_price_history().await,
                }
            }) {
                Ok(Ok(store)) => (store, None),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "failed to load price history; starting fresh");
                    (
                        PriceHistoryStore::default(),
                        Some(err.user_message(Some(StoreKind::PriceHistory))),
                    )
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load price history; starting fresh");
                    (
                        PriceHistoryStore::default(),
                        Some(err.user_message(Some(StoreKind::PriceHistory))),
                    )
                }
            }
        }
    });
    let history = use_signal(move || initial_history);
    let history_load_error = use_signal({
        let err = history_startup_err.clone();
        move || err
    });
    let mut loaded_history_scope = use_signal(move || initial_history_scope);
    let db_ctx_sig = use_signal({
        let ctx = db_ctx.clone();
        move || ctx
    });
    let history_handle = use_context_provider(move || {
        PriceHistoryHandle::new(
            history,
            history_load_error,
            db_ctx_sig,
            loaded_history_scope,
        )
    });

    let start_tool = if load_err.is_none() {
        ToolId::Invest
    } else {
        ToolId::Settings
    };

    let cfg = use_signal(move || initial_cfg);
    let has_cleared_creds = cleared_creds_msg.is_some();
    let has_startup_recovery = load_err.is_some() || has_cleared_creds;
    let mut onboarding_mode = use_signal(move || {
        if has_startup_recovery {
            return None;
        }
        let pending = pending_onboarding_steps(&cfg.peek().onboarding_state());
        (!pending.is_empty()).then_some(OnboardingMode::FirstRun { steps: pending })
    });
    let auto_persist_blocked = use_signal(|| has_startup_recovery);
    let mut active_tool = use_signal(move || start_tool);
    let active_settings_tab = use_signal(|| SettingsTab::Connection);
    let active_invest_tab = use_signal(|| InvestTab::Faustus);
    let focus_settings_tab = use_signal(|| Option::<SettingsTab>::None);
    let focus_settings_tab_seq = use_signal(|| 0u64);
    let focus_invest_tab = use_signal(|| Option::<InvestTab>::None);
    let focus_invest_tab_seq = use_signal(|| 0u64);
    let mut focus_market_id = use_signal(|| Option::<i64>::None);
    let mut focus_position_id = use_signal(|| Option::<u64>::None);
    let focus_position_seq = use_signal(|| 0u64);
    let mut focus_order_target = use_signal(|| Option::<OrderFocusTarget>::None);
    let focus_order_seq = use_signal(|| 0u64);
    let mut prefill_corrupted_prices = use_signal(|| Option::<TaintedPrices>::None);
    let prefill_corrupted_seq = use_signal(|| 0u64);
    let mut prefill_poe2_corruption = use_signal(|| Option::<Poe2CorruptionPrefill>::None);
    let prefill_poe2_corruption_seq = use_signal(|| 0u64);
    let mut sidebar_open_mobile = use_signal(|| false);
    let mut rail_flyout = use_signal(RailFlyoutState::default);
    let mut rail_flyout_hover_gen = use_signal(|| 0u64);
    let rail_flyout_focus_seq = use_signal(|| 0u64);
    let mut last_rail_flyout_focus_seq = use_signal(|| 0u64);
    let mut notif_drawer_open = use_signal(|| false);
    let mut quick_switcher_open = use_signal(|| false);
    let mut leagues = use_signal(Vec::<LeagueInfo>::new);
    let mut leagues_loading = use_signal(|| true);
    let mut leagues_error = use_signal(|| Option::<String>::None);

    let leagues_rev = use_signal(|| 0u64);
    let leagues_resync_rev = use_signal(|| 0u64);
    let invest_rev = use_signal(|| 0u64);
    let best_crafts_rev = use_signal(|| 0u64);
    let exchange_rev = use_signal(|| 0u64);
    let spreads_rev = use_signal(|| 0u64);
    let loops_rev = use_signal(|| 0u64);
    let router_rev = use_signal(|| 0u64);
    let swings_rev = use_signal(|| 0u64);
    let shocks_rev = use_signal(|| 0u64);
    let shocks_sse_rev = use_signal(|| 0u64);
    let shocks_radar_resync_rev = use_signal(|| 0u64);
    let conversions_rev = use_signal(|| 0u64);
    let reforge_rev = use_signal(|| 0u64);
    let remnants_rev = use_signal(|| 0u64);
    let runeforging_rev = use_signal(|| 0u64);
    let encounters_rev = use_signal(|| 0u64);
    let gambles_rev = use_signal(|| 0u64);
    let gems_rev = use_signal(|| 0u64);
    let links_rev = use_signal(|| 0u64);
    let beasts_rev = use_signal(|| 0u64);
    let cards_rev = use_signal(|| 0u64);
    let price_index_rev = use_signal(|| 0u64);
    let mod_levels_rev = use_signal(|| 0u64);
    let poe1_filter_rev = use_signal(|| 0u64);
    let poe2_filter_rev = use_signal(|| 0u64);
    let poe1_catalog_rev = use_signal(|| 0u64);
    let poe2_catalog_rev = use_signal(|| 0u64);

    let mut conn_state = use_signal(|| ConnectionState::Disconnected);
    let shutdown_tx = use_hook(|| watch::channel(false).0);
    let (notif_sender, notif_channel_slot) = use_hook({
        let db_init_err = db_ctx.init_error.clone();
        move || {
            let ch = NotificationChannel::new();
            let sender = ch.sender();
            if let Some(msg) = load_err {
                sender.emit(config_load_error_alert(msg));
            }
            if let Some(msg) = cleared_creds_msg {
                sender.emit(config_credentials_recovered_alert(msg));
            }
            if let Some(msg) = db_init_err {
                sender.emit(system_warning(
                    "Local database unavailable",
                    Some(msg),
                    true,
                ));
            } else if let Some(msg) = history_startup_err {
                sender.emit(system_warning(
                    "Could not load price history",
                    Some(msg),
                    true,
                ));
            }
            (sender, Rc::new(RefCell::new(Some(ch))))
        }
    });
    use_hook({
        let db_for_err = db_ctx.clone();
        let notif_for_db_err = notif_sender.clone();
        move || {
            let Some(handle) = db_for_err.db else {
                return;
            };
            let mut rx = handle.subscribe_errors();
            spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok((StoreKind::PriceHistory, msg)) => {
                            notif_for_db_err.emit(price_history_save_error_alert(msg));
                        }
                        Ok((
                            kind @ (StoreKind::Sessions
                            | StoreKind::Orders
                            | StoreKind::Positions
                            | StoreKind::Watchlist),
                            msg,
                        )) => {
                            notif_for_db_err.emit(system_warning(
                                format!("Could not save {}", kind.display_name()),
                                Some(msg),
                                true,
                            ));
                        }
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
    });
    let mut close_detail_seq = use_signal(|| 0u64);

    // Non-reactive per-tool UI state memory shared via context so switching tools
    // preserves search, tabs, filters, and open row selections without re-rendering App.
    let view_mem = use_context_provider(ViewMemoryHandle::default);

    // App-wide responsive viewport flags for modal bottom sheets (< 1120px) and
    // mobile navigation drawer (< 768px), driven by one matchMedia listener pair.
    let mut is_narrow_sheet = use_signal(|| false);
    let mut is_mobile_nav = use_signal(|| false);
    use_context_provider(move || crate::ui::primitives::ViewportSignals { is_narrow_sheet });
    let tip_open_count = use_signal(|| 0usize);
    let mut tip_dismiss_seq = use_signal(|| 0u64);
    use_context_provider(move || crate::ui::primitives::TipDismissSignals {
        open_count: tip_open_count,
        dismiss_seq: tip_dismiss_seq,
    });
    let detail_pane_open_count = use_signal(|| 0usize);
    let mut detail_pane_dismiss_seq = use_signal(|| 0u64);
    use_context_provider(move || DetailPaneDismissSignals {
        open_count: detail_pane_open_count,
        dismiss_seq: detail_pane_dismiss_seq,
    });
    let view_mem_for_switch = view_mem.clone();
    let notif_for_switch = notif_sender.clone();
    use_context_provider(move || LeagueSwitchHandle {
        leagues,
        loading: leagues_loading,
        error: leagues_error,
        on_switch: EventHandler::new({
            let notif_switch = notif_for_switch.clone();
            move |(target_game, target_league): (Game, String)| {
                let mut next = cfg.peek().clone();
                let game_changed = next.last_game != target_game;
                next.last_game = target_game;
                next.set_remembered_league(target_game, target_league);
                prefill_corrupted_prices.set(None);
                view_mem_for_switch.clear_live_corrupted();
                prefill_poe2_corruption.set(None);
                view_mem_for_switch.clear_live_poe2_corruption();
                let _ = persist_cfg(
                    config_path,
                    cfg,
                    auto_persist_blocked,
                    &notif_switch,
                    &next,
                    false,
                );
                focus_market_id.set(None);
                focus_position_id.set(None);
                focus_order_target.set(None);
                if game_changed {
                    focus_price_entry_id.set(None);
                    let mut focus_stab = focus_settings_tab;
                    focus_stab.set(None);
                    let mut focus_itab = focus_invest_tab;
                    focus_itab.set(None);
                    let mut act_itab = active_invest_tab;
                    act_itab.set(InvestTab::from_code(
                        view_mem_for_switch
                            .get_board(ToolId::Invest, target_game)
                            .mode,
                    ));
                    let cur_tool = *active_tool.peek();
                    if !cur_tool.available_for(target_game) {
                        active_tool.set(cur_tool.fallback_for(target_game));
                    }
                }
            }
        }),
        on_retry: EventHandler::new(move |()| bump(leagues_rev)),
    });
    use_future(move || async move {
        let mut eval = dioxus::document::eval(
            r#"
            if (window.__poeMqCleanup) window.__poeMqCleanup();
            const mqSheet = window.matchMedia("(max-width: 1119px)");
            const mqNav = window.matchMedia("(max-width: 767px)");
            const send = () => dioxus.send([Boolean(mqSheet.matches), Boolean(mqNav.matches)]);
            send();
            mqSheet.addEventListener("change", send);
            mqNav.addEventListener("change", send);
            window.__poeMqCleanup = () => {
                mqSheet.removeEventListener("change", send);
                mqNav.removeEventListener("change", send);
            };
            await new Promise(() => {});
            "#,
        );
        while let Ok((narrow, mobile)) = eval.recv::<(bool, bool)>().await {
            if *is_narrow_sheet.peek() != narrow {
                is_narrow_sheet.set(narrow);
            }
            if *is_mobile_nav.peek() != mobile {
                is_mobile_nav.set(mobile);
                if !mobile && *sidebar_open_mobile.peek() {
                    sidebar_open_mobile.set(false);
                }
            }
        }
    });
    use_drop(move || {
        let _ = dioxus::document::eval(
            "if (window.__poeMqCleanup) { window.__poeMqCleanup(); delete window.__poeMqCleanup; }",
        );
    });

    // Keep global hotkey-recording state mirrored to JS so Ctrl+K never intercepts
    // hotkey capture inside Settings.
    use_effect(move || {
        let recording = hotkey_recording();
        let _ = dioxus::document::eval(&format!(
            "window.__poeHotkeyRecording = {};",
            if recording { "true" } else { "false" }
        ));
    });

    // Window-level capture listener for Ctrl+K / Cmd+K quick-switcher toggle so
    // WebView2 browser accelerators never steal the shortcut regardless of focus.
    use_future(move || async move {
        let mut eval = dioxus::document::eval(
            r#"
            if (window.__poeQuickSwitcherCleanup) window.__poeQuickSwitcherCleanup();
            const onKeyDown = (e) => {
                if (window.__poeHotkeyRecording || e.isComposing) return;
                if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && typeof e.key === "string" && e.key.toLowerCase() === "k") {
                    e.preventDefault();
                    e.stopPropagation();
                    if (!e.repeat) dioxus.send(true);
                }
            };
            window.addEventListener("keydown", onKeyDown, true);
            window.__poeQuickSwitcherCleanup = () => {
                window.removeEventListener("keydown", onKeyDown, true);
            };
            await new Promise(() => {});
            "#,
        );
        while let Ok(true) = eval.recv::<bool>().await {
            if !*hotkey_recording.peek() && onboarding_mode.peek().is_none() {
                if !*quick_switcher_open.peek() {
                    sidebar_open_mobile.set(false);
                    rail_flyout.write().close();
                    notif_drawer_open.set(false);
                }
                quick_switcher_open.toggle();
            }
        }
    });
    use_drop(move || {
        let _ = dioxus::document::eval(
            "if (window.__poeQuickSwitcherCleanup) { window.__poeQuickSwitcherCleanup(); delete window.__poeQuickSwitcherCleanup; } delete window.__poeHotkeyRecording;",
        );
    });

    // Click-outside and window-blur dismissal for the collapsed-rail category popover menu.
    use_future(move || async move {
        let mut eval = dioxus::document::eval(
            r#"
            if (window.__poeRailMenuOutsideCleanup) window.__poeRailMenuOutsideCleanup();
            const onPointerDown = (e) => {
                const menu = document.querySelector("[data-rail-cat-menu]");
                if (!menu) return;
                const t = e.target;
                if (t && t.closest && (t.closest("[data-rail-cat-menu]") || t.closest("[data-rail-cat-trigger]"))) {
                    return;
                }
                dioxus.send(true);
            };
            const onBlur = () => {
                if (document.querySelector("[data-rail-cat-menu]")) {
                    dioxus.send(true);
                }
            };
            document.addEventListener("pointerdown", onPointerDown, true);
            window.addEventListener("blur", onBlur);
            window.__poeRailMenuOutsideCleanup = () => {
                document.removeEventListener("pointerdown", onPointerDown, true);
                window.removeEventListener("blur", onBlur);
            };
            await new Promise(() => {});
            "#,
        );
        while let Ok(true) = eval.recv::<bool>().await {
            let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
            rail_flyout_hover_gen.set(next_gen);
            rail_flyout.write().close();
        }
    });
    use_drop(move || {
        cleanup_rail_category_menu_positioning();
        let _ = dioxus::document::eval(
            "if (window.__poeRailMenuOutsideCleanup) { window.__poeRailMenuOutsideCleanup(); delete window.__poeRailMenuOutsideCleanup; }",
        );
    });

    // Focus the mobile drawer when opened and restore focus to the menu button on close
    // (unless closing due to SPA route navigation, which hands focus to `#main-workspace`).
    let mut last_mobile_drawer = use_signal(|| false);
    let mut skip_mobile_focus_restore = use_signal(|| false);
    use_effect(move || {
        let open = sidebar_open_mobile() && is_mobile_nav();
        let prev = *last_mobile_drawer.peek();
        if open != prev {
            last_mobile_drawer.set(open);
            if open {
                skip_mobile_focus_restore.set(false);
                crate::ui::primitives::capture_focus_and_focus_container(
                    "mobile-nav-drawer",
                    "mobile-nav-drawer",
                );
                crate::ui::primitives::activate_modal_focus_guard("mobile-nav-drawer");
            } else {
                crate::ui::primitives::deactivate_modal_focus_guard("mobile-nav-drawer");
                if *skip_mobile_focus_restore.peek() {
                    skip_mobile_focus_restore.set(false);
                    crate::ui::primitives::clear_focus_slot("mobile-nav-drawer");
                    crate::ui::primitives::focus_main_workspace(false);
                } else {
                    crate::ui::primitives::restore_focus_slot(
                        "mobile-nav-drawer",
                        "mobile-nav-drawer",
                    );
                }
            }
        }
    });
    use_drop(move || {
        if *last_mobile_drawer.peek() {
            crate::ui::primitives::deactivate_modal_focus_guard("mobile-nav-drawer");
            if *skip_mobile_focus_restore.peek() {
                crate::ui::primitives::clear_focus_slot("mobile-nav-drawer");
            } else {
                crate::ui::primitives::restore_focus_slot("mobile-nav-drawer", "mobile-nav-drawer");
            }
        }
    });

    // Bounded Back / Forward navigation stack across tool, sub-tab & focus jumps.
    let init_game = cfg.peek().last_game;
    let nav_history = use_signal(move || {
        NavHistory::new(NavEntry {
            game: init_game,
            tool: start_tool,
            sub_tab: match start_tool {
                ToolId::Settings => Some(NavSubTab::Settings(SettingsTab::Connection)),
                ToolId::Invest => Some(NavSubTab::Invest(InvestTab::Faustus)),
                _ => None,
            },
            focus_market_id: None,
            focus_price_entry_id: None,
            focus_position_id: None,
            focus_order_target: None,
        })
    });
    let last_restored_nav = use_hook(|| Rc::new(Cell::new(Option::<NavEntry>::None)));
    let last_restored_for_effect = Rc::clone(&last_restored_nav);
    use_effect(move || {
        let mut nav_hist = nav_history;
        let cur_tool = active_tool();
        let sub_tab = match cur_tool {
            ToolId::Settings => Some(NavSubTab::Settings(active_settings_tab())),
            ToolId::Invest => Some(NavSubTab::Invest(active_invest_tab())),
            _ => None,
        };
        let entry = NavEntry {
            game: cfg().last_game,
            tool: cur_tool,
            sub_tab,
            focus_market_id: focus_market_id(),
            focus_price_entry_id: focus_price_entry_id(),
            focus_position_id: focus_position_id(),
            focus_order_target: focus_order_target(),
        };
        if last_restored_for_effect.get() == Some(entry) {
            last_restored_for_effect.set(None);
            return;
        }
        last_restored_for_effect.set(None);
        if nav_hist.peek().current() != Some(entry) {
            nav_hist.write().push(entry);
        }
    });

    // Passive JS scroll-position memory across unmounted views (zero per-scroll Rust IPC).
    use_hook(|| {
        let _ = document::eval(
            r"
            if (!window.__poeScrollInit) {
              window.__poeScrollInit = true;
              window.__poeScroll = {};
              document.addEventListener('scroll', function(ev) {
                var t = ev.target;
                if (!t || !t.matches) return;
                if (t.getAttribute && t.getAttribute('aria-busy') === 'true') return;
                var isExplicit = t.matches('[data-scroll-restore]');
                if (!isExplicit) {
                  if (!t.matches('.board-card')) return;
                  if (t.closest && t.closest('[data-scroll-restore]')) return;
                }
                var main = document.querySelector('[data-active-view]');
                if (!main) return;
                var key = main.getAttribute('data-active-view');
                if (!key) return;
                var bid = t.getAttribute && t.getAttribute('data-vboard');
                var slot = bid ? (key + '::' + bid) : key;
                window.__poeScroll[slot] = t.scrollTop;
              }, { capture: true, passive: true });
            }
            if (!window.__poeRailFlyoutInit) {
              window.__poeRailFlyoutInit = true;
              var activeItem = null;
              var hideFlyout = function() {
                activeItem = null;
                var el = document.getElementById('sidebar-rail-flyout');
                if (el) {
                  el.setAttribute('data-open', 'false');
                  el.setAttribute('aria-hidden', 'true');
                }
              };
              window.__poeHideRailFlyout = hideFlyout;
              var showFlyout = function(item) {
                var aside = item && item.closest ? item.closest('#mobile-nav-drawer') : null;
                if (!aside || aside.getAttribute('data-collapsed') !== 'true') {
                  hideFlyout();
                  return;
                }
                var label = item.getAttribute('data-rail-label');
                var el = document.getElementById('sidebar-rail-flyout');
                if (!label || !el) return;
                var cat = item.getAttribute('data-rail-cat') || '';
                var kbd = item.getAttribute('data-rail-kbd') || '';
                var catEl = el.querySelector('[data-part=cat]');
                var sepEl = el.querySelector('[data-part=sep]');
                var lblEl = el.querySelector('[data-part=label]');
                var kbdEl = el.querySelector('[data-part=kbd]');
                if (catEl && sepEl) {
                  catEl.textContent = cat;
                  catEl.style.display = cat ? '' : 'none';
                  sepEl.style.display = cat ? '' : 'none';
                }
                if (lblEl) lblEl.textContent = label;
                if (kbdEl) {
                  kbdEl.textContent = kbd;
                  kbdEl.style.display = kbd ? '' : 'none';
                }
                var r = item.getBoundingClientRect();
                var top = Math.max(24, Math.min(window.innerHeight - 24, Math.round(r.top + r.height / 2)));
                var left = Math.round(r.right + 10);
                var wasOpen = el.getAttribute('data-open') === 'true';
                if (!wasOpen) {
                  el.setAttribute('data-snap', 'true');
                }
                el.style.setProperty('--flyout-x', left + 'px');
                el.style.setProperty('--flyout-y', top + 'px');
                if (!wasOpen) {
                  void el.offsetWidth;
                  el.removeAttribute('data-snap');
                }
                el.setAttribute('data-open', 'true');
                el.setAttribute('aria-hidden', 'false');
                activeItem = item;
              };
              document.addEventListener('pointerover', function(ev) {
                var t = ev.target && ev.target.closest ? ev.target.closest('#mobile-nav-drawer[data-collapsed=true] .nav-item[data-rail-label]:not([data-rail-cat-trigger])') : null;
                if (t) {
                  if (t !== activeItem) showFlyout(t);
                } else if (activeItem) {
                  hideFlyout();
                }
              }, true);
              document.addEventListener('pointerout', function(ev) {
                if (!activeItem) return;
                var rel = ev.relatedTarget;
                if (rel && activeItem.contains(rel)) return;
                var next = rel && rel.closest ? rel.closest('#mobile-nav-drawer[data-collapsed=true] .nav-item[data-rail-label]:not([data-rail-cat-trigger])') : null;
                if (!next) hideFlyout();
              }, true);
              document.addEventListener('focusin', function(ev) {
                var t = ev.target && ev.target.closest ? ev.target.closest('#mobile-nav-drawer[data-collapsed=true] .nav-item[data-rail-label]:not([aria-expanded=true])') : null;
                if (t && t.matches(':focus-visible')) {
                  showFlyout(t);
                } else if (activeItem) {
                  hideFlyout();
                }
              }, true);
              document.addEventListener('focusout', function() {
                if (activeItem) hideFlyout();
              }, true);
              document.addEventListener('click', function() {
                if (activeItem) hideFlyout();
              }, true);
              document.addEventListener('scroll', function() {
                if (activeItem) hideFlyout();
              }, { capture: true, passive: true });
              document.addEventListener('keydown', function(ev) {
                if (ev.key === 'Escape' && activeItem) {
                  hideFlyout();
                  if (!document.getElementById('quick-switcher-dialog') && !document.getElementById('notif-history-drawer') && !document.querySelector('[data-rail-cat-menu]')) {
                    ev.preventDefault();
                    ev.stopPropagation();
                  }
                }
              }, true);
              window.addEventListener('blur', hideFlyout);
            }
            ",
        );
        let _ = dioxus::document::eval(crate::ui::primitives::SLIDING_INDICATORS_SCRIPT);
        let _ = dioxus::document::eval(crate::ui::primitives::BOARD_SEARCH_SHORTCUT_SCRIPT);
    });

    let mut leagues_task = use_signal(|| Option::<Task>::None);
    let mut leagues_req_seq = use_signal(|| 0u64);
    let mut sse_shutdown = use_signal(|| Option::<watch::Sender<bool>>::None);
    let mut sse_task = use_signal(|| Option::<Task>::None);
    let mut sse_gen = use_signal(|| 0u64);
    let sse_retry_rev = use_signal(|| 0u64);

    // Construct a single memoized ApiClient for https://api.avarum.io so config
    // changes never rebuild reqwest pools or wipe the ETag cache.
    let api_client_memo = use_memo(|| ApiClient::new().ok());
    let api_client = api_client_memo();

    // Memoize GGG TradeClient at App scope so search/fetch rate-limit buckets persist
    // across item switches, inspector closes, and view navigation.
    let trade_session_memo = use_memo(move || cfg().price_check.poe_session_id);
    let trade_client_memo = use_memo(move || TradeClient::new(&trade_session_memo()).ok());
    let trade_client = trade_client_memo();
    let poeprices_client = use_hook(|| PoePricesClient::new().ok());

    // App-wide live trade floor verifier & 3-minute cross-board quote cache.
    let floor_verify_rev = use_signal(|| 0u64);
    let notif_for_fv = notif_sender.clone();
    let floor_verify = use_context_provider(move || {
        FloorVerifyHandle::new(
            trade_client_memo,
            api_client_memo,
            price_index_rev,
            floor_verify_rev,
            notif_for_fv.clone(),
        )
    });

    // Fetch active leagues whenever memoized client or leagues revision changes,
    // evaluating newly detected public challenge leagues after baseline seeding.
    let league_tracker = use_hook(|| Rc::new(RefCell::new(NewLeagueTracker::default())));
    let mut last_leagues_rev = use_signal(|| 0u64);
    let mut last_leagues_resync = use_signal(|| 0u64);
    let mut last_leagues_client = use_signal(|| Option::<ApiClient>::None);
    let league_tracker_for_fetch = Rc::clone(&league_tracker);
    let notif_for_leagues_effect = notif_sender.clone();
    use_effect(use_reactive(
        &(api_client.clone(), leagues_rev(), leagues_resync_rev()),
        move |(cur_client, rev, resync_rev)| {
            if let Some(prev) = leagues_task.write().take() {
                prev.cancel();
            }
            let seq = leagues_req_seq.peek().wrapping_add(1);
            leagues_req_seq.set(seq);

            let client_changed = *last_leagues_client.peek() != cur_client;
            let resync_changed = *last_leagues_resync.peek() != resync_rev;
            if client_changed || resync_changed {
                last_leagues_client.set(cur_client.clone());
                last_leagues_resync.set(resync_rev);
                league_tracker_for_fetch.borrow_mut().reset_baseline();
            }

            let Some(client) = cur_client else {
                leagues.set(Vec::new());
                leagues_loading.set(false);
                leagues_error.set(None);
                return;
            };
            if client_changed {
                leagues.set(Vec::new());
            }
            if rev != *last_leagues_rev.peek() {
                last_leagues_rev.set(rev);
                client.invalidate_board(BoardEventKind::Leagues);
            }
            leagues_loading.set(true);
            leagues_error.set(None);
            let tracker_task = Rc::clone(&league_tracker_for_fetch);
            let notif_leagues = notif_for_leagues_effect.clone();
            let task = spawn(async move {
                match client.leagues().await {
                    Ok(resp) => {
                        if *leagues_req_seq.peek() == seq {
                            let cur_game = cfg.peek().last_game;
                            let alerts =
                                tracker_task.borrow_mut().evaluate(cur_game, &resp.leagues);
                            for alert in alerts {
                                notif_leagues.emit(alert);
                            }
                            leagues.set(resp.leagues);
                            leagues_error.set(None);
                            leagues_loading.set(false);
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load leagues");
                        if *leagues_req_seq.peek() == seq {
                            leagues_error.set(Some(err.user_message()));
                            leagues_loading.set(false);
                        }
                    }
                }
            });
            leagues_task.set(Some(task));
        },
    ));

    // Maintain a single background SSE subscriber tied to the memoized ApiClient
    // and explicit reconnect requests (e.g. recovering after a paused 401 Auth error).
    let mut resync_task = use_signal(|| Option::<Task>::None);
    let board_invalidation_coalescer =
        use_hook(|| Rc::new(RefCell::new(BoardInvalidationCoalescer::<Task>::default())));
    let board_coalescer_for_sse_effect = Rc::clone(&board_invalidation_coalescer);
    let notif_for_sse_effect = notif_sender.clone();
    use_effect(use_reactive(
        &(api_client.clone(), sse_retry_rev()),
        move |(cur_client, _retry_rev)| {
            if let Some(prev_tx) = sse_shutdown.write().take() {
                let _ = prev_tx.send(true);
            }
            if let Some(prev_task) = sse_task.write().take() {
                prev_task.cancel();
            }
            if let Some(prev_resync) = resync_task.write().take() {
                prev_resync.cancel();
            }
            board_coalescer_for_sse_effect
                .borrow_mut()
                .clear_with(Task::cancel);
            let gen_id = sse_gen.peek().wrapping_add(1);
            sse_gen.set(gen_id);

            let Some(client) = cur_client else {
                conn_state.set(ConnectionState::Disconnected);
                return;
            };

            let mut needs_resync_on_live = is_disrupted_connection_state(&conn_state.peek());
            let (tx, rx) = watch::channel(false);
            sse_shutdown.set(Some(tx));

            let bump_all = move || {
                bump(leagues_resync_rev);
                bump(shocks_radar_resync_rev);
                bump(leagues_rev);
                bump(invest_rev);
                bump(best_crafts_rev);
                bump(exchange_rev);
                bump(spreads_rev);
                bump(loops_rev);
                bump(router_rev);
                bump(swings_rev);
                bump(shocks_rev);
                bump(conversions_rev);
                bump(reforge_rev);
                bump(remnants_rev);
                bump(runeforging_rev);
                bump(encounters_rev);
                bump(gambles_rev);
                bump(gems_rev);
                bump(links_rev);
                bump(beasts_rev);
                bump(cards_rev);
                bump(price_index_rev);
                bump(mod_levels_rev);
                bump(poe1_filter_rev);
                bump(poe2_filter_rev);
            };

            let bump_board_target =
                move |target: BoardBumpTarget, bump_shocks_sse: bool| match target {
                    BoardBumpTarget::Leagues => bump(leagues_rev),
                    BoardBumpTarget::Invest => bump(invest_rev),
                    BoardBumpTarget::BestCrafts => bump(best_crafts_rev),
                    BoardBumpTarget::Exchange => bump(exchange_rev),
                    BoardBumpTarget::Spreads => bump(spreads_rev),
                    BoardBumpTarget::Loops => bump(loops_rev),
                    BoardBumpTarget::Router => bump(router_rev),
                    BoardBumpTarget::Swings => bump(swings_rev),
                    BoardBumpTarget::Shocks => {
                        bump(shocks_rev);
                        if bump_shocks_sse {
                            bump(shocks_sse_rev);
                        }
                    }
                    BoardBumpTarget::Conversions => bump(conversions_rev),
                    BoardBumpTarget::Reforge => bump(reforge_rev),
                    BoardBumpTarget::Remnants => bump(remnants_rev),
                    BoardBumpTarget::Runeforging => bump(runeforging_rev),
                    BoardBumpTarget::Encounters => bump(encounters_rev),
                    BoardBumpTarget::Gambles => bump(gambles_rev),
                    BoardBumpTarget::Gems => bump(gems_rev),
                    BoardBumpTarget::Links => bump(links_rev),
                    BoardBumpTarget::Beasts => bump(beasts_rev),
                    BoardBumpTarget::Cards => bump(cards_rev),
                    BoardBumpTarget::PriceIndex => bump(price_index_rev),
                    BoardBumpTarget::ModLevels => bump(mod_levels_rev),
                    BoardBumpTarget::Poe1Filter => bump(poe1_filter_rev),
                    BoardBumpTarget::Poe2Filter => bump(poe2_filter_rev),
                };

            let notif_for_sse = notif_for_sse_effect.clone();
            let coalescer_for_sse = Rc::clone(&board_coalescer_for_sse_effect);
            let task = spawn(async move {
                let mut sse_alerts = SseAlertTracker::new(gen_id);
                let coalescer_for_state = Rc::clone(&coalescer_for_sse);
                let coalescer_for_event = Rc::clone(&coalescer_for_sse);
                client
                    .run_event_stream(
                        rx,
                        move |state| {
                            if *sse_gen.peek() != gen_id {
                                return;
                            }
                            if let Some(alert) = sse_alerts.on_state(&state) {
                                notif_for_sse.emit(alert);
                            }
                            let is_disrupted_or_disconnected =
                                is_disrupted_connection_state(&state)
                                    || matches!(state, ConnectionState::Disconnected);
                            let should_resync = transition_sse_live_resync(
                                &conn_state.peek(),
                                &state,
                                &mut needs_resync_on_live,
                            );
                            conn_state.set(state);
                            if is_disrupted_or_disconnected {
                                coalescer_for_state.borrow_mut().clear_with(Task::cancel);
                            }
                            if should_resync {
                                if let Some(prev_resync) = resync_task.write().take() {
                                    prev_resync.cancel();
                                }
                                coalescer_for_state.borrow_mut().clear_with(Task::cancel);
                                bump_all();
                            }
                        },
                        move |event| {
                            if *sse_gen.peek() != gen_id {
                                return;
                            }
                            match event {
                                ServerEvent::Resync => {
                                    if let Some(prev_resync) = resync_task.write().take() {
                                        prev_resync.cancel();
                                    }
                                    coalescer_for_event.borrow_mut().clear_with(Task::cancel);
                                    let delay = crate::api::random_jitter_up_to(
                                        crate::api::RESYNC_DISPATCH_MAX_JITTER,
                                    );
                                    let coalescer_for_resync = Rc::clone(&coalescer_for_event);
                                    let task = spawn(async move {
                                        tokio::time::sleep(delay).await;
                                        if *sse_gen.peek() == gen_id {
                                            coalescer_for_resync
                                                .borrow_mut()
                                                .clear_with(Task::cancel);
                                            bump_all();
                                        }
                                    });
                                    resync_task.set(Some(task));
                                }
                                ServerEvent::Board(ev) => {
                                    let active_game = cfg.peek().last_game;
                                    let active_league = if ev.kind == BoardEventKind::Shocks
                                        && ev.game == active_game
                                    {
                                        pick_default_league(
                                            &leagues.peek(),
                                            ev.game,
                                            cfg.peek().remembered_league(ev.game),
                                        )
                                    } else {
                                        None
                                    };
                                    let pinned_filter_league =
                                        if ev.kind == BoardEventKind::FilterEconomy {
                                            resolve_pinned_filter_league(
                                                &leagues.peek(),
                                                &cfg.peek().filter_profile(ev.game),
                                                cfg.peek().remembered_league(ev.game),
                                            )
                                        } else {
                                            None
                                        };
                                    for action in resolve_board_invalidation_actions(
                                        &ev,
                                        active_game,
                                        active_league.as_deref(),
                                        pinned_filter_league.as_deref(),
                                    ) {
                                        let maybe_seq =
                                            coalescer_for_event.borrow_mut().enqueue(action);
                                        if let Some(seq) = maybe_seq {
                                            let delay = crate::api::board_invalidation_jitter();
                                            let coalescer_task = Rc::clone(&coalescer_for_event);
                                            let task = spawn(async move {
                                                tokio::time::sleep(delay).await;
                                                let due = coalescer_task
                                                    .borrow_mut()
                                                    .take_due(action.target, seq);
                                                if let Some(bump_shocks_sse) = due
                                                    && *sse_gen.peek() == gen_id
                                                {
                                                    bump_board_target(
                                                        action.target,
                                                        bump_shocks_sse,
                                                    );
                                                }
                                            });
                                            coalescer_for_event.borrow_mut().attach_task(
                                                action.target,
                                                seq,
                                                task,
                                            );
                                        }
                                    }
                                }
                            }
                        },
                    )
                    .await;
            });
            sse_task.set(Some(task));
        },
    ));

    let current_cfg = cfg();
    let cur_game = current_cfg.last_game;
    let league_list = leagues();
    let league_groups = group_leagues(&league_list, cur_game);
    let leagues_empty = league_groups.is_empty();
    let active_league = pick_default_league(
        &league_list,
        cur_game,
        current_cfg.remembered_league(cur_game),
    );
    let effective_history_league = active_league.clone().or_else(|| {
        current_cfg
            .remembered_league(cur_game)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let next_history_scope = (cur_game, effective_history_league);
    if *loaded_history_scope.peek() != next_history_scope {
        loaded_history_scope.set(next_history_scope.clone());
        if history_load_error.peek().is_none() {
            let _ = history_handle
                .reload_for_scope(next_history_scope.0, next_history_scope.1.as_deref());
        }
    }

    // Lightweight background evaluator for live `Shocks` & abrupt supply-dump alerts.
    // Reuses `ApiClient`'s ETag cache and seeds baseline silently on boot, resync,
    // game/league switches, or category re-enable.
    let market_alerts_enabled = use_memo(move || {
        let n = cfg().notifications;
        n.enabled && n.category_prefs(NotificationCategory::Market).enabled
    });
    let shocks_radar = use_hook(|| Rc::new(RefCell::new(ShocksRadarEvaluator::default())));
    let mut shocks_radar_task = use_signal(|| Option::<Task>::None);
    let mut shocks_radar_seq = use_signal(|| 0u64);
    let mut last_radar_scope = use_signal(|| Option::<(ApiClient, Game, String)>::None);
    let mut last_radar_resync = use_signal(|| 0u64);
    let mut last_radar_enabled = use_signal(|| false);
    let shocks_radar_for_effect = Rc::clone(&shocks_radar);
    let notif_for_radar_effect = notif_sender.clone();
    use_effect(use_reactive(
        &(
            api_client.clone(),
            cur_game,
            active_league.clone(),
            market_alerts_enabled(),
            shocks_radar_resync_rev(),
            shocks_sse_rev(),
        ),
        move |(cur_client, g, cur_lg, enabled, resync_rev, _sse_rev)| {
            if let Some(prev) = shocks_radar_task.write().take() {
                prev.cancel();
            }
            let seq = shocks_radar_seq.peek().wrapping_add(1);
            shocks_radar_seq.set(seq);

            let (Some(client), Some(lg)) = (cur_client, cur_lg) else {
                shocks_radar_for_effect.borrow_mut().reset_baseline();
                last_radar_scope.set(None);
                last_radar_resync.set(resync_rev);
                last_radar_enabled.set(enabled);
                return;
            };
            if !enabled {
                shocks_radar_for_effect.borrow_mut().reset_baseline();
                last_radar_scope.set(None);
                last_radar_resync.set(resync_rev);
                last_radar_enabled.set(false);
                return;
            }

            let scope = (client.clone(), g, lg.clone());
            let scope_changed = last_radar_scope.peek().as_ref() != Some(&scope);
            let resync_changed = *last_radar_resync.peek() != resync_rev;
            let just_enabled = !*last_radar_enabled.peek();
            if scope_changed || resync_changed || just_enabled {
                shocks_radar_for_effect.borrow_mut().reset_baseline();
                last_radar_scope.set(Some(scope));
                last_radar_resync.set(resync_rev);
                last_radar_enabled.set(true);
            }

            let radar_task = Rc::clone(&shocks_radar_for_effect);
            let notif_radar = notif_for_radar_effect.clone();
            let task = spawn(async move {
                match client.shocks(g, &lg).await {
                    Ok(board) => {
                        if *shocks_radar_seq.peek() != seq {
                            return;
                        }
                        let alerts = radar_task.borrow_mut().evaluate(g, &lg, &board);
                        // Emit lowest-conviction first so highest-conviction Critical alerts
                        // survive FIFO `max_visible` eviction, land at top of History, and win HUD audio.
                        for alert in alerts.into_iter().rev() {
                            notif_radar.emit(alert);
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%g, league = %lg, error = %err, "market radar shocks fetch failed");
                    }
                }
            });
            shocks_radar_task.set(Some(task));
        },
    ));

    let collapsed = current_cfg.sidebar_collapsed;

    let conn_snapshot = conn_state();
    let (conn_label, conn_cls) = conn_snapshot.status_display();
    let conn_tooltip = conn_snapshot.status_tooltip();

    let sections = sidebar_sections(cur_game);

    let chrome = use_window_chrome();
    let window_state = chrome.snapshot();
    let frame_cls = window_frame_classes(window_state);

    let notif_for_dnd = notif_sender.clone();
    let toggle_dnd = use_callback(move |()| {
        let mut next = cfg.peek().clone();
        next.notifications.dnd = !next.notifications.dnd;
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_dnd,
            &next,
            false,
        );
    });

    let client_log = use_client_log_watcher(cfg, shutdown_tx.clone());

    let sessions_handle = use_sessions_controller(SessionsControllerArgs {
        active_game: cur_game,
        active_league: active_league.clone(),
        api_client: api_client.clone(),
        price_index_rev,
        client_log_rx: client_log.state_rx.clone(),
        shutdown_tx: shutdown_tx.clone(),
        notif_sender: notif_sender.clone(),
    });

    let _flips_handle = use_flips_controller(FlipsControllerArgs {
        active_game: cur_game,
        active_league: active_league.clone(),
        client_log_rx: client_log.state_rx.clone(),
        price_index: sessions_handle.price_index,
        shutdown_tx: shutdown_tx.clone(),
    });

    let _merchant_handle =
        use_merchant_controller(sessions_handle.price_index, cur_game, active_league.clone());

    let overlay_ctrl = use_overlay_controller(
        &OverlayRuntimeSignals {
            cfg,
            config_path,
            auto_persist_blocked,
            leagues,
            history,
            active_tool,
            focus_market_id,
            focus_price_entry_id,
            focus_price_entry_seq,
            focus_price_market_tab,
            focus_price_handoff,
            prefill_poe2_corruption,
            prefill_poe2_corruption_seq,
            hotkey_recording,
            price_index_rev,
            catalog_refreshed_rev: [poe1_catalog_rev, poe2_catalog_rev],
        },
        api_client.as_ref(),
        trade_client.as_ref(),
        poeprices_client.as_ref(),
        shared_stylesheet(),
        shared_auxiliary_stylesheet(),
        shutdown_tx.clone(),
        notif_sender.clone(),
        toggle_dnd,
    );

    let view_mem_for_notif = view_mem.clone();
    let notif_for_nav = notif_sender.clone();
    let on_notif_navigate = use_callback(move |target: NotificationNavTarget| {
        let mut next = cfg.peek().clone();
        let mut cfg_changed = false;
        let dest_game = target.game.unwrap_or(next.last_game);
        if next.last_game != dest_game {
            next.last_game = dest_game;
            cfg_changed = true;
        }
        if let Some(lg) = target.league
            && next.remembered_league(dest_game) != Some(lg.as_str())
        {
            next.set_remembered_league(dest_game, lg);
            cfg_changed = true;
        }
        if cfg_changed {
            prefill_corrupted_prices.set(None);
            view_mem_for_notif.clear_live_corrupted();
            prefill_poe2_corruption.set(None);
            view_mem_for_notif.clear_live_poe2_corruption();
            let _ = persist_cfg(
                config_path,
                cfg,
                auto_persist_blocked,
                &notif_for_nav,
                &next,
                false,
            );
        }
        let dest_tool = if target.tool.available_for(dest_game) {
            target.tool
        } else {
            target.tool.fallback_for(dest_game)
        };
        focus_market_id.set(target.focus_market_id);
        focus_position_id.set(target.focus_position_id);
        if target.focus_position_id.is_some() {
            let mut act_itab = active_invest_tab;
            act_itab.set(InvestTab::Positions);
            bump(focus_position_seq);
        }
        focus_order_target.set(target.focus_order_id.map(OrderFocusTarget::Order));
        if target.focus_order_id.is_some() {
            let mut act_itab = active_invest_tab;
            act_itab.set(InvestTab::Orders);
            bump(focus_order_seq);
        } else if dest_tool == ToolId::Invest && target.focus_position_id.is_none() {
            let mut act_itab = active_invest_tab;
            act_itab.set(InvestTab::from_code(
                view_mem_for_notif.get_board(ToolId::Invest, dest_game).mode,
            ));
        }
        let mut focus_itab = focus_invest_tab;
        focus_itab.set(None);
        focus_price_entry_id.set(None);
        focus_price_market_tab.set(false);
        let mut focus_stab = focus_settings_tab;
        focus_stab.set(None);
        prefill_corrupted_prices.set(None);
        prefill_poe2_corruption.set(None);
        active_tool.set(dest_tool);
        if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
            skip_mobile_focus_restore.set(true);
        }
        sidebar_open_mobile.set(false);
        notif_drawer_open.set(false);
    });

    let notif_for_hud_pos = notif_sender.clone();
    let on_hud_position_change = use_callback(move |update: HudPositionUpdate| {
        let mut next = cfg.peek().clone();
        match update {
            HudPositionUpdate::Custom(pos) => {
                next.notifications.hud_custom_position = Some(pos.normalized());
            }
            HudPositionUpdate::Reset => {
                next.notifications.reset_hud_position();
            }
        }
        if next.notifications != cfg.peek().notifications {
            if next.has_persistable_connection_fields() {
                let _ = persist_cfg(
                    config_path,
                    cfg,
                    auto_persist_blocked,
                    &notif_for_hud_pos,
                    &next,
                    false,
                );
            } else {
                let mut cfg_sig = cfg;
                cfg_sig.set(next);
            }
        }
    });

    let notif_for_push_sync = notif_sender.clone();
    let on_push_sync_commit = use_callback(move |commit: PushSyncCommit| {
        let mut next = cfg.peek().clone();
        if commit.enable_server_24x7 {
            next.notifications.push.server_24x7_enabled = true;
        }
        if commit.ack_token_clear {
            next.notifications.push.ntfy_token_clear_pending = false;
        }
        if next.notifications != cfg.peek().notifications {
            if next.has_persistable_connection_fields() {
                let _ = persist_cfg(
                    config_path,
                    cfg,
                    auto_persist_blocked,
                    &notif_for_push_sync,
                    &next,
                    false,
                );
            } else {
                let mut cfg_sig = cfg;
                cfg_sig.set(next);
            }
        }
    });

    let notif_bus = use_notification_controller(NotificationControllerArgs {
        cfg,
        main_focused: chrome.focused,
        api_client: api_client.clone(),
        stylesheet: shared_auxiliary_stylesheet(),
        shutdown_tx: shutdown_tx.clone(),
        on_navigate: on_notif_navigate,
        on_hud_position_change,
        on_push_sync_commit,
        channel: notif_channel_slot.borrow_mut().take(),
        client_log_rx: Some(client_log.state_rx.clone()),
        connection_state: conn_state,
    });

    let updater_ctrl = crate::updater::use_updater_controller(
        cfg,
        api_client.as_ref(),
        &notif_sender,
        shutdown_tx.clone(),
    );

    let mut install_preflight_busy = use_signal(|| false);
    let notif_for_install = notif_sender.clone();
    let on_install_update = use_callback(move |()| {
        if *install_preflight_busy.peek() {
            return;
        }
        let Some(staged) = updater_ctrl.status.peek().ready_update().cloned() else {
            return;
        };
        install_preflight_busy.set(true);
        let notif_err = notif_for_install.clone();
        spawn(async move {
            let check = crate::updater::preflight_staged_installer(&staged).await;
            match check {
                Ok(()) => {
                    crate::updater::set_pending_update_handoff(staged);
                    overlay_ctrl.quit_for_update();
                }
                Err(err) => {
                    install_preflight_busy.set(false);
                    let msg = err.user_message();
                    tracing::warn!(
                        version = %staged.version,
                        error = %err,
                        "update pre-flight verification failed"
                    );
                    updater_ctrl.report_error(msg.clone(), Some(staged.release_notes_url.clone()));
                    notif_err.emit(
                        crate::notifications::NotificationRequest::interactive(
                            NotificationCategory::System,
                            crate::notifications::NotificationSeverity::Warning,
                            "Update could not start",
                        )
                        .with_summary(msg)
                        .with_action(crate::notifications::NotificationAction::callback(
                            crate::notifications::system::UPDATE_ACTION_NOTES,
                            "Release notes",
                            staged.release_notes_url,
                            crate::notifications::NotificationActionStyle::Secondary,
                        ))
                        .with_dedupe(
                            format!("system:update-handoff-error:{}", staged.version),
                            std::time::Duration::from_secs(10),
                        ),
                    );
                }
            }
        });
    });

    let on_open_release_notes = use_callback(move |url: String| {
        crate::updater::UpdaterController::open_release_notes(&url);
    });

    let shutdown_for_upd_cb = shutdown_tx.clone();
    use_future(move || {
        let mut rx = notif_bus.subscribe_events();
        let mut shutdown_rx = shutdown_for_upd_cb.subscribe();
        async move {
            if *shutdown_rx.borrow() {
                return;
            }
            loop {
                let evt = tokio::select! {
                    res = rx.recv() => match res {
                        Ok(ev) => ev,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    },
                    res = shutdown_rx.changed() => {
                        if res.is_err() || *shutdown_rx.borrow() {
                            return;
                        }
                        continue;
                    }
                };
                if let crate::notifications::NotificationEvent::ActionInvoked {
                    action_id,
                    payload,
                    ..
                } = evt
                {
                    if action_id == crate::notifications::system::UPDATE_ACTION_RESTART {
                        on_install_update.call(());
                    } else if action_id == crate::notifications::system::UPDATE_ACTION_NOTES {
                        on_open_release_notes.call(payload);
                    }
                }
            }
        }
    });

    let _boss_tracker = use_boss_tracker(
        cfg,
        leagues,
        api_client.clone(),
        client_log.state_rx.clone(),
        &notif_bus,
        encounters_rev,
        db_ctx.clone(),
        shutdown_tx,
    );

    let first_run_onboarding = matches!(onboarding_mode(), Some(OnboardingMode::FirstRun { .. }));
    let filter_ctrl = use_filter_sync_controller(
        cfg,
        leagues,
        api_client.as_ref(),
        poe1_filter_rev,
        poe2_filter_rev,
        first_run_onboarding,
    );

    let on_toggle_notif_drawer = use_callback(move |()| {
        quick_switcher_open.set(false);
        sidebar_open_mobile.set(false);
        rail_flyout.write().close();
        notif_drawer_open.toggle();
    });

    let on_toggle_quick_switcher = use_callback(move |()| {
        if !*quick_switcher_open.peek() {
            sidebar_open_mobile.set(false);
            rail_flyout.write().close();
            notif_drawer_open.set(false);
        }
        quick_switcher_open.toggle();
    });

    let open_tool_cb = use_callback({
        let view_mem_for_open = view_mem.clone();
        move |tool: ToolId| {
            let mut focus_mkt = focus_market_id;
            let mut focus_pos = focus_position_id;
            let mut focus_ord = focus_order_target;
            let mut focus_pe = focus_price_entry_id;
            let mut focus_mkt_tab = focus_price_market_tab;
            let mut focus_handoff = focus_price_handoff;
            let mut focus_stab = focus_settings_tab;
            let mut focus_itab = focus_invest_tab;
            let mut prefill = prefill_corrupted_prices;
            let mut prefill_p2c = prefill_poe2_corruption;
            let mut tool_sig = active_tool;
            let mut mob_sig = sidebar_open_mobile;
            let mut skip_mob_restore = skip_mobile_focus_restore;
            focus_mkt.set(None);
            focus_pos.set(None);
            focus_ord.set(None);
            focus_pe.set(None);
            focus_mkt_tab.set(false);
            focus_handoff.set(None);
            focus_stab.set(None);
            focus_itab.set(None);
            prefill.set(None);
            prefill_p2c.set(None);
            if tool == ToolId::Invest {
                let mut act_itab = active_invest_tab;
                act_itab.set(InvestTab::from_code(
                    view_mem_for_open
                        .get_board(ToolId::Invest, cfg.peek().last_game)
                        .mode,
                ));
            }
            tool_sig.set(tool);
            let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
            rail_flyout_hover_gen.set(next_gen);
            rail_flyout.write().close();
            if *mob_sig.peek() && *is_mobile_nav.peek() {
                skip_mob_restore.set(true);
            }
            mob_sig.set(false);
        }
    });
    let open_tool = move |tool: ToolId| open_tool_cb.call(tool);

    let open_watchlist = use_callback(move |()| open_tool(ToolId::Watchlist));
    let _watchlist_handle = use_watchlist_controller(WatchlistControllerArgs {
        cfg,
        active_tool,
        active_league: active_league.clone(),
        api_client: api_client.clone(),
        exchange_rev,
        shocks_rev,
        swings_rev,
        spreads_rev,
        best_crafts_rev,
        on_open_watchlist: open_watchlist,
        notif_sender: notif_sender.clone(),
    });
    let _positions_handle = use_positions_controller(PositionsControllerArgs {
        cfg,
        active_tool,
        active_league: active_league.clone(),
        api_client: api_client.clone(),
        exchange_rev,
        notif_sender: notif_sender.clone(),
    });
    let on_open_orders = use_callback(move |order_id: Option<u64>| {
        focus_market_id.set(None);
        focus_position_id.set(None);
        focus_order_target.set(Some(
            order_id.map_or(OrderFocusTarget::Tab, OrderFocusTarget::Order),
        ));
        let mut act_itab = active_invest_tab;
        act_itab.set(InvestTab::Orders);
        let mut focus_itab = focus_invest_tab;
        focus_itab.set(None);
        bump(focus_order_seq);
        focus_price_entry_id.set(None);
        focus_price_market_tab.set(false);
        focus_price_handoff.set(None);
        let mut focus_stab = focus_settings_tab;
        focus_stab.set(None);
        prefill_corrupted_prices.set(None);
        prefill_poe2_corruption.set(None);
        active_tool.set(ToolId::Invest);
        if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
            skip_mobile_focus_restore.set(true);
        }
        sidebar_open_mobile.set(false);
    });
    let _orders_handle = use_orders_controller(OrdersControllerArgs {
        cfg,
        active_tool,
        active_league: active_league.clone(),
        api_client: api_client.clone(),
        exchange_rev,
        shocks_rev,
        notif_sender: notif_sender.clone(),
        on_open_orders,
    });

    let view_mem_for_settings = view_mem.clone();
    let open_settings_tab = move |tab: SettingsTab| {
        view_mem_for_settings.set_settings_tab(tab);
        let mut act_stab = active_settings_tab;
        act_stab.set(tab);
        open_tool(ToolId::Settings);
        let mut focus_stab = focus_settings_tab;
        focus_stab.set(Some(tab));
        bump(focus_settings_tab_seq);
    };
    let open_invest_tab = move |tab: InvestTab| {
        open_tool(ToolId::Invest);
        let mut act_itab = active_invest_tab;
        act_itab.set(tab);
        let mut focus_itab = focus_invest_tab;
        focus_itab.set(Some(tab));
        bump(focus_invest_tab_seq);
    };
    let open_connection_settings = use_callback({
        let open_settings_tab = open_settings_tab.clone();
        move |()| {
            quick_switcher_open.set(false);
            open_settings_tab(SettingsTab::Connection);
        }
    });

    let on_market_navigate = use_callback({
        let view_mem_for_mkt = view_mem.clone();
        move |target: MarketNavTarget| {
            focus_market_id.set(target.market_id);
            focus_position_id.set(None);
            focus_order_target.set(None);
            focus_price_entry_id.set(None);
            focus_price_market_tab.set(false);
            let mut focus_stab = focus_settings_tab;
            focus_stab.set(None);
            let mut focus_itab = focus_invest_tab;
            focus_itab.set(None);
            prefill_corrupted_prices.set(None);
            prefill_poe2_corruption.set(None);
            if target.tool == ToolId::Invest {
                let mut act_itab = active_invest_tab;
                act_itab.set(InvestTab::from_code(
                    view_mem_for_mkt
                        .get_board(ToolId::Invest, cfg.peek().last_game)
                        .mode,
                ));
            }
            active_tool.set(target.tool);
            if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
                skip_mobile_focus_restore.set(true);
            }
            sidebar_open_mobile.set(false);
        }
    });

    let on_open_corrupted = move |prices: Option<TaintedPrices>| {
        prefill_corrupted_prices.set(prices);
        bump(prefill_corrupted_seq);
        prefill_poe2_corruption.set(None);
        focus_market_id.set(None);
        focus_position_id.set(None);
        focus_order_target.set(None);
        focus_price_entry_id.set(None);
        focus_price_market_tab.set(false);
        let mut focus_stab = focus_settings_tab;
        focus_stab.set(None);
        let mut focus_itab = focus_invest_tab;
        focus_itab.set(None);
        active_tool.set(ToolId::CorruptedLinks);
        if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
            skip_mobile_focus_restore.set(true);
        }
        sidebar_open_mobile.set(false);
    };

    let on_open_poe2_corruption = move |prefill: Poe2CorruptionPrefill| {
        prefill_poe2_corruption.set(Some(prefill));
        bump(prefill_poe2_corruption_seq);
        prefill_corrupted_prices.set(None);
        focus_market_id.set(None);
        focus_position_id.set(None);
        focus_order_target.set(None);
        focus_price_entry_id.set(None);
        focus_price_market_tab.set(false);
        let mut focus_stab = focus_settings_tab;
        focus_stab.set(None);
        let mut focus_itab = focus_invest_tab;
        focus_itab.set(None);
        active_tool.set(ToolId::Poe2Corruption);
        if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
            skip_mobile_focus_restore.set(true);
        }
        sidebar_open_mobile.set(false);
    };

    let active_view_key = format!(
        "{cur_game}:{}:{}",
        active_league.as_deref().unwrap_or(""),
        active_tool().slug()
    );
    let workspace_key = workspace_settle_key(active_tool(), cur_game);
    let mut prev_workspace_key = use_signal(|| workspace_key.clone());
    let mut workspace_switch_seq = use_signal(|| 0u64);
    let workspace_focus_seq = use_signal(|| 0u64);
    let mut route_announcement = use_signal(String::new);
    if *prev_workspace_key.peek() != workspace_key {
        prev_workspace_key.set(workspace_key.clone());
        let next = workspace_switch_seq.peek().wrapping_add(1);
        workspace_switch_seq.set(next);
        route_announcement.set(format_route_announcement(active_tool(), cur_game));
        bump(workspace_focus_seq);
    }
    let cur_ws_seq = *workspace_switch_seq.peek();
    let mut last_focused_ws_seq = use_signal(|| 0u64);
    use_effect(use_reactive(&workspace_focus_seq(), move |seq| {
        if seq != *last_focused_ws_seq.peek() {
            last_focused_ws_seq.set(seq);
            if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
                return;
            }
            crate::ui::primitives::focus_main_workspace(false);
        }
    }));

    let in_mobile = is_mobile_nav();
    let mobile_drawer_open = sidebar_open_mobile() && in_mobile;
    let mobile_drawer_phase = use_presence(mobile_drawer_open, DEFAULT_EXIT_MS);
    let mobile_drawer_mounted = mobile_drawer_phase.is_mounted() && in_mobile;
    let mobile_drawer_exiting = mobile_drawer_phase.is_exiting() && in_mobile;
    let show_expanded_nav = sidebar_shows_expanded_nav(collapsed, in_mobile, mobile_drawer_mounted);
    let is_rail = !show_expanded_nav;
    let schedule_rail_hover_close = use_callback(move |()| {
        let hover_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
        rail_flyout_hover_gen.set(hover_gen);
        spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(RAIL_MENU_HOVER_CLOSE_MS)).await;
            if *rail_flyout_hover_gen.peek() == hover_gen {
                rail_flyout.write().on_hover_leave();
            }
        });
    });
    use_effect(use_reactive(&is_rail, move |collapsed_rail| {
        if !collapsed_rail {
            let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
            rail_flyout_hover_gen.set(next_gen);
            rail_flyout.write().close();
            cleanup_rail_category_menu_positioning();
            let _ = document::eval("if (window.__poeHideRailFlyout) window.__poeHideRailFlyout();");
        }
    }));
    use_effect(use_reactive(&active_tool(), move |_next_tool| {
        if rail_flyout.peek().open_category().is_some() {
            let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
            rail_flyout_hover_gen.set(next_gen);
            rail_flyout.write().close();
            cleanup_rail_category_menu_positioning();
        }
    }));
    use_effect(use_reactive(
        &(
            is_rail,
            rail_flyout().open_category(),
            cur_game,
            rail_flyout_focus_seq(),
        ),
        move |(collapsed_rail, open_cat, _g, focus_seq)| {
            if !collapsed_rail {
                cleanup_rail_category_menu_positioning();
                return;
            }
            let Some(cat) = open_cat else {
                cleanup_rail_category_menu_positioning();
                return;
            };
            let _ = document::eval("if (window.__poeHideRailFlyout) window.__poeHideRailFlyout();");
            let should_focus = focus_seq != *last_rail_flyout_focus_seq.peek();
            if should_focus {
                last_rail_flyout_focus_seq.set(focus_seq);
            }
            position_rail_category_menu(cat, should_focus);
        },
    ));
    use_effect(use_reactive(&active_view_key, move |view_key| {
        let key_json = serde_json::to_string(&view_key).unwrap_or_else(|_| "\"\"".to_owned());
        let _ = document::eval(&format!(
            r"
            (function(key) {{
              var store = window.__poeScroll;
              if (!store) return;
              var prefix = key + '::';
              var hasAny = (store[key] || 0) > 0;
              if (!hasAny) {{
                for (var k in store) {{
                  if (k.indexOf(prefix) === 0 && store[k] > 0) {{
                    hasAny = true;
                    break;
                  }}
                }}
              }}
              if (!hasAny) return;
              var tries = 0;
              function apply() {{
                var main = document.querySelector('[data-active-view]');
                if (!main || main.getAttribute('data-active-view') !== key) return;
                var pending = false;
                var vboards = main.querySelectorAll('[data-vboard]:not([aria-busy=true])');
                if (vboards.length > 0) {{
                  for (var i = 0; i < vboards.length; i++) {{
                    var vb = vboards[i];
                    var bid = vb.getAttribute('data-vboard');
                    var target = store[prefix + bid] || 0;
                    if (target <= 0 || vb.scrollTop > 0) continue;
                    if (vb.scrollHeight > vb.clientHeight) {{
                      vb.scrollTop = target;
                    }} else {{
                      pending = true;
                    }}
                  }}
                }} else {{
                  var target = store[key] || 0;
                  if (target > 0) {{
                    var el = main.querySelector('[data-scroll-restore]')
                      || main.querySelector('.board-card:not([aria-busy=true])');
                    if (el && el.scrollTop === 0) {{
                      if (el.scrollHeight > el.clientHeight) {{
                        el.scrollTop = target;
                      }} else {{
                        pending = true;
                      }}
                    }} else if (!el) {{
                      pending = true;
                    }}
                  }}
                }}
                if (pending && ++tries < 20) setTimeout(apply, 60);
              }}
              requestAnimationFrame(apply);
            }})({key_json});
            "
        ));
    }));

    let can_back = nav_history.read().can_back_for(cur_game);
    let can_forward = nav_history.read().can_forward_for(cur_game);
    let restore_nav_entry = {
        let view_mem_for_nav = view_mem.clone();
        let restored_slot = Rc::clone(&last_restored_nav);
        move |entry: NavEntry| {
            let mut focus_mkt = focus_market_id;
            let mut focus_pos = focus_position_id;
            let mut focus_ord = focus_order_target;
            let mut focus_pe = focus_price_entry_id;
            let mut focus_mkt_tab = focus_price_market_tab;
            let mut focus_stab = focus_settings_tab;
            let mut focus_itab = focus_invest_tab;
            let mut act_stab = active_settings_tab;
            let mut act_itab = active_invest_tab;
            let mut tool_sig = active_tool;
            let mut mob_sig = sidebar_open_mobile;
            let mut skip_mob_restore = skip_mobile_focus_restore;
            let prev_tool = *tool_sig.peek();
            let prev_sub_tab = match prev_tool {
                ToolId::Settings => Some(NavSubTab::Settings(*act_stab.peek())),
                ToolId::Invest => Some(NavSubTab::Invest(*act_itab.peek())),
                _ => None,
            };

            restored_slot.set(Some(entry));
            focus_mkt.set(entry.focus_market_id);
            focus_pos.set(entry.focus_position_id);
            focus_ord.set(entry.focus_order_target);
            focus_pe.set(entry.focus_price_entry_id);
            focus_mkt_tab.set(false);
            focus_stab.set(None);
            focus_itab.set(None);

            if let Some(sub_tab) = entry.sub_tab {
                match sub_tab {
                    NavSubTab::Settings(stab) => {
                        view_mem_for_nav.set_settings_tab(stab);
                        act_stab.set(stab);
                        focus_stab.set(Some(stab));
                        bump(focus_settings_tab_seq);
                    }
                    NavSubTab::Invest(itab) => {
                        act_itab.set(itab);
                        if entry.focus_position_id.is_none() && entry.focus_order_target.is_none() {
                            focus_itab.set(Some(itab));
                            bump(focus_invest_tab_seq);
                        }
                    }
                }
            }
            if entry.tool == ToolId::Invest && entry.focus_position_id.is_some() {
                bump(focus_position_seq);
            }
            if entry.tool == ToolId::Invest && entry.focus_order_target.is_some() {
                bump(focus_order_seq);
            }
            if entry.tool == ToolId::PriceCheck && entry.focus_price_entry_id.is_some() {
                bump(focus_price_entry_seq);
            } else if entry.tool == prev_tool
                && entry.focus_market_id.is_none()
                && entry.focus_price_entry_id.is_none()
                && entry.focus_position_id.is_none()
                && entry.focus_order_target.is_none()
                && entry.sub_tab == prev_sub_tab
            {
                if *detail_pane_open_count.peek() > 0 {
                    bump(detail_pane_dismiss_seq);
                } else {
                    bump(close_detail_seq);
                }
            }
            tool_sig.set(entry.tool);
            if *mob_sig.peek() && *is_mobile_nav.peek() {
                skip_mob_restore.set(true);
            }
            mob_sig.set(false);
        }
    };
    let step_back = {
        let restore_nav_entry = restore_nav_entry.clone();
        move || {
            let mut nav_hist = nav_history;
            if !nav_hist.peek().can_back_for(cur_game) {
                return;
            }
            if let Some(entry) = nav_hist.write().back_for(cur_game) {
                restore_nav_entry(entry);
            }
        }
    };
    let step_forward = {
        let restore_nav_entry = restore_nav_entry.clone();
        move || {
            let mut nav_hist = nav_history;
            if !nav_hist.peek().can_forward_for(cur_game) {
                return;
            }
            if let Some(entry) = nav_hist.write().forward_for(cur_game) {
                restore_nav_entry(entry);
            }
        }
    };
    let notif_for_base_budget = notif_sender.clone();
    let persist_base_budget = use_callback(move |(g, b): (Game, Option<String>)| {
        let mut next = cfg.peek().clone();
        next.set_remembered_budget(g, b.as_deref());
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_base_budget,
            &next,
            false,
        );
    });
    let notif_for_div_budget = notif_sender.clone();
    let persist_div_budget = use_callback(move |(g, b): (Game, Option<String>)| {
        let mut next = cfg.peek().clone();
        next.set_remembered_budget_div(g, b.as_deref());
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_div_budget,
            &next,
            false,
        );
    });
    let notif_for_gold_budget = notif_sender.clone();
    let persist_gold_budget = use_callback(move |(g, b): (Game, Option<String>)| {
        let mut next = cfg.peek().clone();
        next.set_remembered_budget_gold(g, b.as_deref());
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_gold_budget,
            &next,
            false,
        );
    });
    let notif_for_triage_floor = notif_sender.clone();
    let persist_triage_floor = use_callback(move |(g, floor): (Game, f64)| {
        let mut next = cfg.peek().clone();
        next.price_check.set_triage_floor(g, floor);
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_triage_floor,
            &next,
            false,
        );
    });

    let step_back_key = step_back.clone();
    let step_forward_key = step_forward.clone();

    let notif_for_game = notif_sender.clone();
    let view_mem_for_game = view_mem.clone();
    let on_select_game = use_callback(move |g: Game| {
        quick_switcher_open.set(false);
        rail_flyout.write().close();
        if cfg.peek().last_game == g {
            return;
        }
        let mut next = cfg.peek().clone();
        next.last_game = g;
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_game,
            &next,
            false,
        );
        focus_market_id.set(None);
        focus_position_id.set(None);
        focus_order_target.set(None);
        focus_price_entry_id.set(None);
        let mut focus_stab = focus_settings_tab;
        focus_stab.set(None);
        let mut focus_itab = focus_invest_tab;
        focus_itab.set(None);
        let mut act_itab = active_invest_tab;
        act_itab.set(InvestTab::from_code(
            view_mem_for_game.get_board(ToolId::Invest, g).mode,
        ));
        prefill_corrupted_prices.set(None);
        prefill_poe2_corruption.set(None);
        let cur_tool = *active_tool.peek();
        if !cur_tool.available_for(g) {
            let next_tool = cur_tool.fallback_for(g);
            notif_for_game.emit(ephemeral_info(format!(
                "{} has no {}.",
                g.label(),
                cur_tool.label()
            )));
            active_tool.set(next_tool);
        }
    });

    let view_mem_for_league = view_mem.clone();
    let notif_for_league = notif_sender.clone();
    let on_select_league = use_callback(move |picked: String| {
        quick_switcher_open.set(false);
        if picked.is_empty() {
            return;
        }
        focus_market_id.set(None);
        focus_position_id.set(None);
        focus_order_target.set(None);
        prefill_corrupted_prices.set(None);
        view_mem_for_league.clear_live_corrupted();
        prefill_poe2_corruption.set(None);
        view_mem_for_league.clear_live_poe2_corruption();
        let mut next = cfg.peek().clone();
        let target_game = next.last_game;
        next.set_remembered_league(target_game, picked);
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_league,
            &next,
            false,
        );
    });

    let notif_for_cat = notif_sender.clone();
    let on_toggle_category = use_callback(move |category: ToolCategory| {
        if !category.is_collapsible() {
            return;
        }
        let mut next = cfg.peek().clone();
        let folded = next.is_category_collapsed(category);
        next.set_category_collapsed(category, !folded);
        let _ = persist_cfg(
            config_path,
            cfg,
            auto_persist_blocked,
            &notif_for_cat,
            &next,
            false,
        );
    });

    rsx! {
        div {
            class: "{frame_cls} flex h-dvh-screen w-screen flex-col overflow-hidden bg-canvas text-body",
            tabindex: "-1",
            onkeydown: move |ev| {
                if ev.key() == Key::Escape {
                    if *quick_switcher_open.peek() {
                        quick_switcher_open.set(false);
                        return;
                    }
                    if *tip_open_count.peek() > 0 {
                        tip_dismiss_seq.set(tip_dismiss_seq().wrapping_add(1));
                        return;
                    }
                    if *notif_drawer_open.peek() {
                        notif_drawer_open.set(false);
                        return;
                    }
                    if *sidebar_open_mobile.peek() {
                        sidebar_open_mobile.set(false);
                        return;
                    }
                    let flyout_state = *rail_flyout.peek();
                    if let Some(open_cat) = flyout_state.open_category() {
                        let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                        rail_flyout_hover_gen.set(next_gen);
                        rail_flyout.write().close();
                        focus_rail_trigger_if_pinned_or_contained(open_cat, flyout_state.is_pinned());
                        return;
                    }
                    if *detail_pane_open_count.peek() > 0 {
                        detail_pane_dismiss_seq.set(detail_pane_dismiss_seq().wrapping_add(1));
                        return;
                    }
                    close_detail_seq.set(close_detail_seq().wrapping_add(1));
                } else if onboarding_mode.peek().is_none()
                    && ev.modifiers().alt()
                    && !ev.modifiers().ctrl()
                    && !ev.modifiers().shift()
                    && !ev.modifiers().meta()
                {
                    match ev.key() {
                        Key::ArrowLeft => {
                            ev.prevent_default();
                            step_back_key();
                        }
                        Key::ArrowRight => {
                            ev.prevent_default();
                            step_forward_key();
                        }
                        _ => {}
                    }
                }
            },

            a {
                href: "#main-workspace",
                class: "skip-link",
                onclick: move |ev| {
                    ev.prevent_default();
                    crate::ui::primitives::focus_main_workspace(true);
                },
                "Skip to workspace"
            }

            div {
                class: "sr-only",
                role: "status",
                aria_live: "polite",
                aria_atomic: "true",
                "{route_announcement()}"
            }

            WindowResizeHandles { maximized: window_state.maximized }

            TitleBar {
                collapsed,
                mobile_menu_open: sidebar_open_mobile(),
                can_back,
                can_forward,
                game: cur_game,
                league: active_league.clone(),
                league_groups: league_groups.clone(),
                connected: api_client.is_some(),
                conn_label,
                conn_cls,
                conn_tooltip,
                window_state,
                on_toggle_sidebar_desktop: {
                    let notif_sb = notif_sender.clone();
                    move |()| {
                        sidebar_open_mobile.set(false);
                        let mut next = cfg();
                        next.sidebar_collapsed = !next.sidebar_collapsed;
                        let _ = persist_cfg(
                            config_path,
                            cfg,
                            auto_persist_blocked,
                            &notif_sb,
                            &next,
                            false,
                        );
                    }
                },
                on_toggle_sidebar_mobile: move |()| {
                    quick_switcher_open.set(false);
                    notif_drawer_open.set(false);
                    if !*sidebar_open_mobile.peek() {
                        if *detail_pane_open_count.peek() > 0 {
                            bump(detail_pane_dismiss_seq);
                        } else {
                            bump(close_detail_seq);
                        }
                    }
                    sidebar_open_mobile.toggle();
                },
                on_back: move |()| {
                    quick_switcher_open.set(false);
                    step_back();
                },
                on_forward: move |()| {
                    quick_switcher_open.set(false);
                    step_forward();
                },
                on_home: move |()| {
                    quick_switcher_open.set(false);
                    if *active_tool.peek() == ToolId::Invest
                        && *detail_pane_open_count.peek() > 0
                    {
                        bump(detail_pane_dismiss_seq);
                    } else {
                        bump(close_detail_seq);
                    }
                    open_tool(ToolId::Invest);
                },
                on_select_game,
                on_select_league,
                on_open_settings: open_connection_settings,
                quick_switcher_open: quick_switcher_open(),
                on_toggle_quick_switcher: Some(on_toggle_quick_switcher),
                notif_open: notif_drawer_open(),
                notif_has_unread: notif_bus.has_unread(),
                notif_dnd: current_cfg.notifications.dnd,
                on_toggle_notifications: Some(on_toggle_notif_drawer),
                on_close: Some(EventHandler::new(move |()| {
                    overlay_ctrl.handle_main_close();
                })),
                onboarding_mode: onboarding_mode().is_some(),
            }

            if let Some(ob_mode) = onboarding_mode() {
                OnboardingView {
                    config: current_cfg.clone(),
                    mode: ob_mode,
                    on_save_config: {
                        let notif_ob = notif_sender.clone();
                        move |next| {
                            let _ = persist_cfg(
                                config_path,
                                cfg,
                                auto_persist_blocked,
                                &notif_ob,
                                &next,
                                false,
                            );
                        }
                    },
                    on_finish: move |()| {
                        hotkey_recording.set(false);
                        onboarding_mode.set(None);
                        bump(workspace_focus_seq);
                    },
                }
            } else {
            div { class: "relative flex min-h-0 flex-1 overflow-hidden",
                if mobile_drawer_mounted {
                    div {
                        class: "scrim-backdrop absolute inset-0 z-[var(--z-global-scrim)] md:hidden",
                        "data-state": mobile_drawer_phase.data_state(),
                        aria_hidden: if mobile_drawer_exiting { Some("true") } else { None },
                        onclick: move |_| {
                            if !mobile_drawer_exiting {
                                sidebar_open_mobile.set(false);
                            }
                        },
                    }
                }

                // Left sidebar (224px expanded, 56px collapsed rail; left slide-over drawer < md)
                aside {
                    id: "mobile-nav-drawer",
                    tabindex: if mobile_drawer_open { Some("-1") } else { None },
                    role: if mobile_drawer_open { Some("dialog") } else { None },
                    aria_modal: if mobile_drawer_open { Some("true") } else { None },
                    aria_hidden: if mobile_drawer_exiting && is_mobile_nav() { Some("true") } else { None },
                    "data-collapsed": is_rail.to_string(),
                    "data-mobile-state": if mobile_drawer_mounted {
                        Some(mobile_drawer_phase.data_state())
                    } else {
                        None
                    },
                    class: if mobile_drawer_mounted {
                        "sidebar-shell mobile-drawer-enter shadow-panel absolute inset-y-0 left-0 z-[var(--z-global-drawer)] flex shrink-0 flex-col overflow-hidden focus:outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus md:static md:z-auto"
                    } else {
                        "sidebar-shell hidden shrink-0 flex-col overflow-hidden md:flex"
                    },
                    aria_label: "Primary navigation",

                    // Mobile-only Game + League controls (< 768px; desktop controls live in TitleBar)
                    div { class: "w-56 shrink-0 space-y-3 border-b border-line p-3 md:hidden",
                        div {
                            class: "seg w-full",
                            role: "group",
                            aria_label: "Game",
                            for g in Game::ALL {
                                {
                                    let active = cur_game == g;
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "seg-btn flex-1",
                                            disabled: mobile_drawer_exiting,
                                            aria_pressed: active.to_string(),
                                            onclick: move |_| {
                                                if !mobile_drawer_exiting {
                                                    on_select_game.call(g);
                                                }
                                            },
                                            "{g.label()}"
                                        }
                                    }
                                }
                            }
                        }

                        div { class: "space-y-1",
                            label { r#for: "mobile-sidebar-league", class: "label-sc block",
                                "League"
                            }
                            div { class: "relative",
                                select {
                                    id: "mobile-sidebar-league",
                                    class: "field field-select w-full text-sm",
                                    disabled: leagues_empty || mobile_drawer_exiting,
                                    value: active_league.clone().unwrap_or_default(),
                                    onchange: move |ev| {
                                        if !mobile_drawer_exiting {
                                            on_select_league.call(ev.value());
                                        }
                                    },
                                    if leagues_empty {
                                        option { value: "",
                                            if api_client.is_none() {
                                                "Not connected"
                                            } else if leagues_loading() {
                                                "Loading leagues…"
                                            } else if leagues_error().is_some() {
                                                "Failed to load"
                                            } else {
                                                "No leagues"
                                            }
                                        }
                                    } else {
                                        for group in &league_groups {
                                            optgroup { label: "{group.label}",
                                                for item in &group.leagues {
                                                    option {
                                                        value: "{item.name}",
                                                        selected: active_league.as_deref() == Some(item.name.as_str()),
                                                        "{item.name}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                                    Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                                }
                            }
                        }
                    }

                    // Domain tool navigation:
                    // - Expanded sidebar & mobile drawer: Play pinned; Crafting/Market/Tools collapsible accordions
                    // - Collapsed 56px rail: pinned Play icons + compact category flyout triggers (zero badges/dots)
                    nav { class: "flex-1 overflow-y-auto overflow-x-hidden px-2 py-2",
                        div { class: "sidebar-nav-list",
                            if is_rail {
                                for (idx, (category, tools)) in sections.iter().enumerate() {
                                    if !category.is_rail_flyout() {
                                        div {
                                            class: "sidebar-group",
                                            "data-collapsed": "true",
                                            div { class: "space-y-0.5",
                                                for tool in tools.iter().copied() {
                                                    {
                                                        let is_current = active_tool() == tool;
                                                        let icon = tool_glyph(tool);
                                                        let tool_label = tool.label_for(cur_game);
                                                        let rail_flyout_lbl = format_rail_flyout_label(
                                                            Some(category.label()),
                                                            tool_label,
                                                        );
                                                        rsx! {
                                                            button {
                                                                r#type: "button",
                                                                disabled: mobile_drawer_exiting,
                                                                class: "nav-item",
                                                                aria_label: "{rail_flyout_lbl}",
                                                                aria_current: if is_current { Some("page") } else { None },
                                                                "data-rail-cat": category.label(),
                                                                "data-rail-label": tool_label,
                                                                onmouseenter: move |_| {
                                                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                    rail_flyout_hover_gen.set(next_gen);
                                                                    rail_flyout.write().on_hover_leave();
                                                                },
                                                                onclick: move |_| {
                                                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                    rail_flyout_hover_gen.set(next_gen);
                                                                    rail_flyout.write().close();
                                                                    if !mobile_drawer_exiting {
                                                                        open_tool(tool);
                                                                    }
                                                                },
                                                                Glyph { kind: icon, size: 15, class: "shrink-0".to_owned() }
                                                                span {
                                                                    class: "sidebar-label truncate",
                                                                    aria_hidden: "true",
                                                                    "{tool_label}"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        {
                                            let category = *category;
                                            let is_first_flyout = idx == 1;
                                            let cat_open = rail_flyout().is_open_for(category);
                                            let cat_has_active = rail_category_has_active(category, active_tool(), cur_game);
                                            let trig_id = rail_trigger_id(category);
                                            let menu_id = rail_menu_id(category);
                                            let cat_label = category.label();
                                            let cat_icon = category_glyph(category);
                                            rsx! {
                                                if is_first_flyout {
                                                    div {
                                                        class: "sidebar-rail-divider",
                                                        "data-collapsed": "true",
                                                        aria_hidden: "true",
                                                    }
                                                }
                                                div { class: "sidebar-rail-trigger-slot",
                                                    button {
                                                        r#type: "button",
                                                        id: "{trig_id}",
                                                        disabled: mobile_drawer_exiting,
                                                        class: "nav-item rail-category-trigger",
                                                        aria_label: "{cat_label}",
                                                        aria_haspopup: "menu",
                                                        aria_expanded: cat_open.to_string(),
                                                        aria_controls: if cat_open { Some(menu_id) } else { None },
                                                        "data-has-active": cat_has_active.to_string(),
                                                        "data-rail-cat-trigger": category.key(),
                                                        "data-rail-label": cat_label,
                                                        onmouseenter: move |_| {
                                                            if !mobile_drawer_exiting {
                                                                let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                rail_flyout_hover_gen.set(next_gen);
                                                                rail_flyout.write().on_trigger_hover(category);
                                                            }
                                                        },
                                                        onmouseleave: move |_| {
                                                            schedule_rail_hover_close.call(());
                                                        },
                                                        onclick: move |_| {
                                                            if !mobile_drawer_exiting {
                                                                let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                rail_flyout_hover_gen.set(next_gen);
                                                                rail_flyout.write().on_trigger_click(category);
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if mobile_drawer_exiting {
                                                                return;
                                                            }
                                                            let cur_state = *rail_flyout.peek();
                                                            match ev.key() {
                                                                Key::ArrowRight | Key::ArrowDown => {
                                                                    ev.prevent_default();
                                                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                    rail_flyout_hover_gen.set(next_gen);
                                                                    rail_flyout.write().on_trigger_keyboard_open(category);
                                                                    bump(rail_flyout_focus_seq);
                                                                }
                                                                Key::Enter => {
                                                                    ev.prevent_default();
                                                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                    rail_flyout_hover_gen.set(next_gen);
                                                                    if cur_state.is_open_for(category)
                                                                        && cur_state.is_pinned()
                                                                    {
                                                                        rail_flyout.write().close();
                                                                    } else {
                                                                        rail_flyout.write().on_trigger_keyboard_open(category);
                                                                        bump(rail_flyout_focus_seq);
                                                                    }
                                                                }
                                                                Key::Character(ref ch) if ch == " " => {
                                                                    ev.prevent_default();
                                                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                    rail_flyout_hover_gen.set(next_gen);
                                                                    if cur_state.is_open_for(category)
                                                                        && cur_state.is_pinned()
                                                                    {
                                                                        rail_flyout.write().close();
                                                                    } else {
                                                                        rail_flyout.write().on_trigger_keyboard_open(category);
                                                                        bump(rail_flyout_focus_seq);
                                                                    }
                                                                }
                                                                Key::Escape if cur_state.is_open_for(category) => {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                                                    rail_flyout_hover_gen.set(next_gen);
                                                                    rail_flyout.write().close();
                                                                }
                                                                _ => {}
                                                            }
                                                        },
                                                        Glyph { kind: cat_icon, size: 15, class: "shrink-0".to_owned() }
                                                        span {
                                                            class: "rail-category-chevron",
                                                            aria_hidden: "true",
                                                            Glyph { kind: GlyphKind::ChevronRight, size: 9 }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            } else {
                                for (idx, (category, tools)) in sections.iter().enumerate() {
                                    {
                                        let category = *category;
                                        let collapsible = category.is_collapsible();
                                        let folded = sidebar_group_is_folded(false, &current_cfg, category);
                                        let group_has_active = tools.contains(&active_tool());
                                        let group_id = format!("nav-group-{}", category.key());
                                        rsx! {
                                            div {
                                                class: "sidebar-group",
                                                "data-collapsed": "false",
                                                if idx > 0 {
                                                    div {
                                                        class: "sidebar-rail-divider",
                                                        "data-collapsed": "false",
                                                        aria_hidden: "true",
                                                    }
                                                }
                                                div {
                                                    class: "sidebar-cat-slot",
                                                    "data-collapsed": "false",
                                                    div { class: "sidebar-cat-slot-inner",
                                                        if collapsible {
                                                            button {
                                                                r#type: "button",
                                                                class: "sidebar-group-toggle",
                                                                disabled: mobile_drawer_exiting,
                                                                aria_expanded: (!folded).to_string(),
                                                                aria_controls: "{group_id}",
                                                                "data-folded": folded.to_string(),
                                                                "data-has-active": (folded && group_has_active).to_string(),
                                                                onclick: move |_| {
                                                                    if !mobile_drawer_exiting {
                                                                        on_toggle_category.call(category);
                                                                    }
                                                                },
                                                                span { class: "label-sc whitespace-nowrap",
                                                                    "{category.label()}"
                                                                }
                                                                span { class: "sidebar-group-chevron", "aria-hidden": "true",
                                                                    Glyph { kind: GlyphKind::ChevronDown, size: 11 }
                                                                }
                                                            }
                                                        } else {
                                                            div { class: "sidebar-group-pinned label-sc whitespace-nowrap px-2.5 text-muted select-none",
                                                                "{category.label()}"
                                                            }
                                                        }
                                                    }
                                                }
                                                div {
                                                    id: "{group_id}",
                                                    class: "sidebar-group-body",
                                                    "data-folded": folded.to_string(),
                                                    aria_hidden: if folded { Some("true") } else { None },
                                                    div { class: "sidebar-group-body-inner",
                                                        div { class: "space-y-0.5",
                                                            for tool in tools.iter().copied() {
                                                                {
                                                                    let is_current = active_tool() == tool;
                                                                    let icon = tool_glyph(tool);
                                                                    let tool_label = tool.label_for(cur_game);
                                                                    rsx! {
                                                                        button {
                                                                            r#type: "button",
                                                                            disabled: mobile_drawer_exiting || folded,
                                                                            tabindex: if folded { Some("-1") } else { None },
                                                                            class: "nav-item",
                                                                            aria_label: "{tool_label}",
                                                                            aria_current: if is_current { Some("page") } else { None },
                                                                            title: "{tool_label}",
                                                                            onclick: move |_| {
                                                                                if !mobile_drawer_exiting && !folded {
                                                                                    open_tool(tool);
                                                                                }
                                                                            },
                                                                            Glyph { kind: icon, size: 15, class: "shrink-0".to_owned() }
                                                                            span {
                                                                                class: "sidebar-label truncate",
                                                                                "{tool_label}"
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
                            }
                        }
                    }

                    // Pinned Settings utility row (Quick Switcher lives in TitleBar)
                    div { class: "shrink-0 space-y-0.5 border-t border-line p-2",
                        if let Some(staged_upd) = (updater_ctrl.status)().ready_update().cloned() {
                            button {
                                r#type: "button",
                                disabled: mobile_drawer_exiting,
                                class: "nav-item nav-item-update",
                                aria_label: format!("Restart to update to v{}", staged_upd.version),
                                "data-rail-label": format!("Update v{}", staged_upd.version),
                                title: if is_rail {
                                    None
                                } else {
                                    Some(format!("Restart Avarum to install v{}", staged_upd.version))
                                },
                                onmouseenter: move |_| {
                                    let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                    rail_flyout_hover_gen.set(next_gen);
                                    rail_flyout.write().on_hover_leave();
                                },
                                onclick: move |_| {
                                    rail_flyout.write().close();
                                    if !mobile_drawer_exiting {
                                        on_install_update.call(());
                                    }
                                },
                                Glyph { kind: GlyphKind::ArrowUp, size: 15, class: "shrink-0".to_owned() }
                                span {
                                    class: "sidebar-label flex-1 truncate",
                                    aria_hidden: if is_rail { Some("true") } else { None },
                                    "Update Ready"
                                }
                                span {
                                    class: "sidebar-label nums shrink-0 text-xs",
                                    aria_hidden: if is_rail { Some("true") } else { None },
                                    "v{staged_upd.version}"
                                }
                            }
                        }
                        button {
                            r#type: "button",
                            disabled: mobile_drawer_exiting,
                            class: "nav-item",
                            aria_label: "Settings",
                            aria_current: if active_tool() == ToolId::Settings { Some("page") } else { None },
                            "data-rail-label": "Settings",
                            title: if is_rail { None } else { Some("Settings") },
                            onmouseenter: move |_| {
                                let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                rail_flyout_hover_gen.set(next_gen);
                                rail_flyout.write().on_hover_leave();
                            },
                            onclick: move |_| {
                                rail_flyout.write().close();
                                if !mobile_drawer_exiting {
                                    open_tool(ToolId::Settings);
                                }
                            },
                            Glyph { kind: GlyphKind::Settings, size: 15, class: "shrink-0".to_owned() }
                            span {
                                class: "sidebar-label flex-1 truncate",
                                aria_hidden: if is_rail { Some("true") } else { None },
                                "Settings"
                            }
                            span {
                                class: "sidebar-label nums shrink-0 text-xs text-faint",
                                aria_hidden: if is_rail { Some("true") } else { None },
                                "v{env!(\"CARGO_PKG_VERSION\")}"
                            }
                        }
                    }
                }

                // Active view workspace
                main {
                    id: "main-workspace",
                    tabindex: "-1",
                    class: "flex min-w-0 flex-1 flex-col overflow-hidden focus:outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                    "data-active-view": "{active_view_key}",
                    {
                        let remembered_base_budget =
                            current_cfg.remembered_budget(cur_game).map(str::to_owned);
                        let remembered_div_budget =
                            current_cfg.remembered_budget_div(cur_game).map(str::to_owned);
                        let remembered_gold_budget =
                            current_cfg.remembered_budget_gold(cur_game).map(str::to_owned);
                        let workspace_body = rsx! {
                        match active_tool() {
                            ToolId::Invest => rsx! {
                                InvestView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: invest_rev(),
                                    initial_budget: remembered_div_budget.clone(),
                                    initial_gold: remembered_gold_budget.clone(),
                                    close_detail_seq: close_detail_seq(),
                                    focus_tab: focus_invest_tab(),
                                    focus_tab_seq: focus_invest_tab_seq(),
                                    focus_position_id: focus_position_id(),
                                    focus_position_seq: focus_position_seq(),
                                    focus_order_target: focus_order_target(),
                                    focus_order_seq: focus_order_seq(),
                                    on_tab_change: move |next_tab| {
                                        let mut focus_itab = focus_invest_tab;
                                        focus_itab.set(None);
                                        let mut act = active_invest_tab;
                                        act.set(next_tab);
                                        if next_tab != InvestTab::Positions {
                                            focus_position_id.set(None);
                                        }
                                        if next_tab != InvestTab::Orders {
                                            focus_order_target.set(None);
                                        }
                                    },
                                    on_budget_change: persist_div_budget,
                                    on_gold_change: persist_gold_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::BestCrafts => rsx! {
                                BestCraftsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: best_crafts_rev(),
                                    initial_budget: remembered_base_budget.clone(),
                                    close_detail_seq: close_detail_seq(),
                                    on_budget_change: persist_base_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::PriceCheck => rsx! {
                                PriceCheckView {
                                    client: api_client.clone(),
                                    trade_client: trade_client.clone(),
                                    poeprices_client: poeprices_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    remembered_league: current_cfg
                                        .remembered_league(cur_game)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned),
                                    price_index_rev: price_index_rev(),
                                    mod_levels_rev: mod_levels_rev(),
                                    catalog_refreshed_rev: match cur_game {
                                        Game::Poe1 => poe1_catalog_rev(),
                                        Game::Poe2 => poe2_catalog_rev(),
                                    },
                                    price_check_cfg: current_cfg.price_check.clone(),
                                    history,
                                    focus_entry_id: focus_price_entry_id(),
                                    focus_entry_seq: focus_price_entry_seq(),
                                    focus_market_tab: focus_price_market_tab(),
                                    focus_handoff: focus_price_handoff(),
                                    close_detail_seq: close_detail_seq(),
                                    on_catalog_synced: {
                                        let fv_sync = floor_verify.clone();
                                        move |(g, idx)| {
                                            fv_sync.set_stat_index(g, std::sync::Arc::clone(&idx));
                                            overlay_ctrl.sync_stat_index(g, idx);
                                        }
                                    },
                                    on_triage_floor_change: persist_triage_floor,
                                    on_navigate: on_market_navigate,
                                    on_open_poe2_corruption,
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Sessions => rsx! {
                                SessionsView {
                                    key: "{cur_game}",
                                    api_client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    remembered_league: current_cfg
                                        .remembered_league(cur_game)
                                        .map(str::to_owned),
                                    history,
                                    client_log: client_log.clone(),
                                    close_detail_seq,
                                    on_open_settings: {
                                        let open_stab = open_settings_tab.clone();
                                        move |tab: SettingsTab| open_stab(tab)
                                    },
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                }
                            },
                            ToolId::Ledger => {
                                let ledger_key = format!(
                                    "{cur_game}:{}",
                                    active_league.as_deref().unwrap_or_default()
                                );
                                let recheck_league = active_league.clone();
                                rsx! {
                                    LedgerView {
                                        key: "{ledger_key}",
                                        game: cur_game,
                                        league: active_league.clone(),
                                        client_log: client_log.clone(),
                                        trade_client: trade_client.clone(),
                                        close_detail_seq: close_detail_seq(),
                                        on_recheck_item: move |item: avarum_core::item_parser::ParsedItem| {
                                            let Some(ref lg) = recheck_league else {
                                                return;
                                            };
                                            let base_unit = match cur_game {
                                                Game::Poe1 => "c",
                                                Game::Poe2 => "ex",
                                            };
                                            let mut hist_sig = history;
                                            let entry_id = hist_sig.write().record(PriceHistoryEntry {
                                                id: 0,
                                                checked_at: chrono::Utc::now().timestamp(),
                                                game: cur_game,
                                                league: lg.clone(),
                                                item,
                                                instant_base: None,
                                                instant_unit: base_unit.to_owned(),
                                                icon_file: None,
                                                market_id: None,
                                                live_median_base: None,
                                                top_hook: None,
                                                starred: false,
                                            });
                                            if let Some(saved) = hist_sig.peek().get_entry(entry_id) {
                                                history_handle
                                                    .enqueue_op(DbWriteOp::UpsertPriceHistory(saved));
                                            }
                                            focus_price_handoff.set(None);
                                            focus_price_market_tab.set(false);
                                            focus_price_entry_id.set(Some(entry_id));
                                            bump(focus_price_entry_seq);
                                            active_tool.set(ToolId::PriceCheck);
                                        },
                                        on_open_settings: {
                                            let open_stab = open_settings_tab.clone();
                                            move |tab: SettingsTab| open_stab(tab)
                                        },
                                        on_retry_leagues: move |()| bump(leagues_rev),
                                    }
                                }
                            },
                            ToolId::Watchlist => rsx! {
                                WatchlistView {
                                    api_client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    remembered_league: current_cfg
                                        .remembered_league(cur_game)
                                        .map(str::to_owned),
                                    cfg,
                                    close_detail_seq,
                                    on_navigate: on_market_navigate,
                                    on_open_settings: {
                                        let open_stab = open_settings_tab.clone();
                                        move |tab: SettingsTab| open_stab(tab)
                                    },
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                }
                            },
                            ToolId::Filter => rsx! {
                                FilterView {
                                    game: cur_game,
                                    profile: current_cfg.filter_profile(cur_game),
                                    leagues: league_list.clone(),
                                    active_league: active_league.clone(),
                                    board: filter_ctrl.board(cur_game),
                                    sync_status: filter_ctrl.status(cur_game),
                                    syncing: filter_ctrl.syncing(cur_game),
                                    connected: api_client.is_some(),
                                    area_level: client_log.state.read().current_farming_level(cur_game),
                                    on_profile_change: {
                                        let client_edit = api_client.clone();
                                        let leagues_edit = league_list.clone();
                                        let active_edit = active_league.clone();
                                        let notif_filter = notif_sender.clone();
                                        move |next_profile: avarum_core::filter_profile::FilterProfile| {
                                            let mut next = cfg.peek().clone();
                                            next.set_filter_profile(next_profile.clone());
                                            let saved = persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_filter,
                                                &next,
                                                false,
                                            );
                                            if saved || *auto_persist_blocked.peek() {
                                                filter_ctrl.trigger_sync(
                                                    client_edit.clone(),
                                                    &leagues_edit,
                                                    next_profile,
                                                    active_edit.as_deref(),
                                                    FilterSyncTrigger::UserEdit,
                                                    false,
                                                    false,
                                                );
                                            }
                                        }
                                    },
                                    on_manual_sync: {
                                        let client_sync = api_client.clone();
                                        let leagues_sync = league_list.clone();
                                        let active_sync = active_league.clone();
                                        let notif_sync = notif_sender.clone();
                                        move |next_profile: avarum_core::filter_profile::FilterProfile| {
                                            let cur_profile = cfg.peek().filter_profile(cur_game);
                                            if cur_profile != next_profile {
                                                let mut next = cfg.peek().clone();
                                                next.set_filter_profile(next_profile.clone());
                                                let saved = persist_cfg(
                                                    config_path,
                                                    cfg,
                                                    auto_persist_blocked,
                                                    &notif_sync,
                                                    &next,
                                                    false,
                                                );
                                                if !(saved || *auto_persist_blocked.peek()) {
                                                    return;
                                                }
                                            }
                                            filter_ctrl.trigger_sync(
                                                client_sync.clone(),
                                                &leagues_sync,
                                                next_profile,
                                                active_sync.as_deref(),
                                                FilterSyncTrigger::UserEdit,
                                                true,
                                                true,
                                            );
                                        }
                                    },
                                    on_dismiss_reload_prompt: move |()| {
                                        filter_ctrl.dismiss_reload_prompt(cur_game);
                                    },
                                    on_dismiss_error: move |()| {
                                        filter_ctrl.dismiss_error(cur_game);
                                    },
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Exchange => rsx! {
                                ExchangeView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: exchange_rev(),
                                    focus_market_id: focus_market_id(),
                                    close_detail_seq: close_detail_seq(),
                                    on_selected_market_change: move |next_mid| {
                                        focus_market_id.set(next_mid);
                                    },
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Spreads => rsx! {
                                SpreadsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: spreads_rev(),
                                    initial_budget: remembered_div_budget.clone(),
                                    initial_gold: remembered_gold_budget.clone(),
                                    focus_market_id: focus_market_id(),
                                    close_detail_seq: close_detail_seq(),
                                    on_budget_change: persist_div_budget,
                                    on_gold_change: persist_gold_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Loops => rsx! {
                                LoopsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: loops_rev(),
                                    initial_budget: remembered_div_budget.clone(),
                                    initial_gold: remembered_gold_budget.clone(),
                                    close_detail_seq: close_detail_seq(),
                                    on_budget_change: persist_div_budget,
                                    on_gold_change: persist_gold_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Router => rsx! {
                                RouterView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: router_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Swings => rsx! {
                                SwingsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: swings_rev(),
                                    focus_market_id: focus_market_id(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Shocks => rsx! {
                                ShocksView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: shocks_rev(),
                                    focus_market_id: focus_market_id(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Conversions => rsx! {
                                ConversionsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: conversions_rev(),
                                    initial_budget: remembered_div_budget.clone(),
                                    close_detail_seq: close_detail_seq(),
                                    on_budget_change: persist_div_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Reforge => rsx! {
                                ReforgeView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: reforge_rev(),
                                    initial_budget: remembered_div_budget.clone(),
                                    close_detail_seq: close_detail_seq(),
                                    on_budget_change: persist_div_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Remnants => rsx! {
                                RemnantsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: remnants_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Runeforging => rsx! {
                                RuneforgingView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: runeforging_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Encounters => rsx! {
                                EncountersView {
                                    key: "{cur_game}",
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: encounters_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Gambles => rsx! {
                                GamblesView {
                                    key: "{cur_game}",
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: gambles_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Gems => rsx! {
                                GemsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: gems_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Links => rsx! {
                                LinksView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: links_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_open_corrupted: on_open_corrupted,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Beasts => rsx! {
                                BeastsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: beasts_rev(),
                                    close_detail_seq: close_detail_seq(),
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Cards => rsx! {
                                CardsView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    board_rev: cards_rev(),
                                    initial_budget: remembered_div_budget.clone(),
                                    close_detail_seq: close_detail_seq(),
                                    on_budget_change: persist_div_budget,
                                    on_navigate: on_market_navigate,
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::Chromatics => rsx! {
                                ChromaticsView { close_detail_seq: close_detail_seq() }
                            },
                            ToolId::CorruptedLinks => rsx! {
                                CorruptedLinksView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    prefill_prices: prefill_corrupted_prices(),
                                    prefill_seq: prefill_corrupted_seq(),
                                    close_detail_seq: close_detail_seq(),
                                    on_open_links: move |()| open_tool(ToolId::Links),
                                }
                            },
                            ToolId::Poe2Corruption => rsx! {
                                Poe2CorruptionView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    price_index_rev: price_index_rev(),
                                    prefill: prefill_poe2_corruption(),
                                    prefill_seq: prefill_poe2_corruption_seq(),
                                    close_detail_seq: close_detail_seq(),
                                    on_open_price_check: move |()| open_tool(ToolId::PriceCheck),
                                    on_open_settings: open_connection_settings,
                                }
                            },
                            ToolId::RegexBuilder => rsx! {
                                RegexBuilderView {
                                    client: api_client.clone(),
                                    game: cur_game,
                                    league: active_league.clone(),
                                    price_index_rev: price_index_rev(),
                                    danger_mods: current_cfg.price_check.danger_mods.clone(),
                                    on_update_danger_mods: {
                                        let notif_dm = notif_sender.clone();
                                        move |next_danger| {
                                            let mut next = cfg.peek().clone();
                                            next.price_check.danger_mods = next_danger;
                                            let _ = persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_dm,
                                                &next,
                                                false,
                                            );
                                        }
                                    },
                                    on_retry_leagues: move |()| bump(leagues_rev),
                                    on_open_settings: open_connection_settings,
                                    on_open_danger_mods: {
                                        let open_settings_tab = open_settings_tab.clone();
                                        move |()| open_settings_tab(SettingsTab::DangerMods)
                                    },
                                }
                            },
                            ToolId::Settings => rsx! {
                                SettingsView {
                                    config: current_cfg.clone(),
                                    connection_state: conn_state(),
                                    needs_explicit_save: auto_persist_blocked(),
                                    focus_tab: focus_settings_tab(),
                                    focus_tab_seq: focus_settings_tab_seq(),
                                    on_tab_change: move |next_tab| {
                                        let mut focus_stab = focus_settings_tab;
                                        focus_stab.set(None);
                                        let mut act = active_settings_tab;
                                        act.set(next_tab);
                                    },
                                    on_reconnect_sse: move |()| bump(sse_retry_rev),
                                    on_open_onboarding: Some(EventHandler::new(move |()| {
                                        quick_switcher_open.set(false);
                                        notif_drawer_open.set(false);
                                        sidebar_open_mobile.set(false);
                                        onboarding_mode.set(Some(OnboardingMode::ManualRerun));
                                    })),
                                    on_open_regex: move |()| open_tool(ToolId::RegexBuilder),
                                    onsave: {
                                        let notif_save = notif_sender.clone();
                                        let view_mem_save = view_mem.clone();
                                        move |next_cfg: AppConfig| {
                                            if persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_save,
                                                &next_cfg,
                                                true,
                                            ) {
                                                view_mem_save.clear_connection_draft();
                                                notif_save.emit(ephemeral_info(
                                                    "Connection settings saved.",
                                                ));
                                            }
                                        }
                                    },
                                    onsave_price_check: {
                                        let notif_pc = notif_sender.clone();
                                        move |pc_cfg| {
                                            let mut next = cfg.peek().clone();
                                            next.price_check = pc_cfg;
                                            if persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_pc,
                                                &next,
                                                true,
                                            ) {
                                                notif_pc.emit(
                                                    ephemeral_info("Settings saved.").with_dedupe(
                                                        "settings:pref-saved",
                                                        std::time::Duration::from_secs(2),
                                                    ),
                                                );
                                            }
                                        }
                                    },
                                    onsave_notifications: {
                                        let notif_nc = notif_sender.clone();
                                        move |notif_cfg| {
                                            let mut next = cfg.peek().clone();
                                            next.notifications = notif_cfg;
                                            if persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_nc,
                                                &next,
                                                true,
                                            ) {
                                                notif_nc.emit(
                                                    ephemeral_info("Settings saved.").with_dedupe(
                                                        "settings:pref-saved",
                                                        std::time::Duration::from_secs(2),
                                                    ),
                                                );
                                            }
                                        }
                                    },
                                    client_log_state: (client_log.state)(),
                                    onsave_client_log: {
                                        let notif_cl = notif_sender.clone();
                                        move |client_log_cfg| {
                                            let mut next = cfg.peek().clone();
                                            next.client_log = client_log_cfg;
                                            if persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_cl,
                                                &next,
                                                true,
                                            ) {
                                                notif_cl.emit(
                                                    ephemeral_info("Settings saved.").with_dedupe(
                                                        "settings:pref-saved",
                                                        std::time::Duration::from_secs(2),
                                                    ),
                                                );
                                            }
                                        }
                                    },
                                    update_status: (updater_ctrl.status)(),
                                    onsave_updater: {
                                        let notif_upd = notif_sender.clone();
                                        move |updater_cfg| {
                                            let mut next = cfg.peek().clone();
                                            next.updater = updater_cfg;
                                            if persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_upd,
                                                &next,
                                                true,
                                            ) {
                                                notif_upd.emit(
                                                    ephemeral_info("Settings saved.").with_dedupe(
                                                        "settings:pref-saved",
                                                        std::time::Duration::from_secs(2),
                                                    ),
                                                );
                                            }
                                        }
                                    },
                                    on_check_updates: move |()| {
                                        updater_ctrl.check_now();
                                    },
                                    on_install_update,
                                    on_open_release_notes,
                                    ontest_overlay: move |preview_draft| {
                                        let sample = crate::views::price_check::sample_item_for_game(cur_game);
                                        overlay_ctrl.show_sample(
                                            sample.to_owned(),
                                            cur_game,
                                            Some(preview_draft),
                                        );
                                    },
                                    onsave_remnant_pricer: {
                                        let notif_rem = notif_sender.clone();
                                        move |remnant_cfg| {
                                            let mut next = cfg.peek().clone();
                                            next.remnant_pricer = remnant_cfg;
                                            if persist_cfg(
                                                config_path,
                                                cfg,
                                                auto_persist_blocked,
                                                &notif_rem,
                                                &next,
                                                true,
                                            ) {
                                                notif_rem.emit(
                                                    ephemeral_info("Settings saved.").with_dedupe(
                                                        "settings:pref-saved",
                                                        std::time::Duration::from_secs(2),
                                                    ),
                                                );
                                            }
                                        }
                                    },
                                    ontest_remnant_overlay: move |()| {
                                        overlay_ctrl.show_remnant_sample();
                                    },
                                    ontest_notification: {
                                        let active_league = active_league.clone();
                                        move |trigger| match trigger {
                                        NotificationTestTrigger::HudClickThrough(overrides) => {
                                            notif_bus.emit(
                                                NotificationRequest::click_through(
                                                    NotificationCategory::Watchlist,
                                                    NotificationSeverity::Opportunity,
                                                    "Divine Orb target reached",
                                                )
                                                .with_summary("Divine Orb / Chaos Orb · Click-through preview")
                                                .with_metric(NotificationMetric::new(
                                                    "+14.2%",
                                                    MetricTone::Profit,
                                                ))
                                                .with_delivery(DeliveryOverride::ForceHud)
                                                .with_preview_overrides(overrides),
                                            );
                                        }
                                        NotificationTestTrigger::HudInteractive(overrides) => {
                                            notif_bus.emit(
                                                NotificationRequest::interactive(
                                                    NotificationCategory::Orders,
                                                    NotificationSeverity::Warning,
                                                    "Faustus slot undercut",
                                                )
                                                .with_summary("Chaos Orb / Divine Orb · Interactive preview")
                                                .with_metric(NotificationMetric::new(
                                                    "-4.5%",
                                                    MetricTone::Warn,
                                                ))
                                                .with_action(NotificationAction::navigate(
                                                    "open-exchange",
                                                    "Open Exchange",
                                                    NotificationNavTarget {
                                                        game: Some(cur_game),
                                                        league: active_league.clone(),
                                                        tool: ToolId::Exchange,
                                                        focus_market_id: None,
                                                        focus_position_id: None,
                                                        focus_order_id: None,
                                                    },
                                                ))
                                                .with_action(NotificationAction::copy_text(
                                                    "copy-sample",
                                                    "Copy",
                                                    "Divine Orb / Chaos Orb",
                                                ))
                                                .with_delivery(DeliveryOverride::ForceHud)
                                                .with_preview_overrides(overrides),
                                            );
                                        }
                                        NotificationTestTrigger::InApp(overrides) => {
                                            notif_bus.emit(
                                                NotificationRequest::interactive(
                                                    NotificationCategory::System,
                                                    NotificationSeverity::Info,
                                                    "In-app notification preview",
                                                )
                                                .with_summary("Recorded in History · Interactive")
                                                .with_action(NotificationAction::navigate(
                                                    "open-best-crafts",
                                                    "Best Crafts",
                                                    NotificationNavTarget {
                                                        game: Some(cur_game),
                                                        league: active_league.clone(),
                                                        tool: ToolId::BestCrafts,
                                                        focus_market_id: None,
                                                        focus_position_id: None,
                                                        focus_order_id: None,
                                                    },
                                                ))
                                                .with_delivery(DeliveryOverride::ForceInApp)
                                                .with_preview_overrides(overrides),
                                            );
                                        }
                                        NotificationTestTrigger::Tone { preset, volume_pct } => {
                                            NotificationBus::preview_tone(preset, volume_pct);
                                        }
                                    }
                                    },
                                    on_recording_hotkey: move |recording| {
                                        hotkey_recording.set(recording);
                                        let _ = dioxus::document::eval(&format!(
                                            "window.__poeHotkeyRecording = {};",
                                            if recording { "true" } else { "false" }
                                        ));
                                    },
                                }
                            },
                        }
                        };
                        rsx! {
                            for wk in [workspace_key] {
                                div {
                                    key: "{wk}",
                                    class: if cur_ws_seq > 0 {
                                        "workspace-settle flex min-h-0 flex-1 overflow-hidden"
                                    } else {
                                        "flex min-h-0 flex-1 overflow-hidden"
                                    },
                                    ErrorBoundary {
                                        handle_error: move |errors: ErrorContext| {
                                            if let Some(err) = errors.error() {
                                                tracing::error!(
                                                    error = ?err,
                                                    "workspace view error boundary caught render failure"
                                                );
                                            }
                                            rsx! {
                                                div { class: "flex min-h-0 flex-1 flex-col p-6",
                                                    crate::ui::primitives::BoardErrorState {
                                                        title: "View failed to render".to_owned(),
                                                        error: "Something went wrong while rendering this view. Try again or switch tools.".to_owned(),
                                                        on_retry: {
                                                            let errors = errors.clone();
                                                            move |()| errors.clear_errors()
                                                        },
                                                        on_open_settings: move |()| {
                                                            errors.clear_errors();
                                                            open_connection_settings.call(());
                                                        },
                                                    }
                                                }
                                            }
                                        },
                                        {workspace_body.clone()}
                                    }
                                }
                            }
                        }
                    }

                    // Mandatory GGG non-affiliation + shipped font attribution footer
                    footer { class: "app-footer font-body flex shrink-0 flex-wrap items-center justify-between gap-2 px-6 py-2 text-xs text-muted",
                        span { "{crate::views::about_licenses::GGG_NON_AFFILIATION_NOTICE}" }
                        button {
                            r#type: "button",
                            class: "link text-xs text-faint hover:text-value",
                            title: "Open Settings -> About & Licenses",
                            onclick: {
                                let open_settings_tab = open_settings_tab.clone();
                                move |_| open_settings_tab(SettingsTab::About)
                            },
                            "Marcellus SC · Instrument Sans · IBM Plex Mono · Licenses"
                        }
                    }
                }
            }

            div {
                id: "sidebar-rail-flyout",
                role: "tooltip",
                class: "sidebar-rail-flyout",
                "data-open": "false",
                aria_hidden: "true",
                span { "data-part": "cat", class: "text-muted" }
                span { "data-part": "sep", class: "text-faint", "·" }
                span { "data-part": "label", class: "text-value" }
                kbd { "data-part": "kbd", class: "sidebar-kbd-hint" }
            }

            if is_rail {
                if let Some(open_cat) = rail_flyout().open_category() {
                    if let Some((_, cat_tools)) = sections.iter().find(|(cat, _)| *cat == open_cat) {
                        RailCategoryMenu {
                            category: open_cat,
                            tools: cat_tools.clone(),
                            game: cur_game,
                            active_tool: active_tool(),
                            on_select_tool: move |tool: ToolId| {
                                let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                rail_flyout_hover_gen.set(next_gen);
                                rail_flyout.write().close();
                                open_tool(tool);
                            },
                            on_close: move |restore_focus: bool| {
                                let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                rail_flyout_hover_gen.set(next_gen);
                                rail_flyout.write().close();
                                if restore_focus {
                                    focus_rail_trigger(open_cat);
                                }
                            },
                            on_pointer_enter: move |()| {
                                let next_gen = rail_flyout_hover_gen.peek().wrapping_add(1);
                                rail_flyout_hover_gen.set(next_gen);
                            },
                            on_pointer_leave: move |()| {
                                schedule_rail_hover_close.call(());
                            },
                        }
                    }
                }
            }

            QuickSwitcher {
                open: quick_switcher_open(),
                active_game: cur_game,
                active_tool: active_tool(),
                active_sub_tab: match active_tool() {
                    ToolId::Settings => Some(NavSubTab::Settings(active_settings_tab())),
                    ToolId::Invest => Some(NavSubTab::Invest(active_invest_tab())),
                    _ => None,
                },
                active_league: resolve_active_league(
                    &league_list,
                    cur_game,
                    current_cfg.remembered_league(cur_game),
                ),
                leagues,
                history,
                api_client: api_client.clone(),
                on_select: {
                    let view_mem_qs = view_mem.clone();
                    let notif_qs = notif_sender.clone();
                    let open_settings_tab_qs = open_settings_tab.clone();
                    move |action: QuickSwitcherAction| {
                        quick_switcher_open.set(false);
                        bump(workspace_focus_seq);
                        match action {
                            QuickSwitcherAction::OpenTool(tool) => {
                                notif_drawer_open.set(false);
                                rail_flyout.write().close();
                                let mut next = cfg.peek().clone();
                                if ensure_tool_category_expanded(&mut next, tool, is_rail) {
                                    let _ = persist_cfg(
                                        config_path,
                                        cfg,
                                        auto_persist_blocked,
                                        &notif_qs,
                                        &next,
                                        false,
                                    );
                                }
                                open_tool(tool);
                            }
                            QuickSwitcherAction::OpenSettingsTab(tab) => {
                                notif_drawer_open.set(false);
                                open_settings_tab_qs(tab);
                            }
                            QuickSwitcherAction::OpenInvestTab(tab) => {
                                notif_drawer_open.set(false);
                                open_invest_tab(tab);
                            }
                            QuickSwitcherAction::SwitchGame(target_game) => {
                                let mut next = cfg.peek().clone();
                                if next.last_game != target_game {
                                    next.last_game = target_game;
                                    let _ = persist_cfg(
                                        config_path,
                                        cfg,
                                        auto_persist_blocked,
                                        &notif_qs,
                                        &next,
                                        false,
                                    );
                                    if cfg.peek().last_game == target_game {
                                        view_mem_qs.clear_live_corrupted();
                                        view_mem_qs.clear_live_poe2_corruption();
                                        focus_market_id.set(None);
                                        focus_position_id.set(None);
                                        focus_order_target.set(None);
                                        focus_price_entry_id.set(None);
                                        focus_price_market_tab.set(false);
                                        focus_price_handoff.set(None);
                                        let mut focus_stab = focus_settings_tab;
                                        focus_stab.set(None);
                                        let mut focus_itab = focus_invest_tab;
                                        focus_itab.set(None);
                                        let mut act_itab = active_invest_tab;
                                        act_itab.set(InvestTab::from_code(
                                            view_mem_qs
                                                .get_board(ToolId::Invest, target_game)
                                                .mode,
                                        ));
                                        prefill_corrupted_prices.set(None);
                                        prefill_poe2_corruption.set(None);
                                        let cur_tool = *active_tool.peek();
                                        if !cur_tool.available_for(target_game) {
                                            let next_tool = cur_tool.fallback_for(target_game);
                                            notif_qs.emit(ephemeral_info(format!(
                                                "{} has no {}.",
                                                target_game.label(),
                                                cur_tool.label()
                                            )));
                                            active_tool.set(next_tool);
                                        }
                                    }
                                }
                            }
                            QuickSwitcherAction::SwitchLeague(target_league) => {
                                if !target_league.is_empty() {
                                    let mut next = cfg.peek().clone();
                                    let active_g = next.last_game;
                                    if next.remembered_league(active_g)
                                        != Some(target_league.as_str())
                                    {
                                        next.set_remembered_league(
                                            active_g,
                                            target_league.clone(),
                                        );
                                        let _ = persist_cfg(
                                            config_path,
                                            cfg,
                                            auto_persist_blocked,
                                            &notif_qs,
                                            &next,
                                            false,
                                        );
                                        if cfg.peek().remembered_league(active_g)
                                            == Some(target_league.as_str())
                                        {
                                            focus_market_id.set(None);
                                            focus_position_id.set(None);
                                            focus_order_target.set(None);
                                            prefill_corrupted_prices.set(None);
                                            view_mem_qs.clear_live_corrupted();
                                            prefill_poe2_corruption.set(None);
                                            view_mem_qs.clear_live_poe2_corruption();
                                        }
                                    }
                                }
                            }
                            QuickSwitcherAction::FocusPriceEntry(entry_id) => {
                                focus_market_id.set(None);
                                focus_position_id.set(None);
                                focus_order_target.set(None);
                                focus_price_market_tab.set(false);
                                focus_price_handoff.set(None);
                                let mut focus_stab = focus_settings_tab;
                                focus_stab.set(None);
                                let mut focus_itab = focus_invest_tab;
                                focus_itab.set(None);
                                prefill_corrupted_prices.set(None);
                                focus_price_entry_id.set(Some(entry_id));
                                bump(focus_price_entry_seq);
                                active_tool.set(ToolId::PriceCheck);
                                if *sidebar_open_mobile.peek() && *is_mobile_nav.peek() {
                                    skip_mobile_focus_restore.set(true);
                                }
                                sidebar_open_mobile.set(false);
                                notif_drawer_open.set(false);
                            }
                            QuickSwitcherAction::OpenOnboarding => {
                                sidebar_open_mobile.set(false);
                                notif_drawer_open.set(false);
                                onboarding_mode.set(Some(OnboardingMode::ManualRerun));
                            }
                        }
                    }
                },
                on_close: move |()| quick_switcher_open.set(false),
            }

            NotificationHistoryDrawer {
                open: notif_drawer_open(),
                dnd: current_cfg.notifications.dnd,
                bus: notif_bus,
                on_toggle_dnd: toggle_dnd,
                on_open_settings: {
                    let open_settings_tab = open_settings_tab.clone();
                    move |tab: SettingsTab| {
                        quick_switcher_open.set(false);
                        open_settings_tab(tab);
                    }
                },
                on_close: move |()| notif_drawer_open.set(false),
            }
            }

            div {
                class: "pointer-events-none fixed right-4 bottom-4 z-[var(--z-toast)]",
                "data-modal-exempt": "true",
                NotificationToastStack { bus: notif_bus }
            }
        }
    }
}

/// Target view revision slot bumped when a jittered `ServerEvent::Board`
/// invalidation timer fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum BoardBumpTarget {
    Leagues,
    Invest,
    BestCrafts,
    Exchange,
    Spreads,
    Loops,
    Router,
    Swings,
    Shocks,
    Conversions,
    Reforge,
    Remnants,
    Runeforging,
    Encounters,
    Gambles,
    Gems,
    Links,
    Beasts,
    Cards,
    PriceIndex,
    ModLevels,
    Poe1Filter,
    Poe2Filter,
}

/// Concrete board revision action resolved from a `ServerEvent::Board` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoardBumpAction {
    target: BoardBumpTarget,
    /// When `target == BoardBumpTarget::Shocks`, also bump `shocks_sse_rev`.
    bump_shocks_sse: bool,
}

impl BoardBumpAction {
    const fn simple(target: BoardBumpTarget) -> Self {
        Self {
            target,
            bump_shocks_sse: false,
        }
    }
}

/// Maps an incoming `BoardInvalidationEvent` to the concrete view revision
/// target(s) that should be bumped for the current game and league filters.
fn resolve_board_invalidation_actions(
    ev: &BoardInvalidationEvent,
    active_game: Game,
    active_league: Option<&str>,
    pinned_filter_league: Option<&str>,
) -> Vec<BoardBumpAction> {
    match ev.kind {
        BoardEventKind::Leagues => vec![BoardBumpAction::simple(BoardBumpTarget::Leagues)],
        BoardEventKind::PriceIndex => vec![BoardBumpAction::simple(BoardBumpTarget::PriceIndex)],
        BoardEventKind::ModLevels => vec![BoardBumpAction::simple(BoardBumpTarget::ModLevels)],
        BoardEventKind::FilterEconomy => {
            if ev.league.is_none() || ev.league.as_deref() == pinned_filter_league {
                let target = match ev.game {
                    Game::Poe1 => BoardBumpTarget::Poe1Filter,
                    Game::Poe2 => BoardBumpTarget::Poe2Filter,
                };
                vec![BoardBumpAction::simple(target)]
            } else {
                Vec::new()
            }
        }
        BoardEventKind::Shocks if ev.game == active_game => {
            let bump_shocks_sse = ev.league.is_none() || ev.league.as_deref() == active_league;
            vec![
                BoardBumpAction {
                    target: BoardBumpTarget::Shocks,
                    bump_shocks_sse,
                },
                BoardBumpAction::simple(BoardBumpTarget::Exchange),
            ]
        }
        kind if ev.game == active_game => {
            let target = match kind {
                BoardEventKind::Invest => Some(BoardBumpTarget::Invest),
                BoardEventKind::BestCrafts => Some(BoardBumpTarget::BestCrafts),
                BoardEventKind::Exchange | BoardEventKind::Playbook => {
                    Some(BoardBumpTarget::Exchange)
                }
                BoardEventKind::Spreads => Some(BoardBumpTarget::Spreads),
                BoardEventKind::Loops => Some(BoardBumpTarget::Loops),
                BoardEventKind::Router => Some(BoardBumpTarget::Router),
                BoardEventKind::Swings => Some(BoardBumpTarget::Swings),
                BoardEventKind::Radar => Some(BoardBumpTarget::Shocks),
                BoardEventKind::Conversions => Some(BoardBumpTarget::Conversions),
                BoardEventKind::Reforge => Some(BoardBumpTarget::Reforge),
                BoardEventKind::Remnants => Some(BoardBumpTarget::Remnants),
                BoardEventKind::Runeforging => Some(BoardBumpTarget::Runeforging),
                BoardEventKind::Encounters => Some(BoardBumpTarget::Encounters),
                BoardEventKind::Gambles => Some(BoardBumpTarget::Gambles),
                BoardEventKind::Gems => Some(BoardBumpTarget::Gems),
                BoardEventKind::Links => Some(BoardBumpTarget::Links),
                BoardEventKind::Beasts => Some(BoardBumpTarget::Beasts),
                BoardEventKind::Cards => Some(BoardBumpTarget::Cards),
                BoardEventKind::Leagues
                | BoardEventKind::Shocks
                | BoardEventKind::PriceIndex
                | BoardEventKind::ModLevels
                | BoardEventKind::FilterEconomy
                | BoardEventKind::Unknown => None,
            };
            target.map(BoardBumpAction::simple).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

#[derive(Debug)]
struct PendingBoardBump<T> {
    seq: u64,
    bump_shocks_sse: bool,
    task: Option<T>,
}

/// Tracks pending jittered board invalidation timers so bursts for the same
/// board coalesce into a single scheduled refetch.
#[derive(Debug)]
struct BoardInvalidationCoalescer<T> {
    next_seq: u64,
    pending: HashMap<BoardBumpTarget, PendingBoardBump<T>>,
}

impl<T> Default for BoardInvalidationCoalescer<T> {
    fn default() -> Self {
        Self {
            next_seq: 0,
            pending: HashMap::new(),
        }
    }
}

impl<T> BoardInvalidationCoalescer<T> {
    /// Registers a pending jittered bump for `action.target` if none is active.
    ///
    /// Returns `Some(seq)` when the caller should spawn a new delayed dispatch
    /// timer, or `None` when an already-pending timer for `action.target`
    /// absorbed the invalidation (merging `bump_shocks_sse` when applicable).
    fn enqueue(&mut self, action: BoardBumpAction) -> Option<u64> {
        if let Some(slot) = self.pending.get_mut(&action.target) {
            slot.bump_shocks_sse |= action.bump_shocks_sse;
            return None;
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        self.pending.insert(
            action.target,
            PendingBoardBump {
                seq,
                bump_shocks_sse: action.bump_shocks_sse,
                task: None,
            },
        );
        Some(seq)
    }

    /// Associates a spawned timer handle with an active pending slot.
    fn attach_task(&mut self, target: BoardBumpTarget, seq: u64, task: T) {
        if let Some(slot) = self.pending.get_mut(&target)
            && slot.seq == seq
        {
            slot.task = Some(task);
        }
    }

    /// Consumes the pending slot if `seq` still matches the active entry,
    /// returning the merged `bump_shocks_sse` flag to dispatch.
    fn take_due(&mut self, target: BoardBumpTarget, seq: u64) -> Option<bool> {
        let matches = self
            .pending
            .get(&target)
            .is_some_and(|slot| slot.seq == seq);
        if !matches {
            return None;
        }
        self.pending
            .remove(&target)
            .map(|slot| slot.bump_shocks_sse)
    }

    /// Cancels and removes every pending timer handle.
    fn clear_with<F: FnMut(T)>(&mut self, mut cancel: F) {
        for (_, slot) in self.pending.drain() {
            if let Some(task) = slot.task {
                cancel(task);
            }
        }
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

const fn is_disrupted_connection_state(state: &ConnectionState) -> bool {
    matches!(
        state,
        ConnectionState::Reconnecting { .. } | ConnectionState::UpgradeRequired { .. }
    )
}

/// Tracks whether transitioning to [`ConnectionState::Live`] should trigger a
/// full board resync (`bump_all`).
///
/// Cold-start `Disconnected -> Connecting -> Live` skips the redundant resync
/// because mounted views already initiated their initial fetches; entering
/// `Live` after any disruption (`Reconnecting` or `UpgradeRequired`) returns
/// `true` once and clears the flag.
fn transition_sse_live_resync(
    prev_state: &ConnectionState,
    next_state: &ConnectionState,
    needs_resync_on_live: &mut bool,
) -> bool {
    if is_disrupted_connection_state(next_state) {
        *needs_resync_on_live = true;
    }
    let was_live = matches!(prev_state, ConnectionState::Live);
    let now_live = matches!(next_state, ConnectionState::Live);
    if now_live && !was_live && *needs_resync_on_live {
        *needs_resync_on_live = false;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use avarum_core::Game;
    use avarum_core::api::{BoardEventKind, BoardInvalidationEvent};

    use crate::api::ConnectionState;
    use crate::routes::{ToolId, sidebar_sections};
    use crate::ui::glyphs::tool_glyph;

    use super::{
        BoardBumpAction, BoardBumpTarget, BoardInvalidationCoalescer,
        embedded_auxiliary_stylesheet, embedded_stylesheet, format_route_announcement,
        inline_fonts_in_css, is_disrupted_connection_state, resolve_board_invalidation_actions,
        transition_sse_live_resync, workspace_settle_key,
    };

    #[test]
    fn default_game_labels_match() {
        assert_eq!(Game::Poe1.label(), "PoE 1");
        assert_eq!(Game::Poe2.label(), "PoE 2");
    }

    #[test]
    fn workspace_settle_key_distinguishes_tools_and_games_but_keeps_settings_stable() {
        assert_eq!(
            workspace_settle_key(ToolId::Settings, Game::Poe1),
            "settings"
        );
        assert_eq!(
            workspace_settle_key(ToolId::Settings, Game::Poe2),
            "settings"
        );
        assert_eq!(
            workspace_settle_key(ToolId::BestCrafts, Game::Poe1),
            "poe1:best-crafts"
        );
        assert_eq!(
            workspace_settle_key(ToolId::BestCrafts, Game::Poe2),
            "poe2:best-crafts"
        );
        assert_ne!(
            workspace_settle_key(ToolId::Exchange, Game::Poe1),
            workspace_settle_key(ToolId::Spreads, Game::Poe1)
        );
    }

    #[test]
    fn route_announcement_includes_game_except_for_settings() {
        assert_eq!(
            format_route_announcement(ToolId::BestCrafts, Game::Poe1),
            "Best Crafts — PoE 1"
        );
        assert_eq!(
            format_route_announcement(ToolId::Router, Game::Poe2),
            "Router — PoE 2"
        );
        assert_eq!(
            format_route_announcement(ToolId::Settings, Game::Poe1),
            "Settings"
        );
        assert_eq!(
            format_route_announcement(ToolId::Settings, Game::Poe2),
            "Settings"
        );
    }

    #[test]
    fn every_tool_in_a_game_has_a_distinct_navigation_glyph() {
        for game in Game::ALL {
            let mut seen = Vec::new();
            for (_, tools) in sidebar_sections(game) {
                for tool in tools {
                    let glyph = tool_glyph(tool);
                    assert!(
                        !seen.contains(&glyph),
                        "duplicate glyph {glyph:?} for {tool:?} in {game:?}"
                    );
                    seen.push(glyph);
                }
            }
            let settings_glyph = tool_glyph(ToolId::Settings);
            assert!(
                !seen.contains(&settings_glyph),
                "settings glyph collides with a sidebar tool in {game:?}"
            );
        }
    }

    #[test]
    fn embedded_stylesheet_inlines_all_local_fonts_safely() {
        let css = embedded_stylesheet();
        assert!(css.contains("--bg-base: #121110"));
        assert!(css.contains("--bg-elevated: #1e1b18"));
        assert!(css.contains("--mod-fractured: #dfd2a2"));
        assert!(css.contains("--mod-crafted: #8cc6f2"));
        assert!(css.contains("--mod-implicit: var(--text-muted)"));
        assert!(css.contains("--rarity-rare-text: #ede585"));
        assert!(css.contains("--rarity-magic-text: #a6abff"));
        assert!(css.contains("--rarity-currency-text: #c8ba9a"));
        assert!(css.contains("--danger-edge: #c93b40"));
        assert!(css.contains("--histo-bar-crown:"));
        assert!(css.contains(".board-card"));
        assert!(css.contains(".titlebar"));
        assert!(!css.contains("--shadow-titlebar"));
        assert!(css.contains(".titlebar-select"));
        assert!(css.contains(".titlebar-status"));
        assert!(css.contains(".titlebar-jump"));
        assert!(css.contains(".titlebar-jump-kbd"));
        assert!(css.contains(".sidebar-group-toggle"));
        assert!(css.contains(".sidebar-group-body"));
        assert!(css.contains(".sidebar-rail-divider"));
        assert!(css.contains(".sidebar-rail-flyout"));
        assert!(css.contains(".rail-category-trigger"));
        assert!(css.contains(".sidebar-rail-menu"));
        assert!(css.contains(".sidebar-rail-menu-item"));
        assert!(css.contains(".quick-switcher-dialog"));
        assert!(css.contains(".quick-switcher-row"));
        assert!(css.contains(".window-frame-focused"));
        assert!(css.contains(".well"));
        assert!(css.contains(".overlay-frame"));
        assert!(css.contains(".notif-hud-shell"));
        assert!(css.contains(".notif-card"));
        assert!(css.contains(".titlebar-notif-unread"));
        assert!(css.contains(".notif-range"));
        assert!(css.contains(".notif-check"));
        assert!(css.contains(".btn-close-quiet"));
        assert!(css.contains(".panel-card"));
        assert!(css.contains(".field-sm"));
        assert!(css.contains(".title-page"));
        assert!(css.contains(".title-pane"));
        assert!(css.contains(".figure-glance"));
        assert!(css.contains("--z-toast:"));
        assert!(!css.contains("--line-interactive"));
        assert!(css.contains(".tag-unique"));
        assert!(css.contains(".tag-danger"));
        assert!(css.contains(".tag-count"));
        assert!(css.contains("--z-popover:"));
        assert!(css.contains("pointer:coarse") || css.contains("pointer: coarse"));
        assert!(!css.contains(".collapse-inline-fade"));
        assert!(css.contains(".ov-icon-btn"));
        assert!(css.contains(".inline-action-btn"));
        assert!(css.contains(".link"));
        assert!(css.contains(".mod-row-section-end"));
        assert!(css.contains(".listings-dim-after"));
        assert!(css.contains(".glance-hero-dim"));
        assert!(css.contains(".price-cell-val"));
        assert!(css.contains(".settings-tablist"));
        assert!(css.contains(".quick-switcher-list"));
        assert!(css.contains(".sidebar-nav-list"));
        assert!(css.contains("data-ind-ready"));
        assert!(css.contains("data-ind-anim"));
        assert!(css.contains(":disabled)::before"));
        assert!(css.contains("isolation: isolate"));
        assert!(css.contains(".sidebar-rail-flyout[data-snap=\"true\"]"));
        assert!(css.contains("--flyout-x"));
        assert!(css.contains(".chart-trace-reveal"));
        assert!(!css.contains("clip-path: inset(-4px"));
        assert!(css.contains("scaleX(1)"));
        assert!(css.contains("--ind-w-num"));
        assert!(css.contains(".hud-custom-track"));
        assert!(css.contains("[data-ov-seq] .banner-slot"));
        assert!(css.contains("[data-ov-seq] .collapse-slot:not([data-enter=\"settled\"])"));
        assert!(css.contains(".chart-vol-active"));
        assert!(css.contains(".profile-bar-unfurl"));
        assert!(css.contains(".sort-caret"));
        assert!(css.contains(".copy-glyph-stack"));
        assert!(css.contains(".copy-confirm-btn[data-copied=\"true\"]:active:not(:disabled)"));
        assert!(css.contains(".router-swap-glyph"));
        assert!(css.contains(".wordmark-diamond-buy"));
        assert!(css.contains(".wordmark-diamond-sell"));
        assert!(!css.contains(".btn-bronze::before"));
        assert!(!css.contains("bronze-edge-catch"));
        assert!(css.contains(".overlay-rarity-edge"));
        assert!(css.contains(".remnant-rail-badge"));
        assert!(css.contains(".remnant-badge-best::before"));
        assert!(css.contains(".filter-chip-slot"));
        assert!(css.contains(".row-live-arrive-a"));
        assert!(css.contains(".row-live-arrive-b"));
        assert!(!css.contains(".footer-notches-dim"));
        assert!(!css.contains(".bo-notch"));
        assert!(!css.contains(".price-copy-btn"));
        assert!(!css.contains(".close-disc"));
        assert_eq!(css.matches("data:font/otf;base64,").count(), 0);
        assert_eq!(css.matches("data:font/ttf;base64,").count(), 1);
        assert_eq!(css.matches("data:font/woff2;base64,").count(), 3);
        assert!(!css.contains("../fonts/"));
        assert!(!css.to_ascii_lowercase().contains("</style"));
    }

    #[test]
    fn embedded_stylesheet_uses_bundled_marcellus_instrument_and_no_fontin() {
        let css = embedded_stylesheet();
        assert!(css.contains("font-family: \"Marcellus SC\""));
        assert!(css.contains("font-family: \"Instrument Sans\""));
        assert!(css.contains("--face-display: \"Marcellus SC\", Georgia, serif"));
        assert!(css.contains("--face-body: \"Instrument Sans\", system-ui, sans-serif"));
        assert!(css.contains("--face-num: \"Instrument Sans\", system-ui, sans-serif"));
        assert!(css.contains("--profit: #94c4ea"));
        assert!(css.contains("--profit-edge: #4a6682"));
        assert!(css.contains("SIL Open Font License 1.1"));
        assert!(css.contains("Brian J. Bonislawsky DBA Astigmatic"));
        assert!(css.contains("The Instrument Sans Project Authors"));
        assert!(css.contains("IBM Corp. with Reserved Font Name \"Plex\""));
        assert!(!css.to_ascii_lowercase().contains("fontin"));
        assert!(!css.contains("Alegreya"));
        assert!(!css.contains("IBM Plex Sans"));
    }

    #[test]
    fn interactive_border_tokens_meet_wcag_non_text_contrast() {
        fn parse_css_color(raw: &str) -> ([f64; 3], f64) {
            let trimmed = raw.trim().trim_end_matches(';').trim();
            if let Some(hex) = trimmed.strip_prefix('#') {
                assert_eq!(hex.len(), 6, "expected 6-digit hex color, got {trimmed}");
                let r = f64::from(u8::from_str_radix(&hex[0..2], 16).unwrap());
                let g = f64::from(u8::from_str_radix(&hex[2..4], 16).unwrap());
                let b = f64::from(u8::from_str_radix(&hex[4..6], 16).unwrap());
                return ([r, g, b], 1.0);
            }
            let inner = trimmed
                .strip_prefix("rgb(")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or_else(|| panic!("expected hex or rgb(...) color, got {trimmed}"));
            let (rgb_part, alpha_part) = inner
                .split_once('/')
                .unwrap_or_else(|| panic!("expected rgb(r g b / a), got {trimmed}"));
            let chans: Vec<f64> = rgb_part
                .split_whitespace()
                .map(|v| v.parse::<f64>().unwrap())
                .collect();
            assert_eq!(chans.len(), 3, "expected 3 RGB channels in {trimmed}");
            let alpha: f64 = alpha_part.trim().parse().unwrap();
            ([chans[0], chans[1], chans[2]], alpha)
        }

        fn srgb_to_linear(channel_255: f64) -> f64 {
            let c = channel_255 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }

        fn relative_luminance(rgb: [f64; 3]) -> f64 {
            0.2126 * srgb_to_linear(rgb[0])
                + 0.7152 * srgb_to_linear(rgb[1])
                + 0.0722 * srgb_to_linear(rgb[2])
        }

        fn contrast_over(fg: [f64; 3], alpha: f64, bg: [f64; 3]) -> f64 {
            let composited = [
                fg[0] * alpha + bg[0] * (1.0 - alpha),
                fg[1] * alpha + bg[1] * (1.0 - alpha),
                fg[2] * alpha + bg[2] * (1.0 - alpha),
            ];
            let l1 = relative_luminance(composited);
            let l2 = relative_luminance(bg);
            let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
            (hi + 0.05) / (lo + 0.05)
        }

        let tokens_css = include_str!("../assets/css/tokens.css");
        let lookup = |name: &str| -> ([f64; 3], f64) {
            let prefix = format!("{name}:");
            let line = tokens_css
                .lines()
                .find_map(|l| l.trim().strip_prefix(&prefix))
                .unwrap_or_else(|| panic!("token {name} missing from tokens.css"));
            let val = line.split("/*").next().unwrap().trim();
            parse_css_color(val)
        };

        let surfaces = [
            ("#121110", [18.0, 17.0, 16.0]),
            ("#171513", [23.0, 21.0, 19.0]),
        ];
        let checked_tokens = [
            "--hairline-control",
            "--chip-active-edge",
            "--bronze-edge",
            "--bronze-edge-soft",
            "--bronze-edge-hover",
            "--metal-steel-edge",
            "--buy-edge",
            "--sell-edge",
            "--new-edge",
            "--histo-bar",
            "--histo-bar-crown",
        ];

        for token in checked_tokens {
            let (fg, alpha) = lookup(token);
            for (surface_name, bg) in surfaces {
                let ratio = contrast_over(fg, alpha, bg);
                assert!(
                    ratio >= 3.0,
                    "{token} contrast on {surface_name} is {ratio:.2}:1 (must be >= 3.00:1)"
                );
            }
        }
    }

    #[test]
    fn embedded_auxiliary_stylesheet_inlines_only_instrument_sans_subset() {
        let full = embedded_stylesheet();
        let aux = embedded_auxiliary_stylesheet();
        assert_eq!(aux.matches("@font-face").count(), 2);
        assert_eq!(aux.matches("data:font/woff2;base64,").count(), 2);
        assert!(aux.contains("SIL Open Font License 1.1"));
        assert!(aux.contains("The Instrument Sans Project Authors"));
        assert!(!aux.to_ascii_lowercase().contains("fontin"));
        assert!(!aux.contains("font-family: \"Marcellus SC\""));
        assert!(!aux.contains("font-family: \"IBM Plex Mono\""));
        assert!(!aux.contains("../fonts/"));
        assert!(aux.len() < full.len());
    }

    #[test]
    fn inline_fonts_in_css_handles_all_quote_styles_and_preserves_other_urls() {
        let sample = "@font-face{src:url(\"../fonts/a.woff2\")}\
            @font-face{src:url('../fonts/a.woff2')}\
            @font-face{src:url(../fonts/a.woff2)}\
            .bg{background:url(\"https://example.test/img.png\")}";
        let out = inline_fonts_in_css(sample, &[("../fonts/a.woff2", "font/woff2", b"hi")]);
        assert_eq!(
            out.matches("url(\"data:font/woff2;base64,aGk=\")").count(),
            3
        );
        assert!(out.contains("url(\"https://example.test/img.png\")"));
    }

    #[test]
    fn sse_live_resync_skips_cold_start_and_fires_on_reconnect() {
        let reconnecting = ConnectionState::Reconnecting {
            attempt: 1,
            last_error: "timeout".to_owned(),
            auth_failure: None,
        };

        // Cold start: Disconnected -> Connecting -> Live does not bump all signals.
        let mut needs_resync = is_disrupted_connection_state(&ConnectionState::Disconnected);
        assert!(!needs_resync);
        assert!(!transition_sse_live_resync(
            &ConnectionState::Disconnected,
            &ConnectionState::Connecting,
            &mut needs_resync
        ));
        assert!(!transition_sse_live_resync(
            &ConnectionState::Connecting,
            &ConnectionState::Live,
            &mut needs_resync
        ));
        assert!(!needs_resync);

        // Mid-session disconnect -> reconnect triggers a single resync.
        assert!(!transition_sse_live_resync(
            &ConnectionState::Live,
            &reconnecting,
            &mut needs_resync
        ));
        assert!(needs_resync);
        assert!(transition_sse_live_resync(
            &reconnecting,
            &ConnectionState::Live,
            &mut needs_resync
        ));
        assert!(!needs_resync);

        // Duplicate Live callback does not re-trigger resync.
        assert!(!transition_sse_live_resync(
            &ConnectionState::Live,
            &ConnectionState::Live,
            &mut needs_resync
        ));

        // Explicit reconnect after a paused failure (e.g. 401/403) starts disrupted and resyncs.
        let mut manual_reconnect_needs_resync = is_disrupted_connection_state(&reconnecting);
        assert!(manual_reconnect_needs_resync);
        assert!(!transition_sse_live_resync(
            &reconnecting,
            &ConnectionState::Connecting,
            &mut manual_reconnect_needs_resync
        ));
        assert!(transition_sse_live_resync(
            &ConnectionState::Connecting,
            &ConnectionState::Live,
            &mut manual_reconnect_needs_resync
        ));
        assert!(!manual_reconnect_needs_resync);
    }

    fn board_event(
        kind: BoardEventKind,
        game: Game,
        league: Option<&str>,
    ) -> BoardInvalidationEvent {
        BoardInvalidationEvent {
            kind,
            game,
            league: league.map(str::to_owned),
            revision: 1,
        }
    }

    #[test]
    fn board_invalidation_resolution_filters_active_game_and_shocks_league() {
        let resolve = |kind, game, league| {
            resolve_board_invalidation_actions(
                &board_event(kind, game, league),
                Game::Poe1,
                Some("Settlers"),
                None,
            )
        };

        // Active-game board kinds map 1-to-1 and ignore inactive-game events.
        let active_game_cases = [
            (BoardEventKind::Invest, BoardBumpTarget::Invest),
            (BoardEventKind::BestCrafts, BoardBumpTarget::BestCrafts),
            (BoardEventKind::Exchange, BoardBumpTarget::Exchange),
            (BoardEventKind::Playbook, BoardBumpTarget::Exchange),
            (BoardEventKind::Spreads, BoardBumpTarget::Spreads),
            (BoardEventKind::Loops, BoardBumpTarget::Loops),
            (BoardEventKind::Router, BoardBumpTarget::Router),
            (BoardEventKind::Swings, BoardBumpTarget::Swings),
            (BoardEventKind::Radar, BoardBumpTarget::Shocks),
            (BoardEventKind::Conversions, BoardBumpTarget::Conversions),
            (BoardEventKind::Reforge, BoardBumpTarget::Reforge),
            (BoardEventKind::Remnants, BoardBumpTarget::Remnants),
            (BoardEventKind::Runeforging, BoardBumpTarget::Runeforging),
            (BoardEventKind::Encounters, BoardBumpTarget::Encounters),
            (BoardEventKind::Gambles, BoardBumpTarget::Gambles),
            (BoardEventKind::Gems, BoardBumpTarget::Gems),
            (BoardEventKind::Links, BoardBumpTarget::Links),
            (BoardEventKind::Beasts, BoardBumpTarget::Beasts),
            (BoardEventKind::Cards, BoardBumpTarget::Cards),
        ];
        for (kind, expected_target) in active_game_cases {
            assert_eq!(
                resolve(kind, Game::Poe1, Some("Settlers")),
                vec![BoardBumpAction::simple(expected_target)],
                "unexpected active-game mapping for {kind:?}"
            );
            assert_eq!(
                resolve(kind, Game::Poe2, Some("Standard")),
                Vec::new(),
                "inactive-game event should be ignored for {kind:?}"
            );
        }

        // Shocks bumps both Shocks and Exchange, gating shocks_sse on active or game-wide league.
        assert_eq!(
            resolve(BoardEventKind::Shocks, Game::Poe1, Some("Settlers")),
            vec![
                BoardBumpAction {
                    target: BoardBumpTarget::Shocks,
                    bump_shocks_sse: true,
                },
                BoardBumpAction::simple(BoardBumpTarget::Exchange),
            ]
        );
        assert_eq!(
            resolve(BoardEventKind::Shocks, Game::Poe1, None),
            vec![
                BoardBumpAction {
                    target: BoardBumpTarget::Shocks,
                    bump_shocks_sse: true,
                },
                BoardBumpAction::simple(BoardBumpTarget::Exchange),
            ]
        );
        assert_eq!(
            resolve(BoardEventKind::Shocks, Game::Poe1, Some("Standard")),
            vec![
                BoardBumpAction {
                    target: BoardBumpTarget::Shocks,
                    bump_shocks_sse: false,
                },
                BoardBumpAction::simple(BoardBumpTarget::Exchange),
            ]
        );
        assert_eq!(
            resolve(BoardEventKind::Shocks, Game::Poe2, Some("Standard")),
            Vec::new()
        );
    }

    #[test]
    fn board_invalidation_resolution_handles_global_and_filter_economy_events() {
        let resolve = |kind, game, league, pinned| {
            resolve_board_invalidation_actions(
                &board_event(kind, game, league),
                Game::Poe1,
                None,
                pinned,
            )
        };

        // Global kinds dispatch regardless of active game.
        assert_eq!(
            resolve(BoardEventKind::Leagues, Game::Poe2, None, None),
            vec![BoardBumpAction::simple(BoardBumpTarget::Leagues)]
        );
        assert_eq!(
            resolve(
                BoardEventKind::PriceIndex,
                Game::Poe2,
                Some("Standard"),
                None
            ),
            vec![BoardBumpAction::simple(BoardBumpTarget::PriceIndex)]
        );
        assert_eq!(
            resolve(BoardEventKind::ModLevels, Game::Poe2, None, None),
            vec![BoardBumpAction::simple(BoardBumpTarget::ModLevels)]
        );

        // FilterEconomy routes per game and respects the pinned filter league.
        assert_eq!(
            resolve(
                BoardEventKind::FilterEconomy,
                Game::Poe2,
                Some("Dawn"),
                Some("Dawn")
            ),
            vec![BoardBumpAction::simple(BoardBumpTarget::Poe2Filter)]
        );
        assert_eq!(
            resolve(
                BoardEventKind::FilterEconomy,
                Game::Poe2,
                Some("Standard"),
                Some("Dawn")
            ),
            Vec::new()
        );
        assert_eq!(
            resolve(
                BoardEventKind::FilterEconomy,
                Game::Poe1,
                None,
                Some("Settlers")
            ),
            vec![BoardBumpAction::simple(BoardBumpTarget::Poe1Filter)]
        );

        // Unknown event kinds are ignored.
        assert_eq!(
            resolve(BoardEventKind::Unknown, Game::Poe1, None, None),
            Vec::new()
        );
    }

    #[test]
    fn board_invalidation_coalescer_deduplicates_per_board_and_merges_shocks_sse() {
        let mut coalescer = BoardInvalidationCoalescer::<usize>::default();

        // Repeated events for the same target coalesce while pending.
        let seq1 = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::BestCrafts))
            .expect("first BestCrafts enqueue must schedule");
        assert!(
            coalescer
                .enqueue(BoardBumpAction::simple(BoardBumpTarget::BestCrafts))
                .is_none(),
            "second BestCrafts enqueue while pending must coalesce"
        );
        assert_eq!(coalescer.pending_len(), 1);

        // Distinct board targets schedule independently.
        let seq_spreads = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::Spreads))
            .expect("distinct board target must schedule independently");
        assert_eq!(coalescer.pending_len(), 2);

        // Dispatching clears the slot and allows subsequent events to re-arm.
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::BestCrafts, seq1),
            Some(false)
        );
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::BestCrafts, seq1),
            None,
            "duplicate take_due must be ignored"
        );
        let seq_rearm = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::BestCrafts))
            .expect("post-dispatch event must re-arm");
        assert_ne!(seq_rearm, seq1);
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::Spreads, seq_spreads),
            Some(false)
        );

        // Shocks coalescing across leagues upgrades and retains bump_shocks_sse.
        let seq_shocks = coalescer
            .enqueue(BoardBumpAction {
                target: BoardBumpTarget::Shocks,
                bump_shocks_sse: false,
            })
            .expect("first Shocks enqueue must schedule");
        assert!(
            coalescer
                .enqueue(BoardBumpAction {
                    target: BoardBumpTarget::Shocks,
                    bump_shocks_sse: true,
                })
                .is_none()
        );
        assert!(
            coalescer
                .enqueue(BoardBumpAction::simple(BoardBumpTarget::Shocks))
                .is_none()
        );
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::Shocks, seq_shocks),
            Some(true),
            "coalesced active-league Shocks event must preserve bump_shocks_sse"
        );

        // PoE 1 and PoE 2 filter economy invalidations track independently.
        let seq_p1 = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::Poe1Filter))
            .expect("PoE 1 filter must schedule");
        let seq_p2 = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::Poe2Filter))
            .expect("PoE 2 filter must schedule independently");
        assert!(
            coalescer
                .enqueue(BoardBumpAction::simple(BoardBumpTarget::Poe1Filter))
                .is_none()
        );
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::Poe1Filter, seq_p1),
            Some(false)
        );
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::Poe2Filter, seq_p2),
            Some(false)
        );
    }

    #[test]
    fn board_invalidation_coalescer_cancel_clears_tasks_and_rejects_stale_seqs() {
        let mut coalescer = BoardInvalidationCoalescer::<usize>::default();

        let seq_bc = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::BestCrafts))
            .unwrap();
        coalescer.attach_task(BoardBumpTarget::BestCrafts, seq_bc, 101);
        let seq_ex = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::Exchange))
            .unwrap();
        coalescer.attach_task(BoardBumpTarget::Exchange, seq_ex, 202);

        let mut cancelled = Vec::new();
        coalescer.clear_with(|task_id| cancelled.push(task_id));
        cancelled.sort_unstable();
        assert_eq!(cancelled, vec![101, 202]);
        assert_eq!(coalescer.pending_len(), 0);
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::BestCrafts, seq_bc),
            None
        );

        // Re-enqueueing after cancel rejects stale seqs without clobbering the new slot.
        let seq_new = coalescer
            .enqueue(BoardBumpAction::simple(BoardBumpTarget::BestCrafts))
            .unwrap();
        coalescer.attach_task(BoardBumpTarget::BestCrafts, seq_bc, 999);
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::BestCrafts, seq_bc),
            None
        );
        assert_eq!(coalescer.pending_len(), 1);
        assert_eq!(
            coalescer.take_due(BoardBumpTarget::BestCrafts, seq_new),
            Some(false)
        );
    }

    #[tokio::test]
    async fn board_invalidation_jitter_scheduler_coalesces_burst_and_supports_cancel() {
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let coalescer = Rc::new(RefCell::new(BoardInvalidationCoalescer::<
                    tokio::task::JoinHandle<()>,
                >::default()));
                let (tx, mut rx) =
                    tokio::sync::mpsc::unbounded_channel::<(BoardBumpTarget, bool)>();
                let spawned_timers = Rc::new(RefCell::new(0usize));

                let dispatch = |ev: BoardInvalidationEvent, delay: Duration| {
                    let actions = resolve_board_invalidation_actions(
                        &ev,
                        Game::Poe1,
                        Some("Settlers"),
                        Some("Settlers"),
                    );
                    for action in actions {
                        let maybe_seq = coalescer.borrow_mut().enqueue(action);
                        if let Some(seq) = maybe_seq {
                            *spawned_timers.borrow_mut() += 1;
                            let coalescer_task = Rc::clone(&coalescer);
                            let tx_task = tx.clone();
                            let handle = tokio::task::spawn_local(async move {
                                tokio::time::sleep(delay).await;
                                let due = coalescer_task.borrow_mut().take_due(action.target, seq);
                                if let Some(bump_shocks_sse) = due {
                                    let _ = tx_task.send((action.target, bump_shocks_sse));
                                }
                            });
                            coalescer
                                .borrow_mut()
                                .attach_task(action.target, seq, handle);
                        }
                    }
                };

                // Burst of repeated events across overlapping kinds.
                for _ in 0..4 {
                    dispatch(
                        board_event(BoardEventKind::BestCrafts, Game::Poe1, Some("Settlers")),
                        Duration::from_millis(20),
                    );
                }
                dispatch(
                    board_event(BoardEventKind::Exchange, Game::Poe1, Some("Settlers")),
                    Duration::from_millis(20),
                );
                dispatch(
                    board_event(BoardEventKind::Playbook, Game::Poe1, Some("Settlers")),
                    Duration::from_millis(20),
                );
                dispatch(
                    board_event(BoardEventKind::Shocks, Game::Poe1, Some("Standard")),
                    Duration::from_millis(20),
                );
                dispatch(
                    board_event(BoardEventKind::Shocks, Game::Poe1, Some("Settlers")),
                    Duration::from_millis(20),
                );

                // Must not bump synchronously before jitter elapses, and only 3 timers spawn
                // (BestCrafts, Exchange, Shocks) for all 8 incoming events.
                assert!(rx.try_recv().is_err());
                assert_eq!(*spawned_timers.borrow(), 3);
                assert_eq!(coalescer.borrow().pending_len(), 3);

                let mut fired = Vec::with_capacity(3);
                for _ in 0..3 {
                    let item = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                        .await
                        .expect("jittered board invalidation timed out")
                        .expect("channel closed unexpectedly");
                    fired.push(item);
                }
                assert!(rx.try_recv().is_err());
                assert!(fired.contains(&(BoardBumpTarget::BestCrafts, false)));
                assert!(fired.contains(&(BoardBumpTarget::Exchange, false)));
                assert!(fired.contains(&(BoardBumpTarget::Shocks, true)));
                assert_eq!(coalescer.borrow().pending_len(), 0);

                // Cancelling before jitter elapses aborts the pending bump.
                dispatch(
                    board_event(BoardEventKind::Spreads, Game::Poe1, Some("Settlers")),
                    Duration::from_millis(20),
                );
                assert_eq!(coalescer.borrow().pending_len(), 1);
                coalescer.borrow_mut().clear_with(|handle| handle.abort());
                tokio::task::yield_now().await;
                assert!(rx.try_recv().is_err());
                assert_eq!(coalescer.borrow().pending_len(), 0);
            })
            .await;
    }
}

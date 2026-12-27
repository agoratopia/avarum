//! System runtime alert builders and SSE connection-state transition tracker.

use std::time::Duration;

use avarum_core::Game;

use crate::api::{ConnectionState, SseAuthFailure};
use crate::config::NotificationCategory;
use crate::notifications::audio::TonePreset;
use crate::notifications::{
    DeliveryOverride, NotificationAction, NotificationActionStyle, NotificationNavTarget,
    NotificationRequest, NotificationSeverity,
};
use crate::routes::ToolId;

/// Callback action ID emitted when the user clicks "Restart to update" on an update alert.
pub const UPDATE_ACTION_RESTART: &str = "updater.restart_and_install";

/// Callback action ID emitted when the user clicks "Release notes" on an update alert.
pub const UPDATE_ACTION_NOTES: &str = "updater.open_release_notes";

const UPDATE_READY_COOLDOWN: Duration = Duration::from_hours(6);

/// Consecutive non-auth SSE reconnect attempts required before emitting an outage alert.
///
/// Transient 1-2 attempt blips (for example brief network handoffs or server restarts)
/// stay silent so the user is only interrupted for sustained disconnects.
pub const SSE_OUTAGE_ATTEMPT_THRESHOLD: u32 = 3;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const UIPI_COOLDOWN: Duration = Duration::from_secs(60);
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const HOTKEY_COOLDOWN: Duration = Duration::from_mins(5);
const CONFIG_SAVE_COOLDOWN: Duration = Duration::from_secs(60);
const SSE_UNAUTHORIZED_COOLDOWN: Duration = Duration::from_mins(30);
const SSE_DISCONNECT_COOLDOWN: Duration = Duration::from_mins(10);
const POESESSID_COOLDOWN: Duration = Duration::from_mins(30);
const HISTORY_SAVE_COOLDOWN: Duration = Duration::from_mins(5);
const CATALOG_ERROR_COOLDOWN: Duration = Duration::from_mins(10);
const CLIPBOARD_ERROR_COOLDOWN: Duration = Duration::from_secs(10);
const PAUSE_TOGGLE_TTL: Duration = Duration::from_secs(3);
const RECONNECTED_TTL: Duration = Duration::from_secs(4);

fn open_settings_action() -> NotificationAction {
    NotificationAction::navigate(
        "open-settings",
        "Settings",
        NotificationNavTarget {
            game: None,
            league: None,
            tool: ToolId::Settings,
            focus_market_id: None,
            focus_position_id: None,
            focus_order_id: None,
        },
    )
}

/// Routine in-app confirmation toast (silent, forced in-app, never recorded in History).
pub fn ephemeral_info(title: impl Into<String>) -> NotificationRequest {
    NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Info,
        title,
    )
    .with_tone(TonePreset::Silent)
    .with_delivery(DeliveryOverride::ForceInApp)
    .ephemeral()
}

/// Deduped `System` / `Critical` HUD alert surfaced over Path of Exile when Windows UIPI
/// blocks hotkey capture or `/hideout` injection because PoE runs elevated.
///
/// Uses [`DeliveryOverride::ForceHud`] so elevation blocks always remain visible over
/// Path of Exile even when DND or `HudDisplayPolicy::Never` is active, while still
/// honoring the 60-second cooldown deduplicator.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn uipi_elevation_alert(message: impl Into<String>) -> NotificationRequest {
    NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Critical,
        "Capture blocked — run as Administrator",
    )
    .with_summary(message)
    .with_dedupe("system:uipi-elevation", UIPI_COOLDOWN)
    .with_bypass_dnd(true)
    .with_delivery(DeliveryOverride::ForceHud)
}

/// Deduped `System` / `Warning` interactive alert for hotkey parse, conflict, or OS
/// registration failures with a 1-click `"Settings"` jump.
///
/// The dedupe key includes the normalized offending `chord` so repeated bind failures
/// for the same chord stay quiet for 5 minutes while trying a new broken chord in
/// Settings alerts immediately.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn hotkey_error_alert(
    kind_slug: &str,
    chord: &str,
    title: impl Into<String>,
    summary: impl Into<String>,
) -> NotificationRequest {
    let norm_chord = chord.trim().to_ascii_lowercase();
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        title,
    )
    .with_summary(summary)
    .with_action(open_settings_action())
    .with_bypass_dnd(true)
    .with_dedupe(
        format!("system:hotkey:{kind_slug}:{norm_chord}"),
        HOTKEY_COOLDOWN,
    )
}

/// Startup configuration load failure recorded in History with a `"Settings"` jump.
pub fn config_load_error_alert(err: impl Into<String>) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "Could not load configuration",
    )
    .with_summary(err)
    .with_action(open_settings_action())
    .with_delivery(DeliveryOverride::ForceInApp)
}

/// Startup notice emitted when one or more DPAPI-encrypted credential fields
/// failed to decrypt and were cleared individually while preserving all other settings.
pub fn config_credentials_recovered_alert(summary: impl Into<String>) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "Saved credentials need attention",
    )
    .with_summary(summary)
    .with_action(open_settings_action())
    .with_delivery(DeliveryOverride::ForceInApp)
}

/// Configuration persistence failure recorded in History so silent auto-save errors
/// are never lost.
///
/// When `explicit_save` is `true` (user clicked Save in Settings), bypasses cooldown
/// and forces in-app display so explicit save failures never vanish under DND or a
/// prior auto-persist failure cooldown.
pub fn config_save_error_alert(err: impl Into<String>, explicit_save: bool) -> NotificationRequest {
    let req = NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "Could not save configuration",
    )
    .with_summary(err)
    .with_action(open_settings_action());
    if explicit_save {
        req.with_delivery(DeliveryOverride::ForceInApp)
    } else {
        req.with_dedupe("system:config-save", CONFIG_SAVE_COOLDOWN)
    }
}

/// Deduped `System` / `Critical` alert when `/api/v1/events` returns `401 Unauthorized`.
///
/// Scoped by `stream_gen` so retries within a stream generation stay deduped for 30
/// minutes while reconnecting alerts immediately if rejected again.
pub fn sse_unauthorized_alert(stream_gen: u64, err: impl Into<String>) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Critical,
        "Server authentication error",
    )
    .with_summary(err)
    .with_action(open_settings_action())
    .with_dedupe(
        format!("system:sse-unauthorized:{stream_gen}"),
        SSE_UNAUTHORIZED_COOLDOWN,
    )
    .with_bypass_dnd(true)
}

/// Deduped `System` alert emitted once a newer release installer has been
/// signature-verified, digest-verified, and staged locally.
pub fn update_ready_alert(
    version: &str,
    release_notes_url: &str,
    forced: bool,
) -> NotificationRequest {
    let severity = if forced {
        NotificationSeverity::Critical
    } else {
        NotificationSeverity::Info
    };
    let summary = if forced {
        "Required update verified. Restart Avarum to install."
    } else {
        "Verified update downloaded. Restart Avarum to install."
    };
    let mode = if forced { "forced" } else { "std" };
    NotificationRequest::interactive(
        NotificationCategory::System,
        severity,
        format!("Avarum v{version} ready"),
    )
    .with_summary(summary)
    .with_action(NotificationAction::callback(
        UPDATE_ACTION_RESTART,
        "Restart to update",
        version,
        NotificationActionStyle::Primary,
    ))
    .with_action(NotificationAction::callback(
        UPDATE_ACTION_NOTES,
        "Release notes",
        release_notes_url,
        NotificationActionStyle::Secondary,
    ))
    .with_dedupe(
        format!("system:update-ready:{version}:{mode}"),
        UPDATE_READY_COOLDOWN,
    )
    .with_bypass_dnd(forced)
}

/// Deduped `System` / `Critical` alert when `/api/v1/events` reports `426 Upgrade Required`
/// or a minimum client version newer than this binary.
pub fn sse_upgrade_required_alert(stream_gen: u64, err: impl Into<String>) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Critical,
        "Avarum update required",
    )
    .with_summary(err)
    .with_action(open_settings_action())
    .with_dedupe(
        format!("system:sse-upgrade-required:{stream_gen}"),
        SSE_UNAUTHORIZED_COOLDOWN,
    )
    .with_bypass_dnd(true)
}

/// Deduped `System` / `Critical` alert when `/api/v1/events` returns `403 Forbidden`.
///
/// Scoped by `stream_gen` so retries under the same credentials stay deduped for 30
/// minutes while updating settings or clicking Reconnect alerts immediately if denied again.
pub fn sse_forbidden_alert(stream_gen: u64, err: impl Into<String>) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Critical,
        "Server denied access",
    )
    .with_summary(err)
    .with_action(open_settings_action())
    .with_dedupe(
        format!("system:sse-forbidden:{stream_gen}"),
        SSE_UNAUTHORIZED_COOLDOWN,
    )
    .with_bypass_dnd(true)
}

/// Deduped `System` / `Warning` alert emitted after sustained SSE reconnect failures.
pub fn sse_disconnect_alert(err: impl Into<String>) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "Disconnected from Avarum server",
    )
    .with_summary(err)
    .with_action(open_settings_action())
    .with_dedupe("system:sse-disconnect", SSE_DISCONNECT_COOLDOWN)
}

/// Quiet ephemeral recovery notice emitted only after a prior SSE outage alert fired.
pub fn sse_reconnected_notice() -> NotificationRequest {
    NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Info,
        "Server reconnected",
    )
    .with_tone(TonePreset::Silent)
    .with_ttl(RECONNECTED_TTL)
    .ephemeral()
}

/// Deduped `System` / `Warning` alert when GGG Trade rejects or requires `POESESSID`.
pub fn poesessid_expired_alert() -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "GGG trade session expired",
    )
    .with_summary("Update POESESSID in Settings to restore live trade searches.")
    .with_action(open_settings_action())
    .with_dedupe("system:poesessid-expired", POESESSID_COOLDOWN)
}

/// Short-TTL, silent, click-through ephemeral HUD notice when toggling `"Pause Hotkeys"`
/// from the system tray.
///
/// Uses [`DeliveryOverride::ForceHud`] because clicking the Windows tray focuses the
/// taskbar (`Shell_TrayWnd`), where `OnlyWhenPoeForeground` or DND would otherwise drop
/// this explicit confirmation.
pub fn hotkeys_pause_notice(paused: bool) -> NotificationRequest {
    let title = if paused {
        "Hotkeys paused"
    } else {
        "Hotkeys resumed"
    };
    NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Info,
        title,
    )
    .with_tone(TonePreset::Silent)
    .with_ttl(PAUSE_TOGGLE_TTL)
    .with_delivery(DeliveryOverride::ForceHud)
    .ephemeral()
}

/// Deduped `System` / `Warning` alert when persisting price-check history to disk fails.
pub fn price_history_save_error_alert(err: impl Into<String>) -> NotificationRequest {
    NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "Could not save price history",
    )
    .with_summary(err)
    .with_dedupe("system:price-history-save", HISTORY_SAVE_COOLDOWN)
}

/// `System` / `Warning` alert when GGG trade catalog loading fails with no cached fallback.
///
/// Automatic background/on-demand refreshes deduplicate per game for 10 minutes; explicit
/// manual reloads skip deduplication so user-triggered retry clicks always give feedback.
pub fn trade_catalog_error_alert(
    game: Game,
    err: impl Into<String>,
    manual: bool,
    force_in_app: bool,
) -> NotificationRequest {
    let mut req = NotificationRequest::interactive(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        format!("{} trade catalog unavailable", game.label()),
    )
    .with_summary(err)
    .with_action(open_settings_action());
    if force_in_app {
        req = req.with_delivery(DeliveryOverride::ForceInApp);
    } else if manual {
        req = req.with_bypass_dnd(true);
    }
    if !manual {
        req = req.with_dedupe(
            format!("system:trade-catalog:{}", game.as_str()),
            CATALOG_ERROR_COOLDOWN,
        );
    }
    req
}

/// Deduped `System` / `Warning` alert when clipboard writes fail.
pub fn clipboard_error_alert() -> NotificationRequest {
    NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        "Could not access clipboard",
    )
    .with_bypass_dnd(true)
    .with_dedupe("system:clipboard", CLIPBOARD_ERROR_COOLDOWN)
}

/// Direct user-triggered `System` / `Warning` alert for in-app view/action errors
/// (for example failed manual currency reload or browser launch failure).
pub fn system_warning(
    title: impl Into<String>,
    summary: Option<String>,
    force_in_app: bool,
) -> NotificationRequest {
    let mut req = NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Warning,
        title,
    )
    .with_bypass_dnd(true);
    if force_in_app {
        req = req.with_delivery(DeliveryOverride::ForceInApp);
    }
    match summary {
        Some(s) => req.with_summary(s),
        None => req,
    }
}

/// Pure SSE connection-state tracker deciding when auth, prolonged outage, and
/// recovery notifications should fire for a single SSE stream lifecycle.
#[derive(Debug, Default)]
pub struct SseAlertTracker {
    stream_gen: u64,
    consecutive_non_auth_failures: u32,
    outage_notified: bool,
    auth_notified: bool,
}

impl SseAlertTracker {
    /// Creates a new tracker scoped to SSE stream generation `stream_gen`.
    pub const fn new(stream_gen: u64) -> Self {
        Self {
            stream_gen,
            consecutive_non_auth_failures: 0,
            outage_notified: false,
            auth_notified: false,
        }
    }

    /// Processes the next [`ConnectionState`] transition and returns any alert to emit.
    pub fn on_state(&mut self, state: &ConnectionState) -> Option<NotificationRequest> {
        match state {
            ConnectionState::Reconnecting {
                auth_failure: Some(SseAuthFailure::Unauthorized),
                last_error,
                ..
            } => {
                self.consecutive_non_auth_failures = 0;
                self.auth_notified = true;
                Some(sse_unauthorized_alert(self.stream_gen, last_error.clone()))
            }
            ConnectionState::UpgradeRequired { message } => {
                self.consecutive_non_auth_failures = 0;
                self.auth_notified = true;
                Some(sse_upgrade_required_alert(self.stream_gen, message.clone()))
            }
            ConnectionState::Reconnecting {
                auth_failure: Some(SseAuthFailure::Forbidden),
                last_error,
                ..
            } => {
                self.consecutive_non_auth_failures = 0;
                self.auth_notified = true;
                Some(sse_forbidden_alert(self.stream_gen, last_error.clone()))
            }
            ConnectionState::Reconnecting {
                last_error,
                auth_failure: None,
                ..
            } => {
                self.consecutive_non_auth_failures =
                    self.consecutive_non_auth_failures.saturating_add(1);
                if self.consecutive_non_auth_failures >= SSE_OUTAGE_ATTEMPT_THRESHOLD {
                    self.outage_notified = true;
                    Some(sse_disconnect_alert(last_error.clone()))
                } else {
                    None
                }
            }
            ConnectionState::Live => {
                self.consecutive_non_auth_failures = 0;
                let had_outage = std::mem::replace(&mut self.outage_notified, false);
                let had_auth = std::mem::replace(&mut self.auth_notified, false);
                (had_outage || had_auth).then(sse_reconnected_notice)
            }
            ConnectionState::Connecting | ConnectionState::Disconnected => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{NotificationActionKind, NotificationInteraction};

    #[test]
    fn sse_tracker_ignores_clean_boot_and_transient_disconnects() {
        let mut tracker = SseAlertTracker::new(1);
        assert_eq!(tracker.on_state(&ConnectionState::Connecting), None);
        assert_eq!(tracker.on_state(&ConnectionState::Live), None);

        // Attempts 1 and 2 are transient blips -> silent.
        assert_eq!(
            tracker.on_state(&ConnectionState::Reconnecting {
                attempt: 1,
                last_error: "connection reset".to_owned(),
                auth_failure: None,
            }),
            None
        );
        assert_eq!(
            tracker.on_state(&ConnectionState::Reconnecting {
                attempt: 2,
                last_error: "timeout".to_owned(),
                auth_failure: None,
            }),
            None
        );
        // Recovery from a transient blip emits no "Server reconnected" noise.
        assert_eq!(tracker.on_state(&ConnectionState::Live), None);
    }

    #[test]
    fn sse_tracker_emits_outage_at_threshold_and_quiet_recovery_once() {
        let mut tracker = SseAlertTracker::new(1);
        for attempt in 1..SSE_OUTAGE_ATTEMPT_THRESHOLD {
            assert_eq!(
                tracker.on_state(&ConnectionState::Reconnecting {
                    attempt,
                    last_error: "timed out".to_owned(),
                    auth_failure: None,
                }),
                None
            );
        }
        let outage = tracker
            .on_state(&ConnectionState::Reconnecting {
                attempt: SSE_OUTAGE_ATTEMPT_THRESHOLD,
                last_error: "Could not reach the server: timed out".to_owned(),
                auth_failure: None,
            })
            .expect("sustained outage alert");
        assert_eq!(outage.category, NotificationCategory::System);
        assert_eq!(outage.severity, NotificationSeverity::Warning);
        assert_eq!(outage.interaction, NotificationInteraction::Interactive);
        assert!(outage.record_in_history);
        assert_eq!(outage.dedupe_key.as_deref(), Some("system:sse-disconnect"));
        assert_eq!(outage.actions.len(), 1);
        assert!(matches!(
            outage.actions[0].kind,
            NotificationActionKind::Navigate(NotificationNavTarget {
                tool: ToolId::Settings,
                ..
            })
        ));

        // Recovery after outage emits an ephemeral silent notice once.
        let recovered = tracker
            .on_state(&ConnectionState::Live)
            .expect("recovery notice");
        assert_eq!(recovered.severity, NotificationSeverity::Info);
        assert_eq!(recovered.tone, Some(TonePreset::Silent));
        assert!(!recovered.record_in_history);
        assert_eq!(recovered.title, "Server reconnected");

        // Subsequent Live transitions stay silent.
        assert_eq!(tracker.on_state(&ConnectionState::Live), None);
    }

    #[test]
    fn sse_tracker_401_resets_non_auth_counter_and_scopes_dedupe_by_generation() {
        let mut tracker = SseAlertTracker::new(7);
        for attempt in 1..=2 {
            let auth = tracker
                .on_state(&ConnectionState::Reconnecting {
                    attempt,
                    last_error: "Authentication was rejected by the Avarum server.".to_owned(),
                    auth_failure: Some(SseAuthFailure::Unauthorized),
                })
                .expect("401 critical alert");
            assert_eq!(auth.category, NotificationCategory::System);
            assert_eq!(auth.severity, NotificationSeverity::Critical);
            assert_eq!(auth.interaction, NotificationInteraction::Interactive);
            assert!(auth.bypass_dnd);
            assert!(auth.record_in_history);
            assert_eq!(
                auth.dedupe_key.as_deref(),
                Some("system:sse-unauthorized:7")
            );
            assert_eq!(auth.cooldown, Duration::from_mins(30));
            assert_eq!(auth.actions.len(), 1);
        }

        // A single transient non-auth error after 401 attempts must NOT fire outage alert
        // even though the shared `attempt` counter reached 3.
        assert_eq!(
            tracker.on_state(&ConnectionState::Reconnecting {
                attempt: 3,
                last_error: "connection reset".to_owned(),
                auth_failure: None,
            }),
            None
        );

        // Reconnecting bumps generation -> distinct dedupe key.
        let mut next_gen = SseAlertTracker::new(8);
        let auth2 = next_gen
            .on_state(&ConnectionState::Reconnecting {
                attempt: 1,
                last_error: "rejected".to_owned(),
                auth_failure: Some(SseAuthFailure::Unauthorized),
            })
            .expect("new generation 401 alert");
        assert_eq!(
            auth2.dedupe_key.as_deref(),
            Some("system:sse-unauthorized:8")
        );

        // If a stream later recovers after 401, a single quiet reconnected notice fires.
        let recovered = tracker
            .on_state(&ConnectionState::Live)
            .expect("recovery after 401");
        assert!(!recovered.record_in_history);
    }

    #[test]
    fn sse_tracker_403_emits_forbidden_alert_and_recovers_quietly() {
        let mut tracker = SseAlertTracker::new(12);
        let forbidden = tracker
            .on_state(&ConnectionState::Reconnecting {
                attempt: 1,
                last_error: "Access was denied by the Avarum server.".to_owned(),
                auth_failure: Some(SseAuthFailure::Forbidden),
            })
            .expect("403 critical alert");
        assert_eq!(forbidden.category, NotificationCategory::System);
        assert_eq!(forbidden.severity, NotificationSeverity::Critical);
        assert_eq!(forbidden.interaction, NotificationInteraction::Interactive);
        assert!(forbidden.bypass_dnd);
        assert!(forbidden.record_in_history);
        assert_eq!(forbidden.title, "Server denied access");
        assert_eq!(
            forbidden.dedupe_key.as_deref(),
            Some("system:sse-forbidden:12")
        );
        assert_eq!(forbidden.actions.len(), 1);

        let recovered = tracker
            .on_state(&ConnectionState::Live)
            .expect("recovery after 403");
        assert!(!recovered.record_in_history);
    }

    #[test]
    fn builder_helpers_set_expected_ephemeral_and_dedupe_metadata() {
        let conf = ephemeral_info("Connection settings saved.");
        assert!(!conf.record_in_history);
        assert_eq!(conf.delivery, DeliveryOverride::ForceInApp);
        assert_eq!(conf.tone, Some(TonePreset::Silent));

        let pause = hotkeys_pause_notice(true);
        assert!(!pause.record_in_history);
        assert_eq!(pause.interaction, NotificationInteraction::ClickThrough);
        assert_eq!(pause.tone, Some(TonePreset::Silent));
        assert_eq!(pause.ttl, Some(Duration::from_secs(3)));
        assert_eq!(pause.delivery, DeliveryOverride::ForceHud);
        assert_eq!(pause.title, "Hotkeys paused");

        let resumed = hotkeys_pause_notice(false);
        assert_eq!(resumed.title, "Hotkeys resumed");

        let uipi = uipi_elevation_alert("Path of Exile appears elevated.");
        assert_eq!(uipi.severity, NotificationSeverity::Critical);
        assert!(uipi.bypass_dnd);
        assert!(uipi.record_in_history);
        assert_eq!(uipi.delivery, DeliveryOverride::ForceHud);
        assert_eq!(uipi.dedupe_key.as_deref(), Some("system:uipi-elevation"));

        let sess = poesessid_expired_alert();
        assert_eq!(sess.severity, NotificationSeverity::Warning);
        assert_eq!(sess.interaction, NotificationInteraction::Interactive);
        assert_eq!(sess.actions.len(), 1);
        assert_eq!(sess.dedupe_key.as_deref(), Some("system:poesessid-expired"));

        // Different hotkey chords produce distinct dedupe keys.
        let hk_a = hotkey_error_alert("price-check", "Ctrl+D", "Title", "Summary");
        let hk_b = hotkey_error_alert("price-check", "Alt+D", "Title", "Summary");
        assert_ne!(hk_a.dedupe_key, hk_b.dedupe_key);
        assert_eq!(
            hk_a.dedupe_key.as_deref(),
            Some("system:hotkey:price-check:ctrl+d")
        );

        // Explicit config save failure skips cooldown and forces in-app visibility.
        let auto_cfg_err = config_save_error_alert("disk full", false);
        assert_eq!(
            auto_cfg_err.dedupe_key.as_deref(),
            Some("system:config-save")
        );
        assert_eq!(auto_cfg_err.delivery, DeliveryOverride::Auto);
        let explicit_cfg_err = config_save_error_alert("disk full", true);
        assert_eq!(explicit_cfg_err.dedupe_key, None);
        assert_eq!(explicit_cfg_err.delivery, DeliveryOverride::ForceInApp);

        // Manual catalog reload skips cooldown while automatic warming dedupes per game.
        let auto_cat = trade_catalog_error_alert(Game::Poe1, "offline", false, false);
        assert_eq!(
            auto_cat.dedupe_key.as_deref(),
            Some("system:trade-catalog:poe1")
        );
        let manual_cat = trade_catalog_error_alert(Game::Poe1, "offline", true, true);
        assert_eq!(manual_cat.dedupe_key, None);
        assert_eq!(manual_cat.delivery, DeliveryOverride::ForceInApp);

        // Clipboard error omits trailing punctuation and dedupes.
        let clip = clipboard_error_alert();
        assert_eq!(clip.title, "Could not access clipboard");
        assert_eq!(clip.dedupe_key.as_deref(), Some("system:clipboard"));

        // Per-field DPAPI recovery notice forces in-app delivery with a Settings jump.
        let recovered = config_credentials_recovered_alert(
            "Could not decrypt saved POESESSID for this user account.",
        );
        assert_eq!(recovered.severity, NotificationSeverity::Warning);
        assert_eq!(recovered.delivery, DeliveryOverride::ForceInApp);
        assert!(recovered.summary.as_deref().unwrap().contains("POESESSID"));
        assert_eq!(recovered.actions.len(), 1);
        assert_eq!(recovered.actions[0].label, "Settings");
    }

    #[test]
    fn user_facing_error_messages_omit_raw_http_status_codes() {
        let auth = sse_unauthorized_alert(1, "Authentication was rejected.");
        assert!(!auth.title.contains("401"));

        let forbidden = sse_forbidden_alert(1, "Access was denied by the server.");
        assert!(!forbidden.title.contains("403"));

        let forbidden_msg = crate::api::ApiClientError::Forbidden.user_message();
        assert!(!forbidden_msg.contains("HTTP"));
        assert!(!forbidden_msg.contains("403"));
        assert_eq!(
            crate::api::ApiClientError::HttpStatus {
                status: 403,
                message: "forbidden".to_owned(),
            }
            .user_message(),
            forbidden_msg
        );

        let api_msg = crate::api::ApiClientError::HttpStatus {
            status: 418,
            message: "teapot".to_owned(),
        }
        .user_message();
        assert!(!api_msg.contains("HTTP"));
        assert!(!api_msg.contains("418"));

        let trade_msg = crate::trade_client::TradeClientError::HttpStatus {
            status: 418,
            message: "teapot".to_owned(),
        }
        .user_message();
        assert!(!trade_msg.contains("HTTP"));
        assert!(!trade_msg.contains("418"));

        let pp_msg = crate::poeprices::PoePricesError::HttpStatus(418).user_message();
        assert!(!pp_msg.contains("HTTP"));
        assert!(!pp_msg.contains("418"));

        let upg_msg = crate::api::ApiClientError::UpgradeRequired {
            min_version: Some("0.5.0".to_owned()),
            message: "HTTP 426".to_owned(),
        }
        .user_message();
        assert!(!upg_msg.contains("HTTP"));
        assert!(!upg_msg.contains("426"));
        assert!(upg_msg.contains("v0.5.0"));
    }

    #[test]
    fn sse_tracker_upgrade_required_emits_critical_alert() {
        let mut tracker = SseAlertTracker::new(12);
        let alert = tracker
            .on_state(&ConnectionState::UpgradeRequired {
                message: "This version of Avarum is no longer supported by the server. Update to Avarum v0.5.0 or later to continue.".to_owned(),
            })
            .expect("upgrade required critical alert");
        assert_eq!(alert.category, NotificationCategory::System);
        assert_eq!(alert.severity, NotificationSeverity::Critical);
        assert_eq!(alert.title, "Avarum update required");
        assert!(alert.bypass_dnd);
        assert_eq!(
            alert.dedupe_key.as_deref(),
            Some("system:sse-upgrade-required:12")
        );
    }

    #[test]
    fn update_ready_alert_sets_severity_actions_and_dedupe_key() {
        let standard = update_ready_alert(
            "0.3.0",
            "https://github.com/agoratopia/avarum/releases/tag/v0.3.0",
            false,
        );
        assert_eq!(standard.category, NotificationCategory::System);
        assert_eq!(standard.severity, NotificationSeverity::Info);
        assert!(!standard.bypass_dnd);
        assert_eq!(standard.title, "Avarum v0.3.0 ready");
        assert_eq!(standard.actions.len(), 2);
        assert_eq!(standard.actions[0].id, UPDATE_ACTION_RESTART);
        assert_eq!(standard.actions[1].id, UPDATE_ACTION_NOTES);
        assert_eq!(
            standard.dedupe_key.as_deref(),
            Some("system:update-ready:0.3.0:std")
        );

        let forced = update_ready_alert(
            "0.3.0",
            "https://github.com/agoratopia/avarum/releases/tag/v0.3.0",
            true,
        );
        assert_eq!(forced.severity, NotificationSeverity::Critical);
        assert!(forced.bypass_dnd);
        assert_eq!(
            forced.dedupe_key.as_deref(),
            Some("system:update-ready:0.3.0:forced")
        );
    }
}

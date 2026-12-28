//! Full-canvas step-by-step setup wizard for first-run and manual re-configuration.

use std::path::PathBuf;

use avarum_core::Game;
use avarum_core::api::LeagueInfo;
use avarum_core::filter_profile::{FilterProfile, FilterStrictness, FilterTheme};
use dioxus::prelude::*;

use crate::client_log::{ClientLogState, detect_default_log_path};
use crate::config::{
    AppConfig, ClientLogConfig, HudDisplayPolicy, NotificationConfig, OnboardingConfig,
    OverlayPlacement, PriceCheckConfig, RemnantPricerConfig, validate_poe_session_id,
};
use crate::filter_sync::{FilterSyncStatus, resolve_filter_path, resolve_pinned_filter_league};
use crate::ui::config_controls::{ClientLogPathField, HotkeyRecorderField, HudCornerPicker};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{FieldErrorBanner, SwitchToggle, Tip};
use crate::views::about_licenses::GGG_NON_AFFILIATION_NOTICE;
use crate::views::settings::{
    hud_custom_position_tooltip, validate_hideout_hotkey, validate_price_check_hotkey,
    validate_remnant_hotkey,
};

/// Ordered setup wizard step identifiers.
///
/// New steps (such as a future Discord OAuth login step) append to
/// [`Self::ACTIVE_STEPS`] with a unique stable [`Self::key`]. Because
/// [`OnboardingConfig`] persists completed step keys individually, returning
/// users can be prompted for only the newly added step without repeating
/// earlier steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnboardingStepId {
    /// Price check overlay, hotkeys, placement, and optional `POESESSID`.
    PriceCheck,
    /// Opt-in `Client.txt` / `LatestClient.txt` log watcher and pacing flags.
    ClientLog,
    /// PoE 2 Remnant OCR overlay and hotkey.
    RemnantOcr,
    /// Floating notification HUD policy, screen corner, and sound alerts.
    Notifications,
    /// Standalone loot filter strictness, colour theme, path, and optional sync.
    LootFilter,
}

impl OnboardingStepId {
    /// Active wizard steps shown in sequence for new installs and manual re-runs.
    pub const ACTIVE_STEPS: &'static [Self] = &[
        Self::PriceCheck,
        Self::ClientLog,
        Self::RemnantOcr,
        Self::Notifications,
        Self::LootFilter,
    ];

    /// Stable persisted key stored in [`OnboardingConfig::completed_steps`].
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::PriceCheck => "price_check",
            Self::ClientLog => "client_log",
            Self::RemnantOcr => "remnant_ocr",
            Self::Notifications => "notifications",
            Self::LootFilter => "loot_filter",
        }
    }

    /// Heading shown at the top of the step card.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::PriceCheck => "Price Check Overlay",
            Self::ClientLog => "Client Log Watcher",
            Self::RemnantOcr => "Remnant OCR (PoE 2)",
            Self::Notifications => "Notifications & HUD",
            Self::LootFilter => "Loot Filter",
        }
    }

    /// Compact label used in the top step rail.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::PriceCheck => "Price Check",
            Self::ClientLog => "Client Log",
            Self::RemnantOcr => "Remnant OCR",
            Self::Notifications => "Notifications",
            Self::LootFilter => "Loot Filter",
        }
    }
}

/// Returns active onboarding steps not yet recorded in `onboarding`.
#[must_use]
pub fn pending_onboarding_steps(onboarding: &OnboardingConfig) -> Vec<OnboardingStepId> {
    OnboardingStepId::ACTIVE_STEPS
        .iter()
        .copied()
        .filter(|step| !onboarding.is_step_completed(step.key()))
        .collect()
}

/// Launch mode controlling step list and dismissal behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingMode {
    /// Automatic first-run or incremental new-step flow.
    FirstRun {
        /// Ordered uncompleted steps to walk through.
        steps: Vec<OnboardingStepId>,
    },
    /// User-triggered re-run from Settings or Quick Switcher.
    ManualRerun,
}

impl OnboardingMode {
    /// Returns the ordered list of steps rendered in this session.
    #[must_use]
    pub fn steps(&self) -> Vec<OnboardingStepId> {
        match self {
            Self::FirstRun { steps } => steps.clone(),
            Self::ManualRerun => OnboardingStepId::ACTIVE_STEPS.to_vec(),
        }
    }

    /// Returns `true` when the user manually reopened the wizard.
    #[must_use]
    pub const fn is_manual(&self) -> bool {
        matches!(self, Self::ManualRerun)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardRecordingField {
    PriceCheck,
    Hideout,
    Remnant,
}

/// Full-canvas step-by-step setup wizard rendered below the simplified `TitleBar`.
#[allow(clippy::too_many_lines)]
#[component]
pub fn OnboardingView(
    config: AppConfig,
    mode: OnboardingMode,
    #[props(default = false)] connected: bool,
    #[props(default = false)] leagues_loading: bool,
    #[props(default = Vec::new())] leagues: Vec<LeagueInfo>,
    #[props(default = ClientLogState::default())] client_log_state: ClientLogState,
    #[props(default = FilterSyncStatus::default())] poe1_filter_status: FilterSyncStatus,
    #[props(default = false)] poe1_filter_syncing: bool,
    #[props(default = FilterSyncStatus::default())] poe2_filter_status: FilterSyncStatus,
    #[props(default = false)] poe2_filter_syncing: bool,
    on_save_config: EventHandler<AppConfig>,
    on_sync_filter: EventHandler<FilterProfile>,
    on_recording_hotkey: EventHandler<bool>,
    on_finish: EventHandler<()>,
) -> Element {
    let steps = mode.steps();
    let is_manual = mode.is_manual();
    let total_steps = steps.len();
    let mut step_idx = use_signal(|| 0usize);

    let mut cfg_saved = use_signal(|| config.clone());
    let mut synced_cfg = use_signal(|| config.clone());

    let mut pc_hotkey = use_signal(|| config.price_check.hotkey.clone());
    let mut pc_hideout_hotkey = use_signal(|| config.price_check.hideout_hotkey.clone());
    let mut rem_hotkey = use_signal(|| config.remnant_pricer.hotkey.clone());
    let recording_field = use_signal(|| Option::<WizardRecordingField>::None);
    let mut pc_hotkey_err = use_signal(|| Option::<String>::None);
    let mut hideout_hotkey_err = use_signal(|| Option::<String>::None);
    let mut rem_hotkey_err = use_signal(|| Option::<String>::None);

    let mut pc_session = use_signal(|| config.price_check.poe_session_id.clone());
    let mut show_session = use_signal(|| false);
    let mut session_err = use_signal(|| Option::<String>::None);

    let mut poe1_log_draft = use_signal(|| {
        config
            .client_log
            .path_override(Game::Poe1)
            .unwrap_or_default()
            .to_owned()
    });
    let mut poe2_log_draft = use_signal(|| {
        config
            .client_log
            .path_override(Game::Poe2)
            .unwrap_or_default()
            .to_owned()
    });
    let mut poe1_log_err = use_signal(|| Option::<String>::None);
    let mut poe2_log_err = use_signal(|| Option::<String>::None);

    // Probe default Client.txt locations off the UI thread so slow/disconnected
    // Windows drives never stall initial wizard mount.
    let mut initial_detected_poe1 = use_signal(|| Option::<PathBuf>::None);
    let mut initial_detected_poe2 = use_signal(|| Option::<PathBuf>::None);
    use_future(move || async move {
        let probed = tokio::task::spawn_blocking(|| {
            (
                detect_default_log_path(Game::Poe1),
                detect_default_log_path(Game::Poe2),
            )
        })
        .await;
        if let Ok((p1, p2)) = probed {
            initial_detected_poe1.set(p1);
            initial_detected_poe2.set(p2);
        }
    });

    let mut filter_game = use_signal(|| config.last_game);

    // Keep local drafts aligned when external config changes arrive.
    if *synced_cfg.peek() != config {
        let prev = synced_cfg.peek().clone();
        if prev.price_check.hotkey != config.price_check.hotkey {
            pc_hotkey.set(config.price_check.hotkey.clone());
        }
        if prev.price_check.hideout_hotkey != config.price_check.hideout_hotkey {
            pc_hideout_hotkey.set(config.price_check.hideout_hotkey.clone());
        }
        if prev.price_check.poe_session_id != config.price_check.poe_session_id {
            pc_session.set(config.price_check.poe_session_id.clone());
        }
        if prev.remnant_pricer.hotkey != config.remnant_pricer.hotkey {
            rem_hotkey.set(config.remnant_pricer.hotkey.clone());
        }
        if prev.client_log.poe1_log_path != config.client_log.poe1_log_path {
            poe1_log_draft.set(
                config
                    .client_log
                    .path_override(Game::Poe1)
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        if prev.client_log.poe2_log_path != config.client_log.poe2_log_path {
            poe2_log_draft.set(
                config
                    .client_log
                    .path_override(Game::Poe2)
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        synced_cfg.set(config.clone());
        cfg_saved.set(config.clone());
    }

    use_drop(move || {
        on_recording_hotkey.call(false);
    });

    let commit_cfg = move |mutate: &dyn Fn(&mut AppConfig)| {
        let mut saved = cfg_saved;
        let mut synced = synced_cfg;
        let mut next = saved.peek().clone();
        mutate(&mut next);
        if next != *saved.peek() {
            saved.set(next.clone());
            synced.set(next.clone());
            on_save_config.call(next);
        }
    };

    let commit_pc = move |mutate: &dyn Fn(&mut PriceCheckConfig)| {
        commit_cfg(&|cfg| mutate(&mut cfg.price_check));
    };

    let commit_rem = move |mutate: &dyn Fn(&mut RemnantPricerConfig)| {
        commit_cfg(&|cfg| mutate(&mut cfg.remnant_pricer));
    };

    let commit_notif = move |mutate: &dyn Fn(&mut NotificationConfig)| {
        commit_cfg(&|cfg| mutate(&mut cfg.notifications));
    };

    let commit_client_log = move |mutate: &dyn Fn(&mut ClientLogConfig)| {
        commit_cfg(&|cfg| {
            mutate(&mut cfg.client_log);
            cfg.client_log = cfg.client_log.clone().normalized();
        });
    };

    let revert_hotkey = move |field: WizardRecordingField| {
        let mut hk = pc_hotkey;
        let mut hk_err = pc_hotkey_err;
        let mut ho = pc_hideout_hotkey;
        let mut ho_err = hideout_hotkey_err;
        let mut rem = rem_hotkey;
        let mut rem_err = rem_hotkey_err;
        let cur = cfg_saved.peek().clone();
        match field {
            WizardRecordingField::PriceCheck => {
                hk.set(cur.price_check.hotkey);
                hk_err.set(None);
            }
            WizardRecordingField::Hideout => {
                ho.set(cur.price_check.hideout_hotkey);
                ho_err.set(None);
            }
            WizardRecordingField::Remnant => {
                rem.set(cur.remnant_pricer.hotkey);
                rem_err.set(None);
            }
        }
    };

    let set_recording = move |next: Option<WizardRecordingField>, revert_prev: bool| {
        let mut rec = recording_field;
        let prev = *rec.peek();
        if revert_prev
            && let Some(prev_field) = prev
            && next != Some(prev_field)
        {
            revert_hotkey(prev_field);
        }
        rec.set(next);
        on_recording_hotkey.call(next.is_some());
    };

    let revalidate_other_hotkeys = move |skip: WizardRecordingField| {
        let mut hk_err = pc_hotkey_err;
        let mut ho_err = hideout_hotkey_err;
        let mut rem_err = rem_hotkey_err;
        let cur = cfg_saved.peek().clone();
        if skip != WizardRecordingField::PriceCheck
            && hk_err.peek().is_some()
            && validate_price_check_hotkey(
                &pc_hotkey.peek(),
                cur.price_check.enabled,
                &cur.price_check.hideout_hotkey,
                cur.remnant_pricer.enabled,
                &cur.remnant_pricer.hotkey,
            )
            .is_ok()
        {
            hk_err.set(None);
        }
        if skip != WizardRecordingField::Hideout
            && ho_err.peek().is_some()
            && validate_hideout_hotkey(
                &pc_hideout_hotkey.peek(),
                cur.price_check.enabled,
                &cur.price_check.hotkey,
                cur.remnant_pricer.enabled,
                &cur.remnant_pricer.hotkey,
            )
            .is_ok()
        {
            ho_err.set(None);
        }
        if skip != WizardRecordingField::Remnant
            && rem_err.peek().is_some()
            && validate_remnant_hotkey(
                &rem_hotkey.peek(),
                cur.remnant_pricer.enabled,
                cur.price_check.enabled,
                &cur.price_check.hotkey,
                &cur.price_check.hideout_hotkey,
            )
            .is_ok()
        {
            rem_err.set(None);
        }
    };

    let mut commit_pc_hotkey = move |raw: &str| -> bool {
        let cur = cfg_saved.peek().clone();
        match validate_price_check_hotkey(
            raw,
            cur.price_check.enabled,
            &cur.price_check.hideout_hotkey,
            cur.remnant_pricer.enabled,
            &cur.remnant_pricer.hotkey,
        ) {
            Ok(chord) => {
                pc_hotkey_err.set(None);
                pc_hotkey.set(chord.clone());
                commit_pc(&|pc| pc.hotkey.clone_from(&chord));
                revalidate_other_hotkeys(WizardRecordingField::PriceCheck);
                true
            }
            Err(err) => {
                pc_hotkey_err.set(Some(err));
                false
            }
        }
    };

    let mut commit_hideout_hotkey = move |raw: &str| -> bool {
        let cur = cfg_saved.peek().clone();
        match validate_hideout_hotkey(
            raw,
            cur.price_check.enabled,
            &cur.price_check.hotkey,
            cur.remnant_pricer.enabled,
            &cur.remnant_pricer.hotkey,
        ) {
            Ok(chord) => {
                hideout_hotkey_err.set(None);
                pc_hideout_hotkey.set(chord.clone());
                commit_pc(&|pc| pc.hideout_hotkey.clone_from(&chord));
                revalidate_other_hotkeys(WizardRecordingField::Hideout);
                true
            }
            Err(err) => {
                hideout_hotkey_err.set(Some(err));
                false
            }
        }
    };

    let mut commit_rem_hotkey = move |raw: &str| -> bool {
        let cur = cfg_saved.peek().clone();
        match validate_remnant_hotkey(
            raw,
            cur.remnant_pricer.enabled,
            cur.price_check.enabled,
            &cur.price_check.hotkey,
            &cur.price_check.hideout_hotkey,
        ) {
            Ok(chord) => {
                rem_hotkey_err.set(None);
                rem_hotkey.set(chord.clone());
                commit_rem(&|rem| rem.hotkey.clone_from(&chord));
                revalidate_other_hotkeys(WizardRecordingField::Remnant);
                true
            }
            Err(err) => {
                rem_hotkey_err.set(Some(err));
                false
            }
        }
    };

    let mut commit_session_draft = move || -> bool {
        let raw = pc_session.peek().clone();
        match validate_poe_session_id(&raw) {
            Ok(cleaned) => {
                session_err.set(None);
                pc_session.set(cleaned.clone());
                commit_pc(&|pc| pc.poe_session_id.clone_from(&cleaned));
                true
            }
            Err(err) => {
                session_err.set(Some(err.user_message()));
                false
            }
        }
    };

    let commit_log_override =
        move |game: Game, mut draft: Signal<String>, mut err_sig: Signal<Option<String>>| -> bool {
            let trimmed = draft.peek().trim().to_owned();
            draft.set(trimmed.clone());
            if !trimmed.is_empty()
                && let Err(err) = crate::local_path::validate_local_path_syntax(&trimmed)
            {
                err_sig.set(Some(err.to_string()));
                return false;
            }
            err_sig.set(None);
            commit_client_log(&|c| c.set_path_override(game, &trimmed));
            true
        };

    let mut validate_step = move |step: OnboardingStepId| -> bool {
        set_recording(None, true);
        let cur = cfg_saved.peek().clone();
        match step {
            OnboardingStepId::PriceCheck => {
                if !cur.price_check.enabled {
                    pc_hotkey.set(cur.price_check.hotkey);
                    pc_hideout_hotkey.set(cur.price_check.hideout_hotkey);
                    pc_session.set(cur.price_check.poe_session_id);
                    pc_hotkey_err.set(None);
                    hideout_hotkey_err.set(None);
                    session_err.set(None);
                    return true;
                }
                let pc_raw = pc_hotkey.peek().clone();
                let ho_raw = pc_hideout_hotkey.peek().clone();
                let pc_ok = commit_pc_hotkey(&pc_raw);
                let ho_ok = commit_hideout_hotkey(&ho_raw);
                let sess_ok = commit_session_draft();
                pc_ok && ho_ok && sess_ok
            }
            OnboardingStepId::ClientLog => {
                if !cur.client_log.enabled {
                    poe2_log_draft.set(
                        cur.client_log
                            .path_override(Game::Poe2)
                            .unwrap_or_default()
                            .to_owned(),
                    );
                    poe1_log_draft.set(
                        cur.client_log
                            .path_override(Game::Poe1)
                            .unwrap_or_default()
                            .to_owned(),
                    );
                    poe2_log_err.set(None);
                    poe1_log_err.set(None);
                    return true;
                }
                let p2_ok = commit_log_override(Game::Poe2, poe2_log_draft, poe2_log_err);
                let p1_ok = commit_log_override(Game::Poe1, poe1_log_draft, poe1_log_err);
                p2_ok && p1_ok
            }
            OnboardingStepId::RemnantOcr => {
                if !cur.remnant_pricer.enabled {
                    rem_hotkey.set(cur.remnant_pricer.hotkey);
                    rem_hotkey_err.set(None);
                    return true;
                }
                let rem_raw = rem_hotkey.peek().clone();
                commit_rem_hotkey(&rem_raw)
            }
            OnboardingStepId::Notifications | OnboardingStepId::LootFilter => true,
        }
    };

    if total_steps == 0 {
        return rsx! {};
    }

    let current_idx = step_idx().min(total_steps - 1);
    let current_step = steps[current_idx];
    let is_last = current_idx + 1 >= total_steps;
    let cfg_cur = cfg_saved();
    let ob_cur = cfg_cur.onboarding_state();

    let recording_pc = recording_field() == Some(WizardRecordingField::PriceCheck);
    let recording_hideout = recording_field() == Some(WizardRecordingField::Hideout);
    let recording_rem = recording_field() == Some(WizardRecordingField::Remnant);
    let any_recording = recording_field().is_some();

    let steps_for_rail = steps.clone();
    let steps_for_skip = steps.clone();
    let steps_for_finish = steps.clone();

    rsx! {
        main {
            id: "main-workspace",
            tabindex: "-1",
            aria_label: "Setup wizard",
            class: "onboarding-shell flex min-h-0 flex-1 flex-col overflow-y-auto bg-canvas focus:outline-none",

            div { class: "mx-auto flex w-full max-w-[680px] flex-1 flex-col justify-center px-6 py-8",
                // Top step rail
                if total_steps > 1 {
                    nav {
                        class: "onboarding-stepper mb-5",
                        aria_label: "Setup steps",
                        for (idx, step) in steps_for_rail.into_iter().enumerate() {
                            {
                                let active = idx == current_idx;
                                let done = !active && ob_cur.is_step_completed(step.key());
                                let step_num = idx + 1;
                                rsx! {
                                    button {
                                        key: "{step.key()}",
                                        id: "onboarding-step-{step.key()}",
                                        r#type: "button",
                                        class: if active {
                                            "onboarding-step-btn onboarding-step-active"
                                        } else if done {
                                            "onboarding-step-btn onboarding-step-done"
                                        } else {
                                            "onboarding-step-btn"
                                        },
                                        aria_current: if active { Some("step") } else { None },
                                        onclick: move |_| {
                                            if idx != current_idx && validate_step(current_step) {
                                                step_idx.set(idx);
                                                let _ = document::eval(
                                                    "const el = document.getElementById('main-workspace'); if (el) el.scrollTop = 0;",
                                                );
                                            }
                                        },
                                        span { class: "onboarding-step-index nums",
                                            if done {
                                                Glyph {
                                                    kind: GlyphKind::Check,
                                                    size: 11,
                                                    class: "text-profit".to_owned(),
                                                }
                                            } else {
                                                "{step_num}"
                                            }
                                        }
                                        span { class: "truncate", "{step.short_label()}" }
                                    }
                                }
                            }
                        }
                    }
                }

                // Active step surface
                section {
                    key: "{current_step.key()}",
                    class: "panel-card onboarding-card tab-swap-settle overflow-hidden",

                    match current_step {
                        OnboardingStepId::PriceCheck => {
                            let pc_cur = cfg_cur.price_check.clone();
                            let enabled = pc_cur.enabled;
                            rsx! {
                                div { class: "flex items-center justify-between gap-3 border-b border-line px-5 py-4",
                                    h1 { class: "title-page",
                                        "{current_step.title()}"
                                    }
                                    SwitchToggle {
                                        id: Some("onboarding-pc-enabled".to_owned()),
                                        label: String::new(),
                                        aria_label: Some("Enable Price Check Overlay".to_owned()),
                                        checked: enabled,
                                        onchange: move |v| {
                                            if v {
                                                let cur = cfg_saved.peek().clone();
                                                if let Err(err) = validate_price_check_hotkey(
                                                    &cur.price_check.hotkey,
                                                    true,
                                                    &cur.price_check.hideout_hotkey,
                                                    cur.remnant_pricer.enabled,
                                                    &cur.remnant_pricer.hotkey,
                                                ) {
                                                    pc_hotkey_err.set(Some(err));
                                                    return;
                                                }
                                            } else {
                                                set_recording(None, true);
                                                pc_hotkey_err.set(None);
                                                hideout_hotkey_err.set(None);
                                                session_err.set(None);
                                            }
                                            commit_pc(&|pc| pc.enabled = v);
                                            revalidate_other_hotkeys(WizardRecordingField::Hideout);
                                            revalidate_other_hotkeys(WizardRecordingField::PriceCheck);
                                        },
                                    }
                                }

                                div {
                                    class: if enabled {
                                        "divide-y divide-hairline-row"
                                    } else {
                                        "onboarding-controls-disabled divide-y divide-hairline-row"
                                    },

                                    HotkeyRecorderField {
                                        id: "onboarding-pc-hotkey".to_owned(),
                                        label: "Price Check Hotkey".to_owned(),
                                        value: pc_hotkey(),
                                        saved_value: pc_cur.hotkey.clone(),
                                        placeholder: "Ctrl+D".to_owned(),
                                        recording: recording_pc,
                                        any_recording,
                                        error: pc_hotkey_err(),
                                        on_input: move |val| {
                                            pc_hotkey.set(val);
                                            pc_hotkey_err.set(None);
                                        },
                                        on_commit: move |raw: String| {
                                            let _ = commit_pc_hotkey(&raw);
                                        },
                                        on_revert: move |()| revert_hotkey(WizardRecordingField::PriceCheck),
                                        on_toggle_record: move |start: bool| {
                                            let next = start.then_some(WizardRecordingField::PriceCheck);
                                            set_recording(next, true);
                                            pc_hotkey_err.set(None);
                                        },
                                        on_cancel_record: move |()| {
                                            if *recording_field.peek()
                                                == Some(WizardRecordingField::PriceCheck)
                                            {
                                                set_recording(None, true);
                                            }
                                        },
                                        on_record_error: move |err| pc_hotkey_err.set(Some(err)),
                                    }

                                    HotkeyRecorderField {
                                        id: "onboarding-hideout-hotkey".to_owned(),
                                        label: "Hideout Hotkey".to_owned(),
                                        title: Some("Send /hideout in Path of Exile (leave blank to disable)".to_owned()),
                                        value: pc_hideout_hotkey(),
                                        saved_value: pc_cur.hideout_hotkey.clone(),
                                        placeholder: "Off".to_owned(),
                                        recording: recording_hideout,
                                        any_recording,
                                        allow_clear: true,
                                        clear_title: Some("Disable hideout hotkey".to_owned()),
                                        record_title: Some("Record hideout hotkey chord (Esc to cancel)".to_owned()),
                                        error: hideout_hotkey_err(),
                                        on_input: move |val| {
                                            pc_hideout_hotkey.set(val);
                                            hideout_hotkey_err.set(None);
                                        },
                                        on_commit: move |raw: String| {
                                            let _ = commit_hideout_hotkey(&raw);
                                        },
                                        on_revert: move |()| revert_hotkey(WizardRecordingField::Hideout),
                                        on_toggle_record: move |start: bool| {
                                            let next = start.then_some(WizardRecordingField::Hideout);
                                            set_recording(next, true);
                                            hideout_hotkey_err.set(None);
                                        },
                                        on_cancel_record: move |()| {
                                            if *recording_field.peek()
                                                == Some(WizardRecordingField::Hideout)
                                            {
                                                set_recording(None, true);
                                            }
                                        },
                                        on_record_error: move |err| hideout_hotkey_err.set(Some(err)),
                                        on_clear: Some(EventHandler::new(move |()| {
                                            let _ = commit_hideout_hotkey("");
                                        })),
                                    }

                                    div { class: "settings-row",
                                        span { class: "font-nums text-[13px] text-value",
                                            "Placement"
                                        }
                                        div { class: "seg", role: "group", aria_label: "Overlay placement",
                                            button {
                                                r#type: "button",
                                                class: "seg-btn",
                                                disabled: !enabled,
                                                aria_pressed: (pc_cur.placement == OverlayPlacement::SidePanel).to_string(),
                                                onclick: move |_| commit_pc(&|pc| pc.placement = OverlayPlacement::SidePanel),
                                                "Center Panel"
                                            }
                                            button {
                                                r#type: "button",
                                                class: "seg-btn",
                                                disabled: !enabled,
                                                aria_pressed: (pc_cur.placement == OverlayPlacement::NearCursor).to_string(),
                                                onclick: move |_| commit_pc(&|pc| pc.placement = OverlayPlacement::NearCursor),
                                                "Near Cursor"
                                            }
                                        }
                                    }

                                    div { class: "space-y-1.5 px-4 py-3.5",
                                        div { class: "flex items-center justify-between gap-2",
                                            div { class: "inline-flex items-center gap-1.5",
                                                label {
                                                    r#for: "onboarding-poesessid",
                                                    class: "label-sc cursor-pointer",
                                                    "POESESSID"
                                                }
                                                Tip {
                                                    label: "About POESESSID".to_owned(),
                                                    icon: Some(GlyphKind::Info),
                                                    detail: "Optional browser cookie sent directly to pathofexile.com to raise trade rate limits. Encrypted via Windows DPAPI and never sent to Avarum servers.".to_owned(),
                                                }
                                            }
                                            span { class: "text-xs text-faint", "Optional" }
                                        }
                                        div { class: "flex gap-2",
                                            input {
                                                id: "onboarding-poesessid",
                                                r#type: if show_session() { "text" } else { "password" },
                                                autocomplete: "off",
                                                spellcheck: "false",
                                                disabled: !enabled,
                                                class: if session_err().is_some() {
                                                    "field field-error flex-1 font-mono text-sm"
                                                } else {
                                                    "field flex-1 font-mono text-sm"
                                                },
                                                aria_invalid: session_err().is_some().to_string(),
                                                aria_describedby: if session_err().is_some() { Some("onboarding-poesessid-err") } else { None },
                                                placeholder: "Optional trade session cookie",
                                                value: "{pc_session}",
                                                oninput: move |ev| {
                                                    pc_session.set(ev.value());
                                                    session_err.set(None);
                                                },
                                                onblur: move |_| {
                                                    let _ = commit_session_draft();
                                                },
                                                onkeydown: move |ev| {
                                                    if ev.key() == Key::Enter {
                                                        ev.prevent_default();
                                                        let _ = commit_session_draft();
                                                    }
                                                },
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost shrink-0",
                                                disabled: !enabled,
                                                aria_label: if show_session() { "Hide POESESSID" } else { "Show POESESSID" },
                                                aria_pressed: show_session().to_string(),
                                                onclick: move |_| show_session.toggle(),
                                                if show_session() { "Hide" } else { "Show" }
                                            }
                                        }
                                        FieldErrorBanner {
                                            id: Some("onboarding-poesessid-err".to_owned()),
                                            error: session_err(),
                                        }
                                    }
                                }
                            }
                        }

                        OnboardingStepId::ClientLog => {
                            let log_cur = cfg_cur.client_log.clone();
                            let enabled = log_cur.enabled;
                            let poe2_st = client_log_state.for_game(Game::Poe2).clone();
                            let poe1_st = client_log_state.for_game(Game::Poe1).clone();
                            let poe2_detected = poe2_st
                                .resolved_path
                                .clone()
                                .or_else(|| initial_detected_poe2.read().clone());
                            let poe1_detected = poe1_st
                                .resolved_path
                                .clone()
                                .or_else(|| initial_detected_poe1.read().clone());
                            rsx! {
                                div { class: "flex items-center justify-between gap-3 border-b border-line px-5 py-4",
                                    div { class: "flex items-center gap-2",
                                        h1 { class: "title-page",
                                            "{current_step.title()}"
                                        }
                                        Tip {
                                            label: "About Client Log Watcher".to_owned(),
                                            icon: Some(GlyphKind::Info),
                                            detail: "Opt-in read-only watcher for PoE 1 Client.txt and PoE 2 LatestClient.txt. Powers map session tracking, filter area nudges, AFK/in-map batching, and optional trade whisper capture.".to_owned(),
                                        }
                                    }
                                    SwitchToggle {
                                        id: Some("onboarding-client-log-enabled".to_owned()),
                                        label: String::new(),
                                        aria_label: Some("Enable Client Log Watcher".to_owned()),
                                        checked: enabled,
                                        onchange: move |v| commit_client_log(&|c| c.enabled = v),
                                    }
                                }

                                div {
                                    class: if enabled {
                                        ""
                                    } else {
                                        "onboarding-controls-disabled"
                                    },

                                    div { class: "space-y-3 border-b border-line px-4 py-3.5",
                                        ClientLogPathField {
                                            id: "onboarding-client-log-poe2".to_owned(),
                                            label: "PoE 2 Log".to_owned(),
                                            label_title: "Optional path override for PoE 2 LatestClient.txt (leave blank to auto-detect)".to_owned(),
                                            default_placeholder: "Auto-detect LatestClient.txt".to_owned(),
                                            not_found_title: "No standard PoE 2 LatestClient.txt found; enter path manually".to_owned(),
                                            disabled: !enabled,
                                            draft: poe2_log_draft(),
                                            detected_path: poe2_detected,
                                            watcher_error: if enabled { poe2_st.error.clone() } else { None },
                                            validation_error: poe2_log_err(),
                                            show_status: true,
                                            detected_status_label: if enabled && poe2_st.resolved_path.is_some() {
                                                "Watching".to_owned()
                                            } else {
                                                "Detected".to_owned()
                                            },
                                            on_input: move |val| {
                                                poe2_log_err.set(None);
                                                poe2_log_draft.set(val);
                                            },
                                            on_commit: move |()| {
                                                let _ = commit_log_override(Game::Poe2, poe2_log_draft, poe2_log_err);
                                            },
                                            on_reset_auto: move |()| {
                                                poe2_log_err.set(None);
                                                poe2_log_draft.set(String::new());
                                                commit_client_log(&|c| c.set_path_override(Game::Poe2, ""));
                                            },
                                        }

                                        ClientLogPathField {
                                            id: "onboarding-client-log-poe1".to_owned(),
                                            label: "PoE 1 Log".to_owned(),
                                            label_title: "Optional path override for PoE 1 Client.txt (leave blank to auto-detect)".to_owned(),
                                            default_placeholder: "Auto-detect Client.txt".to_owned(),
                                            not_found_title: "No standard PoE 1 Client.txt found; enter path manually".to_owned(),
                                            disabled: !enabled,
                                            draft: poe1_log_draft(),
                                            detected_path: poe1_detected,
                                            watcher_error: if enabled { poe1_st.error.clone() } else { None },
                                            validation_error: poe1_log_err(),
                                            show_status: true,
                                            detected_status_label: if enabled && poe1_st.resolved_path.is_some() {
                                                "Watching".to_owned()
                                            } else {
                                                "Detected".to_owned()
                                            },
                                            on_input: move |val| {
                                                poe1_log_err.set(None);
                                                poe1_log_draft.set(val);
                                            },
                                            on_commit: move |()| {
                                                let _ = commit_log_override(Game::Poe1, poe1_log_draft, poe1_log_err);
                                            },
                                            on_reset_auto: move |()| {
                                                poe1_log_err.set(None);
                                                poe1_log_draft.set(String::new());
                                                commit_client_log(&|c| c.set_path_override(Game::Poe1, ""));
                                            },
                                        }
                                    }

                                    div { class: "settings-row",
                                        label {
                                            r#for: "onboarding-client-whispers",
                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                            "Capture Trade Whispers"
                                        }
                                        SwitchToggle {
                                            id: Some("onboarding-client-whispers".to_owned()),
                                            label: String::new(),
                                            aria_label: Some("Capture Trade Whispers".to_owned()),
                                            checked: log_cur.capture_trade_whispers,
                                            disabled: !enabled,
                                            onchange: move |v| commit_client_log(&|c| c.capture_trade_whispers = v),
                                        }
                                    }

                                    div { class: "settings-row",
                                        label {
                                            r#for: "onboarding-client-batch-map",
                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                            "Batch Alerts In Map"
                                        }
                                        SwitchToggle {
                                            id: Some("onboarding-client-batch-map".to_owned()),
                                            label: String::new(),
                                            aria_label: Some("Batch Alerts In Map".to_owned()),
                                            checked: log_cur.batch_in_map,
                                            disabled: !enabled,
                                            onchange: move |v| commit_client_log(&|c| c.batch_in_map = v),
                                        }
                                    }

                                    div { class: "settings-row border-b-0",
                                        label {
                                            r#for: "onboarding-client-afk",
                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                            "Suppress When AFK"
                                        }
                                        SwitchToggle {
                                            id: Some("onboarding-client-afk".to_owned()),
                                            label: String::new(),
                                            aria_label: Some("Suppress When AFK".to_owned()),
                                            checked: log_cur.suppress_when_afk,
                                            disabled: !enabled,
                                            onchange: move |v| commit_client_log(&|c| c.suppress_when_afk = v),
                                        }
                                    }
                                }
                            }
                        }

                        OnboardingStepId::RemnantOcr => {
                            let rem_cur = cfg_cur.remnant_pricer.clone();
                            let enabled = rem_cur.enabled;
                            rsx! {
                                div { class: "flex items-center justify-between gap-3 border-b border-line px-5 py-4",
                                    div { class: "flex items-center gap-2",
                                        h1 { class: "title-page",
                                            "{current_step.title()}"
                                        }
                                        Tip {
                                            label: "About Remnant OCR".to_owned(),
                                            icon: Some(GlyphKind::Info),
                                            detail: "Captures and ranks open PoE 2 Remnant reward panels via local Windows OCR (Borderless Windowed).".to_owned(),
                                        }
                                    }
                                    SwitchToggle {
                                        id: Some("onboarding-remnant-enabled".to_owned()),
                                        label: String::new(),
                                        aria_label: Some("Enable Remnant OCR overlay".to_owned()),
                                        checked: enabled,
                                        onchange: move |v| {
                                            if v {
                                                let cur = cfg_saved.peek().clone();
                                                if let Err(err) = validate_remnant_hotkey(
                                                    &cur.remnant_pricer.hotkey,
                                                    true,
                                                    cur.price_check.enabled,
                                                    &cur.price_check.hotkey,
                                                    &cur.price_check.hideout_hotkey,
                                                ) {
                                                    rem_hotkey_err.set(Some(err));
                                                    return;
                                                }
                                            } else {
                                                set_recording(None, true);
                                                rem_hotkey_err.set(None);
                                            }
                                            commit_rem(&|rem| rem.enabled = v);
                                            revalidate_other_hotkeys(WizardRecordingField::PriceCheck);
                                            revalidate_other_hotkeys(WizardRecordingField::Remnant);
                                        },
                                    }
                                }

                                div {
                                    class: if enabled {
                                        ""
                                    } else {
                                        "onboarding-controls-disabled"
                                    },
                                    HotkeyRecorderField {
                                        id: "onboarding-remnant-hotkey".to_owned(),
                                        label: "Remnant Hotkey".to_owned(),
                                        title: Some("Capture and rank open PoE 2 Remnant rewards via Windows OCR".to_owned()),
                                        value: rem_hotkey(),
                                        saved_value: rem_cur.hotkey.clone(),
                                        placeholder: "Alt+R".to_owned(),
                                        recording: recording_rem,
                                        any_recording,
                                        record_title: Some("Record Remnant hotkey chord (Esc to cancel)".to_owned()),
                                        error: rem_hotkey_err(),
                                        on_input: move |val| {
                                            rem_hotkey.set(val);
                                            rem_hotkey_err.set(None);
                                        },
                                        on_commit: move |raw: String| {
                                            let _ = commit_rem_hotkey(&raw);
                                        },
                                        on_revert: move |()| revert_hotkey(WizardRecordingField::Remnant),
                                        on_toggle_record: move |start: bool| {
                                            let next = start.then_some(WizardRecordingField::Remnant);
                                            set_recording(next, true);
                                            rem_hotkey_err.set(None);
                                        },
                                        on_cancel_record: move |()| {
                                            if *recording_field.peek()
                                                == Some(WizardRecordingField::Remnant)
                                            {
                                                set_recording(None, true);
                                            }
                                        },
                                        on_record_error: move |err| rem_hotkey_err.set(Some(err)),
                                    }
                                }
                            }
                        }

                        OnboardingStepId::Notifications => {
                            let notif_cur = cfg_cur.notifications.clone();
                            let enabled = notif_cur.enabled;
                            let hud_disabled = !enabled || notif_cur.hud_policy == HudDisplayPolicy::Never;
                            rsx! {
                                div { class: "flex items-center justify-between gap-3 border-b border-line px-5 py-4",
                                    h1 { class: "title-page",
                                        "{current_step.title()}"
                                    }
                                    SwitchToggle {
                                        id: Some("onboarding-notif-enabled".to_owned()),
                                        label: String::new(),
                                        aria_label: Some("Enable Notifications".to_owned()),
                                        checked: enabled,
                                        onchange: move |v| commit_notif(&|n| n.enabled = v),
                                    }
                                }

                                div {
                                    class: if enabled {
                                        ""
                                    } else {
                                        "onboarding-controls-disabled"
                                    },

                                    div { class: "settings-row",
                                        span { class: "font-nums text-[13px] text-value",
                                            "Floating HUD"
                                        }
                                        div { class: "seg seg-wrap", role: "group", aria_label: "Floating HUD policy",
                                            for policy in [
                                                HudDisplayPolicy::AlwaysWhenAppUnfocused,
                                                HudDisplayPolicy::OnlyWhenPoeForeground,
                                                HudDisplayPolicy::Never,
                                            ] {
                                                {
                                                    let active = notif_cur.hud_policy == policy;
                                                    rsx! {
                                                        button {
                                                            key: "{policy.label()}",
                                                            r#type: "button",
                                                            class: "seg-btn",
                                                            disabled: !enabled,
                                                            aria_pressed: active.to_string(),
                                                            onclick: move |_| commit_notif(&|n| n.hud_policy = policy),
                                                            "{policy.label()}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "settings-row",
                                        label {
                                            r#for: "onboarding-notif-sound",
                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                            "Sound Alerts"
                                        }
                                        SwitchToggle {
                                            id: Some("onboarding-notif-sound".to_owned()),
                                            label: String::new(),
                                            aria_label: Some("Enable Sound Alerts".to_owned()),
                                            checked: notif_cur.sound_enabled,
                                            disabled: !enabled,
                                            onchange: move |v| commit_notif(&|n| n.sound_enabled = v),
                                        }
                                    }

                                    div { class: "px-4 py-3.5",
                                        div {
                                            class: if enabled && notif_cur.hud_policy == HudDisplayPolicy::Never {
                                                "onboarding-controls-disabled well space-y-2.5 p-3.5"
                                            } else {
                                                "well space-y-2.5 p-3.5"
                                            },
                                            div { class: "flex items-center justify-between gap-2",
                                                span { class: "label-sc", "HUD Anchor" }
                                                if let Some(ref custom) = notif_cur.hud_custom_position {
                                                    span {
                                                        class: "nums text-xs text-value",
                                                        title: "{hud_custom_position_tooltip(custom)}",
                                                        "Custom · {custom.x_pct()}%, {custom.y_pct()}%"
                                                    }
                                                } else {
                                                    span { class: "font-nums text-xs text-value",
                                                        "{notif_cur.hud_corner.label()}"
                                                    }
                                                }
                                            }
                                            HudCornerPicker {
                                                selected: notif_cur.hud_corner,
                                                custom_position: notif_cur.hud_custom_position.clone(),
                                                disabled: hud_disabled,
                                                on_select: move |corner| commit_notif(&|n| {
                                                    n.hud_corner = corner;
                                                    n.hud_custom_position = None;
                                                }),
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        OnboardingStepId::LootFilter => {
                            let active_game = filter_game();
                            let profile = cfg_cur.filter_profile(active_game);
                            let target_path = resolve_filter_path(&profile);
                            let (syncing, status) = match active_game {
                                Game::Poe1 => (poe1_filter_syncing, poe1_filter_status.clone()),
                                Game::Poe2 => (poe2_filter_syncing, poe2_filter_status.clone()),
                            };
                            let resolved_league = resolve_pinned_filter_league(&leagues, &profile);
                            let can_sync = connected && resolved_league.is_some() && !syncing;
                            let profile_for_strict = profile.clone();
                            let profile_for_theme = profile.clone();
                            let profile_for_sync = profile.clone();
                            rsx! {
                                div { class: "flex flex-wrap items-center justify-between gap-3 border-b border-line px-5 py-4",
                                    h1 { class: "title-page",
                                        "{current_step.title()}"
                                    }
                                    div { class: "seg seg-sm", role: "group", aria_label: "Filter game",
                                        for g in Game::ALL {
                                            {
                                                let selected = active_game == g;
                                                rsx! {
                                                    button {
                                                        key: "{g.as_str()}",
                                                        r#type: "button",
                                                        class: "seg-btn",
                                                        aria_pressed: selected.to_string(),
                                                        onclick: move |_| filter_game.set(g),
                                                        "{g.label()}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                div { class: "space-y-4 p-4",
                                    div { class: "space-y-1.5",
                                        span { class: "label-sc block", "Strictness" }
                                        div { class: "seg w-full", role: "group", aria_label: "Strictness preset",
                                            for preset in FilterStrictness::ALL {
                                                {
                                                    let active = profile_for_strict.strictness == preset;
                                                    let p_clone = profile_for_strict.clone();
                                                    rsx! {
                                                        button {
                                                            key: "{preset.label()}",
                                                            r#type: "button",
                                                            class: "seg-btn flex-1",
                                                            aria_pressed: active.to_string(),
                                                            onclick: move |_| {
                                                                let mut next = p_clone.clone();
                                                                next.apply_preset(preset);
                                                                commit_cfg(&|cfg| cfg.set_filter_profile(next.clone()));
                                                            },
                                                            "{preset.label()}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "space-y-1.5",
                                        span { class: "label-sc block", "Colour Theme" }
                                        div { class: "flex flex-wrap gap-1.5", role: "group", aria_label: "Colour theme",
                                            for theme in FilterTheme::ALL {
                                                {
                                                    let active = profile_for_theme.theme == theme;
                                                    let p_clone = profile_for_theme.clone();
                                                    rsx! {
                                                        button {
                                                            key: "{theme.label()}",
                                                            r#type: "button",
                                                            class: "pill-toggle whitespace-nowrap",
                                                            aria_pressed: active.to_string(),
                                                            onclick: move |_| {
                                                                let mut next = p_clone.clone();
                                                                next.theme = theme;
                                                                commit_cfg(&|cfg| cfg.set_filter_profile(next.clone()));
                                                            },
                                                            "{theme.label()}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "well space-y-2.5 p-3.5",
                                        div { class: "flex items-center justify-between gap-2",
                                            span { class: "label-sc", "Target File" }
                                            if syncing {
                                                span { class: "nums text-xs text-muted", "Syncing..." }
                                            } else if let Some(rule_count) = status.last_rule_count {
                                                span { class: "nums text-xs text-profit",
                                                    "Written ({rule_count} rules)"
                                                }
                                            } else if !connected {
                                                span { class: "text-xs text-muted", "Offline" }
                                            } else if leagues_loading {
                                                span { class: "text-xs text-muted", "Loading leagues..." }
                                            } else if resolved_league.is_none() {
                                                span { class: "text-xs text-muted", "No league" }
                                            }
                                        }
                                        div { class: "flex flex-wrap items-center justify-between gap-2",
                                            span {
                                                class: "raw-chip min-w-0 max-w-full truncate",
                                                title: "{target_path.display()}",
                                                "{target_path.display()}"
                                            }
                                            button {
                                                id: "onboarding-sync-filter",
                                                r#type: "button",
                                                class: "btn-steel btn-sm shrink-0",
                                                disabled: !can_sync,
                                                onclick: move |_| {
                                                    on_sync_filter.call(profile_for_sync.clone());
                                                },
                                                if syncing { "Syncing..." } else { "Sync & Write Filter" }
                                            }
                                        }
                                        FieldErrorBanner {
                                            id: Some("onboarding-filter-sync-err".to_owned()),
                                            error: status.last_error,
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Wizard footer actions
                    div { class: "flex items-center justify-between gap-3 border-t border-line bg-elevated px-5 py-3.5",
                        button {
                            id: "onboarding-skip-btn",
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                set_recording(None, true);
                                if !is_manual {
                                    let keys: Vec<&'static str> =
                                        steps_for_skip.iter().map(|s| s.key()).collect();
                                    commit_cfg(&|cfg| {
                                        cfg.onboarding_mut().mark_all_completed(keys.iter().copied());
                                    });
                                }
                                on_finish.call(());
                            },
                            if is_manual { "Close" } else { "Skip setup" }
                        }

                        div { class: "flex items-center gap-2",
                            if current_idx > 0 {
                                button {
                                    id: "onboarding-back-btn",
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        set_recording(None, true);
                                        step_idx.set(current_idx.saturating_sub(1));
                                        let _ = document::eval(
                                            "const el = document.getElementById('main-workspace'); if (el) el.scrollTop = 0;",
                                        );
                                    },
                                    "Back"
                                }
                            }
                            button {
                                id: "onboarding-next-btn",
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                onclick: move |_| {
                                    if !validate_step(current_step) {
                                        return;
                                    }
                                    if is_last {
                                        let keys: Vec<&'static str> =
                                            steps_for_finish.iter().map(|s| s.key()).collect();
                                        commit_cfg(&|cfg| {
                                            cfg.onboarding_mut()
                                                .mark_all_completed(keys.iter().copied());
                                        });
                                        on_finish.call(());
                                    } else {
                                        commit_cfg(&|cfg| {
                                            cfg.onboarding_mut().mark_completed(current_step.key());
                                        });
                                        step_idx.set(current_idx + 1);
                                        let _ = document::eval(
                                            "const el = document.getElementById('main-workspace'); if (el) el.scrollTop = 0;",
                                        );
                                    }
                                },
                                if is_last { "Finish" } else { "Next" }
                            }
                        }
                    }
                }
            }

            footer { class: "font-body flex shrink-0 flex-wrap items-center justify-between gap-2 border-t border-line bg-canvas px-6 py-2 text-xs text-muted",
                span { "{GGG_NON_AFFILIATION_NOTICE}" }
                span { class: "text-xs text-faint",
                    "Alegreya by Huerta Tipográfica · IBM Plex"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::INITIAL_V1_ONBOARDING_STEP_IDS;

    #[test]
    fn active_steps_match_initial_v1_config_keys() {
        let active_keys: Vec<&str> = OnboardingStepId::ACTIVE_STEPS
            .iter()
            .map(|s| s.key())
            .collect();
        assert_eq!(active_keys.as_slice(), INITIAL_V1_ONBOARDING_STEP_IDS);
    }

    #[test]
    fn pending_steps_returns_all_for_fresh_install_and_empty_for_legacy_completed() {
        let fresh = OnboardingConfig::new_incomplete();
        assert_eq!(
            pending_onboarding_steps(&fresh),
            OnboardingStepId::ACTIVE_STEPS.to_vec()
        );

        let legacy = OnboardingConfig::legacy_v1_completed();
        assert_eq!(pending_onboarding_steps(&legacy), Vec::new());
    }

    #[test]
    fn pending_steps_resumes_only_uncompleted_steps_in_order() {
        let mut partial = OnboardingConfig::new_incomplete();
        partial.mark_completed(OnboardingStepId::PriceCheck.key());
        partial.mark_completed(OnboardingStepId::RemnantOcr.key());

        assert_eq!(
            pending_onboarding_steps(&partial),
            vec![
                OnboardingStepId::ClientLog,
                OnboardingStepId::Notifications,
                OnboardingStepId::LootFilter,
            ]
        );
    }

    #[test]
    fn manual_rerun_always_exposes_all_active_steps() {
        let mode = OnboardingMode::ManualRerun;
        assert!(mode.is_manual());
        assert_eq!(mode.steps(), OnboardingStepId::ACTIVE_STEPS.to_vec());
    }
}

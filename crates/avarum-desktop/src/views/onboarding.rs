//! Full-canvas first-run onboarding and manual setup view.
//!
//! Renders a single centered panel with one toggle row per active desktop
//! feature (flat geometric wireframe visual, title, concise one-line
//! explanation, and on/off switch). Fine-grained configuration stays in
//! `Settings`, while per-step completion IDs in [`OnboardingConfig`] keep
//! existing installs ready for future onboarding steps (such as Discord auth).

use dioxus::prelude::*;

use crate::config::{AppConfig, OnboardingConfig};
use crate::ui::primitives::FieldErrorBanner;
use crate::views::about_licenses::GGG_NON_AFFILIATION_NOTICE;
use crate::views::settings::{validate_price_check_hotkey, validate_remnant_hotkey};

/// Fallback hotkey label displayed when the configured price-check hotkey is blank.
const DEFAULT_PRICE_CHECK_HOTKEY_LABEL: &str = "Ctrl+D";

/// Fallback hotkey label displayed when the configured Remnant OCR hotkey is blank.
const DEFAULT_REMNANT_HOTKEY_LABEL: &str = "Alt+R";

/// Ordered desktop onboarding steps tracked independently in [`OnboardingConfig`].
///
/// New steps (such as a future Discord OAuth login step) can be appended here
/// with a stable key; existing users who completed earlier steps will only see
/// the newly added step(s) on their next launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnboardingStepId {
    /// Price Check overlay toggle.
    PriceCheck,
    /// Opt-in local `Client.txt` / `LatestClient.txt` log watcher toggle.
    ClientLog,
    /// PoE 2 Remnant OCR pricer overlay toggle.
    RemnantOcr,
    /// Notifications and floating HUD toggle.
    Notifications,
    /// Background economy-priced loot filter auto-sync toggle.
    LootFilter,
}

impl OnboardingStepId {
    /// Active onboarding steps in display order.
    pub const ACTIVE_STEPS: &'static [Self] = &[
        Self::PriceCheck,
        Self::ClientLog,
        Self::RemnantOcr,
        Self::Notifications,
        Self::LootFilter,
    ];

    /// Stable persistence key stored in `OnboardingConfig.completed_steps`.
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

    /// Feature title rendered in each onboarding row.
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

    /// Concise one-line explanation for each onboarding feature row.
    #[must_use]
    pub fn description(self, config: &AppConfig) -> String {
        match self {
            Self::PriceCheck => {
                let hotkey = config.price_check.hotkey.trim();
                let chord = if hotkey.is_empty() {
                    DEFAULT_PRICE_CHECK_HOTKEY_LABEL
                } else {
                    hotkey
                };
                format!(
                    "Press {chord} over any item to check live market prices and median listings."
                )
            }
            Self::ClientLog => {
                "Reads your local Client.txt to track zone changes, map state, and AFK.".to_owned()
            }
            Self::RemnantOcr => {
                let hotkey = config.remnant_pricer.hotkey.trim();
                let chord = if hotkey.is_empty() {
                    DEFAULT_REMNANT_HOTKEY_LABEL
                } else {
                    hotkey
                };
                format!(
                    "Press {chord} in Path of Exile 2 to capture and rank Remnant reward panels."
                )
            }
            Self::Notifications => {
                "Shows compact price alerts and notifications on a floating overlay edge."
                    .to_owned()
            }
            Self::LootFilter => {
                "Generates and syncs a market-tiered loot filter to your PoE folder.".to_owned()
            }
        }
    }
}

/// Returns the ordered subset of [`OnboardingStepId::ACTIVE_STEPS`] not yet completed.
#[must_use]
pub fn pending_onboarding_steps(onboarding: &OnboardingConfig) -> Vec<OnboardingStepId> {
    OnboardingStepId::ACTIVE_STEPS
        .iter()
        .copied()
        .filter(|step| !onboarding.is_step_completed(step.key()))
        .collect()
}

/// Launch context controlling onboarding scope and action labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingMode {
    /// Automatic first-run or newly-added-step launch showing only uncompleted steps.
    FirstRun {
        /// Ordered subset of steps pending completion.
        steps: Vec<OnboardingStepId>,
    },
    /// Explicit manual re-entry from Settings or Quick Switcher showing all active steps.
    ManualRerun,
}

impl OnboardingMode {
    /// Returns the ordered feature rows rendered during this onboarding session.
    #[must_use]
    pub fn steps(&self) -> Vec<OnboardingStepId> {
        match self {
            Self::FirstRun { steps } => steps.clone(),
            Self::ManualRerun => OnboardingStepId::ACTIVE_STEPS.to_vec(),
        }
    }

    /// Returns `true` when invoked manually from Settings or Quick Switcher.
    #[must_use]
    pub const fn is_manual(&self) -> bool {
        matches!(self, Self::ManualRerun)
    }
}

/// Local draft toggle states edited on the onboarding screen before confirmation.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OnboardingDraft {
    price_check: bool,
    client_log: bool,
    remnant_ocr: bool,
    notifications: bool,
    loot_filter: bool,
}

impl OnboardingDraft {
    /// Seeds draft toggle states from `config`.
    const fn from_config(config: &AppConfig) -> Self {
        Self {
            price_check: config.price_check.enabled,
            client_log: config.client_log.enabled,
            remnant_ocr: config.remnant_pricer.enabled,
            notifications: config.notifications.enabled,
            loot_filter: config.loot_filter_auto_sync,
        }
    }

    /// Updates only fields whose persisted `enabled` flag changed between `prev`
    /// and `next`, preserving unrelated unsaved local edits in `self`.
    const fn sync_external_changes(mut self, prev: &AppConfig, next: &AppConfig) -> Self {
        if prev.price_check.enabled != next.price_check.enabled {
            self.price_check = next.price_check.enabled;
        }
        if prev.client_log.enabled != next.client_log.enabled {
            self.client_log = next.client_log.enabled;
        }
        if prev.remnant_pricer.enabled != next.remnant_pricer.enabled {
            self.remnant_ocr = next.remnant_pricer.enabled;
        }
        if prev.notifications.enabled != next.notifications.enabled {
            self.notifications = next.notifications.enabled;
        }
        if prev.loot_filter_auto_sync != next.loot_filter_auto_sync {
            self.loot_filter = next.loot_filter_auto_sync;
        }
        self
    }

    /// Returns the current toggle state for `step`.
    const fn is_enabled(self, step: OnboardingStepId) -> bool {
        match step {
            OnboardingStepId::PriceCheck => self.price_check,
            OnboardingStepId::ClientLog => self.client_log,
            OnboardingStepId::RemnantOcr => self.remnant_ocr,
            OnboardingStepId::Notifications => self.notifications,
            OnboardingStepId::LootFilter => self.loot_filter,
        }
    }

    /// Flips the toggle state for `step` and returns the updated draft.
    const fn toggled(mut self, step: OnboardingStepId) -> Self {
        match step {
            OnboardingStepId::PriceCheck => self.price_check = !self.price_check,
            OnboardingStepId::ClientLog => self.client_log = !self.client_log,
            OnboardingStepId::RemnantOcr => self.remnant_ocr = !self.remnant_ocr,
            OnboardingStepId::Notifications => self.notifications = !self.notifications,
            OnboardingStepId::LootFilter => self.loot_filter = !self.loot_filter,
        }
        self
    }

    /// Applies only toggles belonging to `visible_steps` onto a clone of `base`.
    fn apply_to_config(
        self,
        base: &AppConfig,
        visible_steps: &[OnboardingStepId],
        mark_completed: bool,
    ) -> AppConfig {
        let mut next = base.clone();
        for step in visible_steps {
            match step {
                OnboardingStepId::PriceCheck => next.price_check.enabled = self.price_check,
                OnboardingStepId::ClientLog => next.client_log.enabled = self.client_log,
                OnboardingStepId::RemnantOcr => next.remnant_pricer.enabled = self.remnant_ocr,
                OnboardingStepId::Notifications => next.notifications.enabled = self.notifications,
                OnboardingStepId::LootFilter => next.loot_filter_auto_sync = self.loot_filter,
            }
        }
        if mark_completed {
            next.onboarding_mut()
                .mark_all_completed(visible_steps.iter().map(|step| step.key()));
        }
        next
    }

    /// Validates active hotkey chords after applying `visible_steps` so enabling
    /// an overlay cannot persist colliding bindings configured while disabled.
    fn validate_hotkeys(
        self,
        base: &AppConfig,
        visible_steps: &[OnboardingStepId],
    ) -> Result<(), String> {
        let candidate = self.apply_to_config(base, visible_steps, false);
        if candidate.price_check.enabled && visible_steps.contains(&OnboardingStepId::PriceCheck) {
            validate_price_check_hotkey(
                &candidate.price_check.hotkey,
                true,
                &candidate.price_check.hideout_hotkey,
                candidate.remnant_pricer.enabled,
                &candidate.remnant_pricer.hotkey,
            )?;
        }
        if candidate.remnant_pricer.enabled && visible_steps.contains(&OnboardingStepId::RemnantOcr)
        {
            validate_remnant_hotkey(
                &candidate.remnant_pricer.hotkey,
                true,
                candidate.price_check.enabled,
                &candidate.price_check.hotkey,
                &candidate.price_check.hideout_hotkey,
            )?;
        }
        Ok(())
    }
}

/// Renders the flat zero-text geometric wireframe SVG for `step`.
#[component]
fn FeatureWireframe(step: OnboardingStepId) -> Element {
    match step {
        OnboardingStepId::PriceCheck => rsx! {
            svg {
                view_box: "0 0 84 52",
                fill: "none",
                xmlns: "http://www.w3.org/2000/svg",
                rect {
                    x: "17",
                    y: "8",
                    width: "50",
                    height: "36",
                    rx: "3",
                    stroke: "var(--wf-line)",
                    stroke_width: "1.5",
                }
                line {
                    x1: "23",
                    y1: "15",
                    x2: "43",
                    y2: "15",
                    stroke: "var(--wf-bronze)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
                rect {
                    x: "27",
                    y: "29",
                    width: "6",
                    height: "9",
                    rx: "1",
                    fill: "var(--wf-line)",
                }
                rect {
                    x: "39",
                    y: "21",
                    width: "6",
                    height: "17",
                    rx: "1",
                    fill: "var(--wf-gold)",
                }
                rect {
                    x: "51",
                    y: "26",
                    width: "6",
                    height: "12",
                    rx: "1",
                    fill: "var(--wf-line)",
                }
            }
        },
        OnboardingStepId::ClientLog => rsx! {
            svg {
                view_box: "0 0 84 52",
                fill: "none",
                xmlns: "http://www.w3.org/2000/svg",
                line {
                    x1: "20",
                    y1: "16",
                    x2: "62",
                    y2: "16",
                    stroke: "var(--wf-line)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
                line {
                    x1: "20",
                    y1: "25",
                    x2: "52",
                    y2: "25",
                    stroke: "var(--wf-line-lo)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
                path {
                    d: "M20 32L24 35.5L20 39",
                    stroke: "var(--wf-signal)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
                line {
                    x1: "29",
                    y1: "35.5",
                    x2: "64",
                    y2: "35.5",
                    stroke: "var(--wf-signal)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
            }
        },
        OnboardingStepId::RemnantOcr => rsx! {
            svg {
                view_box: "0 0 84 52",
                fill: "none",
                xmlns: "http://www.w3.org/2000/svg",
                path {
                    d: "M19 17V11H25",
                    stroke: "var(--wf-bronze)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
                path {
                    d: "M59 11H65V17",
                    stroke: "var(--wf-bronze)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
                path {
                    d: "M19 35V41H25",
                    stroke: "var(--wf-bronze)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
                path {
                    d: "M59 41H65V35",
                    stroke: "var(--wf-bronze)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
                line {
                    x1: "30",
                    y1: "20",
                    x2: "54",
                    y2: "20",
                    stroke: "var(--wf-line)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
                line {
                    x1: "34",
                    y1: "32",
                    x2: "50",
                    y2: "32",
                    stroke: "var(--wf-line-lo)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
                line {
                    x1: "15",
                    y1: "26",
                    x2: "69",
                    y2: "26",
                    stroke: "var(--wf-gold)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
            }
        },
        OnboardingStepId::Notifications => rsx! {
            svg {
                view_box: "0 0 84 52",
                fill: "none",
                xmlns: "http://www.w3.org/2000/svg",
                rect {
                    x: "13",
                    y: "9",
                    width: "58",
                    height: "34",
                    rx: "2.5",
                    stroke: "var(--wf-line)",
                    stroke_width: "1.5",
                }
                rect {
                    x: "18",
                    y: "22.5",
                    width: "21",
                    height: "7",
                    rx: "1.5",
                    fill: "var(--wf-gold)",
                }
            }
        },
        OnboardingStepId::LootFilter => rsx! {
            svg {
                view_box: "0 0 84 52",
                fill: "none",
                xmlns: "http://www.w3.org/2000/svg",
                line {
                    x1: "42",
                    y1: "8",
                    x2: "42",
                    y2: "15",
                    stroke: "var(--wf-gold)",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                }
                rect {
                    x: "17",
                    y: "18",
                    width: "50",
                    height: "6",
                    rx: "1.5",
                    fill: "var(--wf-gold)",
                }
                rect {
                    x: "25",
                    y: "28",
                    width: "34",
                    height: "5.5",
                    rx: "1.5",
                    fill: "var(--wf-bronze-mid)",
                }
                rect {
                    x: "33",
                    y: "37.5",
                    width: "18",
                    height: "5",
                    rx: "1.5",
                    fill: "var(--wf-line-lo)",
                }
            }
        },
    }
}

/// Full-canvas first-run onboarding and manual setup screen rendered directly
/// below the desktop `TitleBar`.
#[component]
pub fn OnboardingView(
    config: AppConfig,
    mode: OnboardingMode,
    on_save_config: EventHandler<AppConfig>,
    on_finish: EventHandler<()>,
) -> Element {
    let steps = mode.steps();
    let is_manual = mode.is_manual();

    let mut synced_cfg = use_signal(|| config.clone());
    let mut draft = use_signal(|| OnboardingDraft::from_config(&config));
    let mut validation_err = use_signal(|| Option::<String>::None);

    if *synced_cfg.peek() != config {
        let prev = synced_cfg.peek().clone();
        let next_draft = draft.peek().sync_external_changes(&prev, &config);
        synced_cfg.set(config.clone());
        draft.set(next_draft);
    }

    let current_draft = draft();
    let current_err = validation_err();
    let heading = if is_manual {
        "Feature Setup"
    } else {
        "Welcome to Avarum"
    };
    let secondary_label = if is_manual { "Close" } else { "Skip for now" };
    let primary_label = if is_manual { "Save" } else { "Continue" };

    let skip_steps = steps.clone();
    let skip_cfg = config.clone();
    let save_steps = steps.clone();
    let save_cfg = config.clone();

    rsx! {
        main {
            id: "main-workspace",
            tabindex: "-1",
            class: "onboarding-shell flex min-h-0 flex-1 flex-col overflow-y-auto bg-canvas focus:outline-none",
            div { class: "onboarding-stage",
                section {
                    class: "onboarding-panel tab-swap-settle",
                    aria_labelledby: "onboarding-heading",
                    div { class: "onboarding-header",
                        h1 { id: "onboarding-heading", class: "title-page", "{heading}" }
                        p { class: "onboarding-sub",
                            "Choose which features to enable. Fine-tune anytime in Settings."
                        }
                    }

                    div { class: "onboarding-feature-list",
                        for step in steps.iter().copied() {
                            {
                                let key = step.key();
                                let enabled = current_draft.is_enabled(step);
                                let desc = step.description(&config);
                                let name_id = format!("onboarding-feature-name-{key}");
                                let desc_id = format!("onboarding-feature-desc-{key}");
                                rsx! {
                                    button {
                                        key: "{key}",
                                        id: "onboarding-feature-{key}",
                                        r#type: "button",
                                        role: "switch",
                                        aria_checked: enabled.to_string(),
                                        aria_labelledby: "{name_id}",
                                        aria_describedby: "{desc_id}",
                                        class: "onboarding-feature-row",
                                        "data-enabled": enabled.to_string(),
                                        onclick: move |_| {
                                            let next = draft.peek().toggled(step);
                                            draft.set(next);
                                            if validation_err.peek().is_some() {
                                                validation_err.set(None);
                                            }
                                        },
                                        span {
                                            class: "onboarding-wireframe",
                                            aria_hidden: "true",
                                            FeatureWireframe { step }
                                        }
                                        span { class: "onboarding-feature-copy",
                                            span {
                                                id: "{name_id}",
                                                class: "onboarding-feature-name",
                                                "{step.title()}"
                                            }
                                            span {
                                                id: "{desc_id}",
                                                class: "onboarding-feature-desc",
                                                "{desc}"
                                            }
                                        }
                                        span {
                                            class: "onboarding-switch",
                                            aria_hidden: "true",
                                            span { class: "onboarding-switch-thumb" }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    FieldErrorBanner {
                        id: Some("onboarding-validation-err".to_owned()),
                        error: current_err,
                        wrapper_class: Some("border-t border-hairline-row px-6 py-2.5".to_owned()),
                    }

                    div { class: "onboarding-footer",
                        button {
                            id: "onboarding-skip-btn",
                            r#type: "button",
                            class: "btn-ghost",
                            onclick: move |_| {
                                if !is_manual {
                                    let mut next = skip_cfg.clone();
                                    next.onboarding_mut().mark_all_completed(
                                        skip_steps.iter().map(|step| step.key()),
                                    );
                                    on_save_config.call(next);
                                }
                                on_finish.call(());
                            },
                            "{secondary_label}"
                        }
                        button {
                            id: "onboarding-continue-btn",
                            r#type: "button",
                            class: "btn-bronze",
                            onclick: move |_| {
                                let cur = *draft.peek();
                                if let Err(err) = cur.validate_hotkeys(&save_cfg, &save_steps) {
                                    validation_err.set(Some(err));
                                    return;
                                }
                                let next = cur.apply_to_config(&save_cfg, &save_steps, !is_manual);
                                on_save_config.call(next);
                                on_finish.call(());
                            },
                            "{primary_label}"
                        }
                    }
                }
            }

            footer { class: "font-body shrink-0 flex flex-wrap items-center justify-between gap-2 border-t border-line bg-canvas px-6 py-2 text-xs text-muted",
                span { "{GGG_NON_AFFILIATION_NOTICE}" }
                span { "Alegreya by Huerta Tipográfica · IBM Plex" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::config::INITIAL_V1_ONBOARDING_STEP_IDS;

    #[test]
    fn active_steps_match_initial_v1_config_keys() {
        let keys: Vec<&str> = OnboardingStepId::ACTIVE_STEPS
            .iter()
            .map(|step| step.key())
            .collect();
        assert_eq!(keys.as_slice(), INITIAL_V1_ONBOARDING_STEP_IDS);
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
        assert_eq!(
            OnboardingMode::ManualRerun.steps(),
            OnboardingStepId::ACTIVE_STEPS.to_vec()
        );
        assert!(OnboardingMode::ManualRerun.is_manual());
    }

    #[test]
    fn draft_applies_only_visible_step_toggles_and_marks_completed_on_first_run() {
        let mut base = AppConfig::default();
        base.price_check.enabled = true;
        base.client_log.enabled = false;
        base.remnant_pricer.enabled = true;
        base.notifications.enabled = true;
        base.loot_filter_auto_sync = true;

        let visible = vec![
            OnboardingStepId::ClientLog,
            OnboardingStepId::Notifications,
            OnboardingStepId::LootFilter,
        ];
        let draft = OnboardingDraft::from_config(&base)
            .toggled(OnboardingStepId::PriceCheck)
            .toggled(OnboardingStepId::ClientLog)
            .toggled(OnboardingStepId::Notifications)
            .toggled(OnboardingStepId::LootFilter);

        let updated = draft.apply_to_config(&base, &visible, true);

        // PriceCheck was not in visible_steps, so it remains untouched.
        assert!(updated.price_check.enabled);
        assert!(updated.client_log.enabled);
        assert!(!updated.notifications.enabled);
        assert!(updated.remnant_pricer.enabled);
        assert!(!updated.loot_filter_auto_sync);

        let ob = updated.onboarding_state();
        assert!(ob.is_step_completed(OnboardingStepId::ClientLog.key()));
        assert!(ob.is_step_completed(OnboardingStepId::Notifications.key()));
        assert!(ob.is_step_completed(OnboardingStepId::LootFilter.key()));
        assert!(!ob.is_step_completed(OnboardingStepId::PriceCheck.key()));
    }

    #[test]
    fn draft_external_sync_preserves_unsaved_edits_on_unrelated_config_changes() {
        let prev = AppConfig::default();
        let draft = OnboardingDraft::from_config(&prev)
            .toggled(OnboardingStepId::ClientLog)
            .toggled(OnboardingStepId::LootFilter);

        let mut external = prev.clone();
        external.notifications.dnd = true;
        external.price_check.enabled = false;

        let synced = draft.sync_external_changes(&prev, &external);
        assert!(!synced.price_check);
        assert!(synced.client_log);
        assert!(!synced.loot_filter);
        assert!(synced.notifications);
    }

    #[test]
    fn draft_manual_rerun_preserves_onboarding_state_and_persists_filter_opt_out() {
        let base = AppConfig::default();
        let edited = OnboardingDraft::from_config(&base).toggled(OnboardingStepId::LootFilter);

        let next = edited.apply_to_config(&base, OnboardingStepId::ACTIVE_STEPS, false);
        assert!(!next.loot_filter_auto_sync);
        assert_eq!(next.onboarding_state().completed_steps, BTreeSet::new());
    }

    #[test]
    fn draft_hotkey_validation_rejects_active_chord_conflicts() {
        let mut cfg = AppConfig::default();
        cfg.price_check.enabled = true;
        cfg.price_check.hotkey = "Alt+R".to_owned();
        cfg.remnant_pricer.enabled = false;
        cfg.remnant_pricer.hotkey = "Alt+R".to_owned();

        let enabling_both =
            OnboardingDraft::from_config(&cfg).toggled(OnboardingStepId::RemnantOcr);
        assert!(
            enabling_both
                .validate_hotkeys(&cfg, OnboardingStepId::ACTIVE_STEPS)
                .is_err()
        );

        let disabling_price_check = enabling_both.toggled(OnboardingStepId::PriceCheck);
        assert!(
            disabling_price_check
                .validate_hotkeys(&cfg, OnboardingStepId::ACTIVE_STEPS)
                .is_ok()
        );

        // Pre-existing hidden conflicts do not block completing unrelated visible steps.
        let mut both_conflicting = cfg;
        both_conflicting.remnant_pricer.enabled = true;
        let hidden_only = OnboardingDraft::from_config(&both_conflicting);
        assert!(
            hidden_only
                .validate_hotkeys(&both_conflicting, &[OnboardingStepId::ClientLog])
                .is_ok()
        );
    }

    #[test]
    fn step_descriptions_embed_configured_hotkeys_with_fallbacks() {
        let mut cfg = AppConfig::default();
        cfg.price_check.hotkey = "Ctrl+Q".to_owned();
        cfg.remnant_pricer.hotkey = String::new();

        assert!(
            OnboardingStepId::PriceCheck
                .description(&cfg)
                .contains("Ctrl+Q")
        );
        assert!(
            OnboardingStepId::RemnantOcr
                .description(&cfg)
                .contains(DEFAULT_REMNANT_HOTKEY_LABEL)
        );
    }
}

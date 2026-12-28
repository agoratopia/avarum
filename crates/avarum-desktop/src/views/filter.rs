//! Standalone loot filter workbench (`ToolId::Filter`) for Path of Exile 1 & 2.
//!
//! Pairs a compact top setup bar (strictness, colour theme popover, and target
//! file strip) over a two-column split workbench: hairline settings tabs on the
//! left (`Rules`, `Categories`, `Leveling`, `Pins`) beside a sticky live item
//! drop simulator on the right.

use std::collections::BTreeSet;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::LeagueInfo;
use avarum_core::filter::themes::palette;
use avarum_core::filter_economy::{
    FilterCategory, FilterEconomyBoard, is_dev_placeholder_name,
    is_placeholder_map_or_waystone_base, is_poe2_verisium_base_name,
};
use avarum_core::filter_profile::{
    FilterProfile, FilterStrictness, FilterTheme, LEVELING_DEFENSE_ARCHETYPES, ManualPin,
    PinAction, PinTier, PlainRareMode, Poe1CraftingBaseMode, Poe2CraftingBaseMode, SalvageMode,
    ScrollMode, leveling_weapon_archetypes, normalize_socket_colours,
};
use chrono::Utc;
use dioxus::prelude::*;

use crate::client_log::{FilterNudgeTarget, evaluate_filter_area_nudge};
use crate::filter_sync::{
    FilterSyncStatus, active_pinned_league, is_pinned_league_mismatch, resolve_filter_path,
    resolve_pinned_filter_league,
};
use crate::format::{format_local_timestamp, format_timestamp_freshness, group_leagues};
use crate::routes::{SavedViewState, ToolId, ViewMemoryHandle};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardRefreshErrorBanner, Checkbox, CloseButton, DEFAULT_EXIT_MS, FieldErrorBanner,
    FreshnessNote, LeagueSwitchHandle, SEARCH_DEBOUNCE_MS, SwitchToggle, Tip,
    activate_modal_focus_guard, capture_focus_and_focus_container, deactivate_modal_focus_guard,
    focus_dom_field, market_jargon_tip, position_fixed_popover, restore_focus_slot,
    use_collapsible_presence, use_debounced_query, use_presence,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};
use crate::views::filter_simulator::FilterDropSimulator;

/// Validates an optional custom loot filter output folder override.
///
/// Empty or whitespace-only input resets to the game's default folder (`Ok(None)`).
///
/// # Errors
/// Returns a plain-sentence validation error if the non-empty path fails syntax checks.
pub fn validate_custom_output_dir(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    crate::local_path::validate_local_path_syntax(trimmed).map_err(|err| err.to_string())?;
    Ok(Some(trimmed.to_owned()))
}

const FILTER_OUTPUT_DIR_ERR_ID: &str = "filter-output-dir-err";

/// Formats a numeric cutoff for editable text inputs without thousands commas,
/// rounding, or Unicode minus signs.
pub fn format_editable_decimal(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    format!("{normalized}")
}

fn parse_decimal_input(raw: &str, label: &str) -> Result<f64, String> {
    crate::format::parse_decimal_input(raw).map_err(|err| match err {
        crate::format::DecimalParseError::Empty => format!("{label} is required."),
        crate::format::DecimalParseError::AmbiguousComma => {
            format!("{label} must be a plain number without thousands commas.")
        }
        crate::format::DecimalParseError::Invalid => format!("{label} must be a number."),
    })
}

/// Parses a strictly positive finite cutoff (`S · Tink`, `A · High`, `B · Mid`).
///
/// # Errors
/// Returns a plain-sentence validation error if `raw` is empty, non-numeric,
/// uses ambiguous thousands commas, or is `<= 0`.
pub fn parse_positive_cutoff(raw: &str, label: &str) -> Result<f64, String> {
    let val = parse_decimal_input(raw, label)?;
    if val <= 0.0 {
        return Err(format!("{label} must be greater than zero."));
    }
    Ok(val)
}

/// Parses a non-negative finite cutoff (`Hide below`; `0` disables economy hiding).
///
/// # Errors
/// Returns a plain-sentence validation error if `raw` is empty, non-numeric,
/// uses ambiguous thousands commas, or is negative.
pub fn parse_non_negative_cutoff(raw: &str, label: &str) -> Result<f64, String> {
    let val = parse_decimal_input(raw, label)?;
    if val < 0.0 {
        return Err(format!("{label} must be zero or greater."));
    }
    Ok(if val == 0.0 { 0.0 } else { val })
}

/// Parses a non-negative integer gold floor.
///
/// # Errors
/// Returns a plain-sentence validation error if `raw` is not a whole number.
pub fn parse_min_gold(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    trimmed
        .parse::<u32>()
        .map_err(|_| "Min Gold Stack must be a whole number.".to_owned())
}

fn is_searchable_board_name(game: Game, name: &str) -> bool {
    let trimmed = name.trim();
    !(trimmed.is_empty()
        || is_dev_placeholder_name(trimmed)
        || is_placeholder_map_or_waystone_base(trimmed)
        || (game == Game::Poe2 && is_poe2_verisium_base_name(trimmed)))
}

/// Collects sorted, deduplicated searchable item names from `board` matching `query`.
pub fn search_board_items(board: &FilterEconomyBoard, query: &str, limit: usize) -> Vec<String> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = BTreeSet::new();
    for item in &board.items {
        if is_searchable_board_name(board.game, &item.name)
            && item.name.to_ascii_lowercase().contains(&needle)
        {
            matches.insert(item.name.clone());
        }
    }
    for group in &board.unique_bases {
        if !is_searchable_board_name(board.game, &group.base_type) {
            continue;
        }
        let base_hit = group.base_type.to_ascii_lowercase().contains(&needle);
        let name_hit = group
            .unique_names
            .iter()
            .any(|u| u.to_ascii_lowercase().contains(&needle));
        if base_hit || name_hit {
            matches.insert(group.base_type.clone());
        }
    }
    for base in &board.crafting_bases {
        if is_searchable_board_name(board.game, &base.base_type)
            && base.base_type.to_ascii_lowercase().contains(&needle)
        {
            matches.insert(base.base_type.clone());
        }
    }
    for cj in &board.cluster_jewels {
        if is_searchable_board_name(board.game, &cj.base_type)
            && cj.base_type.trim() != "Cluster Jewel"
            && (cj.base_type.to_ascii_lowercase().contains(&needle)
                || cj.enchant.to_ascii_lowercase().contains(&needle))
        {
            matches.insert(cj.base_type.clone());
        }
    }
    for ch in &board.chancing_bases {
        if is_searchable_board_name(board.game, &ch.base_type)
            && (ch.base_type.to_ascii_lowercase().contains(&needle)
                || ch.top_unique_name.to_ascii_lowercase().contains(&needle))
        {
            matches.insert(ch.base_type.clone());
        }
    }
    for cat in &board.base_catalog {
        if is_searchable_board_name(board.game, &cat.name)
            && cat.name.to_ascii_lowercase().contains(&needle)
        {
            matches.insert(cat.name.clone());
        }
    }
    matches.into_iter().take(limit).collect()
}

/// Editable threshold cutoff slot in [`ThresholdInputsRow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutoffField {
    /// `S · Tink` threshold in Divine Orbs.
    S,
    /// `A · High` threshold (`c` in PoE 1, `div` in PoE 2).
    A,
    /// `B · Mid` threshold in base currency.
    B,
    /// `Hide Below` threshold in base currency (`0` disables economy hiding).
    Hide,
}

impl CutoffField {
    const fn element_id(self) -> &'static str {
        match self {
            Self::S => "cutoff-s",
            Self::A => "cutoff-a",
            Self::B => "cutoff-b",
            Self::Hide => "cutoff-hide",
        }
    }

    const fn error_id(self) -> &'static str {
        match self {
            Self::S => "cutoff-s-err",
            Self::A => "cutoff-a-err",
            Self::B => "cutoff-b-err",
            Self::Hide => "cutoff-hide-err",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::S => "S · Tink",
            Self::A => "A · High",
            Self::B => "B · Mid",
            Self::Hide => "Hide Below",
        }
    }

    fn parse(self, raw: &str) -> Result<f64, String> {
        match self {
            Self::S | Self::A | Self::B => parse_positive_cutoff(raw, self.label()),
            Self::Hide => parse_non_negative_cutoff(raw, self.label()),
        }
    }
}

/// Filter-level editable draft values and per-field validation errors shared across
/// cutoffs, Min Gold, and PoE 1 leveling socket colours so each field commits
/// independently and `"Sync & Apply"` can flush valid drafts or block on errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterDraftState {
    last_game: Game,
    last_strictness: FilterStrictness,
    last_s_bits: u64,
    last_a_bits: u64,
    last_b_bits: u64,
    last_h_bits: u64,
    last_gold: u32,
    last_leveling_enabled: bool,
    last_socket: String,
    s_draft: String,
    a_draft: String,
    b_draft: String,
    h_draft: String,
    gold_draft: String,
    socket_draft: String,
    s_err: Option<String>,
    a_err: Option<String>,
    b_err: Option<String>,
    h_err: Option<String>,
    gold_err: Option<String>,
    socket_err: Option<String>,
}

impl FilterDraftState {
    /// Initializes all draft fields from `profile`.
    #[must_use]
    pub fn new(profile: &FilterProfile) -> Self {
        Self {
            last_game: profile.game,
            last_strictness: profile.strictness,
            last_s_bits: profile.thresholds.s_divine.to_bits(),
            last_a_bits: profile.thresholds.a_value.to_bits(),
            last_b_bits: profile.thresholds.b_base.to_bits(),
            last_h_bits: profile.thresholds.hide_below_base.to_bits(),
            last_gold: profile.min_gold,
            last_leveling_enabled: profile.leveling.enabled,
            last_socket: profile.leveling.socket_colours.clone(),
            s_draft: format_editable_decimal(profile.thresholds.s_divine),
            a_draft: format_editable_decimal(profile.thresholds.a_value),
            b_draft: format_editable_decimal(profile.thresholds.b_base),
            h_draft: format_editable_decimal(profile.thresholds.hide_below_base),
            gold_draft: profile.min_gold.to_string(),
            socket_draft: profile.leveling.socket_colours.clone(),
            s_err: None,
            a_err: None,
            b_err: None,
            h_err: None,
            gold_err: None,
            socket_err: None,
        }
    }

    /// Returns `true` when external profile changes require synchronizing one or more drafts.
    #[must_use]
    pub fn needs_sync(&self, profile: &FilterProfile) -> bool {
        self.last_game != profile.game
            || self.last_strictness != profile.strictness
            || self.last_s_bits != profile.thresholds.s_divine.to_bits()
            || self.last_a_bits != profile.thresholds.a_value.to_bits()
            || self.last_b_bits != profile.thresholds.b_base.to_bits()
            || self.last_h_bits != profile.thresholds.hide_below_base.to_bits()
            || self.last_gold != profile.min_gold
            || self.last_leveling_enabled != profile.leveling.enabled
            || self.last_socket != profile.leveling.socket_colours
            || ((profile.game != Game::Poe1 || !profile.leveling.enabled)
                && self.socket_err.is_some())
    }

    /// Synchronizes drafts with external profile changes without clobbering unrelated
    /// in-progress or invalid sibling drafts.
    pub fn sync_from_profile(&mut self, profile: &FilterProfile) {
        if self.last_game != profile.game {
            *self = Self::new(profile);
            return;
        }
        if self.last_strictness == profile.strictness {
            let s_bits = profile.thresholds.s_divine.to_bits();
            if self.last_s_bits != s_bits {
                self.last_s_bits = s_bits;
                self.s_draft = format_editable_decimal(profile.thresholds.s_divine);
                self.s_err = None;
            }
            let a_bits = profile.thresholds.a_value.to_bits();
            if self.last_a_bits != a_bits {
                self.last_a_bits = a_bits;
                self.a_draft = format_editable_decimal(profile.thresholds.a_value);
                self.a_err = None;
            }
            let b_bits = profile.thresholds.b_base.to_bits();
            if self.last_b_bits != b_bits {
                self.last_b_bits = b_bits;
                self.b_draft = format_editable_decimal(profile.thresholds.b_base);
                self.b_err = None;
            }
            let h_bits = profile.thresholds.hide_below_base.to_bits();
            if self.last_h_bits != h_bits {
                self.last_h_bits = h_bits;
                self.h_draft = format_editable_decimal(profile.thresholds.hide_below_base);
                self.h_err = None;
            }
        } else {
            self.reset_thresholds_from(profile);
        }
        if self.last_gold != profile.min_gold {
            self.last_gold = profile.min_gold;
            self.gold_draft = profile.min_gold.to_string();
            self.gold_err = None;
        }
        if self.last_leveling_enabled != profile.leveling.enabled
            || self.last_socket != profile.leveling.socket_colours
        {
            self.last_leveling_enabled = profile.leveling.enabled;
            self.last_socket
                .clone_from(&profile.leveling.socket_colours);
            self.socket_draft
                .clone_from(&profile.leveling.socket_colours);
            self.socket_err = None;
        }
        if profile.game != Game::Poe1 || !profile.leveling.enabled {
            self.socket_err = None;
        }
    }

    /// Resets all four cutoff drafts and errors from `profile` (e.g. after picking a preset).
    pub fn reset_thresholds_from(&mut self, profile: &FilterProfile) {
        self.last_strictness = profile.strictness;
        self.last_s_bits = profile.thresholds.s_divine.to_bits();
        self.last_a_bits = profile.thresholds.a_value.to_bits();
        self.last_b_bits = profile.thresholds.b_base.to_bits();
        self.last_h_bits = profile.thresholds.hide_below_base.to_bits();
        self.s_draft = format_editable_decimal(profile.thresholds.s_divine);
        self.a_draft = format_editable_decimal(profile.thresholds.a_value);
        self.b_draft = format_editable_decimal(profile.thresholds.b_base);
        self.h_draft = format_editable_decimal(profile.thresholds.hide_below_base);
        self.s_err = None;
        self.a_err = None;
        self.b_err = None;
        self.h_err = None;
    }

    fn cutoff_slot(&self, field: CutoffField) -> (&str, Option<&str>) {
        match field {
            CutoffField::S => (&self.s_draft, self.s_err.as_deref()),
            CutoffField::A => (&self.a_draft, self.a_err.as_deref()),
            CutoffField::B => (&self.b_draft, self.b_err.as_deref()),
            CutoffField::Hide => (&self.h_draft, self.h_err.as_deref()),
        }
    }

    fn cutoff_slot_mut(&mut self, field: CutoffField) -> (&mut String, &mut Option<String>) {
        match field {
            CutoffField::S => (&mut self.s_draft, &mut self.s_err),
            CutoffField::A => (&mut self.a_draft, &mut self.a_err),
            CutoffField::B => (&mut self.b_draft, &mut self.b_err),
            CutoffField::Hide => (&mut self.h_draft, &mut self.h_err),
        }
    }

    /// Updates a cutoff draft string; re-validates immediately if that field already has an error.
    pub fn set_cutoff_draft(&mut self, field: CutoffField, raw: String) {
        let (draft, err) = self.cutoff_slot_mut(field);
        *draft = raw;
        if err.is_some() {
            *err = field.parse(draft).err();
        }
    }

    /// Validates and commits `field` independently without touching sibling cutoff drafts.
    pub fn commit_cutoff(
        &mut self,
        field: CutoffField,
        profile: &FilterProfile,
    ) -> Option<FilterProfile> {
        let raw = self.cutoff_slot(field).0.to_owned();
        match field.parse(&raw) {
            Ok(val) => {
                let normalized = format_editable_decimal(val);
                let mut next = profile.clone();
                let changed = match field {
                    CutoffField::S => {
                        self.s_err = None;
                        self.s_draft = normalized;
                        self.last_s_bits = val.to_bits();
                        let diff = next.thresholds.s_divine.to_bits() != val.to_bits();
                        next.thresholds.s_divine = val;
                        diff
                    }
                    CutoffField::A => {
                        self.a_err = None;
                        self.a_draft = normalized;
                        self.last_a_bits = val.to_bits();
                        let diff = next.thresholds.a_value.to_bits() != val.to_bits();
                        next.thresholds.a_value = val;
                        diff
                    }
                    CutoffField::B => {
                        self.b_err = None;
                        self.b_draft = normalized;
                        self.last_b_bits = val.to_bits();
                        let diff = next.thresholds.b_base.to_bits() != val.to_bits();
                        next.thresholds.b_base = val;
                        diff
                    }
                    CutoffField::Hide => {
                        self.h_err = None;
                        self.h_draft = normalized;
                        self.last_h_bits = val.to_bits();
                        let diff = next.thresholds.hide_below_base.to_bits() != val.to_bits();
                        next.thresholds.hide_below_base = val;
                        diff
                    }
                };
                changed.then_some(next)
            }
            Err(msg) => {
                *self.cutoff_slot_mut(field).1 = Some(msg);
                None
            }
        }
    }

    /// Reverts a cutoff draft to its committed profile value and clears its error.
    pub fn revert_cutoff(&mut self, field: CutoffField, profile: &FilterProfile) {
        let committed = match field {
            CutoffField::S => profile.thresholds.s_divine,
            CutoffField::A => profile.thresholds.a_value,
            CutoffField::B => profile.thresholds.b_base,
            CutoffField::Hide => profile.thresholds.hide_below_base,
        };
        let (draft, err) = self.cutoff_slot_mut(field);
        *draft = format_editable_decimal(committed);
        *err = None;
    }

    /// Updates the Min Gold draft string; re-validates immediately if currently errored.
    pub fn set_gold_draft(&mut self, raw: String) {
        self.gold_draft = raw;
        if self.gold_err.is_some() {
            self.gold_err = parse_min_gold(&self.gold_draft).err();
        }
    }

    /// Validates and commits the Min Gold draft.
    pub fn commit_gold(&mut self, profile: &FilterProfile) -> Option<FilterProfile> {
        match parse_min_gold(&self.gold_draft) {
            Ok(val) => {
                self.gold_err = None;
                self.gold_draft = val.to_string();
                self.last_gold = val;
                if val == profile.min_gold {
                    None
                } else {
                    let mut next = profile.clone();
                    next.min_gold = val;
                    Some(next)
                }
            }
            Err(msg) => {
                self.gold_err = Some(msg);
                None
            }
        }
    }

    /// Reverts the Min Gold draft to its committed profile value and clears its error.
    pub fn revert_gold(&mut self, profile: &FilterProfile) {
        self.gold_draft = profile.min_gold.to_string();
        self.gold_err = None;
    }

    /// Updates the PoE 1 leveling socket-colour draft; re-validates immediately if errored.
    pub fn set_socket_draft(&mut self, raw: String) {
        self.socket_draft = raw;
        if self.socket_err.is_some() {
            self.socket_err = normalize_socket_colours(&self.socket_draft)
                .err()
                .map(str::to_owned);
        }
    }

    /// Validates and commits the PoE 1 leveling socket-colour draft.
    pub fn commit_socket_colours(&mut self, profile: &FilterProfile) -> Option<FilterProfile> {
        match normalize_socket_colours(&self.socket_draft) {
            Ok(norm) => {
                self.socket_err = None;
                self.socket_draft.clone_from(&norm);
                self.last_socket.clone_from(&norm);
                if norm == profile.leveling.socket_colours {
                    None
                } else {
                    let mut next = profile.clone();
                    next.leveling.socket_colours = norm;
                    Some(next)
                }
            }
            Err(msg) => {
                self.socket_err = Some(msg.to_owned());
                None
            }
        }
    }

    /// Reverts the socket-colour draft to its committed profile value and clears its error.
    pub fn revert_socket_colours(&mut self, profile: &FilterProfile) {
        self.socket_draft
            .clone_from(&profile.leveling.socket_colours);
        self.socket_err = None;
    }

    /// Clears the socket-colour draft and returns an updated profile when non-empty.
    pub fn clear_socket_colours(&mut self, profile: &FilterProfile) -> Option<FilterProfile> {
        self.socket_draft.clear();
        self.socket_err = None;
        self.last_socket.clear();
        if profile.leveling.socket_colours.is_empty() {
            None
        } else {
            let mut next = profile.clone();
            next.leveling.socket_colours.clear();
            Some(next)
        }
    }

    /// Returns `true` when any editable draft differs from its committed value in
    /// `profile` (or holds an unparseable value pending validation).
    #[must_use]
    pub fn has_pending_edits(&self, profile: &FilterProfile) -> bool {
        let norm_bits = |v: f64| {
            if v == 0.0 {
                0.0f64.to_bits()
            } else {
                v.to_bits()
            }
        };
        let cutoff_differs = |field: CutoffField, raw: &str, committed: f64| {
            !field
                .parse(raw)
                .is_ok_and(|parsed| norm_bits(parsed) == norm_bits(committed))
        };

        if cutoff_differs(CutoffField::S, &self.s_draft, profile.thresholds.s_divine)
            || cutoff_differs(CutoffField::A, &self.a_draft, profile.thresholds.a_value)
            || cutoff_differs(CutoffField::B, &self.b_draft, profile.thresholds.b_base)
            || cutoff_differs(
                CutoffField::Hide,
                &self.h_draft,
                profile.thresholds.hide_below_base,
            )
            || parse_min_gold(&self.gold_draft) != Ok(profile.min_gold)
        {
            return true;
        }
        if profile.game == Game::Poe1
            && profile.leveling.enabled
            && !normalize_socket_colours(&self.socket_draft)
                .is_ok_and(|norm| norm == profile.leveling.socket_colours)
        {
            return true;
        }
        false
    }

    /// Returns the first active `(element_id, error_message)` in visual top-to-bottom order.
    #[must_use]
    pub fn first_error(&self, game: Game, leveling_enabled: bool) -> Option<(&'static str, &str)> {
        for field in [
            CutoffField::S,
            CutoffField::A,
            CutoffField::B,
            CutoffField::Hide,
        ] {
            if let Some(msg) = self.cutoff_slot(field).1 {
                return Some((field.element_id(), msg));
            }
        }
        if let Some(msg) = self.gold_err.as_deref() {
            return Some(("filter-min-gold", msg));
        }
        if game == Game::Poe1
            && leveling_enabled
            && let Some(msg) = self.socket_err.as_deref()
        {
            return Some(("filter-socket-colours", msg));
        }
        None
    }

    /// Validates all active drafts simultaneously before `"Sync & Apply"`.
    ///
    /// If every draft is valid, flushes any uncommitted edits into a cloned [`FilterProfile`]
    /// and returns `Ok(profile)`. If any draft is invalid, populates every failing field's error
    /// and returns `Err((first_invalid_element_id, first_error_message))`.
    ///
    /// # Errors
    /// Returns the DOM ID and error message of the first invalid field when validation fails.
    pub fn validate_and_flush_for_sync(
        &mut self,
        profile: &FilterProfile,
    ) -> Result<FilterProfile, (&'static str, String)> {
        let s_res = CutoffField::S.parse(&self.s_draft);
        self.s_err = s_res.as_ref().err().cloned();

        let a_res = CutoffField::A.parse(&self.a_draft);
        self.a_err = a_res.as_ref().err().cloned();

        let b_res = CutoffField::B.parse(&self.b_draft);
        self.b_err = b_res.as_ref().err().cloned();

        let h_res = CutoffField::Hide.parse(&self.h_draft);
        self.h_err = h_res.as_ref().err().cloned();

        let gold_res = parse_min_gold(&self.gold_draft);
        self.gold_err = gold_res.as_ref().err().cloned();

        let check_socket = profile.game == Game::Poe1 && profile.leveling.enabled;
        let socket_res = if check_socket {
            let res = normalize_socket_colours(&self.socket_draft).map_err(str::to_owned);
            self.socket_err = res.as_ref().err().cloned();
            Some(res)
        } else {
            self.socket_err = None;
            None
        };

        if let Some((field_id, msg)) = self.first_error(profile.game, profile.leveling.enabled) {
            return Err((field_id, msg.to_owned()));
        }

        let mut next = profile.clone();
        if let Ok(s) = s_res {
            next.thresholds.s_divine = s;
            self.s_draft = format_editable_decimal(s);
            self.last_s_bits = s.to_bits();
        }
        if let Ok(a) = a_res {
            next.thresholds.a_value = a;
            self.a_draft = format_editable_decimal(a);
            self.last_a_bits = a.to_bits();
        }
        if let Ok(b) = b_res {
            next.thresholds.b_base = b;
            self.b_draft = format_editable_decimal(b);
            self.last_b_bits = b.to_bits();
        }
        if let Ok(h) = h_res {
            next.thresholds.hide_below_base = h;
            self.h_draft = format_editable_decimal(h);
            self.last_h_bits = h.to_bits();
        }
        if let Ok(gold) = gold_res {
            next.min_gold = gold;
            self.gold_draft = gold.to_string();
            self.last_gold = gold;
        }
        if let Some(Ok(norm)) = socket_res {
            next.leveling.socket_colours.clone_from(&norm);
            self.socket_draft.clone_from(&norm);
            self.last_socket = norm;
        }
        Ok(next)
    }
}

/// Presentation state for the Loot Filter header economy re-sync button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterSyncButtonSpec {
    /// Visible button label.
    pub label: &'static str,
    /// CSS button class (`btn-steel` when clean, `btn-bronze` when pending edits or errors).
    pub class_name: &'static str,
    /// Concise tooltip explaining what clicking the button does.
    pub tooltip: &'static str,
}

/// Computes label, tone, and tooltip for the Loot Filter header action button.
#[must_use]
pub const fn filter_sync_button_spec(
    syncing: bool,
    has_pending_edits: bool,
    has_draft_errors: bool,
) -> FilterSyncButtonSpec {
    if has_draft_errors {
        FilterSyncButtonSpec {
            label: if syncing {
                "Applying..."
            } else {
                "Apply & Re-sync"
            },
            class_name: "btn-bronze opacity-60",
            tooltip: "Fix invalid filter values before syncing.",
        }
    } else if has_pending_edits {
        FilterSyncButtonSpec {
            label: if syncing {
                "Applying..."
            } else {
                "Apply & Re-sync"
            },
            class_name: "btn-bronze",
            tooltip: "Apply pending filter edits, fetch fresh economy prices, and rewrite avarum.filter",
        }
    } else {
        FilterSyncButtonSpec {
            label: if syncing {
                "Re-syncing..."
            } else {
                "Re-sync Economy"
            },
            class_name: "btn-steel",
            tooltip: "Fetch fresh economy prices and rewrite avarum.filter (toggles and presets apply automatically)",
        }
    }
}

/// Top-level standalone Loot Filter view for `game`.
#[component]
pub fn FilterView(
    game: Game,
    profile: FilterProfile,
    leagues: Vec<LeagueInfo>,
    #[props(default = None)] active_league: Option<String>,
    board: Option<Arc<FilterEconomyBoard>>,
    sync_status: FilterSyncStatus,
    syncing: bool,
    connected: bool,
    #[props(default = None)] area_level: Option<u8>,
    on_profile_change: EventHandler<FilterProfile>,
    on_manual_sync: EventHandler<FilterProfile>,
    on_dismiss_reload_prompt: EventHandler<()>,
    on_dismiss_error: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let mut drafts = use_signal(|| FilterDraftState::new(&profile));
    let mut sync_blocked = use_signal(|| false);
    if drafts.peek().needs_sync(&profile) {
        drafts.write().sync_from_profile(&profile);
    }

    let view_mem = try_use_context::<ViewMemoryHandle>();
    let mut last_game = use_signal(|| game);
    let init_tab = use_hook(|| {
        view_mem.as_ref().map_or(FilterWorkbenchTab::Rules, |mem| {
            FilterWorkbenchTab::from_saved_u8(mem.get_board(ToolId::Filter, game).mode)
        })
    });
    let mut active_tab = use_signal(move || init_tab);
    if *last_game.peek() != game {
        last_game.set(game);
        let restored = view_mem.as_ref().map_or(FilterWorkbenchTab::Rules, |mem| {
            FilterWorkbenchTab::from_saved_u8(mem.get_board(ToolId::Filter, game).mode)
        });
        active_tab.set(restored);
    }
    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            return;
        }
        if let Some(ref mem) = mem_save {
            mem.set_board(
                ToolId::Filter,
                cur_game,
                SavedViewState {
                    mode: Some(active_tab().to_saved_u8()),
                    ..SavedViewState::default()
                },
            );
        }
    }));

    let resolved_league =
        resolve_pinned_filter_league(&leagues, &profile, active_league.as_deref());
    let is_pinned = active_pinned_league(&leagues, &profile).is_some();
    let has_league_mismatch = is_pinned_league_mismatch(
        &leagues,
        &profile,
        resolved_league.as_deref(),
        active_league.as_deref(),
    );
    let league_groups = group_leagues(&leagues, game);
    let target_path = resolve_filter_path(&profile);
    let matching_board =
        board.filter(|b| b.game == game && resolved_league.as_deref() == Some(b.league.as_str()));
    let freshness = matching_board
        .as_deref()
        .map(|b| format_timestamp_freshness(b.fetched_at, Utc::now().timestamp()));
    let is_fail_open =
        matching_board.as_deref().is_some_and(|b| !b.is_fresh) || sync_status.fail_open;
    let area_nudge = area_level.and_then(|lvl| evaluate_filter_area_nudge(game, lvl, &profile));
    let drafts_snap = drafts();
    let has_pending_edits = drafts_snap.has_pending_edits(&profile);
    let first_draft_error = drafts_snap
        .first_error(game, profile.leveling.enabled)
        .map(|(id, msg)| (id, msg.to_owned()));
    let has_draft_errors = first_draft_error.is_some();
    if !has_draft_errors && *sync_blocked.peek() {
        sync_blocked.set(false);
    }

    let profile_for_sync = profile.clone();
    let league_ctx = try_use_context::<LeagueSwitchHandle>();
    let leagues_loading = league_ctx.is_some_and(|h| (h.loading)());
    let leagues_error = league_ctx.and_then(|h| (h.error)());
    let current_tab = active_tab();

    rsx! {
        div {
            class: "flex min-h-0 flex-1 flex-col overflow-y-auto px-6 py-5",
            "data-scroll-restore": "true",

            div { class: "mx-auto flex w-full max-w-[1360px] flex-col gap-4",
                // Inline league-list fetch error alert above FilterHeaderBar
                if connected && let Some(err) = leagues_error {
                    div {
                        class: "flex flex-wrap items-center justify-between gap-2.5 rounded-sm border border-danger-edge bg-raised px-3.5 py-2 text-xs text-danger-text",
                        role: "alert",
                        div { class: "flex min-w-0 flex-1 items-center gap-2",
                            Glyph { kind: GlyphKind::Warn, size: 14, class: "shrink-0".to_owned() }
                            span { class: "min-w-0", "Could not load leagues: {err}" }
                        }
                        div { class: "flex shrink-0 items-center gap-1.5",
                            if let Some(handle) = league_ctx {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| handle.on_retry.call(()),
                                    "Retry"
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| on_open_settings.call(()),
                                "Open Settings"
                            }
                        }
                    }
                }

                // Page header (no eyebrow/kicker; display small-caps title + controls)
                FilterHeaderBar {
                    profile: profile.clone(),
                    active_league: active_league.clone(),
                    resolved_league: resolved_league.clone(),
                    is_pinned,
                    has_mismatch: has_league_mismatch,
                    league_groups,
                    leagues_loading,
                    leagues_failed: league_ctx.is_some_and(|h| (h.error)().is_some()),
                    freshness,
                    syncing,
                    connected,
                    has_pending_edits,
                    has_draft_errors,
                    on_profile_change,
                    on_manual_sync: move |()| {
                        match drafts.write().validate_and_flush_for_sync(&profile_for_sync) {
                            Ok(flushed) => {
                                sync_blocked.set(false);
                                on_manual_sync.call(flushed);
                            }
                            Err((field_id, _)) => {
                                sync_blocked.set(true);
                                on_dismiss_reload_prompt.call(());
                                active_tab.set(tab_for_draft_field(field_id));
                                scroll_and_highlight_control(field_id);
                            }
                        }
                    },
                    on_open_settings,
                }

                // Economy fail-open status and area-level nudge slot below the page heading
                if is_fail_open || area_nudge.is_some() {
                    div { class: "flex shrink-0 flex-wrap items-center gap-2",
                        if is_fail_open {
                            span {
                                class: "inline-flex items-center gap-1.5 rounded-xs border border-warn-edge bg-raised px-2 py-0.5 text-xs font-medium text-warn",
                                title: "Market snapshot is stale or empty; economy Hide rules are disabled.",
                                Glyph { kind: GlyphKind::Warn, size: 12 }
                                span { "Hide rules paused" }
                            }
                        }
                        if let Some(nudge) = area_nudge {
                            {
                                let target = nudge.target;
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "inline-flex min-h-6 cursor-pointer items-center gap-1.5 rounded-xs border border-warn-edge bg-raised px-2 py-1 text-xs font-medium text-warn transition-colors duration-fast hover:bg-hover active:bg-sunken focus-visible:outline-2 focus-visible:outline-focus",
                                        title: "{nudge.tooltip}",
                                        onclick: move |_| {
                                            let (tab, elem_id) = nudge_route_for(target);
                                            if let Some(next_tab) = tab {
                                                active_tab.set(next_tab);
                                            }
                                            scroll_and_highlight_control(elem_id);
                                        },
                                        Glyph { kind: GlyphKind::Warn, size: 12 }
                                        span { "{nudge.label}" }
                                    }
                                }
                            }
                        }
                    }
                }

                // Focused validation notice banner (shown when Sync & Apply is blocked by invalid drafts)
                if sync_blocked()
                    && let Some((err_field_id, err_msg)) = first_draft_error
                {
                    div {
                        class: "flex flex-wrap items-center justify-between gap-2.5 rounded-sm border border-danger-edge bg-raised px-3.5 py-2 text-sm text-danger-text",
                        role: "alert",
                        div { class: "flex items-center gap-2.5",
                            Glyph { kind: GlyphKind::Warn, size: 14, class: "shrink-0".to_owned() }
                            span { "Fix invalid filter values before syncing: {err_msg}" }
                        }
                        button {
                            r#type: "button",
                            class: "inline-action-btn shrink-0",
                            onclick: move |_| {
                                active_tab.set(tab_for_draft_field(err_field_id));
                                scroll_and_highlight_control(err_field_id);
                            },
                            "Focus field"
                        }
                    }
                }

                // Quiet reload prompt banner (ONLY shown on user edit or Sync/Apply)
                if sync_status.show_reload_prompt {
                    div {
                        class: "flex items-center justify-between gap-3 rounded-sm border border-bronze-edge bg-open px-3.5 py-2",
                        role: "status",
                        aria_live: "polite",
                        div { class: "flex items-center gap-2.5 text-sm text-value",
                            Glyph { kind: GlyphKind::Check, size: 14, class: "text-bronze-hi".to_owned() }
                            span { "Filter updated — reload in PoE Options" }
                            if let Some(ts) = sync_status.last_synced_at {
                                span { class: "nums text-xs text-muted",
                                    "{format_local_timestamp(ts, true)}"
                                }
                            }
                        }
                        CloseButton {
                            aria_label: "Dismiss reload prompt".to_owned(),
                            title: Some("Dismiss".to_owned()),
                            onclick: move |_| on_dismiss_reload_prompt.call(()),
                        }
                    }
                }

                // Economy or write error banner with Retry & Settings recovery
                {
                    let p_retry = profile.clone();
                    rsx! {
                        BoardRefreshErrorBanner {
                            error: sync_status.last_error.clone(),
                            on_retry: move |()| on_manual_sync.call(p_retry.clone()),
                            on_dismiss: move |()| on_dismiss_error.call(()),
                            on_open_settings: Some(on_open_settings),
                        }
                    }
                }

                // Compact top setup strip: Strictness, Colour Theme popover, Target File & sync meta
                CoreSetupStrip {
                    profile: profile.clone(),
                    drafts,
                    target_path: target_path.display().to_string(),
                    sync_status: sync_status.clone(),
                    on_profile_change,
                }

                // Split-pane workbench: Settings Tabs (left) + Sticky Live Drop Simulator (right)
                div { class: "grid grid-cols-1 items-start gap-4 xl:grid-cols-12",
                    div { class: "flex flex-col gap-3 xl:col-span-7",
                        {
                            let filter_tabs: Vec<TabItem> = FilterWorkbenchTab::ALL
                                .into_iter()
                                .map(|tab| {
                                    let selected = current_tab == tab;
                                    let leveling_on = tab == FilterWorkbenchTab::Leveling
                                        && profile.leveling.enabled;
                                    let tab_label = if leveling_on {
                                        "Leveling · On"
                                    } else {
                                        tab.label()
                                    };
                                    let item =
                                        TabItem::new(tab.label().to_ascii_lowercase(), tab_label);
                                    if leveling_on && !selected {
                                        item.with_class("text-bronze-hi")
                                    } else {
                                        item
                                    }
                                })
                                .collect();
                            rsx! {
                                SegmentedTablist {
                                    id_prefix: "filter-sections".to_owned(),
                                    aria_label: "Loot filter sections".to_owned(),
                                    class: "w-full".to_owned(),
                                    tab_class: "flex-1".to_owned(),
                                    tabs: filter_tabs,
                                    active_key: current_tab.label().to_ascii_lowercase(),
                                    on_select: move |key: String| {
                                        if let Some(tab) = FilterWorkbenchTab::ALL
                                            .into_iter()
                                            .find(|t| t.label().eq_ignore_ascii_case(&key))
                                        {
                                            active_tab.set(tab);
                                        }
                                    },
                                }
                            }
                        }

                        match current_tab {
                            FilterWorkbenchTab::Rules => rsx! {
                                RulesSettingsCard {
                                    game,
                                    profile: profile.clone(),
                                    drafts,
                                    on_profile_change,
                                }
                            },
                            FilterWorkbenchTab::Categories => rsx! {
                                CategoryMatrixSection {
                                    game,
                                    profile: profile.clone(),
                                    on_profile_change,
                                }
                            },
                            FilterWorkbenchTab::Leveling => rsx! {
                                LevelingSection {
                                    game,
                                    profile: profile.clone(),
                                    drafts,
                                    on_profile_change,
                                }
                            },
                            FilterWorkbenchTab::Pins => rsx! {
                                ManualPinsSection {
                                    profile: profile.clone(),
                                    board: matching_board.clone(),
                                    connected,
                                    syncing,
                                    on_profile_change,
                                }
                            },
                        }
                    }

                    div { class: "xl:sticky xl:top-0 xl:col-span-5",
                        FilterDropSimulator {
                            game,
                            profile,
                            board: matching_board,
                            area_level,
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum FilterWorkbenchTab {
    #[default]
    Rules,
    Categories,
    Leveling,
    Pins,
}

impl FilterWorkbenchTab {
    const ALL: [Self; 4] = [Self::Rules, Self::Categories, Self::Leveling, Self::Pins];

    const fn label(self) -> &'static str {
        match self {
            Self::Rules => "Rules",
            Self::Categories => "Categories",
            Self::Leveling => "Leveling",
            Self::Pins => "Pins",
        }
    }

    const fn from_saved_u8(code: Option<u8>) -> Self {
        match code {
            Some(1) => Self::Categories,
            Some(2) => Self::Leveling,
            Some(3) => Self::Pins,
            _ => Self::Rules,
        }
    }

    const fn to_saved_u8(self) -> u8 {
        match self {
            Self::Rules => 0,
            Self::Categories => 1,
            Self::Leveling => 2,
            Self::Pins => 3,
        }
    }
}

const fn nudge_route_for(target: FilterNudgeTarget) -> (Option<FilterWorkbenchTab>, &'static str) {
    match target {
        FilterNudgeTarget::Strictness => (None, "filter-strictness-control"),
        FilterNudgeTarget::Leveling => {
            (Some(FilterWorkbenchTab::Leveling), "filter-leveling-toggle")
        }
        FilterNudgeTarget::MinMapTier => {
            (Some(FilterWorkbenchTab::Rules), "filter-poe1-min-map-tier")
        }
        FilterNudgeTarget::CraftingBases => (
            Some(FilterWorkbenchTab::Rules),
            "filter-poe1-crafting-bases",
        ),
        FilterNudgeTarget::MinWaystoneTier => (
            Some(FilterWorkbenchTab::Rules),
            "filter-poe2-min-waystone-tier",
        ),
        FilterNudgeTarget::CleanCraftingBases => (
            Some(FilterWorkbenchTab::Rules),
            "filter-poe2-crafting-bases",
        ),
    }
}

fn tab_for_draft_field(field_id: &str) -> FilterWorkbenchTab {
    if field_id == "filter-socket-colours" {
        FilterWorkbenchTab::Leveling
    } else {
        FilterWorkbenchTab::Rules
    }
}

fn scroll_and_highlight_control(element_id: &str) {
    let id_json = serde_json::to_string(element_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r#"(function(id) {{
            var run = function() {{
                var el = document.getElementById(id);
                if (!el) return;
                var reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
                el.scrollIntoView({{ behavior: reduced ? 'auto' : 'smooth', block: 'center' }});
                if (el.__nudgeFlashTimer) {{
                    clearTimeout(el.__nudgeFlashTimer);
                }}
                el.classList.remove('filter-nudge-flash');
                void el.offsetWidth;
                el.classList.add('filter-nudge-flash');
                el.__nudgeFlashTimer = setTimeout(function() {{
                    el.classList.remove('filter-nudge-flash');
                    el.__nudgeFlashTimer = null;
                }}, 1600);
                var focusable = el.matches('button, input, select, [tabindex]')
                    ? el
                    : el.querySelector('button[role="switch"], select, input, button');
                if (focusable) focusable.focus({{ preventScroll: true }});
            }};
            requestAnimationFrame(function() {{ requestAnimationFrame(run); }});
        }})({id_json});"#
    ));
}

#[component]
fn FilterHeaderBar(
    profile: FilterProfile,
    active_league: Option<String>,
    resolved_league: Option<String>,
    is_pinned: bool,
    has_mismatch: bool,
    league_groups: Vec<crate::format::LeagueGroup>,
    leagues_loading: bool,
    leagues_failed: bool,
    freshness: Option<crate::format::Freshness>,
    syncing: bool,
    connected: bool,
    has_pending_edits: bool,
    has_draft_errors: bool,
    on_profile_change: EventHandler<FilterProfile>,
    on_manual_sync: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let leagues_empty = league_groups.is_empty();
    let sync_btn = filter_sync_button_spec(syncing, has_pending_edits, has_draft_errors);
    let profile_for_pin = profile.clone();
    let profile_for_unpin = profile.clone();
    let profile_for_league = profile;
    let resolved_for_pin = resolved_league.clone();
    let active_for_pin = active_league.clone();
    let follow_active_title = active_league.as_deref().map_or_else(
        || "Unpin and follow the active title-bar league".to_owned(),
        |act| format!("Unpin and follow {act}"),
    );
    let mismatch_title = active_league.as_deref().map_or_else(
        || "Pinned filter league differs from the active league".to_owned(),
        |act| format!("Filter is pinned separately from active league ({act})"),
    );

    rsx! {
        div { class: "flex flex-wrap items-center justify-between gap-3",
            div { class: "flex flex-wrap items-center gap-3",
                h1 { class: "title-page",
                    "Filter"
                }
                if let Some(fresh) = freshness {
                    FreshnessNote { freshness: fresh, source: "Economy".to_owned() }
                }
            }

            div { class: "flex flex-wrap items-center gap-2.5",
                if connected {
                    if is_pinned {
                        div { class: "flex flex-wrap items-center gap-2",
                            if has_mismatch {
                                span {
                                    id: "filter-league-mismatch",
                                    class: "inline-flex items-center gap-1.5 rounded-xs border border-warn-edge bg-warn-tint px-2 py-1 text-xs font-medium text-warn",
                                    role: "status",
                                    title: "{mismatch_title}",
                                    Glyph { kind: GlyphKind::Warn, size: 12 }
                                    span { "Pinned mismatch" }
                                }
                            }
                            label {
                                r#for: "filter-pinned-league",
                                class: "label-sc inline-flex items-center gap-1 whitespace-nowrap",
                                Glyph { kind: GlyphKind::Pin, size: 11, class: "text-faint".to_owned() }
                                span { "Pinned" }
                            }
                            div { class: "relative",
                                select {
                                    id: "filter-pinned-league",
                                    class: if has_mismatch {
                                        "field field-select h-9 min-w-[160px] border-warn-edge text-sm"
                                    } else {
                                        "field field-select h-9 min-w-[160px] text-sm"
                                    },
                                    disabled: leagues_empty,
                                    value: resolved_league.clone().unwrap_or_default(),
                                    onchange: move |ev| {
                                        let picked = ev.value();
                                        if !picked.is_empty() {
                                            let mut next = profile_for_league.clone();
                                            next.pinned_league = Some(picked);
                                            on_profile_change.call(next);
                                        }
                                    },
                                    if leagues_empty {
                                        option { value: "",
                                            if leagues_loading {
                                                "Loading leagues…"
                                            } else if leagues_failed {
                                                "Failed to load"
                                            } else {
                                                "No leagues"
                                            }
                                        }
                                    } else {
                                        for group in league_groups {
                                            optgroup { label: "{group.label}",
                                                for item in group.leagues {
                                                    option {
                                                        value: "{item.name}",
                                                        selected: resolved_league.as_deref() == Some(item.name.as_str()),
                                                        "{item.name}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                                    Glyph { kind: GlyphKind::ChevronDown, size: 13 }
                                }
                            }
                            button {
                                id: "filter-follow-active-btn",
                                r#type: "button",
                                class: "btn-ghost btn-sm whitespace-nowrap",
                                title: "{follow_active_title}",
                                onclick: move |_| {
                                    let mut next = profile_for_unpin.clone();
                                    next.pinned_league = None;
                                    on_profile_change.call(next);
                                },
                                "Follow active"
                            }
                        }
                    } else {
                        div { class: "flex items-center gap-2",
                            if let Some(ref league_name) = resolved_league {
                                span {
                                    id: "filter-following-league",
                                    class: "inline-flex items-center gap-1.5 text-xs text-muted",
                                    title: "Loot filter automatically follows the active league selected in the title bar",
                                    span { class: "label-sc text-faint", "Following" }
                                    span { class: "text-body", "{league_name}" }
                                }
                            }
                            button {
                                id: "filter-pin-league-btn",
                                r#type: "button",
                                class: "btn-ghost btn-sm inline-flex items-center gap-1.5 whitespace-nowrap",
                                disabled: leagues_empty && resolved_league.is_none(),
                                title: "Pin this loot filter to a specific league independently of the title bar",
                                onclick: move |_| {
                                    let target = resolved_for_pin
                                        .clone()
                                        .or_else(|| active_for_pin.clone());
                                    if let Some(league) = target {
                                        let mut next = profile_for_pin.clone();
                                        next.pinned_league = Some(league);
                                        on_profile_change.call(next);
                                    }
                                },
                                Glyph { kind: GlyphKind::Pin, size: 12, class: "text-faint".to_owned() }
                                span { "Pin league" }
                            }
                        }
                    }

                    button {
                        id: "filter-resync-btn",
                        r#type: "button",
                        class: "{sync_btn.class_name}",
                        disabled: syncing || resolved_league.is_none(),
                        aria_disabled: has_draft_errors.then_some("true"),
                        title: "{sync_btn.tooltip}",
                        onclick: move |_| on_manual_sync.call(()),
                        Glyph { kind: GlyphKind::Refresh, size: 14 }
                        span { "{sync_btn.label}" }
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn-bronze",
                        onclick: move |_| on_open_settings.call(()),
                        Glyph { kind: GlyphKind::Settings, size: 14 }
                        span { "Connect Server" }
                    }
                }
            }
        }
    }
}

/// Semantic sub-groups for loot filter colour themes in the theme picker popover.
const FILTER_THEME_GROUPS: &[(&str, &[FilterTheme])] = &[
    (
        "Classic & Atlas",
        &[
            FilterTheme::WraeclastClassic,
            FilterTheme::ExarchEater,
            FilterTheme::BreachDelirium,
        ],
    ),
    (
        "Studio Palettes",
        &[FilterTheme::Pastel, FilterTheme::Kanagawa],
    ),
];

#[component]
fn CoreSetupStrip(
    profile: FilterProfile,
    mut drafts: Signal<FilterDraftState>,
    target_path: String,
    sync_status: FilterSyncStatus,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let mut theme_open = use_signal(|| false);
    let theme_phase = use_presence(theme_open(), DEFAULT_EXIT_MS);
    let mut theme_was_open = use_signal(|| false);
    use_effect(move || {
        let open = theme_open();
        let prev = *theme_was_open.peek();
        if open != prev {
            theme_was_open.set(open);
            if open {
                capture_focus_and_focus_container("filter-theme-panel", "filter-theme-panel");
                activate_modal_focus_guard("filter-theme-panel");
                position_fixed_popover("filter-theme-btn", "filter-theme-panel");
            } else {
                deactivate_modal_focus_guard("filter-theme-panel");
                restore_focus_slot("filter-theme-panel", "filter-theme-panel");
            }
        }
    });
    use_drop(move || {
        if *theme_was_open.peek() {
            deactivate_modal_focus_guard("filter-theme-panel");
            restore_focus_slot("filter-theme-panel", "filter-theme-panel");
        }
    });

    let mut editing_dir = use_signal(|| false);
    let mut restore_folder_focus = use_signal(|| false);
    let mut dir_draft = use_signal(|| profile.output_dir_override.clone().unwrap_or_default());
    let mut dir_error = use_signal(|| Option::<String>::None);

    let active_pal = palette(profile.theme);
    let profile_for_strict = profile.clone();
    let profile_for_theme = profile.clone();
    let profile_for_dir = profile.clone();
    let profile_for_dir_apply = profile.clone();
    let profile_for_reset = profile;

    let apply_dir = move || {
        let mut next = profile_for_dir_apply.clone();
        match validate_custom_output_dir(&dir_draft()) {
            Ok(override_path) => {
                dir_error.set(None);
                next.output_dir_override = override_path;
                restore_folder_focus.set(true);
                editing_dir.set(false);
                on_profile_change.call(next);
            }
            Err(err) => {
                dir_error.set(Some(err));
            }
        }
    };
    let mut apply_dir_key = apply_dir.clone();
    let mut apply_dir_btn = apply_dir;

    rsx! {
        section { class: "panel-card flex flex-col gap-3 px-4 py-3",
            // Row 1: Strictness presets + Compact Colour Theme swatch popover
            div { class: "flex flex-wrap items-center justify-between gap-3",
                div {
                    id: "filter-strictness-control",
                    class: "flex flex-wrap items-center gap-2.5",
                    span { class: "label-sc shrink-0", "Strictness" }
                    div { class: "seg", role: "group", aria_label: "Strictness preset",
                        for preset in FilterStrictness::ALL {
                            {
                                let active = profile_for_strict.strictness == preset;
                                let p_clone = profile_for_strict.clone();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "seg-btn whitespace-nowrap",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            let mut next = p_clone.clone();
                                            next.apply_preset(preset);
                                            drafts.write().reset_thresholds_from(&next);
                                            on_profile_change.call(next);
                                        },
                                        "{preset.label()}"
                                    }
                                }
                            }
                        }
                    }
                }

                // Compact Colour Theme swatch popover
                div {
                    class: if theme_open() {
                        "relative z-[var(--z-local-popover)] flex shrink-0 items-center gap-2"
                    } else {
                        "relative flex shrink-0 items-center gap-2"
                    },
                    "data-modal-exempt": "true",
                    span { class: "label-sc shrink-0", "Theme" }
                    button {
                        id: "filter-theme-btn",
                        r#type: "button",
                        class: "btn-ghost btn-sm flex items-center gap-2",
                        aria_haspopup: "dialog",
                        aria_expanded: theme_open().to_string(),
                        aria_controls: "filter-theme-panel",
                        onclick: move |_| theme_open.toggle(),
                        onkeydown: move |ev| {
                            if ev.key() == Key::Escape && *theme_open.peek() {
                                ev.stop_propagation();
                                theme_open.set(false);
                            }
                        },
                        span { class: "inline-flex items-center gap-0.5", aria_hidden: "true",
                            span {
                                class: "inline-block h-3 w-2.5 rounded-[2px]",
                                style: "background-color: {active_pal.currency.s.background.to_hex()}; border: 1px solid {active_pal.currency.s.text.to_hex()};",
                            }
                            span {
                                class: "inline-block h-3 w-2.5 rounded-[2px]",
                                style: "background-color: {active_pal.uniques.a.background.to_hex()};",
                            }
                            span {
                                class: "inline-block h-3 w-2.5 rounded-[2px]",
                                style: "background-color: {active_pal.maps.b.background.to_hex()}; border: 1px solid {active_pal.maps.b.text.to_hex()};",
                            }
                        }
                        span { class: "text-value", "{profile_for_theme.theme.label()}" }
                        Glyph { kind: GlyphKind::ChevronDown, size: 12, class: "text-faint".to_owned() }
                    }
                }

                if theme_open() {
                    div {
                        class: "fixed inset-0 z-[var(--z-local-scrim)]",
                        "data-modal-scrim": "true",
                        aria_hidden: "true",
                        onclick: move |_| theme_open.set(false),
                    }
                }

                if theme_phase.is_mounted() {
                    div {
                        id: "filter-theme-panel",
                        role: "dialog",
                        aria_modal: "true",
                        aria_label: "Colour theme",
                        tabindex: "-1",
                        class: "filters-popover filters-popover-fixed w-[264px] overflow-y-auto p-1.5 space-y-2 focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-focus",
                        "data-state": theme_phase.data_state(),
                        aria_hidden: if theme_phase.is_exiting() { Some("true") } else { None },
                        "inert": theme_phase.is_exiting().then_some(""),
                        onkeydown: move |ev| {
                            if ev.key() == Key::Escape && *theme_open.peek() {
                                ev.stop_propagation();
                                theme_open.set(false);
                            }
                        },
                        for (g_idx, &(heading, themes)) in FILTER_THEME_GROUPS.iter().enumerate() {
                            div {
                                key: "{heading}",
                                class: if g_idx > 0 {
                                    "space-y-0.5 border-t border-line pt-2"
                                } else {
                                    "space-y-0.5"
                                },
                                div { class: "label-sc px-2.5 pb-0.5 text-faint", "{heading}" }
                                for &theme in themes {
                                    {
                                        let active = profile_for_theme.theme == theme;
                                        let pal = palette(theme);
                                        let p_clone = profile_for_theme.clone();
                                        rsx! {
                                            button {
                                                key: "{theme.label()}",
                                                r#type: "button",
                                                aria_pressed: active.to_string(),
                                                class: if active {
                                                    "flex w-full cursor-pointer items-center justify-between gap-2 rounded-xs bg-open px-2.5 py-2 text-left text-xs font-medium text-value transition-colors duration-fast"
                                                } else {
                                                    "flex w-full cursor-pointer items-center justify-between gap-2 rounded-xs px-2.5 py-2 text-left text-xs font-medium text-body transition-colors duration-fast hover:bg-hover"
                                                },
                                                onclick: move |_| {
                                                    let mut next = p_clone.clone();
                                                    next.theme = theme;
                                                    theme_open.set(false);
                                                    on_profile_change.call(next);
                                                },
                                                div { class: "flex items-center gap-2.5 min-w-0",
                                                    span { class: "inline-flex shrink-0 items-center gap-0.5", aria_hidden: "true",
                                                        span {
                                                            class: "inline-block h-3.5 w-3 rounded-[2px]",
                                                            style: "background-color: {pal.currency.s.background.to_hex()}; border: 1px solid {pal.currency.s.text.to_hex()};",
                                                        }
                                                        span {
                                                            class: "inline-block h-3.5 w-3 rounded-[2px]",
                                                            style: "background-color: {pal.uniques.a.background.to_hex()};",
                                                        }
                                                        span {
                                                            class: "inline-block h-3.5 w-3 rounded-[2px]",
                                                            style: "background-color: {pal.maps.b.background.to_hex()}; border: 1px solid {pal.maps.b.text.to_hex()};",
                                                        }
                                                        span {
                                                            class: "inline-block h-3.5 w-3 rounded-[2px]",
                                                            style: "background-color: {pal.mats.c.background.to_hex()}; border: 1px solid {pal.mats.c.text.to_hex()};",
                                                        }
                                                    }
                                                    span { class: "truncate", "{theme.label()}" }
                                                }
                                                if active {
                                                    Glyph { kind: GlyphKind::Check, size: 13, class: "shrink-0 text-bronze-hi".to_owned() }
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

            // Row 2: Output path & sync status strip
            div { class: "flex flex-wrap items-center justify-between gap-2 border-t border-line pt-2.5",
                div { class: "flex min-w-0 flex-1 flex-wrap items-center gap-2",
                    if !editing_dir() {
                        span { class: "label-sc shrink-0", "Target File" }
                        span {
                            class: "min-w-0 truncate rounded-xs border border-line bg-sunken px-2 py-1 font-mono text-[12px] leading-4 text-body",
                            title: "{target_path}",
                            "{target_path}"
                        }
                        button {
                            id: "filter-folder-btn",
                            r#type: "button",
                            class: "inline-action-btn shrink-0",
                            onmounted: move |_| {
                                if *restore_folder_focus.peek() {
                                    restore_folder_focus.set(false);
                                    focus_dom_field("filter-folder-btn");
                                }
                            },
                            onclick: move |_| {
                                dir_error.set(None);
                                dir_draft.set(
                                    profile_for_dir
                                        .output_dir_override
                                        .clone()
                                        .unwrap_or_default(),
                                );
                                editing_dir.set(true);
                            },
                            "Folder"
                        }
                        if profile_for_reset.output_dir_override.is_some() {
                            button {
                                r#type: "button",
                                class: "inline-action-btn shrink-0",
                                onclick: move |_| {
                                    dir_error.set(None);
                                    let mut next = profile_for_reset.clone();
                                    next.output_dir_override = None;
                                    on_profile_change.call(next);
                                },
                                "Reset"
                            }
                        }
                    } else {
                        {
                            let cur_dir_error = dir_error();
                            let dir_has_error = cur_dir_error.is_some();
                            rsx! {
                                label { r#for: "filter-output-dir", class: "label-sc shrink-0", "Target File" }
                                input {
                                    id: "filter-output-dir",
                                    r#type: "text",
                                    autofocus: true,
                                    aria_invalid: dir_has_error.to_string(),
                                    aria_describedby: dir_has_error.then_some(FILTER_OUTPUT_DIR_ERR_ID),
                                    class: if dir_has_error {
                                        "field field-sm field-error w-full min-w-0 font-mono sm:w-auto sm:min-w-[220px] sm:flex-1"
                                    } else {
                                        "field field-sm w-full min-w-0 font-mono sm:w-auto sm:min-w-[220px] sm:flex-1"
                                    },
                                    placeholder: "Custom folder path (leave blank for default)",
                                    value: "{dir_draft}",
                                    onmounted: move |_| focus_dom_field("filter-output-dir"),
                                    oninput: move |ev| {
                                        dir_error.set(None);
                                        dir_draft.set(ev.value());
                                    },
                                    onkeydown: move |ev| match ev.key() {
                                        Key::Enter => {
                                            ev.stop_propagation();
                                            apply_dir_key();
                                        }
                                        Key::Escape => {
                                            ev.stop_propagation();
                                            dir_error.set(None);
                                            restore_folder_focus.set(true);
                                            editing_dir.set(false);
                                        }
                                        _ => {}
                                    },
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-bronze btn-sm",
                                    onclick: move |_| apply_dir_btn(),
                                    "Apply"
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        dir_error.set(None);
                                        restore_folder_focus.set(true);
                                        editing_dir.set(false);
                                    },
                                    "Cancel"
                                }
                                if let Some(err) = cur_dir_error {
                                    div {
                                        id: "{FILTER_OUTPUT_DIR_ERR_ID}",
                                        role: "alert",
                                        class: "flex w-full items-center gap-1.5 text-xs text-danger-text",
                                        Glyph { kind: GlyphKind::Warn, size: 13 }
                                        span { "{err}" }
                                    }
                                }
                            }
                        }
                    }
                }

                div { class: "flex shrink-0 items-center gap-3 text-xs text-muted",
                    if let Some(league) = sync_status.last_league.as_deref() {
                        span { class: "text-body", "{league}" }
                    }
                    if let Some(count) = sync_status.last_rule_count {
                        span { class: "nums text-body", "{count} rules" }
                    }
                    if let Some(ts) = sync_status.last_synced_at {
                        span { class: "nums",
                            "Synced {format_local_timestamp(ts, true)}"
                        }
                    } else {
                        span { "Not synced yet" }
                    }
                }
            }
        }
    }
}

#[component]
fn ThresholdInputsRow(
    profile: FilterProfile,
    mut drafts: Signal<FilterDraftState>,
    a_unit: &'static str,
    base_unit: &'static str,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let snap = drafts();
    let p_s_commit = profile.clone();
    let p_s_revert = profile.clone();
    let p_a_commit = profile.clone();
    let p_a_revert = profile.clone();
    let p_b_commit = profile.clone();
    let p_b_revert = profile.clone();
    let p_h_commit = profile.clone();
    let p_h_revert = profile;

    rsx! {
        div { class: "grid grid-cols-2 gap-3 md:grid-cols-4",
            ThresholdField {
                id: CutoffField::S.element_id(),
                error_id: CutoffField::S.error_id(),
                label: "S · Tink",
                tip: market_jargon_tip("S · Tink"),
                unit: "div",
                value: snap.s_draft,
                error: snap.s_err,
                on_input: move |v| drafts.write().set_cutoff_draft(CutoffField::S, v),
                on_commit: move |()| {
                    if let Some(next) = drafts.write().commit_cutoff(CutoffField::S, &p_s_commit) {
                        on_profile_change.call(next);
                    }
                },
                on_revert: move |()| drafts.write().revert_cutoff(CutoffField::S, &p_s_revert),
            }
            ThresholdField {
                id: CutoffField::A.element_id(),
                error_id: CutoffField::A.error_id(),
                label: "A · High",
                unit: a_unit,
                value: snap.a_draft,
                error: snap.a_err,
                on_input: move |v| drafts.write().set_cutoff_draft(CutoffField::A, v),
                on_commit: move |()| {
                    if let Some(next) = drafts.write().commit_cutoff(CutoffField::A, &p_a_commit) {
                        on_profile_change.call(next);
                    }
                },
                on_revert: move |()| drafts.write().revert_cutoff(CutoffField::A, &p_a_revert),
            }
            ThresholdField {
                id: CutoffField::B.element_id(),
                error_id: CutoffField::B.error_id(),
                label: "B · Mid",
                unit: base_unit,
                value: snap.b_draft,
                error: snap.b_err,
                on_input: move |v| drafts.write().set_cutoff_draft(CutoffField::B, v),
                on_commit: move |()| {
                    if let Some(next) = drafts.write().commit_cutoff(CutoffField::B, &p_b_commit) {
                        on_profile_change.call(next);
                    }
                },
                on_revert: move |()| drafts.write().revert_cutoff(CutoffField::B, &p_b_revert),
            }
            ThresholdField {
                id: CutoffField::Hide.element_id(),
                error_id: CutoffField::Hide.error_id(),
                label: "Hide Below",
                unit: base_unit,
                value: snap.h_draft,
                error: snap.h_err,
                on_input: move |v| drafts.write().set_cutoff_draft(CutoffField::Hide, v),
                on_commit: move |()| {
                    if let Some(next) = drafts.write().commit_cutoff(CutoffField::Hide, &p_h_commit) {
                        on_profile_change.call(next);
                    }
                },
                on_revert: move |()| drafts.write().revert_cutoff(CutoffField::Hide, &p_h_revert),
            }
        }
    }
}

#[component]
fn ThresholdField(
    id: &'static str,
    error_id: &'static str,
    label: &'static str,
    #[props(default = None)] tip: Option<&'static str>,
    unit: &'static str,
    value: String,
    error: Option<String>,
    on_input: EventHandler<String>,
    on_commit: EventHandler<()>,
    on_revert: EventHandler<()>,
) -> Element {
    let has_error = error.is_some();
    rsx! {
        div { class: "flex flex-col gap-1",
            div { class: "inline-flex items-center gap-1",
                label { r#for: "{id}", class: "label-sc", "{label}" }
                if let Some(detail) = tip {
                    Tip {
                        label: format!("About {label}"),
                        detail: detail.to_owned(),
                        icon: Some(GlyphKind::Info),
                    }
                }
            }
            div {
                class: if has_error {
                    "field field-error flex items-center gap-2 focus-within:outline-2 focus-within:outline-offset-[1px] focus-within:outline-focus"
                } else {
                    "field flex items-center gap-2 focus-within:outline-2 focus-within:outline-offset-[1px] focus-within:outline-focus"
                },
                input {
                    id: "{id}",
                    r#type: "text",
                    inputmode: "decimal",
                    aria_invalid: has_error.to_string(),
                    aria_describedby: has_error.then_some(error_id),
                    class: "nums min-w-0 flex-1 bg-transparent text-right text-value focus:outline-none",
                    value: "{value}",
                    oninput: move |ev| on_input.call(ev.value()),
                    onblur: move |_| on_commit.call(()),
                    onkeydown: move |ev| match ev.key() {
                        Key::Enter => on_commit.call(()),
                        Key::Escape => {
                            ev.stop_propagation();
                            on_revert.call(());
                        }
                        _ => {}
                    },
                }
                span { class: "shrink-0 text-xs font-medium text-muted",
                    "{unit}"
                }
            }
            FieldErrorBanner { id: Some(error_id.to_owned()), error }
        }
    }
}

#[component]
fn RulesSettingsCard(
    game: Game,
    profile: FilterProfile,
    drafts: Signal<FilterDraftState>,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let base_unit = if game == Game::Poe1 { "c" } else { "ex" };
    let a_unit = if game == Game::Poe1 { "c" } else { "div" };

    rsx! {
        section { class: "panel-card flex flex-col overflow-hidden",
            // Section 1: Value Cutoffs
            div { class: "border-b border-line px-4 py-3.5",
                div { class: "mb-2.5",
                    span { class: "label-sc", "Value Cutoffs" }
                }
                ThresholdInputsRow {
                    profile: profile.clone(),
                    drafts,
                    a_unit,
                    base_unit,
                    on_profile_change,
                }
            }

            // Section 2: Market & Drops (horizontal hairline rows)
            div { class: "border-b border-line",
                div { class: "border-b border-hairline-row bg-elevated/40 px-4 py-2",
                    span { class: "label-sc", "Market & Drops" }
                }
                MarketDropsRows {
                    game,
                    profile: profile.clone(),
                    drafts,
                    on_profile_change,
                }
            }

            // Section 3: Game-Specific Endgame Rules
            div {
                div { class: "border-b border-hairline-row bg-elevated/40 px-4 py-2",
                    span { class: "label-sc",
                        if game == Game::Poe1 { "PoE 1 Endgame" } else { "PoE 2 Endgame" }
                    }
                }
                if game == Game::Poe1 {
                    Poe1EndgameRows {
                        profile,
                        on_profile_change,
                    }
                } else {
                    Poe2EndgameRows {
                        profile,
                        on_profile_change,
                    }
                }
            }
        }
    }
}

#[component]
fn MarketDropsRows(
    game: Game,
    profile: FilterProfile,
    mut drafts: Signal<FilterDraftState>,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let snap = drafts();
    let gold_has_error = snap.gold_err.is_some();

    let p_thin = profile.clone();
    let p_cx = profile.clone();
    let p_scroll = profile.clone();
    let p_gold_blur = profile.clone();
    let p_gold_key = profile.clone();
    let p_gold_revert = profile.clone();
    let p_rare = profile.clone();

    rsx! {
        div { class: "flex flex-col",
            div { class: "filter-setting-row",
                span { class: "filter-setting-label",
                    Tip {
                        label: "Protect low-volume items".to_owned(),
                        detail: "Keep thinly traded items with few listings from being auto-hidden.".to_owned(),
                    }
                }
                SwitchToggle {
                    label: String::new(),
                    aria_label: Some("Protect low-volume items".to_owned()),
                    checked: profile.thin_listing_guard,
                    onchange: move |v| {
                        let mut next = p_thin.clone();
                        next.thin_listing_guard = v;
                        on_profile_change.call(next);
                    },
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label",
                    Tip {
                        label: "Use Currency Exchange prices".to_owned(),
                        detail: "Prefer live Currency Exchange trade prices over poe.ninja estimates when available.".to_owned(),
                    }
                }
                SwitchToggle {
                    label: String::new(),
                    aria_label: Some("Use Currency Exchange prices".to_owned()),
                    checked: profile.cx_liquidity_weighting,
                    onchange: move |v| {
                        let mut next = p_cx.clone();
                        next.cx_liquidity_weighting = v;
                        on_profile_change.call(next);
                    },
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "Scrolls" }
                div { class: "seg", role: "group", aria_label: "Scrolls handling",
                    for mode in ScrollMode::ALL {
                        {
                            let active = profile.scrolls == mode;
                            let pc = p_scroll.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.scrolls = mode;
                                        on_profile_change.call(next);
                                    },
                                    "{mode.label()}"
                                }
                            }
                        }
                    }
                }
            }

            div { class: "filter-setting-row",
                label { r#for: "filter-min-gold", class: "filter-setting-label", "Min Gold Stack" }
                div { class: "flex flex-col items-end gap-1",
                    input {
                        id: "filter-min-gold",
                        r#type: "text",
                        inputmode: "numeric",
                        aria_invalid: gold_has_error.to_string(),
                        aria_describedby: gold_has_error.then_some("filter-min-gold-err"),
                        class: if gold_has_error {
                            "field field-sm field-error nums w-28 text-right"
                        } else {
                            "field field-sm nums w-28 text-right"
                        },
                        value: "{snap.gold_draft}",
                        oninput: move |ev| drafts.write().set_gold_draft(ev.value()),
                        onblur: move |_| {
                            if let Some(next) = drafts.write().commit_gold(&p_gold_blur) {
                                on_profile_change.call(next);
                            }
                        },
                        onkeydown: move |ev| match ev.key() {
                            Key::Enter => {
                                if let Some(next) = drafts.write().commit_gold(&p_gold_key) {
                                    on_profile_change.call(next);
                                }
                            }
                            Key::Escape => {
                                ev.stop_propagation();
                                drafts.write().revert_gold(&p_gold_revert);
                            }
                            _ => {}
                        },
                    }
                    FieldErrorBanner {
                        id: Some("filter-min-gold-err".to_owned()),
                        error: snap.gold_err,
                    }
                }
            }

            div { class: "filter-setting-row",
                div { class: "inline-flex items-center gap-1.5",
                    label {
                        r#for: "filter-plain-rares",
                        class: "filter-setting-label",
                        "Plain Rares"
                    }
                    Tip {
                        label: "About Plain Rares".to_owned(),
                        detail: profile.plain_rares.tooltip_for(game).to_owned(),
                        icon: Some(GlyphKind::Info),
                    }
                }
                div { class: "relative w-full sm:w-[236px]",
                    select {
                        id: "filter-plain-rares",
                        class: "field field-sm field-select w-full",
                        value: "{profile.plain_rares.slug()}",
                        onchange: move |ev| {
                            if let Some(mode) = PlainRareMode::from_slug(&ev.value()) {
                                let mut next = p_rare.clone();
                                next.plain_rares = mode;
                                on_profile_change.call(next);
                            }
                        },
                        for mode in PlainRareMode::ALL {
                            option {
                                value: "{mode.slug()}",
                                selected: profile.plain_rares == mode,
                                "{mode.label_for(game)}"
                            }
                        }
                    }
                    span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                        Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                    }
                }
            }
        }
    }
}

#[component]
fn Poe1EndgameRows(
    profile: FilterProfile,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let p_map = profile.clone();
    let p_6s = profile.clone();
    let p_rgb = profile.clone();
    let p_craft = profile.clone();
    let p_strands = profile.clone();

    let map_options: [(&str, u8, bool); 4] = [
        ("T1+", 1, false),
        ("T14+", 14, false),
        ("T16+", 16, false),
        ("T17 / 8-Mod", 16, true),
    ];
    let strand_options: [(&str, u8); 5] = [
        ("Off", 0),
        ("Any", 1),
        ("50+", 50),
        ("70+", 70),
        ("80+", 80),
    ];

    rsx! {
        div { class: "flex flex-col",
            div { id: "filter-poe1-min-map-tier", class: "filter-setting-row",
                span { class: "filter-setting-label", "Min Map Tier" }
                div { class: "seg", role: "group", aria_label: "Minimum map tier",
                    for (label, tier, uber_only) in map_options {
                        {
                            let active = profile.poe1.min_map_tier == tier
                                && profile.poe1.t17_and_8mod_only == uber_only;
                            let pc = p_map.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe1.min_map_tier = tier;
                                        next.poe1.t17_and_8mod_only = uber_only;
                                        on_profile_change.call(next);
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }

            div { id: "filter-poe1-crafting-bases", class: "filter-setting-row",
                div { class: "inline-flex items-center gap-1.5",
                    label { r#for: "filter-poe1-crafting-bases-select", class: "filter-setting-label",
                        "Crafting Bases"
                    }
                    Tip {
                        label: "About Crafting Bases".to_owned(),
                        detail: "86+ Priced shows B-tier and above ilvl 86+ bases; 86+ A/S Only keeps only top A and S tier bases.".to_owned(),
                        icon: Some(GlyphKind::Info),
                    }
                }
                div { class: "relative w-full sm:w-[236px]",
                    select {
                        id: "filter-poe1-crafting-bases-select",
                        class: "field field-sm field-select w-full",
                        value: "{profile.poe1.crafting_bases.slug()}",
                        onchange: move |ev| {
                            if let Some(mode) = Poe1CraftingBaseMode::from_slug(&ev.value()) {
                                let mut next = p_craft.clone();
                                next.poe1.crafting_bases = mode;
                                on_profile_change.call(next);
                            }
                        },
                        for mode in Poe1CraftingBaseMode::ALL {
                            option {
                                value: "{mode.slug()}",
                                selected: profile.poe1.crafting_bases == mode,
                                "{mode.label()}"
                            }
                        }
                    }
                    span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                        Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                    }
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label",
                    Tip {
                        label: "Memory Strands".to_owned(),
                        detail: market_jargon_tip("Memory Strands")
                            .unwrap_or_default()
                            .to_owned(),
                    }
                }
                div { class: "seg", role: "group", aria_label: "Memory strands floor",
                    for (label, min_val) in strand_options {
                        {
                            let active = profile.poe1.min_memory_strands == min_val;
                            let pc = p_strands.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe1.min_memory_strands = min_val;
                                        on_profile_change.call(next);
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "6-Sockets" }
                SwitchToggle {
                    label: String::new(),
                    aria_label: Some("6-Sockets".to_owned()),
                    checked: profile.poe1.show_six_sockets,
                    onchange: move |v| {
                        let mut next = p_6s.clone();
                        next.poe1.show_six_sockets = v;
                        on_profile_change.call(next);
                    },
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "RGB Links" }
                SwitchToggle {
                    label: String::new(),
                    aria_label: Some("RGB Links".to_owned()),
                    checked: profile.poe1.show_rgb,
                    onchange: move |v| {
                        let mut next = p_rgb.clone();
                        next.poe1.show_rgb = v;
                        on_profile_change.call(next);
                    },
                }
            }
        }
    }
}

#[component]
fn Poe2EndgameRows(
    profile: FilterProfile,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let p_ws = profile.clone();
    let p_unid = profile.clone();
    let p_chance = profile.clone();
    let p_craft = profile.clone();
    let p_salv = profile.clone();
    let p_gem = profile.clone();

    let ws_options: [(&str, u8); 4] = [("T1+", 1), ("T11+", 11), ("T14+", 14), ("T15", 15)];
    let unid_options: [(&str, u8); 4] = [("2+", 2), ("3+", 3), ("4+", 4), ("5+", 5)];
    let chance_options: [(&str, Option<f64>); 5] = [
        ("1d", Some(1.0)),
        ("2d", Some(2.0)),
        ("5d", Some(5.0)),
        ("10d", Some(10.0)),
        ("Off", None),
    ];
    let gem_options: [(&str, u8); 4] = [("Any", 1), ("17+", 17), ("19+", 19), ("20", 20)];

    rsx! {
        div { class: "flex flex-col",
            div { id: "filter-poe2-min-waystone-tier", class: "filter-setting-row",
                span { class: "filter-setting-label", "Min Waystone Tier" }
                div { class: "seg", role: "group", aria_label: "Minimum waystone tier",
                    for (label, tier) in ws_options {
                        {
                            let active = profile.poe2.min_waystone_tier == tier;
                            let pc = p_ws.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe2.min_waystone_tier = tier;
                                        on_profile_change.call(next);
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }

            div { id: "filter-poe2-crafting-bases", class: "filter-setting-row",
                label { r#for: "filter-poe2-crafting-bases-select", class: "filter-setting-label",
                    "Clean Crafting Bases"
                }
                div { class: "relative w-full sm:w-[236px]",
                    select {
                        id: "filter-poe2-crafting-bases-select",
                        class: "field field-sm field-select w-full",
                        value: "{profile.poe2.clean_crafting_bases.slug()}",
                        onchange: move |ev| {
                            if let Some(mode) = Poe2CraftingBaseMode::from_slug(&ev.value()) {
                                let mut next = p_craft.clone();
                                next.poe2.clean_crafting_bases = mode;
                                on_profile_change.call(next);
                            }
                        },
                        for mode in Poe2CraftingBaseMode::ALL {
                            option {
                                value: "{mode.slug()}",
                                selected: profile.poe2.clean_crafting_bases == mode,
                                "{mode.label()}"
                            }
                        }
                    }
                    span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                        Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                    }
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "Unidentified Item Tier" }
                div { class: "seg", role: "group", aria_label: "Unidentified item tier",
                    for (label, tier) in unid_options {
                        {
                            let active = profile.poe2.min_unid_item_tier == tier;
                            let pc = p_unid.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe2.min_unid_item_tier = tier;
                                        on_profile_change.call(next);
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "Chancing White Bases" }
                div { class: "seg", role: "group", aria_label: "Chancing white bases cutoff",
                    for (label, min_div) in chance_options {
                        {
                            let active = match (profile.poe2.chancing_min_divine, min_div) {
                                (Some(a), Some(b)) => (a - b).abs() < 1.0e-6,
                                (None, None) => true,
                                _ => false,
                            };
                            let pc = p_chance.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe2.chancing_min_divine = min_div;
                                        on_profile_change.call(next);
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "Salvage Gear" }
                div { class: "seg", role: "group", aria_label: "Salvage gear handling",
                    for mode in SalvageMode::ALL {
                        {
                            let active = profile.poe2.salvage == mode;
                            let pc = p_salv.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe2.salvage = mode;
                                        on_profile_change.call(next);
                                    },
                                    "{mode.label()}"
                                }
                            }
                        }
                    }
                }
            }

            div { class: "filter-setting-row",
                span { class: "filter-setting-label", "Uncut Gems Min Level" }
                div { class: "seg", role: "group", aria_label: "Uncut gems minimum level",
                    for (label, lvl) in gem_options {
                        {
                            let active = profile.poe2.min_uncut_gem_level == lvl;
                            let pc = p_gem.clone();
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        let mut next = pc.clone();
                                        next.poe2.min_uncut_gem_level = lvl;
                                        on_profile_change.call(next);
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn interactive_categories(game: Game) -> Vec<FilterCategory> {
    FilterProfile::categories_for_game(game)
        .iter()
        .copied()
        .filter(|cat| {
            !matches!(
                cat,
                FilterCategory::Gem
                    | FilterCategory::Map
                    | FilterCategory::CraftingBase
                    | FilterCategory::ClusterJewel
            )
        })
        .collect()
}

#[component]
fn CategoryMatrixSection(
    game: Game,
    profile: FilterProfile,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let categories = interactive_categories(game);

    rsx! {
        section { class: "panel-card overflow-hidden",
            div { class: "border-b border-line px-4 py-3",
                h2 { class: "title-pane", "Category Overrides" }
            }
            div { class: "p-4",
                table { class: "board-static",
                    thead {
                        tr {
                            th { scope: "col", "Category" }
                            th {
                                scope: "col",
                                class: "text-center",
                                Tip {
                                    label: "Auto-Hide".to_owned(),
                                    detail: "Hide items in this category when valued below the Hide Below cutoff.".to_owned(),
                                }
                            }
                            th {
                                scope: "col",
                                class: "text-center",
                                Tip {
                                    label: "Low-Tier Sound".to_owned(),
                                    detail: "Play a soft drop sound for shown items below the B · Mid cutoff.".to_owned(),
                                }
                            }
                        }
                    }
                    tbody {
                        for cat in categories {
                            {
                                let cfg = profile.category_config(cat);
                                let p_hide = profile.clone();
                                let p_sound = profile.clone();
                                let label = cat.label();
                                let hide_checked = if cat == FilterCategory::Currency {
                                    cfg.allow_hiding && profile.hide_utility_singles()
                                } else {
                                    cfg.allow_hiding
                                };
                                rsx! {
                                    tr { class: "hover:bg-hover",
                                        td { class: "text-body", "{label}" }
                                        td { class: "text-center",
                                            Checkbox {
                                                checked: hide_checked,
                                                aria_label: Some(format!("Auto-hide {label}")),
                                                onchange: move |next_val| {
                                                    let mut next = p_hide.clone();
                                                    let mut cur = next.category_config(cat);
                                                    cur.allow_hiding = next_val;
                                                    next.categories.insert(cat, cur);
                                                    if cat == FilterCategory::Currency {
                                                        match next.game {
                                                            Game::Poe1 => next.poe1.hide_utility_singles = next_val,
                                                            Game::Poe2 => next.poe2.hide_utility_singles = next_val,
                                                        }
                                                    }
                                                    on_profile_change.call(next);
                                                },
                                            }
                                        }
                                        td { class: "text-center",
                                            Checkbox {
                                                checked: cfg.c_tier_sound,
                                                aria_label: Some(format!("Low-tier sound for {label}")),
                                                onchange: move |next_val| {
                                                    let mut next = p_sound.clone();
                                                    let mut cur = next.category_config(cat);
                                                    cur.c_tier_sound = next_val;
                                                    next.categories.insert(cat, cur);
                                                    on_profile_change.call(next);
                                                },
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
fn ManualPinsSection(
    profile: FilterProfile,
    board: Option<Arc<FilterEconomyBoard>>,
    connected: bool,
    syncing: bool,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let mut query = use_debounced_query(String::new, SEARCH_DEBOUNCE_MS);
    let mut pin_err = use_signal(|| Option::<String>::None);
    let mut active_idx = use_signal(|| 0usize);
    let has_board = board.is_some();
    let mut board_sig = use_signal(|| board.clone());
    let board_changed = match (board_sig.peek().as_ref(), board.as_ref()) {
        (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
        (None, None) => false,
        _ => true,
    };
    if board_changed {
        board_sig.set(board);
    }
    let suggestions_memo: Memo<Arc<[String]>> = use_memo(move || {
        let trimmed = query.committed_value().trim().to_owned();
        if trimmed.is_empty() {
            return Arc::from([]);
        }
        let mut out = board_sig()
            .as_deref()
            .map_or_default(|b| search_board_items(b, &trimmed, 8));
        if !out.iter().any(|s| s.eq_ignore_ascii_case(&trimmed)) {
            out.push(trimmed);
        }
        Arc::from(out)
    });
    let suggestions = suggestions_memo();
    let cur_active = if suggestions.is_empty() {
        0
    } else {
        active_idx().min(suggestions.len() - 1)
    };
    let active_opt_id = (!suggestions.is_empty()).then(|| format!("filter-pin-opt-{cur_active}"));

    let profile_for_add = profile.clone();
    let add_pin = move |name: String, action: PinAction| {
        let clean = name.trim().to_owned();
        if clean.is_empty() {
            return;
        }
        if clean.contains(['"', '\r', '\n']) {
            pin_err.set(Some(
                "Pinned item names cannot contain quotes or line breaks.".to_owned(),
            ));
            return;
        }
        pin_err.set(None);
        if profile_for_add
            .pins
            .iter()
            .any(|p| p.item_name.eq_ignore_ascii_case(&clean) && p.action == action)
        {
            query.clear();
            active_idx.set(0);
            return;
        }
        let mut next = profile_for_add.clone();
        next.pins
            .retain(|p| !p.item_name.eq_ignore_ascii_case(&clean));
        next.pins.push(ManualPin {
            item_name: clean,
            action,
        });
        query.clear();
        active_idx.set(0);
        on_profile_change.call(next);
    };
    let mut add_pin_enter = add_pin.clone();
    let suggestions_for_key = Arc::clone(&suggestions);

    rsx! {
        section { class: "panel-card overflow-hidden",
            div { class: "border-b border-line px-4 py-3",
                h2 { class: "title-pane", "Manual Item Pins" }
            }
            div { class: "flex flex-col gap-3 p-4",

            div { class: "relative",
                span { class: "pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-faint",
                    Glyph { kind: GlyphKind::Search, size: 14 }
                }
                input {
                    r#type: "text",
                    role: "combobox",
                    aria_haspopup: "grid",
                    aria_expanded: (!suggestions.is_empty()).to_string(),
                    aria_controls: (!suggestions.is_empty()).then_some("filter-pin-listbox"),
                    aria_activedescendant: active_opt_id.as_deref(),
                    aria_autocomplete: "list",
                    class: "field w-full pl-9 text-sm",
                    placeholder: "Filter league item or exact BaseType…",
                    aria_label: "Search item to pin",
                    value: "{query.draft}",
                    oninput: move |ev| {
                        pin_err.set(None);
                        active_idx.set(0);
                        query.set(ev.value());
                    },
                    onkeydown: move |ev| match ev.key() {
                        Key::ArrowDown if !suggestions_for_key.is_empty() => {
                            ev.prevent_default();
                            let next = (*active_idx.peek() + 1) % suggestions_for_key.len();
                            active_idx.set(next);
                        }
                        Key::ArrowUp if !suggestions_for_key.is_empty() => {
                            ev.prevent_default();
                            let len = suggestions_for_key.len();
                            let cur = (*active_idx.peek()).min(len - 1);
                            active_idx.set(if cur == 0 { len - 1 } else { cur - 1 });
                        }
                        Key::Enter => {
                            let draft_trimmed = query.draft.peek().trim().to_owned();
                            if draft_trimmed.is_empty() {
                                return;
                            }
                            let committed = query.committed_value();
                            let target = if draft_trimmed == committed.trim() {
                                suggestions_for_key
                                    .get(
                                        (*active_idx.peek())
                                            .min(suggestions_for_key.len().saturating_sub(1)),
                                    )
                                    .cloned()
                                    .unwrap_or(draft_trimmed)
                            } else {
                                draft_trimmed
                            };
                            ev.prevent_default();
                            add_pin_enter(target, PinAction::AlwaysShow { tier: PinTier::A });
                        }
                        Key::Escape if !query.draft.peek().is_empty() => {
                            ev.stop_propagation();
                            query.clear();
                            active_idx.set(0);
                            pin_err.set(None);
                        }
                        _ => {}
                    },
                }
            }
            if connected && !has_board {
                div { class: "text-xs text-muted",
                    if syncing {
                        "Loading economy catalog…"
                    } else {
                        "Economy catalog unavailable — type an exact BaseType to pin."
                    }
                }
            }
            FieldErrorBanner { error: pin_err() }

            if !suggestions.is_empty() {
                div {
                    id: "filter-pin-listbox",
                    role: "grid",
                    aria_label: "Matching items to pin",
                    class: "divide-y divide-line border-t border-line pt-1",
                    for (s_idx, name) in suggestions.iter().enumerate() {
                        {
                            let name = name.clone();
                            let is_active_opt = s_idx == cur_active;
                            let current_action = profile
                                .pins
                                .iter()
                                .find(|p| p.item_name.eq_ignore_ascii_case(&name))
                                .map(|p| p.action);
                            let pin_options: [(&str, &str, PinAction, bool); 5] = [
                                (
                                    "S",
                                    "Always show in S · Tink tier",
                                    PinAction::AlwaysShow { tier: PinTier::S },
                                    false,
                                ),
                                (
                                    "A",
                                    "Always show in A · High tier",
                                    PinAction::AlwaysShow { tier: PinTier::A },
                                    false,
                                ),
                                (
                                    "B",
                                    "Always show in B · Mid tier",
                                    PinAction::AlwaysShow { tier: PinTier::B },
                                    false,
                                ),
                                (
                                    "C",
                                    "Always show in C · Low tier",
                                    PinAction::AlwaysShow { tier: PinTier::C },
                                    false,
                                ),
                                ("Hide", "Always hide this item", PinAction::AlwaysHide, true),
                            ];
                            rsx! {
                                div {
                                    id: "filter-pin-opt-{s_idx}",
                                    role: "row",
                                    aria_selected: is_active_opt.to_string(),
                                    class: if is_active_opt {
                                        "flex flex-wrap items-center justify-between gap-2 bg-hover px-3 py-1.5 text-sm"
                                    } else {
                                        "flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 text-sm"
                                    },
                                    span { role: "gridcell", class: "truncate text-value", "{name}" }
                                    div { role: "gridcell", class: "flex items-center gap-1",
                                        span { class: "label-sc mr-0.5", "Pin:" }
                                        for (tier_label, tooltip, action, is_danger) in pin_options {
                                            {
                                                let mut add = add_pin.clone();
                                                let target_name = name.clone();
                                                let active = current_action == Some(action);
                                                let btn_cls = if is_danger {
                                                    "inline-action-btn inline-action-btn-danger"
                                                } else {
                                                    "inline-action-btn"
                                                };
                                                rsx! {
                                                    button {
                                                        r#type: "button",
                                                        class: "{btn_cls}",
                                                        aria_pressed: active.to_string(),
                                                        aria_label: "Pin {name} as {tier_label}",
                                                        title: "{tooltip}",
                                                        onclick: move |_| add(target_name.clone(), action),
                                                        "{tier_label}"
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

            if !profile.pins.is_empty() {
                div { class: "divide-y divide-line border-t border-line pt-1",
                    for pin in profile.pins.clone() {
                        {
                            let p_rem = profile.clone();
                            let target_name = pin.item_name.clone();
                            let (tag_label, tag_cls) = match pin.action {
                                PinAction::AlwaysShow { tier } => (
                                    format!("Show · {}", tier.label()),
                                    "border-bronze-edge text-value",
                                ),
                                PinAction::AlwaysHide => (
                                    "Always Hide".to_owned(),
                                    "border-danger-edge text-danger-text",
                                ),
                            };
                            rsx! {
                                div { class: "flex items-center justify-between gap-2 px-3 py-1.5 text-sm",
                                    span { class: "truncate text-body", "{pin.item_name}" }
                                    div { class: "flex items-center gap-2",
                                        span { class: "rounded-xs border bg-control px-2 py-0.5 text-xs font-medium {tag_cls}",
                                            "{tag_label}"
                                        }
                                        CloseButton {
                                            aria_label: format!("Remove pin {}", pin.item_name),
                                            title: Some("Remove pin".to_owned()),
                                            onclick: move |_| {
                                                let mut next = p_rem.clone();
                                                next.pins
                                                    .retain(|p| !p.item_name.eq_ignore_ascii_case(&target_name));
                                                on_profile_change.call(next);
                                            },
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

fn toggle_archetype_slug(list: &mut Vec<String>, slug: &str) {
    if let Some(pos) = list.iter().position(|s| s.eq_ignore_ascii_case(slug)) {
        list.remove(pos);
    } else {
        list.push(slug.to_owned());
    }
}

#[component]
fn LevelingSection(
    game: Game,
    profile: FilterProfile,
    mut drafts: Signal<FilterDraftState>,
    on_profile_change: EventHandler<FilterProfile>,
) -> Element {
    let snap = drafts();
    let socket_has_error = snap.socket_err.is_some();
    let weapon_opts = leveling_weapon_archetypes(game);
    let enabled = profile.leveling.enabled;
    let (collapse_phase, animate_enter) = use_collapsible_presence(enabled, DEFAULT_EXIT_MS);

    let p_toggle = profile.clone();
    let p_weapons_clear = profile.clone();
    let p_defenses_clear = profile.clone();
    let p_socket_blur = profile.clone();
    let p_socket_key = profile.clone();
    let p_socket_revert = profile.clone();
    let p_socket_clear = profile.clone();

    rsx! {
        section { id: "filter-leveling-section", class: "panel-card overflow-hidden",
            div {
                class: if collapse_phase.is_mounted() {
                    "flex items-center justify-between gap-3 border-b border-line px-4 py-3"
                } else {
                    "flex items-center justify-between gap-3 px-4 py-3"
                },
                div { class: "flex items-center gap-2",
                    span {
                        aria_hidden: "true",
                        class: if enabled {
                            "inline-flex shrink-0 text-muted rotate-0 transition-transform duration-base motion-reduce:transition-none"
                        } else {
                            "inline-flex shrink-0 text-muted -rotate-90 transition-transform duration-base motion-reduce:transition-none"
                        },
                        Glyph { kind: GlyphKind::ChevronDown, size: 13 }
                    }
                    h2 { class: "title-pane", "Campaign Leveling" }
                }
                div { id: "filter-leveling-toggle",
                    SwitchToggle {
                        checked: enabled,
                        label: "Enabled".to_owned(),
                        aria_label: Some("Campaign Leveling".to_owned()),
                        aria_controls: Some("filter-leveling-panel".to_owned()),
                        onchange: move |checked| {
                            let mut next = p_toggle.clone();
                            next.leveling.enabled = checked;
                            on_profile_change.call(next);
                        },
                    }
                }
            }

            if collapse_phase.is_mounted() {
                {
                    let exiting = collapse_phase.is_exiting();
                    rsx! {
                        div {
                            id: "filter-leveling-panel",
                            class: "collapse-slot",
                            "data-state": collapse_phase.data_state(),
                            "data-enter": if animate_enter { "animated" } else { "settled" },
                            aria_hidden: if exiting { Some("true") } else { None },
                            "inert": exiting.then_some(""),
                            div { class: "collapse-slot-inner",
                                div { class: "collapse-reveal p-4",
                                    div { class: "flex flex-col gap-3",
                                        // Weapon archetypes
                                        div { class: "flex flex-col gap-1.5",
                                            span { class: "label-sc", "Weapons" }
                                            div { class: "flex flex-wrap gap-1.5",
                                                button {
                                                    r#type: "button",
                                                    class: "pill-toggle whitespace-nowrap",
                                                    aria_pressed: profile.leveling.weapon_archetypes.is_empty().to_string(),
                                                    onclick: move |_| {
                                                        if !p_weapons_clear.leveling.weapon_archetypes.is_empty() {
                                                            let mut next = p_weapons_clear.clone();
                                                            next.leveling.weapon_archetypes.clear();
                                                            on_profile_change.call(next);
                                                        }
                                                    },
                                                    "All"
                                                }
                                                for opt in weapon_opts {
                                                    {
                                                        let active = profile
                                                            .leveling
                                                            .weapon_archetypes
                                                            .iter()
                                                            .any(|s| s.eq_ignore_ascii_case(opt.slug));
                                                        let p_w = profile.clone();
                                                        let slug = opt.slug;
                                                        rsx! {
                                                            button {
                                                                r#type: "button",
                                                                class: "pill-toggle whitespace-nowrap",
                                                                aria_pressed: active.to_string(),
                                                                onclick: move |_| {
                                                                    let mut next = p_w.clone();
                                                                    toggle_archetype_slug(
                                                                        &mut next.leveling.weapon_archetypes,
                                                                        slug,
                                                                    );
                                                                    on_profile_change.call(next);
                                                                },
                                                                "{opt.label}"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        // Defense archetypes
                                        div { class: "flex flex-col gap-1.5",
                                            span { class: "label-sc", "Defense" }
                                            div { class: "flex flex-wrap gap-1.5",
                                                button {
                                                    r#type: "button",
                                                    class: "pill-toggle whitespace-nowrap",
                                                    aria_pressed: profile.leveling.defense_archetypes.is_empty().to_string(),
                                                    onclick: move |_| {
                                                        if !p_defenses_clear.leveling.defense_archetypes.is_empty() {
                                                            let mut next = p_defenses_clear.clone();
                                                            next.leveling.defense_archetypes.clear();
                                                            on_profile_change.call(next);
                                                        }
                                                    },
                                                    "All"
                                                }
                                                for opt in LEVELING_DEFENSE_ARCHETYPES {
                                                    {
                                                        let active = profile
                                                            .leveling
                                                            .defense_archetypes
                                                            .iter()
                                                            .any(|s| s.eq_ignore_ascii_case(opt.slug));
                                                        let p_d = profile.clone();
                                                        let slug = opt.slug;
                                                        rsx! {
                                                            button {
                                                                r#type: "button",
                                                                class: "pill-toggle whitespace-nowrap",
                                                                aria_pressed: active.to_string(),
                                                                onclick: move |_| {
                                                                    let mut next = p_d.clone();
                                                                    toggle_archetype_slug(
                                                                        &mut next.leveling.defense_archetypes,
                                                                        slug,
                                                                    );
                                                                    on_profile_change.call(next);
                                                                },
                                                                "{opt.label}"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        // PoE 1 preferred linked socket colours
                                        if game == Game::Poe1 {
                                            div { class: "flex flex-col gap-1.5",
                                                div { class: "flex flex-wrap items-center justify-between gap-2",
                                                    label {
                                                        r#for: "filter-socket-colours",
                                                        class: "label-sc",
                                                        "Socket Colours"
                                                    }
                                                    div { class: "flex items-center gap-2",
                                                        input {
                                                            id: "filter-socket-colours",
                                                            r#type: "text",
                                                            aria_invalid: socket_has_error.to_string(),
                                                            aria_describedby: socket_has_error.then_some("filter-socket-colours-err"),
                                                            class: if socket_has_error {
                                                                "field field-sm field-error w-36 font-mono uppercase"
                                                            } else {
                                                                "field field-sm w-36 font-mono uppercase"
                                                            },
                                                            placeholder: "BB, RGB, GGBB",
                                                            maxlength: 4,
                                                            value: "{snap.socket_draft}",
                                                            oninput: move |ev| {
                                                                drafts.write().set_socket_draft(ev.value());
                                                            },
                                                            onblur: move |_| {
                                                                if let Some(next) = drafts.write().commit_socket_colours(&p_socket_blur) {
                                                                    on_profile_change.call(next);
                                                                }
                                                            },
                                                            onkeydown: move |ev| match ev.key() {
                                                                Key::Enter => {
                                                                    if let Some(next) = drafts.write().commit_socket_colours(&p_socket_key) {
                                                                        on_profile_change.call(next);
                                                                    }
                                                                }
                                                                Key::Escape => {
                                                                    ev.stop_propagation();
                                                                    drafts.write().revert_socket_colours(&p_socket_revert);
                                                                }
                                                                _ => {}
                                                            },
                                                        }
                                                        if !profile.leveling.socket_colours.is_empty() {
                                                            button {
                                                                r#type: "button",
                                                                class: "inline-action-btn",
                                                                onclick: move |_| {
                                                                    if let Some(next) = drafts.write().clear_socket_colours(&p_socket_clear) {
                                                                        on_profile_change.call(next);
                                                                    }
                                                                },
                                                                "Clear"
                                                            }
                                                        }
                                                    }
                                                }
                                                FieldErrorBanner {
                                                    id: Some("filter-socket-colours-err".to_owned()),
                                                    error: snap.socket_err,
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use avarum_core::Realm;
    use avarum_core::filter_economy::{
        BaseItemCatalogEntry, ChancingBaseEntry, ClusterJewelEntry, CraftingBaseEntry,
        FilterEconomyItem, PriceSource, UniqueBaseGroup,
    };

    use super::*;

    #[test]
    fn threshold_and_gold_parsers_round_trip_large_and_decimal_values() {
        assert_eq!(format_editable_decimal(1500.0), "1500");
        assert_eq!(format_editable_decimal(12.34), "12.34");
        assert_eq!(format_editable_decimal(-0.0), "0");

        assert!(
            (parse_positive_cutoff(&format_editable_decimal(1500.0), "A · High").unwrap() - 1500.0)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (parse_positive_cutoff(&format_editable_decimal(12.34), "A · High").unwrap() - 12.34)
                .abs()
                < f64::EPSILON
        );
        assert!((parse_positive_cutoff("0,25", "A · High").unwrap() - 0.25).abs() < f64::EPSILON);
        assert!(parse_positive_cutoff("1,000", "A · High").is_err());
        assert!(parse_positive_cutoff("1,2,3", "A · High").is_err());
        assert!(
            (parse_positive_cutoff("1,000,000", "A · High").unwrap() - 1_000_000.0).abs()
                < f64::EPSILON
        );
        assert!(
            (parse_positive_cutoff("1,250.5", "A · High").unwrap() - 1250.5).abs() < f64::EPSILON
        );
        assert!(parse_positive_cutoff("0", "S · Tink").is_err());
        assert!(parse_positive_cutoff("-1", "S · Tink").is_err());
        assert!(parse_positive_cutoff("abc", "S · Tink").is_err());

        assert!((parse_non_negative_cutoff("0", "Hide Below").unwrap()).abs() < f64::EPSILON);
        assert!(parse_non_negative_cutoff("-0.5", "Hide Below").is_err());

        assert_eq!(parse_min_gold("").unwrap(), 0);
        assert_eq!(parse_min_gold("500").unwrap(), 500);
        assert!(parse_min_gold("not-a-number").is_err());
    }

    fn sample_search_board() -> FilterEconomyBoard {
        FilterEconomyBoard {
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: Some(12.0),
            chaos_rate: Some(1.0),
            fetched_at: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            is_fresh: true,
            stale_reason: None,
            items: vec![FilterEconomyItem {
                name: "Divine Orb".to_owned(),
                category: FilterCategory::Currency,
                item_class: Some("Stackable Currency".to_owned()),
                chaos_value: Some(150.0),
                exalted_value: None,
                divine_value: Some(1.0),
                cx_traded_price: None,
                cx_volume_24h: None,
                cx_gold_fee: None,
                ninja_value: Some(150.0),
                ninja_listings: Some(100),
                thin: false,
                price_source: PriceSource::Ninja,
                stack_size: Some(20),
            }],
            unique_bases: vec![UniqueBaseGroup {
                base_type: "Heavy Belt".to_owned(),
                item_class: Some("Belts".to_owned()),
                unique_names: vec!["Mageblood".to_owned()],
                min_base_value: Some(30_000.0),
                max_base_value: Some(30_000.0),
                min_divine_value: Some(200.0),
                max_divine_value: Some(200.0),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            }],
            chancing_bases: vec![ChancingBaseEntry {
                base_type: "Stellar Amulet".to_owned(),
                item_class: Some("Amulets".to_owned()),
                top_unique_name: "Astramentis".to_owned(),
                top_unique_divine: 150.0,
                top_unique_base_value: 18_000.0,
                thin: false,
            }],
            crafting_bases: vec![CraftingBaseEntry {
                base_type: "Necrotic Armour".to_owned(),
                item_class: Some("Body Armours".to_owned()),
                min_item_level: 86,
                influence: None,
                base_value: Some(50.0),
                divine_value: None,
                listings: Some(10),
                thin: false,
                drop_level: Some(84),
                defense_archetype: None,
                weapon_archetype: None,
                is_top_tier: true,
            }],
            cluster_jewels: vec![ClusterJewelEntry {
                base_type: "Large Cluster Jewel".to_owned(),
                enchant: "Bow Damage".to_owned(),
                passives: Some(8),
                min_item_level: 84,
                chaos_value: 50.0,
                divine_value: None,
                listings: Some(10),
                thin: false,
            }],
            item_classes: BTreeMap::new(),
            base_catalog: vec![BaseItemCatalogEntry {
                name: "Necrotic Armour".to_owned(),
                item_class_id: "Body Armour".to_owned(),
                item_class_name: Some("Body Armours".to_owned()),
                drop_level: 84,
                inventory_width: Some(2),
                inventory_height: Some(3),
                defense_archetype: None,
                weapon_archetype: None,
                max_sockets: Some(6),
            }],
        }
    }

    #[test]
    fn search_board_items_matches_all_collections_dedups_and_applies_limit() {
        let board = sample_search_board();

        assert_eq!(
            search_board_items(&board, "mageblood", 8),
            vec!["Heavy Belt"]
        );
        assert_eq!(
            search_board_items(&board, "astramentis", 8),
            vec!["Stellar Amulet"]
        );
        assert_eq!(
            search_board_items(&board, "bow damage", 8),
            vec!["Large Cluster Jewel"]
        );
        // Deduplicated across crafting_bases and base_catalog.
        assert_eq!(
            search_board_items(&board, "necrotic", 8),
            vec!["Necrotic Armour"]
        );
        // Respects limit.
        assert_eq!(search_board_items(&board, "e", 2).len(), 2);
        assert_eq!(search_board_items(&board, "   ", 8).len(), 0);

        // Excludes PoE 2 Verisium craft-only bases, dev placeholders, and synthetic map buckets.
        let mut p2_board = sample_search_board();
        p2_board.game = Game::Poe2;
        p2_board.unique_bases.push(UniqueBaseGroup {
            base_type: "Runemastered Torment Jacket".to_owned(),
            item_class: Some("Body Armours".to_owned()),
            unique_names: vec!["Zerphi's Serape".to_owned()],
            min_base_value: Some(1000.0),
            max_base_value: Some(1000.0),
            min_divine_value: Some(10.0),
            max_divine_value: Some(10.0),
            is_ambiguous: false,
            has_unpriced_unique: false,
            thin: false,
            is_jewel: false,
            corrupted_price_only: false,
        });
        p2_board.crafting_bases.push(CraftingBaseEntry {
            base_type: "[UNUSED] Dev Base".to_owned(),
            item_class: Some("Body Armours".to_owned()),
            min_item_level: 82,
            influence: None,
            base_value: None,
            divine_value: None,
            listings: None,
            thin: false,
            drop_level: Some(65),
            defense_archetype: None,
            weapon_archetype: None,
            is_top_tier: true,
        });
        assert_eq!(
            search_board_items(&p2_board, "runemastered", 8),
            Vec::<String>::new()
        );
        assert_eq!(
            search_board_items(&p2_board, "zerphi", 8),
            Vec::<String>::new()
        );
        assert_eq!(
            search_board_items(&p2_board, "unused", 8),
            Vec::<String>::new()
        );
    }

    #[test]
    fn toggle_archetype_slug_adds_and_removes_case_insensitively() {
        let mut slugs = Vec::new();
        toggle_archetype_slug(&mut slugs, "bow");
        toggle_archetype_slug(&mut slugs, "quiver");
        assert_eq!(slugs, vec!["bow", "quiver"]);
        toggle_archetype_slug(&mut slugs, "BOW");
        assert_eq!(slugs, vec!["quiver"]);
    }

    #[test]
    fn interactive_categories_omit_non_interactive_progression_rows() {
        for game in [Game::Poe1, Game::Poe2] {
            let cats = interactive_categories(game);
            assert!(cats.contains(&FilterCategory::Currency));
            assert!(cats.contains(&FilterCategory::Unique));
            assert!(!cats.contains(&FilterCategory::Gem));
            assert!(!cats.contains(&FilterCategory::Map));
            assert!(!cats.contains(&FilterCategory::CraftingBase));
            assert!(!cats.contains(&FilterCategory::ClusterJewel));
        }
    }

    #[test]
    fn nudge_routes_target_exact_tabs_and_controls() {
        assert_eq!(
            nudge_route_for(FilterNudgeTarget::Strictness),
            (None, "filter-strictness-control")
        );
        assert_eq!(
            nudge_route_for(FilterNudgeTarget::Leveling),
            (Some(FilterWorkbenchTab::Leveling), "filter-leveling-toggle")
        );
        assert_eq!(
            nudge_route_for(FilterNudgeTarget::MinMapTier),
            (Some(FilterWorkbenchTab::Rules), "filter-poe1-min-map-tier")
        );
        assert_eq!(
            nudge_route_for(FilterNudgeTarget::CraftingBases),
            (
                Some(FilterWorkbenchTab::Rules),
                "filter-poe1-crafting-bases"
            )
        );
        assert_eq!(
            nudge_route_for(FilterNudgeTarget::MinWaystoneTier),
            (
                Some(FilterWorkbenchTab::Rules),
                "filter-poe2-min-waystone-tier"
            )
        );
        assert_eq!(
            nudge_route_for(FilterNudgeTarget::CleanCraftingBases),
            (
                Some(FilterWorkbenchTab::Rules),
                "filter-poe2-crafting-bases"
            )
        );
        assert_eq!(
            tab_for_draft_field("filter-socket-colours"),
            FilterWorkbenchTab::Leveling
        );
        assert_eq!(tab_for_draft_field("cutoff-s"), FilterWorkbenchTab::Rules);
        assert_eq!(
            tab_for_draft_field("filter-min-gold"),
            FilterWorkbenchTab::Rules
        );
    }

    #[test]
    fn draft_state_commits_cutoffs_independently_and_preserves_sibling_errors() {
        let profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        let mut drafts = FilterDraftState::new(&profile);

        drafts.set_cutoff_draft(CutoffField::S, "not-a-number".to_owned());
        assert!(drafts.commit_cutoff(CutoffField::S, &profile).is_none());
        assert_eq!(
            drafts.first_error(Game::Poe1, false).map(|(id, _)| id),
            Some("cutoff-s")
        );

        // Editing and committing A · High succeeds even while S · Tink is invalid.
        drafts.set_cutoff_draft(CutoffField::A, "42.5".to_owned());
        let updated = drafts
            .commit_cutoff(CutoffField::A, &profile)
            .expect("valid A cutoff should commit independently");
        assert!((updated.thresholds.a_value - 42.5).abs() < f64::EPSILON);

        // Syncing from the updated profile must keep S · Tink's invalid draft and error intact.
        drafts.sync_from_profile(&updated);
        assert_eq!(drafts.s_draft, "not-a-number");
        assert!(drafts.s_err.is_some());
        assert!(drafts.a_err.is_none());

        // Fixing S · Tink clears its error live on input.
        drafts.set_cutoff_draft(CutoffField::S, "2,5".to_owned());
        assert!(drafts.s_err.is_none());
    }

    #[test]
    fn draft_state_sync_guard_blocks_invalid_drafts_and_flushes_valid_edits() {
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.leveling.enabled = true;
        let mut drafts = FilterDraftState::new(&profile);

        drafts.set_cutoff_draft(CutoffField::B, "0".to_owned());
        drafts.set_gold_draft("abc".to_owned());
        drafts.set_socket_draft("ZZZZ".to_owned());

        let err = drafts
            .validate_and_flush_for_sync(&profile)
            .expect_err("sync must block when drafts are invalid");
        assert_eq!(err.0, "cutoff-b");
        assert!(drafts.b_err.is_some());
        assert!(drafts.gold_err.is_some());
        assert!(drafts.socket_err.is_some());

        // Reverting invalid fields via Escape restores committed values and clears errors.
        drafts.revert_cutoff(CutoffField::B, &profile);
        drafts.revert_gold(&profile);
        drafts.revert_socket_colours(&profile);
        assert!(drafts.first_error(Game::Poe1, true).is_none());

        // Uncommitted valid drafts are flushed directly on Sync & Apply.
        drafts.set_cutoff_draft(CutoffField::Hide, "2.5".to_owned());
        drafts.set_gold_draft("750".to_owned());
        drafts.set_socket_draft("rgb".to_owned());
        let flushed = drafts
            .validate_and_flush_for_sync(&profile)
            .expect("valid drafts should flush cleanly on sync");
        assert!((flushed.thresholds.hide_below_base - 2.5).abs() < f64::EPSILON);
        assert_eq!(flushed.min_gold, 750);
        assert_eq!(flushed.leveling.socket_colours, "RGB");
    }

    #[test]
    fn draft_state_clears_socket_errors_when_leveling_disabled_and_resets_on_preset() {
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.leveling.enabled = true;
        let mut drafts = FilterDraftState::new(&profile);

        drafts.set_socket_draft("1234".to_owned());
        assert!(drafts.commit_socket_colours(&profile).is_none());
        assert_eq!(
            drafts.first_error(Game::Poe1, true).map(|(id, _)| id),
            Some("filter-socket-colours")
        );

        // Turning Campaign Leveling off clears socket validation error so it does not block sync.
        profile.leveling.enabled = false;
        drafts.sync_from_profile(&profile);
        assert!(drafts.first_error(Game::Poe1, false).is_none());

        // Clicking a strictness preset resets invalid cutoff drafts even for the same preset.
        drafts.set_cutoff_draft(CutoffField::S, "bad".to_owned());
        assert!(drafts.commit_cutoff(CutoffField::S, &profile).is_none());
        assert!(drafts.s_err.is_some());
        drafts.reset_thresholds_from(&profile);
        assert!(drafts.s_err.is_none());
        assert_eq!(
            drafts.s_draft,
            format_editable_decimal(profile.thresholds.s_divine)
        );
    }

    #[test]
    fn draft_state_normalizes_negative_zero_tracks_needs_sync_and_clears_sockets() {
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.thresholds.hide_below_base = 0.0;
        profile.leveling.enabled = true;
        profile.leveling.socket_colours = "RGB".to_owned();
        let mut drafts = FilterDraftState::new(&profile);

        assert!(!drafts.needs_sync(&profile));

        // "-0" normalizes to +0.0 and does not trigger a spurious profile write.
        drafts.set_cutoff_draft(CutoffField::Hide, "-0".to_owned());
        assert!(drafts.commit_cutoff(CutoffField::Hide, &profile).is_none());
        assert_eq!(drafts.h_draft, "0");

        // Clearing socket colours updates both draft and returned profile.
        let cleared = drafts
            .clear_socket_colours(&profile)
            .expect("clearing non-empty socket colours should return updated profile");
        assert_eq!(cleared.leveling.socket_colours, "");
        assert_eq!(drafts.socket_draft, "");
        assert!(drafts.clear_socket_colours(&cleared).is_none());

        // Invalid socket draft is ignored by sync guard when leveling is disabled or on PoE 2.
        drafts.set_socket_draft("ZZZZ".to_owned());
        let mut disabled_leveling = cleared.clone();
        disabled_leveling.leveling.enabled = false;
        assert!(drafts.needs_sync(&disabled_leveling));
        assert!(
            drafts
                .validate_and_flush_for_sync(&disabled_leveling)
                .is_ok()
        );

        let poe2_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        assert!(drafts.needs_sync(&poe2_profile));
        drafts.sync_from_profile(&poe2_profile);
        assert!(!drafts.needs_sync(&poe2_profile));
        drafts.set_socket_draft("ZZZZ".to_owned());
        assert!(drafts.validate_and_flush_for_sync(&poe2_profile).is_ok());
    }

    #[test]
    fn workbench_tab_round_trips_saved_codes() {
        for tab in FilterWorkbenchTab::ALL {
            assert_eq!(
                FilterWorkbenchTab::from_saved_u8(Some(tab.to_saved_u8())),
                tab
            );
        }
        assert_eq!(
            FilterWorkbenchTab::from_saved_u8(None),
            FilterWorkbenchTab::Rules
        );
        assert_eq!(
            FilterWorkbenchTab::from_saved_u8(Some(99)),
            FilterWorkbenchTab::Rules
        );
    }

    #[test]
    fn draft_state_tracks_pending_edits_and_sync_button_spec() {
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.leveling.enabled = true;
        profile.leveling.socket_colours = "RGB".to_owned();
        let mut drafts = FilterDraftState::new(&profile);

        assert!(!drafts.has_pending_edits(&profile));

        // Clean button uses secondary forged-steel "Re-sync Economy".
        let clean = filter_sync_button_spec(false, false, false);
        assert_eq!(clean.label, "Re-sync Economy");
        assert_eq!(clean.class_name, "btn-steel");

        // Uncommitted valid numeric draft shifts button to bronze "Apply & Re-sync".
        drafts.set_cutoff_draft(CutoffField::S, "3.5".to_owned());
        assert!(drafts.has_pending_edits(&profile));
        let pending = filter_sync_button_spec(false, true, false);
        assert_eq!(pending.label, "Apply & Re-sync");
        assert_eq!(pending.class_name, "btn-bronze");

        // Committing the cutoff returns draft state to clean.
        let updated = drafts.commit_cutoff(CutoffField::S, &profile).unwrap();
        assert!(!drafts.has_pending_edits(&updated));

        // Unparseable draft marks pending edits and errored state.
        drafts.set_gold_draft("not-a-num".to_owned());
        assert!(drafts.has_pending_edits(&updated));
        let errored = filter_sync_button_spec(false, true, true);
        assert_eq!(errored.label, "Apply & Re-sync");
        assert_eq!(errored.class_name, "btn-bronze opacity-60");

        // Socket draft changes only count as pending when PoE 1 leveling is enabled.
        drafts.revert_gold(&updated);
        drafts.set_socket_draft("rgb".to_owned());
        assert!(!drafts.has_pending_edits(&updated));
        drafts.set_socket_draft("RRBB".to_owned());
        assert!(drafts.has_pending_edits(&updated));
        let mut leveling_off = updated.clone();
        leveling_off.leveling.enabled = false;
        assert!(!drafts.has_pending_edits(&leveling_off));
    }

    #[test]
    fn validate_custom_output_dir_accepts_blank_or_valid_and_rejects_bad_syntax() {
        assert_eq!(validate_custom_output_dir(""), Ok(None));
        assert_eq!(validate_custom_output_dir("   "), Ok(None));
        assert!(validate_custom_output_dir("C:\\Users\\Exile\\Documents").is_ok());
        assert!(validate_custom_output_dir("bad\0path").is_err());
    }

    #[test]
    fn filter_theme_groups_cover_every_theme_exactly_once() {
        let mut seen = Vec::new();
        for &(heading, themes) in FILTER_THEME_GROUPS {
            assert_ne!(heading, "");
            assert_ne!(themes, []);
            for &theme in themes {
                assert!(
                    !seen.contains(&theme),
                    "duplicate filter theme {theme:?} in FILTER_THEME_GROUPS"
                );
                seen.push(theme);
            }
        }
        assert_eq!(seen.len(), FilterTheme::ALL.len());
        for theme in FilterTheme::ALL {
            assert!(
                seen.contains(&theme),
                "missing filter theme {theme:?} from FILTER_THEME_GROUPS"
            );
        }
    }
}

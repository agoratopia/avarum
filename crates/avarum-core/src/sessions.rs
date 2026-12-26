//! Shared zero-OAuth map & waystone farming session model, loadout presets,
//! clipboard map/loot extraction, and pure Div/hr & strategy comparison metrics.
//!
//! All presets and sessions are keyed by `(game, realm, league)` so local desktop
//! persistence (`sessions.json`) can transition to user-scoped server storage
//! without schema changes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::item_parser::{ModKind, ParsedItem};
use crate::price_check::{PriceIndexEntry, PriceIndexLookup, PriceIndexResponse};
use crate::{Game, Realm};

/// Current JSON schema version for persisted farming session stores.
pub const SESSIONS_SCHEMA_VERSION: u32 = 1;

/// Maximum distinct loadout items per preset or session.
pub const MAX_LOADOUT_ITEMS: usize = 32;

/// Maximum display name length in characters.
pub const MAX_NAME_LEN: usize = 100;

/// Maximum notes length in characters.
pub const MAX_NOTES_LEN: usize = 240;

/// Maximum explicit/implicit mod lines kept on a [`MapModSnapshot`].
pub const MAX_MAP_MOD_LINES: usize = 16;

/// Minimum non-AFK elapsed seconds before computing hourly rates (`Div/hr`, `maps/hr`)
/// so brand-new sessions never display noisy infinity spikes.
pub const MIN_HOURLY_RATE_SECS: u64 = 60;

/// Minimum stash listings below which a stash-priced item without Exchange volume is thin.
pub const THIN_LISTING_THRESHOLD: i64 = 5;

/// Provenance of a loadout cost or loot valuation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceSource {
    /// Automatically populated from the league's live [`PriceIndexResponse`].
    #[default]
    LiveIndex,
    /// Explicitly entered or overridden by the player.
    Manual,
}

impl PriceSource {
    /// Short display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LiveIndex => "Live",
            Self::Manual => "Manual",
        }
    }
}

/// How a loot line entered a farming session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LootSource {
    /// Selected from the searchable `PriceIndex` quick-picker.
    #[default]
    Picker,
    /// Pasted from the Path of Exile clipboard (`Ctrl+C`).
    Clipboard,
    /// Imported from the desktop Price Check ledger.
    PriceCheckImport,
    /// Entered manually without a catalog entry.
    Manual,
}

impl LootSource {
    /// Concise source label for the loot ledger.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Picker => "Picker",
            Self::Clipboard => "Paste",
            Self::PriceCheckImport => "Price Check",
            Self::Manual => "Manual",
        }
    }
}

/// One consumable item invested per map or waystone run (map, scarab, tablet, emotion, etc.).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadoutItem {
    /// Display name (e.g. `"Ambush Scarab"`, `"Delirium Precursor Tablet"`).
    pub name: String,
    /// Optional canonical `PriceIndexEntry::lookup_key` for live price refreshes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup_key: Option<String>,
    /// Optional `PriceIndexEntry::base_type` disambiguating shared lookup keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_type: Option<String>,
    /// Optional `PriceIndexEntry::variant` disambiguating multi-variant entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// Optional cached server icon filename (`/icons/<file>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Quantity consumed per map/waystone (`> 0`; fractional values support multi-use tablets/chisels).
    pub quantity_per_map: f64,
    /// Per-unit cost in the session's `base_unit` (`>= 0`).
    pub unit_price_base: f64,
    /// Whether `unit_price_base` came from live index pricing or manual override.
    #[serde(default)]
    pub price_source: PriceSource,
}

impl LoadoutItem {
    /// Total per-map cost contributed by this item in `base_unit`.
    #[must_use]
    pub fn cost_per_map_base(&self) -> f64 {
        let cost = self.quantity_per_map * self.unit_price_base;
        if cost.is_finite() && cost >= 0.0 {
            cost
        } else {
            0.0
        }
    }

    /// Validates this loadout line.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error.
    pub fn validate(&self) -> Result<(), &'static str> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Loadout item name cannot be empty.");
        }
        if name.chars().count() > MAX_NAME_LEN {
            return Err("Loadout item name is too long.");
        }
        if !self.quantity_per_map.is_finite() || self.quantity_per_map <= 0.0 {
            return Err("Loadout quantity per map must be greater than zero.");
        }
        if !self.unit_price_base.is_finite() || self.unit_price_base < 0.0 {
            return Err("Loadout unit price must be zero or greater.");
        }
        Ok(())
    }
}

/// Reusable Atlas/Scarab or Waystone/Tablet farming preset scoped to `(game, realm, league)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingPreset {
    /// Stable monotonic local identifier.
    pub id: u64,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Preset / strategy name (e.g. `"T16 Strongbox Ambush"`, `"T15 Breach + Ritual"`).
    pub name: String,
    /// Optional concise note (Atlas tree / craft / tablet focus).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Consumables spent per map/waystone.
    #[serde(default)]
    pub loadout: Vec<LoadoutItem>,
    /// Optional extra flat cost per map in `base_unit` (Map Device craft, rolling orbs).
    #[serde(default)]
    pub extra_cost_per_map_base: f64,
    /// UTC Unix timestamp when created.
    pub created_at: i64,
    /// UTC Unix timestamp when last edited.
    pub updated_at: i64,
}

impl FarmingPreset {
    /// Total cost per map/waystone in the league's `base_unit`.
    #[must_use]
    pub fn cost_per_map_base(&self) -> f64 {
        let items: f64 = self
            .loadout
            .iter()
            .map(LoadoutItem::cost_per_map_base)
            .sum();
        let extra =
            if self.extra_cost_per_map_base.is_finite() && self.extra_cost_per_map_base >= 0.0 {
                self.extra_cost_per_map_base
            } else {
                0.0
            };
        items + extra
    }

    /// Validates preset metadata and loadout lines.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error.
    pub fn validate(&self) -> Result<(), &'static str> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Preset name cannot be empty.");
        }
        if name.chars().count() > MAX_NAME_LEN {
            return Err("Preset name must be 100 characters or fewer.");
        }
        if self.league.trim().is_empty() {
            return Err("Preset league cannot be empty.");
        }
        if self.notes.chars().count() > MAX_NOTES_LEN {
            return Err("Preset notes must be 240 characters or fewer.");
        }
        if self.loadout.len() > MAX_LOADOUT_ITEMS {
            return Err("A preset can have at most 32 loadout items.");
        }
        if !self.extra_cost_per_map_base.is_finite() || self.extra_cost_per_map_base < 0.0 {
            return Err("Extra cost per map must be zero or greater.");
        }
        for item in &self.loadout {
            item.validate()?;
        }
        Ok(())
    }

    /// Refreshes all [`PriceSource::LiveIndex`] loadout lines from `index`, returning
    /// how many items changed price (returns `0` when `index` belongs to another game or league).
    pub fn refresh_live_prices(&mut self, index: &PriceIndexResponse) -> usize {
        if index.game != self.game || index.league != self.league {
            return 0;
        }
        refresh_loadout_prices(&mut self.loadout, index)
    }
}

/// Snapshot of a rolled Map, Waystone, or Precursor Tablet pasted via `Ctrl+C`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapModSnapshot {
    /// Item title or base type (e.g. `"Crimson Temple Map"`, `"Waystone (Tier 15)"`).
    pub name: String,
    /// Item class header (e.g. `"Maps"`, `"Waystones"`, `"Tablets"`).
    pub item_class: String,
    /// Map tier (PoE 1) or Waystone tier (PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    /// Area / monster level when stated on the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    /// Delirium percentage when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delirium_pct: Option<u8>,
    /// Item Quantity percentage (`+X%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_pct: Option<u16>,
    /// Item Rarity percentage (`+X%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rarity_pct: Option<u16>,
    /// Monster Pack Size percentage (`+X%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_size_pct: Option<u16>,
    /// PoE 2 Waystone Drop Chance percentage (`+X%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waystone_drop_pct: Option<u16>,
    /// Concise modifier lines (implicit, enchant, explicit, fractured).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mod_lines: Vec<String>,
}

impl MapModSnapshot {
    /// Returns a compact summary badge string (for example `"T16 · 112% IIQ · 38% Pack"`).
    #[must_use]
    pub fn compact_summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(t) = self.tier {
            parts.push(format!("T{t}"));
        } else if let Some(lvl) = self.area_level {
            parts.push(format!("Lvl {lvl}"));
        }
        if let Some(q) = self.quantity_pct {
            parts.push(format!("{q}% IIQ"));
        }
        if let Some(r) = self.rarity_pct {
            parts.push(format!("{r}% IIR"));
        }
        if let Some(p) = self.pack_size_pct {
            parts.push(format!("{p}% Pack"));
        }
        if let Some(w) = self.waystone_drop_pct {
            parts.push(format!("{w}% Waystones"));
        }
        if let Some(d) = self.delirium_pct {
            parts.push(format!("{d}% Deli"));
        }
        if parts.is_empty() {
            format!("{} mods", self.mod_lines.len())
        } else {
            parts.join(" · ")
        }
    }
}

/// Extracts a [`MapModSnapshot`] from a pasted [`ParsedItem`] if it looks like a
/// Map, Waystone, Tablet, Contract, Blueprint, or Logbook (excluding Map Fragments / Scarabs).
#[must_use]
pub fn extract_map_mod_snapshot(item: &ParsedItem) -> Option<MapModSnapshot> {
    let cls_lower = item.item_class.trim().to_ascii_lowercase();
    if cls_lower.contains("fragment") || cls_lower.contains("scarab") {
        return None;
    }
    let is_map_class = matches!(
        cls_lower.as_str(),
        "maps"
            | "map"
            | "waystones"
            | "waystone"
            | "tablets"
            | "tablet"
            | "precursor tablets"
            | "expedition logbooks"
            | "logbooks"
            | "contracts"
            | "blueprints"
    );
    if item.map.is_none() && !is_map_class {
        return None;
    }

    let map = item.map.as_ref();
    let tier = map.and_then(|m| m.map_tier.or(m.waystone_tier));
    let area_level = map.and_then(|m| m.area_level);
    let delirium_pct = map.and_then(|m| m.delirium_pct);
    let quantity_pct = map.and_then(|m| m.item_quantity_pct);
    let rarity_pct = map.and_then(|m| m.item_rarity_pct);
    let pack_size_pct = map.and_then(|m| m.pack_size_pct);
    let waystone_drop_pct = map.and_then(|m| m.waystone_drop_pct);

    let title = if item.base_type.trim().is_empty() {
        item.name.trim().to_owned()
    } else if item.name.trim().is_empty() || item.name == item.base_type {
        item.base_type.trim().to_owned()
    } else {
        format!("{} ({})", item.base_type.trim(), item.name.trim())
    };

    let mod_lines: Vec<String> = item
        .mods
        .iter()
        .filter(|m| {
            matches!(
                m.kind,
                ModKind::Implicit | ModKind::Enchant | ModKind::Explicit | ModKind::Fractured
            )
        })
        .map(|m| m.text.trim().to_owned())
        .filter(|s| !s.is_empty())
        .take(MAX_MAP_MOD_LINES)
        .collect();

    Some(MapModSnapshot {
        name: title,
        item_class: item.item_class.clone(),
        tier,
        area_level,
        delirium_pct,
        quantity_pct,
        rarity_pct,
        pack_size_pct,
        waystone_drop_pct,
        mod_lines,
    })
}

/// One logged map/waystone instance inside a [`FarmingSession`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRun {
    /// Monotonic run number within the session (`1..=N`).
    pub id: u64,
    /// Human-readable area name or internal area ID.
    pub area_name: String,
    /// Area monster level when observed in `Client.txt` / `LatestClient.txt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    /// Authoritative `Client-Safe Instance ID` when observed (PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Seed-based deduplication key (`<area_id>:<seed>`) emitted by `Generating level`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_seed: Option<String>,
    /// UTC Unix timestamp when the player first entered this map instance.
    pub started_at: i64,
    /// UTC Unix timestamp when the player last exited this map instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    /// Accumulated non-AFK active seconds spent inside this map instance.
    #[serde(default)]
    pub active_secs: u64,
    /// Optional per-run investment override in `base_unit` (defaults to session loadout cost/map).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_override_base: Option<f64>,
    /// Optional rolled map/waystone/tablet snapshot pasted via `Ctrl+C`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_snapshot: Option<MapModSnapshot>,
}

/// One loot drop line recorded in a [`FarmingSession`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLootItem {
    /// Monotonic loot line ID within the session.
    pub id: u64,
    /// Display name (e.g. `"Divine Orb"`, `"The Apothecary"`).
    pub name: String,
    /// Optional canonical `PriceIndexEntry::lookup_key` for live price refreshes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup_key: Option<String>,
    /// Optional `PriceIndexEntry::base_type` disambiguating shared lookup keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_type: Option<String>,
    /// Optional `PriceIndexEntry::variant` disambiguating multi-variant entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// Optional cached server icon filename (`/icons/<file>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Quantity looted (`> 0`).
    pub quantity: f64,
    /// Per-unit immediate sale value in session `base_unit` (`>= 0`).
    pub unit_price_base: f64,
    /// Whether `unit_price_base` came from live index pricing or manual override.
    #[serde(default)]
    pub price_source: PriceSource,
    /// Capture workflow that created this loot line.
    #[serde(default)]
    pub source: LootSource,
    /// `true` when the underlying market listing count is thin (`< 5` listings).
    #[serde(default)]
    pub thin: bool,
    /// UTC Unix timestamp when added.
    pub added_at: i64,
    /// Optional `PriceHistoryEntry::id` when imported from Price Check (prevents duplicates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_history_id: Option<u64>,
}

impl SessionLootItem {
    /// Total immediate sale value of this loot line in `base_unit`.
    #[must_use]
    pub fn total_value_base(&self) -> f64 {
        let total = self.quantity * self.unit_price_base;
        if total.is_finite() && total >= 0.0 {
            total
        } else {
            0.0
        }
    }

    /// Validates this loot line.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error.
    pub fn validate(&self) -> Result<(), &'static str> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Loot item name cannot be empty.");
        }
        if name.chars().count() > MAX_NAME_LEN {
            return Err("Loot item name is too long.");
        }
        if !self.quantity.is_finite() || self.quantity <= 0.0 {
            return Err("Loot quantity must be greater than zero.");
        }
        if !self.unit_price_base.is_finite() || self.unit_price_base < 0.0 {
            return Err("Loot unit price must be zero or greater.");
        }
        Ok(())
    }
}

/// Lifecycle state of a [`FarmingSession`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionStatus {
    /// Session is actively recording elapsed time and `Client.txt` map runs.
    #[default]
    Active,
    /// Session timers and automatic map detection are paused.
    Paused,
    /// Session has been finalized.
    Completed {
        /// UTC Unix timestamp when the session was completed.
        ended_at: i64,
    },
}

/// One map/waystone farming session scoped to `(game, realm, league)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingSession {
    /// Stable monotonic local identifier.
    pub id: u64,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Session display name.
    pub name: String,
    /// Strategy name used to group sessions in side-by-side comparison.
    pub strategy_name: String,
    /// Optional preset ID this session was started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<u64>,
    /// Base pricing unit for this league (`"c"` in PoE 1, `"ex"` or `"c"` in PoE 2).
    pub base_unit: String,
    /// Live Divine Orb conversion rate (`1 div = X base_unit`) recorded for this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Per-map consumable loadout snapshot for this session.
    #[serde(default)]
    pub loadout: Vec<LoadoutItem>,
    /// Optional extra flat cost per map in `base_unit` (Map Device craft, rolling orbs).
    #[serde(default)]
    pub extra_cost_per_map_base: f64,
    /// UTC Unix timestamp when the session started.
    pub started_at: i64,
    /// Lifecycle status (`Active`, `Paused`, `Completed`).
    #[serde(default)]
    pub status: SessionStatus,
    /// Accumulated non-AFK seconds spent in `ZoneKind::Map` (or manual stopwatch time).
    #[serde(default)]
    pub active_map_secs: u64,
    /// Accumulated non-AFK seconds spent in hideout/town between maps while active.
    #[serde(default)]
    pub hideout_secs: u64,
    /// Accumulated AFK seconds while active (excluded from Div/hr denominator).
    #[serde(default)]
    pub afk_secs: u64,
    /// Additional manual map count beyond `runs.len()` (when `Client.txt` is off or adjusted).
    #[serde(default)]
    pub manual_map_count: u32,
    /// Logged individual map/waystone runs.
    #[serde(default)]
    pub runs: Vec<SessionRun>,
    /// Recorded loot drops valued at immediate sell prices.
    #[serde(default)]
    pub loot: Vec<SessionLootItem>,
    /// Optional session notes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Next monotonic run ID within this session.
    #[serde(default = "default_one")]
    pub next_run_id: u64,
    /// Next monotonic loot ID within this session.
    #[serde(default = "default_one")]
    pub next_loot_id: u64,
    /// Legacy overflow `Client-Safe Instance ID` field retained for lossless JSON migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_overflow_instance_id: Option<String>,
    /// Legacy overflow seed/area key field retained for lossless JSON migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_overflow_instance_seed: Option<String>,
    /// Rolled map/waystone/tablet snapshot pasted in hideout, consumed on the next map entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_map_snapshot: Option<MapModSnapshot>,
}

const fn default_one() -> u64 {
    1
}

impl FarmingSession {
    /// Returns `true` when this session is currently active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self.status, SessionStatus::Active)
    }

    /// Returns `true` when this session is paused.
    #[must_use]
    pub const fn is_paused(&self) -> bool {
        matches!(self.status, SessionStatus::Paused)
    }

    /// Returns `true` when this session is completed.
    #[must_use]
    pub const fn is_completed(&self) -> bool {
        matches!(self.status, SessionStatus::Completed { .. })
    }

    /// Total cost per map from loadout items + extra flat cost in `base_unit`.
    #[must_use]
    pub fn cost_per_map_base(&self) -> f64 {
        let items: f64 = self
            .loadout
            .iter()
            .map(LoadoutItem::cost_per_map_base)
            .sum();
        let extra =
            if self.extra_cost_per_map_base.is_finite() && self.extra_cost_per_map_base >= 0.0 {
                self.extra_cost_per_map_base
            } else {
                0.0
            };
        items + extra
    }

    /// Total map count (`runs.len() + manual_map_count`).
    #[must_use]
    pub fn total_map_count(&self) -> u32 {
        let logged = u32::try_from(self.runs.len()).unwrap_or(u32::MAX);
        logged.saturating_add(self.manual_map_count)
    }

    /// Computes full investment, loot, profit, ROI, and Div/hr metrics for this session.
    #[must_use]
    pub fn metrics(&self) -> SessionMetrics {
        compute_session_metrics(self)
    }

    /// Records or resumes a map run observed from `Client.txt` / `LatestClient.txt`.
    ///
    /// Matches against both `instance_id` (`Client-Safe Instance ID`) and `instance_seed`
    /// (`<area_id>:<seed>`) so portal re-entries and delayed `Client-Safe Instance ID`
    /// lines upgrade the same run in place without double-counting. Returns `true` if a
    /// new run was counted.
    pub fn enter_map_run(
        &mut self,
        area_name: &str,
        area_level: Option<u8>,
        instance_id: Option<&str>,
        instance_seed: Option<&str>,
        now: i64,
    ) -> bool {
        let clean_name = area_name.trim();
        let display = if clean_name.is_empty() {
            "Map".to_owned()
        } else {
            clean_name.to_owned()
        };

        if let Some(last) = self.runs.last_mut() {
            let id_matches = match (last.instance_id.as_deref(), instance_id) {
                (Some(prev), Some(curr)) => prev == curr,
                _ => false,
            };
            let seed_matches = match (last.instance_seed.as_deref(), instance_seed) {
                (Some(prev), Some(curr)) => prev == curr,
                _ => false,
            };
            let name_fallback = last.ended_at.is_none()
                && last.instance_id.is_none()
                && last.instance_seed.is_none()
                && instance_id.is_none()
                && instance_seed.is_none()
                && last.area_name.eq_ignore_ascii_case(&display);

            let same_instance = id_matches
                || (seed_matches
                    && (last.instance_id.is_none()
                        || instance_id.is_none()
                        || last.instance_id.as_deref() == instance_id))
                || name_fallback;

            if same_instance {
                if !clean_name.is_empty() {
                    last.area_name = display;
                }
                if area_level.is_some() {
                    last.area_level = area_level;
                }
                if last.instance_id.is_none()
                    && let Some(cid) = instance_id
                {
                    last.instance_id = Some(cid.to_owned());
                }
                if last.instance_seed.is_none()
                    && let Some(seed) = instance_seed
                {
                    last.instance_seed = Some(seed.to_owned());
                }
                last.ended_at = None;
                return false;
            }
            if last.ended_at.is_none() {
                last.ended_at = Some(now);
            }
        }

        let id = self.next_run_id.max(1);
        self.next_run_id = id.wrapping_add(1);
        let attached_snapshot = self.pending_map_snapshot.take();
        let resolved_level =
            area_level.or_else(|| attached_snapshot.as_ref().and_then(|s| s.area_level));
        self.runs.push(SessionRun {
            id,
            area_name: display,
            area_level: resolved_level,
            instance_id: instance_id.map(str::to_owned),
            instance_seed: instance_seed.map(str::to_owned),
            started_at: now,
            ended_at: None,
            active_secs: 0,
            cost_override_base: None,
            map_snapshot: attached_snapshot,
        });
        true
    }

    /// Marks the currently open map run (if any) as exited at `now`.
    pub fn leave_map_run(&mut self, now: i64) {
        if let Some(last) = self.runs.last_mut()
            && last.ended_at.is_none()
        {
            last.ended_at = Some(now);
        }
    }

    /// Adds `delta_secs` to active map time and the open run (if any).
    pub fn tick_map_secs(&mut self, delta_secs: u64) {
        self.active_map_secs = self.active_map_secs.saturating_add(delta_secs);
        if let Some(last) = self.runs.last_mut()
            && last.ended_at.is_none()
        {
            last.active_secs = last.active_secs.saturating_add(delta_secs);
        }
    }

    /// Adds `delta_secs` to hideout/town prep time.
    pub fn tick_hideout_secs(&mut self, delta_secs: u64) {
        self.hideout_secs = self.hideout_secs.saturating_add(delta_secs);
    }

    /// Adds `delta_secs` to excluded AFK time.
    pub fn tick_afk_secs(&mut self, delta_secs: u64) {
        self.afk_secs = self.afk_secs.saturating_add(delta_secs);
    }

    /// Attaches a pasted [`MapModSnapshot`] to the currently active open run (when inside a
    /// map without a snapshot). When outside a map and `client_log_enabled` is `true`, queues
    /// the snapshot on `pending_map_snapshot` so the next `enter_map_run` attaches it without
    /// double-counting; in manual mode (`client_log_enabled == false`), creates a run immediately.
    /// Returns `true` when queued for the next map entry.
    pub fn attach_map_snapshot(
        &mut self,
        snapshot: MapModSnapshot,
        now: i64,
        client_log_enabled: bool,
    ) -> bool {
        if let Some(last) = self.runs.last_mut()
            && last.ended_at.is_none()
            && last.map_snapshot.is_none()
        {
            if let Some(lvl) = snapshot.area_level
                && last.area_level.is_none()
            {
                last.area_level = Some(lvl);
            }
            last.map_snapshot = Some(snapshot);
            return false;
        }
        if client_log_enabled {
            self.pending_map_snapshot = Some(snapshot);
            return true;
        }
        let area_name = snapshot.name.clone();
        let area_level = snapshot.area_level;
        let id = self.next_run_id.max(1);
        self.next_run_id = id.wrapping_add(1);
        self.runs.push(SessionRun {
            id,
            area_name,
            area_level,
            instance_id: None,
            instance_seed: None,
            started_at: now,
            ended_at: Some(now),
            active_secs: 0,
            cost_override_base: None,
            map_snapshot: Some(snapshot),
        });
        false
    }

    /// Adds or merges a loot line into this session.
    ///
    /// When `item.price_history_id` is already present in the session, skips the
    /// duplicate and returns `Ok(existing_id)`. When `merge_matching` is `true` and
    /// an existing line shares the same `(lookup_key, name, unit_price_base, price_source)`
    /// (with no `price_history_id`), increments its quantity in place so rapid loot
    /// tallying stays compact.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or capacity error.
    pub fn add_loot_item(
        &mut self,
        mut item: SessionLootItem,
        merge_matching: bool,
    ) -> Result<u64, &'static str> {
        trim_in_place(&mut item.name);
        item.validate()?;

        if let Some(hist_id) = item.price_history_id
            && let Some(existing) = self
                .loot
                .iter()
                .find(|l| l.price_history_id == Some(hist_id))
        {
            return Ok(existing.id);
        }

        if merge_matching
            && item.price_history_id.is_none()
            && let Some(existing) = self.loot.iter_mut().find(|l| {
                l.price_history_id.is_none()
                    && l.price_source == item.price_source
                    && l.lookup_key == item.lookup_key
                    && l.base_type == item.base_type
                    && l.variant == item.variant
                    && l.name.eq_ignore_ascii_case(&item.name)
                    && (l.unit_price_base - item.unit_price_base).abs() < 1e-6
            })
        {
            existing.quantity += item.quantity;
            existing.added_at = item.added_at.max(existing.added_at);
            if existing.icon.is_none() {
                existing.icon = item.icon;
            }
            return Ok(existing.id);
        }

        let id = self.next_loot_id.max(1);
        self.next_loot_id = id.wrapping_add(1);
        item.id = id;
        self.loot.insert(0, item);
        Ok(id)
    }

    /// Updates quantity and unit price of loot line `loot_id`.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or missing-item error.
    pub fn update_loot_item(
        &mut self,
        loot_id: u64,
        quantity: f64,
        unit_price_base: f64,
        price_source: PriceSource,
    ) -> Result<(), &'static str> {
        if !quantity.is_finite() || quantity <= 0.0 {
            return Err("Loot quantity must be greater than zero.");
        }
        if !unit_price_base.is_finite() || unit_price_base < 0.0 {
            return Err("Loot unit price must be zero or greater.");
        }
        let Some(line) = self.loot.iter_mut().find(|l| l.id == loot_id) else {
            return Err("Loot line could not be found.");
        };
        line.quantity = quantity;
        line.unit_price_base = unit_price_base;
        line.price_source = price_source;
        Ok(())
    }

    /// Removes loot line `loot_id`, returning `true` when found.
    pub fn remove_loot_item(&mut self, loot_id: u64) -> bool {
        let Some(pos) = self.loot.iter().position(|l| l.id == loot_id) else {
            return false;
        };
        self.loot.remove(pos);
        true
    }

    /// Refreshes all [`PriceSource::LiveIndex`] loadout and loot lines plus `divine_rate`
    /// from `index`. Returns `0` when `index` belongs to another game or league, or when
    /// `index.base_unit` differs from an already-populated session's `base_unit`.
    pub fn refresh_live_prices(&mut self, index: &PriceIndexResponse) -> usize {
        if index.game != self.game || index.league != self.league {
            return 0;
        }
        let unit_matches = index.base_unit.eq_ignore_ascii_case(&self.base_unit);
        let session_empty = self.loadout.is_empty()
            && self.loot.is_empty()
            && self.extra_cost_per_map_base == 0.0
            && !self.runs.iter().any(|r| r.cost_override_base.is_some());
        if !unit_matches {
            if session_empty && !index.base_unit.trim().is_empty() {
                self.base_unit.clone_from(&index.base_unit);
            } else {
                return 0;
            }
        }
        if let Some(rate) = index.divine_rate.filter(|v| v.is_finite() && *v > 0.0) {
            self.divine_rate = Some(rate);
        }
        let mut updated = refresh_loadout_prices(&mut self.loadout, index);
        for loot in &mut self.loot {
            if loot.price_source != PriceSource::LiveIndex {
                continue;
            }
            let has_variant_scope = loot.base_type.is_some() || loot.variant.is_some();
            let entry = loot
                .lookup_key
                .as_deref()
                .and_then(|k| {
                    find_index_entry_by_key(
                        index,
                        k,
                        loot.base_type.as_deref(),
                        loot.variant.as_deref(),
                    )
                })
                .or_else(|| {
                    (!has_variant_scope)
                        .then(|| find_index_entry_by_name(index, &loot.name))
                        .flatten()
                });
            if let Some(e) = entry
                && let Some(price) = resolve_loot_unit_price(e)
            {
                if (loot.unit_price_base - price).abs() > 1e-6 {
                    loot.unit_price_base = price;
                    updated += 1;
                }
                loot.thin = is_entry_thin(e);
                if loot.icon.is_none() {
                    loot.icon.clone_from(&e.icon_file);
                }
            }
        }
        updated
    }
}

/// Pure computed P&L, timing, and hourly metrics for one [`FarmingSession`].
#[derive(Debug, Clone, PartialEq)]
pub struct SessionMetrics {
    /// Total maps/waystones counted (`runs.len() + manual_map_count`).
    pub map_count: u32,
    /// Per-map investment from loadout + extra cost in `base_unit`.
    pub cost_per_map_base: f64,
    /// Total investment across all maps in `base_unit`.
    pub total_investment_base: f64,
    /// Total investment in Divine Orbs when `divine_rate` is known.
    pub total_investment_div: Option<f64>,
    /// Gross immediate-sale value of recorded loot in `base_unit`.
    pub gross_loot_base: f64,
    /// Gross loot in Divine Orbs when `divine_rate` is known.
    pub gross_loot_div: Option<f64>,
    /// Net profit (`gross_loot_base - total_investment_base`) in `base_unit`.
    pub net_profit_base: f64,
    /// Net profit in Divine Orbs when `divine_rate` is known.
    pub net_profit_div: Option<f64>,
    /// Net profit per map in `base_unit` (`None` when `map_count == 0`).
    pub profit_per_map_base: Option<f64>,
    /// Net profit per map in Divine Orbs (`None` when `map_count == 0` or no Divine rate).
    pub profit_per_map_div: Option<f64>,
    /// Return on investment (`net_profit_base / total_investment_base`) when investment > 0.
    pub roi: Option<f64>,
    /// Non-AFK elapsed time (`active_map_secs + hideout_secs`).
    pub total_active_secs: u64,
    /// Non-AFK seconds spent inside maps.
    pub active_map_secs: u64,
    /// Non-AFK seconds spent in hideout/town.
    pub hideout_secs: u64,
    /// Fraction of non-AFK session time spent inside maps (`0.0..=1.0`).
    pub map_time_share: Option<f64>,
    /// Realized net profit per hour in Divine Orbs (requires `total_active_secs >= 60`).
    pub div_per_hour: Option<f64>,
    /// Realized net profit per hour in `base_unit` (requires `total_active_secs >= 60`).
    pub base_per_hour: Option<f64>,
    /// Maps completed per hour (requires `total_active_secs >= 60` and `map_count > 0`).
    pub maps_per_hour: Option<f64>,
    /// Average active seconds per map (`None` when `map_count == 0`).
    pub avg_map_secs: Option<f64>,
    /// Share (`0.0..=1.0`) of gross loot value coming from thin listings (`< 5` listings).
    pub thin_loot_share: f64,
}

/// Computes pure [`SessionMetrics`] for `session`.
#[must_use]
pub fn compute_session_metrics(session: &FarmingSession) -> SessionMetrics {
    let map_count = session.total_map_count();
    let cost_per_map_base = session.cost_per_map_base();

    let runs_investment: f64 = session
        .runs
        .iter()
        .map(|run| {
            run.cost_override_base
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(cost_per_map_base)
        })
        .sum();
    let total_investment_base =
        runs_investment + f64::from(session.manual_map_count) * cost_per_map_base;

    let gross_loot_base: f64 = session
        .loot
        .iter()
        .map(SessionLootItem::total_value_base)
        .sum();
    let thin_loot_base: f64 = session
        .loot
        .iter()
        .filter(|l| l.thin)
        .map(SessionLootItem::total_value_base)
        .sum();
    let thin_loot_share = if gross_loot_base > 0.0 {
        (thin_loot_base / gross_loot_base).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let net_profit_base = gross_loot_base - total_investment_base;
    let div_rate = session.divine_rate.filter(|v| v.is_finite() && *v > 0.0);

    let to_div = |base: f64| div_rate.map(|r| base / r);
    let total_investment_div = to_div(total_investment_base);
    let gross_loot_div = to_div(gross_loot_base);
    let net_profit_div = to_div(net_profit_base);

    let profit_per_map_base = (map_count > 0).then(|| net_profit_base / f64::from(map_count));
    let profit_per_map_div = profit_per_map_base.and_then(to_div);
    let roi = (total_investment_base > 0.0).then_some(net_profit_base / total_investment_base);

    let active_map_secs = session.active_map_secs;
    let hideout_secs = session.hideout_secs;
    let total_active_secs = active_map_secs.saturating_add(hideout_secs);
    #[allow(clippy::cast_precision_loss)]
    let total_secs_f = total_active_secs as f64;
    #[allow(clippy::cast_precision_loss)]
    let map_secs_f = active_map_secs as f64;

    let map_time_share =
        (total_active_secs > 0).then(|| (map_secs_f / total_secs_f).clamp(0.0, 1.0));
    let hours = total_secs_f / 3600.0;
    let base_per_hour =
        (total_active_secs >= MIN_HOURLY_RATE_SECS).then_some(net_profit_base / hours);
    let div_per_hour = (total_active_secs >= MIN_HOURLY_RATE_SECS)
        .then(|| net_profit_div.map(|d| d / hours))
        .flatten();
    let maps_per_hour = (total_active_secs >= MIN_HOURLY_RATE_SECS && map_count > 0)
        .then(|| f64::from(map_count) / hours);
    let avg_map_secs =
        (map_count > 0 && active_map_secs > 0).then(|| map_secs_f / f64::from(map_count));

    SessionMetrics {
        map_count,
        cost_per_map_base,
        total_investment_base,
        total_investment_div,
        gross_loot_base,
        gross_loot_div,
        net_profit_base,
        net_profit_div,
        profit_per_map_base,
        profit_per_map_div,
        roi,
        total_active_secs,
        active_map_secs,
        hideout_secs,
        map_time_share,
        div_per_hour,
        base_per_hour,
        maps_per_hour,
        avg_map_secs,
        thin_loot_share,
    }
}

/// Aggregated side-by-side performance row for one farming strategy across sessions.
#[derive(Debug, Clone, PartialEq)]
pub struct StrategyComparisonRow {
    /// Strategy name (grouping key).
    pub strategy_name: String,
    /// Base display unit across aggregated sessions.
    pub base_unit: String,
    /// Number of sessions included.
    pub session_count: usize,
    /// Total maps/waystones completed.
    pub total_maps: u32,
    /// Total non-AFK session seconds (`active_map_secs + hideout_secs`).
    pub total_active_secs: u64,
    /// Total active mapping seconds.
    pub active_map_secs: u64,
    /// Total investment in `base_unit`.
    pub total_investment_base: f64,
    /// Total gross loot in `base_unit`.
    pub gross_loot_base: f64,
    /// Total net profit in `base_unit`.
    pub net_profit_base: f64,
    /// Total net profit in Divine Orbs (present when every session has a Divine rate or fallback).
    pub net_profit_div: Option<f64>,
    /// Weighted net profit per map in `base_unit`.
    pub profit_per_map_base: Option<f64>,
    /// Weighted net profit per map in Divine Orbs.
    pub profit_per_map_div: Option<f64>,
    /// Aggregate return on investment (`net_profit_base / total_investment_base`).
    pub roi: Option<f64>,
    /// Aggregate realized Div/hr across all non-AFK time (`total_active_secs >= 60`).
    pub div_per_hour: Option<f64>,
    /// Aggregate realized base currency per hour.
    pub base_per_hour: Option<f64>,
    /// Aggregate maps per hour.
    pub maps_per_hour: Option<f64>,
}

struct StrategyAcc {
    display_name: String,
    base_unit: String,
    session_count: usize,
    total_maps: u32,
    total_active_secs: u64,
    active_map_secs: u64,
    total_investment_base: f64,
    gross_loot_base: f64,
    net_profit_base: f64,
    net_profit_div_sum: f64,
    all_have_div: bool,
}

impl StrategyAcc {
    fn into_row(self) -> StrategyComparisonRow {
        let net_profit_div = self.all_have_div.then_some(self.net_profit_div_sum);
        let profit_per_map_base =
            (self.total_maps > 0).then(|| self.net_profit_base / f64::from(self.total_maps));
        let profit_per_map_div = (self.total_maps > 0)
            .then(|| net_profit_div.map(|d| d / f64::from(self.total_maps)))
            .flatten();
        let roi = (self.total_investment_base > 0.0)
            .then_some(self.net_profit_base / self.total_investment_base);
        #[allow(clippy::cast_precision_loss)]
        let hours = (self.total_active_secs as f64) / 3600.0;
        let base_per_hour = (self.total_active_secs >= MIN_HOURLY_RATE_SECS)
            .then_some(self.net_profit_base / hours);
        let div_per_hour = (self.total_active_secs >= MIN_HOURLY_RATE_SECS)
            .then(|| net_profit_div.map(|d| d / hours))
            .flatten();
        let maps_per_hour = (self.total_active_secs >= MIN_HOURLY_RATE_SECS && self.total_maps > 0)
            .then(|| f64::from(self.total_maps) / hours);

        StrategyComparisonRow {
            strategy_name: self.display_name,
            base_unit: self.base_unit,
            session_count: self.session_count,
            total_maps: self.total_maps,
            total_active_secs: self.total_active_secs,
            active_map_secs: self.active_map_secs,
            total_investment_base: self.total_investment_base,
            gross_loot_base: self.gross_loot_base,
            net_profit_base: self.net_profit_base,
            net_profit_div,
            profit_per_map_base,
            profit_per_map_div,
            roi,
            div_per_hour,
            base_per_hour,
            maps_per_hour,
        }
    }
}

/// Aggregates sessions belonging to `(game, realm, league)` by strategy name,
/// sorted descending by realized `div_per_hour` (falling back to `base_per_hour`,
/// then `net_profit_base`).
#[must_use]
pub fn compare_strategies(
    sessions: &[FarmingSession],
    game: Game,
    realm: Realm,
    league: &str,
    fallback_divine_rate: Option<f64>,
) -> Vec<StrategyComparisonRow> {
    let fallback_rate = fallback_divine_rate.filter(|v| v.is_finite() && *v > 0.0);
    let mut groups: BTreeMap<String, StrategyAcc> = BTreeMap::new();

    for s in sessions
        .iter()
        .filter(|s| s.game == game && s.realm == realm && s.league == league)
    {
        let label = s.strategy_name.trim();
        let display_name = if label.is_empty() {
            s.name.trim().to_owned()
        } else {
            label.to_owned()
        };
        let key = display_name.to_ascii_lowercase();
        let m = compute_session_metrics(s);
        let session_div = m
            .net_profit_div
            .or_else(|| fallback_rate.map(|r| m.net_profit_base / r));

        let entry = groups.entry(key).or_insert_with(|| StrategyAcc {
            display_name,
            base_unit: s.base_unit.clone(),
            session_count: 0,
            total_maps: 0,
            total_active_secs: 0,
            active_map_secs: 0,
            total_investment_base: 0.0,
            gross_loot_base: 0.0,
            net_profit_base: 0.0,
            net_profit_div_sum: 0.0,
            all_have_div: true,
        });

        entry.session_count += 1;
        entry.total_maps = entry.total_maps.saturating_add(m.map_count);
        entry.total_active_secs = entry.total_active_secs.saturating_add(m.total_active_secs);
        entry.active_map_secs = entry.active_map_secs.saturating_add(m.active_map_secs);
        entry.total_investment_base += m.total_investment_base;
        entry.gross_loot_base += m.gross_loot_base;
        entry.net_profit_base += m.net_profit_base;
        match session_div {
            Some(d) => entry.net_profit_div_sum += d,
            None => entry.all_have_div = false,
        }
    }

    let mut rows: Vec<StrategyComparisonRow> =
        groups.into_values().map(StrategyAcc::into_row).collect();

    rows.sort_by(|a, b| {
        b.div_per_hour
            .partial_cmp(&a.div_per_hour)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.base_per_hour
                    .partial_cmp(&a.base_per_hour)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                b.net_profit_base
                    .partial_cmp(&a.net_profit_base)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                a.strategy_name
                    .to_ascii_lowercase()
                    .cmp(&b.strategy_name.to_ascii_lowercase())
            })
    });
    rows
}

fn trim_in_place(s: &mut String) {
    let trimmed = s.trim();
    if trimmed.len() == s.len() {
        return;
    }
    let start = trimmed.as_ptr() as usize - s.as_ptr() as usize;
    let len = trimmed.len();
    if start > 0 {
        s.drain(..start);
    }
    s.truncate(len);
}

/// Persisted root store for farming presets and sessions (`sessions.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionsStore {
    /// JSON schema version.
    pub schema_version: u32,
    /// Next monotonic preset ID.
    pub next_preset_id: u64,
    /// Next monotonic session ID.
    pub next_session_id: u64,
    /// Saved Atlas/Scarab or Waystone/Tablet strategy presets.
    pub presets: Vec<FarmingPreset>,
    /// Tracked farming sessions (newest first).
    pub sessions: Vec<FarmingSession>,
}

impl Default for SessionsStore {
    fn default() -> Self {
        Self {
            schema_version: SESSIONS_SCHEMA_VERSION,
            next_preset_id: 1,
            next_session_id: 1,
            presets: Vec::new(),
            sessions: Vec::new(),
        }
    }
}

impl SessionsStore {
    /// Ensures monotonic ID counters stay ahead of all loaded IDs.
    pub fn normalize_counters(&mut self) {
        let max_preset = self.presets.iter().map(|p| p.id).max().unwrap_or(0);
        if self.next_preset_id <= max_preset {
            self.next_preset_id = max_preset.saturating_add(1);
        }
        let max_session = self.sessions.iter().map(|s| s.id).max().unwrap_or(0);
        if self.next_session_id <= max_session {
            self.next_session_id = max_session.saturating_add(1);
        }
        for s in &mut self.sessions {
            let max_run = s.runs.iter().map(|r| r.id).max().unwrap_or(0);
            if s.next_run_id <= max_run {
                s.next_run_id = max_run.saturating_add(1);
            }
            let max_loot = s.loot.iter().map(|l| l.id).max().unwrap_or(0);
            if s.next_loot_id <= max_loot {
                s.next_loot_id = max_loot.saturating_add(1);
            }
        }
    }

    /// Returns presets matching `(game, realm, league)`.
    #[must_use]
    pub fn presets_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&FarmingPreset> {
        self.presets
            .iter()
            .filter(|p| p.game == game && p.realm == realm && p.league == league)
            .collect()
    }

    /// Returns sessions matching `(game, realm, league)`.
    #[must_use]
    pub fn sessions_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&FarmingSession> {
        self.sessions
            .iter()
            .filter(|s| s.game == game && s.realm == realm && s.league == league)
            .collect()
    }

    /// Returns the currently active session for `(game, realm, league)`, if any.
    #[must_use]
    pub fn active_session_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Option<&FarmingSession> {
        self.sessions
            .iter()
            .find(|s| s.game == game && s.realm == realm && s.league == league && s.is_active())
    }

    /// Adds a validated [`FarmingPreset`], assigning its monotonic ID.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or capacity error.
    pub fn add_preset(&mut self, mut preset: FarmingPreset) -> Result<u64, &'static str> {
        trim_in_place(&mut preset.name);
        trim_in_place(&mut preset.notes);
        preset.validate()?;
        let id = self.next_preset_id.max(1);
        self.next_preset_id = id.wrapping_add(1);
        preset.id = id;
        self.presets.insert(0, preset);
        Ok(id)
    }

    /// Replaces an existing [`FarmingPreset`] by ID.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or missing-preset error.
    pub fn update_preset(&mut self, mut updated: FarmingPreset) -> Result<(), &'static str> {
        trim_in_place(&mut updated.name);
        trim_in_place(&mut updated.notes);
        updated.validate()?;
        let Some(slot) = self.presets.iter_mut().find(|p| p.id == updated.id) else {
            return Err("Preset could not be found.");
        };
        *slot = updated;
        Ok(())
    }

    /// Removes preset `id`, returning it when found.
    pub fn remove_preset(&mut self, id: u64) -> Option<FarmingPreset> {
        let pos = self.presets.iter().position(|p| p.id == id)?;
        Some(self.presets.remove(pos))
    }

    /// Restores a previously removed preset (used by Undo).
    pub fn restore_preset(&mut self, preset: FarmingPreset) -> bool {
        if self.presets.iter().any(|p| p.id == preset.id) {
            return false;
        }
        self.presets.insert(0, preset);
        true
    }

    /// Starts a new active [`FarmingSession`], automatically pausing any other active
    /// session for the same `game` so `Client.txt` events route unambiguously to one session.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or capacity error.
    pub fn start_session(
        &mut self,
        mut session: FarmingSession,
        now: i64,
    ) -> Result<u64, &'static str> {
        trim_in_place(&mut session.name);
        trim_in_place(&mut session.strategy_name);
        trim_in_place(&mut session.notes);
        if session.name.is_empty() {
            return Err("Session name cannot be empty.");
        }
        if session.name.chars().count() > MAX_NAME_LEN {
            return Err("Session name must be 100 characters or fewer.");
        }
        if session.strategy_name.is_empty() {
            session.strategy_name.clone_from(&session.name);
        }
        if session.strategy_name.chars().count() > MAX_NAME_LEN {
            return Err("Strategy name must be 100 characters or fewer.");
        }
        if session.notes.chars().count() > MAX_NOTES_LEN {
            return Err("Session notes must be 240 characters or fewer.");
        }
        if session.league.trim().is_empty() {
            return Err("Session league cannot be empty.");
        }
        if session.loadout.len() > MAX_LOADOUT_ITEMS {
            return Err("A session can have at most 32 loadout items.");
        }
        for item in &session.loadout {
            item.validate()?;
        }
        if !session.extra_cost_per_map_base.is_finite() || session.extra_cost_per_map_base < 0.0 {
            return Err("Extra cost per map must be zero or greater.");
        }

        // Pause any other active session for the same game so Client.txt runs have a single owner.
        for other in &mut self.sessions {
            if other.game == session.game && other.is_active() {
                other.leave_map_run(now);
                other.status = SessionStatus::Paused;
            }
        }

        let id = self.next_session_id.max(1);
        self.next_session_id = id.wrapping_add(1);
        session.id = id;
        session.status = SessionStatus::Active;
        session.started_at = now;
        self.sessions.insert(0, session);
        Ok(id)
    }

    /// Pauses session `id`. Returns `true` if status changed.
    pub fn pause_session(&mut self, id: u64, now: i64) -> bool {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return false;
        };
        if !s.is_active() {
            return false;
        }
        s.leave_map_run(now);
        s.status = SessionStatus::Paused;
        true
    }

    /// Resumes session `id` (from `Paused` or `Completed`), pausing any other active
    /// session for the same game. Returns `true` if status changed.
    pub fn resume_session(&mut self, id: u64, now: i64) -> bool {
        let Some(target_game) = self.sessions.iter().find(|s| s.id == id).map(|s| s.game) else {
            return false;
        };
        for other in &mut self.sessions {
            if other.game == target_game && other.id != id && other.is_active() {
                other.leave_map_run(now);
                other.status = SessionStatus::Paused;
            }
        }
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return false;
        };
        if s.is_active() {
            return false;
        }
        s.status = SessionStatus::Active;
        true
    }

    /// Marks session `id` completed at `now`. Returns `true` if status changed.
    pub fn complete_session(&mut self, id: u64, now: i64) -> bool {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return false;
        };
        if s.is_completed() {
            return false;
        }
        s.leave_map_run(now);
        s.status = SessionStatus::Completed { ended_at: now };
        true
    }

    /// Removes session `id`, returning it for undo support.
    pub fn remove_session(&mut self, id: u64) -> Option<FarmingSession> {
        let pos = self.sessions.iter().position(|s| s.id == id)?;
        Some(self.sessions.remove(pos))
    }

    /// Restores a previously deleted session (used by Undo).
    ///
    /// Preserves the single-active-session-per-game invariant: if `session` was
    /// `Active` while another session for the same game is now `Active`, the
    /// restored session is paused cleanly.
    pub fn restore_session(&mut self, mut session: FarmingSession, now: i64) -> bool {
        if self.sessions.iter().any(|s| s.id == session.id) {
            return false;
        }
        if session.is_active()
            && self
                .sessions
                .iter()
                .any(|other| other.game == session.game && other.is_active())
        {
            session.leave_map_run(now);
            session.status = SessionStatus::Paused;
        }
        let insert_idx = self
            .sessions
            .iter()
            .position(|s| s.started_at < session.started_at)
            .unwrap_or(self.sessions.len());
        self.sessions.insert(insert_idx, session);
        true
    }
}

/// Immediate buy cost for one loadout consumable in `base_unit` (`exchange_buy` ask first,
/// falling back to `base_value`).
#[must_use]
pub fn resolve_loadout_unit_price(entry: &PriceIndexEntry) -> Option<f64> {
    entry
        .exchange_buy
        .or(entry.base_value)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Immediate sell ("profit now") value for one looted item in `base_unit` (`exchange_sell`
/// bid first, falling back to `base_value`).
#[must_use]
pub fn resolve_loot_unit_price(entry: &PriceIndexEntry) -> Option<f64> {
    entry
        .exchange_sell
        .or(entry.base_value)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Returns `true` when `entry` is thin-liquidity (`< 5` stash listings and no positive 24h Exchange volume).
#[must_use]
pub fn is_entry_thin(entry: &PriceIndexEntry) -> bool {
    let has_exchange_vol = entry.volume_24h.is_some_and(|v| v.is_finite() && v > 0.0);
    !has_exchange_vol && entry.listings.is_some_and(|l| l < THIN_LISTING_THRESHOLD)
}

fn find_index_entry_by_key<'a>(
    index: &'a PriceIndexResponse,
    lookup_key: &str,
    base_type: Option<&str>,
    variant: Option<&str>,
) -> Option<&'a PriceIndexEntry> {
    if base_type.is_some() || variant.is_some() {
        return index.entries.iter().find(|e| {
            e.lookup_key == lookup_key
                && e.base_type.as_deref() == base_type
                && e.variant.as_deref() == variant
        });
    }
    index.entries.iter().find(|e| e.lookup_key == lookup_key)
}

fn find_index_entry_by_name<'a>(
    index: &'a PriceIndexResponse,
    name: &str,
) -> Option<&'a PriceIndexEntry> {
    let needle = name.trim();
    if needle.is_empty() {
        return None;
    }
    index
        .entries
        .iter()
        .filter(|e| e.display_name.eq_ignore_ascii_case(needle))
        .max_by(|a, b| {
            let a_vol = a.volume_24h.unwrap_or(0.0);
            let b_vol = b.volume_24h.unwrap_or(0.0);
            a_vol
                .partial_cmp(&b_vol)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.listings.unwrap_or(0).cmp(&b.listings.unwrap_or(0)))
        })
}

fn refresh_loadout_prices(loadout: &mut [LoadoutItem], index: &PriceIndexResponse) -> usize {
    let mut updated = 0usize;
    for item in loadout {
        if item.price_source != PriceSource::LiveIndex {
            continue;
        }
        let has_variant_scope = item.base_type.is_some() || item.variant.is_some();
        let entry = item
            .lookup_key
            .as_deref()
            .and_then(|k| {
                find_index_entry_by_key(
                    index,
                    k,
                    item.base_type.as_deref(),
                    item.variant.as_deref(),
                )
            })
            .or_else(|| {
                (!has_variant_scope)
                    .then(|| find_index_entry_by_name(index, &item.name))
                    .flatten()
            });
        if let Some(e) = entry
            && let Some(price) = resolve_loadout_unit_price(e)
        {
            if (item.unit_price_base - price).abs() > 1e-6 {
                item.unit_price_base = price;
                updated += 1;
            }
            if item.icon.is_none() {
                item.icon.clone_from(&e.icon_file);
            }
        }
    }
    updated
}

/// Resolved loot drop produced by matching a pasted [`ParsedItem`] against [`PriceIndexLookup`].
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedClipboardLoot {
    /// Display name for the loot line.
    pub name: String,
    /// Matched `PriceIndexEntry::lookup_key`, if priced.
    pub lookup_key: Option<String>,
    /// Matched `PriceIndexEntry::base_type`, if present.
    pub base_type: Option<String>,
    /// Matched `PriceIndexEntry::variant`, if present.
    pub variant: Option<String>,
    /// Optional cached icon filename.
    pub icon: Option<String>,
    /// Stack quantity (`stack_size.current` when present, else `1.0`).
    pub quantity: f64,
    /// Immediate sell unit price in `base_unit` (`None` if unpriced in index).
    pub unit_price_base: Option<f64>,
    /// Whether the matched entry is thin-liquidity.
    pub thin: bool,
}

/// Resolves a pasted Path of Exile item into a loot line using `lookup`.
#[must_use]
pub fn resolve_clipboard_loot(
    item: &ParsedItem,
    lookup: Option<&PriceIndexLookup>,
) -> ResolvedClipboardLoot {
    let quantity = item.stack_size.map_or(1.0, |s| f64::from(s.current.max(1)));
    let fallback_name = if item.name.trim().is_empty() {
        item.base_type.trim().to_owned()
    } else {
        item.name.trim().to_owned()
    };

    if let Some(entry) = lookup.and_then(|idx| idx.lookup(item)) {
        ResolvedClipboardLoot {
            name: entry.display_name.clone(),
            lookup_key: Some(entry.lookup_key.clone()),
            base_type: entry.base_type.clone(),
            variant: entry.variant.clone(),
            icon: entry.icon_file.clone(),
            quantity,
            unit_price_base: resolve_loot_unit_price(entry),
            thin: is_entry_thin(entry),
        }
    } else {
        ResolvedClipboardLoot {
            name: fallback_name,
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: None,
            quantity,
            unit_price_base: None,
            thin: false,
        }
    }
}

/// Mode controlling category relevance when searching [`PriceIndexResponse`] entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    /// Loadout consumables (Scarabs, Maps, Waystones, Tablets, Fragments, Delirium Orbs, Emotions, Currency).
    Loadout,
    /// General loot drops (Currency, Divination Cards, Scarabs, Fragments, Uniques, Gems, Bases).
    Loot,
}

fn picker_category_boost(kind: PickerKind, category: &str) -> u8 {
    let lower = category.to_ascii_lowercase();
    match kind {
        PickerKind::Loadout => {
            if lower.contains("scarab")
                || lower.contains("tablet")
                || lower.contains("fragment")
                || lower.contains("delirium")
                || lower.contains("emotion")
                || lower.contains("map")
                || lower.contains("waystone")
                || lower.contains("currency")
                || lower.contains("oil")
            {
                2
            } else {
                0
            }
        }
        PickerKind::Loot => {
            if lower.contains("currency")
                || lower.contains("divination")
                || lower.contains("scarab")
                || lower.contains("fragment")
                || lower.contains("omen")
                || lower.contains("soulcore")
                || lower.contains("rune")
            {
                2
            } else {
                u8::from(lower.contains("unique") || lower.contains("gem"))
            }
        }
    }
}

/// Searches `index.entries` for the loadout or loot quick-picker, ranking exact/prefix
/// matches, relevant categories, and higher-liquidity entries first.
#[must_use]
pub fn search_price_index_entries<'a>(
    index: &'a PriceIndexResponse,
    query: &str,
    kind: PickerKind,
    limit: usize,
) -> Vec<&'a PriceIndexEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let needle = query.trim().to_ascii_lowercase();
    let mut scored: Vec<(u8, u8, f64, i64, &'a PriceIndexEntry)> = Vec::new();

    for entry in &index.entries {
        let price = match kind {
            PickerKind::Loadout => resolve_loadout_unit_price(entry),
            PickerKind::Loot => resolve_loot_unit_price(entry),
        };
        if price.is_none() {
            continue;
        }
        let name_lower = entry.display_name.to_ascii_lowercase();
        let match_rank = if needle.is_empty() {
            1
        } else if name_lower == needle {
            4
        } else if name_lower.starts_with(&needle) {
            3
        } else if name_lower.contains(&needle) {
            2
        } else if entry
            .base_type
            .as_deref()
            .is_some_and(|b| b.to_ascii_lowercase().contains(&needle))
            || entry.category.to_ascii_lowercase().contains(&needle)
        {
            1
        } else {
            continue;
        };

        let cat_boost = picker_category_boost(kind, &entry.category);
        let vol = entry.volume_24h.filter(|v| v.is_finite()).unwrap_or(0.0);
        let listings = entry.listings.unwrap_or(0);
        scored.push((match_rank, cat_boost, vol, listings, entry));
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| {
                a.4.display_name
                    .to_ascii_lowercase()
                    .cmp(&b.4.display_name.to_ascii_lowercase())
            })
    });

    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, _, e)| e)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_parser::parse_item_text;
    use crate::price_check::named_lookup_key;

    #[allow(clippy::too_many_arguments)]
    fn sample_entry(
        key: &str,
        name: &str,
        category: &str,
        buy: Option<f64>,
        sell: Option<f64>,
        base: Option<f64>,
        listings: Option<i64>,
        vol: Option<f64>,
    ) -> PriceIndexEntry {
        PriceIndexEntry {
            lookup_key: key.to_owned(),
            display_name: name.to_owned(),
            base_type: None,
            variant: None,
            category: category.to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: Some("icon.png".to_owned()),
            base_value: base,
            divine_value: base.map(|b| b / 150.0),
            exchange_buy: buy,
            exchange_sell: sell,
            listings,
            volume_24h: vol,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }
    }

    fn sample_index() -> PriceIndexResponse {
        PriceIndexResponse {
            game: Game::Poe1,
            league: "Covens".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            entries: vec![
                sample_entry(
                    &named_lookup_key("Divine Orb"),
                    "Divine Orb",
                    "Currency",
                    Some(152.0),
                    Some(150.0),
                    Some(151.0),
                    Some(500),
                    Some(10_000.0),
                ),
                sample_entry(
                    &named_lookup_key("Ambush Scarab"),
                    "Ambush Scarab",
                    "Scarab",
                    Some(6.5),
                    Some(6.0),
                    Some(6.2),
                    Some(300),
                    Some(400.0),
                ),
                sample_entry(
                    &named_lookup_key("The Apothecary"),
                    "The Apothecary",
                    "DivinationCard",
                    None,
                    None,
                    Some(4500.0),
                    Some(2),
                    None,
                ),
            ],
        }
    }

    fn sample_session(strategy: &str) -> FarmingSession {
        FarmingSession {
            id: 0,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Covens".to_owned(),
            name: format!("{strategy} Run 1"),
            strategy_name: strategy.to_owned(),
            preset_id: None,
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            loadout: vec![LoadoutItem {
                name: "Ambush Scarab".to_owned(),
                lookup_key: Some(named_lookup_key("Ambush Scarab")),
                base_type: None,
                variant: None,
                icon: None,
                quantity_per_map: 2.0,
                unit_price_base: 6.5,
                price_source: PriceSource::LiveIndex,
            }],
            extra_cost_per_map_base: 7.0,
            started_at: 1_700_000_000,
            status: SessionStatus::Active,
            active_map_secs: 0,
            hideout_secs: 0,
            afk_secs: 0,
            manual_map_count: 0,
            runs: Vec::new(),
            loot: Vec::new(),
            notes: String::new(),
            next_run_id: 1,
            next_loot_id: 1,
            last_overflow_instance_id: None,
            last_overflow_instance_seed: None,
            pending_map_snapshot: None,
        }
    }

    #[test]
    fn computes_investment_net_profit_roi_and_div_per_hour() {
        let mut s = sample_session("Strongbox Ambush");
        // Cost per map = 2 * 6.5 + 7.0 = 20c.
        assert!((s.cost_per_map_base() - 20.0).abs() < 1e-6);

        assert!(s.enter_map_run(
            "Crimson Temple Map",
            Some(83),
            Some("inst-1"),
            Some("Map:1"),
            100
        ));
        s.tick_map_secs(1200);
        // Portal re-entry into same instance must NOT increment map count.
        assert!(!s.enter_map_run(
            "Crimson Temple Map",
            Some(83),
            Some("inst-1"),
            Some("Map:1"),
            1300
        ));
        s.tick_map_secs(300);
        s.leave_map_run(1600);
        s.tick_hideout_secs(300);
        s.tick_afk_secs(600); // AFK excluded from Div/hr denominator!

        // Second map instance
        assert!(s.enter_map_run(
            "Crimson Temple Map",
            Some(83),
            Some("inst-2"),
            Some("Map:2"),
            2200
        ));
        s.tick_map_secs(1800);
        s.leave_map_run(4000);
        assert_eq!(s.total_map_count(), 2);

        // Total non-AFK time = (1500 + 1800) map + 300 hideout = 3600s = 1.0 hour.
        // Investment = 2 * 20c = 40c.
        // Loot = 3 Divine Orbs @ 150c + 40c = 490c.
        s.add_loot_item(
            SessionLootItem {
                id: 0,
                name: "Divine Orb".to_owned(),
                lookup_key: Some(named_lookup_key("Divine Orb")),
                base_type: None,
                variant: None,
                icon: None,
                quantity: 3.0,
                unit_price_base: 150.0,
                price_source: PriceSource::LiveIndex,
                source: LootSource::Picker,
                thin: false,
                added_at: 4000,
                price_history_id: None,
            },
            true,
        )
        .unwrap();
        s.add_loot_item(
            SessionLootItem {
                id: 0,
                name: "Chaos Orb".to_owned(),
                lookup_key: None,
                base_type: None,
                variant: None,
                icon: None,
                quantity: 40.0,
                unit_price_base: 1.0,
                price_source: PriceSource::Manual,
                source: LootSource::Manual,
                thin: false,
                added_at: 4001,
                price_history_id: None,
            },
            true,
        )
        .unwrap();

        let m = s.metrics();
        assert_eq!(m.map_count, 2);
        assert!((m.total_investment_base - 40.0).abs() < 1e-6);
        assert!((m.gross_loot_base - 490.0).abs() < 1e-6);
        assert!((m.net_profit_base - 450.0).abs() < 1e-6);
        assert!((m.net_profit_div.unwrap() - 3.0).abs() < 1e-6);
        assert!((m.profit_per_map_base.unwrap() - 225.0).abs() < 1e-6);
        assert!((m.div_per_hour.unwrap() - 3.0).abs() < 1e-6);
        assert!((m.maps_per_hour.unwrap() - 2.0).abs() < 1e-6);
        assert_eq!(m.total_active_secs, 3600);
        assert!((m.map_time_share.unwrap() - (3300.0 / 3600.0)).abs() < 1e-6);
    }

    #[test]
    fn hides_hourly_rates_under_sixty_seconds() {
        let mut s = sample_session("Fast Test");
        s.tick_map_secs(30);
        let m = s.metrics();
        assert!(m.div_per_hour.is_none());
        assert!(m.base_per_hour.is_none());
        assert!(m.maps_per_hour.is_none());
    }

    #[test]
    fn extracts_poe1_map_and_poe2_waystone_mod_snapshots() {
        let poe1_map = "\
Item Class: Maps
Rarity: Rare
Blighted Doom
Crimson Temple Map
--------
Map Tier: 16
Item Quantity: +112% (augmented)
Item Rarity: +68% (augmented)
Monster Pack Size: +38% (augmented)
--------
Item Level: 83
--------
Monsters reflect 18% of Elemental Damage
Players cannot Regenerate Life, Mana or Energy Shield
";
        let parsed1 = parse_item_text(poe1_map).unwrap();
        let snap1 = extract_map_mod_snapshot(&parsed1).unwrap();
        assert_eq!(snap1.tier, Some(16));
        assert_eq!(snap1.quantity_pct, Some(112));
        assert_eq!(snap1.rarity_pct, Some(68));
        assert_eq!(snap1.pack_size_pct, Some(38));
        assert_eq!(snap1.mod_lines.len(), 2);
        assert!(snap1.compact_summary().contains("T16"));
        assert!(snap1.compact_summary().contains("112% IIQ"));
        assert!(snap1.compact_summary().contains("38% Pack"));

        let poe2_waystone = "\
Item Class: Waystones
Rarity: Rare
Gale Passage
Waystone (Tier 15)
--------
Waystone Tier: 15
Waystone Drop Chance: +240% (augmented)
--------
Item Level: 80
--------
Monsters deal 28% extra Damage as Cold
Area contains additional packs of Undead
";
        let parsed2 = parse_item_text(poe2_waystone).unwrap();
        let snap2 = extract_map_mod_snapshot(&parsed2).unwrap();
        assert_eq!(snap2.tier, Some(15));
        assert_eq!(snap2.waystone_drop_pct, Some(240));
        assert_eq!(snap2.mod_lines.len(), 2);
        assert!(snap2.compact_summary().contains("240% Waystones"));
    }

    #[test]
    fn resolves_clipboard_stack_loot_using_profit_now_sell_price() {
        let index = sample_index();
        let lookup = PriceIndexLookup::from_response(index);
        let div_stack = "\
Item Class: Stackable Currency
Rarity: Currency
Divine Orb
--------
Stack Size: 4/20
";
        let parsed = parse_item_text(div_stack).unwrap();
        let resolved = resolve_clipboard_loot(&parsed, Some(&lookup));
        assert_eq!(resolved.name, "Divine Orb");
        assert!((resolved.quantity - 4.0).abs() < 1e-6);
        // Uses exchange_sell (150.0) rather than exchange_buy (152.0) per profit-now rule.
        assert_eq!(resolved.unit_price_base, Some(150.0));
        assert!(!resolved.thin);
    }

    #[test]
    fn compares_strategies_side_by_side_and_pauses_prior_active_session() {
        let mut store = SessionsStore::default();
        let mut s1 = sample_session("Strongbox");
        s1.active_map_secs = 3600;
        s1.manual_map_count = 10;
        s1.loot.push(SessionLootItem {
            id: 1,
            name: "Divine Orb".to_owned(),
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: None,
            quantity: 5.0,
            unit_price_base: 150.0,
            price_source: PriceSource::LiveIndex,
            source: LootSource::Picker,
            thin: false,
            added_at: 100,
            price_history_id: None,
        });
        let id1 = store.start_session(s1, 100).unwrap();

        let mut s2 = sample_session("Harbinger");
        s2.active_map_secs = 3600;
        s2.manual_map_count = 10;
        s2.loot.push(SessionLootItem {
            id: 1,
            name: "Divine Orb".to_owned(),
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: None,
            quantity: 8.0,
            unit_price_base: 150.0,
            price_source: PriceSource::LiveIndex,
            source: LootSource::Picker,
            thin: false,
            added_at: 200,
            price_history_id: None,
        });
        let id2 = store.start_session(s2, 200).unwrap();

        assert!(
            store
                .sessions
                .iter()
                .find(|s| s.id == id1)
                .unwrap()
                .is_paused()
        );
        assert!(
            store
                .sessions
                .iter()
                .find(|s| s.id == id2)
                .unwrap()
                .is_active()
        );

        let cmp = compare_strategies(
            &store.sessions,
            Game::Poe1,
            Realm::Pc,
            "Covens",
            Some(150.0),
        );
        assert_eq!(cmp.len(), 2);
        assert_eq!(cmp[0].strategy_name, "Harbinger");
        assert_eq!(cmp[1].strategy_name, "Strongbox");
        assert!(cmp[0].div_per_hour.unwrap() > cmp[1].div_per_hour.unwrap());
    }

    #[test]
    fn deduplicates_price_check_imports_and_merges_picker_loot() {
        let mut s = sample_session("Strongbox");
        let id_a = s
            .add_loot_item(
                SessionLootItem {
                    id: 0,
                    name: "Divine Orb".to_owned(),
                    lookup_key: Some(named_lookup_key("Divine Orb")),
                    base_type: None,
                    variant: None,
                    icon: None,
                    quantity: 2.0,
                    unit_price_base: 150.0,
                    price_source: PriceSource::LiveIndex,
                    source: LootSource::Picker,
                    thin: false,
                    added_at: 10,
                    price_history_id: None,
                },
                true,
            )
            .unwrap();
        let id_b = s
            .add_loot_item(
                SessionLootItem {
                    id: 0,
                    name: "Divine Orb".to_owned(),
                    lookup_key: Some(named_lookup_key("Divine Orb")),
                    base_type: None,
                    variant: None,
                    icon: None,
                    quantity: 3.0,
                    unit_price_base: 150.0,
                    price_source: PriceSource::LiveIndex,
                    source: LootSource::Clipboard,
                    thin: false,
                    added_at: 20,
                    price_history_id: None,
                },
                true,
            )
            .unwrap();
        assert_eq!(id_a, id_b);
        assert_eq!(s.loot.len(), 1);
        assert!((s.loot[0].quantity - 5.0).abs() < 1e-6);

        let imp1 = s
            .add_loot_item(
                SessionLootItem {
                    id: 0,
                    name: "The Apothecary".to_owned(),
                    lookup_key: None,
                    base_type: None,
                    variant: None,
                    icon: None,
                    quantity: 1.0,
                    unit_price_base: 4500.0,
                    price_source: PriceSource::LiveIndex,
                    source: LootSource::PriceCheckImport,
                    thin: true,
                    added_at: 30,
                    price_history_id: Some(77),
                },
                true,
            )
            .unwrap();
        let imp2 = s
            .add_loot_item(
                SessionLootItem {
                    id: 0,
                    name: "The Apothecary".to_owned(),
                    lookup_key: None,
                    base_type: None,
                    variant: None,
                    icon: None,
                    quantity: 1.0,
                    unit_price_base: 4500.0,
                    price_source: PriceSource::LiveIndex,
                    source: LootSource::PriceCheckImport,
                    thin: true,
                    added_at: 35,
                    price_history_id: Some(77),
                },
                true,
            )
            .unwrap();
        assert_eq!(imp1, imp2);
        assert_eq!(s.loot.len(), 2);
    }

    #[test]
    fn refreshes_live_prices_without_clobbering_manual_overrides() {
        let mut s = sample_session("Strongbox");
        s.loadout[0].unit_price_base = 4.0;
        s.loadout.push(LoadoutItem {
            name: "Custom Map".to_owned(),
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: None,
            quantity_per_map: 1.0,
            unit_price_base: 12.0,
            price_source: PriceSource::Manual,
        });
        let index = sample_index();
        let changed = s.refresh_live_prices(&index);
        assert_eq!(changed, 1);
        // Loadout uses exchange_buy (6.5).
        assert!((s.loadout[0].unit_price_base - 6.5).abs() < 1e-6);
        assert!((s.loadout[1].unit_price_base - 12.0).abs() < 1e-6);

        // Wrong-league index must not mutate prices.
        let mut wrong_league = sample_index();
        wrong_league.league = "OtherLeague".to_owned();
        wrong_league.entries[1].exchange_buy = Some(99.0);
        assert_eq!(s.refresh_live_prices(&wrong_league), 0);
        assert!((s.loadout[0].unit_price_base - 6.5).abs() < 1e-6);
    }

    #[test]
    fn searches_price_index_for_loadout_and_loot_pickers() {
        let index = sample_index();
        let res = search_price_index_entries(&index, "ambush", PickerKind::Loadout, 10);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].display_name, "Ambush Scarab");

        let thin_entry = &index.entries[2];
        assert!(is_entry_thin(thin_entry));
        assert!(!is_entry_thin(&index.entries[0]));
    }

    #[test]
    fn rejects_map_fragments_and_queues_hideout_map_snapshots_without_double_counting() {
        let scarab = "\
Item Class: Map Fragments
Rarity: Normal
Ambush Scarab
--------
Stack Size: 10/20
";
        let parsed_scarab = parse_item_text(scarab).unwrap();
        assert!(extract_map_mod_snapshot(&parsed_scarab).is_none());

        let mut s = sample_session("Strongbox");
        assert!(s.enter_map_run(
            "Crimson Temple Map",
            Some(83),
            Some("cid-1"),
            Some("seed-1"),
            100
        ));
        s.leave_map_run(200);

        // Pasting Map #2 while in Hideout queues it for Run #2 instead of attaching to ended Run #1.
        let snap2 = MapModSnapshot {
            name: "Jungle Valley Map".to_owned(),
            item_class: "Maps".to_owned(),
            tier: Some(16),
            area_level: Some(83),
            delirium_pct: None,
            quantity_pct: Some(108),
            rarity_pct: None,
            pack_size_pct: Some(34),
            waystone_drop_pct: None,
            mod_lines: vec!["Area contains additional Strongboxes".to_owned()],
        };
        assert!(s.attach_map_snapshot(snap2.clone(), 210, true));
        assert!(s.runs[0].map_snapshot.is_none());
        assert_eq!(s.runs.len(), 1);

        // Entering Map #2 consumes pending_map_snapshot cleanly onto Run #2.
        assert!(s.enter_map_run(
            "Jungle Valley Map",
            Some(83),
            Some("cid-2"),
            Some("seed-2"),
            220
        ));
        assert_eq!(s.runs.len(), 2);
        assert_eq!(s.runs[1].map_snapshot.as_ref(), Some(&snap2));
        assert!(s.pending_map_snapshot.is_none());
    }

    #[test]
    fn logs_unbounded_runs_past_500_and_enforces_single_active_on_restore() {
        let mut s = sample_session("Marathon");
        for i in 0..500usize {
            let cid = format!("cid-{i}");
            assert!(s.enter_map_run(
                "Map",
                Some(83),
                Some(&cid),
                None,
                100 + i64::try_from(i).unwrap()
            ));
        }
        assert_eq!(s.runs.len(), 500);
        assert_eq!(s.manual_map_count, 0);

        // Run #501 is recorded as a full run row and deduplicates repeated ticks cleanly.
        assert!(s.enter_map_run("Map", Some(83), Some("cid-500"), None, 900));
        assert!(!s.enter_map_run("Map", Some(83), Some("cid-500"), None, 901));
        assert!(!s.enter_map_run("Map", Some(83), Some("cid-500"), None, 902));
        assert_eq!(s.runs.len(), 501);
        assert_eq!(s.manual_map_count, 0);

        // Run #502 is recorded directly as well.
        assert!(s.enter_map_run("Map", Some(83), Some("cid-501"), None, 950));
        assert_eq!(s.runs.len(), 502);
        assert_eq!(s.manual_map_count, 0);

        // Restoring a deleted Active session while another same-game session is Active pauses it.
        let mut store = SessionsStore::default();
        let id1 = store.start_session(sample_session("Strat A"), 100).unwrap();
        let deleted = store.remove_session(id1).unwrap();
        assert!(deleted.is_active());
        let _id2 = store.start_session(sample_session("Strat B"), 200).unwrap();
        assert!(store.restore_session(deleted, 210));
        let restored = store.sessions.iter().find(|s| s.id == id1).unwrap();
        assert!(restored.is_paused());
        assert_eq!(store.sessions.iter().filter(|s| s.is_active()).count(), 1);
    }

    #[test]
    fn disambiguates_multi_variant_lookup_keys_during_live_reprice() {
        let mut index = sample_index();
        let mut v1 = sample_entry(
            "unique:mageblood:0:u",
            "Mageblood",
            "UniqueAccessory",
            None,
            None,
            Some(12_000.0),
            Some(20),
            None,
        );
        v1.variant = Some("2 Flasks".to_owned());
        let mut v2 = sample_entry(
            "unique:mageblood:0:u",
            "Mageblood",
            "UniqueAccessory",
            None,
            None,
            Some(30_000.0),
            Some(20),
            None,
        );
        v2.variant = Some("4 Flasks".to_owned());
        index.entries.push(v1);
        index.entries.push(v2);

        let mut s = sample_session("Strongbox");
        s.add_loot_item(
            SessionLootItem {
                id: 0,
                name: "Mageblood".to_owned(),
                lookup_key: Some("unique:mageblood:0:u".to_owned()),
                base_type: None,
                variant: Some("4 Flasks".to_owned()),
                icon: None,
                quantity: 1.0,
                unit_price_base: 25_000.0,
                price_source: PriceSource::LiveIndex,
                source: LootSource::Picker,
                thin: false,
                added_at: 100,
                price_history_id: None,
            },
            true,
        )
        .unwrap();
        let changed = s.refresh_live_prices(&index);
        assert_eq!(changed, 1);
        assert!((s.loot[0].unit_price_base - 30_000.0).abs() < 1e-6);

        // If the exact 4-Flask variant disappears, preserve prior price instead of falling back to 2-Flask.
        index.entries.pop();
        let changed_missing = s.refresh_live_prices(&index);
        assert_eq!(changed_missing, 0);
        assert!((s.loot[0].unit_price_base - 30_000.0).abs() < 1e-6);
    }

    #[test]
    fn remove_preset_and_restore_preset_roundtrip() {
        let mut store = SessionsStore::default();
        let id = store
            .add_preset(FarmingPreset {
                id: 0,
                game: Game::Poe1,
                realm: Realm::Pc,
                league: "Mirage".to_owned(),
                name: "T16 Strongbox".to_owned(),
                loadout: Vec::new(),
                extra_cost_per_map_base: 8.0,
                notes: String::new(),
                created_at: 100,
                updated_at: 100,
            })
            .unwrap();
        let removed = store.remove_preset(id).unwrap();
        assert_eq!(store.presets.len(), 0);
        assert!(store.restore_preset(removed.clone()));
        assert_eq!(store.presets.len(), 1);
        assert_eq!(store.presets[0].id, id);
        assert!(!store.restore_preset(removed));
    }
}

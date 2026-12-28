//! GGG Trade search JSON payload builders, browser URL helpers, and crafting
//! board [`CraftTradeTarget`] query generation.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::item_parser::{ItemFlag, ItemRarity, ParsedItem};
use crate::{Game, ItemKey};

use super::relax::default_price_currency_for_game;
use super::stat_index::StatIndex;
use super::{ActiveFilters, ModFilter, TradeRarityFilter, TradeStatus};

/// Maps a Path of Exile 1 or 2 `Item Class` header string to GGG's Trade API
/// `type_filters.filters.category.option` slug.
pub fn map_item_class_to_trade_category(item_class: &str, game: Game) -> Option<String> {
    let slug = match item_class {
        "Helmets" => "armour.helmet",
        "Body Armours" => "armour.chest",
        "Gloves" => "armour.gloves",
        "Boots" => "armour.boots",
        "Shields" | "Tower Shields" | "Crest Shields" | "Targes" => "armour.shield",
        "Bucklers" => "armour.buckler",
        "Foci" | "Focus" => "armour.focus",
        "Quivers" => "armour.quiver",
        "Amulets" => "accessory.amulet",
        "Rings" => "accessory.ring",
        "Belts" => "accessory.belt",
        "Claws" => "weapon.claw",
        "Daggers" | "Rune Daggers" => "weapon.dagger",
        "Wands" => "weapon.wand",
        "One Hand Swords" | "Thrusting One Hand Swords" => "weapon.onesword",
        "Two Hand Swords" => "weapon.twosword",
        "One Hand Axes" => "weapon.oneaxe",
        "Two Hand Axes" => "weapon.twoaxe",
        "One Hand Maces" => "weapon.onemace",
        "Two Hand Maces" => "weapon.twomace",
        "Sceptres" => "weapon.sceptre",
        "Bows" => "weapon.bow",
        "Crossbows" => "weapon.crossbow",
        "Staves" | "Warstaves" => "weapon.staff",
        "Quarterstaves" => "weapon.warstaff",
        "Spears" => "weapon.spear",
        "Flails" => "weapon.flail",
        "Talismans" => "weapon.talisman",
        "Jewels" => match game {
            Game::Poe1 => "jewel.base",
            Game::Poe2 => "jewel",
        },
        "Abyss Jewels" => match game {
            Game::Poe1 => "jewel.abyss",
            Game::Poe2 => "jewel",
        },
        "Cluster Jewels" => match game {
            Game::Poe1 => "jewel.cluster",
            Game::Poe2 => "jewel",
        },
        "Captured Beasts" if game == Game::Poe1 => "monster.beast",
        "Life Flasks" | "Mana Flasks" | "Hybrid Flasks" | "Utility Flasks" => "flask",
        "Tinctures" if game == Game::Poe1 => "tincture",
        "Maps" | "Waystones" => match game {
            Game::Poe1 => "map",
            Game::Poe2 => "map.waystone",
        },
        _ => return None,
    };
    Some(slug.to_owned())
}

/// Builds the GGG Trade Search `POST` JSON payload for PoE 1 (`/api/trade/search/{league}`)
/// or PoE 2 (`/api/trade2/search/poe2/{league}`).
pub fn build_trade_search_payload(item: &ParsedItem, filters: &ActiveFilters, game: Game) -> Value {
    let mut query = serde_json::Map::new();
    query.insert(
        "status".to_owned(),
        json!({ "option": filters.status.api_option() }),
    );

    if item.rarity == ItemRarity::Unique && item.item_class != "Captured Beasts" {
        if !item.has_flag(ItemFlag::Unidentified) {
            query.insert("name".to_owned(), Value::String(item.name.clone()));
        } else if let Some(selected) = filters
            .selected_unique_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            query.insert("name".to_owned(), Value::String(selected.to_owned()));
        }
    }
    let canonical_base = canonical_trade_base_type(item, filters);
    let emitted_type = if item.rarity == ItemRarity::Gem {
        let option = filters
            .resolved_base_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if item.base_type.is_empty() {
                    &item.name
                } else {
                    &item.base_type
                }
            });
        if let Some(disc) = filters
            .gem_discriminator
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            query.insert(
                "type".to_owned(),
                json!({ "option": option, "discriminator": disc }),
            );
        } else {
            query.insert("type".to_owned(), Value::String(option.to_owned()));
        }
        true
    } else if filters.match_base_type
        && let Some(base) = canonical_base
    {
        query.insert("type".to_owned(), Value::String(base.to_owned()));
        true
    } else if item.is_commodity() {
        let trade_type = if item.base_type.is_empty() {
            &item.name
        } else {
            &item.base_type
        };
        query.insert("type".to_owned(), Value::String(trade_type.clone()));
        true
    } else {
        false
    };

    query.insert(
        "stats".to_owned(),
        Value::Array(build_stat_groups(&filters.mods)),
    );

    let root_filters = build_root_filters(item, filters, game, emitted_type);
    if !root_filters.is_empty() {
        query.insert("filters".to_owned(), Value::Object(root_filters));
    }

    json!({
        "query": Value::Object(query),
        "sort": { "price": "asc" },
    })
}

/// Returns the canonical GGG Trade `query.type` string for `item` and `filters`,
/// withholding unstripped affix-decorated Magic names when no catalog base type resolved.
pub fn canonical_trade_base_type<'a>(
    item: &'a ParsedItem,
    filters: &'a ActiveFilters,
) -> Option<&'a str> {
    if item.rarity == ItemRarity::Magic && !item.has_flag(ItemFlag::Unidentified) {
        filters
            .resolved_base_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                item.has_clean_base_type()
                    .then_some(item.base_type.as_str())
            })
    } else if !item.base_type.is_empty() {
        Some(item.base_type.as_str())
    } else {
        None
    }
}

fn build_stat_filter_value(m: &ModFilter) -> Value {
    let mut val_obj = serde_json::Map::new();
    if let Some(opt) = m.option_id {
        val_obj.insert("option".to_owned(), json!(opt));
    } else {
        if let Some(min) = m.min {
            val_obj.insert("min".to_owned(), json!(min));
        }
        if let Some(max) = m.max {
            val_obj.insert("max".to_owned(), json!(max));
        }
    }
    Value::Object(val_obj)
}

fn build_stat_groups(mods: &[ModFilter]) -> Vec<Value> {
    let mut and_filters = build_stat_filters(mods);
    let mut extra_groups = Vec::new();
    for m in mods {
        if !m.enabled {
            continue;
        }
        if let Some(primary) = m.stat_id.as_ref()
            && !m.alt_stat_ids.is_empty()
        {
            let val = build_stat_filter_value(m);
            let mut seen = HashSet::new();
            let mut filters = Vec::with_capacity(1 + m.alt_stat_ids.len());
            for id in
                std::iter::once(primary.as_str()).chain(m.alt_stat_ids.iter().map(String::as_str))
            {
                if !id.is_empty() && seen.insert(id) {
                    filters.push(json!({
                        "id": id,
                        "value": val.clone(),
                        "disabled": false,
                    }));
                }
            }
            if filters.len() == 1 {
                if let Some(single) = filters.pop() {
                    and_filters.push(single);
                }
            } else if filters.len() > 1 {
                extra_groups.push(json!({
                    "type": "count",
                    "value": { "min": 1 },
                    "filters": filters,
                    "disabled": false,
                }));
            }
            continue;
        }
        if m.stat_id.is_some() || m.weighted_terms.is_empty() {
            continue;
        }
        let mut group_val = serde_json::Map::new();
        if let Some(min) = m.min {
            group_val.insert("min".to_owned(), json!(min));
        }
        if let Some(max) = m.max {
            group_val.insert("max".to_owned(), json!(max));
        }
        let filters: Vec<Value> = m
            .weighted_terms
            .iter()
            .map(|term| {
                json!({
                    "id": term.stat_id,
                    "value": { "weight": term.weight },
                    "disabled": false,
                })
            })
            .collect();
        extra_groups.push(json!({
            "type": "weight",
            "value": Value::Object(group_val),
            "filters": filters,
            "disabled": false,
        }));
    }
    let mut groups = Vec::with_capacity(1 + extra_groups.len());
    groups.push(json!({ "type": "and", "filters": and_filters }));
    groups.extend(extra_groups);
    groups
}

fn build_stat_filters(mods: &[ModFilter]) -> Vec<Value> {
    mods.iter()
        .filter(|m| m.enabled && m.alt_stat_ids.is_empty())
        .filter_map(|m| {
            let stat_id = m.stat_id.as_ref()?;
            Some(json!({
                "id": stat_id,
                "value": build_stat_filter_value(m),
                "disabled": false,
            }))
        })
        .collect()
}

fn build_root_filters(
    item: &ParsedItem,
    filters: &ActiveFilters,
    game: Game,
    emitted_type: bool,
) -> serde_json::Map<String, Value> {
    let mut root_filters = serde_json::Map::new();

    let mut type_f = serde_json::Map::new();
    if let Some(cat) = filters.category.as_ref()
        && !emitted_type
    {
        type_f.insert("category".to_owned(), json!({ "option": cat }));
    }
    if item.rarity == ItemRarity::Unique && item.item_class != "Captured Beasts" {
        let rarity_opt = if game == Game::Poe1 && item.has_flag(ItemFlag::Foil) {
            "uniquefoil"
        } else {
            "unique"
        };
        type_f.insert("rarity".to_owned(), json!({ "option": rarity_opt }));
    } else if matches!(
        item.rarity,
        ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Rare
    ) && !item.is_commodity()
    {
        let opt = filters
            .rarity
            .unwrap_or(TradeRarityFilter::NonUnique)
            .api_option();
        type_f.insert("rarity".to_owned(), json!({ "option": opt }));
    }
    if game == Game::Poe2 {
        insert_u32_range(
            &mut type_f,
            "ilvl",
            filters.min_ilvl.map(u32::from),
            filters.max_ilvl.map(u32::from),
        );
        if let Some(qual) = filters.min_gem_quality.or(filters.min_quality) {
            type_f.insert("quality".to_owned(), json!({ "min": qual }));
        }
    }
    if !type_f.is_empty() {
        root_filters.insert("type_filters".to_owned(), json!({ "filters": type_f }));
    }

    insert_equipment_filters(&mut root_filters, filters, game);
    insert_map_filters(&mut root_filters, filters, game);

    let mut trade_f = serde_json::Map::new();
    trade_f.insert("collapse".to_owned(), json!({ "option": "true" }));
    if let Some(cur) = filters
        .price_currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        trade_f.insert("price".to_owned(), json!({ "option": cur }));
    }
    root_filters.insert("trade_filters".to_owned(), json!({ "filters": trade_f }));

    let misc = build_misc_filters(filters, game);
    if !misc.is_empty() {
        root_filters.insert("misc_filters".to_owned(), json!({ "filters": misc }));
    }

    root_filters
}

fn insert_map_filters(
    root_filters: &mut serde_json::Map<String, Value>,
    filters: &ActiveFilters,
    game: Game,
) {
    let mut map_f = serde_json::Map::new();
    match game {
        Game::Poe1 => {
            if let Some(tier) = filters.map_tier {
                map_f.insert("map_tier".to_owned(), json!({ "min": tier, "max": tier }));
            }
            if let Some(blighted) = filters.map_blighted {
                map_f.insert(
                    "map_blighted".to_owned(),
                    json!({ "option": if blighted { "true" } else { "false" } }),
                );
            }
            if let Some(uber) = filters.map_uberblighted {
                map_f.insert(
                    "map_uberblighted".to_owned(),
                    json!({ "option": if uber { "true" } else { "false" } }),
                );
            }
        }
        Game::Poe2 => {
            if let Some(tier) = filters.map_tier {
                map_f.insert(
                    "waystone_tier".to_owned(),
                    json!({ "min": tier, "max": tier }),
                );
            }
        }
    }
    if !map_f.is_empty() {
        root_filters.insert("map_filters".to_owned(), json!({ "filters": map_f }));
    }
}

fn insert_f64_range(
    map: &mut serde_json::Map<String, Value>,
    key: &str,
    min: Option<f64>,
    max: Option<f64>,
) {
    let mut range = serde_json::Map::new();
    if let Some(lo) = min {
        range.insert("min".to_owned(), json!(lo));
    }
    if let Some(hi) = max {
        range.insert("max".to_owned(), json!(hi));
    }
    if !range.is_empty() {
        map.insert(key.to_owned(), Value::Object(range));
    }
}

fn insert_u32_range(
    map: &mut serde_json::Map<String, Value>,
    key: &str,
    min: Option<u32>,
    max: Option<u32>,
) {
    let mut range = serde_json::Map::new();
    if let Some(lo) = min {
        range.insert("min".to_owned(), json!(lo));
    }
    if let Some(hi) = max {
        range.insert("max".to_owned(), json!(hi));
    }
    if !range.is_empty() {
        map.insert(key.to_owned(), Value::Object(range));
    }
}

fn insert_equipment_filters(
    root_filters: &mut serde_json::Map<String, Value>,
    filters: &ActiveFilters,
    game: Game,
) {
    match game {
        Game::Poe1 => {
            let mut weapon_f = serde_json::Map::new();
            insert_f64_range(&mut weapon_f, "dps", filters.min_dps, filters.max_dps);
            insert_f64_range(&mut weapon_f, "pdps", filters.min_pdps, filters.max_pdps);
            insert_f64_range(&mut weapon_f, "edps", filters.min_edps, filters.max_edps);
            if !weapon_f.is_empty() {
                root_filters.insert("weapon_filters".to_owned(), json!({ "filters": weapon_f }));
            }

            let mut armour_f = serde_json::Map::new();
            insert_u32_range(&mut armour_f, "ar", filters.min_armour, filters.max_armour);
            insert_u32_range(
                &mut armour_f,
                "ev",
                filters.min_evasion,
                filters.max_evasion,
            );
            insert_u32_range(&mut armour_f, "es", filters.min_es, filters.max_es);
            insert_u32_range(&mut armour_f, "ward", filters.min_ward, filters.max_ward);
            insert_u32_range(
                &mut armour_f,
                "block",
                filters.min_block.map(u32::from),
                filters.max_block.map(u32::from),
            );
            if !armour_f.is_empty() {
                root_filters.insert("armour_filters".to_owned(), json!({ "filters": armour_f }));
            }

            if let Some(links) = filters.min_links {
                root_filters.insert(
                    "socket_filters".to_owned(),
                    json!({ "filters": { "links": { "min": links } } }),
                );
            }
        }
        Game::Poe2 => {
            let mut eq = serde_json::Map::new();
            insert_f64_range(&mut eq, "dps", filters.min_dps, filters.max_dps);
            insert_f64_range(&mut eq, "pdps", filters.min_pdps, filters.max_pdps);
            insert_f64_range(&mut eq, "edps", filters.min_edps, filters.max_edps);
            insert_u32_range(&mut eq, "ar", filters.min_armour, filters.max_armour);
            insert_u32_range(&mut eq, "ev", filters.min_evasion, filters.max_evasion);
            insert_u32_range(&mut eq, "es", filters.min_es, filters.max_es);
            insert_u32_range(
                &mut eq,
                "block",
                filters.min_block.map(u32::from),
                filters.max_block.map(u32::from),
            );
            insert_u32_range(&mut eq, "spirit", filters.min_spirit, filters.max_spirit);
            if let Some(sockets) = filters.min_sockets {
                eq.insert("rune_sockets".to_owned(), json!({ "min": sockets }));
            }
            if !eq.is_empty() {
                root_filters.insert("equipment_filters".to_owned(), json!({ "filters": eq }));
            }
        }
    }
}

fn build_misc_filters(filters: &ActiveFilters, game: Game) -> serde_json::Map<String, Value> {
    let mut misc = serde_json::Map::new();
    if game == Game::Poe1 {
        insert_u32_range(
            &mut misc,
            "ilvl",
            filters.min_ilvl.map(u32::from),
            filters.max_ilvl.map(u32::from),
        );
    }
    if let Some(identified) = filters.identified {
        misc.insert(
            "identified".to_owned(),
            json!({ "option": if identified { "true" } else { "false" } }),
        );
    }
    if let Some(corrupted) = filters.corrupted {
        misc.insert(
            "corrupted".to_owned(),
            json!({ "option": if corrupted { "true" } else { "false" } }),
        );
    }
    if let Some(fractured) = filters.fractured {
        misc.insert(
            "fractured_item".to_owned(),
            json!({ "option": if fractured { "true" } else { "false" } }),
        );
    }
    if game == Game::Poe1
        && let Some(synthesised) = filters.synthesised
    {
        misc.insert(
            "synthesised_item".to_owned(),
            json!({ "option": if synthesised { "true" } else { "false" } }),
        );
    }
    if let Some(lvl) = filters.min_gem_level {
        misc.insert("gem_level".to_owned(), json!({ "min": lvl }));
    }
    if game == Game::Poe2
        && let Some(sockets) = filters.min_gem_sockets
    {
        misc.insert("gem_sockets".to_owned(), json!({ "min": sockets }));
    }
    if game == Game::Poe1
        && let Some(qual) = filters.min_gem_quality.or(filters.min_quality)
    {
        misc.insert("quality".to_owned(), json!({ "min": qual }));
    }
    misc
}

/// Builds the browser URL to open a live GGG Trade query directly on pathofexile.com.
pub fn trade_site_url(game: Game, league: &str, query_id: &str) -> String {
    let encoded_league = encode_path_segment(league);
    let encoded_query = encode_path_segment(query_id);
    match game {
        Game::Poe1 => {
            format!("https://www.pathofexile.com/trade/search/{encoded_league}/{encoded_query}")
        }
        Game::Poe2 => {
            format!(
                "https://www.pathofexile.com/trade2/search/poe2/{encoded_league}/{encoded_query}"
            )
        }
    }
}

/// Builds a direct `pathofexile.com` browser search URL embedding `payload` in
/// `?q=...`, enabling one-click Trade site navigation before a live search
/// returns or while rate-limited.
pub fn trade_query_browser_url(game: Game, league: &str, payload: &Value) -> String {
    let encoded_league = encode_path_segment(league);
    let compact_json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    let encoded_q = encode_path_segment(&compact_json);
    match game {
        Game::Poe1 => {
            format!("https://www.pathofexile.com/trade/search/{encoded_league}?q={encoded_q}")
        }
        Game::Poe2 => {
            format!("https://www.pathofexile.com/trade2/search/poe2/{encoded_league}?q={encoded_q}")
        }
    }
}

fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

/// Specific trade-site item target constructed from a crafting board row
/// for live GGG Trade floor verification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CraftTradeTarget {
    /// A unique item on the trade site (unlinked vs. 6-linked, normal vs. relic,
    /// uncorrupted or corrupted).
    Unique {
        /// Unique item display name (e.g. `"Shavronne's Wrappings"`).
        name: String,
        /// Optional canonical base item type (e.g. `"Occultist's Vestment"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_type: Option<String>,
        /// Optional poe.ninja variant label for disambiguation and cache keying.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<String>,
        /// Optional minimum linked sockets (PoE 1 only; e.g. `Some(6)` for 6-linked).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_links: Option<u8>,
        /// Optional maximum linked sockets (PoE 1 only; e.g. `Some(5)` for unlinked 6S gear).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_links: Option<u8>,
        /// Required corruption state (`Some(false)` for uncorrupted).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        corrupted: Option<bool>,
        /// `true` when matching a foil/relic edition (`item_class == Some(9)`).
        #[serde(default)]
        relic: bool,
    },
    /// A specific skill or support gem state on the trade site.
    Gem {
        /// Gem display name (e.g. `"Spark"`, `"Spark of the Nova"`, `"Vaal Spark"`).
        name: String,
        /// Minimum gem level.
        min_level: u8,
        /// Optional maximum gem level to prevent higher-level gems inflating an outcome median.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_level: Option<u8>,
        /// Minimum gem quality percentage (`0..=23`).
        min_quality: u8,
        /// Optional maximum gem quality percentage.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_quality: Option<u8>,
        /// Required corruption state (`Some(false)` for uncorrupted, `Some(true)` for corrupted).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        corrupted: Option<bool>,
    },
    /// A captured Bestiary beast (PoE 1).
    Beast {
        /// Exact beast name (e.g. `"Black Mórrigan"`, `"Wild Brambleback"`).
        name: String,
    },
    /// An itemized Incursion temple (`Chronicle of Atzoatl`) containing a specific room.
    IncursionTemple {
        /// Room name (e.g. `"Doryani's Institute (Tier 3)"`).
        room_name: String,
    },
}

/// Errors produced when building a live GGG Trade query for a [`CraftTradeTarget`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CraftTradeQueryError {
    /// Target name or room label was empty.
    #[error("Missing item name for trade query.")]
    EmptyName,
    /// Incursion temple room could not be resolved against the loaded GGG trade catalog.
    #[error(
        "Could not resolve room \"{0}\" in the trade catalog yet. Refresh trade metadata and retry."
    )]
    UnresolvedTempleRoom(String),
}

impl CraftTradeQueryError {
    /// Returns a plain, actionable user-facing sentence suitable for UI error banners.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::EmptyName => {
                "Could not verify this leg because the item name is missing.".to_owned()
            }
            Self::UnresolvedTempleRoom(room) => format!(
                "Could not find room \"{room}\" in the trade catalog yet. Refresh trade metadata and try again."
            ),
        }
    }
}

impl CraftTradeTarget {
    /// Builds a gem buy-input target (allows level 1+ or >=quality cheap substitutes
    /// when `level <= 1` or `quality == 0`, while bounding exact higher levels).
    pub fn gem_input(name: impl Into<String>, level: u8, quality: u8, corrupted: bool) -> Self {
        Self::Gem {
            name: name.into(),
            min_level: level,
            max_level: (level > 1).then_some(level),
            min_quality: quality,
            max_quality: None,
            corrupted: Some(corrupted),
        }
    }

    /// Builds an exact gem sell/outcome target matching `poe.ninja` gem bucketing:
    /// `0%` quality caps at `19%` (below the `20%` bucket), `1..23%` matches exact
    /// quality, and `23%` (maximum corrupted quality) stays uncapped above `23`.
    pub fn gem_exact(name: impl Into<String>, level: u8, quality: u8, corrupted: bool) -> Self {
        let max_quality = if quality == 0 {
            Some(19)
        } else if quality < 23 {
            Some(quality)
        } else {
            None
        };
        Self::Gem {
            name: name.into(),
            min_level: level,
            max_level: Some(level),
            min_quality: quality,
            max_quality,
            corrupted: Some(corrupted),
        }
    }

    /// Maps a crafting engine [`ItemKey`] into a live trade-site verification target.
    ///
    /// Returns `None` for Currency Exchange (`ItemKey::Metadata`) and destroyed outcomes.
    /// Set `cap_unlinked_six_socket` to `true` only for 6-socketable unlinked unique inputs
    /// (e.g. `poe1-links` crafts) so non-6-socket slots never send a `links.max` filter.
    pub fn from_item_key(
        key: &ItemKey,
        is_input: bool,
        cap_unlinked_six_socket: bool,
    ) -> Option<Self> {
        match key {
            ItemKey::Unique {
                name,
                base,
                variant,
                links,
                corrupted,
            } => Some(Self::Unique {
                name: name.to_string(),
                base_type: base.as_deref().map(str::to_owned),
                variant: variant.as_deref().map(str::to_owned),
                min_links: (*links >= 6).then_some(*links),
                max_links: (*links == 0 && cap_unlinked_six_socket).then_some(5),
                corrupted: Some(*corrupted),
                relic: false,
            }),
            ItemKey::Gem {
                name,
                level,
                quality,
                corrupted,
            } => Some(if is_input {
                Self::gem_input(name.as_ref(), *level, *quality, *corrupted)
            } else {
                Self::gem_exact(name.as_ref(), *level, *quality, *corrupted)
            }),
            ItemKey::Beast { name } => Some(Self::Beast {
                name: name.to_string(),
            }),
            ItemKey::Metadata { .. } | ItemKey::CraftingBase { .. } | ItemKey::Destroyed => None,
        }
    }

    /// Returns `true` when building the query benefits from a loaded [`StatIndex`]
    /// (Transfigured/Trarthan gem discriminators or Incursion temple room stats).
    pub const fn requires_catalog(&self) -> bool {
        matches!(self, Self::Gem { .. } | Self::IncursionTemple { .. })
    }

    /// Returns a concise human-readable label for detail-pane verification rows.
    pub fn display_label(&self) -> String {
        match self {
            Self::Unique {
                name,
                min_links,
                max_links,
                relic,
                ..
            } => {
                let prefix = if *min_links >= Some(6) {
                    "6L "
                } else if *max_links == Some(5) {
                    "Unlinked "
                } else {
                    ""
                };
                if *relic {
                    format!("{prefix}{name} (Relic)")
                } else {
                    format!("{prefix}{name}")
                }
            }
            Self::Gem {
                name,
                min_level,
                min_quality,
                corrupted,
                ..
            } => {
                let c = if *corrupted == Some(true) { "c" } else { "" };
                format!("{name} {min_level}/{min_quality}{c}")
            }
            Self::Beast { name } => name.clone(),
            Self::IncursionTemple { room_name } => room_name.clone(),
        }
    }

    /// Builds a deterministic in-memory cache key scoped to `(game, league, status, target)`
    /// matching the exact GGG Trade query payload (so unfiltered unique queries share cache hits).
    pub fn cache_key(&self, game: Game, league: &str, status: TradeStatus) -> String {
        let league_norm = league.trim().to_ascii_lowercase();
        let status_opt = status.api_option();
        match self {
            Self::Unique {
                name,
                base_type,
                min_links,
                max_links,
                corrupted,
                relic,
                ..
            } => format!(
                "{game}:{league_norm}:{status_opt}:unique:{}:{}:{min_links:?}:{max_links:?}:{corrupted:?}:{relic}",
                name.trim().to_ascii_lowercase(),
                base_type
                    .as_deref()
                    .map_or("", str::trim)
                    .to_ascii_lowercase(),
            ),
            Self::Gem {
                name,
                min_level,
                max_level,
                min_quality,
                max_quality,
                corrupted,
            } => format!(
                "{game}:{league_norm}:{status_opt}:gem:{}:{min_level}:{max_level:?}:{min_quality}:{max_quality:?}:{corrupted:?}",
                name.trim().to_ascii_lowercase(),
            ),
            Self::Beast { name } => format!(
                "{game}:{league_norm}:{status_opt}:beast:{}",
                name.trim().to_ascii_lowercase(),
            ),
            Self::IncursionTemple { room_name } => format!(
                "{game}:{league_norm}:{status_opt}:temple:{}",
                room_name.trim().to_ascii_lowercase(),
            ),
        }
    }
}

/// Builds a GGG Trade Search `POST` JSON payload for a crafting board
/// [`CraftTradeTarget`].
///
/// # Errors
/// Returns [`CraftTradeQueryError`] when the target name is empty or an Incursion
/// temple room cannot be resolved against `stat_index`.
pub fn build_craft_trade_payload(
    target: &CraftTradeTarget,
    game: Game,
    status: TradeStatus,
    stat_index: Option<&StatIndex>,
) -> Result<Value, CraftTradeQueryError> {
    let mut query = serde_json::Map::new();
    query.insert(
        "status".to_owned(),
        json!({ "option": status.api_option() }),
    );
    let mut root_filters = serde_json::Map::new();
    let mut stat_filters: Vec<Value> = Vec::new();

    match target {
        CraftTradeTarget::Unique {
            name,
            base_type,
            min_links,
            max_links,
            corrupted,
            relic,
            ..
        } => populate_unique_craft_query(
            &mut query,
            &mut root_filters,
            name,
            base_type.as_deref(),
            *min_links,
            *max_links,
            *corrupted,
            *relic,
            game,
        )?,
        CraftTradeTarget::Gem {
            name,
            min_level,
            max_level,
            min_quality,
            max_quality,
            corrupted,
        } => populate_gem_craft_query(
            &mut query,
            &mut root_filters,
            name,
            *min_level,
            *max_level,
            *min_quality,
            *max_quality,
            *corrupted,
            game,
            stat_index,
        )?,
        CraftTradeTarget::Beast { name } => {
            let trimmed_name = name.trim();
            if trimmed_name.is_empty() {
                return Err(CraftTradeQueryError::EmptyName);
            }
            query.insert("type".to_owned(), Value::String(trimmed_name.to_owned()));
            root_filters.insert(
                "type_filters".to_owned(),
                json!({ "filters": { "category": { "option": "monster.beast" } } }),
            );
        }
        CraftTradeTarget::IncursionTemple { room_name } => {
            populate_temple_craft_query(&mut query, &mut stat_filters, room_name, stat_index)?;
        }
    }

    let mut trade_filters = serde_json::Map::new();
    trade_filters.insert("collapse".to_owned(), json!({ "option": "true" }));
    if let Some(cur) = default_price_currency_for_game(game) {
        trade_filters.insert("price".to_owned(), json!({ "option": cur }));
    }
    root_filters.insert(
        "trade_filters".to_owned(),
        json!({ "filters": Value::Object(trade_filters) }),
    );
    query.insert(
        "stats".to_owned(),
        json!([{ "type": "and", "filters": stat_filters }]),
    );
    if !root_filters.is_empty() {
        query.insert("filters".to_owned(), Value::Object(root_filters));
    }

    Ok(json!({
        "query": Value::Object(query),
        "sort": { "price": "asc" },
    }))
}

#[allow(clippy::too_many_arguments)]
fn populate_unique_craft_query(
    query: &mut serde_json::Map<String, Value>,
    root_filters: &mut serde_json::Map<String, Value>,
    name: &str,
    base_type: Option<&str>,
    min_links: Option<u8>,
    max_links: Option<u8>,
    corrupted: Option<bool>,
    relic: bool,
    game: Game,
) -> Result<(), CraftTradeQueryError> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(CraftTradeQueryError::EmptyName);
    }
    query.insert("name".to_owned(), Value::String(trimmed_name.to_owned()));
    if let Some(bt) = base_type.map(str::trim).filter(|s| !s.is_empty()) {
        query.insert("type".to_owned(), Value::String(bt.to_owned()));
    }
    let rarity_opt = if relic && game == Game::Poe1 {
        "uniquefoil"
    } else {
        "unique"
    };
    root_filters.insert(
        "type_filters".to_owned(),
        json!({ "filters": { "rarity": { "option": rarity_opt } } }),
    );

    if game == Game::Poe1 && (min_links.is_some() || max_links.is_some()) {
        let mut links = serde_json::Map::new();
        if let Some(min) = min_links {
            links.insert("min".to_owned(), json!(min));
        }
        if let Some(max) = max_links {
            links.insert("max".to_owned(), json!(max));
        }
        root_filters.insert(
            "socket_filters".to_owned(),
            json!({ "filters": { "links": Value::Object(links) } }),
        );
    }

    if let Some(corr) = corrupted {
        root_filters.insert(
            "misc_filters".to_owned(),
            json!({
                "filters": {
                    "corrupted": { "option": if corr { "true" } else { "false" } }
                }
            }),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn populate_gem_craft_query(
    query: &mut serde_json::Map<String, Value>,
    root_filters: &mut serde_json::Map<String, Value>,
    name: &str,
    min_level: u8,
    max_level: Option<u8>,
    min_quality: u8,
    max_quality: Option<u8>,
    corrupted: Option<bool>,
    game: Game,
    stat_index: Option<&StatIndex>,
) -> Result<(), CraftTradeQueryError> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(CraftTradeQueryError::EmptyName);
    }
    if let Some((base, disc)) = stat_index.and_then(|idx| idx.resolve_gem_type(trimmed_name)) {
        query.insert(
            "type".to_owned(),
            json!({ "option": base, "discriminator": disc }),
        );
    } else {
        query.insert("type".to_owned(), Value::String(trimmed_name.to_owned()));
    }

    let mut misc = serde_json::Map::new();
    let mut lvl = serde_json::Map::new();
    lvl.insert("min".to_owned(), json!(min_level));
    if let Some(max_l) = max_level {
        lvl.insert("max".to_owned(), json!(max_l));
    }
    misc.insert("gem_level".to_owned(), Value::Object(lvl));

    if min_quality > 0 || max_quality.is_some() {
        let mut qual = serde_json::Map::new();
        if min_quality > 0 {
            qual.insert("min".to_owned(), json!(min_quality));
        }
        if let Some(max_q) = max_quality {
            qual.insert("max".to_owned(), json!(max_q));
        }
        match game {
            Game::Poe1 => {
                misc.insert("quality".to_owned(), Value::Object(qual));
            }
            Game::Poe2 => {
                root_filters.insert(
                    "type_filters".to_owned(),
                    json!({ "filters": { "quality": Value::Object(qual) } }),
                );
            }
        }
    }

    if let Some(corr) = corrupted {
        misc.insert(
            "corrupted".to_owned(),
            json!({ "option": if corr { "true" } else { "false" } }),
        );
    }

    if !misc.is_empty() {
        root_filters.insert("misc_filters".to_owned(), json!({ "filters": misc }));
    }
    Ok(())
}

fn populate_temple_craft_query(
    query: &mut serde_json::Map<String, Value>,
    stat_filters: &mut Vec<Value>,
    room_name: &str,
    stat_index: Option<&StatIndex>,
) -> Result<(), CraftTradeQueryError> {
    let trimmed_room = room_name.trim();
    if trimmed_room.is_empty() {
        return Err(CraftTradeQueryError::EmptyName);
    }
    let (stat_id, opt_id) = stat_index
        .and_then(|idx| idx.resolve_temple_room_stat(trimmed_room))
        .ok_or_else(|| CraftTradeQueryError::UnresolvedTempleRoom(trimmed_room.to_owned()))?;
    query.insert(
        "type".to_owned(),
        Value::String("Chronicle of Atzoatl".to_owned()),
    );
    let value_obj = match opt_id {
        Some(opt) => json!({ "option": opt }),
        None => json!({ "min": 1 }),
    };
    stat_filters.push(json!({
        "id": stat_id,
        "value": value_obj,
        "disabled": false,
    }));
    Ok(())
}

/// Builds a direct `pathofexile.com` browser search URL for a [`CraftTradeTarget`],
/// returning `None` if the query payload cannot be constructed (for example an
/// unresolved Incursion temple room before trade metadata loads).
pub fn craft_trade_browser_url(
    target: &CraftTradeTarget,
    game: Game,
    league: &str,
    status: TradeStatus,
    stat_index: Option<&StatIndex>,
) -> Option<String> {
    let payload = build_craft_trade_payload(target, game, status, stat_index).ok()?;
    Some(trade_query_browser_url(game, league, &payload))
}

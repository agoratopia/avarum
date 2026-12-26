//! PoE 1 six-link unique calculator board wire DTOs and constants.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::tainted_fusing::{Prices as TaintedPrices, Recommendation};

/// Minimum item level required for `Omen of the Jeweller` 6-socketing (`ilvl 50`).
pub const OMEN_JEWELLER_MIN_ILVL: u8 = 50;

/// Number of Jeweller's Orbs required for the bench 6-socket craft.
pub const BENCH_SOCKETS_JEWELLERS: u32 = 350;

/// Number of Orbs of Fusing required for the bench 6-link craft.
pub const BENCH_LINKS_FUSINGS: u32 = 1_500;

/// RePoE metadata path for Tainted Orb of Fusing.
pub const TAINTED_FUSING_PATH: &str = "Metadata/Items/Currency/CurrencyHellscapeRerollSocketLinks";

/// RePoE metadata path for Orb of Fusing.
pub const FUSING_PATH: &str = "Metadata/Items/Currency/CurrencyRerollSocketLinks";

/// RePoE metadata path for Vaal Orb.
pub const VAAL_PATH: &str = "Metadata/Items/Currency/CurrencyCorrupt";

/// RePoE metadata path for Jeweller's Orb.
pub const JEWELLER_PATH: &str = "Metadata/Items/Currency/CurrencyRerollSocketNumbers";

/// RePoE metadata path for Omen of the Jeweller.
pub const OMEN_JEWELLER_PATH: &str = "Metadata/Items/Currency/OmenSixSocket";

/// Which 6-linking route was evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRouteKind {
    /// Crafting bench (`min(350 Jeweller's, Omen + 1 Jeweller's) + 1500 Fusings`).
    Bench,
    /// Bestiary (`sockets + Black Mórrigan + Craicic Sand Spitter`).
    Beasts,
    /// Forward-compatibility fallback for 6-link routes added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Which 6-socketing method is cheaper for the league.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketMethod {
    /// Bench 6-sockets (`350 Jeweller's Orbs`).
    BenchJewellers,
    /// `Omen of the Jeweller` + `1 Jeweller's Orb`.
    OmenOfTheJeweller,
    /// Forward-compatibility fallback for 6-socket methods added by newer servers.
    #[serde(other)]
    Unknown,
}

impl SocketMethod {
    /// Minimum item level required for this 6-socketing method, if any.
    ///
    /// `Omen of the Jeweller` consumes a regular Jeweller's Orb and therefore
    /// respects item level (`ilvl 50+` for 6 sockets), whereas the 350
    /// Jeweller's Crafting Bench recipe ignores item level.
    pub const fn min_item_level(self) -> Option<u8> {
        match self {
            Self::BenchJewellers | Self::Unknown => None,
            Self::OmenOfTheJeweller => Some(OMEN_JEWELLER_MIN_ILVL),
        }
    }
}

/// Priced currency/material snapshot for one PoE 1 item in Chaos.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PricedMaterial {
    /// Chaos price.
    pub chaos: f64,
    /// Listing count (when priced from stash/item endpoints).
    pub listings: Option<i64>,
    /// `true` when stash listings are `< 5` or an exchange quote is thin.
    #[serde(default)]
    pub thin: bool,
}

/// One evaluated 6-linking route (Bench or Bestiary) for a unique item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkRoute {
    /// Route kind.
    pub kind: LinkRouteKind,
    /// 6-socket cost in Chaos.
    pub socket_cost: f64,
    /// 6-link material cost (excluding base unique and sockets) in Chaos.
    pub link_cost: f64,
    /// Total craft cost (`unlinked + socket_cost + link_cost`) in Chaos.
    pub total_cost: f64,
    /// Net Chaos profit (`six_link - total_cost`).
    pub profit: f64,
    /// `true` when the unique or any material on this route has thin listings.
    #[serde(default)]
    pub thin: bool,
}

/// One paired uncorrupted unique row on the 6-links board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkRow {
    /// Overview type (`"UniqueArmour"` or `"UniqueWeapon"`).
    pub overview_type: String,
    /// Unique item name.
    pub name: String,
    /// Base item type name.
    pub base_type: Option<String>,
    /// Optional variant label.
    pub variant: Option<String>,
    /// Item class ID from poe.ninja (for relic distinction).
    pub item_class: Option<i64>,
    /// Unlinked unique price in Chaos.
    pub unlinked_chaos: f64,
    /// Unlinked listing count.
    pub unlinked_listings: Option<i64>,
    /// Six-linked unique price in Chaos.
    pub linked_chaos: f64,
    /// Six-linked listing count.
    pub linked_listings: Option<i64>,
    /// Selected best route (solid preferred over thin, except thin-profitable vs losing solid).
    pub best: LinkRoute,
    /// All evaluated routes for this unique.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub routes: Vec<LinkRoute>,
    /// `true` when `best.thin` is set.
    #[serde(default)]
    pub thin: bool,
}

/// Corrupted 6-link currency prices and Markov policy recommendations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorruptedSummary {
    /// Chaos prices of Tainted Fusing, Fusing, and Vaal Orb.
    pub prices: TaintedPrices,
    /// Optimal recommendations for every starting link count (`0, 2, 3, 4, 5`).
    #[serde(default)]
    pub recommendations: HashMap<u8, Recommendation>,
}

/// Resolved 6-link crafting material costs for a PoE 1 league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkMaterials {
    /// Cheapest 6-socket method.
    pub socket_method: SocketMethod,
    /// Minimum item level required by `socket_method` (`Some(50)` for Omen, `None` for bench).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_min_ilvl: Option<u8>,
    /// 6-socket Chaos cost (`min(350 * jeweller, omen + jeweller)`).
    pub socket_cost: f64,
    /// Whether the chosen 6-socket method relies on a thin price.
    #[serde(default)]
    pub socket_thin: bool,
    /// Jeweller's Orb Chaos price.
    pub jeweller: f64,
    /// Optional Omen of the Jeweller Chaos price.
    pub omen: Option<PricedMaterial>,
    /// Orb of Fusing Chaos price, if available.
    pub fusing: Option<f64>,
    /// `Black Mórrigan` beast price, if available.
    pub black_morrigan: Option<PricedMaterial>,
    /// `Craicic Sand Spitter` beast price, if available.
    pub craicic_sand_spitter: Option<PricedMaterial>,
}

/// Complete PoE 1 6-Links board (uncorrupted unique routes + corrupted optimizer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinksBoard {
    /// Newest unique/currency fetch timestamp (Unix seconds).
    pub fetched_at: Option<i64>,
    /// Resolved socket and linking material prices, if Jeweller's Orb is priced.
    pub materials: Option<LinkMaterials>,
    /// Paired uncorrupted unique 6-link rows sorted solid first, highest profit first.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<LinkRow>,
    /// Corrupted 6-link Markov optimizer summary when all 3 currencies are priced.
    pub corrupted: Option<CorruptedSummary>,
}

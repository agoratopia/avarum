//! PoE 1 Bestiary priced beasts board wire DTOs and family classification.

use serde::{Deserialize, Serialize};

/// Bestiary family / category for a captured PoE 1 beast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeastKin {
    /// The Wilds (`Farric *` + `Farrul, First of the Plains`).
    Wilds,
    /// The Sands (`Saqawine *` + `Saqawal, First of the Sky`).
    Sands,
    /// The Caverns (`Fenumal *` + `Fenumus, First of the Night`).
    Caverns,
    /// The Deep (`Craicic *` + `Craiceann, First of the Deep`).
    Deep,
    /// Harvest-memory / Wild/Vivid/Primal & `Black Mórrigan`.
    Threads,
    /// Uncategorized beasts (also used as forward-compatibility fallback).
    #[serde(other)]
    Other,
}

impl BeastKin {
    /// Display name of the family/category.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wilds => "The Wilds",
            Self::Sands => "The Sands",
            Self::Caverns => "The Caverns",
            Self::Deep => "The Deep",
            Self::Threads => "Threads",
            Self::Other => "Other",
        }
    }
}

/// One priced PoE 1 beast row from poe.ninja.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeastRow {
    /// Beast display name.
    pub name: String,
    /// poe.ninja details slug.
    pub details_id: String,
    /// Classified Bestiary family/category.
    pub kin: BeastKin,
    /// Chaos Orb price.
    pub chaos: f64,
    /// poe.ninja listing count, if reported.
    pub listings: Option<i64>,
    /// Fetch timestamp (Unix seconds).
    pub fetched_at: i64,
    /// `true` when `listings < 5` or missing.
    #[serde(default)]
    pub thin: bool,
}

/// Complete PoE 1 Bestiary board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeastsBoard {
    /// Newest poe.ninja Beast fetch timestamp (Unix seconds), if any.
    pub fetched_at: Option<i64>,
    /// All priced beasts sorted solid first, priciest first.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub beasts: Vec<BeastRow>,
}

/// Classifies a PoE 1 beast name into its [`BeastKin`].
pub fn classify_kin(name: &str) -> BeastKin {
    match name {
        "Farrul, First of the Plains" => return BeastKin::Wilds,
        "Saqawal, First of the Sky" => return BeastKin::Sands,
        "Fenumus, First of the Night" => return BeastKin::Caverns,
        "Craiceann, First of the Deep" => return BeastKin::Deep,
        "Black Mórrigan" => return BeastKin::Threads,
        _ => {}
    }

    let first_word = name.split(' ').next().unwrap_or("");
    match first_word {
        "Farric" => BeastKin::Wilds,
        "Saqawine" => BeastKin::Sands,
        "Fenumal" => BeastKin::Caverns,
        "Craicic" => BeastKin::Deep,
        "Wild" | "Vivid" | "Primal" => BeastKin::Threads,
        _ => BeastKin::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_all_bestiary_families_and_labels() {
        assert_eq!(classify_kin("Farric Tiger Alpha"), BeastKin::Wilds);
        assert_eq!(classify_kin("Farrul, First of the Plains"), BeastKin::Wilds);
        assert_eq!(classify_kin("Saqawine Retch"), BeastKin::Sands);
        assert_eq!(classify_kin("Saqawal, First of the Sky"), BeastKin::Sands);
        assert_eq!(classify_kin("Fenumal Plagued Arachnid"), BeastKin::Caverns);
        assert_eq!(
            classify_kin("Fenumus, First of the Night"),
            BeastKin::Caverns
        );
        assert_eq!(classify_kin("Craicic Chimeral"), BeastKin::Deep);
        assert_eq!(classify_kin("Craiceann, First of the Deep"), BeastKin::Deep);
        assert_eq!(classify_kin("Black Mórrigan"), BeastKin::Threads);
        assert_eq!(classify_kin("Wild Bristle Matron"), BeastKin::Threads);
        assert_eq!(classify_kin("Vivid Watcher"), BeastKin::Threads);
        assert_eq!(classify_kin("Primal Crushclaw"), BeastKin::Threads);
        assert_eq!(classify_kin("Rhoa"), BeastKin::Other);

        assert_eq!(BeastKin::Wilds.label(), "The Wilds");
        assert_eq!(BeastKin::Sands.label(), "The Sands");
        assert_eq!(BeastKin::Caverns.label(), "The Caverns");
        assert_eq!(BeastKin::Deep.label(), "The Deep");
        assert_eq!(BeastKin::Threads.label(), "Threads");
        assert_eq!(BeastKin::Other.label(), "Other");
    }
}

//! Modifier trade-desirability classification for rare and magic equipment.
//!
//! Used by Smart filter selection to avoid auto-enabling filler T1/T2 stats
//! (such as Light Radius, Stun and Block Recovery, or Reduced Attribute
//! Requirements) and by empty-search relaxation to drop weaker mods first.

use crate::item_parser::{ItemRarity, ParsedItem};

use super::pseudo::{
    ActiveDefenceCoverage, has_armour_defences, is_single_line_local_defence_covered,
};

/// Relative trade desirability tier for rare and magic equipment modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ModDesirability {
    /// Core build-defining or high-demand stats: auto-enable at T1 and T2.
    High,
    /// Useful secondary or situational stats: auto-enable at T1 only.
    Standard,
    /// Filler or low-demand stats: never auto-enable on Smart selection.
    Low,
}

#[derive(Clone, Copy)]
struct ItemDesirabilityContext {
    has_defences: bool,
    is_rare: bool,
    is_belt_or_flask: bool,
}

fn is_low_desirability_line(lower: &str, ctx: ItemDesirabilityContext) -> bool {
    if lower.contains("light radius")
        || lower.contains("stun and block recovery")
        || lower.contains("block recovery")
        || lower.contains("stun recovery")
        || lower.contains("stun duration")
        || lower.contains("reduced attribute requirements")
        || (lower.contains("reflects ") && lower.contains("damage to"))
        || lower.contains("thorns damage")
        || lower.contains("reduced chill duration")
        || lower.contains("reduced freeze duration")
        || lower.contains("reduced shock duration")
        || lower.contains("reduced ignite duration")
        || lower.contains("reduced bleeding duration")
        || lower.contains("reduced poison duration")
        || lower.contains("reduced elemental ailment duration")
    {
        return true;
    }

    if (lower.contains("stun threshold")
        || lower.contains("freeze threshold")
        || lower.contains("ailment threshold"))
        && !lower.contains("energy shield")
    {
        return true;
    }

    if !lower.contains('%')
        && (lower.contains("life per enemy killed")
            || lower.contains("mana per enemy killed")
            || lower.contains("life gained on kill")
            || lower.contains("mana gained on kill"))
    {
        return true;
    }

    if !ctx.is_belt_or_flask
        && (lower.contains("life recovery from flasks")
            || lower.contains("mana recovery from flasks")
            || lower.contains("flask charges gained")
            || lower.contains("flask effect duration"))
    {
        return true;
    }

    if !ctx.has_defences
        && !lower.contains('%')
        && !lower.contains("armour also applies")
        && (lower.contains("to armour") || lower.contains("to evasion rating"))
    {
        return true;
    }

    // Merged hybrid lines combining local armour/evasion/ES/ward scaling with a
    // filler line (e.g. increased Armour + Stun Recovery) should not promote the
    // hybrid mod to Standard/High on rare armour pieces.
    if ctx.is_rare
        && ctx.has_defences
        && is_single_line_local_defence_covered(
            lower,
            false,
            ActiveDefenceCoverage(ActiveDefenceCoverage::ALL_ARMOUR),
        )
    {
        return true;
    }

    false
}

fn is_high_desirability_line(lower: &str, ctx: ItemDesirabilityContext) -> bool {
    if lower.contains("added small passive skills also grant") {
        return false;
    }

    // Exclude negative/penalty variants unless the `reduced` stat itself is desirable.
    let is_beneficial_reduced = lower.contains("reduced extra damage from critical")
        || lower.contains("reduced flask charges used")
        || lower.contains("reduced effect of curses")
        || lower.contains("reduced mana cost");
    if (lower.contains("reduced ") || lower.contains("less ")) && !is_beneficial_reduced {
        return false;
    }

    if is_beneficial_reduced {
        return true;
    }

    lower.contains("to level of ")
        || lower.contains("additional arrow")
        || lower.contains("additional projectile")
        || lower.contains("additional curse")
        || lower.contains("additional target")
        || lower.contains("charm slot")
        || lower.contains("movement speed")
        || lower.contains("increased attack speed")
        || lower.contains("increased cast speed")
        || lower.contains("increased skill speed")
        || lower.contains("increased action speed")
        || lower.contains("cooldown recovery rate")
        || lower.contains("chance to suppress spell damage")
        || (lower.contains("to maximum ") && lower.contains("resistance"))
        || lower.contains("damage taken as")
        || lower.contains("of armour also applies to")
        || lower.contains("additional physical damage reduction")
        || lower.contains("chance to avoid elemental ailments")
        || lower.contains("chance to avoid being")
        || lower.contains("increased maximum life")
        || lower.contains("increased maximum energy shield")
        || lower.contains("increased maximum mana")
        || (lower.contains("to maximum life") && !lower.contains('%'))
        || (!ctx.has_defences && lower.contains("to maximum energy shield") && !lower.contains('%'))
        || lower.contains("to spirit")
        || lower.contains("increased spirit")
        || lower.contains("chance to block")
        || lower.contains("block chance")
        || (lower.contains("recover ") && lower.contains("% of "))
        || lower.contains("to chaos resistance")
        || lower.contains("to all elemental resistances")
        || lower.contains("to fire and cold resistances")
        || lower.contains("to fire and lightning resistances")
        || lower.contains("to cold and lightning resistances")
        || lower.contains("to fire and chaos resistances")
        || lower.contains("to cold and chaos resistances")
        || lower.contains("to lightning and chaos resistances")
        || lower.contains("to fire resistance")
        || lower.contains("to cold resistance")
        || lower.contains("to lightning resistance")
        || lower.contains("to all attributes")
        || lower.contains("critical strike multiplier")
        || (lower.contains("critical ") && lower.contains("damage bonus"))
        || lower.contains("critical strike chance")
        || lower.contains("critical hit chance")
        || lower.contains("damage over time multiplier")
        || (lower.contains("as extra ") && lower.contains("damage"))
        || lower.contains("elemental damage with attack skills")
        || lower.contains("increased spell damage")
        || lower.contains("more spell damage")
        || lower.contains("increased elemental damage")
        || lower.contains("increased fire damage")
        || lower.contains("increased cold damage")
        || lower.contains("increased lightning damage")
        || lower.contains("increased chaos damage")
        || lower.contains("increased physical damage")
        || lower.contains("increased minion damage")
        || lower.contains("minions deal ")
        || (lower.starts_with("adds ") && lower.contains(" damage"))
        || lower.contains("projectile speed")
        || lower.contains("mana regeneration rate")
        || lower.contains("reservation efficiency")
        || lower.contains("effect of your auras")
        || lower.contains("aura effect")
        || lower.contains("rarity of items found")
        || lower.contains("socketed gems")
        || lower.contains("socketed attacks")
        || lower.contains("socketed spells")
        || lower.contains("tailwind")
        || lower.contains("elusive")
        || lower.contains("onslaught")
        || lower.contains("culling strike")
        || lower.contains("intimidate")
        || lower.contains("unnerve")
        || lower.contains("enemies you kill explode")
        || lower.contains("to weapon range")
        || lower.contains("strikes deal splash")
        || lower.contains("pierce an additional")
        || (ctx.is_belt_or_flask
            && (lower.contains("flask effect duration") || lower.contains("increased effect")))
}

/// Classifies a lowercased modifier line (or multi-line hybrid modifier) on
/// `item` into [`ModDesirability`].
pub(super) fn gear_mod_desirability(item: &ParsedItem, lower: &str) -> ModDesirability {
    let ctx = ItemDesirabilityContext {
        has_defences: has_armour_defences(item),
        is_rare: item.rarity == ItemRarity::Rare,
        is_belt_or_flask: item.item_class.eq_ignore_ascii_case("Belts")
            || item.item_class.ends_with("Flasks"),
    };

    let mut saw_line = false;
    let mut best = ModDesirability::Low;

    for line in lower.lines().map(str::trim).filter(|l| !l.is_empty()) {
        saw_line = true;
        let line_rank = if is_low_desirability_line(line, ctx) {
            ModDesirability::Low
        } else if is_high_desirability_line(line, ctx) {
            ModDesirability::High
        } else {
            ModDesirability::Standard
        };
        if line_rank < best {
            best = line_rank;
        }
    }

    if saw_line {
        best
    } else {
        ModDesirability::Standard
    }
}

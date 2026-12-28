//! Shared rule-emission helpers used by both PoE 1 and PoE 2 filter compilers.

use std::collections::{BTreeMap, BTreeSet};

use crate::filter_economy::{FilterCategory, FilterEconomyBoard};
use crate::filter_profile::{FilterProfile, PinAction, PinTier, ScrollMode};

use crate::filter::class_map::ClassResolver;
use crate::filter::economy::{EconomyBuckets, EffectiveThresholds};
use crate::filter::ir::{CompareOp, Condition, FilterDocument, Rarity, RuleBlock};
use crate::filter::themes::{PlateStyle, ThemePalette};

/// Appends an `AreaLevel >= area_gate` condition to an endgame `Hide` rule when
/// leveling mode is enabled so endgame strictness never hides campaign drops.
#[must_use]
pub fn gate_endgame_hide(
    mut block: RuleBlock,
    leveling_enabled: bool,
    area_gate: u16,
) -> RuleBlock {
    if leveling_enabled {
        block
            .conditions
            .push(Condition::AreaLevel(CompareOp::Gte, area_gate));
    }
    block
}

/// Emits rarity-differentiated quiet (`32px`) rules from a base [`RuleBlock`]
/// (which must not already include a `Rarity` condition).
///
/// Preserves the base plate's dark translucent background, 1px subtype border,
/// and font size while differentiating Normal (off-white/silver), Magic
/// (Magic-blue tint), and Rare (classic rare-yellow) via text colour.
pub fn push_quiet_rarity_rules(
    doc: &mut FilterDocument,
    base_block: RuleBlock,
    plate: PlateStyle,
    pal: &ThemePalette,
    max_rarity: Rarity,
) {
    debug_assert!(
        !base_block
            .conditions
            .iter()
            .any(|c| matches!(c, Condition::Rarity(_, _))),
        "push_quiet_rarity_rules expects base_block without an existing Rarity condition"
    );
    let rarities: &[Rarity] = match max_rarity {
        Rarity::Normal => &[Rarity::Normal],
        Rarity::Magic => &[Rarity::Magic, Rarity::Normal],
        Rarity::Rare => &[Rarity::Rare, Rarity::Magic, Rarity::Normal],
        Rarity::Unique => &[Rarity::Unique, Rarity::Rare, Rarity::Magic, Rarity::Normal],
    };

    let Some((&last, head)) = rarities.split_last() else {
        return;
    };
    let mut emit = |mut block: RuleBlock, rarity: Rarity| {
        if let Some(comment) = &mut block.comment {
            comment.push_str(" [");
            comment.push_str(rarity.keyword());
            comment.push(']');
        }
        let insert_idx = usize::from(matches!(
            block.conditions.first(),
            Some(Condition::AreaLevel(_, _))
        ));
        block
            .conditions
            .insert(insert_idx, Condition::Rarity(CompareOp::Exact, rarity));
        block.actions = pal.quiet_rarity_plate(plate, rarity).to_actions(false);
        doc.push(block);
    };
    for &rarity in head {
        emit(base_block.clone(), rarity);
    }
    emit(base_block, last);
}

/// Step 1: Emits user manual pins (`AlwaysShow` grouped by tier, then `AlwaysHide`)
/// and returns the set of pinned exact `BaseType` names.
pub fn emit_manual_pins(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    pal: &ThemePalette,
) -> BTreeSet<String> {
    let mut pinned = BTreeSet::new();
    let mut show_by_tier: BTreeMap<PinTier, Vec<String>> = BTreeMap::new();
    let mut hide_names: Vec<String> = Vec::new();

    for pin in &profile.pins {
        let name = pin.item_name.trim();
        if name.is_empty() || !pinned.insert(name.to_owned()) {
            continue;
        }
        match pin.action {
            PinAction::AlwaysShow { tier } => {
                show_by_tier.entry(tier).or_default().push(name.to_owned());
            }
            PinAction::AlwaysHide => hide_names.push(name.to_owned()),
        }
    }

    for (tier, names) in show_by_tier {
        let plate = match tier {
            PinTier::S => pal.currency.s,
            PinTier::A => pal.currency.a,
            PinTier::B => pal.currency.b,
            PinTier::C => pal.c_low,
        };
        let with_sound = !matches!(tier, PinTier::C);
        doc.push(
            RuleBlock::show(format!("1. Manual Pin — Always Show ({})", tier.label()))
                .with_condition(Condition::base_type_exact(names))
                .with_styles(plate.to_actions(with_sound)),
        );
    }

    if !hide_names.is_empty() {
        doc.push(
            RuleBlock::hide("1. Manual Pin — Always Hide")
                .with_condition(Condition::base_type_exact(hide_names)),
        );
    }

    pinned
}

/// Step 3: Emits Economy S-tier, Immutable A-floor currencies, Economy A-tier,
/// and High-Value Ambiguous Unique bases.
pub fn emit_s_and_a_economy(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    buckets: &EconomyBuckets,
    a_floor_currency: &[&str],
) {
    for ((group, cls), names) in &buckets.s_items {
        let mut block = RuleBlock::show(format!("3. Economy — S · Tink ({})", group.label()));
        if *group == crate::filter::themes::DropGroup::Map {
            block = block.with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare));
        }
        if let Some(c) = cls {
            block = block.with_condition(Condition::class_exact([c.as_str()]));
        }
        block = block
            .with_condition(Condition::base_type_exact(names.iter().cloned()))
            .with_styles(pal.group(*group).s.to_actions(true));
        doc.push(block);
    }

    if !buckets.unique_s.is_empty() {
        doc.push(
            RuleBlock::show("3. Economy — S · Tink Uniques")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::base_type_exact(buckets.unique_s.iter().cloned()))
                .with_styles(pal.uniques.s.to_actions(true)),
        );
    }

    if let Some(curr) = classes.get("StackableCurrency") {
        doc.push(
            RuleBlock::show("3. Immutable A-Floor Currency")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(a_floor_currency.iter().copied()))
                .with_styles(pal.currency.a.to_actions(true)),
        );
    }

    for ((group, cls), names) in &buckets.a_items {
        let mut block = RuleBlock::show(format!("3. Economy — A · High ({})", group.label()));
        if *group == crate::filter::themes::DropGroup::Map {
            block = block.with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare));
        }
        if let Some(c) = cls {
            block = block.with_condition(Condition::class_exact([c.as_str()]));
        }
        block = block
            .with_condition(Condition::base_type_exact(names.iter().cloned()))
            .with_styles(pal.group(*group).a.to_actions(true));
        doc.push(block);
    }

    if !buckets.unique_a.is_empty() {
        doc.push(
            RuleBlock::show("3. Economy — A · High Uniques")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::base_type_exact(buckets.unique_a.iter().cloned()))
                .with_styles(pal.uniques.a.to_actions(true)),
        );
    }

    if !buckets.unique_ambiguous_high.is_empty() {
        doc.push(
            RuleBlock::show("3. High-Value Ambiguous Unique Bases")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::base_type_exact(
                    buckets.unique_ambiguous_high.iter().cloned(),
                ))
                .with_styles(pal.unique_ambig.to_actions(true)),
        );
    }
}

/// Step 6: Emits Immutable B-floor currencies, B-tier economy families,
/// and mid/ambiguous unique bases.
pub fn emit_b_tier_and_uniques(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    buckets: &EconomyBuckets,
    b_floor_currency: &[&str],
) {
    if let Some(curr) = classes.get("StackableCurrency") {
        doc.push(
            RuleBlock::show("6. Immutable B-Floor Currency")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(b_floor_currency.iter().copied()))
                .with_styles(pal.currency.b.to_actions(true)),
        );
    }

    for ((family, cls), names) in &buckets.b_items {
        let plate = pal.b_plate_for(family.plate_category());
        let mut block = RuleBlock::show(format!("6. Economy — {}", family.label()));
        if *family == crate::filter::economy::BFamily::Map {
            block = block.with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare));
        }
        if let Some(c) = cls {
            block = block.with_condition(Condition::class_exact([c.as_str()]));
        }
        block = block
            .with_condition(Condition::base_type_exact(names.iter().cloned()))
            .with_styles(plate.to_actions(true));
        doc.push(block);
    }

    if !buckets.unique_ambiguous_mid.is_empty() {
        doc.push(
            RuleBlock::show("6. Ambiguous / Unpriced Unique Bases")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::base_type_exact(
                    buckets.unique_ambiguous_mid.iter().cloned(),
                ))
                .with_styles(pal.unique_ambig.to_actions(true)),
        );
    }

    if !buckets.unique_b.is_empty() {
        doc.push(
            RuleBlock::show("6. Economy — B-Tier Uniques")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::base_type_exact(buckets.unique_b.iter().cloned()))
                .with_styles(pal.uniques.b.to_actions(false)),
        );
    }
}

/// Step 7: Emits utility currency `StackSize >= N` rescue rules and scroll stacks
/// strictly ABOVE Step 9 hides.
pub fn emit_utility_stacks(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
    buckets: &EconomyBuckets,
    scroll_names: &[&str],
) {
    let Some(curr) = classes.get("StackableCurrency") else {
        return;
    };
    let curr_c_sound = profile
        .category_config(FilterCategory::Currency)
        .c_tier_sound;

    for (&min_stack, names) in &buckets.utility_stacks {
        doc.push(
            RuleBlock::show(format!("7. Utility Currency Stacks (>= {min_stack})"))
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::StackSize(CompareOp::Gte, min_stack))
                .with_condition(Condition::base_type_exact(names.iter().cloned()))
                .with_styles(pal.currency.c.to_actions(curr_c_sound)),
        );
    }

    if profile.scrolls == ScrollMode::Stacks {
        doc.push(
            RuleBlock::show("7. Utility Scrolls — Stacks (>= 5)")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::StackSize(CompareOp::Gte, 5))
                .with_condition(Condition::base_type_exact(scroll_names.iter().copied()))
                .with_styles(pal.c_low.to_actions(false)),
        );
    }
}

/// Step 8 (shared): Emits C-tier visible economy items, non-hidden uniques, and
/// LeagueStart/Standard cheap corrupted unique rescue rules.
pub fn emit_c_tier_economy(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    pal: &ThemePalette,
    buckets: &EconomyBuckets,
) {
    for ((family, with_sound, cls), names) in &buckets.c_items {
        let plate = pal.c_plate_for(family.plate_category());
        let mut block = RuleBlock::show(format!("8. Economy — {}", family.c_label()));
        if *family == crate::filter::economy::BFamily::Map {
            block = block
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Normal))
                .with_condition(Condition::Corrupted(false));
        }
        if let Some(c) = cls {
            block = block.with_condition(Condition::class_exact([c.as_str()]));
        }
        block = block
            .with_condition(Condition::base_type_exact(names.iter().cloned()))
            .with_styles(plate.to_actions(*with_sound));
        doc.push(block);
    }

    if !buckets.unique_c.is_empty() {
        let u_sound = profile.category_config(FilterCategory::Unique).c_tier_sound;
        doc.push(
            RuleBlock::show("8. Economy — C-Tier / Protected Uniques")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::base_type_exact(buckets.unique_c.iter().cloned()))
                .with_styles(pal.uniques.c.to_actions(u_sound)),
        );
    }

    if buckets.protect_cheap_corrupted_uniques && !buckets.unique_hide.is_empty() {
        doc.push(
            RuleBlock::show("8. Protected — Cheap Corrupted Uniques (LeagueStart / Standard)")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::Corrupted(true))
                .with_condition(Condition::base_type_exact(
                    buckets.unique_hide.iter().cloned(),
                ))
                .with_styles(pal.uniques.c.to_actions(false)),
        );
    }
}

/// Step 8 (shared): Emits Gold stack threshold rules and single-scroll Show rule.
pub fn emit_gold_and_scroll_show(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
    scroll_names: &[&str],
    area_gate: u16,
) {
    if profile.min_gold > 0 {
        doc.push(
            RuleBlock::show(format!("8. Utility — Gold (>= {})", profile.min_gold))
                .with_condition(Condition::base_type_exact(["Gold"]))
                .with_condition(Condition::StackSize(CompareOp::Gte, profile.min_gold))
                .with_styles(pal.gold.to_actions(false)),
        );
        doc.push(gate_endgame_hide(
            RuleBlock::hide(format!(
                "8. Utility — Hide Small Gold (< {})",
                profile.min_gold
            ))
            .with_condition(Condition::base_type_exact(["Gold"]))
            .with_condition(Condition::StackSize(CompareOp::Lt, profile.min_gold)),
            profile.leveling.enabled,
            area_gate,
        ));
    } else {
        doc.push(
            RuleBlock::show("8. Utility — All Gold")
                .with_condition(Condition::base_type_exact(["Gold"]))
                .with_styles(pal.gold.to_actions(false)),
        );
    }

    if profile.scrolls == ScrollMode::Show
        && let Some(curr) = classes.get("StackableCurrency")
    {
        doc.push(
            RuleBlock::show("8. Utility — Scrolls")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(scroll_names.iter().copied()))
                .with_styles(pal.c_low.to_actions(false)),
        );
    }
}

/// Step 9: Emits scroll hides and fail-open-guarded economy `Hide` blocks.
pub fn emit_economy_hides(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    buckets: &EconomyBuckets,
    scroll_names: &[&str],
    area_gate: u16,
) {
    if matches!(profile.scrolls, ScrollMode::Stacks | ScrollMode::Hide)
        && let Some(curr) = classes.get("StackableCurrency")
    {
        doc.push(gate_endgame_hide(
            RuleBlock::hide("9. Utility — Hide Remaining Scrolls")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(scroll_names.iter().copied())),
            profile.leveling.enabled,
            area_gate,
        ));
    }

    if !board.is_fresh {
        return;
    }

    for (cls, names) in &buckets.hide_items {
        let mut block = RuleBlock::hide("9. Economy — Hide Below Threshold");
        if cls.is_some() && cls.as_deref() == classes.get("TowerAugmentation") {
            block = block
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Normal))
                .with_condition(Condition::Corrupted(false));
        }
        if let Some(c) = cls {
            block = block.with_condition(Condition::class_exact([c.as_str()]));
        }
        block = block.with_condition(Condition::base_type_exact(names.iter().cloned()));
        doc.push(gate_endgame_hide(
            block,
            profile.leveling.enabled,
            area_gate,
        ));
    }

    if !buckets.unique_hide.is_empty() {
        let mut block = RuleBlock::hide("9. Economy — Hide Cheap Unambiguous Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique));
        if buckets.protect_cheap_corrupted_uniques {
            block = block.with_condition(Condition::Corrupted(false));
        }
        block = block.with_condition(Condition::base_type_exact(
            buckets.unique_hide.iter().cloned(),
        ));
        doc.push(gate_endgame_hide(
            block,
            profile.leveling.enabled,
            area_gate,
        ));
    }
}

/// Step 9 (shared): Emits explicit hide/quiet rules for known low-value currency shards
/// absent from CX/poe.ninja so they never leak into Step 11 Loud Safety Catch-All.
///
/// Respects manual pins, live economy items, fail-open mode (`board.is_fresh`), and
/// user currency-hiding overrides (`hide_utility_singles`, `Currency.allow_hiding`,
/// `hide_below_base > 0.0`).
#[expect(clippy::too_many_arguments)]
pub fn emit_unpriced_low_shards(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
    pinned_names: &BTreeSet<String>,
    low_shards: &[&str],
    area_gate: u16,
) {
    let Some(curr) = classes.get("StackableCurrency") else {
        return;
    };
    let priced_names: BTreeSet<&str> = board.items.iter().map(|i| i.name.trim()).collect();
    let unpriced_shards: Vec<&str> = low_shards
        .iter()
        .copied()
        .filter(|&name| !pinned_names.contains(name) && !priced_names.contains(name))
        .collect();
    if unpriced_shards.is_empty() {
        return;
    }

    let thresholds = EffectiveThresholds::from_profile(profile);
    let currency_cfg = profile.category_config(FilterCategory::Currency);
    let may_hide = board.is_fresh
        && profile.hide_utility_singles()
        && currency_cfg.allow_hiding
        && thresholds.hide_below_base > 0.0;

    if may_hide {
        doc.push(gate_endgame_hide(
            RuleBlock::hide("9. Utility — Hide Unpriced Low Shards")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(unpriced_shards)),
            profile.leveling.enabled,
            area_gate,
        ));
    } else {
        doc.push(
            RuleBlock::show("9. Utility — Unpriced Low Shards (Quiet)")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(unpriced_shards))
                .with_styles(pal.c_low.to_actions(false)),
        );
    }
}

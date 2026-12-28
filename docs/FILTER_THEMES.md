# Loot Filter Colour Theme Guidelines

Guidelines for authoring and maintaining Path of Exile 1 and 2 loot filter
colour themes in `crates/avarum-core/src/filter/themes.rs` and
`crates/avarum-core/src/filter_profile.rs`.

## Three-Axis Visual Structure

Each loot filter theme separates what dropped, which subtype it belongs to, and
how valuable it is across three independent channels:

1. Drop group maps to primary hue (8 distinct hue families).
2. Subtype maps to border and secondary text accent within the parent group's fill.
3. Value tier maps to font size and background luminance ramp (`C -> B -> A -> S`).

Keep `S` and `A` tiers recognizable by item group rather than collapsing them
into a single global colour, and keep unrelated groups from falling back to
muddy dark-on-dark fills.

## Axis 1: Core Drop Groups

Every theme assigns 8 clearly separated primary hues across these drop groups:

| Drop Group | Covers | Default Minimap Shape (`A`/`B`) |
|---|---|---|
| Currency | Core orbs, utility stacks, Gold | `Circle` |
| Uniques | Standard, ambiguous/chase, replica, foil uniques | `Cross` |
| Maps & Endgame | Maps, Waystones, T17/Guardian, Blighted, Tablets, Logbooks, Heist, Sanctum | `Square` |
| Fragments & Scarabs | Map fragments, Scarabs, invitations, splinters, boss keys | `Diamond` |
| Div Cards / Cores | PoE 1 Divination Cards, PoE 2 Runes / Soul Cores / Idols | `Square` |
| League Mats | Essences, Fossils, Oils, Delirium / Distilled Emotions, Omens | `Circle` |
| Gems | Skill/Support, Vaal, Transfigured, Awakened/Exceptional, PoE 2 Uncut | `Triangle` |
| Gear & Crafting | Plain rares, clean/priced bases, fractured, synth/influenced, jewels, clusters, salvage | `Hexagon` |

Two reserved system styles stay unmistakable in every theme:

- Quest and instance-local drops use bright high-visibility Quest Green (or a
  faction-safe equivalent) at `40px` with a `Pentagon` minimap icon.
- The safety catch-all for unrecognized or new-league items uses a loud
  contrasting alert plate (`42px`, `Kite` icon, sound `10`).

## Axis 2: Subtype Accents

Subtypes inherit their parent group's background fill so the drop group stays
readable in peripheral vision, and differentiate with a 1px border colour (plus
lightly tinted text where needed):

### Gear & Crafting

- `gear_rare`: quiet dark-charcoal routine rare (`32px`, classic rare-yellow text).
- `gear_base` and `gear_base_low`: prominent crafting bases (priced PoE 1 bases,
  chancing bases, Stygian Vise, Breach Rings, Exotic bases at `38px` with a
  crisp ivory/silver border) and routine PoE 2 clean crafting bases (`32px`,
  muted ivory/silver border, no sound, beam, or minimap icon).
- `gear_fractured`: Fractured items, Memory Strands, over-quality `> 20%`, and
  drop-only mods with a warm gold/amber border.
- `gear_influenced`: Synthesised, Influenced, Eldritch-implicit, Enchanted, and
  PoE 2 Tiered Unid Rare items with a cyan/ice border.
- `gear_jewel` and `gear_jewel_low`: Jewels, Abyss Jewels, and Cluster Jewels
  with an emerald/teal border.
- `gear_utility`: Salvage, 5L, 6S, RGB, Flasks, Tinctures, Charms, and Heist
  Rogue Gear (`32px`, cool steel border).
- Quiet `32px` mixed-rarity rules (Clean Crafting Bases, Salvage, Flasks,
  Charms, Tinctures, Heist gear, quiet Breach Rings, quiet Jewels, and campaign
  Normal/Magic gear bands) keep the same dark translucent background, 1px
  subtype border, and `32px` font size while tinting text by rarity: Normal
  keeps off-white/silver text, Magic uses `quiet_magic_text` (`#9AB4FF`,
  distinct from cyan influenced plates), and Rare uses classic rare-yellow
  (`gear_rare.text`).

### Other Groups

- Uniques: `unique_ambig` uses a high-visibility gold/ivory border (`40px`,
  permanent beam) and `unique_special` covers Replica and Corrupted Unique
  Jewels with a rose/prismatic border (`40px`).
- Maps & Endgame: `map_pinnacle` (PoE 1 T17, Guardian, Conqueror, and
  Blight-Ravaged maps) uses the `A` fill with a crimson/ember border (`42px`),
  and `map_special` (Precursor Tablets, Logbooks, Heist, Sanctum, Trial Keys,
  Blighted/Enchanted maps) uses the `B` fill with a cool accent border (`38px`).
  Standard PoE 2 Tier 15+ Waystones stay on `maps.b` (`38px`, temp beam) so
  regular sustain drops stay readable without A-tier alarm fatigue.
- Fragments & Scarabs: `frag_scarab` and `frag_scarab_c` use a warm
  amber/terracotta/cyan border accent to separate Scarabs from Fragments.
- League Mats: Essences and Fossils use base `mats`; `mat_delirium` and
  `mat_delirium_c` (Oils and Delirium/Distilled) use a cool aqua accent border;
  `mat_omen` and `mat_omen_c` (Ritual Omens) use a sharp crimson/ember accent
  border.
- Gems: `gem_vaal` uses a crimson border on the `B` fill, and `gem_prestige`
  (Awakened, Exceptional, Enchanted, L21+, 20q+, and L20 Uncut) uses the `A`
  fill with a gold border (`42px`).

## Axis 3: Value Tier Size and Luminance Ramp

PoE `.filter` syntax has no bold font weight, so visual emphasis comes from font
size, background fill luminance and alpha, beams, and minimap icons:

| Tier | Font Size | Background | Text | 1px Border | Audio / Beam / Minimap |
|---|---|---|---|---|---|
| S (Tink) | `45` | Crisp bright white or faction-tinted ivory (`a=255`) | Deep saturated group hue (`>= 5.5:1` contrast) | Vivid group hue (`a=255`) | Sound `6` (300), permanent beam, `Large Star` |
| A (High) | `42` | Vivid solid group hue (`a=252`) | Pitch-dark ink on bright hues (`L > 0.45`) or `#FFFFFF` on deep hues (`L < 0.25`) | Bright contrasting highlight (`a=255`) | Sound `1` (300), permanent beam, `Medium` group shape |
| B (Mid) | `38` | Rich saturated medium-dark group fill (`a=246`) with clear hue chroma, or a muted dusty-pastel fill in light-surface themes like Pastel, never muddy grey-brown | Bright crisp tinted white (`a=255`), or deep dark ink on light dusty-pastel fills | Bright saturated group or subtype accent (`a=255`) | Group B sound, `Temp` beam, `Small` group shape |
| C (Low) | `32` | Dark translucent group-tinted backing (`a=222`) | Clean readable group-coloured text (`a=255`) | Muted group or subtype border (`a=185`) | Optional soft sound `4` (160), no beam, no minimap |

## Contrast and Balance

- Check palettes against real PoE terrain rather than only dark UI cards: dark
  dungeon stone, crimson/fire ground, green forest, and bright snow or sand.
- Every `S`, `A`, `B`, and `C` plate must pass at least 4.5:1 WCAG relative
  luminance contrast (aiming for 6:1+ on `S`/`A`/`B`). Unit tests in
  `crates/avarum-core/src/filter/mod.rs` enforce this automatically.
- Keep all 8 groups at a given tier at comparable perceptual lightness and
  saturation so a `B` plate does not outshout an `A` plate and neighbouring
  drops in a pile remain harmonious.
- Give `B` backgrounds unmistakable hue chroma paired with bright borders so
  they separate cleanly from dark map floors while staying one clear step
  quieter than `A`'s solid fill.

## Creating New Themes

Wraeclast Classic is the default theme and anchors each group to Path of Exile's
familiar drop colours (burnished gold Currency, burnt orange Uniques, steel
Maps, crimson Fragments, sky-blue Div Cards, amethyst League Mats, jade-teal
Gems, yellow/ivory Gear).

Additional themes should look immediately distinct rather than tweaking the
saturation or brightness of Wraeclast Classic under the same hue assignments.
Anchor each alternate theme to a PoE faction/world motif or a cohesive colour
system (such as Exarch & Eater, Breach & Delirium, Pastel, or Kanagawa):

1. Rotate primary drop-group hues to reflect the theme's palette (for example,
   Exarch & Eater cyan Currency and searing magma Uniques, Breach magenta
   Currency and Chayula violet Fragments, Pastel macaron fills with deep ink,
   or Kanagawa ukiyo-e mineral pigments on sumi-ink darks).
2. Pick a theme-appropriate S-tier flash tint (such as icy starlight `#F2FAFF`
   for Exarch & Eater, pure `#FFFFFF` for Breach & Delirium, pearl-blush
   `#FFF8FB` for Pastel, or wave-foam ivory `#F5F2E4` for Kanagawa).
3. Override subtype accents where the theme has iconic pairings (for example,
   Exarch orange borders on Eldritch T17 maps and Omens, or Kanagawa `carpYellow`
   and `springBlue` borders on Fractured and Influenced gear). Whenever a
   subtype overrides `.beam`, update `.minimap` via `with_accent_beam(...)` so
   beam and minimap icon colours stay aligned.
4. Verify that all 8 `A`-tier backgrounds are distinct, every plate passes the
   `>= 4.5:1` contrast test, and all themes compile cleanly for both PoE 1 and
   PoE 2.

## Adding a Theme to the Codebase

1. Add the enum variant, `FilterTheme::ALL` entry, and `label()` arm in
   `crates/avarum-core/src/filter_profile.rs` (if renaming or replacing an older
   theme, add `#[serde(alias = "...")]` so saved user configs migrate cleanly).
2. Add the `const` `ThemePalette` via `build_theme(...)` and wire it in
   `palette()` in `crates/avarum-core/src/filter/themes.rs`.
3. Update the theme count assertion in `crates/avarum-core/src/filter/mod.rs`
   and run `cargo test --workspace` so the contrast, tier-ramp, distinct-hue,
   and cross-game compile tests validate the new theme.
4. Confirm the `Colour Theme` pill bar and live `Plate Preview` strip in
   `crates/avarum-desktop/src/views/filter.rs` wrap cleanly without truncated
   labels.

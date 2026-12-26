# Development Guide

Instructions for building, running, and testing Avarum from source on Windows.

## Workspace Layout

- `crates/avarum-core`: shared domain types, API wire DTOs, PoE 1 & 2 clipboard
  item parser, trade query builder, regex builder, loot filter generator, and
  stateless calculators (pure library, zero network or database I/O).
- `crates/avarum-desktop`: native Windows Dioxus Desktop client (`avarum.exe`),
  Tailwind CSS v4 styling, local SQLite cache, and Windows DPAPI credential
  storage.
- `fixtures/`: clipboard item samples and item-class metadata used by unit
  tests (tests never touch the network).
- `docs/FILTER_THEMES.md`: guidelines for loot filter colour themes.

## Prerequisites

- Rust with the Windows MSVC toolchain (`cargo`, `rustfmt`, `clippy`).
- The standalone [Tailwind CSS v4](https://github.com/tailwindlabs/tailwindcss/releases)
  CLI binary (`tailwindcss` on `PATH`). No Node.js or npm installation is
  required.

## Building & Running

```sh
# 1. Compile the desktop stylesheet
tailwindcss -i crates/avarum-desktop/assets/css/input.css -o crates/avarum-desktop/assets/css/tailwind.css

# 2. Launch the desktop client
cargo run -p avarum-desktop
```

## Verification Checks

Run the same checks CI runs before opening a PR:

```sh
tailwindcss -i crates/avarum-desktop/assets/css/input.css -o crates/avarum-desktop/assets/css/tailwind.css
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Bundled Fonts & Third-Party Crates

- Alegreya and Alegreya SC (`crates/avarum-desktop/assets/fonts/Alegreya*.woff2`)
  are bundled under [SIL OFL 1.1](../crates/avarum-desktop/assets/fonts/Alegreya-LICENSE.txt).
- IBM Plex Sans and IBM Plex Mono (`crates/avarum-desktop/assets/fonts/IBMPlex*.woff2`)
  are bundled unmodified under [SIL OFL 1.1](../crates/avarum-desktop/assets/fonts/IBMPlex-LICENSE.txt)
  with Reserved Font Name `"Plex"`. Do not subset or modify `IBMPlex*.woff2`
  without renaming.
- Transitive MPL-2.0 crates (`option-ext`, `cssparser`, `cssparser-macros`,
  `dtoa-short`, `selectors`) are linked unmodified via `wry`/`tray-icon`. See
  [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) for source links and
  [deny.toml](../deny.toml) for license policy.

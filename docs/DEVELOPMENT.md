# Development Guide

Instructions for building, running, and testing Avarum from source on Windows.

## Workspace Layout

- `crates/avarum-core`: shared domain types, API wire DTOs, PoE 1 & 2 clipboard
  item parser, trade query builder, regex builder, loot filter generator, and
  stateless calculators (pure library, zero network or database I/O).
- `crates/avarum-desktop`: native Windows Dioxus Desktop client (`avarum.exe`),
  Tailwind CSS v4 styling, local SQLite cache, and Windows DPAPI credential
  storage.
- `crates/avarum-release-tool`: internal CLI for generating Ed25519 signing keys
  and signing or verifying `latest.json` release manifests during CI builds.
- `fixtures/`: clipboard item samples and item-class metadata used by unit
  tests (tests never touch the network).
- `packaging/windows/avarum.iss`: Inno Setup 6 script for building the Windows
  x64 installer.
- `docs/FILTER_THEMES.md`: guidelines for loot filter colour themes.

## Prerequisites

- Rust with the Windows MSVC toolchain (`cargo`, `rustfmt`, `clippy`).
- The standalone [Tailwind CSS v4](https://github.com/tailwindlabs/tailwindcss/releases)
  CLI binary (`tailwindcss` on `PATH`). No Node.js or npm installation is
  required.
- Optional, for building the Windows installer locally:
  [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`).

## Building & Running

```sh
# 1. Compile the desktop stylesheet
tailwindcss -i crates/avarum-desktop/assets/css/input.css -o crates/avarum-desktop/assets/css/tailwind.css

# 2. Launch the desktop client
cargo run -p avarum-desktop
```

### Building the Windows Installer

```powershell
cargo build --release --locked --package avarum-desktop
New-Item -ItemType Directory -Force -Path dist | Out-Null
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" `
  /DAppVersion=0.1.0 `
  /DAppNumericVersion=0.1.0.0 `
  "/DSourceExe=$((Resolve-Path target\release\avarum.exe).ProviderPath)" `
  "/DOutputDir=$((Resolve-Path dist).ProviderPath)" `
  /DOutputBaseFilename=avarum-v0.1.0-windows-x64-setup `
  packaging\windows\avarum.iss
```

### Signing and Verifying Release Manifests

Release builds publish `latest.json` and `latest.json.sig` using
`avarum-release-tool`:

```sh
# Generate an Ed25519 keypair (store the private seed in the release secret
# AVARUM_UPDATE_SIGNING_KEY and embed the public key in avarum-core)
cargo run -p avarum-release-tool -- keygen

# Sign a built installer manifest using AVARUM_UPDATE_SIGNING_KEY from the environment
cargo run -p avarum-release-tool -- sign-manifest \
  --version 0.3.0 \
  --installer dist/avarum-v0.3.0-windows-x64-setup.exe \
  --out-manifest dist/latest.json \
  --out-sig dist/latest.json.sig

# Verify the signed manifest and installer against embedded public keys
cargo run -p avarum-release-tool -- verify-manifest \
  --version 0.3.0 \
  --installer dist/avarum-v0.3.0-windows-x64-setup.exe \
  --manifest dist/latest.json \
  --sig dist/latest.json.sig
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

- Marcellus SC (`crates/avarum-desktop/assets/fonts/MarcellusSC-Regular.ttf`)
  is bundled unmodified under [SIL OFL 1.1](../crates/avarum-desktop/assets/fonts/Marcellus-LICENSE.txt)
  with Reserved Font Name `"Marcellus"`. Do not subset, convert, or modify
  `MarcellusSC-Regular.ttf` without renaming.
- Instrument Sans (`crates/avarum-desktop/assets/fonts/instrument-sans-*.woff2`)
  is bundled under [SIL OFL 1.1](../crates/avarum-desktop/assets/fonts/InstrumentSans-LICENSE.txt).
- IBM Plex Mono (`crates/avarum-desktop/assets/fonts/IBMPlexMono-Regular.woff2`)
  is bundled unmodified under [SIL OFL 1.1](../crates/avarum-desktop/assets/fonts/IBMPlex-LICENSE.txt)
  with Reserved Font Name `"Plex"`. Do not subset or modify `IBMPlex*.woff2`
  without renaming.
- Transitive MPL-2.0 crates (`option-ext`, `cssparser`, `cssparser-macros`,
  `dtoa-short`, `selectors`) are linked unmodified via `wry`/`tray-icon`. See
  [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) for source links and
  [deny.toml](../deny.toml) for license policy.

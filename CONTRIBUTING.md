# Contributing to Avarum

Thanks for your interest in contributing to Avarum.

## Prerequisites

- Rust stable toolchain (`rustfmt` and `clippy` components)
- Standalone Tailwind CSS v4.3.5 CLI binary (`tailwindcss`, no Node.js required)
- On Linux (for running workspace checks and tests): `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libxdo-dev`, `libayatana-appindicator3-dev`
- On Windows (for building the installer): Inno Setup 6 (`ISCC.exe`)

## Local checks

Before opening a pull request, run the same checks CI enforces:

```sh
tailwindcss -i crates/avarum-desktop/assets/css/input.css -o crates/avarum-desktop/assets/css/tailwind.css
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Tests must remain offline and deterministic using local fixtures under `fixtures/`. Keep `avarum-core` pure (no network or database I/O).

## Pull requests

- Open an issue first for larger changes so scope and direction are clear.
- Use Conventional Commit subjects (`feat(desktop): ...`, `fix(core): ...`, `refactor: ...`, `docs: ...`). Reserve `feat:` and `fix:` for user-visible changes since release notes are generated from commit history.
- Keep pull requests focused on a single concern and link the related issue with `Closes #N` in the PR description.
- Add or update unit tests covering any new or changed behavior.

## Licensing and fonts

- Avarum is licensed under GPL-3.0-only (see [LICENSE](LICENSE)).
- Do not add proprietary Path of Exile font files (such as Fontin); Avarum bundles SIL OFL 1.1 Marcellus SC, Instrument Sans, and IBM Plex Mono fonts (see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)).

## Security and conduct

- Report security vulnerabilities privately following [SECURITY.md](SECURITY.md).
- Participation in this repository is governed by [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

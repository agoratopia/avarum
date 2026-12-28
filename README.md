# Avarum

A native Windows desktop companion for Path of Exile 1 and 2 covering market
analytics, currency exchange flipping, crafting EV, live trade price checking,
and loot filter generation.

Not affiliated with or endorsed by Grinding Gear Games.

## Features

- Market and currency exchange boards with hourly history, maker spreads,
  arbitrage loops, seasonal swings, and market shock alerts backed by
  `https://api.avarum.io`.
- Crafting EV calculators for conversion chains, gem levelling and corruption,
  divination card sets, beasts, gambles, runeforging, and socket/link odds.
- Global-hotkey in-game price check overlay with live Path of Exile trade
  search, listing comparison, PoE 2 Remnant pricing, and a map/waystone
  regex builder.
- Standalone loot filter builder with strictness presets, economy-driven tiers,
  and custom colour themes exported directly as `avarum.filter`.
- Watchlist alerts, in-game HUD and audio notifications, client log alerts,
  and optional `ntfy` mobile push notifications.

## Getting Started

1. Download `avarum-v<version>-windows-x64-setup.exe` and `SHA256SUMS.txt`
   from [GitHub Releases](https://github.com/agoratopia/avarum/releases).
2. Verify the installer checksum before running it (see below).
3. Run the installer and launch Avarum. By default it installs for your user
   account without requiring administrator privileges; you can also select an
   all-users install during setup.
4. Choose which features to enable on the first-run setup screen (overlays,
   the client log watcher, notifications, and loot filter auto-sync;
   re-openable anytime from **Settings** or `Ctrl+K`), then select your game
   and league. Avarum connects to `https://api.avarum.io` automatically and
   checks for signed updates in the background (configurable under
   **Settings -> Connection -> Application**).

### Verifying the Download

Each release publishes a `SHA256SUMS.txt` file containing the expected SHA-256
digest for the Windows installer. From the folder containing both downloaded
files in PowerShell, compare the computed digest against `SHA256SUMS.txt`:

```powershell
(Get-FileHash .\avarum-v<version>-windows-x64-setup.exe -Algorithm SHA256).Hash.ToLowerInvariant()
Get-Content .\SHA256SUMS.txt
```

Both commands should print the same 64-character hex digest.

## Security & Privacy

Local credentials (`POESESSID` and `ntfy` settings) are encrypted on your PC
using Windows Data Protection. Your `POESESSID` is only sent directly to
`https://www.pathofexile.com` and is never forwarded to Avarum's servers.

See [SECURITY.md](SECURITY.md) for security notes and private vulnerability
reporting instructions.

## Third-Party Notices

Full third-party licenses and copyright notices are in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and in-app under
**Settings -> About & Licenses**.

Avarum uses unique base data derived from Path of Building Community (MIT),
market and game metadata from poe.ninja, RePoE, and `repoe-fork/dat-export`,
and bundled Marcellus SC, Instrument Sans, and IBM Plex Mono fonts (SIL OFL 1.1).

## License

Copyright (c) 2026 agoratopia.

Avarum is licensed under the [GNU General Public License v3.0](LICENSE).
Bundled fonts remain under their respective SIL Open Font License 1.1 terms.

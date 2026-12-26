# Security Policy

## Reporting a Vulnerability

Please do **not** report security vulnerabilities through public GitHub issues
or pull requests.

Use GitHub's **Private Vulnerability Reporting** on this repository:
<https://github.com/agoratopia/avarum/security/advisories/new>

Include:
- A clear description of the vulnerability and affected component/version,
- Step-by-step reproduction instructions or a minimal proof of concept,
- Any relevant impact notes (e.g. credential exposure, privilege escalation,
  code execution, or unauthorized network requests).

We aim to acknowledge reports within 72 hours and coordinate a fix before any
public disclosure.

## Security Surface Notes

`avarum-desktop` operates locally on Windows with elevated trust boundaries:
- **Credentials (`POESESSID`, `API_TOKEN`, `ntfy` topic & token):** Encrypted at
  rest via Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) and redacted
  from debug output. `POESESSID` is sent only directly to
  `https://www.pathofexile.com` and never forwarded to the Avarum API server.
- **Local paths & atomic writes:** Custom filter folder and client log path
  overrides reject UNC/network shares, mapped remote drives, device paths,
  parent traversal, and symlinks/junctions; config, filter, and cache writes use
  unique `create_new` temporary files before atomic rename.
- **Server & push connections:** Remote Avarum API URLs require `https://`
  (`http://` is restricted to loopback addresses for local development), and
  redirect handling refuses cross-origin credential leaks. Outbound `ntfy` push
  endpoints require public `https://` URLs (rejecting loopback, RFC 1918,
  CGNAT, and link-local/metadata IP literals) with redirects disabled.
- **Global hotkeys & clipboard / window hooks:** By default, low-level Windows
  input hooks only activate for verified Path of Exile foreground processes and
  Avarum's own overlay windows. The `/hideout` hotkey always requires a verified
  Path of Exile foreground window; Price Check and Remnant hotkeys also support
  an opt-in `allow_outside_poe` setting (**Allow Outside PoE**, off by default)
  that lets them trigger while another window has focus.
- **WebView2 hardening:** Runs with a strict Content Security Policy, disabled
  WebView2 browser accelerator keys (reinforced by a window-level shortcut
  guard), disabled DevTools and context menus in release builds, and a deny-all
  fallback navigation handler for unhandled schemes.

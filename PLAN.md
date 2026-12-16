# Plan — DeskNamer (a SpaceNamer clone for macOS + Ubuntu)

Source idea: https://spacenamer.app/ — "Name your desktops. Know where you are."
A menu-bar/tray utility that puts a **name + emoji for each virtual desktop** in the menu
bar, lets you **rename them**, and **switches to any of them in one click**, with
per-display grouping and launch-at-login. No special OS permissions.

## Scope (feature parity with SpaceNamer)

| # | Feature | SpaceNamer | DeskNamer |
|---|---------|-----------|-----------|
| 1 | Current desktop's name + emoji always visible in menu bar / tray | ✅ | ✅ |
| 2 | One-click switch to any desktop (native switcher, no faked keystrokes) | ✅ | ✅ |
| 3 | "Rename Spaces…" panel: name + emoji per desktop, menu bar follows as you type | ✅ | ✅ |
| 4 | Multi-display: desktops grouped per display, checkmark on the active one per display | ✅ | ✅ (macOS per-display Spaces; Linux workspaces are global — single grouped list, documented) |
| 5 | Menu-bar name truncated (≤20 chars, like the site) | ✅ | ✅ |
| 6 | Names persist across restarts | ✅ | ✅ (JSON store; macOS keys by stable Space id) |
| 7 | Launch at Login | ✅ | ✅ (XDG autostart / LaunchAgent) |
| 8 | No Accessibility / Screen-Recording permissions, nothing injected | ✅ | ✅ |
| 9 | macOS Ventura+ / Apple silicon & Intel | ✅ | ✅ (pyobjc, no arch-specific code) |
| 10 | Ubuntu 22.04+ (X11 + GNOME Wayland) | — (Mac only) | ✅ (the added platform) |

Out of scope: selling/licensing, Sparkle updates, Mission Control label rewriting
(SpaceNamer doesn't do it either — the OS forbids it without SIP changes).

## Stack decision (rev 2 — Rust)

Single compiled binary, **pure-Rust crates only** (this dev box has no sudo, so no
system dev libs — GTK/WebKit headers are absent):

| Concern | Crate | Why |
|---------|-------|-----|
| Config/JSON | `serde` + `serde_json` | schema contracts from DESIGN.md |
| Panel server | `tiny_http` | pure Rust, thread-per-req, trivial |
| Linux tray | hand-rolled **StatusNotifierItem + `com.canonical.dbusmenu`** on `zbus` | builds without libappindicator; testable against a real bus via `dbus-run-session` |
| Linux D-Bus (GNOME + tray) | `zbus` 4 | pure Rust |
| X11 backend | `x11rb` | pure Rust EWMH |
| Tray icon PNGs | `image` (png only, no default features) | pure Rust encoder |
| macOS menu bar | `tray-icon` + `muda` (macOS-only target deps) | NSStatusItem/NSMenu without writing raw objc2 blind |
| macOS Spaces | `extern "C"` CoreGraphics (CGS) + `core-foundation` | no TCC permission, nothing injected |

The **Rename panel is one local web app** (tiny HTTP server on 127.0.0.1 + tiny JSON
API, HTML embedded via `include_str!`) shared by both platforms — one implementation,
testable headlessly; the tray/menu bar stays native on each OS.

## Platform matrix & mechanism

| Platform | Enumerate desktops | Current desktop | Switch | UI |
|----------|--------------------|-----------------|--------|----|
| macOS 13+ | CGS `_CGSManagedDisplaySpaces` (pure parser, fixture-tested) | CGS `CurrentSpace` | `_CGSManagedDisplaySetCurrentSpace` (no TCC permission, no injection) | `NSStatusItem` via tray-icon/muda |
| Ubuntu X11 | EWMH `_NET_NUMBER_OF_DESKTOPS`, `_NET_DESKTOP_NAMES`, `_NET_CURRENT_DESKTOP` (x11rb) | `_NET_CURRENT_DESKTOP` | set `_NET_CURRENT_DESKTOP` (EWMH, what every pager does) | SNI tray (zbus) |
| Ubuntu GNOME Wayland | D-Bus `org.gnome.Shell` (`Eval` for count/index) | same | `org.gnome.Shell.ActivateDesktop(i)` | SNI tray (zbus) |
| Any (demo/tests) | `SimulatedBackend` | — | — | web panel |

## Milestones

1. **Plan** (this file) — done.
2. **Design** — architecture, data model, config schema, API, QC strategy → `DESIGN.md`.
3. **Implement**
   - M1 core: model, naming rules, JSON store, backend trait, simulated backend
   - M2 orchestrator (`DeskNamerApp`): polling, diffing, menu model, switch/rename ops
   - M3 rename panel: HTTP API + HTML UI (live emoji picker, type-ahead menu-bar preview)
   - M4 Ubuntu: SNI/dbusmenu tray (zbus), icon PNG renderer, X11 backend, GNOME backend
   - M5 macOS: CGS backend (extern "C" + pure parser), tray-icon/muda menu bar, LaunchAgent
   - M6 CLI, packaging (autostart files, setup script), README, CI workflow (mac+ubuntu)
4. **QC**
   - `cargo test`: naming, store, menu model, panel API (real sockets), app E2E
     (simulated backend), CGS parser fixtures, EWMH byte parsing, dbusmenu layout building
   - Live D-Bus tests on `dbus-run-session`: SNI service exports + `GetLayout` from a
     client; GNOME backend against a fake `org.gnome.Shell` service
   - Live headless demo on this Ubuntu box: `desknamer simulate` + curl panel API
     (snapshot → rename → switch) + `desknamer doctor` — captured output
   - `cargo clippy` clean-ish; CI workflow compiles the macOS target on macos-latest

## Risks & mitigations

- **macOS private CGS API can change** → all CGS calls isolated in `mac/cgs.py`,
  defensive parsers + fixture tests; public `NSWorkspace.activeSpace` as cross-check.
- **Can't compile/test macOS here (Linux box)** → pure logic tested on fixtures;
  platform calls thin, import-guarded, documented; `desknamer doctor` self-diagnostic
  runs on the Mac to verify the backend live.
- **GNOME `Eval` D-Bus could be locked down by a distro** → feature-detected; clear
  error message + fallback instructions; X11 sessions unaffected.
- **Tray icons on GNOME Wayland** need the AppIndicator extension (GNOME limitation,
  not ours) — documented in README.

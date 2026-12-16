# DeskNamer

**Name your desktops. Know where you are.**

A cross-platform (macOS + Ubuntu) clone of the [SpaceNamer](https://spacenamer.app/) idea:
one tray/menu-bar utility that puts a **name + emoji for every virtual desktop** in your
menu bar, lets you **rename them from a panel**, and **switches to any of them in one
click** — with per-display grouping, launch-at-login, and no special OS permissions.

```
📬 Email  Sat 9:41 AM          ← the menu bar always shows where you are
─────────────────────
🗂️ Client work        ✓        ← click any name; the OS animates the switch
💻 shop-api
🏠 Personal
─────────────────────
Rename Spaces…
Launch at Login
Quit DeskNamer
```

Built in Rust as a **single codebase** with platform backends behind one trait; the
rename panel is one local web app shared by both OSes while the tray/menu bar stays
native on each.

## Features (parity checklist vs SpaceNamer)

| SpaceNamer feature | DeskNamer |
|---|---|
| Current desktop name + emoji in the menu bar | ✅ `NSStatusItem` title (macOS) / SNI `Title` + icon (Ubuntu) |
| One-click switching, native animation | ✅ CGS space switch (macOS) / EWMH `_NET_CURRENT_DESKTOP` (X11) / `ActivateDesktop` (GNOME) |
| "Rename Spaces…" panel, menu bar follows as you type | ✅ local web panel (127.0.0.1), debounced live updates |
| Per-display grouping + checkmark on the active desktop | ✅ (macOS Spaces are per-display; Linux workspaces are global — one grouped list, documented) |
| Names > 20 chars shortened in the menu bar | ✅ same rule, ellipsis |
| Names persist across restarts | ✅ atomic JSON store; macOS keys by stable Space id |
| Launch at Login | ✅ XDG autostart (Ubuntu) / LaunchAgent (macOS) |
| No Accessibility / Screen-Recording permission, nothing injected | ✅ |
| — (new) Ubuntu support | ✅ X11 + GNOME Wayland |

## Quick start

### Ubuntu (22.04+)

```bash
# build (Rust 1.80+; no system packages needed — all deps are pure Rust)
cargo build --release
sudo cp target/release/desknamer /usr/local/bin/   # or ~/.local/bin

desknamer run            # auto-detects X11 or GNOME Wayland
desknamer doctor         # self-diagnostic
desknamer autostart enable
```

On **GNOME Wayland**, the tray icon needs the *"AppIndicator and KStatusNotifierItem
Support"* extension (a GNOME limitation for all tray apps); DeskNamer detects the
missing watcher and keeps retrying, and the web panel works regardless.

### macOS (Ventura+, Apple silicon or Intel)

```bash
# build (Xcode command line tools; Rust 1.80+)
cargo build --release
cp target/release/desknamer /usr/local/bin/

desknamer run            # CGS Spaces backend + NSStatusItem menu bar
desknamer autostart enable
```

### Try it anywhere (no desktop session needed)

```bash
desknamer simulate       # simulated 2-display workspace + panel + tray
desknamer panel          # panel only
```

## CLI

```
desknamer run                     run with the detected backend (default)
desknamer simulate                simulated backend (demo/tests, any machine)
desknamer panel                   only serve the rename panel
desknamer status                  print current desktop + backend, exit
desknamer doctor                  backend/panel/tray/autostart self-diagnostic
desknamer autostart <enable|disable|status>
desknamer version | help

  --backend <auto|x11|gnome|macos|simulate>   backend override
  --port <n>                                  panel port (default 8765, auto-increments)
  --no-panel                                 don't start the rename panel
  --config <path>                            config file location
```

## How it works

```
                    ┌────────────────────────────────────────────┐
                    │              DeskNamerApp                  │
                    │  (orchestrator: poll → diff → notify)      │
                    └──┬──────────┬──────────┬──────────┬────────┘
              ┌────────▼──┐ ┌─────▼────┐ ┌───▼─────┐ ┌──▼───────────┐
              │ Workspace │ │ Config   │ │ Rename  │ │ Tray / Menu  │
              │ Backend   │ │ Store    │ │ Panel   │ │ Bar UI       │
              │ (trait)   │ │ (JSON)   │ │ (HTTP)  │ │ (platform)   │
              └───────────┘ └──────────┘ └─────────┘ └──────────────┘
```

| Platform | Enumerate | Switch | UI |
|---|---|---|---|
| macOS | CGS `_CGSManagedDisplaySpaces` (pure, fixture-tested parser) | `_CGSManagedDisplaySetCurrentSpace` — no TCC permission, nothing injected, SIP untouched | `NSStatusItem` (tray-icon), title = `emoji name` |
| Ubuntu X11 | EWMH `_NET_NUMBER_OF_DESKTOPS/_CURRENT_DESKTOP/_NET_CLIENT_LIST` (x11rb) | set `_NET_CURRENT_DESKTOP` (what every pager does) | StatusNotifierItem + `com.canonical.dbusmenu` (hand-rolled on zbus) |
| Ubuntu GNOME (Wayland & X11) | D-Bus `org.gnome.Shell` `Eval` | `ActivateDesktop(i)` (Eval fallback) | same SNI tray |
| Any | `SimulatedBackend` | — | everything |

- **Config**: `~/.config/desknamer/config.json` (atomic writes; corrupt files are
  quarantined, not lost). Names are keyed by desktop id — macOS Space ids are stable
  across restarts/reordering; X11/GNOME have no stable ids, so they key by index.
- **Rename panel**: `http://127.0.0.1:<port>/` — `GET /api/snapshot`,
  `POST /api/rename`, `POST /api/switch`, `GET /api/presets`. Localhost-only.
- **Tray icon**: generated pixels (dark tile + 2×2 "desktops", accent hue derived from
  the current label); the *name* lives in the menu items + tooltip where emoji render natively.
- **Launch at login**: XDG autostart file (Ubuntu) / LaunchAgent plist (macOS), both
  permission-free and reversible; a systemd user service example lives in
  `packaging/desknamer.service`.

## Verified on this machine (Ubuntu 22.04)

```
$ cargo test
test result: ok. 35 passed; 0 failed          # unit: naming, store, menu model, CGS
                                              # parser fixtures, EWMH parsing, dbusmenu
test result: ok.  5 passed; 0 failed          # CLI smoke (real binary)
GNOME backend live test: all assertions passed # real D-Bus: fake org.gnome.Shell drives
test result: ok.  1 passed; 0 failed          # the real GNOME backend end-to-end
test result: ok.  2 passed; 0 failed          # panel HTTP API over real TCP sockets
SNI live test: all assertions passed          # real D-Bus: tray exports properties +
test result: ok.  1 passed; 0 failed          # dbusmenu; a click switches the desktop
```

Live demo (app under `dbus-run-session`, driven by curl + gdbus):

```
=== 3. rename via API (Client work 🗂️) ===
ok: True | new menu bar label: 🗂️ Client work
=== 4. switch via API (to Studio Display desktop 3) ===
ok: True | active display: disp-2 | menubar label: Desktop 3
=== 5. tray service on the session bus (gdbus) ===
SNI bus name: org.freedesktop.StatusNotifierItem-1129529-1
--- Title property:
(<'Desktop 3'>,)                     ← the tray title followed the switch, live
--- dbusmenu GetLayout (labels found):
'🗂️ Client work'
'Desktop 2'
'Launch at Login'
'Quit DeskNamer'
'Rename Spaces…'
```

```
$ desknamer doctor --backend simulate
DeskNamer 1.0.0 — doctor
backend:       simulated — 8 desktop(s) across 2 display(s); current: Desktop 1
config:        /tmp/dn-readme.json (will be created)
panel:         http://127.0.0.1:8765/ ✓
autostart:     disabled
session bus:   reachable — tray host (StatusNotifierWatcher): not present
```

## Development

```bash
make test        # cargo test (incl. live D-Bus tests — need dbus-run-session)
make demo        # full live demo under dbus-run-session
make run         # cargo run -- run
make install     # copy release binary to ~/.local/bin
```

CI (`.github/workflows/ci.yml`) builds and tests on both `ubuntu-latest` and
`macos-latest`.

### Known limitations (honest list)

- **macOS side is compile-verified by CI, not runtime-verified on this Linux dev box**
  (no Apple hardware here). The CGS response parser is pure and fixture-tested; the
  FFI layer is thin. Run `desknamer doctor` on a Mac to confirm live.
- **GNOME Wayland tray** requires the AppIndicator extension (GNOME limitation for all
  tray apps, not ours). The panel + backend work regardless.
- **X11/GNOME desktop names key by index** — those platforms have no stable workspace
  ids; renaming survives restarts but a *reorder* of desktops can shift names (macOS
  does not have this issue).
- The GNOME backend assumes `org.gnome.Shell` exposes `Eval` + `ActivateDesktop`
  (true on stock Ubuntu GNOME; some distros lock `Eval` down — the backend reports it
  clearly).
- SpaceNamer hides desktop labels inside Mission Control; nobody can (the OS forbids
  it without disabling system protections). Names live in the menu bar + our menu,
  which is where you look anyway.

## License

MIT

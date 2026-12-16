# Design — DeskNamer (Rust)

## 1. Architecture

```
                    ┌────────────────────────────────────────────┐
                    │              DeskNamerApp                  │
                    │  (orchestrator: poll → diff → notify)      │
                    └──┬──────────┬──────────┬──────────┬────────┘
                       │          │          │          │
              ┌────────▼──┐ ┌─────▼────┐ ┌───▼─────┐ ┌──▼───────────┐
              │ Workspace │ │ Config   │ │ Rename  │ │ Tray / Menu  │
              │ Backend   │ │ Store    │ │ Panel   │ │ Bar UI       │
              │ (trait)   │ │ (JSON)   │ │ (HTTP)  │ │ (platform)   │
              └───────────┘ └──────────┘ └─────────┘ └──────────────┘
   backends: x11rb │ gnome (zbus) │ macos CGS (extern "C") │ simulated
   trays:    linux: StatusNotifierItem + dbusmenu (zbus) │ macos: tray-icon/muda
   panel:    127.0.0.1 JSON API + embedded HTML (shared by both OSes)
```

Single Rust crate; platform code isolated behind the `WorkspaceBackend` trait and
`#[cfg(target_os)]` gates — Linux builds never compile CGS/ObjC code and vice versa.
Pure-Rust dependencies only (this dev box has no sudo, so no system dev libs).

### Module layout

```
src/
  main.rs                 # CLI entry: run|simulate|panel|status|doctor|autostart|version
  cli.rs                  # tiny hand-rolled arg parser (7 commands, no clap needed)
  lib.rs
  core/
    mod.rs
    model.rs              # DisplayInfo, DesktopInfo, WorkspaceSnapshot, MenuModel (serde)
    naming.rs             # truncate_for_menubar (20 chars), sanitize, emoji rules, defaults
    store.rs              # ConfigStore: atomic JSON persistence in ~/.config/desknamer
    backend.rs            # WorkspaceBackend trait + SimulatedBackend
    app.rs                # DeskNamerApp: polling, rename/switch ops, menu model, notifier
  backends/
    mod.rs                # detect() — pick backend for current OS/session
    x11.rs                # EWMH via x11rb (linux)
    gnome.rs              # D-Bus org.gnome.Shell (Eval + ActivateDesktop), own tokio runtime
    macos_cgs.rs          # backend logic + pure parser parse_managed_display_spaces
    mac_cgs_ffi.rs        # extern "C" CoreGraphics CGS bindings (macOS only)
  panel/
    mod.rs
    server.rs             # tiny_http: /api/snapshot|rename|switch + static UI
    static/index.html     # rename UI: table, emoji picker, live preview
  tray/
    mod.rs
    sni.rs                # StatusNotifierItem + com.canonical.dbusmenu (zbus, linux)
    icon.rs               # PNG tile icon generation (image crate)
  macui/
    mod.rs                # NSStatusItem via tray-icon + muda (macOS only)
  autostart.rs            # XDG autostart / macOS LaunchAgent enable|disable|status
tests/                    # integration tests (see §6)
packaging/                # desknamer.desktop, com.desknamer.agent.plist templates
```

## 2. Data model

```rust
DisplayInfo   { id, name, primary, x, y, width, height }
DesktopInfo   { id, index, display_id, window_titles: Vec<String> }
WorkspaceSnapshot { displays, desktops, current_by_display: HashMap, active_display_id, ts }
MenuModel     { sections: Vec<MenuSection>, menubar_label, active_desktop_id }
```

- **Desktop id stability**: macOS → CGS space id (survives restart & reorder).
  X11/GNOME → `"idx:<n>"` (no stable ids exist on these platforms; documented).
- **Store schema** (`~/.config/desknamer/config.json`, override `DESKNAMER_CONFIG`):

```json
{
  "version": 1,
  "desktops": { "<desktop_id>": {"name": "Client work", "emoji": "🗂️"} },
  "settings": {"poll_ms": 500, "menubar_max_len": 20, "panel_port": 8765,
               "launch_at_login": false}
}
```

Names are keyed by desktop id ⇒ they persist across restarts. Unknown desktops get
the default `Desktop <n+1>` until renamed. Writes are atomic (temp file + rename);
a corrupt config is quarantined as `.corrupt-<ts>` and a fresh one started.

## 3. Naming rules (from the SpaceNamer site)

- Menu-bar label = `emoji + " " + name`; names longer than **20 chars** are shortened
  with an ellipsis (the site: "Names longer than 20 characters are shortened").
- Name field: 1..60 chars, control chars stripped, whitespace collapsed.
- Emoji field: ≤ 8 chars (covers ZWJ sequences like 🧑‍💻); must contain a non-ASCII
  char; empty ⇒ no emoji shown.
- Preset palette (the site's vocabulary): 📬 💻 🗂️ 🏠 🧾 🔬 🎧 📚 🧬 📝 🎓 💼 💬 🌐 🐛 📟 🎨 🏢 🌲 🧪 …

## 4. Rename panel (shared web UI)

- `GET  /`             → embedded HTML UI
- `GET  /api/snapshot` → `{displays, desktops:[{id,index,display_id,name,emoji,active}], current_by_display, active_display_id}`
- `POST /api/rename`   → `{desktop_id, name?, emoji?}` → validates, persists, returns new snapshot
- `POST /api/switch`   → `{desktop_id}` → backend switch, returns new snapshot
- Bound to **127.0.0.1 only**; port auto-increments if busy.
- UI mirrors SpaceNamer's window: rows `# | Display | Name | Emoji`, emoji popover,
  "N spaces — Done"; every keystroke POSTs (debounced 150 ms) so the native menu-bar
  label follows as you type; JS polls snapshot (800 ms) to reflect real switches.

## 5. Platform backends

### Ubuntu X11 (`backends/x11.rs`, x11rb)
- Root-window properties: `_NET_NUMBER_OF_DESKTOPS` (CARDINAL), `_NET_DESKTOP_NAMES`
  (STRING/UTF-8 list), `_NET_CURRENT_DESKTOP` (CARDINAL), `_NET_CLIENT_LIST` +
  `_NET_WM_DESKTOP` (window titles per desktop).
- Workspaces on X11 are global across monitors ⇒ one section "Desktops" (per-display
  grouping is a macOS Space feature; documented).
- Switch = set root `_NET_CURRENT_DESKTOP` (standard EWMH; the WM animates it).
- Change detection: 500 ms property poll (simple, robust; events optional later).

### Ubuntu GNOME Wayland (`backends/gnome.rs`, zbus)
- `org.gnome.Shell`: count via `Eval("global.workspace_manager.get_n_workspaces()")`,
  current via `…get_active_workspace_index()`, switch via `ActivateDesktop(i)`
  (falls back to `Eval` + `workspace.activate(...)` when that method is missing).
- Own current-thread tokio runtime inside the backend ⇒ sync trait, no app changes.
- Eval replies are stringified JS values ("(int32) 2") ⇒ tolerant parser, unit-tested.

### macOS (`backends/macos_cgs.rs` + `mac_cgs_ffi.rs` + `macui/`)
- Enumerate: `_CGSManagedDisplaySpaces(conn)` → per-display
  `{Display: uuid, CurrentSpace, Spaces:[{id,…}]}`; the parser is **pure** and
  fixture-tested (tolerates key variants).
- Switch: `_CGSManagedDisplaySetCurrentSpace(conn, display, space)` — no TCC
  permission, nothing injected, SIP untouched (same trust story as SpaceNamer's).
- UI: `NSStatusItem` (tray-icon) titled `emoji name`, menu (muda) grouped per display
  with the active one checked, "Rename Spaces…" (opens panel), "Launch at Login", "Quit".
- `desknamer doctor` prints backend health (spaces seen, switch result, panel reachable).

### Simulated (`core/backend.rs`)
- 2 displays × 4 desktops, fake switch, change callback — powers `desknamer simulate`,
  the demo, and most tests.

## 6. QC strategy (evidence we will produce)

1. `cargo test` — unit tests: naming, store roundtrip/corruption, menu model, panel
   HTTP API (real sockets on 127.0.0.1), app E2E on simulated backend, CGS parser
   fixtures, EWMH property-byte parsing, dbusmenu layout building.
2. Live D-Bus tests under `dbus-run-session`: the SNI service registers, exports
   properties and answers `GetLayout` from a real client; the GNOME backend is driven
   against a fake `org.gnome.Shell` service implementing `Eval`/`ActivateDesktop`.
3. Live headless demo on this Ubuntu box: `desknamer simulate` + `curl` panel API
   (snapshot → rename → switch) + `desknamer doctor` — captured output in README.
4. `cargo build`/`cargo test` clean on Linux; macOS target compiled by
   `.github/workflows/ci.yml` on `macos-latest` (can't run here — no Apple hardware).
5. README with Mac build/run instructions + clean `git` history.

## 7. Dependencies (all pure Rust, no system packages)

- `serde`, `serde_json` — config + API schemas
- `tiny_http` — panel server
- `image` (png feature only) — tray icon PNGs
- `zbus` 4 (tokio) — Linux tray (SNI/dbusmenu) + GNOME backend
- `x11rb` — X11/EWMH backend (Linux)
- macOS-only: `tray-icon` + `muda` (NSStatusItem/menu), `core-foundation` (CF parsing)
- dev: nothing beyond cargo's built-in test harness

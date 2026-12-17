//! macOS menu bar — NSStatusItem via `tray-icon` (which re-exports `muda`
//! for the menu).
//!
//! Compiled only on macOS (`cfg(target_os = "macos")` in lib.rs); the macOS
//! target is built by `.github/workflows/ci.yml` and `release.yml` on
//! `macos-latest` (Apple silicon).
//!
//! Behaviour mirrors the SpaceNamer menu:
//! * the status item shows the current desktop's `emoji name` as its title
//!   (plus a tile icon and tooltip),
//! * the menu lists every desktop grouped per display, ✓ on the active one,
//! * clicking a desktop switches to it via the CGS backend — no Accessibility
//!   permission, nothing injected,
//! * "Rename Spaces…" opens the shared web panel, "Launch at Login" toggles
//!   the LaunchAgent, "Quit" exits.
//!
//! tray-icon requires an event loop on the main thread (AppKit), so this
//! module runs `CFRunLoopRun()` on the main thread after building the item.
//! Menu clicks arrive on muda's channel and are handled on a worker thread.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;

use crate::autostart;
use crate::core::app::DeskNamerApp;
use crate::tray::icon::render_tile_icon;

const ICON_SIZE: u32 = 44; // 22pt @2x

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    /// Runs the main thread's run loop for up to `seconds`, delivering AppKit
    /// events (status-item clicks, menu tracking). Returns a run-result code.
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: bool) -> i32;
    /// `CF_EXPORT const CFStringRef kCFRunLoopDefaultMode` (CFRunLoop.h).
    static kCFRunLoopDefaultMode: *const c_void;
}

#[derive(Clone)]
enum MenuAction {
    Switch(String),
    OpenPanel,
    ToggleAutostart,
    Quit,
}

pub fn run(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> anyhow::Result<()> {
    use tray_icon::menu::MenuEvent;
    use tray_icon::TrayIconBuilder;

    let model = app.menu_model();
    let icon = build_icon(&model.menubar_label)?;
    let (menu, actions) = build_menu_with_actions(&app);

    // TrayIcon is !Send/!Sync (Rc<RefCell> inside) — it must stay on the main
    // thread. Changes signalled from the poll thread only set a dirty flag;
    // the main loop below does the actual refresh.
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_title(model.menubar_label.as_str())
        .with_tooltip(model.menubar_label.as_str())
        .build()
        .context("build NSStatusItem (must run on the main thread)")?;

    let dirty = Arc::new(AtomicBool::new(false));
    {
        let d = dirty.clone();
        app.on_change(Arc::new(move || {
            d.store(true, Ordering::SeqCst);
        }));
    }

    // Menu clicks arrive on muda's event channel (worker thread; it never
    // touches the TrayIcon, only the app).
    {
        let app2 = app.clone();
        let panel_url = panel_url.clone();
        let actions = Arc::new(actions);
        std::thread::spawn(move || {
            loop {
                let event = match MenuEvent::receiver().recv_timeout(Duration::from_millis(200)) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                // MenuEvent.id is a MenuId(String); we key actions by its text.
                let action = match actions.get(event.id.as_ref()) {
                    Some(a) => a.clone(),
                    None => continue,
                };
                match action {
                    MenuAction::Switch(id) => {
                        let _ = app2.switch(&id);
                    }
                    MenuAction::OpenPanel => {
                        if let Some(url) = &panel_url {
                            let _ = std::process::Command::new("open").arg(url).spawn();
                        }
                    }
                    MenuAction::ToggleAutostart => {
                        let current = app2.store().settings().launch_at_login;
                        let _ = autostart::set_enabled(!current);
                        app2.store().set_launch_at_login(!current);
                    }
                    MenuAction::Quit => {
                        app2.stop();
                        std::process::exit(0);
                    }
                }
            }
        });
    }

    // Main loop: drive AppKit's run loop in 50 ms slices and refresh the
    // status item whenever the workspace changed. Exits only via the process
    // (the Quit menu action ends it).
    loop {
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, false);
        }
        if dirty.swap(false, Ordering::SeqCst) {
            let model = app.menu_model();
            tray.set_title(Some(model.menubar_label.as_str()));
            let _ = tray.set_tooltip(Some(model.menubar_label.as_str()));
            let (new_menu, _actions) = build_menu_with_actions(&app);
            let _ = tray.set_menu(Some(Box::new(new_menu)));
        }
    }
}

fn build_icon(label: &str) -> anyhow::Result<tray_icon::Icon> {
    let icon = render_tile_icon(label, ICON_SIZE);
    let (w, h, argb_be) = icon.dbus_pixmap();
    // tray-icon wants RGBA bytes; convert from network-order ARGB.
    let mut rgba = Vec::with_capacity(argb_be.len());
    for px in argb_be.chunks_exact(4) {
        rgba.extend_from_slice(&[px[1], px[2], px[3], px[0]]); // R,G,B,A
    }
    Ok(tray_icon::Icon::from_rgba(rgba, w as u32, h as u32)?)
}

/// Build the menu + the id→action map. Ids are small integers rendered as
/// strings (muda's MenuId is a String newtype); the worker thread matches
/// `MenuEvent.id.as_ref()` against them.
fn build_menu_with_actions(
    app: &DeskNamerApp,
) -> (tray_icon::menu::Menu, HashMap<String, MenuAction>) {
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};

    let menu = Menu::new();
    let mut actions: HashMap<String, MenuAction> = HashMap::new();
    let mut next_id: u64 = 1;

    let model = app.menu_model();
    for section in &model.sections {
        if let Some(disp) = &section.display {
            // Disabled row acts as a section header.
            let header = MenuItem::new(format!("— {} —", disp.name), false, None);
            let _ = menu.append(&header);
        }
        for item in &section.items {
            let label = if item.active {
                format!("✓ {}", item.label)
            } else {
                item.label.clone()
            };
            let mi = MenuItem::with_id(next_id, label, true, None);
            actions.insert(next_id.to_string(), MenuAction::Switch(item.desktop_id.clone()));
            next_id += 1;
            let _ = menu.append(&mi);
        }
    }
    let _ = menu.append(&PredefinedMenuItem::separator());

    let rename = MenuItem::with_id(next_id, model.rename_caption.clone(), true, None);
    actions.insert(next_id.to_string(), MenuAction::OpenPanel);
    next_id += 1;
    let _ = menu.append(&rename);

    let launch = app.store().settings().launch_at_login;
    let auto_label = if launch { "✓ Launch at Login" } else { "Launch at Login" };
    let auto = MenuItem::with_id(next_id, auto_label, true, None);
    actions.insert(next_id.to_string(), MenuAction::ToggleAutostart);
    next_id += 1;
    let _ = menu.append(&auto);

    let _ = menu.append(&PredefinedMenuItem::separator());
    let quit = MenuItem::with_id(next_id, "Quit DeskNamer", true, None);
    actions.insert(next_id.to_string(), MenuAction::Quit);
    let _ = menu.append(&quit);

    (menu, actions)
}

//! macOS menu bar — NSStatusItem via `tray-icon` (which re-exports `muda`
//! for the menu).
//!
//! Compiled only on macOS (`cfg(target_os = "macos")` in lib.rs); the macOS
//! target is built by `.github/workflows/ci.yml` on `macos-latest`.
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
//! tray-icon requires the tray to be created on the main thread (AppKit run
//! loop) — `run()` is called from `main`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;

use crate::autostart;
use crate::core::app::DeskNamerApp;
use crate::tray::icon::render_tile_icon;

const ICON_SIZE: u32 = 44; // 22pt @2x

#[derive(Clone)]
enum MenuAction {
    Switch(String),
    OpenPanel,
    ToggleAutostart,
}

pub fn run(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> anyhow::Result<()> {
    use tray_icon::menu::MenuEvent;
    use tray_icon::TrayIconBuilder;

    let model = app.menu_model();
    let icon = build_icon(&model.menubar_label)?;
    let (menu, actions) = build_menu_with_actions(&app);

    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_title(model.menubar_label.as_str())
        .with_tooltip(model.menubar_label.as_str())
        .build()
        .context("build NSStatusItem (main thread required)")?;

    // Workspace changed → refresh title, tooltip and menu.
    {
        let app2 = app.clone();
        let tray2 = tray.clone();
        app.on_change(Arc::new(move || {
            let model = app2.menu_model();
            tray2.set_title(Some(model.menubar_label.as_str()));
            let _ = tray2.set_tooltip(Some(model.menubar_label.as_str()));
            let (new_menu, _actions) = build_menu_with_actions(&app2);
            let _ = tray2.set_menu(Some(Box::new(new_menu)));
        }));
    }

    // Menu clicks arrive on muda's event channel.
    let quit_flag = Arc::new(AtomicBool::new(false));
    {
        let quit_flag = quit_flag.clone();
        let app2 = app.clone();
        let panel_url = panel_url.clone();
        let actions = Arc::new(actions);
        std::thread::spawn(move || {
            while !quit_flag.load(Ordering::SeqCst) {
                let event = match MenuEvent::receiver().recv_timeout(Duration::from_millis(200)) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                let n = match event.id {
                    tray_icon::menu::MenuId::Custom(tray_icon::menu::NumericMenuId(n)) => n,
                    _ => continue,
                };
                let action = match actions.get(&n) {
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
                }
            }
            app2.stop();
        });
    }

    // Keep the main thread (and the AppKit run loop) alive.
    while !quit_flag.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(250));
    }
    app.stop();
    Ok(())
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

fn build_menu_with_actions(
    app: &DeskNamerApp,
) -> (tray_icon::menu::Menu, HashMap<u64, MenuAction>) {
    use tray_icon::menu::{Menu, MenuId, MenuItem, NumericMenuId, PredefinedMenuItem};

    let menu = Menu::new();
    let mut actions: HashMap<u64, MenuAction> = HashMap::new();
    let mut next_id: u64 = 1;

    let model = app.menu_model();
    for section in &model.sections {
        if let Some(disp) = &section.display {
            // Disabled row acts as a section header.
            let header = MenuItem::new(format!("— {} —", disp.name), false);
            let _ = menu.append(&header);
        }
        for item in &section.items {
            let label = if item.active {
                format!("✓ {}", item.label)
            } else {
                item.label.clone()
            };
            let id = NumericMenuId(next_id);
            next_id += 1;
            let mi = MenuItem::with_id(MenuId::Custom(id), label, true, None::<&str>);
            actions.insert(id.0, MenuAction::Switch(item.desktop_id.clone()));
            let _ = menu.append(&mi);
        }
    }
    let _ = menu.append(&PredefinedMenuItem::separator());

    let rename_id = NumericMenuId(next_id);
    next_id += 1;
    let rename = MenuItem::with_id(MenuId::Custom(rename_id), model.rename_caption.clone(), true, None::<&str>);
    actions.insert(rename_id.0, MenuAction::OpenPanel);
    let _ = menu.append(&rename);

    let auto_id = NumericMenuId(next_id);
    next_id += 1;
    let launch = app.store().settings().launch_at_login;
    let auto_label = if launch { "✓ Launch at Login" } else { "Launch at Login" };
    let auto = MenuItem::with_id(MenuId::Custom(auto_id), auto_label, true, None::<&str>);
    actions.insert(auto_id.0, MenuAction::ToggleAutostart);
    let _ = menu.append(&auto);

    let _ = menu.append(&PredefinedMenuItem::separator());
    let quit = MenuItem::new("Quit DeskNamer", true);
    let _ = menu.append(&quit);

    (menu, actions)
}

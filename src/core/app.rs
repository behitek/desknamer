//! DeskNamerApp — the orchestrator.
//!
//! Owns the backend + config store, polls for workspace changes, builds the
//! menu model, and fans out change notifications to the tray and panel.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::backend::{OnChange, WorkspaceBackend};
use super::model::{DesktopInfo, MenuModel, MenuSection, MenuItemModel, WorkspaceSnapshot};
use super::naming;
use super::store::ConfigStore;

pub type Notifier = Arc<dyn Fn() + Send + Sync>;

pub struct DeskNamerApp {
    backend: Arc<dyn WorkspaceBackend>,
    store: Arc<ConfigStore>,
    state: Arc<Mutex<Option<WorkspaceSnapshot>>>,
    notifiers: Arc<Mutex<Vec<Notifier>>>,
    running: Arc<AtomicBool>,
    poll_thread: Mutex<Option<JoinHandle<()>>>,
}

impl DeskNamerApp {
    pub fn new(backend: Arc<dyn WorkspaceBackend>, store: Arc<ConfigStore>) -> Self {
        Self {
            backend,
            store,
            state: Arc::new(Mutex::new(None)),
            notifiers: Arc::new(Mutex::new(Vec::new())),
            running: Arc::new(AtomicBool::new(false)),
            poll_thread: Mutex::new(None),
        }
    }

    /// Convenience: simulated backend + default config location.
    pub fn simulated() -> Self {
        Self::new(
            Arc::new(super::backend::SimulatedBackend::new()),
            Arc::new(ConfigStore::default_location()),
        )
    }

    pub fn backend(&self) -> &Arc<dyn WorkspaceBackend> {
        &self.backend
    }

    pub fn store(&self) -> &Arc<ConfigStore> {
        &self.store
    }

    // -- lifecycle ----------------------------------------------------------
    pub fn start(&self) {
        if self.running.swap(true, Ordering::SeqCst) {
            return; // already running
        }
        let initial = self.backend.snapshot();
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(initial);

        // Push-based backends call us on every change…
        let app_state = self.state.clone();
        let app_notifiers = self.notifiers.clone();
        let on_change: OnChange = Arc::new(move |snap: WorkspaceSnapshot| {
            *app_state.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap);
            Self::fan_out(&app_notifiers);
        });
        self.backend.start(on_change);

        // …plus a poll loop as the reliable baseline (cheap: property reads).
        let running = self.running.clone();
        let state = self.state.clone();
        let notifiers = self.notifiers.clone();
        let backend = self.backend.clone();
        let poll_ms = self.store.settings().poll_ms.max(100);
        let handle = thread::spawn(move || {
            while running.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(poll_ms));
                if !running.load(Ordering::SeqCst) {
                    break;
                }
                let snap = backend.snapshot();
                let changed = {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.as_ref() {
                        Some(prev) if prev.same_layout(&snap) => false,
                        _ => {
                            *guard = Some(snap);
                            true
                        }
                    }
                };
                if changed {
                    Self::fan_out(&notifiers);
                }
            }
        });
        *self.poll_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    pub fn stop(&self) {
        if !self.running.swap(false, Ordering::SeqCst) {
            return;
        }
        self.backend.stop();
        if let Ok(Some(h)) = self.poll_thread.lock().map(|mut g| g.take()) {
            let _ = h.join();
        }
    }

    fn fan_out(notifiers: &Mutex<Vec<Notifier>>) {
        let cbs: Vec<Notifier> = notifiers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for cb in cbs {
            cb();
        }
    }

    // -- state ---------------------------------------------------------------
    pub fn snapshot(&self) -> WorkspaceSnapshot {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| self.backend.snapshot())
    }

    /// Register a callback fired on every workspace change (tray/panel use it).
    pub fn on_change(&self, f: Notifier) {
        if let Ok(mut g) = self.notifiers.lock() {
            g.push(f);
        }
    }

    // -- operations ------------------------------------------------------------
    pub fn rename(&self, desktop_id: &str, name: Option<&str>, emoji: Option<&str>) -> Result<(), String> {
        let snap = self.snapshot();
        if snap.desktop_by_id(desktop_id).is_none() {
            return Err(format!("unknown desktop: {}", desktop_id));
        }
        if let Some(n) = name {
            self.store.set_name(desktop_id, n);
        }
        if let Some(e) = emoji {
            self.store.set_emoji(desktop_id, e);
        }
        Self::fan_out(&self.notifiers);
        Ok(())
    }

    pub fn switch(&self, desktop_id: &str) -> Result<(), String> {
        let ok = self.backend.switch_to(desktop_id);
        if !ok {
            return Err(format!("cannot switch to unknown desktop: {}", desktop_id));
        }
        // Give the WM/Space manager a beat, then refresh our view so the
        // menu bar follows even on backends that don't emit changes.
        thread::sleep(Duration::from_millis(120));
        let snap = self.backend.snapshot();
        let changed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let changed = !guard.as_ref().map(|p| p.same_layout(&snap)).unwrap_or(true);
            *guard = Some(snap);
            changed
        };
        if changed {
            Self::fan_out(&self.notifiers);
        }
        Ok(())
    }

    // -- views -----------------------------------------------------------------
    pub fn menu_model(&self) -> MenuModel {
        let snap = self.snapshot();
        let settings = self.store.settings();
        let max_len = settings.menubar_max_len;

        let mut sections = Vec::new();
        let single_display = snap.displays.len() <= 1;
        for disp in &snap.displays {
            let mut items: Vec<&DesktopInfo> =
                snap.desktops.iter().filter(|d| d.display_id == disp.id).collect();
            items.sort_by_key(|d| d.index);
            let current_id = snap.current_by_display.get(&disp.id);
            let menu_items: Vec<MenuItemModel> = items
                .into_iter()
                .map(|d| {
                    let name = self.store.name_for(&d.id, d.index);
                    let emoji = self.store.emoji_for(&d.id);
                    MenuItemModel {
                        desktop_id: d.id.clone(),
                        label: naming::menubar_label(&name, &emoji, max_len),
                        name,
                        emoji,
                        active: current_id == Some(&d.id),
                        window_titles: d.window_titles.clone(),
                    }
                })
                .collect();
            sections.push(MenuSection {
                display: if single_display { None } else { Some(disp.clone()) },
                items: menu_items,
            });
        }

        let menubar_label = snap
            .current_desktop(None)
            .map(|d| {
                let name = self.store.name_for(&d.id, d.index);
                let emoji = self.store.emoji_for(&d.id);
                naming::menubar_label(&name, &emoji, max_len)
            })
            .unwrap_or_else(|| "DeskNamer".to_string());

        MenuModel {
            sections,
            menubar_label,
            active_desktop_id: snap
                .current_desktop(None)
                .map(|d| d.id.clone()),
            rename_caption: "Rename Spaces…".to_string(),
        }
    }

    /// One-line human status (used by `desknamer status` and `doctor`).
    pub fn status_line(&self) -> String {
        let m = self.menu_model();
        let snap = self.snapshot();
        let active = snap
            .current_desktop(None)
            .map(|d| {
                let disp = snap.display_by_id(Some(&d.display_id)).map(|x| x.name.as_str()).unwrap_or("?");
                format!("{}  [{}]", m.menubar_label, disp)
            })
            .unwrap_or_else(|| "no desktops seen yet".to_string());
        format!("backend={} — {}", self.backend.name(), active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::backend::SimulatedBackend;

    fn app_with_store(name: &str) -> (DeskNamerApp, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("desknamer-app-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let app = DeskNamerApp::new(
            Arc::new(SimulatedBackend::new()),
            Arc::new(ConfigStore::new(&path)),
        );
        (app, path)
    }

    #[test]
    fn menu_model_groups_by_display_and_tracks_active() {
        let (app, path) = app_with_store("menu");
        app.start();
        let m = app.menu_model();
        assert_eq!(m.sections.len(), 2);
        assert_eq!(m.sections[0].display.as_ref().unwrap().name, "Built-in Retina Display");
        assert_eq!(m.sections[0].items.len(), 4);
        assert_eq!(m.sections[0].items[0].label, "Desktop 1");
        assert!(m.sections[0].items[0].active);
        assert!(!m.sections[0].items[1].active);
        assert_eq!(m.menubar_label, "Desktop 1");
        assert_eq!(m.active_desktop_id.as_deref(), Some("sim-disp-1-0"));

        // rename → label follows
        app.rename("sim-disp-1-0", Some("Client work"), Some("🗂️")).unwrap();
        let m = app.menu_model();
        assert_eq!(m.sections[0].items[0].label, "🗂️ Client work");
        assert_eq!(m.menubar_label, "🗂️ Client work");

        // switch → active moves
        app.switch("sim-disp-2-2").unwrap();
        let m = app.menu_model();
        assert_eq!(m.active_desktop_id.as_deref(), Some("sim-disp-2-2"));
        assert!(m.sections[1].items[2].active);
        assert_eq!(m.menubar_label, "Desktop 3"); // focused display is disp-2 now
        app.stop();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn rename_rejects_unknown_desktop() {
        let (app, path) = app_with_store("bad-rename");
        app.start();
        let err = app.rename("does-not-exist", Some("x"), None).unwrap_err();
        assert!(err.contains("unknown desktop"));
        app.stop();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn single_display_merges_sections() {
        let dir = std::env::temp_dir().join(format!("desknamer-app-single-{}", std::process::id()));
        let path = dir.join("config.json");
        let be = Arc::new(SimulatedBackend::with_displays(
            Some(vec![("only".into(), "Laptop".into(), true)]),
            3,
        ));
        let app = DeskNamerApp::new(be, Arc::new(ConfigStore::new(&path)));
        app.start();
        let m = app.menu_model();
        assert_eq!(m.sections.len(), 1);
        assert!(m.sections[0].display.is_none()); // no header for a single display
        assert_eq!(m.sections[0].items.len(), 3);
        app.stop();
        let _ = std::fs::remove_dir_all(dir);
    }
}

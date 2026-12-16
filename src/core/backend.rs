//! Backend contract + the simulated backend used by demo mode and tests.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use super::model::{DesktopInfo, DisplayInfo, WorkspaceSnapshot};

pub type OnChange = Arc<dyn Fn(WorkspaceSnapshot) + Send + Sync>;

/// Everything DeskNamer needs to know about virtual desktops.
pub trait WorkspaceBackend: Send + Sync {
    fn name(&self) -> &'static str;

    /// Begin watching; call `on_change(snapshot)` whenever things move.
    fn start(&self, on_change: OnChange);

    fn stop(&self);

    fn snapshot(&self) -> WorkspaceSnapshot;

    /// Move the user to the desktop with this id. True on success.
    fn switch_to(&self, desktop_id: &str) -> bool;
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub const FAKE_WINDOW_TITLES: &[(&str, &str)] = &[
    ("Safari", "Notes"),
    ("Terminal", "vim — app.rs"),
    ("Firefox", "Calendar"),
    ("Xcode", "Slack"),
];

/// Two displays × N desktops with realistic switching semantics.
///
/// Powers `desknamer simulate` (demo on any machine) and most tests.
pub struct SimulatedBackend {
    displays: Vec<DisplayInfo>,
    per: usize,
    state: Mutex<SimState>,
    cv: Condvar,
    on_change: Mutex<Option<OnChange>>,
    running: Mutex<bool>,
}

struct SimState {
    current: Vec<usize>, // per display index
    active_display: usize,
}

impl SimulatedBackend {
    pub fn new() -> Self {
        Self::with_displays(None, 4)
    }

    pub fn with_displays(displays: Option<Vec<(String, String, bool)>>, per: usize) -> Self {
        let displays = displays.unwrap_or_else(|| {
            vec![
                ("disp-1".into(), "Built-in Retina Display".into(), true),
                ("disp-2".into(), "Studio Display".into(), false),
            ]
        });
        let displays: Vec<DisplayInfo> = displays
            .into_iter()
            .map(|(id, name, primary)| DisplayInfo { primary, ..DisplayInfo::new(id, name) })
            .collect();
        let n = displays.len();
        Self {
            displays,
            per: per.max(1),
            state: Mutex::new(SimState { current: vec![0; n], active_display: 0 }),
            cv: Condvar::new(),
            on_change: Mutex::new(None),
            running: Mutex::new(false),
        }
    }

    fn emit(&self, snapshot: WorkspaceSnapshot) {
        if let Ok(cb) = self.on_change.lock() {
            if let Some(cb) = cb.as_ref() {
                cb(snapshot);
            }
        }
    }

    fn build_snapshot(&self) -> WorkspaceSnapshot {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut desktops = Vec::new();
        let mut current = std::collections::HashMap::new();
        for (di, disp) in self.displays.iter().enumerate() {
            let titles = FAKE_WINDOW_TITLES[di % FAKE_WINDOW_TITLES.len()];
            for n in 0..self.per {
                let (a, b) = titles;
                desktops.push(DesktopInfo {
                    id: format!("sim-{}-{}", disp.id, n),
                    index: n as u32,
                    display_id: disp.id.clone(),
                    window_titles: vec![a.to_string(), b.to_string()],
                });
            }
            current.insert(disp.id.clone(), format!("sim-{}-{}", disp.id, st.current[di]));
        }
        WorkspaceSnapshot {
            displays: self.displays.clone(),
            desktops,
            current_by_display: current,
            active_display_id: self.displays.get(st.active_display).map(|d| d.id.clone()),
            ts: now(),
        }
    }

    fn set_current(&self, display_idx: usize, n: usize) -> bool {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if n >= self.per {
                return false;
            }
            st.current[display_idx] = n;
            st.active_display = display_idx;
        }
        self.cv.notify_all();
        let snap = self.build_snapshot();
        self.emit(snap.clone());
        true
    }

    // -- demo/test helpers ---------------------------------------------------
    pub fn focus_display(&self, display_id: &str) {
        if let Some(idx) = self.displays.iter().position(|d| d.id == display_id) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_display = idx;
            drop(st);
            let snap = self.build_snapshot();
            self.emit(snap);
        }
    }

    /// Simulate the user switching desktops outside our menu (e.g. gesture).
    pub fn move_current(&self, display_id: &str, delta: isize) -> bool {
        let idx = match self.displays.iter().position(|d| d.id == display_id) {
            Some(i) => i,
            None => return false,
        };
        let cur = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.current[idx] as isize
        };
        let next = (cur + delta).clamp(0, (self.per - 1) as isize) as usize;
        self.set_current(idx, next)
    }
}

impl Default for SimulatedBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceBackend for SimulatedBackend {
    fn name(&self) -> &'static str {
        "simulated"
    }

    fn start(&self, on_change: OnChange) {
        *self.on_change.lock().unwrap_or_else(|e| e.into_inner()) = Some(on_change);
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }

    fn stop(&self) {
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    fn snapshot(&self) -> WorkspaceSnapshot {
        self.build_snapshot()
    }

    fn switch_to(&self, desktop_id: &str) -> bool {
        for (idx, disp) in self.displays.iter().enumerate() {
            let prefix = format!("sim-{}-", disp.id);
            if let Some(suffix) = desktop_id.strip_prefix(&prefix) {
                if let Ok(n) = suffix.parse::<usize>() {
                    return self.set_current(idx, n);
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn simulated_backend_switches_and_emits() {
        let be = SimulatedBackend::new();
        let count = Arc::new(AtomicUsize::new(0));
        let c2 = count.clone();
        be.start(Arc::new(move |_s| {
            c2.fetch_add(1, Ordering::SeqCst);
        }));
        let snap = be.snapshot();
        assert_eq!(snap.displays.len(), 2);
        assert_eq!(snap.desktops.len(), 8);
        assert_eq!(snap.current_desktop(None).unwrap().id, "sim-disp-1-0");

        assert!(be.switch_to("sim-disp-2-2"));
        assert!(count.load(Ordering::SeqCst) >= 1);
        let snap = be.snapshot();
        assert_eq!(snap.current_by_display["disp-2"], "sim-disp-2-2");
        assert_eq!(snap.active_display_id.as_deref(), Some("disp-2"));

        assert!(!be.switch_to("nope"));
        assert!(!be.switch_to("sim-disp-1-99"));
    }

    #[test]
    fn move_current_clamps() {
        let be = SimulatedBackend::new();
        be.start(Arc::new(|_| {}));
        assert!(be.move_current("disp-1", -5));
        assert_eq!(be.snapshot().current_by_display["disp-1"], "sim-disp-1-0");
        assert!(be.move_current("disp-1", 100));
        assert_eq!(be.snapshot().current_by_display["disp-1"], "sim-disp-1-3");
    }
}

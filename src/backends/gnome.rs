//! Ubuntu GNOME (Wayland & X11) backend via D-Bus `org.gnome.Shell`.
//!
//! * count / current index: `Eval` against `global.workspace_manager`
//! * switch: `ActivateDesktop(i)` (falls back to `Eval` + `workspace.activate`)
//!
//! The backend owns a small tokio runtime so the sync `WorkspaceBackend`
//! trait works from the app's polling thread. All Eval-result parsing is
//! pure and unit-tested.

use std::sync::{Mutex, MutexGuard};

use zbus::proxy;

use crate::core::backend::{OnChange, WorkspaceBackend};
use crate::core::model::{DesktopInfo, DisplayInfo, WorkspaceSnapshot};

pub const WORKSPACES_DISPLAY_ID: &str = "gnome-workspaces";

#[proxy(
    interface = "org.gnome.Shell",
    default_service = "org.gnome.Shell",
    default_path = "/org/gnome/Shell"
)]
trait Shell {
    /// `Eval IN s OUT b OUT s` — runs JS in the shell, returns (ok, result).
    fn eval(&self, script: &str) -> zbus::Result<(bool, String)>;

    /// `ActivateDesktop IN u` — present on GNOME ≥ 3.32.
    fn activate_desktop(&self, index: u32) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Eval replies are stringified JS values: `(uint32) 4`, `(int32) 0`,
/// `(error) …`, or a bare number. Extract the integer tolerantly.
pub fn parse_js_int(reply: &str) -> Option<u32> {
    let s = reply.trim();
    if s.is_empty() || s.starts_with("(error") {
        return None;
    }
    // Strip a leading "(type) " prefix.
    let payload = if let Some(rest) = s.strip_prefix('(') {
        match rest.find(')') {
            Some(pos) => rest[pos + 1..].trim(),
            None => s,
        }
    } else {
        s
    };
    payload.trim().parse::<i64>().ok().map(|v| if v < 0 { 0 } else { v as u32 })
}

pub fn count_script() -> &'static str {
    "(global.workspace_manager \
     ? global.workspace_manager.get_n_workspaces() \
     : global.screen.get_workspace_manager().get_n_workspaces())"
}

pub fn current_script() -> &'static str {
    "(global.workspace_manager \
     ? global.workspace_manager.get_active_workspace_index() \
     : global.screen.get_workspace_manager().get_active_workspace_index())"
}

pub fn activate_script(index: u32) -> String {
    format!(
        "(global.workspace_manager \
         ? global.workspace_manager \
         : global.screen.get_workspace_manager()) \
         .get_workspace_by_index({}).activate(global.get_current_time())",
        index
    )
}

// ---------------------------------------------------------------------------
// Live backend
// ---------------------------------------------------------------------------

pub struct GnomeBackend {
    rt: tokio::runtime::Runtime,
    conn: Mutex<zbus::Connection>,
}

// Connection + Runtime are Send+Sync; the Mutex serialises proxy use anyway.
unsafe impl Send for GnomeBackend {}
unsafe impl Sync for GnomeBackend {}

impl GnomeBackend {
    pub fn new() -> Result<Self, String> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|e| format!("tokio runtime: {}", e))?;
        let conn = rt
            .block_on(async { zbus::Connection::session().await })
            .map_err(|e| format!("session bus: {}", e))?;
        Ok(Self { rt, conn: Mutex::new(conn) })
    }

    fn conn(&self) -> MutexGuard<'_, zbus::Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn eval(&self, script: &str) -> Result<String, String> {
        self.rt.block_on(async {
            let conn = self.conn();
            let proxy = ShellProxy::new(&conn).await.map_err(|e| e.to_string())?;
            let (ok, result) = proxy.eval(script).await.map_err(|e| {
                if e.to_string().contains("unknown method") || e.to_string().contains("ServiceUnknown") {
                    "org.gnome.Shell.Eval unavailable (locked down? see README)".to_string()
                } else {
                    e.to_string()
                }
            })?;
            if !ok {
                return Err(format!("Eval rejected: {}", result));
            }
            Ok(result)
        })
    }

    fn activate_via_method(&self, index: u32) -> Result<(), String> {
        self.rt.block_on(async {
            let conn = self.conn();
            let proxy = ShellProxy::new(&conn).await.map_err(|e| e.to_string())?;
            proxy.activate_desktop(index).await.map_err(|e| e.to_string())
        })
    }
}

impl WorkspaceBackend for GnomeBackend {
    fn name(&self) -> &'static str {
        "gnome"
    }

    fn start(&self, _on_change: OnChange) {
        // App poll loop drives change detection.
    }

    fn stop(&self) {}

    fn snapshot(&self) -> WorkspaceSnapshot {
        let displays = vec![DisplayInfo {
            id: WORKSPACES_DISPLAY_ID.into(),
            name: "GNOME Workspaces".into(),
            primary: true,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        }];
        let count = self.eval(count_script()).ok().and_then(|r| parse_js_int(&r));
        let current = self.eval(current_script()).ok().and_then(|r| parse_js_int(&r));
        let (count, current) = match (count, current) {
            (Some(c), Some(cur)) => (c, cur.min(c.saturating_sub(1))),
            _ => {
                return WorkspaceSnapshot {
                    displays,
                    desktops: Vec::new(),
                    current_by_display: std::collections::HashMap::new(),
                    active_display_id: Some(WORKSPACES_DISPLAY_ID.into()),
                    ts: now_secs(),
                }
            }
        };
        let desktops: Vec<DesktopInfo> = (0..count)
            .map(|i| DesktopInfo {
                id: format!("idx:{}", i),
                index: i,
                display_id: WORKSPACES_DISPLAY_ID.into(),
                window_titles: Vec::new(),
            })
            .collect();
        let mut current_by_display = std::collections::HashMap::new();
        current_by_display.insert(WORKSPACES_DISPLAY_ID.to_string(), format!("idx:{}", current));
        WorkspaceSnapshot {
            displays,
            desktops,
            current_by_display,
            active_display_id: Some(WORKSPACES_DISPLAY_ID.into()),
            ts: now_secs(),
        }
    }

    fn switch_to(&self, desktop_id: &str) -> bool {
        let idx: u32 = match desktop_id.strip_prefix("idx:") {
            Some(n) => match n.parse() {
                Ok(v) => v,
                Err(_) => return false,
            },
            None => return false,
        };
        // Prefer the dedicated method; fall back to scripted activation.
        if self.activate_via_method(idx).is_ok() {
            return true;
        }
        self.eval(&activate_script(idx)).is_ok()
    }
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_js_int_replies() {
        assert_eq!(parse_js_int("(uint32) 4"), Some(4));
        assert_eq!(parse_js_int("(int32) 0"), Some(0));
        assert_eq!(parse_js_int("(double) 2"), Some(2));
        assert_eq!(parse_js_int("7"), Some(7));
        assert_eq!(parse_js_int("(error) TypeError: x is not a function"), None);
        assert_eq!(parse_js_int(""), None);
        assert_eq!(parse_js_int("(int32) -1"), Some(0)); // clamped
    }

    #[test]
    fn scripts_reference_workspace_manager() {
        assert!(count_script().contains("get_n_workspaces"));
        assert!(current_script().contains("get_active_workspace_index"));
        assert!(activate_script(2).contains("get_workspace_by_index(2)"));
        assert!(activate_script(2).contains("activate(global.get_current_time())"));
    }
}

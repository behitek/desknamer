//! macOS Spaces backend.
//!
//! Enumeration uses the private SkyLight/CGS API `SLSCopyManagedDisplaySpaces`
//! (resolved at runtime — see `mac_cgs_ffi.rs`; no TCC permission, nothing
//! injected, SIP untouched). The response is converted to JSON with the
//! stable CF C-ABI and parsed by the pure, fixture-tested parser in
//! `macos_spaces_parse.rs` (which runs on every platform's test suite).
//!
//! Switching uses `CGSManagedDisplaySetCurrentSpace(cid, displayUUID, spaceID)`
//! — the same "goto" call LayoutMate/Hammerspoon-style tools use; it works on
//! Sequoia and was reported broken only on the macOS 27 beta.
//!
//! Desktop ids are `cgs:<space-id>` — stable across restarts and reordering
//! (SpaceNamer's FAQ promise), so names follow a Space wherever it moves.

use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use crate::backends::mac_cgs_ffi::{
    cf_to_json, symbols, symbols_report, string_to_cf, CFRelease,
};
use crate::backends::macos_spaces_parse::parse_managed_display_spaces;

use crate::core::backend::{OnChange, WorkspaceBackend};
use crate::core::model::WorkspaceSnapshot;

pub fn space_desktop_id(space_id: &str) -> String {
    crate::backends::macos_spaces_parse::space_desktop_id(space_id)
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn empty_snapshot() -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        displays: Vec::new(),
        desktops: Vec::new(),
        current_by_display: std::collections::HashMap::new(),
        active_display_id: None,
        ts: now_secs(),
    }
}

// ---------------------------------------------------------------------------
// Live backend
// ---------------------------------------------------------------------------

pub struct MacosBackend {
    last_snapshot: Mutex<Option<WorkspaceSnapshot>>,
}

static CONNECTION: OnceLock<i32> = OnceLock::new();

fn cgs_connection() -> i32 {
    let syms = match symbols() {
        Some(s) => s,
        None => return 0,
    };
    *CONNECTION.get_or_init(|| unsafe { (syms.main_connection)() })
}

impl MacosBackend {
    pub fn new() -> Result<Self, String> {
        match symbols() {
            None => Err(format!(
                "{} — run `desknamer doctor` for details",
                symbols_report()
            )),
            Some(_) if cgs_connection() == 0 => {
                Err("CGS connection failed (running outside a macOS window-server session?)".into())
            }
            Some(_) => Ok(Self { last_snapshot: Mutex::new(None) }),
        }
    }

    fn fetch_raw(&self) -> Result<Value, String> {
        let syms = symbols().ok_or("SkyLight/CGS symbols unavailable")?;
        let cid = cgs_connection();
        if cid == 0 {
            return Err("no CGS connection".into());
        }
        unsafe {
            let arr = (syms.copy_managed_display_spaces)(cid);
            if arr.is_null() {
                return Err("SLSCopyManagedDisplaySpaces returned null".into());
            }
            let json = cf_to_json(arr);
            CFRelease(arr); // the call returns a +1 reference
            Ok(json)
        }
    }
}

impl WorkspaceBackend for MacosBackend {
    fn name(&self) -> &'static str {
        "macos-cgs"
    }

    fn start(&self, _on_change: OnChange) {
        // The app's poll loop drives change detection (NSWorkspace
        // notifications are a future optimisation).
    }

    fn stop(&self) {}

    fn snapshot(&self) -> WorkspaceSnapshot {
        let raw = match self.fetch_raw() {
            Ok(v) => v,
            Err(_) => return empty_snapshot(),
        };
        let snap = parse_managed_display_spaces(&raw);
        *self.last_snapshot.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap.clone());
        snap
    }

    fn switch_to(&self, desktop_id: &str) -> bool {
        let space_id: u64 = match desktop_id.strip_prefix("cgs:") {
            Some(n) => match n.parse() {
                Ok(v) => v,
                Err(_) => return false,
            },
            None => return false,
        };
        let syms = match symbols() {
            Some(s) if s.set_current_space.is_some() => s,
            _ => return false, // symbol missing (future macOS) — degrade
        };
        let guard = self.last_snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let snap = match guard.as_ref() {
            Some(s) => s,
            None => return false,
        };
        // Which display owns this space?
        let display_uuid = match snap.desktops.iter().find(|d| d.id == desktop_id) {
            Some(d) => d.display_id.clone(),
            None => return false,
        };
        if display_uuid.starts_with(crate::backends::macos_spaces_parse::CGS_DISPLAY_ID_PREFIX) {
            return false; // synthetic display — can't switch
        }
        unsafe {
            let cf_uuid = string_to_cf(&display_uuid);
            if cf_uuid.is_null() {
                return false;
            }
            let set = syms.set_current_space.unwrap(); // guarded above
            set(cgs_connection(), cf_uuid, space_id);
            CFRelease(cf_uuid);
        }
        true
    }
}

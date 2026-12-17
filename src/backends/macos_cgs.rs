//! macOS Spaces backend.
//!
//! Enumeration uses the private-but-exported CGS API `_CGSManagedDisplaySpaces`
//! (no TCC permission, nothing injected, SIP untouched). The response is a
//! CFArray of per-display dictionaries; we convert it to JSON with the stable
//! CF C-ABI and then run the **pure** parser below — which is fixture-tested
//! on Linux, so the tricky shape-handling is verified even though the FFI
//! itself only runs on a Mac.
//!
//! Switching uses `_CGSManagedDisplaySetCurrentSpace`. Desktop ids are
//! `cgs:<space-id>` — stable across restarts and reordering (SpaceNamer's
//! FAQ promise), so names follow a Space wherever it moves.

use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use crate::backends::mac_cgs_ffi::{
    cf_to_json, string_to_cf, CGSConnectionID, CGSSpaceID,
};

use crate::core::backend::{OnChange, WorkspaceBackend};
use crate::core::model::{DesktopInfo, DisplayInfo, WorkspaceSnapshot};

pub const CGS_DISPLAY_ID_PREFIX: &str = "cgs-display:";

/// Stable desktop id for a CGS space.
pub fn space_desktop_id(space_id: &str) -> String {
    format!("cgs:{}", space_id)
}

fn first_number(v: &Value, keys: &[&str]) -> Option<String> {
    let obj = v.as_object()?;
    for k in keys {
        if let Some(val) = obj.get(*k) {
            if let Some(n) = val.as_u64() {
                return Some(n.to_string());
            }
            if let Some(n) = val.as_i64() {
                return Some(n.to_string());
            }
            if let Some(s) = val.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

fn first_string(v: &Value, keys: &[&str]) -> Option<String> {
    let obj = v.as_object()?;
    for k in keys {
        if let Some(val) = obj.get(*k) {
            if let Some(s) = val.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

/// Pure parser for the `_CGSManagedDisplaySpaces` response.
///
/// Tolerates the key variants seen in the wild:
/// * display uuid: `Display` | `ManagedDisplay` | `ManagedDisplayUUID`
/// * spaces list: `Spaces`
/// * space id: `id` | `ManagedSpaceID` | `Number`
/// * current space: `CurrentSpace` (display level)
pub fn parse_managed_display_spaces(value: &Value) -> WorkspaceSnapshot {
    let mut displays = Vec::new();
    let mut desktops = Vec::new();
    let mut current_by_display = std::collections::HashMap::new();

    let arr = match value.as_array() {
        Some(a) => a,
        None => {
            return WorkspaceSnapshot {
                displays,
                desktops,
                current_by_display,
                active_display_id: None,
                ts: now_secs(),
            }
        }
    };

    for (di, disp_val) in arr.iter().enumerate() {
        let display_uuid = first_string(
            disp_val,
            &["Display", "ManagedDisplay", "ManagedDisplayUUID"],
        )
        .unwrap_or_else(|| format!("{}{}", CGS_DISPLAY_ID_PREFIX, di));

        let spaces = disp_val
            .get("Spaces")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default();

        let current_space_id = first_number(disp_val, &["CurrentSpace"]);

        let mut current_id: Option<String> = None;
        for (si, space_val) in spaces.iter().enumerate() {
            let space_id =
                first_number(space_val, &["id", "ManagedSpaceID", "Number"]).unwrap_or_else(|| {
                    format!("{}-{}", display_uuid, si)
                });
            let did = space_desktop_id(&space_id);
            if current_space_id.as_deref() == Some(space_id.as_str()) {
                current_id = Some(did.clone());
            }
            desktops.push(DesktopInfo {
                id: did,
                index: si as u32,
                display_id: display_uuid.clone(),
                window_titles: Vec::new(),
            });
        }
        // Fall back to the first space when CurrentSpace is missing.
        if current_id.is_none() {
            current_id = desktops
                .iter()
                .find(|d| d.display_id == display_uuid)
                .map(|d| d.id.clone());
        }
        if let Some(cid) = &current_id {
            current_by_display.insert(display_uuid.clone(), cid.clone());
        }
        displays.push(DisplayInfo {
            id: display_uuid.clone(),
            name: display_name_from_uuid(&display_uuid, di),
            primary: di == 0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
    }

    let active_display_id = displays.first().map(|d| d.id.clone());
    WorkspaceSnapshot {
        displays,
        desktops,
        current_by_display,
        // The focused display needs NSWorkspace.activeSpace to determine;
        // default to the first (built-in) display.
        active_display_id,
        ts: now_secs(),
    }
}

/// Friendly name for a display uuid (real names need CoreGraphics' online
/// display list; uuid-derived labels are good enough for grouping).
fn display_name_from_uuid(uuid: &str, index: usize) -> String {
    let short: String = uuid.chars().take(8).collect();
    if uuid.starts_with(CGS_DISPLAY_ID_PREFIX) {
        format!("Display {}", index + 1)
    } else {
        format!("Display {} ({})", index + 1, short)
    }
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// Live backend
// ---------------------------------------------------------------------------

pub struct MacosBackend {
    last_snapshot: Mutex<Option<WorkspaceSnapshot>>,
}

static CONNECTION: OnceLock<CGSConnectionID> = OnceLock::new();

fn cgs_connection() -> CGSConnectionID {
    *CONNECTION.get_or_init(|| unsafe { crate::backends::mac_cgs_ffi::CGSMainConnectionID() })
}

impl MacosBackend {
    pub fn new() -> Result<Self, String> {
        if cgs_connection() == 0 {
            return Err("no CGS connection (are you running inside a macOS session?)".into());
        }
        Ok(Self { last_snapshot: Mutex::new(None) })
    }

    fn fetch_raw(&self) -> Result<Value, String> {
        unsafe {
            let cid = cgs_connection();
            let arr = crate::backends::mac_cgs_ffi::_CGSManagedDisplaySpaces(cid);
            if arr.is_null() {
                return Err("_CGSManagedDisplaySpaces returned null".into());
            }
            let json = cf_to_json(arr);
            crate::backends::mac_cgs_ffi::CFRelease(arr);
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
        let empty = WorkspaceSnapshot {
            displays: Vec::new(),
            desktops: Vec::new(),
            current_by_display: std::collections::HashMap::new(),
            active_display_id: None,
            ts: now_secs(),
        };
        let raw = match self.fetch_raw() {
            Ok(v) => v,
            Err(_) => return empty,
        };
        let snap = parse_managed_display_spaces(&raw);
        *self.last_snapshot.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap.clone());
        snap
    }

    fn switch_to(&self, desktop_id: &str) -> bool {
        let space_id: CGSSpaceID = match desktop_id.strip_prefix("cgs:") {
            Some(n) => match n.parse() {
                Ok(v) => v,
                Err(_) => return false,
            },
            None => return false,
        };
        let guard = self.last_snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let snap = match guard.as_ref() {
            Some(s) => s,
            None => return false,
        };
        // Find which display owns this space.
        let display_uuid = match snap.desktops.iter().find(|d| d.id == desktop_id) {
            Some(d) => d.display_id.clone(),
            None => return false,
        };
        if display_uuid.starts_with(CGS_DISPLAY_ID_PREFIX) {
            return false; // synthetic display — can't switch
        }
        unsafe {
            let cf_uuid = string_to_cf(&display_uuid);
            if cf_uuid.is_null() {
                return false;
            }
            crate::backends::mac_cgs_ffi::_CGSManagedDisplaySetCurrentSpace(
                cgs_connection(),
                cf_uuid,
                space_id,
            );
            crate::backends::mac_cgs_ffi::CFRelease(cf_uuid);
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Fixture tests — the parser is the part we can verify anywhere
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The canonical shape of `_CGSManagedDisplaySpaces` output.
    #[test]
    fn parses_two_display_fixture() {
        let raw = json!([
            {
                "Display": "1A2B3C4D-0000-0000-0000-00000000AAAE",
                "CurrentSpace": 4611686018427387923,
                "Spaces": [
                    { "id": 1, "type": 0 },
                    { "id": 4611686018427387921, "type": 0 },
                    { "id": 4611686018427387923, "type": 0 }
                ]
            },
            {
                "ManagedDisplay": "1A2B3C4D-0000-0000-0000-00000000AAAF",
                "CurrentSpace": 2,
                "Spaces": [ { "id": 1 }, { "id": 2 } ]
            }
        ]);
        let snap = parse_managed_display_spaces(&raw);
        assert_eq!(snap.displays.len(), 2);
        assert_eq!(snap.desktops.len(), 5);
        assert_eq!(snap.current_by_display["1A2B3C4D-0000-0000-0000-00000000AAAE"], "cgs:4611686018427387923");
        assert_eq!(snap.current_by_display["1A2B3C4D-0000-0000-0000-00000000AAAF"], "cgs:2");
        // ids are stable + indexed per display
        let d0: Vec<_> = snap.desktops.iter().filter(|d| d.display_id.ends_with("AAAE")).collect();
        assert_eq!(d0[0].index, 0);
        assert_eq!(d0[2].index, 2);
        assert!(snap.desktops.iter().all(|d| d.id.starts_with("cgs:")));
    }

    #[test]
    fn tolerates_key_variants_and_gaps() {
        let raw = json!([
            {
                "ManagedDisplayUUID": "UUID-X",
                "Spaces": [ { "ManagedSpaceID": 7 }, { "Number": "9" } ]
            }
        ]);
        let snap = parse_managed_display_spaces(&raw);
        assert_eq!(snap.desktops.len(), 2);
        assert_eq!(snap.desktops[0].id, "cgs:7");
        assert_eq!(snap.desktops[1].id, "cgs:9");
        // no CurrentSpace → first space is current
        assert_eq!(snap.current_by_display["UUID-X"], "cgs:7");
    }

    #[test]
    fn garbage_input_yields_empty_snapshot() {
        for bad in [json!(null), json!({}), json!("nope"), json!([])] {
            let snap = parse_managed_display_spaces(&bad);
            assert!(snap.desktops.is_empty());
        }
    }

    #[test]
    fn space_ids_roundtrip() {
        assert_eq!(space_desktop_id("42"), "cgs:42");
    }
}

//! Pure parser for the macOS Spaces snapshot (`SLSCopyManagedDisplaySpaces`
//! response shape).
//!
//! Deliberately **not** `cfg(target_os = "macos")` — it only touches
//! `serde_json`, so its fixture tests run on every platform (including this
//! Linux dev box and the Ubuntu CI job). The macOS-only FFI layer lives in
//! `mac_cgs_ffi.rs` and feeds this parser JSON.
//!
//! Real response shape (confirmed on Sequoia 15 / Tahoe 26 by Hammerspoon,
//! yabai, LayoutMate, OmniWM and the volta research report):
//!
//! ```json
//! [{
//!   "Display Identifier": "<display UUID — or the literal \"Main\" when
//!                            'Displays have separate Spaces' is off>",
//!   "Current Space": { "ManagedSpaceID": 4611686018427387923, ... },
//!   "Spaces": [
//!     { "ManagedSpaceID": 1, "type": 0, ... },
//!     { "ManagedSpaceID": 99, "type": 4, ... }   // type 4 = fullscreen
//!   ]
//! }]
//! ```
//!
//! Older/variant key names are tolerated (`Display`, `ManagedDisplay`,
//! `CurrentSpace`, `id`, `id64`, `Number`).

use serde_json::Value;

use crate::core::model::{DesktopInfo, DisplayInfo, WorkspaceSnapshot};

pub const CGS_DISPLAY_ID_PREFIX: &str = "cgs-display:";
/// Space `type` value meaning "fullscreen" (excluded from the menu).
const SPACE_TYPE_FULLSCREEN: i64 = 4;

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

/// Current space id for one display entry: modern shape nests it under
/// "Current Space" (a dict); older/variant shapes use a bare "CurrentSpace".
fn current_space_id(disp_val: &Value) -> Option<String> {
    if let Some(cs) = disp_val.get("Current Space") {
        if let Some(id) = first_number(cs, &["ManagedSpaceID", "id64", "id", "Number"]) {
            return Some(id);
        }
    }
    first_number(disp_val, &["CurrentSpace"])
}

/// Pure parser for the managed-display-spaces response.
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
            &["Display Identifier", "Display", "ManagedDisplay", "ManagedDisplayUUID"],
        )
        .unwrap_or_else(|| format!("{}{}", CGS_DISPLAY_ID_PREFIX, di));

        let spaces = disp_val
            .get("Spaces")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default();

        let current_id_opt = current_space_id(disp_val);

        let mut current_id: Option<String> = None;
        let mut first_kept: Option<String> = None;
        for (si, space_val) in spaces.iter().enumerate() {
            // Skip fullscreen spaces (type 4) — they clutter the menu; the
            // field is absent in some responses, in which case everything
            // is kept.
            if let Some(t) = space_val.get("type").and_then(|v| v.as_i64()) {
                if t == SPACE_TYPE_FULLSCREEN {
                    continue;
                }
            }
            let space_id = first_number(space_val, &["ManagedSpaceID", "id64", "id", "Number"])
                .unwrap_or_else(|| format!("{}-{}", display_uuid, si));
            let did = space_desktop_id(&space_id);
            if current_id_opt.as_deref() == Some(space_id.as_str()) {
                current_id = Some(did.clone());
            }
            if first_kept.is_none() {
                first_kept = Some(did.clone());
            }
            desktops.push(DesktopInfo {
                id: did,
                index: (desktops.iter().filter(|d| d.display_id == display_uuid).count()) as u32,
                display_id: display_uuid.clone(),
                window_titles: Vec::new(),
            });
        }
        // Fall back to the first kept space when CurrentSpace is missing/unmatched.
        if current_id.is_none() {
            current_id = first_kept;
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
pub fn display_name_from_uuid(uuid: &str, index: usize) -> String {
    if uuid == "Main" || uuid.starts_with(CGS_DISPLAY_ID_PREFIX) {
        format!("Display {}", index + 1)
    } else {
        let short: String = uuid.chars().take(8).collect();
        format!("Display {} ({})", index + 1, short)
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
    use serde_json::json;

    /// The real `SLSCopyManagedDisplaySpaces` shape (Sequoia-era).
    #[test]
    fn parses_real_shape_two_displays() {
        let raw = json!([
            {
                "Display Identifier": "1A2B3C4D-0000-0000-0000-00000000AAAE",
                "Current Space": { "ManagedSpaceID": 4611686018427387923u64 },
                "Spaces": [
                    { "ManagedSpaceID": 1, "type": 0 },
                    { "ManagedSpaceID": 4611686018427387921u64, "type": 0 },
                    { "ManagedSpaceID": 4611686018427387923u64, "type": 0 }
                ]
            },
            {
                "Display Identifier": "1A2B3C4D-0000-0000-0000-00000000AAAF",
                "Current Space": { "ManagedSpaceID": 2 },
                "Spaces": [ { "ManagedSpaceID": 1, "type": 0 }, { "ManagedSpaceID": 2, "type": 0 } ]
            }
        ]);
        let snap = parse_managed_display_spaces(&raw);
        assert_eq!(snap.displays.len(), 2);
        assert_eq!(snap.desktops.len(), 5);
        assert_eq!(
            snap.current_by_display["1A2B3C4D-0000-0000-0000-00000000AAAE"],
            "cgs:4611686018427387923"
        );
        assert_eq!(snap.current_by_display["1A2B3C4D-0000-0000-0000-00000000AAAF"], "cgs:2");
        let d0: Vec<_> = snap.desktops.iter().filter(|d| d.display_id.ends_with("AAAE")).collect();
        assert_eq!(d0[0].index, 0);
        assert_eq!(d0[2].index, 2);
        assert!(snap.desktops.iter().all(|d| d.id.starts_with("cgs:")));
    }

    #[test]
    fn fullscreen_spaces_are_excluded() {
        let raw = json!([
            {
                "Display Identifier": "UUID-X",
                "Current Space": { "ManagedSpaceID": 7 },
                "Spaces": [
                    { "ManagedSpaceID": 7, "type": 0 },
                    { "ManagedSpaceID": 42, "type": 4 }   // fullscreen
                ]
            }
        ]);
        let snap = parse_managed_display_spaces(&raw);
        assert_eq!(snap.desktops.len(), 1);
        assert_eq!(snap.desktops[0].id, "cgs:7");
        assert_eq!(snap.current_by_display["UUID-X"], "cgs:7");
    }

    #[test]
    fn tolerates_legacy_and_variant_keys() {
        let raw = json!([
            {
                "ManagedDisplayUUID": "UUID-Y",
                "Spaces": [ { "ManagedSpaceID": 7 }, { "id64": "9" } ]
            }
        ]);
        let snap = parse_managed_display_spaces(&raw);
        assert_eq!(snap.desktops.len(), 2);
        assert_eq!(snap.desktops[0].id, "cgs:7");
        assert_eq!(snap.desktops[1].id, "cgs:9"); // numeric string tolerated
        // no Current Space → first kept space is current
        assert_eq!(snap.current_by_display["UUID-Y"], "cgs:7");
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

    #[test]
    fn display_names() {
        assert_eq!(display_name_from_uuid("Main", 0), "Display 1");
        assert_eq!(display_name_from_uuid("1A2B3C4D-rest", 1), "Display 2 (1A2B3C4D)");
    }
}

//! Core data model shared by every backend and UI layer.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A physical monitor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

impl DisplayInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), primary: false, x: 0, y: 0, width: 0, height: 0 }
    }
}

/// One virtual desktop (macOS Space / X11 desktop / GNOME workspace).
///
/// `id` is the stable key used by the config store. macOS spaces carry a
/// stable CGS id; X11/GNOME use `idx:<n>` (no stable ids exist there).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopInfo {
    pub id: String,
    pub index: u32,
    pub display_id: String,
    #[serde(default)]
    pub window_titles: Vec<String>,
}

/// Everything the UI needs to know at one instant.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub displays: Vec<DisplayInfo>,
    pub desktops: Vec<DesktopInfo>,
    /// display_id -> current desktop id
    pub current_by_display: HashMap<String, String>,
    /// display holding keyboard focus (macOS: where the cursor/active space is)
    pub active_display_id: Option<String>,
    /// unix seconds
    pub ts: f64,
}

impl WorkspaceSnapshot {
    pub fn display_by_id(&self, id: Option<&str>) -> Option<&DisplayInfo> {
        let id = id?;
        self.displays.iter().find(|d| d.id == id)
    }

    pub fn desktop_by_id(&self, id: &str) -> Option<&DesktopInfo> {
        self.desktops.iter().find(|d| d.id == id)
    }

    /// Current desktop, defaulting to the focused display (or the first one).
    pub fn current_desktop(&self, display_id: Option<&str>) -> Option<&DesktopInfo> {
        let did = display_id.or(self.active_display_id.as_deref()).or(
            self.displays.first().map(|d| d.id.as_str()),
        )?;
        let cur = self.current_by_display.get(did)?;
        self.desktop_by_id(cur)
    }

    /// Structural equality (ignores the timestamp) — used to decide whether
    /// the menu bar / tray needs a refresh.
    pub fn same_layout(&self, other: &WorkspaceSnapshot) -> bool {
        self.displays == other.displays
            && self.desktops == other.desktops
            && self.current_by_display == other.current_by_display
            && self.active_display_id == other.active_display_id
    }
}

/// One clickable row in the menu-bar / tray menu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuItemModel {
    pub desktop_id: String,
    /// "emoji name", already truncated — what the user clicks
    pub label: String,
    pub name: String,
    pub emoji: String,
    pub active: bool,
    #[serde(default)]
    pub window_titles: Vec<String>,
}

/// Desktops grouped under one display (SpaceNamer groups per display).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuSection {
    /// `None` for platforms with global workspaces (X11/GNOME) — rendered
    /// without a header.
    pub display: Option<DisplayInfo>,
    pub items: Vec<MenuItemModel>,
}

/// Full menu structure + the label shown in the menu bar at all times.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuModel {
    pub sections: Vec<MenuSection>,
    pub menubar_label: String,
    pub active_desktop_id: Option<String>,
    pub rename_caption: String,
}

impl Default for MenuModel {
    fn default() -> Self {
        Self {
            sections: Vec::new(),
            menubar_label: "DeskNamer".into(),
            active_desktop_id: None,
            rename_caption: "Rename Spaces…".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> WorkspaceSnapshot {
        let d1 = DisplayInfo::new("d1", "Built-in");
        let d2 = DisplayInfo::new("d2", "Studio");
        let desk = |id: &str, i: u32, disp: &str| DesktopInfo {
            id: id.into(), index: i, display_id: disp.into(), window_titles: vec![],
        };
        let mut cur = HashMap::new();
        cur.insert("d1".to_string(), "a0".to_string());
        cur.insert("d2".to_string(), "b1".to_string());
        WorkspaceSnapshot {
            displays: vec![d1, d2],
            desktops: vec![desk("a0", 0, "d1"), desk("a1", 1, "d1"), desk("b0", 0, "d2"), desk("b1", 1, "d2")],
            current_by_display: cur,
            active_display_id: Some("d1".into()),
            ts: 1.0,
        }
    }

    #[test]
    fn queries_work() {
        let s = snap();
        assert_eq!(s.current_desktop(None).unwrap().id, "a0");
        assert_eq!(s.current_desktop(Some("d2")).unwrap().id, "b1");
        assert!(s.desktop_by_id("nope").is_none());
        assert_eq!(s.display_by_id(Some("d2")).unwrap().name, "Studio");
    }

    #[test]
    fn same_layout_ignores_ts() {
        let a = snap();
        let mut b = snap();
        b.ts = 999.0;
        assert!(a.same_layout(&b));
        b.current_by_display.insert("d1".into(), "a1".into());
        assert!(!a.same_layout(&b));
    }
}

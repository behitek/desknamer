//! Ubuntu X11 backend — EWMH via x11rb.
//!
//! Reads `_NET_NUMBER_OF_DESKTOPS`, `_NET_CURRENT_DESKTOP`, `_NET_DESKTOP_NAMES`
//! and per-window `_NET_WM_DESKTOP`/`_NET_WM_NAME`. Switching sets
//! `_NET_CURRENT_DESKTOP` — the standard EWMH mechanism every pager uses, so
//! the window manager performs the animated switch itself.
//!
//! X11 workspaces are global across monitors, so the backend reports a single
//! pseudo-display ("All Desktops"); per-display grouping is a macOS Space
//! feature.

use std::sync::{Mutex, MutexGuard};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, GetPropertyReply};
use x11rb::rust_connection::RustConnection;

use crate::core::backend::{OnChange, WorkspaceBackend};
use crate::core::model::{DesktopInfo, DisplayInfo, WorkspaceSnapshot};
use crate::core::naming;

pub const ROOT_DISPLAY_ID: &str = "x11-root";

// ---------------------------------------------------------------------------
// Pure parsing helpers (unit-tested without an X server)
// ---------------------------------------------------------------------------

/// CARDINAL / format-32 property payload → first value.
pub fn parse_first_u32(data: &[u8]) -> Option<u32> {
    if data.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
}

/// format-32 list (window ids, desktop counts, …).
pub fn parse_u32_list(data: &[u8]) -> Vec<u32> {
    data.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// `_NET_DESKTOP_NAMES` / `_NET_WM_NAME`: NUL-separated UTF-8 (STRING or
/// UTF8_STRING both use this framing).
pub fn parse_nul_separated(data: &[u8]) -> Vec<String> {
    data.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Encode a NUL-separated UTF-8 list for `_NET_DESKTOP_NAMES`.
pub fn encode_nul_separated(names: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, n) in names.iter().enumerate() {
        out.extend_from_slice(n.as_bytes());
        if i + 1 < names.len() {
            out.push(0);
        }
    }
    out
}

/// Name for desktop `index` from the EWMH names list (may be shorter/empty).
pub fn ewmh_desktop_name(names: &[String], index: u32) -> String {
    names
        .get(index as usize)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| naming::default_name(index))
}

// ---------------------------------------------------------------------------
// Live backend
// ---------------------------------------------------------------------------

struct Atoms {
    net_desktops: u32,
    net_current: u32,
    /// Kept for a future "merge WM-set desktop names" feature; the config
    /// store is the source of truth for now.
    #[allow(dead_code)]
    net_names: u32,
    net_client_list: u32,
    net_wm_desktop: u32,
    net_wm_name: u32,
}

pub struct X11Backend {
    conn: Mutex<RustConnection>,
    atoms: Atoms,
    root: u32,
}

// SAFETY: x11rb's RustConnection is Send but not Sync; we serialise all
// access through `self.conn` (a Mutex), so the wrapper is Sync.
unsafe impl Send for X11Backend {}
unsafe impl Sync for X11Backend {}

impl X11Backend {
    pub fn connect() -> Result<Self, String> {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string());
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| format!("cannot connect to X display {}: {}", display, e))?;
        let root = conn
            .setup()
            .roots
            .get(screen_num as usize)
            .ok_or("no root window for screen")?
            .root;

        let intern = |name: &str| -> Result<u32, String> {
            let cookie = conn
                .intern_atom(false, name.as_bytes())
                .map_err(|e| e.to_string())?;
            let reply = cookie.reply().map_err(|e| e.to_string())?;
            Ok(reply.atom)
        };
        let atoms = Atoms {
            net_desktops: intern("_NET_NUMBER_OF_DESKTOPS")?,
            net_current: intern("_NET_CURRENT_DESKTOP")?,
            net_names: intern("_NET_DESKTOP_NAMES")?,
            net_client_list: intern("_NET_CLIENT_LIST")?,
            net_wm_desktop: intern("_NET_WM_DESKTOP")?,
            net_wm_name: intern("_NET_WM_NAME")?,
        };
        Ok(Self { conn: Mutex::new(conn), atoms, root })
    }

    fn with_conn<T>(&self, f: impl FnOnce(&RustConnection) -> Result<T, String>) -> Result<T, String> {
        let guard: MutexGuard<'_, RustConnection> =
            self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    fn get_prop(&self, conn: &RustConnection, atom: u32, prop: u32) -> Option<GetPropertyReply> {
        let cookie = conn
            .get_property(false, prop, atom, AtomEnum::ANY, 0, 1024)
            .ok()?;
        cookie.reply().ok()
    }

    fn number_of_desktops(&self, conn: &RustConnection) -> Option<u32> {
        let reply = self.get_prop(conn, self.atoms.net_desktops, self.root)?;
        parse_first_u32(&reply.value)
    }

    fn current_desktop(&self, conn: &RustConnection) -> Option<u32> {
        let reply = self.get_prop(conn, self.atoms.net_current, self.root)?;
        parse_first_u32(&reply.value)
    }

    /// `_NET_DESKTOP_NAMES` (NUL-separated UTF-8). Kept for a future
    /// "merge WM-set names" feature; unit-tested below.
    #[allow(dead_code)]
    fn desktop_names(&self, conn: &RustConnection) -> Vec<String> {
        let reply = match self.get_prop(conn, self.atoms.net_names, self.root) {
            Some(r) => r,
            None => return Vec::new(),
        };
        // STRING and UTF8_STRING both arrive NUL-separated; format 8.
        parse_nul_separated(&reply.value)
    }

    /// window_id -> (desktop_index, title) for mapped normal windows.
    fn windows(&self, conn: &RustConnection) -> Vec<(u32, u32, String)> {
        let list = match self.get_prop(conn, self.atoms.net_client_list, self.root) {
            Some(r) => parse_u32_list(&r.value),
            None => return Vec::new(),
        };
        let mut out = Vec::new();
        for wid in list {
            let desk = self
                .get_prop(conn, self.atoms.net_wm_desktop, wid)
                .and_then(|r| parse_first_u32(&r.value));
            let desk = match desk {
                Some(d) if d != u32::MAX => d, // not u32::MAX (sticky/all desktops)
                _ => continue,
            };
            let title = self
                .get_prop(conn, self.atoms.net_wm_name, wid)
                .map(|r| parse_nul_separated(&r.value).into_iter().next().unwrap_or_default())
                .unwrap_or_default();
            out.push((wid, desk, title));
        }
        out
    }
}

impl WorkspaceBackend for X11Backend {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn start(&self, _on_change: OnChange) {
        // The app's poll loop watches for changes; property-change events are
        // a future optimisation. Nothing to spawn.
    }

    fn stop(&self) {}

    fn snapshot(&self) -> WorkspaceSnapshot {
        let empty = WorkspaceSnapshot {
            displays: vec![DisplayInfo {
                id: ROOT_DISPLAY_ID.into(),
                name: "All Desktops".into(),
                primary: true,
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            }],
            desktops: Vec::new(),
            current_by_display: std::collections::HashMap::new(),
            active_display_id: Some(ROOT_DISPLAY_ID.into()),
            ts: 0.0,
        };
        let result = self.with_conn(|conn| {
            let n = self.number_of_desktops(conn).ok_or("no _NET_NUMBER_OF_DESKTOPS")?;
            let cur = self.current_desktop(conn).unwrap_or(0).min(n.saturating_sub(1));
            // Note: _NET_DESKTOP_NAMES (WM-set names) are intentionally not
            // merged in — DeskNamer's config store is the single source of
            // truth for names, like SpaceNamer.
            let windows = self.windows(conn);

            let mut desktops = Vec::with_capacity(n as usize);
            for i in 0..n {
                let titles: Vec<String> = windows
                    .iter()
                    .filter(|(_, d, _)| *d == i)
                    .map(|(_, _, t)| t.clone())
                    .filter(|t| !t.is_empty())
                    .take(6)
                    .collect();
                desktops.push(DesktopInfo {
                    id: format!("idx:{}", i),
                    index: i,
                    display_id: ROOT_DISPLAY_ID.into(),
                    window_titles: titles,
                });
            }
            let mut current = std::collections::HashMap::new();
            current.insert(ROOT_DISPLAY_ID.to_string(), format!("idx:{}", cur));
            Ok(WorkspaceSnapshot {
                displays: empty.displays.clone(),
                desktops,
                current_by_display: current,
                active_display_id: Some(ROOT_DISPLAY_ID.into()),
                ts: now_secs(),
            })
        });
        result.unwrap_or(empty)
    }

    fn switch_to(&self, desktop_id: &str) -> bool {
        let idx: u32 = match desktop_id.strip_prefix("idx:") {
            Some(n) => match n.parse() {
                Ok(v) => v,
                Err(_) => return false,
            },
            None => return false,
        };
        self.with_conn(|conn| {
            conn.change_property(
                x11rb::protocol::xproto::PropMode::REPLACE,
                self.root,
                self.atoms.net_current,
                AtomEnum::CARDINAL,
                32,
                1, // data_len: one 32-bit element
                &idx.to_le_bytes(),
            )
            .map_err(|e| e.to_string())?;
            conn.flush().map_err(|e| e.to_string())?;
            Ok(true)
        })
        .unwrap_or(false)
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
    fn parses_cardinals_and_lists() {
        assert_eq!(parse_first_u32(&5u32.to_le_bytes()), Some(5));
        assert_eq!(parse_first_u32(&[]), None);
        let data = [1u32, 2, 3].iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
        assert_eq!(parse_u32_list(&data), vec![1, 2, 3]);
    }

    #[test]
    fn parses_nul_separated_utf8() {
        // What _NET_DESKTOP_NAMES looks like on the wire.
        let raw = b"Client work\x00Writing\x00Admin\x00";
        assert_eq!(
            parse_nul_separated(raw),
            vec!["Client work".to_string(), "Writing".into(), "Admin".into()]
        );
        // trailing NUL + empty entries are skipped
        assert_eq!(parse_nul_separated(b"A\x00\x00B\x00"), vec!["A".to_string(), "B".into()]);
        assert_eq!(parse_nul_separated(&[]), Vec::<String>::new());
    }

    #[test]
    fn roundtrips_nul_encoding() {
        let enc = encode_nul_separated(&["A", "B C"]);
        assert_eq!(parse_nul_separated(&enc), vec!["A".to_string(), "B C".into()]);
    }

    #[test]
    fn ewmh_name_falls_back_to_default() {
        let names = vec!["Client work".to_string(), "".to_string()];
        assert_eq!(ewmh_desktop_name(&names, 0), "Client work");
        assert_eq!(ewmh_desktop_name(&names, 1), "Desktop 2"); // empty entry
        assert_eq!(ewmh_desktop_name(&names, 9), "Desktop 10"); // out of range
    }
}

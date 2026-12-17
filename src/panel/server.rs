//! The rename panel — a tiny local HTTP server + embedded web UI.
//!
//! One implementation shared by macOS and Ubuntu (the tray/menu bar stays
//! native on each OS). Bound to 127.0.0.1 only. The request handler is a
//! pure function over `&DeskNamerApp`, so the whole API is testable without
//! sockets; integration tests also drive it over real TCP.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::core::app::DeskNamerApp;
use crate::core::naming::PRESET_EMOJIS;

pub const INDEX_HTML: &str = include_str!("static/index.html");

/// Pure request handler: (method, path, body) → (status, content_type, body).
pub fn handle_request(app: &DeskNamerApp, method: &str, path: &str, body: &str) -> (u16, &'static str, String) {
    let path = path.split('?').next().unwrap_or("/");
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => (200, "text/html; charset=utf-8", INDEX_HTML.to_string()),
        ("GET", "/api/health") => (
            200,
            "application/json",
            json!({"ok": true, "backend": app.backend().name()}).to_string(),
        ),
        ("GET", "/api/presets") => (
            200,
            "application/json",
            json!({"emojis": PRESET_EMOJIS}).to_string(),
        ),
        ("GET", "/api/snapshot") => (200, "application/json", panel_snapshot(app).to_string()),
        ("POST", "/api/rename") => {
            let parsed: Value = match serde_json::from_str(body) {
                Ok(v) => v,
                Err(e) => return (400, "application/json", json!({"error": format!("bad json: {}", e)}).to_string()),
            };
            let desktop_id = parsed.get("desktop_id").and_then(|v| v.as_str()).unwrap_or("");
            let name = parsed.get("name").and_then(|v| v.as_str());
            let emoji = parsed.get("emoji").and_then(|v| v.as_str());
            if desktop_id.is_empty() {
                return (400, "application/json", json!({"error": "desktop_id required"}).to_string());
            }
            match app.rename(desktop_id, name, emoji) {
                Ok(()) => (200, "application/json", json!({"ok": true, "snapshot": panel_snapshot(app)}).to_string()),
                Err(e) => (404, "application/json", json!({"error": e}).to_string()),
            }
        }
        ("POST", "/api/switch") => {
            let parsed: Value = match serde_json::from_str(body) {
                Ok(v) => v,
                Err(e) => return (400, "application/json", json!({"error": format!("bad json: {}", e)}).to_string()),
            };
            let desktop_id = parsed.get("desktop_id").and_then(|v| v.as_str()).unwrap_or("");
            match app.switch(desktop_id) {
                Ok(()) => (200, "application/json", json!({"ok": true, "snapshot": panel_snapshot(app)}).to_string()),
                Err(e) => (400, "application/json", json!({"error": e}).to_string()),
            }
        }
        _ => (404, "text/plain", "not found".to_string()),
    }
}

/// JSON view of the workspace for the panel (names/emoji resolved + active flags).
pub fn panel_snapshot(app: &DeskNamerApp) -> Value {
    let snap = app.snapshot();
    let model = app.menu_model();
    let settings = app.store().settings();

    let desktops: Vec<Value> = snap
        .desktops
        .iter()
        .map(|d| {
            // Stored (raw) name — empty when never renamed, so the panel's
            // input shows a placeholder instead of pre-filling "Desktop N".
            // The effective name (with default) lives in menubar_label etc.
            let name = app.store().entry(&d.id).name;
            let emoji = app.store().emoji_for(&d.id);
            let active = snap
                .current_by_display
                .get(&d.display_id)
                .map(|c| c == &d.id)
                .unwrap_or(false);
            json!({
                "id": d.id,
                "index": d.index,
                "display_id": d.display_id,
                "name": name,
                "emoji": emoji,
                "active": active,
                "window_titles": d.window_titles,
            })
        })
        .collect();

    let displays: Vec<Value> = snap
        .displays
        .iter()
        .map(|d| json!({"id": d.id, "name": d.name, "primary": d.primary}))
        .collect();

    json!({
        "backend": app.backend().name(),
        "menubar_label": model.menubar_label,
        "displays": displays,
        "desktops": desktops,
        "current_by_display": snap.current_by_display,
        "active_display_id": snap.active_display_id,
        "settings": {
            "menubar_max_len": settings.menubar_max_len,
            "poll_ms": settings.poll_ms,
        },
    })
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

pub struct PanelServer {
    app: Arc<DeskNamerApp>,
    port: Mutex<u16>,
    running: AtomicBool,
}

impl PanelServer {
    pub fn new(app: Arc<DeskNamerApp>) -> Self {
        Self {
            app,
            port: Mutex::new(0),
            running: AtomicBool::new(false),
        }
    }

    /// Bind 127.0.0.1 (starting at the configured port, auto-incrementing if
    /// busy) and serve until the process exits. Returns the bound port.
    pub fn start(&self) -> Result<u16, String> {
        let base = self.app.store().settings().panel_port;
        self.start_from(base)
    }

    /// Like [`Self::start`] but from an explicit base port (tests).
    pub fn start_at(&self, base: u16) -> Result<u16, String> {
        self.start_from(base)
    }

    fn start_from(&self, base: u16) -> Result<u16, String> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(*self.port.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let mut last_err = String::new();
        for port in base..base.saturating_add(20) {
            let addr = format!("127.0.0.1:{}", port);
            match tiny_http::Server::http(&addr) {
                Ok(server) => {
                    let app = self.app.clone();
                    std::thread::spawn(move || serve_loop(app, server));
                    *self.port.lock().unwrap_or_else(|e| e.into_inner()) = port;
                    self.running.store(true, Ordering::SeqCst);
                    return Ok(port);
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(format!("no free port in {}..{}: {}", base, base.saturating_add(20), last_err))
    }

    pub fn stop(&self) {
        // tiny_http has no close handle; the server thread dies with the
        // process. Mark stopped so callers know.
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn port(&self) -> u16 {
        *self.port.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn url(&self) -> Option<String> {
        let p = self.port();
        if p == 0 || !self.running.load(Ordering::SeqCst) {
            None
        } else {
            Some(format!("http://127.0.0.1:{}/", p))
        }
    }
}

fn serve_loop(app: Arc<DeskNamerApp>, server: tiny_http::Server) {
    for mut request in server.incoming_requests() {
        let method = request.method().as_str().to_string();
        let url = request.url().to_string();
        let mut body = String::new();
        if method == "POST" {
            let _ = request.as_reader().read_to_string(&mut body);
        }
        let (status, ctype, resp_body) = handle_request(&app, &method, &url, &body);
        let mut response = tiny_http::Response::from_string(resp_body)
            .with_status_code(status);
        if let Ok(header) = tiny_http::Header::from_bytes(b"Content-Type", ctype.as_bytes()) {
            response = response.with_header(header);
        }
        if let Ok(header) = tiny_http::Header::from_bytes(b"Cache-Control", b"no-store") {
            response = response.with_header(header);
        }
        let _ = request.respond(response);
    }
}

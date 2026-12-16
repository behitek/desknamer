//! Integration test: the rename panel's HTTP API over real TCP sockets.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use desknamer::core::app::DeskNamerApp;
use desknamer::core::backend::SimulatedBackend;
use desknamer::core::store::ConfigStore;
use desknamer::panel::PanelServer;

fn http_req(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{}", port))
        .unwrap_or_else(|e| panic!("connect to panel: {}", e));
    let mut req = format!("{} {} HTTP/1.0\r\nHost: 127.0.0.1\r\n", method, path);
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap_or(("", &resp[..]));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

fn test_app(name: &str) -> (Arc<DeskNamerApp>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("desknamer-panel-it-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Arc::new(ConfigStore::new(dir.join("config.json")));
    let app = Arc::new(DeskNamerApp::new(Arc::new(SimulatedBackend::new()), store));
    app.start();
    (app, dir)
}

/// Find a free port by binding then releasing.
fn free_port(salt: u16) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    // avoid colliding with other parallel test runs
    (port % 20000) + 20000 + salt
}

#[test]
fn panel_api_full_flow() {
    let (app, dir) = test_app("flow");
    let server = PanelServer::new(app.clone());
    let port = server.start_at(free_port(0)).expect("panel start");

    // -- health
    let (status, body) = http_req(port, "GET", "/api/health", None);
    assert_eq!(status, 200);
    assert!(body.contains("\"ok\":true") || body.contains("\"ok\": true"), "body: {}", body);
    assert!(body.contains("simulated"));

    // -- UI served
    let (status, body) = http_req(port, "GET", "/", None);
    assert_eq!(status, 200);
    assert!(body.contains("Rename Spaces"));
    assert!(body.contains("emoji"));

    // -- presets
    let (status, body) = http_req(port, "GET", "/api/presets", None);
    assert_eq!(status, 200);
    assert!(body.contains("📬"));

    // -- snapshot: 2 displays × 4 desktops, current = Desktop 1
    let (status, body) = http_req(port, "GET", "/api/snapshot", None);
    assert_eq!(status, 200);
    let snap: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(snap["desktops"].as_array().unwrap().len(), 8);
    assert_eq!(snap["displays"].as_array().unwrap().len(), 2);
    assert_eq!(snap["menubar_label"], "Desktop 1");
    assert_eq!(snap["backend"], "simulated");

    // -- rename: menu bar label follows
    let (status, body) = http_req(
        port,
        "POST",
        "/api/rename",
        Some(r#"{"desktop_id":"sim-disp-1-0","name":"Client work","emoji":"🗂️"}"#),
    );
    assert_eq!(status, 200, "body: {}", body);
    let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["ok"], true);
    let snap = &resp["snapshot"];
    assert_eq!(snap["menubar_label"], "🗂️ Client work");
    let desk = snap["desktops"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "sim-disp-1-0")
        .unwrap();
    assert_eq!(desk["name"], "Client work");
    assert_eq!(desk["emoji"], "🗂️");
    assert_eq!(desk["active"], true);

    // -- rename persists across a fresh snapshot read
    let (status, body) = http_req(port, "GET", "/api/snapshot", None);
    assert_eq!(status, 200);
    let snap: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(snap["menubar_label"], "🗂️ Client work");

    // -- rename unknown desktop → 404
    let (status, _) = http_req(
        port,
        "POST",
        "/api/rename",
        Some(r#"{"desktop_id":"nope","name":"x"}"#),
    );
    assert_eq!(status, 404);

    // -- bad json → 400
    let (status, _) = http_req(port, "POST", "/api/rename", Some("not json"));
    assert_eq!(status, 400);

    // -- switch: current moves to disp-2 desktop 3, focused display follows
    let (status, body) = http_req(
        port,
        "POST",
        "/api/switch",
        Some(r#"{"desktop_id":"sim-disp-2-2"}"#),
    );
    assert_eq!(status, 200, "body: {}", body);
    let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
    let snap = &resp["snapshot"];
    assert_eq!(snap["current_by_display"]["disp-2"], "sim-disp-2-2");
    assert_eq!(snap["active_display_id"], "disp-2");
    assert_eq!(snap["menubar_label"], "Desktop 3");
    let active_count = snap["desktops"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["active"] == true)
        .count();
    assert_eq!(active_count, 2, "one active per display");

    // -- switch to an unknown desktop → 400
    let (status, _) = http_req(port, "POST", "/api/switch", Some(r#"{"desktop_id":"nope"}"#));
    assert_eq!(status, 400);

    // -- 404 for unknown routes
    let (status, _) = http_req(port, "GET", "/api/nothing", None);
    assert_eq!(status, 404);

    app.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn panel_port_auto_increments_when_busy() {
    let (app, dir) = test_app("busy");
    let base = free_port(1);
    // occupy the base port
    let blocker = std::net::TcpListener::bind(format!("127.0.0.1:{}", base)).unwrap();
    let server = PanelServer::new(app.clone());
    let port = server.start_at(base).expect("should skip the busy port");
    assert!(port > base, "expected a port above {}, got {}", base, port);
    let (status, _) = http_req(port, "GET", "/api/health", None);
    assert_eq!(status, 200);
    drop(blocker);
    app.stop();
    let _ = std::fs::remove_dir_all(dir);
}

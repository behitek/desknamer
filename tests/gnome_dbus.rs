//! Integration test: the GNOME backend driven against a **fake
//! `org.gnome.Shell` service** on a real (private) D-Bus session bus.
//!
//! Verifies the whole D-Bus path: Eval scripts for count/current index,
//! `ActivateDesktop` for switching, and snapshot construction.

#![cfg(target_os = "linux")]

use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use desknamer::core::backend::WorkspaceBackend as _;

#[test]
fn gnome_backend_live_on_dbus() {
    if std::env::var("DESKNAMER_TEST_BUS").is_ok() {
        live_test();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let status = Command::new("dbus-run-session")
        .arg("--")
        .arg(exe)
        .arg("gnome_backend_live_on_dbus")
        .arg("--exact")
        .arg("--nocapture")
        .env("DESKNAMER_TEST_BUS", "1")
        .status()
        .expect("dbus-run-session available?");
    assert!(status.success(), "live GNOME backend test failed under dbus-run-session");
}

// --- fake org.gnome.Shell ---------------------------------------------------

#[derive(Default)]
struct FakeState {
    n_workspaces: AtomicU32,
    current: AtomicU32,
    activated: Mutex<Vec<u32>>,
    eval_scripts: Mutex<Vec<String>>,
}

struct FakeShell {
    state: Arc<FakeState>,
}

#[zbus::interface(name = "org.gnome.Shell")]
impl FakeShell {
    /// Mirrors the real `Eval IN s OUT b OUT s` contract.
    fn eval(&self, script: &str) -> (bool, String) {
        self.state.eval_scripts.lock().unwrap().push(script.to_string());
        if script.contains("get_n_workspaces") {
            (true, format!("(uint32) {}", self.state.n_workspaces.load(Ordering::SeqCst)))
        } else if script.contains("get_active_workspace_index") {
            (true, format!("(uint32) {}", self.state.current.load(Ordering::SeqCst)))
        } else if script.contains("get_workspace_by_index") {
            // scripted activation fallback
            (true, "undefined".to_string())
        } else {
            (false, "(error) unsupported script".to_string())
        }
    }

    fn activate_desktop(&self, index: u32) -> zbus::fdo::Result<()> {
        self.state.current.store(index, Ordering::SeqCst);
        self.state.activated.lock().unwrap().push(index);
        Ok(())
    }
}

fn live_test() {
    // The fake service lives on its own thread with its own runtime: its
    // connection must keep being driven while the (sync) backend phase runs,
    // or the backend's Eval calls would deadlock.
    let state = Arc::new(FakeState {
        n_workspaces: AtomicU32::new(3),
        current: AtomicU32::new(1),
        ..Default::default()
    });
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let service_state = state.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let connection = zbus::connection::Builder::session()
                .unwrap()
                .serve_at("/org/gnome/Shell", FakeShell { state: service_state })
                .unwrap()
                .build()
                .await
                .unwrap();
            let dbus = zbus::Proxy::new(
                &connection,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .await
            .unwrap();
            // RequestName returns the queue status (1 = owner, 2 = already primary)
            let queue_status: u32 = dbus
                .call("RequestName", &("org.gnome.Shell", 0u32))
                .await
                .expect("own org.gnome.Shell");
            assert!(queue_status >= 1, "failed to own org.gnome.Shell");
            let _ = ready_tx.send(());
            let _ = shutdown_rx.await; // keep driving the connection until told to stop
        });
    });
    ready_rx.recv().expect("fake org.gnome.Shell service came up");

    // Drive the real backend against it — on this (non-async) thread,
    // because GnomeBackend owns its own tokio runtime.
    let backend = desknamer::backends::gnome::GnomeBackend::new()
        .expect("GnomeBackend connects to the test session bus");

    let snap = backend.snapshot();
    assert_eq!(snap.desktops.len(), 3, "workspace count from Eval");
    assert_eq!(snap.desktops[0].id, "idx:0");
    assert_eq!(snap.desktops[2].id, "idx:2");
    assert_eq!(
        snap.current_by_display.get("gnome-workspaces").map(|s| s.as_str()),
        Some("idx:1"),
        "current index from Eval"
    );

    // Switch via ActivateDesktop.
    assert!(backend.switch_to("idx:2"));
    let snap = backend.snapshot();
    assert_eq!(
        snap.current_by_display.get("gnome-workspaces").map(|s| s.as_str()),
        Some("idx:2"),
        "switch moved the current workspace"
    );
    assert_eq!(*state.activated.lock().unwrap(), vec![2], "ActivateDesktop called with 2");

    // Bad ids are rejected without touching the bus.
    assert!(!backend.switch_to("nope"));
    assert!(!backend.switch_to("idx:xyz"));

    // Eval scripts used the workspace_manager API (with screen fallback).
    let scripts = state.eval_scripts.lock().unwrap();
    assert!(scripts.iter().any(|s| s.contains("global.workspace_manager")));
    assert!(scripts.iter().any(|s| s.contains("get_n_workspaces")));
    assert!(scripts.iter().any(|s| s.contains("get_active_workspace_index")));

    let _ = shutdown_tx.send(());
    std::thread::sleep(std::time::Duration::from_millis(250));
    println!("GNOME backend live test: all assertions passed");
}

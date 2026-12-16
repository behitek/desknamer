//! Integration test: the Linux tray (StatusNotifierItem + dbusmenu) driven
//! over a **real D-Bus daemon**.
//!
//! The test re-execs itself under `dbus-run-session` so it gets a private
//! session bus, then acts as the tray host: reads SNI properties, fetches the
//! menu layout, clicks an item, and verifies the desktop actually switched.

#![cfg(target_os = "linux")]

use std::process::Command;
use std::sync::Arc;

use desknamer::core::app::DeskNamerApp;
use desknamer::core::backend::SimulatedBackend;
use desknamer::core::store::ConfigStore;

#[test]
fn sni_tray_live_on_dbus() {
    if std::env::var("DESKNAMER_TEST_BUS").is_ok() {
        live_test();
        return;
    }
    // Re-exec this single test under a private session bus.
    let exe = std::env::current_exe().unwrap();
    let status = Command::new("dbus-run-session")
        .arg("--")
        .arg(exe)
        .arg("sni_tray_live_on_dbus")
        .arg("--exact")
        .arg("--nocapture")
        .env("DESKNAMER_TEST_BUS", "1")
        .status()
        .expect("dbus-run-session available?");
    assert!(status.success(), "live SNI test failed under dbus-run-session");
}

fn live_test() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use zbus::zvariant::{OwnedValue, Value};

        // --- app under test ------------------------------------------------
        let dir = std::env::temp_dir().join(format!("desknamer-sni-it-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(ConfigStore::new(dir.join("config.json")));
        let app = Arc::new(DeskNamerApp::new(Arc::new(SimulatedBackend::new()), store));
        app.start();

        // --- export the tray service on the test bus ------------------------
        let svc = desknamer::tray::sni::build_service(app.clone(), None)
            .await
            .expect("build SNI service on test bus");
        let unique = svc
            .connection
            .unique_name()
            .map(|n| n.to_string())
            .expect("unique name");

        // --- helper proxies --------------------------------------------------
        let props_proxy = zbus::Proxy::new(
            &svc.connection,
            unique.clone(),
            "/StatusNotifierItem",
            "org.freedesktop.DBus.Properties",
        )
        .await
        .unwrap();
        let menu_proxy = zbus::Proxy::new(
            &svc.connection,
            unique.clone(),
            "/MenuBar",
            "com.canonical.dbusmenu",
        )
        .await
        .unwrap();

        // --- helper -------------------------------------------------------------
        async fn get_prop<'a>(props: &zbus::Proxy<'a>, name: &str) -> OwnedValue {
            props
                .call("Get", &("org.kde.StatusNotifierItem", name))
                .await
                .unwrap_or_else(|e| panic!("Get({}): {}", name, e))
        }

        // --- SNI properties ---------------------------------------------------
        let title: String = get_prop(&props_proxy, "Title").await.try_into().unwrap();
        assert_eq!(title, "Desktop 1", "initial menu-bar title");

        let item_is_menu: bool = get_prop(&props_proxy, "ItemIsMenu").await.try_into().unwrap();
        assert!(item_is_menu);

        let category: String = get_prop(&props_proxy, "Category").await.try_into().unwrap();
        assert_eq!(category, "ApplicationStatus");

        let menu_path: zbus::zvariant::OwnedObjectPath =
            get_prop(&props_proxy, "Menu").await.try_into().unwrap();
        assert_eq!(menu_path.as_str(), "/MenuBar");

        let icon_pixmap: Vec<(i32, i32, Vec<u8>)> =
            get_prop(&props_proxy, "IconPixmap").await.try_into().unwrap();
        assert!(!icon_pixmap.is_empty(), "icon pixmap exported");
        let (w, h, data) = &icon_pixmap[0];
        assert_eq!((*w, *h), (22, 22));
        assert_eq!(data.len(), 22 * 22 * 4, "ARGB network-order pixels");

        // --- dbusmenu layout ---------------------------------------------------
        let (revision, (root_id, _root_props, children)): (
            u32,
            (i32, std::collections::HashMap<String, OwnedValue>, Vec<OwnedValue>),
        ) = menu_proxy
            .call("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
            .await
            .expect("GetLayout");
        assert_eq!(root_id, 0);
        assert!(revision >= 1);
        // 2 displays × (1 header + 4 desktops) + separator + rename + autostart
        // + separator + quit = 15
        assert_eq!(children.len(), 15, "menu shape");

        // --- rename via the app, then read the menu back ----------------------
        app.rename("sim-disp-2-2", Some("Target"), Some("🎯")).unwrap();
        svc.refresh().await.unwrap(); // production loop does this via notifications
        let (rev2, (_rid, _p, children2)): (
            u32,
            (i32, std::collections::HashMap<String, OwnedValue>, Vec<OwnedValue>),
        ) = menu_proxy
            .call("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
            .await
            .unwrap();
        assert!(rev2 > revision, "revision bumps after a change");
        assert_eq!(children2.len(), 15);

        // find the renamed item's id via GetGroupProperties (flat a(ia{sv}))
        let all: Vec<(i32, std::collections::HashMap<String, OwnedValue>)> = menu_proxy
            .call("GetGroupProperties", &(Vec::<i32>::new(), Vec::<String>::new()))
            .await
            .expect("GetGroupProperties");
        let target = all
            .iter()
            .find(|(_, props)| {
                props
                    .get("label")
                    .map(|v| {
                        String::try_from(v.clone())
                            .map(|s| s == "🎯 Target")
                            .unwrap_or(false)
                    })
                    .unwrap_or(false)
            })
            .expect("renamed item present in menu");
        let target_id = target.0;

        // --- click it: the desktop must actually switch -----------------------
        let empty_data: OwnedValue = Value::from(String::new()).try_into().unwrap();
        let _: () = menu_proxy
            .call("Event", &(target_id, "clicked".to_string(), empty_data, 0u32))
            .await
            .expect("Event");
        let snap = app.snapshot();
        assert_eq!(
            snap.current_by_display.get("disp-2").map(|s| s.as_str()),
            Some("sim-disp-2-2"),
            "clicking the menu item switched the desktop"
        );
        assert_eq!(snap.active_display_id.as_deref(), Some("disp-2"));

        // --- title property follows the active desktop ------------------------
        svc.refresh().await.unwrap(); // the click switched; rebuild + emit
        let title2: String = get_prop(&props_proxy, "Title").await.try_into().unwrap();
        // we switched to sim-disp-2-2 — the desktop renamed "🎯 Target" above
        assert_eq!(title2, "🎯 Target", "title tracks the new current desktop");

        // --- AboutToShow is implemented ---------------------------------------
        let shows: bool = menu_proxy.call("AboutToShow", &(0i32)).await.unwrap();
        assert!(!shows); // menu is always up to date

        app.stop();
        let _ = std::fs::remove_dir_all(dir);
        println!("SNI live test: all assertions passed");
    });
}

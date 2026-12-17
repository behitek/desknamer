//! DeskNamer CLI.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use desknamer::autostart;
use desknamer::backends::{self, BackendKind};
use desknamer::cli::{Args, AutostartCmd, Command, HELP};
use desknamer::core::app::DeskNamerApp;
use desknamer::core::store::ConfigStore;
use desknamer::panel::PanelServer;
use desknamer::{APPNAME, VERSION};

fn build_store(args: &Args) -> Arc<ConfigStore> {
    match &args.config {
        Some(p) => Arc::new(ConfigStore::new(p.clone())),
        None => Arc::new(ConfigStore::default_location()),
    }
}

fn make_app(args: &Args, force_simulate: bool) -> Result<Arc<DeskNamerApp>> {
    let store = build_store(args);
    let backend = if force_simulate {
        backends::detect(BackendKind::Simulate).map_err(anyhow::Error::msg)?
    } else {
        match args.backend {
            BackendKind::Auto if args.command == Command::Simulate => {
                backends::detect(BackendKind::Simulate).map_err(anyhow::Error::msg)?
            }
            kind => backends::detect(kind).map_err(anyhow::Error::msg)?,
        }
    };
    Ok(Arc::new(DeskNamerApp::new(backend, store)))
}

fn start_panel(app: &Arc<DeskNamerApp>, args: &Args) -> Option<String> {
    if args.no_panel {
        return None;
    }
    let server = PanelServer::new(app.clone());
    let result = match args.port {
        Some(p) => server.start_at(p),
        None => server.start(),
    };
    match result {
        Ok(port) => {
            let url = format!("http://127.0.0.1:{}/", port);
            println!("Rename panel: {}", url);
            Some(url)
        }
        Err(e) => {
            eprintln!("desknamer: panel not started: {}", e);
            None
        }
    }
}

fn main() -> Result<()> {
    let args = desknamer::cli::parse(std::env::args().skip(1))
        .map_err(|e| anyhow::anyhow!("{}\n\n{}", e, HELP))?;

    match args.command {
        Command::Help => {
            print!("{}", HELP);
            Ok(())
        }
        Command::Version => {
            println!("{} {}", APPNAME, VERSION);
            Ok(())
        }
        Command::Run => {
            let app = make_app(&args, false)?;
            run_app(app, &args)
        }
        Command::Simulate => {
            let app = make_app(&args, true)?;
            run_app(app, &args)
        }
        Command::Panel => {
            // Panel-only mode: a simulated workspace so the UI is alive.
            let app = make_app(&args, true)?;
            app.start();
            let _url = start_panel(&app, &args);
            println!("Panel-only mode — Ctrl-C to stop.");
            park_forever();
            Ok(())
        }
        Command::Status => {
            let app = make_app(&args, false)?;
            println!("{}", app.status_line());
            Ok(())
        }
        Command::Doctor => doctor(&args),
        Command::Icon { out, label } => {
            let files = desknamer::tray::icon::write_iconset(&out, &label)
                .map_err(|e| anyhow::anyhow!("iconset write failed: {}", e))?;
            println!("wrote {} icon PNGs to {}/", files.len(), out.display());
            for f in &files {
                println!("  {}", f.display());
            }
            println!("next (on macOS): iconutil -c icns {} -o desknamer.icns", out.display());
            Ok(())
        }
        Command::Autostart(sub) => {
            match sub {
                AutostartCmd::Enable => {
                    let p = autostart::enable().map_err(anyhow::Error::msg)?;
                    println!("autostart enabled → {}", p.display());
                }
                AutostartCmd::Disable => {
                    autostart::disable().map_err(anyhow::Error::msg)?;
                    println!("autostart disabled");
                }
                AutostartCmd::Status => {
                    println!(
                        "autostart: {}",
                        if autostart::is_enabled() { "enabled" } else { "disabled" }
                    );
                }
            }
            Ok(())
        }
    }
}

fn run_app(app: Arc<DeskNamerApp>, args: &Args) -> Result<()> {
    app.start();
    let url = start_panel(&app, args);
    println!("{} {} — {}", APPNAME, VERSION, app.status_line());
    // Blocks until the user quits from the tray/menu bar.
    desknamer::tray::run(app.clone(), url)?;
    app.stop();
    Ok(())
}

fn doctor(args: &Args) -> Result<()> {
    println!("{} {} — doctor", APPNAME, VERSION);

    // 1. backend
    let backend_kind = match args.backend {
        BackendKind::Auto => {
            if std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok() {
                args.backend
            } else {
                BackendKind::Simulate
            }
        }
        k => k,
    };
    let app = match make_app(args, backend_kind == BackendKind::Simulate) {
        Ok(app) => app,
        Err(e) => {
            println!("backend:       ERROR — {}", e);
            println!("               (headless? try `desknamer simulate`)");
            return Ok(());
        }
    };
    let snap = app.backend().snapshot();
    println!(
        "backend:       {} — {} desktop(s) across {} display(s); current: {}",
        app.backend().name(),
        snap.desktops.len(),
        snap.displays.len(),
        app.menu_model().menubar_label
    );

    // 2. config
    let path = app.store().path().display().to_string();
    println!("config:        {} ({})", path, if app.store().path().exists() { "exists" } else { "will be created" });

    // 3. panel
    let server = PanelServer::new(app.clone());
    match server.start() {
        Ok(port) => println!("panel:         http://127.0.0.1:{}/ ✓", port),
        Err(e) => println!("panel:         ERROR — {}", e),
    }

    // 4. autostart
    println!(
        "autostart:     {}",
        if autostart::is_enabled() { "enabled" } else { "disabled" }
    );

    // 5. session bus / tray host (Linux)
    #[cfg(target_os = "linux")]
    {
        match zbus_probe() {
            Ok(watcher) => println!(
                "session bus:   reachable — tray host (StatusNotifierWatcher): {}",
                if watcher { "present ✓" } else { "not present (GNOME needs the AppIndicator extension)" }
            ),
            Err(e) => println!("session bus:   ERROR — {}", e),
        }
    }
    #[cfg(target_os = "macos")]
    {
        println!(
            "skylight:      {}",
            desknamer::backends::mac_cgs_ffi::symbols_report()
        );
        println!("menu bar:      use `desknamer run` and look next to the clock");
    }

    // stop the probe panel server
    let _ = server.stop();
    Ok(())
}

#[cfg(target_os = "linux")]
fn zbus_probe() -> Result<bool, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| format!("cannot connect: {}", e))?;
        let dbus = zbus::Proxy::new(
            &conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        .map_err(|e| format!("dbus proxy: {}", e))?;
        let owned: bool = dbus
            .call("NameHasOwner", &"org.kde.StatusNotifierWatcher")
            .await
            .map_err(|e| format!("probe failed: {}", e))?;
        Ok(owned)
    })
}

fn park_forever() {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

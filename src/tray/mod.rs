//! Tray (Linux) / menu bar (macOS) dispatch.

pub mod icon;

#[cfg(target_os = "linux")]
pub mod sni;

use std::sync::Arc;

use crate::core::app::DeskNamerApp;

/// Run the platform tray/menu-bar UI until the user quits (blocking).
pub fn run(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        sni::run_tray(app, panel_url)
    }
    #[cfg(target_os = "macos")]
    {
        crate::macui::run(app, panel_url)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (app, panel_url);
        Err("no tray implementation on this platform".into())
    }
}

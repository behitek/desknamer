//! DeskNamer — name your desktops, know where you are.
//!
//! A cross-platform (macOS + Ubuntu) SpaceNamer-style utility: names + emoji
//! for every virtual desktop live in your menu bar / tray; the rename panel
//! and one-click switching work the same on both platforms.

pub mod autostart;
pub mod backends;
pub mod cli;
pub mod core;
pub mod panel;
pub mod tray;

#[cfg(target_os = "macos")]
pub mod macui;

pub use crate::core::app::DeskNamerApp;
pub use crate::core::backend::{SimulatedBackend, WorkspaceBackend};
pub use crate::core::model::{DesktopInfo, DisplayInfo, MenuModel, WorkspaceSnapshot};
pub use crate::core::store::ConfigStore;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APPNAME: &str = "DeskNamer";

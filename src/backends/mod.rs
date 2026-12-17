//! Platform backends + auto-detection.

use std::sync::Arc;

use crate::core::backend::WorkspaceBackend;

#[cfg(target_os = "linux")]
pub mod gnome;
#[cfg(target_os = "linux")]
pub mod x11;

#[cfg(target_os = "macos")]
pub mod mac_cgs_ffi;
#[cfg(target_os = "macos")]
pub mod macos_cgs;
/// Pure Spaces-response parser — not cfg-gated so its fixture tests run on
/// every platform.
pub mod macos_spaces_parse;

pub use crate::core::backend::SimulatedBackend;

/// Backend kinds selectable via `--backend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Auto,
    X11,
    Gnome,
    Macos,
    Simulate,
}

impl BackendKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "x11" => Some(Self::X11),
            "gnome" => Some(Self::Gnome),
            "macos" | "cgs" => Some(Self::Macos),
            "simulate" | "sim" => Some(Self::Simulate),
            _ => None,
        }
    }
}

/// Detect the right backend for this OS/session.
///
/// Returns `None` when nothing usable is found (e.g. headless, or a non-GNOME
/// Wayland session) — callers should print guidance.
pub fn detect(kind: BackendKind) -> Result<Arc<dyn WorkspaceBackend>, String> {
    match kind {
        BackendKind::Simulate => Ok(Arc::new(SimulatedBackend::new())),
        BackendKind::Macos => macos_backend(),
        BackendKind::X11 => linux_backend("x11"),
        BackendKind::Gnome => linux_backend("gnome"),
        BackendKind::Auto => {
            #[cfg(target_os = "macos")]
            {
                macos_backend()
            }
            #[cfg(target_os = "linux")]
            {
                let wayland = std::env::var("XDG_SESSION_TYPE").map(|v| v == "wayland").unwrap_or(false)
                    || std::env::var("WAYLAND_DISPLAY").is_ok();
                let x11 = std::env::var("DISPLAY").is_ok();
                if wayland {
                    // GNOME is the only Wayland compositor we support for
                    // workspace control (org.gnome.Shell D-Bus).
                    match linux_backend("gnome") {
                        Ok(b) => return Ok(b),
                        Err(e1) => match linux_backend("x11") {
                            Ok(b) => Ok(b),
                            Err(_) => Err(e1),
                        },
                    }
                } else if x11 {
                    linux_backend("x11")
                } else {
                    Err("no desktop session detected (no DISPLAY/WAYLAND_DISPLAY). Try `desknamer simulate`.".to_string())
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            {
                let _ = kind;
                Err("unsupported platform".to_string())
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_backend(which: &str) -> Result<Arc<dyn WorkspaceBackend>, String> {
    match which {
        "gnome" => {
            let be = gnome::GnomeBackend::new()?;
            Ok(Arc::new(be))
        }
        _ => {
            let be = x11::X11Backend::connect()?;
            Ok(Arc::new(be))
        }
    }
}

/// X11/GNOME backends don't exist on other platforms.
#[cfg(not(target_os = "linux"))]
fn linux_backend(_which: &str) -> Result<Arc<dyn WorkspaceBackend>, String> {
    Err("X11/GNOME backends only exist on Linux".to_string())
}

#[cfg(target_os = "macos")]
fn macos_backend() -> Result<Arc<dyn WorkspaceBackend>, String> {
    let be = macos_cgs::MacosBackend::new()?;
    Ok(Arc::new(be))
}

#[cfg(not(target_os = "macos"))]
fn macos_backend() -> Result<Arc<dyn WorkspaceBackend>, String> {
    Err("the macOS Spaces backend only exists on macOS".to_string())
}

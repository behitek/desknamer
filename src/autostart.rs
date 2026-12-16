//! Launch-at-login wiring.
//!
//! * Linux: XDG autostart desktop entry (`~/.config/autostart/desknamer.desktop`)
//! * macOS: user LaunchAgent (`~/Library/LaunchAgents/com.desknamer.agent.plist`)
//!
//! Both are permission-free and reversible.

use std::path::PathBuf;

fn home() -> PathBuf {
    std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."))
}

pub fn desktop_file_path() -> PathBuf {
    home().join(".config").join("autostart").join("desknamer.desktop")
}

pub fn launch_agent_path() -> PathBuf {
    home()
        .join("Library")
        .join("LaunchAgents")
        .join("com.desknamer.agent.plist")
}

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "desknamer".to_string())
}

fn autostart_file_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        launch_agent_path()
    }
    #[cfg(not(target_os = "macos"))]
    {
        desktop_file_path()
    }
}

fn autostart_contents() -> String {
    #[cfg(target_os = "macos")]
    {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.desknamer.agent</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>run</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#,
            exe = exe_path()
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        format!(
            r#"[Desktop Entry]
Type=Application
Name=DeskNamer
Comment=Name your desktops. Know where you are.
Exec={exe} run
Terminal=false
X-GNOME-Autostart-enabled=true
"#,
            exe = exe_path()
        )
    }
}

/// Install (or refresh) the autostart entry. Returns the path written.
pub fn enable() -> Result<PathBuf, String> {
    let path = autostart_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {}", parent.display(), e))?;
    }
    std::fs::write(&path, autostart_contents())
        .map_err(|e| format!("write {}: {}", path.display(), e))?;
    Ok(path)
}

/// Remove the autostart entry (best effort; also asks launchd to forget it on macOS).
pub fn disable() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("launchctl")
            .args(["bootout", &format!("gui/{}/com.desknamer.agent", uid())])
            .status();
    }
    let path = autostart_file_path();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {}", path.display(), e)),
    }
}

pub fn is_enabled() -> bool {
    autostart_file_path().exists()
}

/// Set the desired state; returns whether autostart is now enabled.
pub fn set_enabled(on: bool) -> Result<bool, String> {
    if on {
        enable()?;
    } else {
        disable()?;
    }
    Ok(is_enabled())
}

#[cfg(target_os = "macos")]
fn uid() -> u32 {
    // getuid via libc-free path: read from /usr/bin/id would be silly; use std
    // (macOS-only module; std exposes no getuid, so shell out is avoided with
    // a tiny FFI decl)
    unsafe { getuid_ffi() }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn getuid() -> u32;
}
#[cfg(target_os = "macos")]
unsafe fn getuid_ffi() -> u32 {
    unsafe { getuid() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn enable_disable_roundtrip() {
        let _guard = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("desknamer-autostart-{}", std::process::id()));
        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);

        assert!(!is_enabled());
        let path = enable().unwrap();
        assert!(path.exists());
        assert!(is_enabled());
        let contents = std::fs::read_to_string(&path).unwrap();
        #[cfg(not(target_os = "macos"))]
        assert!(contents.contains("DeskNamer") && contents.contains(" run"));
        #[cfg(target_os = "macos")]
        assert!(contents.contains("com.desknamer.agent"));

        disable().unwrap();
        assert!(!is_enabled());
        // disable is idempotent
        disable().unwrap();

        match prev_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

//! Atomic JSON persistence for desktop names/emoji + settings.
//!
//! File: `~/.config/desknamer/config.json` (override with `DESKNAMER_CONFIG`).
//! Writes go through a temp file + atomic rename so a crash never leaves a
//! half-written config. A corrupt file is moved aside and a fresh one started.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::naming::{
    default_name, sanitize_emoji, sanitize_name, MENUBAR_MAX_NAME_LEN,
};

pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "def_poll_ms")]
    pub poll_ms: u64,
    #[serde(default = "def_menubar_max_len")]
    pub menubar_max_len: usize,
    #[serde(default = "def_panel_port")]
    pub panel_port: u16,
    #[serde(default)]
    pub launch_at_login: bool,
}

fn def_poll_ms() -> u64 { 500 }
fn def_menubar_max_len() -> usize { MENUBAR_MAX_NAME_LEN }
fn def_panel_port() -> u16 { 8765 }

impl Default for Settings {
    fn default() -> Self {
        Self { poll_ms: def_poll_ms(), menubar_max_len: def_menubar_max_len(), panel_port: def_panel_port(), launch_at_login: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DesktopEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub emoji: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigFile {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub desktops: HashMap<String, DesktopEntry>,
    #[serde(default)]
    pub settings: Settings,
}

fn one() -> u32 { 1 }

impl Default for ConfigFile {
    fn default() -> Self {
        Self { version: CONFIG_VERSION, desktops: HashMap::new(), settings: Settings::default() }
    }
}

pub fn default_config_path() -> PathBuf {
    if let Ok(env) = std::env::var("DESKNAMER_CONFIG") {
        if !env.is_empty() {
            return PathBuf::from(shellexpand(&env));
        }
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            dirs_home().unwrap_or_else(|| PathBuf::from("."))
        });
    base.join("desknamer").join("config.json")
}

fn shellexpand(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = dirs_home() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    } else if s == "~" {
        if let Some(home) = dirs_home() {
            return home.to_string_lossy().into_owned();
        }
    }
    s.to_string()
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

/// Thread-safe config store. All mutations save immediately (small file).
pub struct ConfigStore {
    path: PathBuf,
    inner: Mutex<ConfigFile>,
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let store = Self { path: path.into(), inner: Mutex::new(ConfigFile::default()) };
        store.load();
        store
    }

    /// Default location (`~/.config/desknamer/config.json`).
    pub fn default_location() -> Self {
        Self::new(default_config_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) {
        let raw = match fs::read_to_string(&self.path) {
            Ok(r) => r,
            Err(_) => return,
        };
        match serde_json::from_str::<ConfigFile>(&raw) {
            Ok(mut data) => {
                // normalize whatever we loaded
                for entry in data.desktops.values_mut() {
                    entry.name = sanitize_name(&entry.name);
                    entry.emoji = sanitize_emoji(&entry.emoji);
                }
                *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = data;
            }
            Err(_) => self.quarantine_corrupt(),
        }
    }

    fn quarantine_corrupt(&self) {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let bad = self.path.with_file_name(format!(
            "{}.corrupt-{}",
            self.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "config.json".into()),
            stamp
        ));
        let _ = fs::rename(&self.path, bad);
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = ConfigFile::default();
    }

    pub fn save(&self) -> std::io::Result<()> {
        let data = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            serde_json::to_string_pretty(&*inner)?
        };
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, format!("{}\n", data))?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    // -- settings ---------------------------------------------------------
    pub fn settings(&self) -> Settings {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).settings.clone()
    }

    pub fn set_launch_at_login(&self, on: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.settings.launch_at_login = on;
        drop(inner);
        let _ = self.save();
    }

    // -- desktop entries ----------------------------------------------------
    pub fn entry(&self, desktop_id: &str) -> DesktopEntry {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .desktops
            .get(desktop_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Stored name, or `Desktop <n+1>` when never renamed.
    pub fn name_for(&self, desktop_id: &str, index: u32) -> String {
        let name = self.entry(desktop_id).name;
        if name.is_empty() { default_name(index) } else { name }
    }

    pub fn emoji_for(&self, desktop_id: &str) -> String {
        self.entry(desktop_id).emoji
    }

    pub fn set_name(&self, desktop_id: &str, name: &str) -> String {
        let clean = sanitize_name(name);
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .desktops
                .entry(desktop_id.to_string())
                .or_default()
                .name = clean.clone();
        }
        let _ = self.save();
        clean
    }

    pub fn set_emoji(&self, desktop_id: &str, emoji: &str) -> String {
        let trimmed = emoji.trim();
        if trimmed.is_empty() {
            // Explicit clear (the panel's "Clear emoji" button).
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner
                    .desktops
                    .entry(desktop_id.to_string())
                    .or_default()
                    .emoji = String::new();
            }
            let _ = self.save();
            return String::new();
        }
        let clean = sanitize_emoji(emoji);
        if clean.is_empty() {
            // Invalid input (e.g. plain ASCII "abc"): keep the previous value.
            return self.entry(desktop_id).emoji;
        }
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .desktops
                .entry(desktop_id.to_string())
                .or_default()
                .emoji = clean.clone();
        }
        let _ = self.save();
        clean
    }

    /// Drop entries for desktop ids that no longer exist. Returns count removed.
    pub fn prune_unknown(&self, known_ids: &std::collections::HashSet<String>) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = inner.desktops.len();
        inner.desktops.retain(|k, _| known_ids.contains(k));
        let removed = before - inner.desktops.len();
        drop(inner);
        if removed > 0 {
            let _ = self.save();
        }
        removed
    }

    pub fn snapshot_file(&self) -> ConfigFile {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_store(name: &str) -> (ConfigStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("desknamer-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        (ConfigStore::new(&path), path)
    }

    #[test]
    fn roundtrip_and_defaults() {
        let (store, path) = tmp_store("roundtrip");
        assert_eq!(store.name_for("d1", 0), "Desktop 1");
        assert_eq!(store.set_name("d1", "  Client   work "), "Client work");
        assert_eq!(store.set_emoji("d1", "🗂️"), "🗂️");
        assert_eq!(store.set_emoji("d1", "abc"), "🗂️"); // invalid input keeps previous
        assert_eq!(store.set_emoji("d1", ""), ""); // explicit clear works
        drop(store);

        let reloaded = ConfigStore::new(&path);
        assert_eq!(reloaded.name_for("d1", 0), "Client work");
        assert_eq!(reloaded.emoji_for("d1"), "");
        // re-set for the persistence check
        assert_eq!(reloaded.set_emoji("d1", "🗂️"), "🗂️");
        let reloaded2 = ConfigStore::new(&path);
        assert_eq!(reloaded2.emoji_for("d1"), "🗂️");
        assert_eq!(reloaded.name_for("never-seen", 3), "Desktop 4");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_file_is_quarantined() {
        let (store, path) = tmp_store("corrupt");
        store.set_name("d1", "Work");
        fs::write(&path, "{not json!!").unwrap();
        let reloaded = ConfigStore::new(&path);
        assert_eq!(reloaded.name_for("d1", 0), "Desktop 1"); // fresh start
        let quarantined: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(quarantined.len(), 1);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn prune_removes_stale_ids() {
        let (store, path) = tmp_store("prune");
        store.set_name("keep", "A");
        store.set_name("gone", "B");
        let known: std::collections::HashSet<String> = ["keep".to_string()].into_iter().collect();
        assert_eq!(store.prune_unknown(&known), 1);
        let reloaded = ConfigStore::new(&path);
        assert_eq!(reloaded.name_for("keep", 0), "A");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn settings_defaults_and_persist() {
        let (store, path) = tmp_store("settings");
        assert_eq!(store.settings().poll_ms, 500);
        assert_eq!(store.settings().panel_port, 8765);
        store.set_launch_at_login(true);
        let reloaded = ConfigStore::new(&path);
        assert!(reloaded.settings().launch_at_login);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}

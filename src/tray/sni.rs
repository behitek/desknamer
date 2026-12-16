//! Linux tray — StatusNotifierItem + com.canonical.dbusmenu over zbus.
//!
//! Implements the freedesktop tray spec by hand (no libappindicator needed):
//! * `org.kde.StatusNotifierItem` at `/StatusNotifierItem` — icon, title,
//!   menu path; `Activate` opens the rename panel.
//! * `com.canonical.dbusmenu` at `/MenuBar` — the menu tree hosts render.
//! * Registers with `org.kde.StatusNotifierWatcher` (KDE, waybar, and the
//!   GNOME AppIndicator extension all implement it) and retries every 5 s so
//!   a tray host that starts later still picks the item up.
//!
//! The menu model → dbusmenu tree conversion is pure and unit-tested; the
//! D-Bus plumbing is exercised by integration tests against a real
//! `dbus-run-session` bus.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use crate::autostart;
use crate::core::app::DeskNamerApp;
use crate::core::model::MenuModel;
use crate::tray::icon::render_tile_icon;

pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const MENU_PATH: &str = "/MenuBar";
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

type MenuProperties = HashMap<String, OwnedValue>;

// ---------------------------------------------------------------------------
// Pure menu model (unit-tested without D-Bus)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Switch(String),
    OpenPanel,
    ToggleAutostart,
    Quit,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DbusItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// Some(active) → rendered as a checkmark (desktops, launch-at-login).
    pub checked: Option<bool>,
    pub action: Action,
}

/// Build the flat dbusmenu tree from a MenuModel + autostart state.
/// Ids: 1..N in menu order (root is 0). Deterministic — tests rely on it.
pub fn build_menu(model: &MenuModel, launch_at_login: bool) -> Vec<DbusItem> {
    let mut items: Vec<DbusItem> = Vec::new();
    let mut next: i32 = 1;
    for section in &model.sections {
        if let Some(disp) = &section.display {
            items.push(DbusItem {
                id: next,
                label: format!("— {} —", disp.name),
                enabled: false,
                separator: false,
                checked: None,
                action: Action::None,
            });
            next += 1;
        }
        for item in &section.items {
            items.push(DbusItem {
                id: next,
                label: item.label.clone(),
                enabled: true,
                separator: false,
                checked: Some(item.active),
                action: Action::Switch(item.desktop_id.clone()),
            });
            next += 1;
        }
    }
    // footer
    items.push(separator(next));
    next += 1;
    items.push(DbusItem {
        id: next,
        label: model.rename_caption.clone(),
        enabled: true,
        separator: false,
        checked: None,
        action: Action::OpenPanel,
    });
    next += 1;
    items.push(DbusItem {
        id: next,
        label: "Launch at Login".to_string(),
        enabled: true,
        separator: false,
        checked: Some(launch_at_login),
        action: Action::ToggleAutostart,
    });
    next += 1;
    items.push(separator(next));
    next += 1;
    items.push(DbusItem {
        id: next,
        label: "Quit DeskNamer".to_string(),
        enabled: true,
        separator: false,
        checked: None,
        action: Action::Quit,
    });
    items
}

fn separator(id: i32) -> DbusItem {
    DbusItem {
        id,
        label: String::new(),
        enabled: false,
        separator: true,
        checked: None,
        action: Action::None,
    }
}

fn prop_str(s: &str) -> OwnedValue {
    // Conversion from an owned primitive cannot fail; expect() documents that.
    OwnedValue::try_from(Value::from(s.to_string())).expect("owned value conversion")
}
fn prop_bool(b: bool) -> OwnedValue {
    OwnedValue::try_from(Value::from(b)).unwrap_or_else(|_| OwnedValue::from(false))
}
fn prop_i32(n: i32) -> OwnedValue {
    OwnedValue::try_from(Value::from(n)).unwrap_or_else(|_| OwnedValue::from(0i32))
}

/// dbusmenu properties for one item (a{sv}).
pub fn item_props(item: &DbusItem) -> MenuProperties {
    let mut props: MenuProperties = HashMap::new();
    props.insert("label".to_string(), prop_str(&item.label));
    props.insert("enabled".to_string(), prop_bool(item.enabled));
    props.insert("visible".to_string(), prop_bool(true));
    if item.separator {
        props.insert("type".to_string(), prop_str("separator"));
    }
    if let Some(checked) = item.checked {
        props.insert("toggle-type".to_string(), prop_str("checkmark"));
        props.insert("toggle-state".to_string(), prop_i32(if checked { 1 } else { 0 }));
    }
    props
}

/// One layout node `(ia{sv}av)` as an owned variant-ready value.
/// Children are wrapped in variants by zvariant when serialised into `av`.
fn layout_node(id: i32, props: MenuProperties, children: Vec<OwnedValue>) -> OwnedValue {
    OwnedValue::try_from(Value::from((id, props, children))).expect("owned value conversion")
}

// ---------------------------------------------------------------------------
// Shared tray state
// ---------------------------------------------------------------------------

pub struct TrayState {
    app: Arc<DeskNamerApp>,
    panel_url: Mutex<Option<String>>,
    quit: Arc<AtomicBool>,
    quit_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>>,
    items: Mutex<Vec<DbusItem>>,
    last_labels: Mutex<HashMap<i32, String>>,
    last_title: Mutex<String>,
    revision: Mutex<u32>,
}

impl TrayState {
    pub fn new(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            app,
            panel_url: Mutex::new(panel_url),
            quit: Arc::new(AtomicBool::new(false)),
            quit_tx: Mutex::new(None),
            items: Mutex::new(Vec::new()),
            last_labels: Mutex::new(HashMap::new()),
            last_title: Mutex::new(String::new()),
            revision: Mutex::new(0),
        })
    }

    pub fn quit_flag(&self) -> Arc<AtomicBool> {
        self.quit.clone()
    }

    /// Called by tray_main so the Quit menu action can wake the loop.
    pub fn set_quit_sender(&self, tx: tokio::sync::mpsc::UnboundedSender<()>) {
        *self.quit_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub fn revision(&self) -> u32 {
        *self.revision.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn items(&self) -> Vec<DbusItem> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Rebuild the menu from the app; returns (changed properties,
    /// layout_changed, new title if any). Emits nothing — the caller does.
    pub fn rebuild(&self) -> (Vec<(i32, MenuProperties)>, bool, Option<String>) {
        let model = self.app.menu_model();
        let launch = self.app.store().settings().launch_at_login;
        let items = build_menu(&model, launch);
        let title = model.menubar_label.clone();

        // diff labels against the previous build
        let mut changed: Vec<(i32, MenuProperties)> = Vec::new();
        let mut last_labels = self.last_labels.lock().unwrap_or_else(|e| e.into_inner());
        let layout_changed: bool;
        {
            let prev_items = self.items.lock().unwrap_or_else(|e| e.into_inner());
            let prev_ids: Vec<i32> = prev_items.iter().map(|i| i.id).collect();
            let new_ids: Vec<i32> = items.iter().map(|i| i.id).collect();
            layout_changed = prev_ids != new_ids;
        }
        for item in &items {
            let prev_label = last_labels.get(&item.id).cloned();
            if prev_label.as_deref() != Some(item.label.as_str()) || layout_changed {
                let mut props: MenuProperties = HashMap::new();
                props.insert("label".to_string(), prop_str(&item.label));
                props.insert("enabled".to_string(), prop_bool(item.enabled));
                if let Some(checked) = item.checked {
                    props.insert("toggle-state".to_string(), prop_i32(if checked { 1 } else { 0 }));
                }
                changed.push((item.id, props));
            }
            last_labels.insert(item.id, item.label.clone());
        }
        // drop labels of items that vanished
        let new_ids: std::collections::HashSet<i32> = items.iter().map(|i| i.id).collect();
        last_labels.retain(|id, _| new_ids.contains(id));

        let mut new_title = None;
        {
            let mut last_title = self.last_title.lock().unwrap_or_else(|e| e.into_inner());
            if *last_title != title {
                *last_title = title.clone();
                new_title = Some(title);
            }
        }
        if !changed.is_empty() || layout_changed {
            let mut rev = self.revision.lock().unwrap_or_else(|e| e.into_inner());
            *rev += 1;
        }
        *self.items.lock().unwrap_or_else(|e| e.into_inner()) = items;
        (changed, layout_changed, new_title)
    }

    fn dispatch(&self, action: &Action) {
        match action {
            Action::Switch(desktop_id) => {
                let _ = self.app.switch(desktop_id);
            }
            Action::OpenPanel => self.open_panel(),
            Action::ToggleAutostart => {
                let current = self.app.store().settings().launch_at_login;
                let _ = autostart::set_enabled(!current);
                self.app.store().set_launch_at_login(!current);
            }
            Action::Quit => {
                self.quit.store(true, Ordering::SeqCst);
                if let Ok(guard) = self.quit_tx.lock() {
                    if let Some(tx) = guard.as_ref() {
                        let _ = tx.send(());
                    }
                }
            }
            Action::None => {}
        }
    }

    fn open_panel(&self) {
        let url = self.panel_url.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(url) = url {
            let _ = std::process::Command::new("xdg-open").arg(&url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
        }
    }
}

// ---------------------------------------------------------------------------
// org.kde.StatusNotifierItem
// ---------------------------------------------------------------------------

struct SniItem {
    state: Arc<TrayState>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl SniItem {
    async fn activate(&self, _x: i32, _y: i32) {
        self.state.open_panel_pub();
    }
    async fn secondary_activate(&self, _x: i32, _y: i32) {}
    async fn context_menu(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &'static str {
        "desknamer"
    }
    #[zbus(property)]
    fn title(&self) -> String {
        self.state.title()
    }
    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }
    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        ""
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        let title = self.state.title();
        let icon = render_tile_icon(&title, 22);
        vec![icon.dbus_pixmap()]
    }
    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        ""
    }
    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }
    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }
    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn menu(&self) -> zbus::zvariant::ObjectPath<'_> {
        zbus::zvariant::ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>, title: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn new_attention_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------------
// com.canonical.dbusmenu
// ---------------------------------------------------------------------------

struct MenuRoot {
    state: Arc<TrayState>,
}

impl MenuRoot {
    fn layout_tree(&self, parent_id: i32, depth: i32) -> (i32, MenuProperties, Vec<OwnedValue>) {
        let items = self.state.items();
        let root_props: MenuProperties = HashMap::new();
        if parent_id == 0 {
            if depth == 0 {
                return (0, root_props, Vec::new());
            }
            let children: Vec<OwnedValue> = items
                .iter()
                .map(|item| layout_node(item.id, item_props(item), Vec::new()))
                .collect();
            return (0, root_props, children);
        }
        match items.iter().find(|i| i.id == parent_id) {
            Some(item) => (item.id, item_props(item), Vec::new()),
            None => (parent_id, HashMap::new(), Vec::new()),
        }
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl MenuRoot {
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, (i32, MenuProperties, Vec<OwnedValue>))> {
        let (id, props, children) = self.layout_tree(parent_id, recursion_depth);
        Ok((self.state.revision(), (id, props, children)))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, MenuProperties)> {
        let items = self.state.items();
        let wanted: Vec<i32> = if ids.is_empty() {
            let mut all = vec![0];
            all.extend(items.iter().map(|i| i.id));
            all
        } else {
            ids
        };
        wanted
            .into_iter()
            .map(|id| {
                if id == 0 {
                    (0, HashMap::new())
                } else {
                    match items.iter().find(|i| i.id == id) {
                        Some(item) => (id, item_props(item)),
                        None => (id, HashMap::new()),
                    }
                }
            })
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        let props = if id == 0 {
            HashMap::new()
        } else {
            self.state
                .items()
                .iter()
                .find(|i| i.id == id)
                .map(item_props)
                .unwrap_or_default()
        };
        props
            .get(&name)
            .cloned()
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no property {} on {}", name, id)))
    }

    async fn event(
        &self,
        id: i32,
        event_id: String,
        _data: OwnedValue,
        _timestamp: u32,
    ) -> zbus::fdo::Result<()> {
        if event_id != "clicked" || id <= 0 {
            return Ok(());
        }
        let items = self.state.items();
        if let Some(item) = items.iter().find(|i| i.id == id) {
            let action = item.action.clone();
            self.state.dispatch_pub(&action);
        }
        Ok(())
    }

    async fn event_group(
        &self,
        events: Vec<(i32, String, OwnedValue, u32)>,
    ) -> zbus::fdo::Result<Vec<i32>> {
        for (id, event_id, _, _) in &events {
            if event_id == "clicked" && *id > 0 {
                let items = self.state.items();
                if let Some(item) = items.iter().find(|i| i.id == *id) {
                    let action = item.action.clone();
                    self.state.dispatch_pub(&action);
                }
            }
        }
        Ok(Vec::new())
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false // menu is always up to date
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }
    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated: Vec<(i32, MenuProperties)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32) -> zbus::Result<()>;
}

// Small pub shims so the interface impls can reach TrayState internals.
impl TrayState {
    fn title(&self) -> String {
        self.last_title.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn open_panel_pub(&self) {
        self.open_panel();
    }
    fn dispatch_pub(&self, action: &Action) {
        self.dispatch(action);
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// An exported tray service (SNI item + dbusmenu) on the session bus.
/// Split out of `run_tray` so integration tests can drive it on a test bus.
pub struct SniService {
    pub connection: zbus::Connection,
    pub state: Arc<TrayState>,
    /// Well-known bus name we own (the identity registered with watchers).
    pub item_name: String,
}

impl SniService {
    /// Rebuild the menu and emit dbusmenu/SNI signals for the changes.
    /// The production loop calls this on app-change notifications; tests
    /// call it manually when they change state directly.
    pub async fn refresh(&self) -> zbus::Result<()> {
        refresh(&self.connection, &self.state).await
    }
}

/// Own a stable, well-known bus name for the item so hosts (and humans) can
/// find it: `org.freedesktop.StatusNotifierItem-<pid>-1`.
async fn own_item_name(connection: &zbus::Connection) -> String {
    let wanted = format!("org.freedesktop.StatusNotifierItem-{}-1", std::process::id());
    let fallback = connection
        .unique_name()
        .map(|n| n.to_string())
        .unwrap_or_else(|| wanted.clone());
    let dbus = match zbus::Proxy::new(
        connection,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    {
        Ok(p) => p,
        Err(_) => return fallback,
    };
    // flags: 0x2 = REPLACE_EXISTING (a crashed previous instance shouldn't
    // block us); reply 1 = primary owner, 4 = already owner.
    let status: zbus::Result<u32> = dbus.call("RequestName", &(wanted.as_str(), 0x2u32)).await;
    match status {
        Ok(1) | Ok(4) => wanted,
        _ => fallback,
    }
}

/// Connect to the session bus, export `/StatusNotifierItem` + `/MenuBar`,
/// and build the initial menu. Does NOT register with a watcher (the caller
/// decides whether to warn/retry).
pub async fn build_service(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> anyhow::Result<SniService> {
    let state = TrayState::new(app.clone(), panel_url);
    let sni = SniItem { state: state.clone() };
    let menu = MenuRoot { state: state.clone() };
    let connection = zbus::connection::Builder::session()
        .map_err(|e| anyhow::anyhow!("session bus: {}", e))?
        .serve_at(ITEM_PATH, sni)
        .map_err(|e| anyhow::anyhow!("serve item: {}", e))?
        .serve_at(MENU_PATH, menu)
        .map_err(|e| anyhow::anyhow!("serve menu: {}", e))?
        .build()
        .await
        .map_err(|e| anyhow::anyhow!("bus connection: {}", e))?;

    let item_name = own_item_name(&connection).await;
    let svc = SniService { connection, state, item_name };
    refresh(&svc.connection, &svc.state).await?;
    Ok(svc)
}

/// Run the tray until the user quits (blocks the calling thread).
pub fn run_tray(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow::anyhow!("tokio runtime: {}", e))?;
    rt.block_on(tray_main(app, panel_url))
}

async fn tray_main(app: Arc<DeskNamerApp>, panel_url: Option<String>) -> anyhow::Result<()> {
    let svc = build_service(app.clone(), panel_url).await?;
    let state = svc.state.clone();
    let connection = svc.connection.clone();
    let item_name = svc.item_name.clone();

    // app changes → wake the tray loop
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    {
        let tx = wake_tx.clone();
        app.on_change(Arc::new(move || {
            let _ = tx.send(());
        }));
    }
    // Quit menu action → wake the tray loop
    let (quit_tx, mut quit_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    state.set_quit_sender(quit_tx);

    if !register_with_watcher(&connection, &item_name).await {
        eprintln!(
            "desknamer: no tray host (StatusNotifierWatcher) on the session bus yet — will keep trying.\n\
             GNOME users: enable the 'AppIndicator and KStatusNotifierItem' extension."
        );
    }

    let quit = state.quit_flag();
    let mut retry_tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            maybe_wake = wake_rx.recv() => {
                if maybe_wake.is_none() { break; }
                if let Err(e) = refresh(&connection, &state).await {
                    eprintln!("desknamer: tray refresh failed: {}", e);
                }
            }
            maybe_quit = quit_rx.recv() => {
                if maybe_quit.is_some() { break; }
            }
            _ = retry_tick.tick() => {
                if !quit.load(Ordering::SeqCst) {
                    // re-register in case the watcher/host restarted
                    let _ = register_with_watcher(&connection, &item_name).await;
                }
            }
            _ = connection.closed() => break,
        }
    }
    app.stop();
    Ok(())
}

/// Rebuild the menu and emit dbusmenu + SNI signals for the changes.
async fn refresh(connection: &zbus::Connection, state: &Arc<TrayState>) -> zbus::Result<()> {
    let (changed, layout_changed, new_title) = state.rebuild();

    if let Some(title) = new_title {
        let emitter = SignalEmitter::new(connection, ITEM_PATH)?;
        SniItem::new_title(&emitter, &title).await?;
        SniItem::new_icon(&emitter).await?;
    }
    let emitter = SignalEmitter::new(connection, MENU_PATH)?;
    if !changed.is_empty() {
        MenuRoot::items_properties_updated(&emitter, changed, Vec::new()).await?;
    }
    if layout_changed {
        MenuRoot::layout_updated(&emitter, state.revision(), 0).await?;
    }
    Ok(())
}

/// Ask the StatusNotifierWatcher to show our item. Returns false when no
/// watcher is present (the caller retries later).
async fn register_with_watcher(connection: &zbus::Connection, item_name: &str) -> bool {
    let result: zbus::Result<()> = async {
        let watcher =
            zbus::Proxy::new(connection, WATCHER, WATCHER_PATH, WATCHER).await?;
        watcher
            .call("RegisterStatusNotifierItem", &item_name)
            .await
    }
    .await;
    result.is_ok()
}

// ---------------------------------------------------------------------------
// Tests (pure parts)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{MenuSection, MenuItemModel};

    fn model_with(two_displays: bool) -> MenuModel {
        let item = |id: &str, label: &str, active: bool| MenuItemModel {
            desktop_id: id.into(),
            label: label.into(),
            name: label.into(),
            emoji: String::new(),
            active,
            window_titles: vec![],
        };
        let mut sections = Vec::new();
        if two_displays {
            sections.push(MenuSection {
                display: Some(crate::core::model::DisplayInfo::new("d1", "Built-in")),
                items: vec![item("sim-d1-0", "📬 Email", true), item("sim-d1-1", "💻 Coding", false)],
            });
            sections.push(MenuSection {
                display: Some(crate::core::model::DisplayInfo::new("d2", "Studio")),
                items: vec![item("sim-d2-0", "🏠 Personal", false)],
            });
        } else {
            sections.push(MenuSection {
                display: None,
                items: vec![item("idx:0", "📬 Email", true), item("idx:1", "💻 Coding", false)],
            });
        }
        MenuModel {
            sections,
            menubar_label: "📬 Email".into(),
            active_desktop_id: Some("sim-d1-0".into()),
            rename_caption: "Rename Spaces…".into(),
        }
    }

    #[test]
    fn menu_ids_are_sequential_and_actions_mapped() {
        let items = build_menu(&model_with(false), false);
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        // desktops(2), separator, rename, autostart, separator, quit = 7
        assert_eq!(labels.len(), 7);
        assert_eq!(labels[0], "📬 Email");
        assert_eq!(labels[1], "💻 Coding");
        assert!(labels[2].is_empty() && items[2].separator);
        assert!(labels[3].contains("Rename"));
        assert_eq!(labels[4], "Launch at Login");
        assert!(items[5].separator);
        assert_eq!(labels[6], "Quit DeskNamer");
        for (pos, item) in items.iter().enumerate() {
            assert_eq!(item.id, pos as i32 + 1);
        }
        assert_eq!(items[0].action, Action::Switch("idx:0".into()));
        assert_eq!(items[0].checked, Some(true));
        assert_eq!(items[3].action, Action::OpenPanel);
        assert_eq!(items[4].action, Action::ToggleAutostart);
        assert_eq!(items[4].checked, Some(false));
        assert_eq!(items[6].action, Action::Quit);
    }

    #[test]
    fn multi_display_menus_get_headers() {
        let items = build_menu(&model_with(true), true);
        assert_eq!(items[0].label, "— Built-in —");
        assert!(!items[0].enabled);
        assert_eq!(items[3].label, "— Studio —");
        // autostart checked state reflected
        let autostart = items.iter().find(|i| i.action == Action::ToggleAutostart).unwrap();
        assert_eq!(autostart.checked, Some(true));
    }

    #[test]
    fn item_props_carry_toggle_state() {
        let items = build_menu(&model_with(false), true);
        let autostart = &items[4];
        let props = item_props(autostart);
        assert_eq!(props.get("toggle-type").map(|v| String::try_from(v.clone()).unwrap()), Some("checkmark".into()));
        let sep = item_props(&items[2]);
        assert_eq!(sep.get("type").map(|v| String::try_from(v.clone()).unwrap()), Some("separator".into()));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `StatusNotifierItem` backend (KDE Plasma, waybar, XFCE, GNOME with the `AppIndicator` extension),
//! built on `ksni`.
//!
//! One D-Bus service per instance. `ksni` (features `blocking` + `async-io`, no tokio) runs each
//! service on its own thread; the core thread only calls [`ksni::blocking::Handle::update`] when the
//! core sends a new snapshot. Menu clicks arrive on the `ksni` thread and go to the core as
//! [`Input::Core`]`(`[`Event::MenuActivated`]`)`. The dbusmenu `AboutToShow` call for the root menu
//! (ksni's `menu_about_to_show`) becomes [`Event::MenuOpened`]; hosts that never send it (some
//! `AppIndicator` versions) simply never trigger `refresh_on = ["open"]`.
//!
//! Once a service runs, one thread checks the session bus every [`BUS_CHECK`]. When the bus is gone
//! (the session ended without signalling gensystray), it sends [`Input::Quit`], so gensystray stops
//! its commands and exits instead of running without a tray, as v2 (a GTK program) did. `ksni`
//! itself never reports a lost connection.
//!
//! The bar text (`show_in_bar`) has no place of its own in the protocol: it is put in front of the
//! title and is the tooltip title (the tooltip text moves to the description).
//!
//! Icons: a file is published as `IconThemePath` = its directory and `IconName` = its stem, so no
//! image is decoded or sent over the bus. Hosts (KDE, waybar, libappindicator) look up unthemed icons
//! only with the extensions `png`, `svg` and `xpm`; any other file is published as an absolute path in
//! `IconName`, which KDE and waybar accept (best effort, not in the specification). A chart is sent
//! as pixels (`IconPixmap`), with no `IconName`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use gensystray_core::{Event, InstanceId, MenuNode, TrayModel};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{StandardItem, SubMenu};
use ksni::{MenuItem, OfflineReason, ToolTip};

use crate::Input;
use crate::icons::{self, Resolved};
use crate::tray::{ClickSink, Tray};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// Returns `true` if `org.kde.StatusNotifierWatcher` has an owner on the session bus.
///
/// Opens a short-lived session-bus connection; returns `false` when there is no session bus.
pub fn host_available() -> bool {
    async_io::block_on(async {
        let Ok(conn) = zbus::Connection::session().await else { return false };
        let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await else { return false };
        let Ok(name) = zbus::names::BusName::try_from(WATCHER) else { return false };
        proxy.name_has_owner(name).await.unwrap_or(false)
    })
}

/// How a host should find the icon: by name, or as pixels (`IconPixmap`, a chart).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct IconRef {
    theme_path: String,
    name: String,
    /// A chart: sent as `IconPixmap`.
    image: Option<Arc<gensystray_core::Image>>,
}

impl IconRef {
    fn new(r: Resolved) -> Self {
        match r {
            Resolved::Theme(name) => Self { theme_path: String::new(), name, image: None },
            Resolved::Image(img) => Self { theme_path: String::new(), name: String::new(), image: Some(img) },
            Resolved::File(p) => {
                let lookup = p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "png" | "svg" | "xpm"));
                match (lookup, p.parent(), p.file_stem().and_then(|s| s.to_str())) {
                    (true, Some(dir), Some(stem)) => {
                        Self { theme_path: path_str(dir), name: stem.to_owned(), image: None }
                    }
                    _ => Self { theme_path: String::new(), name: path_str(&p), image: None },
                }
            }
        }
    }
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// dbusmenu treats `_` as a mnemonic marker; `__` shows one underscore.
fn menu_label(s: &str) -> String {
    s.replace('_', "__")
}

/// The state one `ksni` service reads from.
struct Item {
    instance: InstanceId,
    model: Arc<TrayModel>,
    icon: IconRef,
    clicks: ClickSink,
}

/// The dbusmenu items. Charts are left out: Plasma draws a menu item's image at icon size
/// (16 px), too small for a chart; they need gensystray's own popup. A chart's text stays, as an
/// entry that runs its item, or does nothing.
fn menu_items(nodes: &[MenuNode]) -> Vec<MenuItem<Item>> {
    nodes
        .iter()
        .filter(|n| !matches!(n, MenuNode::Chart(row) if row.text.is_none()))
        .map(|n| match n {
            MenuNode::Action { label, action } => {
                let action = *action;
                StandardItem {
                    label: menu_label(label),
                    activate: Box::new(move |me: &mut Item| {
                        let ev = Event::MenuActivated { instance: me.instance, action };
                        // the core loop is gone only while the program shuts down
                        let _ = me.clicks.send(Input::Core(ev));
                    }),
                    ..Default::default()
                }
                .into()
            }
            MenuNode::Label(label) => {
                StandardItem { label: menu_label(label), enabled: false, ..Default::default() }.into()
            }
            MenuNode::Chart(row) => {
                let action = row.action;
                StandardItem {
                    label: menu_label(row.text.as_deref().unwrap_or_default()),
                    activate: Box::new(move |me: &mut Item| {
                        if let Some(action) = action {
                            let ev = Event::MenuActivated { instance: me.instance, action };
                            // the core loop is gone only while the program shuts down
                            let _ = me.clicks.send(Input::Core(ev));
                        }
                    }),
                    ..Default::default()
                }
                .into()
            }
            MenuNode::Separator => MenuItem::Separator,
            MenuNode::Submenu { label, children } => {
                SubMenu { label: menu_label(label), submenu: menu_items(children), ..Default::default() }.into()
            }
        })
        .collect()
}

impl ksni::Tray for Item {
    // a left click opens the menu (ItemIsMenu = true), as in v2
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        self.model.id.clone()
    }

    fn title(&self) -> String {
        match &self.model.bar_text {
            Some(bar) => format!("{bar} — {}", self.model.title),
            None => self.model.title.clone(),
        }
    }

    fn icon_theme_path(&self) -> String {
        self.icon.theme_path.clone()
    }

    fn icon_name(&self) -> String {
        self.icon.name.clone()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon
            .image
            .iter()
            .map(|img| ksni::Icon {
                width: i32::try_from(img.width).unwrap_or(0),
                height: i32::try_from(img.height).unwrap_or(0),
                data: icons::argb(img),
            })
            .collect()
    }

    fn tool_tip(&self) -> ToolTip {
        tool_tip(&self.model)
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        menu_items(&self.model.menu)
    }

    fn menu_about_to_show(&mut self) {
        // the core loop is gone only while the program shuts down
        let _ = self.clicks.send(Input::Core(Event::MenuOpened { instance: self.instance }));
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        eprintln!("gensystray: tray {}: StatusNotifierWatcher offline ({reason:?}); waiting for it", self.model.id);
        true
    }
}

/// The bar text is the tooltip title when it exists; the tooltip text then becomes the description.
fn tool_tip(m: &TrayModel) -> ToolTip {
    let (title, description) = match (&m.bar_text, &m.tooltip) {
        (Some(b), t) => (b.clone(), t.clone().unwrap_or_default()),
        (None, Some(t)) => (t.clone(), String::new()),
        (None, None) => return ToolTip::default(),
    };
    ToolTip { title, description, ..Default::default() }
}

/// First wait before a failed service start is tried again; it doubles up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// How often the session bus is checked once a service runs; a check that gets no answer in this
/// time fails.
const BUS_CHECK: Duration = Duration::from_secs(5);
/// Failed checks in a row that mean the session bus is gone.
const BUS_FAILURES: u32 = 2;

/// The services, shared with the threads that retry a failed start.
#[derive(Default)]
struct Services {
    running: HashMap<InstanceId, Handle<Item>>,
    /// The session-bus check runs (see [`watch_bus`]).
    bus_watched: bool,
    /// Instances whose service could not start yet, with the newest model for them.
    retrying: HashMap<InstanceId, (Arc<TrayModel>, IconRef)>,
}

fn lock(s: &Mutex<Services>) -> MutexGuard<'_, Services> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Records a started service; the first one starts [`watch_bus`].
fn started(s: &mut Services, instance: InstanceId, h: Handle<Item>, clicks: &ClickSink) {
    s.running.insert(instance, h);
    if !s.bus_watched {
        s.bus_watched = true;
        watch_bus(clicks.clone());
    }
}

/// Checks the session bus every [`BUS_CHECK`] on its own connection, and sends [`Input::Quit`] after
/// [`BUS_FAILURES`] failed checks in a row.
fn watch_bus(clicks: ClickSink) {
    let spawned = std::thread::Builder::new().name("sni-bus".into()).spawn(move || {
        async_io::block_on(async move {
            let Ok(builder) = zbus::connection::Builder::session() else { return };
            let Ok(conn) = builder.method_timeout(BUS_CHECK).build().await else { return };
            let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await else { return };
            let mut failed = 0;
            loop {
                async_io::Timer::after(BUS_CHECK).await;
                if proxy.get_id().await.is_ok() {
                    failed = 0;
                    continue;
                }
                failed += 1;
                if failed >= BUS_FAILURES {
                    eprintln!("gensystray: the session bus is gone (the session ended); exiting");
                    // the receiver is gone only while the program shuts down
                    let _ = clicks.send(Input::Quit);
                    return;
                }
            }
        });
    });
    if let Err(e) = spawned {
        eprintln!("gensystray: cannot watch the session bus ({e}); gensystray keeps running if the session ends");
    }
}

fn start_service(
    instance: InstanceId,
    model: Arc<TrayModel>,
    icon: IconRef,
    clicks: ClickSink,
) -> Result<Handle<Item>, String> {
    let item = Item { instance, model, icon, clicks };
    // with assume_sni_available the service waits for a watcher that starts later
    // (plasmashell restart, tray started before the panel)
    item.assume_sni_available(true).spawn().map_err(|e| e.to_string())
}

/// `StatusNotifierItem` tray backend: one `ksni` service per instance. A service that cannot start
/// (no session bus yet, early in a login) is retried in the background until it starts or the
/// instance is removed, so a menu that never changes still appears.
pub struct SniTray {
    clicks: ClickSink,
    services: Arc<Mutex<Services>>,
}

impl std::fmt::Debug for SniTray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = lock(&self.services);
        f.debug_struct("SniTray").field("instances", &s.running.keys().collect::<Vec<_>>()).finish_non_exhaustive()
    }
}

impl SniTray {
    /// Creates the backend. No D-Bus connection is opened until the first [`Tray::show`].
    pub fn new(clicks: ClickSink) -> Self {
        Self { clicks, services: Arc::default() }
    }

    /// Retries the start of `instance` with a growing wait, on a thread.
    fn retry(&self, instance: InstanceId) {
        let (services, clicks) = (Arc::clone(&self.services), self.clicks.clone());
        // the default stack: a start connects to the bus and runs ksni's set-up, which overflowed
        // 64 KiB and aborted gensystray (found with a real Plasma tray)
        let spawned = std::thread::Builder::new().name("sni-retry".into()).spawn(move || {
            let mut wait = RETRY_FIRST;
            loop {
                std::thread::sleep(wait);
                let Some((model, icon)) = lock(&services).retrying.get(&instance).cloned() else { return };
                match start_service(instance, Arc::clone(&model), icon, clicks.clone()) {
                    Ok(h) => {
                        let mut s = lock(&services);
                        let Some((newest, icon)) = s.retrying.remove(&instance) else {
                            // removed meanwhile
                            drop(s);
                            h.shutdown().wait();
                            return;
                        };
                        if !Arc::ptr_eq(&newest, &model) {
                            h.update(|it| {
                                it.model = newest;
                                it.icon = icon;
                            });
                        }
                        eprintln!("gensystray: tray {}: StatusNotifierItem started", instance.0);
                        started(&mut s, instance, h, &clicks);
                        return;
                    }
                    Err(_) => wait = (wait * 2).min(RETRY_MAX),
                }
            }
        });
        if let Err(e) = spawned {
            // no thread retries: forget the instance, so the next `show` tries again
            lock(&self.services).retrying.remove(&instance);
            eprintln!("gensystray: tray {}: cannot retry StatusNotifierItem: {e}", instance.0);
        }
    }
}

impl Tray for SniTray {
    fn show(&mut self, instance: InstanceId, model: Arc<TrayModel>) {
        let icon = IconRef::new(icons::resolve(&model.icon));
        {
            let mut s = lock(&self.services);
            if let Some(pending) = s.retrying.get_mut(&instance) {
                // a retry thread is running: it starts the service with this model
                *pending = (model, icon);
                return;
            }
            if let Some(h) = s.running.get(&instance) {
                let updated = h.update(|it| {
                    it.model = Arc::clone(&model);
                    it.icon = icon.clone();
                });
                if updated.is_some() {
                    return;
                }
                // the service stopped (bus connection lost): start a new one below
                s.running.remove(&instance);
            }
        }
        match start_service(instance, Arc::clone(&model), icon.clone(), self.clicks.clone()) {
            Ok(h) => started(&mut lock(&self.services), instance, h, &self.clicks),
            Err(e) => {
                eprintln!("gensystray: tray {}: cannot start StatusNotifierItem ({e}); retrying", instance.0);
                lock(&self.services).retrying.insert(instance, (model, icon));
                self.retry(instance);
            }
        }
    }

    fn remove(&mut self, instance: InstanceId) {
        let h = {
            let mut s = lock(&self.services);
            s.retrying.remove(&instance);
            s.running.remove(&instance)
        };
        if let Some(h) = h {
            h.shutdown().wait();
        }
    }
}

impl Drop for SniTray {
    fn drop(&mut self) {
        let handles: Vec<Handle<Item>> = {
            let mut s = lock(&self.services);
            s.retrying.clear();
            s.running.drain().map(|(_, h)| h).collect()
        };
        for h in handles {
            h.shutdown().wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn png_file_becomes_theme_path_and_stem() {
        let r = IconRef::new(Resolved::File(PathBuf::from("/opt/icons/my.icon.png")));
        assert_eq!(r, IconRef { theme_path: "/opt/icons".into(), name: "my.icon".into(), image: None });
    }

    #[test]
    fn other_file_types_are_sent_as_absolute_paths() {
        let r = IconRef::new(Resolved::File(PathBuf::from("/opt/icons/a.jpg")));
        assert_eq!(r, IconRef { theme_path: String::new(), name: "/opt/icons/a.jpg".into(), image: None });
    }

    #[test]
    fn bar_text_leads_the_tooltip() {
        let mut m = TrayModel {
            id: "x".into(),
            title: "T".into(),
            icon: gensystray_core::Icon::Default,
            tooltip: Some("Tools".into()),
            bar_text: Some("42%".into()),
            menu: Vec::new(),
        };
        let t = tool_tip(&m);
        assert_eq!((t.title.as_str(), t.description.as_str()), ("42%", "Tools"));
        m.bar_text = None;
        let t = tool_tip(&m);
        assert_eq!((t.title.as_str(), t.description.as_str()), ("Tools", ""));
    }

    #[test]
    fn underscores_are_not_mnemonics() {
        assert_eq!(menu_label("a_b"), "a__b");
    }
}

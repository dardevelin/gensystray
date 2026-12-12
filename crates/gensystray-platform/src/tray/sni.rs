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
//! The bar text (`show_in_bar`) has no place of its own in the protocol: it is put in front of the
//! title and is the tooltip title (the tooltip text moves to the description).
//!
//! Icons: a file is published as `IconThemePath` = its directory and `IconName` = its stem, so no
//! image is decoded or sent over the bus. Hosts (KDE, waybar, libappindicator) look up unthemed icons
//! only with the extensions `png`, `svg` and `xpm`; any other file is published as an absolute path in
//! `IconName`, which KDE and waybar accept (best effort, not in the specification).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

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

/// How a host should find the icon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct IconRef {
    theme_path: String,
    name: String,
}

impl IconRef {
    fn new(r: Resolved) -> Self {
        match r {
            Resolved::Theme(name) => Self { theme_path: String::new(), name },
            Resolved::File(p) => {
                let lookup = p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "png" | "svg" | "xpm"));
                match (lookup, p.parent(), p.file_stem().and_then(|s| s.to_str())) {
                    (true, Some(dir), Some(stem)) => Self { theme_path: path_str(dir), name: stem.to_owned() },
                    _ => Self { theme_path: String::new(), name: path_str(&p) },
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

fn menu_items(nodes: &[MenuNode]) -> Vec<MenuItem<Item>> {
    nodes
        .iter()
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

/// `StatusNotifierItem` tray backend: one `ksni` service per instance.
pub struct SniTray {
    clicks: ClickSink,
    trays: HashMap<InstanceId, Handle<Item>>,
}

impl std::fmt::Debug for SniTray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SniTray").field("instances", &self.trays.keys().collect::<Vec<_>>()).finish_non_exhaustive()
    }
}

impl SniTray {
    /// Creates the backend. No D-Bus connection is opened until the first [`Tray::show`].
    pub fn new(clicks: ClickSink) -> Self {
        Self { clicks, trays: HashMap::new() }
    }
}

impl Tray for SniTray {
    fn show(&mut self, instance: InstanceId, model: Arc<TrayModel>) {
        let icon = IconRef::new(icons::resolve(&model.icon));
        if let Some(h) = self.trays.get(&instance) {
            let updated = h.update(|it| {
                it.model = Arc::clone(&model);
                it.icon = icon.clone();
            });
            if updated.is_some() {
                return;
            }
            // the service stopped (bus connection lost): start a new one below
            self.trays.remove(&instance);
        }
        let item = Item { instance, model, icon, clicks: self.clicks.clone() };
        // with assume_sni_available the service waits for a watcher that starts later
        // (plasmashell restart, tray started before the panel)
        match item.assume_sni_available(true).spawn() {
            Ok(h) => {
                self.trays.insert(instance, h);
            }
            Err(e) => eprintln!("gensystray: tray {}: cannot start StatusNotifierItem: {e}", instance.0),
        }
    }

    fn remove(&mut self, instance: InstanceId) {
        if let Some(h) = self.trays.remove(&instance) {
            h.shutdown().wait();
        }
    }
}

impl Drop for SniTray {
    fn drop(&mut self) {
        for (_, h) in self.trays.drain() {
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
        assert_eq!(r, IconRef { theme_path: "/opt/icons".into(), name: "my.icon".into() });
    }

    #[test]
    fn other_file_types_are_sent_as_absolute_paths() {
        let r = IconRef::new(Resolved::File(PathBuf::from("/opt/icons/a.jpg")));
        assert_eq!(r, IconRef { theme_path: String::new(), name: "/opt/icons/a.jpg".into() });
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

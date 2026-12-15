// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Helper state and the signal handlers' logic (safe code). Everything runs on the GTK main thread.

use std::cell::RefCell;
use std::io::{Read, Write};

use gensystray_core::proto::{Decoder, encode_activate, encode_opened};
use gensystray_core::{ActionId, Icon, MenuNode, TrayModel};

use crate::gtk::{self, Menu, Pixbuf, StatusIcon};

/// A line longer than this is a protocol error; the partial line is dropped.
const MAX_LINE: usize = 1 << 20;
/// Larger than the 8 KiB `Stdin` buffer, so every read goes straight to fd 0 and nothing stays
/// buffered behind the poll watch.
const READ_CHUNK: usize = 64 * 1024;

#[derive(Default)]
struct App {
    icon: Option<StatusIcon>,
    /// Image file shown now; reloaded at the tray's size on `size-changed`.
    icon_file: Option<String>,
    /// The last committed snapshot.
    model: Option<TrayModel>,
    /// Built on popup from `model`.
    menu: Option<Menu>,
    /// `menu` no longer has the structure of `model`; rebuild it on the next popup.
    stale: bool,
    /// Action ids of `menu` items, by pre-order action index.
    actions: Vec<ActionId>,
    decoder: Decoder,
    partial: Vec<u8>,
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App::default());
}

/// Runs `f` on the state, unless a handler is already using it (GTK re-entered us).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| {
        let Ok(mut app) = a.try_borrow_mut() else {
            eprintln!("gensystray-xembed: re-entrant GTK callback ignored");
            return None;
        };
        Some(f(&mut app))
    })
}

/// Same kinds in the same places, labels ignored.
fn same_shape(a: &[MenuNode], b: &[MenuNode]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (MenuNode::Action { .. }, MenuNode::Action { .. })
            | (MenuNode::Label(_), MenuNode::Label(_))
            | (MenuNode::Separator, MenuNode::Separator) => true,
            (MenuNode::Chart(x), MenuNode::Chart(y)) => {
                // the same widgets: text, scale and window in the same places, the same titles
                let shape = |r: &gensystray_core::ChartRow| {
                    let a = r.axes.as_ref();
                    (
                        r.text.is_some(),
                        r.below,
                        r.action.is_some(),
                        a.map(|a| (a.y.is_some(), a.x.is_some(), a.x_title.clone(), a.y_title.clone())),
                    )
                };
                shape(x) == shape(y)
            }
            (MenuNode::Submenu { children: x, .. }, MenuNode::Submenu { children: y, .. }) => same_shape(x, y),
            _ => false,
        })
}

/// Labels in the pre-order used by [`Menu`].
fn labels<'a>(nodes: &'a [MenuNode], out: &mut Vec<&'a str>) {
    for n in nodes {
        match n {
            MenuNode::Action { label, .. } | MenuNode::Label(label) => out.push(label),
            MenuNode::Submenu { label, children } => {
                out.push(label);
                labels(children, out);
            }
            MenuNode::Separator | MenuNode::Chart(_) => {}
        }
    }
}

/// Charts in pre-order, the indices [`Menu::set_chart`] takes.
fn charts<'a>(nodes: &'a [MenuNode], out: &mut Vec<&'a gensystray_core::ChartRow>) {
    for n in nodes {
        match n {
            MenuNode::Chart(row) => out.push(row),
            MenuNode::Submenu { children, .. } => charts(children, out),
            MenuNode::Action { .. } | MenuNode::Label(_) | MenuNode::Separator => {}
        }
    }
}

/// Action ids in pre-order, the indices [`Menu`] reports.
fn actions(nodes: &[MenuNode], out: &mut Vec<ActionId>) {
    for n in nodes {
        match n {
            MenuNode::Action { action, .. } => out.push(*action),
            MenuNode::Chart(row) => out.extend(row.action),
            MenuNode::Submenu { children, .. } => actions(children, out),
            MenuNode::Label(_) | MenuNode::Separator => {}
        }
    }
}

impl App {
    fn feed(&mut self, bytes: &[u8]) {
        self.partial.extend_from_slice(bytes);
        let mut latest = None;
        let mut start = 0;
        while let Some(n) = self.partial[start..].iter().position(|&b| b'\n' == b) {
            let line = String::from_utf8_lossy(&self.partial[start..start + n]);
            if let Some(m) = self.decoder.line(&line) {
                latest = Some(m);
            }
            start += n + 1;
        }
        self.partial.drain(..start);
        if self.partial.len() > MAX_LINE {
            eprintln!("gensystray-xembed: protocol line over {MAX_LINE} bytes dropped");
            self.partial.clear();
        }
        // several snapshots in one read: only the last one matters
        if let Some(m) = latest {
            self.apply(m);
        }
    }

    fn apply(&mut self, m: TrayModel) {
        if self.icon.is_none() {
            self.icon = StatusIcon::new();
        }
        let Some(icon) = self.icon.as_ref() else {
            eprintln!("gensystray-xembed: cannot create the status icon");
            gtk::quit();
            return;
        };
        let old = self.model.as_ref();
        if old.is_none_or(|o| o.icon != m.icon) {
            self.icon_file = set_icon(icon, &m.icon);
        }
        if old.is_none_or(|o| o.title != m.title) {
            icon.set_title(&m.title);
        }
        if old.is_none_or(|o| o.tooltip != m.tooltip || o.bar_text != m.bar_text) {
            icon.set_tooltip(tooltip_text(&m).as_deref());
        }
        match (&self.menu, old) {
            (Some(menu), Some(o)) if !self.stale && same_shape(&o.menu, &m.menu) => {
                let (mut was, mut now) = (Vec::new(), Vec::new());
                labels(&o.menu, &mut was);
                labels(&m.menu, &mut now);
                for (i, (a, b)) in was.iter().zip(&now).enumerate() {
                    if a != b {
                        menu.set_label(i, b);
                    }
                }
                // charts redraw in place, also while the menu is open
                let (mut was, mut now) = (Vec::new(), Vec::new());
                charts(&o.menu, &mut was);
                charts(&m.menu, &mut now);
                for (i, (a, b)) in was.iter().zip(&now).enumerate() {
                    if a != b {
                        menu.set_chart(i, b);
                    }
                }
                self.actions.clear();
                actions(&m.menu, &mut self.actions);
            }
            // keep an open menu (and its actions) until it closes; rebuild on the next popup
            (Some(menu), _) if menu.is_open() => self.stale = true,
            _ => self.menu = None,
        }
        self.model = Some(m);
    }

    fn popup(&mut self, button: u32, time: u32) {
        let (Some(icon), Some(model)) = (self.icon.as_ref(), self.model.as_ref()) else { return };
        if model.menu.is_empty() {
            return;
        }
        if self.stale || self.menu.is_none() {
            self.menu = None;
            self.menu = Menu::build(&model.menu);
            self.actions.clear();
            actions(&model.menu, &mut self.actions);
            self.stale = false;
        }
        if let Some(menu) = &self.menu {
            menu.popup(icon, button, time);
            report(encode_opened());
        }
    }
}

/// The bar text (`show_in_bar`) is the first tooltip line: an `XEmbed` icon has no room for text.
fn tooltip_text(m: &TrayModel) -> Option<String> {
    match (&m.bar_text, &m.tooltip) {
        (Some(b), Some(t)) => Some(format!("{b}\n{t}")),
        (Some(one), None) | (None, Some(one)) => Some(one.clone()),
        (None, None) => None,
    }
}

/// Writes one message to the daemon; quits when the daemon is gone.
fn report(msg: &str) {
    let mut out = std::io::stdout().lock();
    if out.write_all(msg.as_bytes()).and_then(|()| out.flush()).is_err() {
        gtk::quit();
    }
}

/// Shows `spec`; returns the file to reload on `size-changed`, if it is a file.
fn set_icon(icon: &StatusIcon, spec: &Icon) -> Option<String> {
    let file = match spec {
        Icon::File(p) | Icon::Error(Some(p)) => p,
        Icon::Theme(n) => {
            icon.set_icon_name(n);
            return None;
        }
        Icon::Default => {
            icon.set_icon_name("application-x-executable");
            return None;
        }
        Icon::Error(None) => {
            icon.set_icon_name("dialog-error");
            return None;
        }
        // a chart: a template gets the tint every Linux tray uses
        Icon::Image(img) => {
            match Pixbuf::from_rgba(img.width, img.height, &img.tinted(gensystray_core::Image::TEMPLATE_TINT)) {
                Some(pb) => icon.set_pixbuf(&pb),
                None => icon.set_icon_name("application-x-executable"),
            }
            return None;
        }
    };
    let size = icon.size();
    match (size > 0).then(|| Pixbuf::load(file, size)).flatten() {
        Some(pb) => icon.set_pixbuf(&pb),
        None => icon.set_file(file),
    }
    Some(file.clone())
}

/// fd 0 is readable or closed. Returns `false` to remove the watch (and the loop quits).
pub fn on_stdin(ready: bool) -> bool {
    if !ready {
        return true;
    }
    let mut buf = vec![0u8; READ_CHUNK];
    match std::io::stdin().read(&mut buf) {
        Ok(0) => {
            gtk::quit();
            false
        }
        Ok(n) => {
            with_app(|app| app.feed(&buf[..n]));
            true
        }
        Err(e) if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock) => true,
        Err(e) => {
            eprintln!("gensystray-xembed: stdin: {e}");
            gtk::quit();
            false
        }
    }
}

/// Left click (`activate`, button 1) or the context-menu click: both open the menu.
pub fn on_popup(button: u32, time: u32) {
    with_app(|app| app.popup(button, time));
}

/// The tray gave the icon a new size: reload a file icon at that size instead of scaling.
pub fn on_size_changed(size: i32) -> bool {
    with_app(|app| {
        let (Some(icon), Some(file)) = (app.icon.as_ref(), app.icon_file.as_ref()) else { return false };
        let Some(pb) = Pixbuf::load(file, size) else { return false };
        icon.set_pixbuf(&pb);
        true
    })
    .unwrap_or(false)
}

/// A menu item was clicked: report it to the daemon.
pub fn on_item(idx: usize) {
    let Some(Some(action)) = with_app(|app| app.actions.get(idx).copied()) else { return };
    report(&encode_activate(action));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(label: &str, idx: u32) -> MenuNode {
        MenuNode::Action { label: label.into(), action: ActionId { generation: 1, idx } }
    }

    #[test]
    fn label_changes_keep_the_shape() {
        let a = vec![act("a", 0), MenuNode::Submenu { label: "s".into(), children: vec![act("b", 1)] }];
        let b = vec![act("A", 0), MenuNode::Submenu { label: "S".into(), children: vec![act("B", 1)] }];
        assert!(same_shape(&a, &b));
    }

    #[test]
    fn kind_changes_break_the_shape() {
        assert!(!same_shape(&[act("a", 0)], &[MenuNode::Label("a".into())]));
        assert!(!same_shape(&[act("a", 0)], &[act("a", 0), MenuNode::Separator]));
    }

    #[test]
    fn bar_text_is_the_first_tooltip_line() {
        let mut m = TrayModel {
            id: String::new(),
            title: String::new(),
            icon: Icon::Default,
            tooltip: Some("Tools".into()),
            bar_text: Some("42%".into()),
            menu: Vec::new(),
        };
        assert_eq!(tooltip_text(&m).as_deref(), Some("42%\nTools"));
        m.tooltip = None;
        assert_eq!(tooltip_text(&m).as_deref(), Some("42%"));
        m.bar_text = None;
        assert_eq!(tooltip_text(&m), None);
    }

    #[test]
    fn labels_and_actions_are_in_pre_order() {
        let m = vec![
            act("a", 0),
            MenuNode::Separator,
            MenuNode::Submenu { label: "s".into(), children: vec![act("b", 1)] },
        ];
        let mut l = Vec::new();
        labels(&m, &mut l);
        assert_eq!(l, ["a", "s", "b"]);
        let mut ids = Vec::new();
        actions(&m, &mut ids);
        assert_eq!(ids.iter().map(|a| a.idx).collect::<Vec<_>>(), [0, 1]);
    }
}

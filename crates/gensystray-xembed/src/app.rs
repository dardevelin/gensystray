// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Helper state and the signal handlers' logic (safe code). Everything runs on the GTK main thread.

use std::cell::RefCell;
use std::io::{Read, Write};

use gensystray_core::proto::{Decoder, Lines, MAX_LINE, decode_popup, encode_activate, encode_opened};
use gensystray_core::{ActionId, Icon, MenuChange, MenuNode, TrayModel, menu_change};

use crate::gtk::{self, Anchor, Edge, Menu, Pixbuf, StatusIcon};

/// Larger than the 8 KiB `Stdin` buffer, so every read goes straight to fd 0 and nothing stays
/// buffered behind the poll watch.
const READ_CHUNK: usize = 64 * 1024;

#[derive(Default)]
struct App {
    /// `--popup`: no icon of its own; the menu opens where the daemon says (a click on a
    /// `StatusNotifierItem` tray).
    popup_mode: bool,
    /// Where the popup's menu opens from; made on the first popup.
    anchor: Option<Anchor>,
    /// A popup waiting for the Wayland anchor to be on screen: the point and the edge.
    pending: Option<(i32, i32, Edge)>,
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
    lines: Lines,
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
        let (lines, dropped) = self.lines.feed(bytes);
        if dropped {
            eprintln!("gensystray-xembed: protocol line over {MAX_LINE} bytes dropped");
        }
        let mut latest = None;
        for line in lines {
            if let Some((x, y)) = decode_popup(&line) {
                // the menu shows the snapshot sent before the request
                if let Some(m) = latest.take() {
                    self.apply(m);
                }
                self.popup_at(x, y);
            } else if let Some(m) = self.decoder.line(&line) {
                latest = Some(m);
            }
        }
        // several snapshots in one read: only the last one matters
        if let Some(m) = latest {
            self.apply(m);
        }
    }

    fn apply(&mut self, m: TrayModel) {
        if self.popup_mode {
            self.update_menu(m);
            return;
        }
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
        self.update_menu(m);
    }

    /// Updates the menu in place when only texts and charts changed, else rebuilds it on the next
    /// popup; stores the snapshot.
    fn update_menu(&mut self, m: TrayModel) {
        let old = self.model.as_ref();
        match (&self.menu, old) {
            // the actions are refreshed below: only the entries must stay
            (Some(menu), Some(o)) if !self.stale && menu_change(&o.menu, &m.menu) != MenuChange::Structure => {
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

    /// Builds the menu when it is missing or no longer matches the snapshot. `false` when there is
    /// nothing to show.
    fn ready_menu(&mut self) -> bool {
        let Some(model) = self.model.as_ref() else { return false };
        if model.menu.is_empty() {
            return false;
        }
        if self.stale || self.menu.is_none() {
            self.menu = None;
            self.menu = Menu::build(&model.menu);
            self.actions.clear();
            actions(&model.menu, &mut self.actions);
            self.stale = false;
        }
        self.menu.is_some()
    }

    fn popup(&mut self, button: u32, time: u32) {
        if self.icon.is_none() || !self.ready_menu() {
            return;
        }
        if let (Some(icon), Some(menu)) = (&self.icon, &self.menu) {
            menu.popup(icon, button, time);
            report(encode_opened());
        }
    }

    /// `--popup`: opens the menu at the clicked point. On X11 it opens there; on Wayland it opens
    /// from a surface at that point, against the nearer of the top and bottom edges, once that
    /// surface is on screen.
    fn popup_at(&mut self, x: i32, y: i32) {
        if !self.popup_mode || self.menu.as_ref().is_some_and(Menu::is_open) || !self.ready_menu() {
            return;
        }
        if self.anchor.is_none() {
            self.anchor = Anchor::new();
        }
        let Some(anchor) = &self.anchor else {
            eprintln!("gensystray-xembed: cannot place a menu on this display (Wayland without gtk-layer-shell)");
            return;
        };
        let (screen, work) = gtk::monitor_at(x, y).unwrap_or_default();
        let (edge, left) = place(x, y, (screen.x, screen.y, screen.width, screen.height));
        if anchor.waits_for_map() {
            self.pending = Some((x, y, edge));
            anchor.place(edge, left);
        } else if let Some(menu) = &self.menu {
            let y = against_panel(y, edge, (work.y, work.height));
            menu.popup_at(anchor, x, y, edge);
            report(encode_opened());
        }
    }

    fn anchor_mapped(&mut self) {
        let Some(anchor) = &self.anchor else { return };
        if self.menu.as_ref().is_some_and(Menu::is_open) {
            return;
        }
        if let (Some((x, y, edge)), Some(menu)) = (self.pending.take(), &self.menu) {
            menu.popup_at(anchor, x, y, edge);
            if menu.is_open() {
                report(encode_opened());
                return;
            }
        }
        // no menu came up: the surface, which has the keyboard while it shows, must not stay
        eprintln!("gensystray-xembed: the menu did not open; hiding its surface");
        anchor.hide();
    }

    fn menu_closed(&mut self) {
        if let Some(a) = &self.anchor {
            a.hide();
            // on Wayland the menu belonged to the surface just hidden: build a new one next time
            if a.waits_for_map() {
                self.stale = true;
            }
        }
    }
}

/// Where the popup opens for a click at `x`, `y` on a monitor (`x`, `y`, width, height): against
/// the nearer of its top and bottom edges (a panel is there), at the click's distance from its
/// left. A tray that gives no point (`0 0`) gets the top right corner.
fn place(x: i32, y: i32, (mx, my, mw, mh): (i32, i32, i32, i32)) -> (Edge, i32) {
    if 0 == x && 0 == y {
        return (Edge::Top, (mw - 1).max(0));
    }
    // the point comes from a D-Bus caller (`Activate(x, y)`): any i32, so no step may overflow
    let edge = if y.saturating_sub(my) > mh / 2 { Edge::Bottom } else { Edge::Top };
    (edge, x.saturating_sub(mx).clamp(0, mw.saturating_sub(1).max(0)))
}

/// X11: the height at which the menu opens, so that it sits against the panel the click came from
/// instead of over it: the work area's bottom (`edge` bottom) or top, when the click is outside it.
fn against_panel(y: i32, edge: Edge, (top, height): (i32, i32)) -> i32 {
    if height <= 0 {
        return y;
    }
    match edge {
        Edge::Bottom => y.min(top.saturating_add(height)),
        _ => y.max(top),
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

/// A key was pressed in the menu `shell` (its address): the entry it runs, if any. The caller
/// activates it after this returns, outside the state's borrow.
pub fn menu_key(shell: usize, key: char) -> Option<gtk::KeyTarget> {
    with_app(|app| app.menu.as_ref().and_then(|m| m.key_target(shell, key))).flatten()
}

/// Starts the helper as `--popup`: no icon; menus open on `popup` requests.
pub fn set_popup_mode() {
    with_app(|app| app.popup_mode = true);
}

/// The Wayland anchor surface is on screen: open the waiting popup from it.
pub fn on_anchor_mapped() {
    with_app(App::anchor_mapped);
}

/// The menu closed (an item was chosen, or a click outside it, or Escape).
pub fn on_menu_closed() {
    with_app(App::menu_closed);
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

    fn act(label: &str, idx: u64) -> MenuNode {
        MenuNode::Action { label: label.into(), action: ActionId { generation: 1, idx }, key: None }
    }

    #[test]
    fn popups_open_against_the_nearer_edge() {
        let screen = (0, 0, 1280, 900);
        assert_eq!(place(1200, 10, screen), (Edge::Top, 1200));
        assert_eq!(place(1200, 880, screen), (Edge::Bottom, 1200));
        // a second monitor at the right
        assert_eq!(place(1300, 10, (1280, 0, 1920, 1080)), (Edge::Top, 20));
        assert_eq!(place(5000, 10, screen), (Edge::Top, 1279));
        // no point given: the top right corner
        assert_eq!(place(0, 0, screen), (Edge::Top, 1279));
        // the 2026-12-15 review: `Activate(i32::MIN, ...)` from any program on the bus overflowed
        // (a panic in a debug build)
        assert_eq!(place(i32::MIN, 10, (1280, 0, 1920, 1080)), (Edge::Top, 0));
        assert_eq!(place(i32::MAX, i32::MIN, (1280, 500, 1920, 1080)), (Edge::Top, 1919));
        assert_eq!(place(10, i32::MAX, (-1280, -500, 1920, 1080)), (Edge::Bottom, 1290));
        assert_eq!(against_panel(i32::MAX, Edge::Bottom, (i32::MAX, 10)), i32::MAX);
    }

    #[test]
    fn x11_menus_sit_against_the_panel() {
        // a 60 px panel at the bottom of a 720 px screen; the click is inside it
        assert_eq!(against_panel(690, Edge::Bottom, (0, 660)), 660);
        // a 30 px panel at the top
        assert_eq!(against_panel(12, Edge::Top, (30, 690)), 30);
        // a click inside the work area (a floating panel) stays where it is
        assert_eq!(against_panel(400, Edge::Top, (30, 690)), 400);
        // no work area known
        assert_eq!(against_panel(690, Edge::Bottom, (0, 0)), 690);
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

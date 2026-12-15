// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Tray backends (Graphen endpoints). Each one turns [`TrayModel`] snapshots into native widgets and
//! reports clicks as [`Input::Core`]`(`[`Event::MenuActivated`]`)`.
//!
//! | backend | where | how |
//! |---|---|---|
//! | `sni` | Linux: KDE, waybar, XFCE, GNOME + AppIndicator | StatusNotifierItem over D-Bus (ksni) |
//! | `xembed` | Linux: i3bar, polybar | the helper program `gensystray-xembed` (GTK3), pipe protocol |
//! | `macos` | macOS | AppKit `NSStatusItem` (objc2), on the main thread |
//! | `log` | anywhere | prints changed snapshots to stderr as a tree; for tests and headless runs |

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use gensystray_core::{ActionId, Icon, InstanceId, MenuNode, TrayModel};

use crate::Input;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
pub mod sni;
#[cfg(target_os = "linux")]
pub mod xembed;

/// A tray backend. Called only from the core thread.
pub trait Tray {
    /// Creates the tray of `instance` on first call; updates it afterwards.
    fn show(&mut self, instance: InstanceId, model: Arc<TrayModel>);
    /// Removes the tray of `instance`.
    fn remove(&mut self, instance: InstanceId);
}

/// Headless backend: prints each changed snapshot as a readable tree on stderr. Clicks come from the
/// binary's stdin commands (`--backend log`), not from here.
#[derive(Debug, Default)]
pub struct LogTray {
    shown: HashMap<InstanceId, Arc<TrayModel>>,
}

impl Tray for LogTray {
    fn show(&mut self, instance: InstanceId, model: Arc<TrayModel>) {
        if self.shown.get(&instance).is_some_and(|old| **old == *model) {
            return;
        }
        eprint!("{}", render_tree(&model));
        self.shown.insert(instance, model);
    }

    fn remove(&mut self, instance: InstanceId) {
        if let Some(m) = self.shown.remove(&instance) {
            eprintln!("[tray {}] removed", m.id);
        }
    }
}

/// Renders a snapshot for people:
///
/// ```text
/// [tray gensystray] icon=default tooltip="Tools" bar="42%"
///   Deploy
///   ── Notes ──
///   Notes ▸
///     todo.md
///   (disabled) ⚠ 2 config warnings
///   Exit
/// ```
///
/// A separator followed by a label is one labelled header (`── label ──`).
pub fn render_tree(m: &TrayModel) -> String {
    fn nodes(out: &mut String, ns: &[MenuNode], depth: usize) {
        let pad = "  ".repeat(depth + 1);
        let mut it = ns.iter().peekable();
        while let Some(n) = it.next() {
            match n {
                MenuNode::Action { label, key: None, .. } => {
                    let _ = writeln!(out, "{pad}{label}");
                }
                MenuNode::Action { label, key: Some(k), .. } => {
                    let _ = writeln!(out, "{pad}{label}  [{k}]");
                }
                MenuNode::Separator => {
                    if let Some(MenuNode::Label(l)) = it.peek() {
                        let _ = writeln!(out, "{pad}── {l} ──");
                        it.next();
                    } else {
                        let _ = writeln!(out, "{pad}──────");
                    }
                }
                MenuNode::Label(l) => {
                    let _ = writeln!(out, "{pad}(disabled) {l}");
                }
                MenuNode::Chart(row) => {
                    let chart = format!("[chart {}x{}]", row.image.width, row.image.height);
                    let _ = match (&row.text, row.below) {
                        (None, _) => writeln!(out, "{pad}{chart}"),
                        (Some(t), false) => writeln!(out, "{pad}{t}\n{pad}{chart}"),
                        (Some(t), true) => writeln!(out, "{pad}{chart}\n{pad}{t}"),
                    };
                }
                MenuNode::Submenu { label, children } => {
                    let _ = writeln!(out, "{pad}{label} ▸");
                    nodes(out, children, depth + 1);
                }
            }
        }
    }
    let icon = match &m.icon {
        Icon::Default => "default".to_owned(),
        Icon::File(p) => format!("file:{p}"),
        Icon::Theme(n) => format!("theme:{n}"),
        Icon::Error(None) => "error".to_owned(),
        Icon::Error(Some(p)) => format!("error:{p}"),
        Icon::Image(img) => format!("image:{}x{}", img.width, img.height),
    };
    let mut out = format!("[tray {}] icon={icon}", m.id);
    if let Some(t) = &m.tooltip {
        let _ = write!(out, " tooltip={t:?}");
    }
    if let Some(b) = &m.bar_text {
        let _ = write!(out, " bar={b:?}");
    }
    out.push('\n');
    nodes(&mut out, &m.menu, 0);
    out
}

/// Finds the action whose label path is `path` (submenu labels, then the entry's label).
pub fn find_action(menu: &[MenuNode], path: &[&str]) -> Option<ActionId> {
    let (first, rest) = path.split_first()?;
    menu.iter().find_map(|n| match n {
        MenuNode::Action { label, action, .. } if rest.is_empty() && label.trim() == *first => Some(*action),
        MenuNode::Submenu { label, children } if !rest.is_empty() && label.trim() == *first => {
            find_action(children, rest)
        }
        _ => None,
    })
}

/// Sends clicks back to the core loop.
pub type ClickSink = Sender<Input>;

#[cfg(test)]
mod tests {
    use super::*;

    fn act(label: &str, idx: u32) -> MenuNode {
        MenuNode::Action { label: label.into(), action: ActionId { generation: 1, idx }, key: None }
    }

    fn model() -> TrayModel {
        TrayModel {
            id: "gensystray".into(),
            title: "gensystray".into(),
            icon: Icon::Default,
            tooltip: Some("Tools".into()),
            bar_text: Some("42%".into()),
            menu: vec![
                act("Deploy", 0),
                MenuNode::Separator,
                MenuNode::Label("Notes".into()),
                MenuNode::Submenu { label: "Notes".into(), children: vec![act("todo.md", 1)] },
                MenuNode::Label("⚠ 2 config warnings".into()),
                MenuNode::Separator,
                act("Exit", 2),
            ],
        }
    }

    #[test]
    fn renders_a_readable_tree() {
        let want = "[tray gensystray] icon=default tooltip=\"Tools\" bar=\"42%\"\n  Deploy\n  ── Notes ──\n  Notes ▸\n    \
                    todo.md\n  (disabled) ⚠ 2 config warnings\n  ──────\n  Exit\n";
        assert_eq!(render_tree(&model()), want);
    }

    #[test]
    fn finds_actions_by_label_path() {
        let m = model();
        assert_eq!(find_action(&m.menu, &["Deploy"]).map(|a| a.idx), Some(0));
        assert_eq!(find_action(&m.menu, &["Notes", "todo.md"]).map(|a| a.idx), Some(1));
        assert_eq!(find_action(&m.menu, &["todo.md"]), None);
        assert_eq!(find_action(&m.menu, &["Notes"]), None);
    }
}

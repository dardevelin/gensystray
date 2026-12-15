// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The tray model: plain data that every backend (SNI, `XEmbed`, `AppKit`) turns into widgets.

use std::sync::Arc;

use crate::ActionId;
use crate::glob::expand_home;

/// What the tray icon shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Icon {
    /// The built-in gensystray icon.
    Default,
    /// An image file (absolute path).
    File(String),
    /// A freedesktop icon-theme name (Linux) or SF Symbol name (macOS, best effort).
    Theme(String),
    /// The error icon: the user's `error_icon` file if set, else the built-in one.
    Error(Option<String>),
    /// Pixels drawn by gensystray (a chart).
    Image(Arc<Image>),
}

/// An image drawn by gensystray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Red, green, blue, alpha for each pixel (alpha not premultiplied), rows from the top.
    pub rgba: Vec<u8>,
    /// Only the alpha counts: the platform colors it (a macOS template image; on Linux the tray
    /// backends use [`Image::TEMPLATE_TINT`]).
    pub template: bool,
}

impl Image {
    /// The color of a template image where the platform has no color of its own: a blue that
    /// reads on light and dark panels.
    pub const TEMPLATE_TINT: [u8; 3] = [0x3d, 0xae, 0xe9];

    /// The pixels with a template colored `tint`; other images as they are.
    pub fn tinted(&self, tint: [u8; 3]) -> Vec<u8> {
        if !self.template {
            return self.rgba.clone();
        }
        self.rgba.as_chunks::<4>().0.iter().flat_map(|p| [tint[0], tint[1], tint[2], p[3]]).collect()
    }
}

impl Icon {
    /// v2 rule: `/`, `.`, `~` prefixes are files; anything else is a theme name.
    /// Relative files resolve against the config directory.
    pub fn resolve(spec: &str, home: Option<&str>, base: Option<&str>) -> Icon {
        if spec.starts_with('/') || spec.starts_with('~') {
            Icon::File(expand_home(spec, home))
        } else if spec.starts_with('.') {
            match base {
                Some(b) => Icon::File(format!("{}/{}", b.trim_end_matches('/'), spec.trim_start_matches("./"))),
                None => Icon::File(spec.to_owned()),
            }
        } else {
            Icon::Theme(spec.to_owned())
        }
    }
}

/// One snapshot of a tray: icon, tooltip and menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayModel {
    /// Stable id for the tray (`gensystray` or `gensystray-<instance>`).
    pub id: String,
    pub title: String,
    pub icon: Icon,
    pub tooltip: Option<String>,
    /// Text shown next to the icon (`show_in_bar`): the status item title on macOS; on Linux the
    /// backends put it in front of the tooltip.
    pub bar_text: Option<String>,
    pub menu: Vec<MenuNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuNode {
    /// A clickable entry.
    Action {
        label: String,
        action: ActionId,
        /// A letter or digit that runs it while its menu is open (`key = "d"`); shown beside it.
        key: Option<char>,
    },
    /// Disabled, greyed text (headers, separator labels, broken items).
    Label(String),
    Separator,
    Submenu {
        label: String,
        children: Vec<MenuNode>,
    },
    /// A chart, under the item it belongs to; not clickable.
    Chart(ChartRow),
}

/// A chart in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartRow {
    pub image: Arc<Image>,
    /// The item's label, drawn as plain text by the chart in the same row; `None` when the item
    /// has its own entry.
    pub text: Option<String>,
    /// The text goes below the chart, else above.
    pub below: bool,
    pub axes: Option<Axes>,
    /// What a click on the chart does: its item's action, when the item has one.
    pub action: Option<ActionId>,
    /// The item's key (`key = "d"`), when this row stands for the item (it has no entry of its own).
    pub key: Option<char>,
}

/// How a new menu differs from the one shown: what a platform can change in an open menu without
/// building it again (which moves the entries under the pointer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MenuChange {
    /// Only texts and pictures: the same entries, actions, keys and chart layouts.
    Content,
    /// Also which action an entry runs, in the same entries.
    Actions,
    /// Entries come, go or change kind, or a key or a chart's layout changes.
    Structure,
}

/// How `new` differs from `old` (see [`MenuChange`]).
pub fn menu_change(old: &[MenuNode], new: &[MenuNode]) -> MenuChange {
    if old.len() != new.len() {
        return MenuChange::Structure;
    }
    let mut change = MenuChange::Content;
    for pair in old.iter().zip(new) {
        let here = match pair {
            (MenuNode::Action { action: x, key: kx, .. }, MenuNode::Action { action: y, key: ky, .. }) => {
                if kx != ky {
                    MenuChange::Structure
                } else if x != y {
                    MenuChange::Actions
                } else {
                    MenuChange::Content
                }
            }
            (MenuNode::Label(_), MenuNode::Label(_)) | (MenuNode::Separator, MenuNode::Separator) => {
                MenuChange::Content
            }
            // `same_layout` includes the row's action
            (MenuNode::Chart(x), MenuNode::Chart(y)) if x.same_layout(y) => MenuChange::Content,
            (MenuNode::Chart(x), MenuNode::Chart(y)) if x.same_layout(&ChartRow { action: x.action, ..y.clone() }) => {
                MenuChange::Actions
            }
            (MenuNode::Submenu { children: x, .. }, MenuNode::Submenu { children: y, .. }) => menu_change(x, y),
            _ => MenuChange::Structure,
        };
        change = change.max(here);
        if change == MenuChange::Structure {
            break;
        }
    }
    change
}

impl ChartRow {
    /// `other` has the same parts in the same places: an image of the same size, the text above,
    /// below or none, the same axes' labels present with the same titles, the same click and key.
    /// A platform then updates the row in place (new image and texts) instead of building it
    /// again, which an open menu needs: replacing or resizing a row while it shows moves the
    /// entries under the pointer.
    pub fn same_layout(&self, other: &Self) -> bool {
        let shape = |r: &Self| {
            let a = r.axes.as_ref();
            (
                (r.image.width, r.image.height),
                r.text.is_some(),
                r.below,
                r.action,
                r.key,
                a.map(|a| (a.y.is_some(), a.x.is_some(), a.x_title.clone(), a.y_title.clone())),
            )
        };
        shape(self) == shape(other)
    }
}

/// What the axes of a chart in the menu say.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Axes {
    /// The top and the bottom of the scale, at the left of the chart.
    pub y: Option<(String, String)>,
    /// The start and the end of the window, under the chart, such as `-5m` and `now`.
    pub x: Option<(String, String)>,
    /// The axes' titles: under the chart, and above the scale.
    pub x_title: Option<String>,
    pub y_title: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_row_keeps_its_layout_when_only_its_image_and_texts_change() {
        let img = |w| Arc::new(Image { width: w, height: 10, rgba: vec![0; w as usize * 40], template: true });
        let row = ChartRow {
            image: img(20),
            text: Some("37%".into()),
            below: false,
            axes: Some(Axes { y: Some(("100".into(), "0".into())), x: None, x_title: None, y_title: Some("%".into()) }),
            action: Some(ActionId { generation: 1, idx: 2 }),
            key: None,
        };
        let mut new = row.clone();
        new.image = Arc::new(Image { rgba: vec![255; 800], ..(*row.image).clone() });
        new.text = Some("100%".into());
        new.axes = Some(Axes { y: Some(("250".into(), "0".into())), ..row.axes.clone().unwrap() });
        assert!(row.same_layout(&new), "a new sample: same layout");
        for change in [
            ChartRow { image: img(30), ..row.clone() },
            ChartRow { text: None, ..row.clone() },
            ChartRow { below: true, ..row.clone() },
            ChartRow { axes: None, ..row.clone() },
            ChartRow { action: None, ..row.clone() },
            ChartRow { key: Some('c'), ..row.clone() },
        ] {
            assert!(!row.same_layout(&change), "{change:?}");
        }
    }

    #[test]
    fn a_menu_change_is_content_actions_or_structure() {
        let act = |l: &str, idx: u32, key: Option<char>| MenuNode::Action {
            label: l.into(),
            action: ActionId { generation: 1, idx },
            key,
        };
        let sub = |c: Vec<MenuNode>| MenuNode::Submenu { label: "s".into(), children: c };
        let a = vec![
            act("a", 0, None),
            MenuNode::Label("x".into()),
            MenuNode::Separator,
            sub(vec![act("b", 1, Some('b'))]),
        ];
        let relabelled = vec![
            act("A", 0, None),
            MenuNode::Label("y".into()),
            MenuNode::Separator,
            sub(vec![act("B", 1, Some('b'))]),
        ];
        assert_eq!(menu_change(&a, &relabelled), MenuChange::Content);
        let other_action = vec![
            act("a", 0, None),
            MenuNode::Label("x".into()),
            MenuNode::Separator,
            sub(vec![act("b", 2, Some('b'))]),
        ];
        assert_eq!(menu_change(&a, &other_action), MenuChange::Actions);
        let other_key = vec![
            act("a", 0, None),
            MenuNode::Label("x".into()),
            MenuNode::Separator,
            sub(vec![act("b", 1, Some('c'))]),
        ];
        assert_eq!(menu_change(&a, &other_key), MenuChange::Structure);
        assert_eq!(menu_change(&a, &a[..3]), MenuChange::Structure);
        assert_eq!(menu_change(&[act("a", 0, None)], &[MenuNode::Label("a".into())]), MenuChange::Structure);
        // an action change does not hide a later structure change
        let both = vec![act("a", 9, None), MenuNode::Separator, MenuNode::Separator, sub(vec![])];
        assert_eq!(menu_change(&a, &both), MenuChange::Structure);
    }

    #[test]
    fn resolves_icon_specs_like_v2() {
        assert_eq!(Icon::resolve("/a.png", None, None), Icon::File("/a.png".into()));
        assert_eq!(Icon::resolve("~/a.png", Some("/h"), None), Icon::File("/h/a.png".into()));
        assert_eq!(Icon::resolve("./a.png", None, Some("/cfg")), Icon::File("/cfg/a.png".into()));
        assert_eq!(Icon::resolve("battery", None, None), Icon::Theme("battery".into()));
    }
}

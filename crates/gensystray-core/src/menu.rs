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
    fn resolves_icon_specs_like_v2() {
        assert_eq!(Icon::resolve("/a.png", None, None), Icon::File("/a.png".into()));
        assert_eq!(Icon::resolve("~/a.png", Some("/h"), None), Icon::File("/h/a.png".into()));
        assert_eq!(Icon::resolve("./a.png", None, Some("/cfg")), Icon::File("/cfg/a.png".into()));
        assert_eq!(Icon::resolve("battery", None, None), Icon::Theme("battery".into()));
    }
}

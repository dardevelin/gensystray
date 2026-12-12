// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The tray model: plain data that every backend (SNI, `XEmbed`, `AppKit`) turns into widgets.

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

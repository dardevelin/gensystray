// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Turns a model [`Icon`] into something a backend can load: an existing file or a theme name.

use std::path::{Path, PathBuf};

use gensystray_core::Icon;

/// An icon a backend can draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// An image file that exists.
    File(PathBuf),
    /// A freedesktop icon-theme name.
    Theme(String),
}

/// Finds an installed data file ([`DEFAULT_ICON`], [`ERROR_ICON`]).
///
/// Search order: beside the running executable, `<exe>/../share/gensystray`, the build-time
/// `GENSYSTRAY_DATADIR`, `/usr/share/gensystray`, `/usr/local/share/gensystray`, and on macOS the app
/// bundle's `Resources`.
pub fn data_file(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
        dirs.push(dir.join("../share/gensystray"));
        dirs.push(dir.join("../Resources"));
    }
    if let Some(d) = option_env!("GENSYSTRAY_DATADIR") {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(PathBuf::from("/usr/share/gensystray"));
    dirs.push(PathBuf::from("/usr/local/share/gensystray"));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// The built-in tray icon. macOS: a template image (black + alpha, `@2x`) that the menu bar recolours
/// for light and dark mode. Linux: a colour tile, because trays there do not recolour images.
/// The names differ from v2's `gensystray_default.png`, so an installed v2 never supplies them.
#[cfg(target_os = "macos")]
pub const DEFAULT_ICON: &str = "gensystray-trayTemplate@2x.png";
/// The built-in error icon (see [`DEFAULT_ICON`]).
#[cfg(target_os = "macos")]
pub const ERROR_ICON: &str = "gensystray-trayErrorTemplate@2x.png";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_ICON: &str = "gensystray-tray.png";
#[cfg(not(target_os = "macos"))]
pub const ERROR_ICON: &str = "gensystray-tray-error.png";

/// Icons compiled into the binary, so a bare `cargo install` has them too.
#[cfg(target_os = "macos")]
const EMBEDDED: &[(&str, &[u8])] = &[
    (DEFAULT_ICON, include_bytes!("../../../assets/v3/tray/macos/trayTemplate@2x.png")),
    (ERROR_ICON, include_bytes!("../../../assets/v3/tray/macos/trayErrorTemplate@2x.png")),
];
#[cfg(not(target_os = "macos"))]
const EMBEDDED: &[(&str, &[u8])] = &[
    (DEFAULT_ICON, include_bytes!("../../../assets/v3/tray/linux/gensystray-tray-48.png")),
    (ERROR_ICON, include_bytes!("../../../assets/v3/tray/linux/gensystray-tray-error-48.png")),
];

/// An installed data file, else the embedded copy written once to the private runtime directory.
pub fn asset(name: &str) -> Option<PathBuf> {
    if let Some(p) = data_file(name) {
        return Some(p);
    }
    let bytes = EMBEDDED.iter().find(|(n, _)| *n == name)?.1;
    let dir = crate::runner::private_dir().ok()?.join("icons");
    let path = dir.join(name);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64) {
        return Some(path);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let tmp = dir.join(format!(".{name}.{}", std::process::id()));
    std::fs::write(&tmp, bytes).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    Some(path)
}

fn error_icon(user: Option<&str>) -> Resolved {
    if let Some(p) = user.map(Path::new).filter(|p| p.is_file()) {
        return Resolved::File(p.to_path_buf());
    }
    asset(ERROR_ICON).map_or_else(|| Resolved::Theme("dialog-error".into()), Resolved::File)
}

/// Resolves following the v2 chain: a missing file falls back to the error icon.
pub fn resolve(icon: &Icon) -> Resolved {
    match icon {
        Icon::Default => {
            asset(DEFAULT_ICON).map_or_else(|| Resolved::Theme("application-x-executable".into()), Resolved::File)
        }
        Icon::File(p) if Path::new(p).is_file() => Resolved::File(PathBuf::from(p)),
        Icon::File(_) => error_icon(None),
        // the built-in icons by name, so `icon = "gensystray"` works without an installed theme (issue #3);
        // the `.png` names are the files v2 installed, which many v2 configs name
        Icon::Theme(n) if matches!(n.as_str(), "gensystray" | "gensystray_default" | "gensystray_default.png") => {
            resolve(&Icon::Default)
        }
        Icon::Theme(n) if n == "gensystray_error.png" => error_icon(None),
        // v2 rule: a bare image file name is looked for beside the binary and in the data folders
        Icon::Theme(n) if is_image_name(n) => data_file(n).map_or_else(|| error_icon(None), Resolved::File),
        Icon::Theme(n) => Resolved::Theme(n.clone()),
        Icon::Error(user) => error_icon(user.as_deref()),
    }
}

fn is_image_name(n: &str) -> bool {
    let lower = n.to_ascii_lowercase();
    [".png", ".svg", ".xpm", ".ico", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_gensystray_is_the_built_in_icon() {
        // issue #3: `icon = "gensystray"` must not depend on an installed icon theme
        assert_eq!(resolve(&Icon::Theme("gensystray".into())), resolve(&Icon::Default));
        assert_eq!(resolve(&Icon::Theme("gensystray_default.png".into())), resolve(&Icon::Default), "v2's name");
        assert_eq!(resolve(&Icon::Theme("firefox".into())), Resolved::Theme("firefox".into()));
        assert_eq!(
            resolve(&Icon::Theme("not-installed-anywhere.png".into())),
            error_icon(None),
            "a missing v2 data file shows the error icon, as a missing file does"
        );
    }
}

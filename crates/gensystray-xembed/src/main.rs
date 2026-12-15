// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `gensystray-xembed`: draws one `XEmbed` tray icon (GTK3 `GtkStatusIcon`) and its menu.
//!
//! It knows nothing about configs. It reads snapshots in the `gensystray_core::proto` line format on
//! stdin, shows the last committed one, writes `activate <generation> <idx>` on stdout when a menu
//! item is clicked and `opened` when its menu is shown, and exits when stdin closes. Left and right
//! click both open the menu. The bar text (`show_in_bar`) is the first line of the tooltip.
//! Without a display it exits with `proto::EXIT_NO_DISPLAY`, which makes gensystray exit too.
//!
//! With `--popup` it shows no icon: it is the menu of a `StatusNotifierItem` icon (KDE, waybar),
//! which shows charts where the desktop's own menu cannot. It opens the menu on each `popup <x> <y>`
//! line, on X11 at that point and on Wayland from a `gtk-layer-shell` surface. `--popup-probe` exits
//! 0 when a popup can open on this desktop, else `proto::EXIT_NO_POPUP` (or `EXIT_NO_DISPLAY`).
//! Linux only.

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "GTK3 FFI: the gtk3-rs bindings are archived; this module is the only unsafe code")]
mod gtk;

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use gensystray_core::proto::{EXIT_NO_DISPLAY, EXIT_NO_POPUP};
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (popup, probe) = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => (false, false),
        ["--popup"] => (true, false),
        ["--popup-probe"] => (true, true),
        _ => {
            eprintln!(
                "usage: gensystray-xembed [--popup | --popup-probe]  (started by gensystray; reads a menu protocol on stdin)"
            );
            return ExitCode::FAILURE;
        }
    };
    if !gtk::init(!popup) {
        if !probe {
            eprintln!("gensystray-xembed: cannot open the display (is DISPLAY or WAYLAND_DISPLAY set?)");
        }
        return ExitCode::from(EXIT_NO_DISPLAY);
    }
    if probe {
        return if gtk::is_x11() || gtk::Layer::load().is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_NO_POPUP)
        };
    }
    if popup {
        app::set_popup_mode();
    }
    gtk::watch_stdin();
    gtk::run();
    ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("gensystray-xembed: XEmbed tray icons exist only on Linux (X11)");
    ExitCode::FAILURE
}

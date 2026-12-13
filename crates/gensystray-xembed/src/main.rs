// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `gensystray-xembed`: draws one `XEmbed` tray icon (GTK3 `GtkStatusIcon`) and its menu.
//!
//! It knows nothing about configs. It reads snapshots in the `gensystray_core::proto` line format on
//! stdin, shows the last committed one, writes `activate <generation> <idx>` on stdout when a menu
//! item is clicked and `opened` when its menu is shown, and exits when stdin closes. Left and right
//! click both open the menu. The bar text (`show_in_bar`) is the first line of the tooltip.
//! Without a display it exits with `proto::EXIT_NO_DISPLAY`, which makes gensystray exit too.
//! Linux (X11) only.

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "GTK3 FFI: the gtk3-rs bindings are archived; this module is the only unsafe code")]
mod gtk;

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        eprintln!("usage: gensystray-xembed  (started by gensystray; reads a menu protocol on stdin)");
        return ExitCode::FAILURE;
    }
    if !gtk::init() {
        eprintln!("gensystray-xembed: cannot open the X11 display (is DISPLAY set?)");
        return ExitCode::from(gensystray_core::proto::EXIT_NO_DISPLAY);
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

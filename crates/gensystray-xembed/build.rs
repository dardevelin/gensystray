// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Links GTK3 on Linux. On other targets the helper is a stub and links nothing.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    if let Err(e) = pkg_config::Config::new().atleast_version("3.22").probe("gtk+-3.0") {
        eprintln!("gensystray-xembed: GTK3 development files not found (install gtk3 / libgtk-3-dev): {e}");
        std::process::exit(1);
    }
}

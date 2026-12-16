// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Endpoints of gensystray (Graphen: the only place I/O happens).
//!
//! Every endpoint turns something from the outside world into an [`Input`] on one channel, or runs an
//! [`gensystray_core::Effect`]. The core loop in the `gensystray` binary owns the receiving end.

pub mod fetch;
pub mod fs;
pub mod icons;
pub mod login_env;
pub mod notify;
pub mod runner;
pub mod tray;

use gensystray_core::Event;

/// Everything that reaches the core loop.
#[derive(Debug)]
pub enum Input {
    /// An event for the core.
    Core(Event),
    /// The config file changed on disk (not yet debounced or parsed).
    ConfigFileChanged,
    /// A line typed on stdin: commands for the headless `log` backend (`click …`, `open`, `wake`, `quit`).
    Stdin(String),
    /// Stop the program (signal, or the UI asked).
    Quit,
    /// The environment of a login shell, for [`runner::Runner::login_env_ready`].
    LoginEnv { shell: String, result: Result<runner::Env, String> },
}

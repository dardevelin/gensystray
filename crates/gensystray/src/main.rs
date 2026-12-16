// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `gensystray`: command line, wiring, and the one event loop.
//!
//! ```text
//! gensystray [run] [--config FILE] [--instance NAME] [--backend auto|sni|xembed|log]
//! gensystray check [FILE]            validate a config, print diagnostics
//! gensystray migrate [FILE] [--write] rewrite a v2 config for v3 (prints to stdout without --write)
//! ```
#![forbid(unsafe_code)]

mod cli;
mod run;
mod update;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // a `lua` script of a live item, in a process of its own (see gensystray_platform::fetch)
    if args.first().map(String::as_str) == Some(gensystray_platform::fetch::LUA_COMMAND) {
        return ExitCode::from(gensystray_platform::fetch::lua_main(&args[1..]));
    }
    let cmd = match cli::parse(&args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("gensystray: {msg}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    match cmd {
        cli::Cmd::Help => {
            println!("{}", cli::USAGE);
            ExitCode::SUCCESS
        }
        cli::Cmd::Version => {
            println!("gensystray {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        cli::Cmd::Check { file } => cli::check(&file),
        cli::Cmd::Migrate { file, write } => cli::migrate(&file, write),
        cli::Cmd::Run(opts) => run::run(opts),
    }
}

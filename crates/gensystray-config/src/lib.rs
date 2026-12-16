// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Configuration language of gensystray: parse, validate, print.
//!
//! This crate is pure: it never touches the file system, the environment or the clock. Text goes in;
//! typed records ([`model`]) and [`Diagnostics`] come out. The runtime resolves `~`, `$SHELL` and paths.
#![forbid(unsafe_code)]

pub mod ast;
pub mod diag;
pub mod lexer;
pub mod template;

pub use diag::{Diagnostic, Diagnostics, Severity, Span};
pub mod lower;
pub mod migrate;
pub mod model;
pub mod natural;
pub mod request;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

/// The config written on first run when no config file exists.
pub const STARTER: &str = include_str!("starter.cfg");

pub use lower::load;

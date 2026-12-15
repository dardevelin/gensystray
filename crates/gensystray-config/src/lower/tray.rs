// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The `tray` block.

use super::keys::{FILE_VARS, KNOWN_TRAY, check_keys};
use super::value::{block, boolean, integer, is_false, is_true, scalar, single_command, string, string_list};
use crate::ast::Node;
use crate::diag::{Diagnostic, Diagnostics};
use crate::model::{Backend, DEFAULT_OPEN_CONFIG_LABEL, LoginEnv, MAX_EMIT_DEPTH, OpenRule, Tray};

pub(super) fn lower_tray(nodes: &[Node], tray: &mut Tray, d: &mut Diagnostics) {
    check_keys(nodes, KNOWN_TRAY, "tray", d);
    for n in nodes {
        match n.key.text.as_str() {
            "icon" => tray.icon = string(n, d).filter(|s| !s.is_empty()),
            "error_icon" => tray.error_icon = string(n, d).filter(|s| !s.is_empty()),
            "tooltip" => tray.tooltip = string(n, d),
            "exit_label" => tray.exit_label = string(n, d).filter(|s| !s.is_empty()),
            "update_check" => {
                if let Some(v) = boolean(n, d) {
                    tray.update_check = v;
                }
            }
            "popup" => {
                if let Some(v) = boolean(n, d) {
                    tray.popup = v;
                }
            }
            "open_config" => {
                if let Some(v) = open_config(n, d) {
                    tray.open_config = v;
                }
            }
            "history" => tray.history = string(n, d).filter(|s| !s.is_empty()),
            "open_with" => tray.open_with = open_rules(n, d),
            "terminal" => tray.terminal = Some(string_list(n, d)).filter(|v| !v.is_empty()),
            "path" => tray.path = string_list(n, d),
            "env" => tray.env = env_block(n, d),
            "login_env" => {
                if let Some(v) = login_env(n, d) {
                    tray.login_env = v;
                }
            }
            "history_limit" => {
                if let Some(v) = integer(n, d) {
                    tray.history_limit = u32::try_from(v.max(0)).unwrap_or(u32::MAX);
                }
            }
            "max_emit_depth" => {
                if let Some(v) = integer(n, d) {
                    if v <= 0 {
                        d.push(Diagnostic::error(n.value.span(), "`max_emit_depth` must be greater than 0"));
                    } else {
                        tray.max_emit_depth = u16::try_from(v).unwrap_or(MAX_EMIT_DEPTH).min(MAX_EMIT_DEPTH);
                    }
                }
            }
            "backend" => {
                tray.backend = match string(n, d).as_deref() {
                    Some("auto") | None => Backend::Auto,
                    Some("sni") => Backend::Sni,
                    Some("xembed") => Backend::Xembed,
                    Some(other) => {
                        d.push(
                            Diagnostic::error(n.value.span(), format!("unknown backend `{other}`"))
                                .with_help("use \"auto\", \"sni\" or \"xembed\""),
                        );
                        Backend::Auto
                    }
                };
            }
            _ => {}
        }
    }
}

/// `open_with { "*.md" = ["code"]  "*/" = "code" }`.
pub(super) fn open_rules(n: &Node, d: &mut Diagnostics) -> Vec<OpenRule> {
    let Some(body) = block(n, d) else { return Vec::new() };
    body.iter()
        .filter_map(|r| {
            let command = single_command(r, FILE_VARS, d)?;
            Some(OpenRule { pattern: r.key.text.clone(), command })
        })
        .collect()
}

/// `env { NAME = "value" }`.
pub(super) fn env_block(n: &Node, d: &mut Diagnostics) -> Vec<(String, String)> {
    let Some(body) = block(n, d) else { return Vec::new() };
    body.iter()
        .filter_map(|e| {
            let k = &e.key.text;
            if k.is_empty() || k.contains('=') || k.contains('\0') {
                d.push(Diagnostic::error(e.key.span, format!("`{k}` is not a valid environment variable name")));
                return None;
            }
            Some((k.clone(), string(e, d)?))
        })
        .collect()
}

/// `open_config = true | false | "Label"`: `Some(None)` turns the entry off.
#[expect(clippy::option_option, reason = "outer: the value was valid; inner: the entry is on")]
fn open_config(n: &Node, d: &mut Diagnostics) -> Option<Option<String>> {
    let s = scalar(n, "true, false or the entry's text", d)?;
    if !s.quoted && is_true(&s.text) {
        Some(Some(DEFAULT_OPEN_CONFIG_LABEL.to_owned()))
    } else if !s.quoted && is_false(&s.text) {
        Some(None)
    } else if s.quoted && !s.text.trim().is_empty() {
        Some(Some(s.text.clone()))
    } else {
        d.push(
            Diagnostic::error(
                s.span,
                format!("`open_config` expects true, false or a quoted label, found `{}`", s.text),
            )
            .with_help("for example `open_config = true` or `open_config = \"Edit config\"`"),
        );
        None
    }
}

/// `login_env = true | false | "/path/to/shell"`.
fn login_env(n: &Node, d: &mut Diagnostics) -> Option<LoginEnv> {
    let s = scalar(n, "true, false or a shell path", d)?;
    if !s.quoted && is_true(&s.text) {
        Some(LoginEnv::UserShell)
    } else if !s.quoted && is_false(&s.text) {
        Some(LoginEnv::Off)
    } else if s.text.starts_with('/') || s.text.starts_with("~/") {
        Some(LoginEnv::Shell(s.text.clone()))
    } else {
        d.push(Diagnostic::error(
            s.span,
            format!("`login_env` expects true, false or a full shell path such as \"/bin/bash\", found `{}`", s.text),
        ));
        None
    }
}

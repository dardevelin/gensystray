// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Known keys of every scope, the placeholder sets of each context, and the unknown-key check.

use crate::ast::Node;
use crate::diag::{Diagnostic, Diagnostics};
use crate::template::Var;

pub(super) const KNOWN_ROOT_SINGLE: &[&str] = &["tray", "item", "section"];

pub(super) const KNOWN_INSTANCE: &[&str] = &["tray", "item", "section"];

pub(super) const KNOWN_TRAY: &[&str] = &[
    "icon",
    "error_icon",
    "tooltip",
    "max_emit_depth",
    "backend",
    "popup",
    "exit_label",
    "open_config",
    "update_check",
    "history",
    "history_limit",
    "open_with",
    "terminal",
    "path",
    "env",
    "login_env",
];

pub(super) const KNOWN_ITEM: &[&str] =
    &["separator", "show_label", "command", "emit", "notify", "live", "order", "in_terminal", "key"];

pub(super) const KNOWN_LIVE: &[&str] = &[
    "refresh",
    "timeout",
    "update_label",
    "update_tray_icon",
    "update_tooltip",
    "command",
    "independent",
    "signal_name",
    "label_file",
    "data_file",
    "show_in_bar",
    "refresh_on",
    "on_error",
    "on",
    "stream",
    "chart",
    "request",
    "lua",
];

pub(super) const KNOWN_REQUEST: &[&str] = &["url", "method", "headers", "body", "select", "label"];

pub(super) const KNOWN_CHART: &[&str] =
    &["points", "sample", "style", "min", "max", "in_tray", "in_menu", "label", "axes", "x_label", "y_label", "color"];

pub(super) const KNOWN_ON_LIVE: &[&str] = &["label", "command", "emit", "notify", "tray_icon"];

pub(super) const KNOWN_SECTION: &[&str] = &[
    "item",
    "populate",
    "expanded",
    "hierarchy_expanded",
    "show_label",
    "separators",
    "order",
    "sort",
    "on",
    "open_with",
];

pub(super) const KNOWN_POPULATE: &[&str] = &[
    "from",
    "pattern",
    "type",
    "watch",
    "depth",
    "hierarchy",
    "item",
    "command",
    "refresh",
    "refresh_on",
    "timeout",
    "file",
    "sort",
    "show",
    "rest",
    "limit",
];

pub(super) const KNOWN_POP_ITEM: &[&str] = &["label", "command", "in_terminal"];

pub(super) const KNOWN_EMIT: &[&str] = &["signal", "value"];

pub(super) const KNOWN_ON_SECTION: &[&str] = &["command", "emit", "notify"];

pub(super) const FILE_VARS: &[Var] = &[Var::FilePath, Var::FileName, Var::Name, Var::Dir];

pub(super) const LINE_VARS: &[Var] = &[Var::Label, Var::Value];

pub(super) const VALUE_VARS: &[Var] = &[Var::Value];

pub(super) const NO_VARS: &[Var] = &[];

pub(super) fn check_keys(nodes: &[Node], known: &[&str], scope: &str, d: &mut Diagnostics) {
    for n in nodes {
        let k = n.key.text.as_str();
        if known.contains(&k) {
            continue;
        }
        let mut diag = Diagnostic::warning(n.key.span, format!("unknown key `{k}` in {scope} (ignored)"));
        if let Some(best) = known.iter().min_by_key(|c| edit_distance(k, c)).filter(|c| edit_distance(k, c) <= 2) {
            diag = diag.with_help(format!("did you mean `{best}`?"));
        }
        d.push(diag);
    }
}

pub(super) fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

// ---------------------------------------------------------------------------------------------
// signal graph

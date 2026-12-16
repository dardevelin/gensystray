// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Lowering: syntax tree → validated records ("parse, don't validate").
//!
//! Each scope has a list of known keys; unknown keys are warnings with a "did you mean" hint, so a
//! typo never stops the tray. Wrong types are errors with a span. v2 behaviour is kept where
//! `docs/rewrite/v2-compat.md` says "keep".

use std::collections::HashMap;

use crate::ast::Node;
use crate::diag::{Diagnostic, Diagnostics, Span};
use crate::model::{
    Config, DEFAULT_EMIT_DEPTH, DEFAULT_HISTORY_LIMIT, Instance, Item, ItemKind, Lines, Pos, Section, Sort, Tray,
};

mod item;
mod keys;
mod request;
mod section;
mod signals;
#[cfg(test)]
mod tests;
mod tray;
mod value;

use item::lower_items;
use keys::{KNOWN_INSTANCE, KNOWN_ROOT_SINGLE, check_keys};
use section::lower_section;
use signals::check_signals;
use tray::lower_tray;
use value::{block, one_label};

pub use signals::{explicit_signal, sanitize_signal};
pub use value::parse_duration_ms;

/// Default `**` depth of a glob.
pub(super) const DEFAULT_GLOB_DEPTH: u8 = 8;

/// Default kill timeout of a live run.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// Parses and validates a config file. Returns `None` when there are errors.
pub fn load(src: &str) -> (Option<Config>, Diagnostics) {
    let mut d = Diagnostics::default();
    let nodes = match crate::ast::parse(src) {
        Ok(n) => n,
        Err(e) => {
            d.push(e);
            return (None, d);
        }
    };
    let cfg = lower_root(&nodes, &mut d);
    if d.has_errors() { (None, d) } else { (Some(cfg), d) }
}

pub(super) fn lower_root(nodes: &[Node], d: &mut Diagnostics) -> Config {
    let multi = nodes.iter().any(|n| n.key.text == "instance");
    if !multi {
        check_keys(nodes, KNOWN_ROOT_SINGLE, "top level", d);
        let inst = lower_instance(None, nodes, d);
        let cfg = Config { instances: vec![inst], multi };
        check_signals(&cfg, d);
        return cfg;
    }
    // Top-level `tray`, `item` and `section` entries are shared by every instance: the shared `tray`
    // comes first (the instance's own keys win), shared items and sections come after the instance's.
    let shared: Vec<&Node> = nodes.iter().filter(|n| n.key.text != "instance").collect();
    check_keys(&shared.iter().map(|n| (*n).clone()).collect::<Vec<_>>(), KNOWN_ROOT_SINGLE, "top level", d);
    let shared_tray: Vec<Node> = shared.iter().filter(|n| n.key.text == "tray").map(|n| (*n).clone()).collect();
    let shared_rest: Vec<Node> = shared.iter().filter(|n| n.key.text != "tray").map(|n| (*n).clone()).collect();
    let mut instances = Vec::new();
    let mut seen: HashMap<String, Span> = HashMap::new();
    let mut first = true;
    for n in nodes {
        if n.key.text != "instance" {
            continue;
        }
        let Some(name) = one_label(n, "instance", d) else { continue };
        let Some(body) = block(n, d) else { continue };
        if let Some(prev) = seen.insert(name.clone(), n.key.span) {
            let _ = prev;
            d.push(
                Diagnostic::error(n.labels[0].span, format!("duplicate instance `{name}`"))
                    .with_help("instance names must be unique"),
            );
            continue;
        }
        check_keys(body, KNOWN_INSTANCE, "instance", d);
        // Shared entries are checked once (with the first instance); later copies stay quiet.
        let mut scratch = Diagnostics::default();
        let sink = if first { &mut *d } else { &mut scratch };
        first = false;
        let mut all: Vec<Node> = shared_tray.clone();
        let tray_blocks = all.len() + body.iter().filter(|n| n.key.text == "tray").count();
        all.extend(body.iter().cloned());
        all.extend(shared_rest.iter().cloned());
        let inst = lower_instance_quiet(Some(name), &all, tray_blocks > 1, sink);
        instances.push(inst);
        for e in scratch.iter().filter(|e| e.severity == crate::Severity::Error) {
            d.push(e.clone());
        }
    }
    let cfg = Config { instances, multi };
    check_signals(&cfg, d);
    cfg
}

pub(super) fn lower_instance(name: Option<String>, nodes: &[Node], d: &mut Diagnostics) -> Instance {
    lower_instance_quiet(name, nodes, false, d)
}

/// `shared_tray`: the first `tray` block is the shared one, so a second block is expected.
pub(super) fn lower_instance_quiet(
    name: Option<String>,
    nodes: &[Node],
    shared_tray: bool,
    d: &mut Diagnostics,
) -> Instance {
    let mut tray = Tray {
        max_emit_depth: DEFAULT_EMIT_DEPTH,
        history_limit: DEFAULT_HISTORY_LIMIT,
        update_check: true,
        popup: true,
        ..Tray::default()
    };
    let mut tray_seen = false;
    for n in nodes.iter().filter(|n| n.key.text == "tray") {
        if tray_seen && !shared_tray {
            d.push(Diagnostic::warning(n.key.span, "second `tray` block; its keys override the first"));
        }
        tray_seen = true;
        if let Some(body) = block(n, d) {
            lower_tray(body, &mut tray, d);
        }
    }
    let top_items = lower_items(nodes, Sort::Declared, d);
    let mut ordered = Vec::new();
    let mut unordered = Vec::new();
    for (idx, n) in nodes.iter().enumerate().filter(|(_, n)| n.key.text == "section") {
        let Some(label) = one_label(n, "section", d) else { continue };
        let Some(body) = block(n, d) else { continue };
        let (sec, order) = lower_section(label, body, n.span, d);
        match order {
            Some(o) => ordered.push((o, idx, sec)),
            None => unordered.push(sec),
        }
    }
    ordered.sort_by_key(|(o, idx, _)| (*o, *idx));
    let anon = Section {
        label: None,
        expanded: true,
        show_label: false,
        lines: Lines::None,
        hierarchy_expanded: false,
        items: top_items,
        populates: Vec::new(),
        on_watch: Vec::new(),
        on_emit: Vec::new(),
        open_with: Vec::new(),
        span: Pos::default(),
    };
    let mut sections: Vec<Section> = ordered.into_iter().map(|(.., s)| s).collect();
    sections.push(anon);
    sections.extend(unordered);
    check_tray_icon_owners(&sections, d);
    check_tray_charts(&sections, d);
    Instance { name, tray, sections }
}

/// One tray icon shows one chart.
pub(super) fn check_tray_charts(sections: &[Section], d: &mut Diagnostics) {
    let charts: Vec<(&Item, &crate::model::Chart)> = sections
        .iter()
        .flat_map(|s| &s.items)
        .filter_map(|it| match &it.kind {
            ItemKind::Action { live: Some(l), .. } => l.chart.as_ref().filter(|c| c.in_tray).map(|c| (it, c)),
            _ => None,
        })
        .collect();
    if let [(first, _), (second, chart), ..] = charts.as_slice() {
        d.push(
            Diagnostic::error(
                chart.span.0,
                format!("`{}` and `{}` both draw a chart in the tray icon; it shows one", first.name, second.name),
            )
            .with_help("set `in_tray = false` on one of them, or put it in its own instance"),
        );
    }
}

/// Warns when more than one item can set the tray icon: they would take turns.
pub(super) fn check_tray_icon_owners(sections: &[Section], d: &mut Diagnostics) {
    let owners: Vec<&Item> = sections
        .iter()
        .flat_map(|s| &s.items)
        .filter(|it| {
            matches!(&it.kind, ItemKind::Action { live: Some(l), .. }
                if l.update_tray_icon.is_some() || l.on.iter().any(|b| b.tray_icon.is_some()))
        })
        .collect();
    if let [first, second, ..] = owners.as_slice() {
        d.push(
            Diagnostic::warning(
                second.span.0,
                format!("`{}` and `{}` both set the tray icon; they will take turns", first.name, second.name),
            )
            .with_help("let one item own the tray icon"),
        );
    }
}

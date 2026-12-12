// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Signal names and the emit-graph check (unknown signals, cycles).

use crate::diag::{Diagnostic, Diagnostics, Span};
use crate::model::{Config, ItemKind, Signal};
use std::collections::{BTreeMap, HashMap};

/// An explicit `signal_name`: [`sanitize_signal`], except that a `global.` prefix is part of the
/// name, not a character to replace (`signal_name = "global.cpu"`).
pub fn explicit_signal(name: &str) -> String {
    match name.strip_prefix("global.") {
        Some(rest) => format!("global.{}", sanitize_signal(rest)),
        None => sanitize_signal(name),
    }
}

/// v2 signal-name rule for live items: lowercase ASCII alnum and non-ASCII kept, other runs → `_`.
/// A name taken from an item's label follows it exactly, as in v2: `global.CPU` → `global_cpu`.
pub fn sanitize_signal(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || !c.is_ascii() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() { "unnamed".into() } else { out }
}

// ---------------------------------------------------------------------------------------------
// unknown keys

/// Node in the signal graph: global signals form one namespace, others are per instance.
pub(super) fn sig_node(inst: usize, s: &Signal) -> (Option<usize>, String) {
    (if s.is_global() { None } else { Some(inst) }, s.0.clone())
}

/// Rejects `on emit` cycles (they could only end at the depth bound) and warns about listeners
/// for signals that nothing emits.
pub(super) fn check_signals(cfg: &Config, d: &mut Diagnostics) {
    type Key = (Option<usize>, String);
    let mut edges: BTreeMap<Key, Vec<(Key, Span)>> = BTreeMap::new();
    let mut emitted: std::collections::BTreeSet<Key> = std::collections::BTreeSet::new();
    let mut listeners: Vec<(Key, Span, String)> = Vec::new();
    for (i, inst) in cfg.instances.iter().enumerate() {
        for sec in &inst.sections {
            for it in &sec.items {
                if let ItemKind::Action { emit, live, .. } = &it.kind {
                    emitted.extend(emit.iter().map(|e| sig_node(i, &e.signal)));
                    if let Some(l) = live {
                        emitted.insert(sig_node(i, &Signal(l.signal.clone())));
                        emitted.extend(l.on.iter().filter_map(|o| o.emit.as_ref()).map(|e| sig_node(i, &e.signal)));
                    }
                }
            }
            emitted.extend(sec.on_watch.iter().filter_map(|w| w.emit.as_ref()).map(|e| sig_node(i, &e.signal)));
            for oe in &sec.on_emit {
                let from = sig_node(i, &oe.signal);
                listeners.push((from.clone(), oe.span.0, oe.signal.0.clone()));
                if let Some(e) = &oe.emit {
                    let to = sig_node(i, &e.signal);
                    emitted.insert(to.clone());
                    edges.entry(from).or_default().push((to, e.span.0));
                }
            }
        }
    }
    for (key, span, name) in &listeners {
        if !emitted.contains(key) {
            d.push(Diagnostic::warning(*span, format!("nothing emits `{name}`, so this block never runs")));
        }
    }
    // Iterative DFS with colours; report each cycle once at the emit that closes it.
    let mut colour: HashMap<Key, u8> = HashMap::new();
    let starts: Vec<Key> = edges.keys().cloned().collect();
    for s in starts {
        if colour.contains_key(&s) {
            continue;
        }
        let mut stack: Vec<(Key, usize)> = vec![(s.clone(), 0)];
        colour.insert(s, 1);
        while let Some((node, idx)) = stack.pop() {
            let next = edges.get(&node).and_then(|v| v.get(idx)).cloned();
            match next {
                None => {
                    colour.insert(node, 2);
                }
                Some((to, span)) => {
                    stack.push((node, idx + 1));
                    match colour.get(&to).copied() {
                        Some(1) => d.push(
                            Diagnostic::error(span, format!("emit cycle: `{}` leads back to itself", to.1))
                                .with_help("an `on emit` chain must not loop; break the cycle"),
                        ),
                        Some(_) => {}
                        None => {
                            colour.insert(to.clone(), 1);
                            stack.push((to, 0));
                        }
                    }
                }
            }
        }
    }
}

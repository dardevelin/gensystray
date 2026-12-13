// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `gensystray migrate`: rewrites a v2 config so it behaves the same under v3.
//!
//! Edits are applied to the original text by span, so comments and layout survive. What changes:
//! - named sections whose items v2 sorted by name get `sort = "name"`;
//! - plain signals that v2 delivered across instances become `global.` signals, under a name no
//!   other signal uses;
//! - a live item's explicit `signal_name` keeps the name v2 gave it (v2 cleaned it like a label:
//!   `global.CPU` was `global_cpu`);
//! - quoted booleans and integers lose their quotes;
//! - comments mark the places where v3 behaves differently (`independent`, live-signal listeners).

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{Node, Scalar, Value, parse};
use crate::diag::Diagnostics;
use crate::lower::{explicit_signal, sanitize_signal};

/// The result of a migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migrated {
    pub text: String,
    pub edits: usize,
    pub notes: Vec<String>,
}

#[derive(Debug)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

const BOOL_KEYS: &[&str] = &["expanded", "show_label", "watch", "hierarchy", "hierarchy_expanded", "independent"];
const INT_KEYS: &[&str] = &["order", "depth", "max_emit_depth"];

fn block(n: &Node) -> &[Node] {
    match &n.value {
        Value::Block(b, _) => b,
        _ => &[],
    }
}

fn find<'a>(nodes: &'a [Node], key: &str) -> Option<&'a Node> {
    nodes.iter().rev().find(|n| n.key.text == key)
}

fn scalar(n: &Node) -> Option<&Scalar> {
    match &n.value {
        Value::Scalar(s) => Some(s),
        _ => None,
    }
}

fn line_start(src: &str, at: usize) -> usize {
    src[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn indent_of(src: &str, at: usize) -> String {
    let ls = line_start(src, at);
    src[ls..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

/// Encodes `s` as a UCL string literal in the same style as the original token.
fn encode_like(src: &str, s: &Scalar, value: &str) -> String {
    let orig = &src[s.span.start as usize..s.span.end as usize];
    if s.heredoc {
        let term = orig[2..].chars().take_while(char::is_ascii_uppercase).collect::<String>();
        return format!("<<{term}\n{value}\n{term}");
    }
    if orig.starts_with('\'') {
        return format!("'{}'", value.replace('\'', "\\'"));
    }
    let mut o = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

struct Ctx<'s> {
    src: &'s str,
    edits: Vec<Edit>,
    notes: Vec<String>,
}

impl Ctx<'_> {
    /// Adds `# gensystray 3: text` above the line of `at`, unless a previous run already did.
    fn comment_above(&mut self, at: usize, text: &str) {
        let ls = line_start(self.src, at);
        let comment = format!("# gensystray 3: {text}");
        let above = self.src[..ls].strip_suffix('\n').map(|b| &b[line_start(b, b.len())..]);
        if above.is_some_and(|l| l.trim() == comment) {
            return;
        }
        let ind = indent_of(self.src, at);
        self.edits.push(Edit { start: ls, end: ls, text: format!("{ind}{comment}\n") });
    }
}

/// Signals per instance: (emitted, listened-to with the label span).
#[derive(Default)]
struct SigUse<'a> {
    emitted: BTreeSet<String>,
    live: BTreeSet<String>,
    emit_values: Vec<&'a Scalar>,
    listeners: Vec<&'a Scalar>,
    /// Live items: the name v2 gave their signal, the name v3 gives it, their `signal_name` value if
    /// set, and the `live` block. The two names differ only for an explicit `global.` name.
    producers: Vec<(String, String, Option<&'a Scalar>, &'a Node)>,
}

fn collect_signals<'a>(nodes: &'a [Node], u: &mut SigUse<'a>) {
    for n in nodes {
        match n.key.text.as_str() {
            "emit" => {
                if let Some(s) = find(block(n), "signal").and_then(scalar) {
                    u.emitted.insert(s.text.clone());
                    u.emit_values.push(s);
                }
            }
            "on" if n.labels.first().is_some_and(|l| l.text == "emit") => {
                if let Some(l) = n.labels.get(1) {
                    u.listeners.push(l);
                }
            }
            "item" => {
                if let Some(live) = find(block(n), "live") {
                    let explicit = find(block(live), "signal_name").and_then(scalar);
                    // v2 cleaned an explicit name exactly like a label
                    let label = n.labels.first().map(|l| sanitize_signal(&l.text)).unwrap_or_default();
                    let v2 = explicit.map_or_else(|| label.clone(), |s| sanitize_signal(&s.text));
                    let v3 = explicit.map_or(label, |s| explicit_signal(&s.text));
                    u.producers.push((v2, v3, explicit, live));
                }
            }
            _ => {}
        }
        if let Value::Block(b, _) = &n.value {
            collect_signals(b, u);
        }
    }
}

fn walk(cx: &mut Ctx<'_>, nodes: &[Node], path: &mut Vec<String>, live_signals: &BTreeSet<String>) {
    for n in nodes {
        let key = n.key.text.as_str();
        // Quoted booleans and integers.
        if let Some(s) = scalar(n)
            && s.quoted
            && !s.heredoc
        {
            let bare = (BOOL_KEYS.contains(&key) && matches!(s.text.as_str(), "true" | "false"))
                || (INT_KEYS.contains(&key) && s.text.parse::<i64>().is_ok());
            if bare {
                cx.edits.push(Edit { start: s.span.start as usize, end: s.span.end as usize, text: s.text.clone() });
            }
        }
        if key == "independent" && path.last().is_some_and(|p| p == "live") {
            cx.comment_above(
                n.span.start as usize,
                "every live item has its own exact timer; `independent` has no effect",
            );
        }
        if key == "on"
            && n.labels.first().is_some_and(|l| l.text == "emit")
            && let Some(sig) = n.labels.get(1)
            && live_signals.contains(&sig.text)
        {
            cx.comment_above(
                n.span.start as usize,
                "a live item's signal now fires only when its text changes (v2: every refresh)",
            );
        }
        if key == "section" && !path.iter().any(|p| p == "section") {
            sort_check(cx, n);
        }
        if let Value::Block(b, _) = &n.value {
            let seg = if key == "on" {
                match n.labels.first().map(|l| l.text.as_str()) {
                    Some("emit") => "on:emit".to_owned(),
                    Some(w) if w.starts_with("watch-") => "on:watch".to_owned(),
                    _ => "on".to_owned(),
                }
            } else {
                key.to_owned()
            };
            path.push(seg);
            walk(cx, b, path, live_signals);
            path.pop();
        }
    }
}

/// v2 sorted the unordered items of a named section by name (separators included).
fn sort_check(cx: &mut Ctx<'_>, sec: &Node) {
    let Value::Block(body, bspan) = &sec.value else { return };
    if find(body, "sort").is_some() {
        return;
    }
    // (name, is separator)
    let unordered: Vec<(&str, bool)> = body
        .iter()
        .filter(|n| n.key.text == "item")
        .filter(|n| find(block(n), "order").is_none() || find(block(n), "separator").is_some())
        .filter_map(|n| n.labels.first().map(|l| (l.text.as_str(), find(block(n), "separator").is_some())))
        .collect();
    // v3 `sort = "name"` sorts each group between separators; separators stay in place.
    let mut v3 = unordered.clone();
    for group in v3.split_mut(|(_, sep)| *sep) {
        group.sort_by(|a, b| crate::natural::cmp(a.0, b.0));
    }
    let mut v2 = unordered.clone();
    v2.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let name = sec.labels.first().map_or("", |l| l.text.as_str());
    if v2 != v3 && v2 != unordered {
        cx.notes.push(format!(
            "section \"{name}\": v2 sorted separators together with items; v3 keeps separators in place \
             and sorts numbers by value (file2 before file10)"
        ));
    }
    if v3 == unordered {
        return;
    }
    let open = bspan.start as usize + 1;
    let child_indent = body.first().map_or_else(
        || format!("{}  ", indent_of(cx.src, sec.span.start as usize)),
        |c| indent_of(cx.src, c.span.start as usize),
    );
    cx.edits.push(Edit {
        start: open,
        end: open,
        text: format!(
            "\n{child_indent}sort = \"name\"  # gensystray 3: keeps the v2 order (by name); remove for declaration order"
        ),
    });
    cx.notes.push(format!("section \"{name}\": added sort = \"name\" to keep the v2 item order"));
}

/// Migrates a config. Fails only when the file does not parse at all.
pub fn migrate(src: &str) -> Result<Migrated, Diagnostics> {
    let nodes = parse(src).map_err(|e| Diagnostics(vec![e]))?;
    let mut cx = Ctx { src, edits: Vec::new(), notes: Vec::new() };

    // Signals: per instance (or the single root scope).
    let multi = nodes.iter().any(|n| n.key.text == "instance");
    let scopes: Vec<&[Node]> =
        if multi { nodes.iter().filter(|n| n.key.text == "instance").map(block).collect() } else { vec![&nodes[..]] };
    let uses: Vec<SigUse<'_>> = scopes
        .iter()
        .map(|s| {
            let mut u = SigUse::default();
            collect_signals(s, &mut u);
            u
        })
        .collect();
    let mut uses = uses;
    // An explicit `signal_name = "global.x"` means `global_x` to v2 and `global.x` to v3. Keep the v2
    // name only where a listener needs it and none listens to the v3 name, so a config already
    // written for v3 (or migrated before) is left as it is.
    let listened: BTreeSet<String> = uses.iter().flat_map(|u| u.listeners.iter().map(|l| l.text.clone())).collect();
    for u in &mut uses {
        for p in &mut u.producers {
            let keep_v2 = p.0 != p.1 && listened.contains(&p.0) && !listened.contains(&p.1);
            if !keep_v2 {
                p.0 = p.1.clone();
            }
            u.emitted.insert(p.0.clone());
            u.live.insert(p.0.clone());
        }
    }
    let uses = uses;
    let mut all_live = BTreeSet::new();
    for u in &uses {
        all_live.extend(u.live.iter().cloned());
    }
    // v2 delivered plain signals to every instance: keep that by making cross-instance ones global.
    let mut cross: BTreeSet<String> = BTreeSet::new();
    for (i, u) in uses.iter().enumerate() {
        for l in &u.listeners {
            let name = &l.text;
            // also when this instance emits it too: v2 delivered the other instances' signals as well
            if name.starts_with("global.") {
                continue;
            }
            if uses.iter().enumerate().any(|(j, o)| j != i && o.emitted.contains(name)) {
                cross.insert(name.clone());
            }
        }
    }
    // v2 delivered no `global.` emit to any listener, so those names are separate signals: a promoted
    // signal must not take one of them, or v3 would merge the two.
    let mut taken: BTreeSet<&str> = uses
        .iter()
        .flat_map(|u| u.emit_values.iter().chain(&u.listeners).map(|s| s.text.as_str()))
        .filter(|t| t.starts_with("global."))
        .collect();
    if !taken.is_empty() {
        let names: Vec<&str> = taken.iter().copied().collect();
        cx.notes.push(format!(
            "v2 delivered `global.` emits to no listener; v3 delivers them to every instance: {}",
            names.join(", ")
        ));
    }
    let mut promoted: BTreeMap<&str, String> = BTreeMap::new();
    for name in &cross {
        let wanted = format!("global.{name}");
        let mut global = wanted.clone();
        let mut n = 2;
        while taken.contains(global.as_str()) {
            global = format!("global.{name}_{n}");
            n += 1;
        }
        if global == wanted {
            cx.notes.push(format!(
                "signal `{name}` crosses instances; renamed to `{global}` (v3 keeps plain signals inside their instance)"
            ));
        } else {
            cx.notes.push(format!(
                "signal `{name}` crosses instances; renamed to `{global}`, because `{wanted}` is another signal"
            ));
        }
        promoted.insert(name, global);
    }
    for (name, global) in &promoted {
        taken.insert(global);
        for u in &uses {
            for s in u.emit_values.iter().chain(u.listeners.iter()).filter(|s| s.text == *name) {
                cx.edits.push(Edit {
                    start: s.span.start as usize,
                    end: s.span.end as usize,
                    text: encode_like(src, s, global),
                });
            }
        }
    }
    // A live item emits its signal without an `emit` block: name it in `signal_name` when v3 would
    // otherwise give it another name than v2 did (promoted, or an explicit `global.` name).
    for u in &uses {
        for (v2_name, _, explicit, live) in &u.producers {
            let wanted = promoted.get(v2_name.as_str()).unwrap_or(v2_name);
            let v3_name = explicit.map_or_else(|| v2_name.clone(), |s| explicit_signal(&s.text));
            if *wanted == v3_name {
                continue;
            }
            match (explicit, &live.value) {
                (Some(s), _) => {
                    if !promoted.contains_key(v2_name.as_str()) {
                        cx.notes.push(format!(
                            "signal_name \"{}\": v2 named this signal `{v2_name}`; kept that name",
                            s.text
                        ));
                    }
                    cx.edits.push(Edit {
                        start: s.span.start as usize,
                        end: s.span.end as usize,
                        text: encode_like(src, s, wanted),
                    });
                }
                (None, Value::Block(body, bspan)) => {
                    let open = bspan.start as usize + 1;
                    let indent = body.first().map_or_else(
                        || format!("{}  ", indent_of(src, live.span.start as usize)),
                        |c| indent_of(src, c.span.start as usize),
                    );
                    cx.edits.push(Edit {
                        start: open,
                        end: open,
                        text: format!("\n{indent}signal_name = \"{wanted}\""),
                    });
                }
                (None, _) => {}
            }
        }
    }

    // v2 sent `watch.<section>.<event>`, with the file path, whenever an `on watch-*` block ran
    let mut watch_listeners: BTreeSet<&str> = BTreeSet::new();
    for u in &uses {
        for l in &u.listeners {
            if l.text.starts_with("watch.") && !uses.iter().any(|o| o.emitted.contains(&l.text)) {
                watch_listeners.insert(&l.text);
            }
        }
    }
    for name in watch_listeners {
        let event = name.rsplit('.').next().unwrap_or("create");
        cx.notes.push(format!(
            "on emit \"{name}\": v2 sent this signal when an `on watch-{event}` block ran; v3 does not. \
             To keep it, add emit {{ signal = \"{name}\" value = \"{{filepath}}\" }} to that `on watch-{event}` block"
        ));
    }

    walk(&mut cx, &nodes, &mut Vec::new(), &all_live);

    let mut edits = cx.edits;
    edits.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
    edits.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.text == b.text);
    let mut text = src.to_owned();
    for e in &edits {
        text.replace_range(e.start..e.end, &e.text);
    }
    // v2 ran an emit cycle until its depth bound; v3 refuses the config, so say where
    let (_, diagnostics) = crate::load(&text);
    for d in diagnostics.iter().filter(|d| d.message.starts_with("emit cycle")) {
        cx.notes.push(format!(
            "{}: v2 ran this cycle until `max_emit_depth` (16 emits by default); v3 refuses it, so break the cycle",
            d.message
        ));
    }
    Ok(Migrated { text, edits: edits.len(), notes: cx.notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load;
    use crate::model::{Config, ItemKind, Section};

    fn names(src: &str) -> Vec<String> {
        let (c, d) = load(src);
        let c = c.unwrap_or_else(|| panic!("{}", d.render("t", src)));
        c.instances[0].sections.iter().flat_map(|s| s.items.iter().map(|i| i.name.clone())).collect()
    }

    /// Seventh review, finding 3: migrating a migrated config changes nothing.
    #[test]
    fn migrating_twice_changes_nothing() {
        let v2 = r#"
instance "a" { tray { icon = "gensystray" } item "CPU" { live { refresh = "5s" update_label = "load" } } }
instance "b" { tray { icon = "gensystray" } section "S" { on emit "cpu" { command = "z" } } }
"#;
        let once = migrate(v2).unwrap();
        assert_eq!(migrate(&once.text).unwrap().text, once.text, "the second migration undid the first");
    }

    /// Seventh review, finding 3: a config written for v3 keeps its global live signal.
    #[test]
    fn a_v3_global_signal_name_stays_connected() {
        let v3 = r#"
instance "a" { tray { icon = "gensystray" } item "CPU" { live { refresh = "5s" update_label = "load" signal_name = "global.cpu" } } }
instance "b" { tray { icon = "gensystray" } section "S" { on emit "global.cpu" { command = "z" } } }
"#;
        let m = migrate(v3).unwrap();
        let (_, d) = load(&m.text);
        assert!(
            !d.iter().any(|x| x.message.contains("nothing emits")),
            "migrate disconnected the listener:\n{}",
            m.text
        );
    }

    /// Seventh review, finding 11: v2 ran an emit cycle to its depth bound, v3 refuses it, and
    /// migrate says so.
    #[test]
    fn an_emit_cycle_is_explained() {
        let v2 = r#"
tray { icon = "gensystray" }
section "S" {
    item "i" { command = "true" emit { signal = "a" } }
    on emit "a" { command = "true" emit { signal = "b" } }
    on emit "b" { command = "true" emit { signal = "a" } }
}
"#;
        let m = migrate(v2).unwrap();
        assert!(m.notes.iter().any(|n| n.contains("emit cycle") && n.contains("max_emit_depth")), "{:?}", m.notes);
    }

    /// Seventh review, finding 11: v2 sent `watch.<section>.<event>` when an `on watch-*` block
    /// ran; v3 does not, and migrate says what to add.
    #[test]
    fn a_v2_watch_signal_listener_is_explained() {
        let v2 = r#"
tray { icon = "gensystray" }
section "Notes" {
    populate { pattern = "/tmp/notes/*.md" watch = true }
    on watch-create { command = "true" }
    on emit "watch.notes.create" { command = "echo {value}" }
}
"#;
        let m = migrate(v2).unwrap();
        assert!(
            m.notes.iter().any(|n| n.contains("watch.notes.create") && n.contains("on watch-create")),
            "{:?}",
            m.notes
        );
    }

    #[test]
    fn keeps_v2_alphabetical_order_in_named_sections() {
        let src = "section \"S\" {\n    item \"b\" { command = \"x\" }\n    item \"a\" { command = \"x\" }\n}\n";
        let m = migrate(src).unwrap();
        assert!(m.text.contains("    sort = \"name\""), "{}", m.text);
        assert_eq!(names(&m.text), ["a", "b"]);
        assert_eq!(migrate(&m.text).unwrap().edits, 0, "migration is idempotent");
    }

    #[test]
    fn separators_stay_in_place_and_need_no_sort() {
        let src = "section \"S\" {\n    item \"A\" { command = \"a\" }\n    item \"--\" { separator = true }\n    item \"B\" { command = \"b\" }\n}\n";
        let m = migrate(src).unwrap();
        assert!(!m.text.contains("sort ="), "{}", m.text);
        assert!(m.notes.iter().any(|n| n.contains("keeps separators in place")), "{:?}", m.notes);
        assert_eq!(names(&m.text), ["A", "--", "B"]);
    }

    #[test]
    fn makes_cross_instance_signals_global() {
        let src = r#"
instance "a" { item "x" { command = "y" emit { signal = "done" } } }
instance "b" { section "S" { on emit "done" { command = "z" } } }
"#;
        let m = migrate(src).unwrap();
        assert_eq!(m.text.matches("global.done").count(), 2, "{}", m.text);
        let (_, d) = load(&m.text);
        assert!(!d.iter().any(|x| x.message.contains("nothing emits")));
    }

    #[test]
    fn makes_a_live_signal_global_when_another_instance_listens() {
        let src = r#"
instance "a" { item "CPU" { live { refresh = "5s" update_label = "load" } } }
instance "b" { section "S" { on emit "cpu" { command = "z" } } }
"#;
        let m = migrate(src).unwrap();
        assert!(m.text.contains(r#"signal_name = "global.cpu""#), "{}", m.text);
        assert!(m.text.contains(r#"on emit "global.cpu""#), "{}", m.text);
        let (c, d) = load(&m.text);
        assert!(!d.iter().any(|x| x.message.contains("nothing emits")), "{}", d.render("m", &m.text));
        let c = c.unwrap();
        let ItemKind::Action { live: Some(live), .. } = &c.instances[0].sections[0].items[0].kind else { panic!() };
        assert_eq!(live.signal, "global.cpu");
    }

    #[test]
    fn a_local_producer_does_not_hide_one_in_another_instance() {
        let src = r#"
instance "a" { item "CPU" { live { refresh = "5s" update_label = "load" } } }
instance "b" { item "CPU" { live { refresh = "5s" update_label = "load" } }
               section "S" { on emit "cpu" { command = "z" } } }
"#;
        let m = migrate(src).unwrap();
        assert_eq!(m.text.matches(r#"signal_name = "global.cpu""#).count(), 2, "{}", m.text);
        assert!(m.text.contains(r#"on emit "global.cpu""#), "{}", m.text);
    }

    /// Third review: an item label starting with `global.` is no explicit name; v2 made it `global_cpu`.
    #[test]
    fn an_item_label_starting_with_global_keeps_its_v2_signal() {
        let src = r#"
instance "a" { item "global.CPU" { live { refresh = "5s" update_label = "load" } } }
instance "b" { section "S" { on emit "global_cpu" { command = "z" } } }
"#;
        let m = migrate(src).unwrap();
        assert!(m.text.contains(r#"signal_name = "global.global_cpu""#), "{}", m.text);
        assert!(m.text.contains(r#"on emit "global.global_cpu""#), "{}", m.text);
    }

    fn load_migrated(m: &Migrated) -> Config {
        let (c, d) = load(&m.text);
        c.unwrap_or_else(|| panic!("{}", d.render("m", &m.text)))
    }

    fn named_section<'a>(c: &'a Config, instance: usize, label: &str) -> &'a Section {
        c.instances[instance].sections.iter().find(|s| s.label.as_deref() == Some(label)).expect("missing section")
    }

    fn assert_live_connection(c: &Config, listener_instance: usize) -> &str {
        let ItemKind::Action { live: Some(live), .. } = &c.instances[0].sections[0].items[0].kind else {
            panic!("missing live producer");
        };
        let listener = &named_section(c, listener_instance, "Monitor").on_emit[0].signal;
        assert_eq!(live.signal, listener.0, "live producer and listener must use the same signal");
        assert!(listener_instance == 0 || listener.is_global(), "signal must cross instances");
        &live.signal
    }

    /// Sixth review, M1: an explicit `signal_name` keeps the name v2 cleaned it to.
    #[test]
    fn an_explicit_global_signal_name_keeps_its_v2_listener() {
        let src = r#"
item "Load" { live { refresh = "5s"; update_label = "load"; signal_name = "global.CPU" } }
section "Monitor" { on emit "global_cpu" { command = "display {value}" } }
"#;
        let m = migrate(src).expect("valid v2 config");
        assert_live_connection(&load_migrated(&m), 0);
    }

    #[test]
    fn an_explicit_global_signal_name_reaches_its_v2_listener_in_another_instance() {
        let src = r#"
instance "a" {
    item "Load" { live { refresh = "5s"; update_label = "load"; signal_name = "global.CPU" } }
}
instance "b" { section "Monitor" { on emit "global_cpu" { command = "display {value}" } } }
"#;
        let m = migrate(src).expect("valid v2 config");
        assert_live_connection(&load_migrated(&m), 1);
    }

    /// Sixth review, M2: a promoted signal never takes the name of another `global.` signal.
    #[test]
    fn a_promoted_signal_does_not_merge_with_an_existing_global_one() {
        let src = r#"
instance "a" {
    item "CPU" { live { refresh = "5s"; update_label = "load" } }
}
instance "b" { section "Monitor" { on emit "cpu" { command = "display {value}" } } }
instance "c" {
    section "Manual" {
        item "Send" {
            command = "send"
            emit { signal = "global.cpu"; value = "manual" }
        }
        on emit "global.cpu" { command = "log {value}" }
    }
}
"#;
        let m = match migrate(src) {
            Ok(m) => m,
            Err(d) => {
                assert!(d.has_errors() && d.iter().any(|e| e.message.contains("cpu")), "{}", d.render("v2", src));
                return;
            }
        };
        assert!(m.notes.iter().any(|n| n.contains("no listener") && n.contains("global.cpu")), "{:?}", m.notes);
        let c = load_migrated(&m);
        let live = assert_live_connection(&c, 1);
        let manual = named_section(&c, 2, "Manual");
        let ItemKind::Action { emit: Some(emit), .. } = &manual.items[0].kind else {
            panic!("missing manual producer");
        };
        assert_eq!(emit.signal, manual.on_emit[0].signal);
        assert_ne!(live, emit.signal.0, "promotion merged v2 signals `cpu` and `global.cpu`");
    }

    #[test]
    fn placeholders_in_substitutions_load_unchanged() {
        let src = r#"section "S" { on emit "go" { command = "echo $(basename {value}) '{value}'" } item "i" { command = "c" emit { signal = "go" } } }"#;
        let m = migrate(src).unwrap();
        assert!(m.text.contains("$(basename {value})"), "{}", m.text);
        assert!(load(&m.text).0.is_some());
    }

    #[test]
    fn unquotes_booleans_and_comments_independent() {
        let src = "item \"c\" {\n  order = \"2\"\n  live {\n    refresh = \"1s\"\n    independent = \"true\"\n    update_label = \"date\"\n  }\n}\n";
        let m = migrate(src).unwrap();
        assert!(m.text.contains("order = 2"));
        assert!(m.text.contains("    # gensystray 3: every live item"));
        assert!(m.text.contains("independent = true"));
        let (c, d) = load(&m.text);
        assert!(!d.has_errors());
        assert!(matches!(c.unwrap().instances[0].sections[0].items[0].kind, ItemKind::Action { .. }));
    }

    #[test]
    fn every_example_migrates_and_still_loads() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "cfg") {
                let src = std::fs::read_to_string(&p).unwrap();
                let m = migrate(&src).unwrap();
                let (c, d) = load(&m.text);
                assert!(c.is_some(), "{}:\n{}\n{}", p.display(), d.render("m", &m.text), m.text);
            }
        }
    }
}

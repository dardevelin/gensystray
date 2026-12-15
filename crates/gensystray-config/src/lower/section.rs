// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Sections, their `on` blocks, and `populate`.

use super::item::{lower_items, refresh_on};
use super::keys::{
    FILE_VARS, KNOWN_ON_SECTION, KNOWN_POP_ITEM, KNOWN_POPULATE, KNOWN_SECTION, LINE_VARS, NO_VARS, VALUE_VARS,
    check_keys,
};
use super::tray::open_rules;
use super::value::{
    block, boolean, duration, emit, find, integer, is_false, is_true, notify, plain_string, single_command, string,
};
use super::{DEFAULT_GLOB_DEPTH, DEFAULT_TIMEOUT_MS};
use crate::ast::{Node, Value};
use crate::diag::{Diagnostic, Diagnostics, Span};
use crate::model::{
    EntryKind, GlobSource, Interval, Lines, MAX_DEPTH, OnEmit, OnWatch, PopSort, Populate, Pos, Rest, Section, Signal,
    Sort, Source, WatchKind,
};
use crate::template::Template;
use std::num::NonZeroU32;

pub(super) fn lower_section(label: String, nodes: &[Node], span: Span, d: &mut Diagnostics) -> (Section, Option<i64>) {
    let span = Pos(span);
    check_keys(nodes, KNOWN_SECTION, "section", d);
    let flag = |k: &str, dflt: bool, d: &mut Diagnostics| find(nodes, k).and_then(|n| boolean(n, d)).unwrap_or(dflt);
    let expanded = flag("expanded", false, d);
    let show_label = flag("show_label", true, d);
    let hierarchy_expanded = flag("hierarchy_expanded", false, d);
    let order = find(nodes, "order").and_then(|n| integer(n, d));
    let lines = match find(nodes, "separators").map(|n| &n.value) {
        None => Lines::Both,
        Some(Value::Scalar(s)) if !s.quoted && is_true(&s.text) => Lines::Both,
        Some(Value::Scalar(s)) if !s.quoted && is_false(&s.text) => Lines::None,
        Some(Value::Scalar(s)) => match s.text.as_str() {
            "top" => Lines::Top,
            "bottom" => Lines::Bottom,
            "none" | "false" => Lines::None,
            "both" | "true" => Lines::Both,
            other => {
                d.push(
                    Diagnostic::warning(s.span, format!("unknown `separators` value `{other}`; using both"))
                        .with_help("use true, false, \"top\", \"bottom\", \"both\" or \"none\""),
                );
                Lines::Both
            }
        },
        Some(other) => {
            d.push(Diagnostic::error(
                other.span(),
                format!("`separators` expects a boolean or a string, found {}", other.kind()),
            ));
            Lines::Both
        }
    };
    let sort = match find(nodes, "sort") {
        None => Sort::Declared,
        Some(n) => match string(n, d).as_deref() {
            // "alphabetical" and "linear" are the names from the 2.0 plans.
            Some("name" | "alphabetical" | "natural") => Sort::Name,
            Some("declared" | "linear") | None => Sort::Declared,
            Some(other) => {
                d.push(
                    Diagnostic::error(n.value.span(), format!("unknown sort `{other}`"))
                        .with_help("use \"declared\" (or \"linear\") or \"name\" (or \"alphabetical\")"),
                );
                Sort::Declared
            }
        },
    };
    let items = lower_items(nodes, sort, d);
    let populates: Vec<Populate> =
        nodes.iter().filter(|n| n.key.text == "populate").filter_map(|n| lower_populate(n, d)).collect();
    let mut on_watch = Vec::new();
    let mut on_emit = Vec::new();
    for n in nodes.iter().filter(|n| n.key.text == "on") {
        lower_on_section(n, &mut on_watch, &mut on_emit, d);
    }
    if !on_watch.is_empty() && !populates.iter().any(|p| p.glob().is_some_and(|g| g.watch)) {
        d.push(Diagnostic::error(
            on_watch[0].span.0,
            "`on watch-*` needs a `populate` block with `watch = true` in this section",
        ));
    }
    let open_with = find(nodes, "open_with").map(|n| open_rules(n, d)).unwrap_or_default();
    let sec = Section {
        open_with,
        label: Some(label),
        expanded,
        show_label,
        lines,
        hierarchy_expanded,
        items,
        populates,
        on_watch,
        on_emit,
        span,
    };
    (sec, order)
}

pub(super) fn lower_on_section(n: &Node, on_watch: &mut Vec<OnWatch>, on_emit: &mut Vec<OnEmit>, d: &mut Diagnostics) {
    let Some(first) = n.labels.first() else {
        d.push(
            Diagnostic::error(n.key.span, "`on` needs an event")
                .with_help("use `on watch-change`, `on watch-create`, `on watch-delete` or `on emit \"signal\"`"),
        );
        return;
    };
    let Some(body) = block(n, d) else { return };
    check_keys(body, KNOWN_ON_SECTION, "on block", d);
    let watch = match first.text.as_str() {
        "watch-change" => Some(WatchKind::Change),
        "watch-create" => Some(WatchKind::Create),
        "watch-delete" => Some(WatchKind::Delete),
        "emit" => None,
        other => {
            d.push(
                Diagnostic::error(first.span, format!("unknown event `{other}`"))
                    .with_help("use watch-change, watch-create, watch-delete or emit \"signal\""),
            );
            return;
        }
    };
    if let Some(kind) = watch {
        let command = find(body, "command").and_then(|c| single_command(c, FILE_VARS, d));
        let emit = find(body, "emit").and_then(|e| emit(e, FILE_VARS, d));
        let notify = notify(body, FILE_VARS, d);
        if command.is_none() && emit.is_none() && notify.is_none() {
            d.push(Diagnostic::warning(n.key.span, "this `on` block has neither `command` nor `emit`"));
        }
        on_watch.push(OnWatch { kind, command, emit, notify, span: Pos(n.span) });
        return;
    }
    let Some(sig) = n.labels.get(1) else {
        d.push(Diagnostic::error(first.span, "`on emit` needs a signal name").with_help("on emit \"deploy\" { ... }"));
        return;
    };
    if sig.text.is_empty() {
        d.push(Diagnostic::error(sig.span, "signal name is empty"));
        return;
    }
    let command = find(body, "command").and_then(|c| single_command(c, VALUE_VARS, d));
    let emit = find(body, "emit").and_then(|e| emit(e, VALUE_VARS, d));
    let notify = notify(body, VALUE_VARS, d);
    on_emit.push(OnEmit { signal: Signal(sig.text.clone()), command, emit, notify, span: Pos(n.span) });
}

pub(super) fn lower_populate(n: &Node, d: &mut Diagnostics) -> Option<Populate> {
    let body = block(n, d)?;
    check_keys(body, KNOWN_POPULATE, "populate", d);
    let from = find(body, "from").and_then(|f| string(f, d));
    // `from` may be left out when the source is obvious.
    let from = from.or_else(|| {
        if find(body, "pattern").is_some() {
            Some("glob".into())
        } else if find(body, "file").is_some() {
            Some("lines".into())
        } else if find(body, "command").is_some() {
            Some("command".into())
        } else {
            None
        }
    });
    let (source, vars) = match from.as_deref() {
        Some("glob") => (Source::Glob(glob_source(n, body, d)?), FILE_VARS),
        Some("command") => {
            let Some(c) = find(body, "command") else {
                d.push(
                    Diagnostic::error(n.key.span, "`from = \"command\"` needs `command`")
                        .with_help("command = \"ls ~/projects\"  (one item per output line)"),
                );
                return None;
            };
            let command = single_command(c, NO_VARS, d)?;
            let refresh = find(body, "refresh").and_then(|r| duration(r, d));
            let timeout = find(body, "timeout")
                .and_then(|t| duration(t, d))
                .unwrap_or(Interval::from_ms_clamped(DEFAULT_TIMEOUT_MS));
            (Source::Command { command, refresh, timeout }, LINE_VARS)
        }
        Some("lines") => {
            let file = find(body, "file").and_then(|f| string(f, d)).unwrap_or_default();
            if file.is_empty() {
                d.push(
                    Diagnostic::error(n.key.span, "`from = \"lines\"` needs a non-empty `file`")
                        .with_help("file = \"~/.cache/hosts.txt\"  (one item per line; the file is watched)"),
                );
                return None;
            }
            (Source::Lines { file }, LINE_VARS)
        }
        Some(other) => {
            d.push(
                Diagnostic::error(find(body, "from").map_or(n.key.span, |f| f.value.span()), format!("unknown populate source `{other}`"))
                    .with_help("use from = \"glob\" (files and folders), \"command\" (output lines) or \"lines\" (lines of a file)"),
            );
            return None;
        }
        None => {
            d.push(
                Diagnostic::error(n.key.span, "`populate` needs a source")
                    .with_help("from = \"glob\" with `pattern`, \"command\" with `command`, or \"lines\" with `file`"),
            );
            return None;
        }
    };
    let is_glob = matches!(source, Source::Glob(_));
    for k in ["refresh", "timeout"] {
        if let (true, Some(x)) = (!matches!(source, Source::Command { .. }), find(body, k)) {
            d.push(Diagnostic::warning(x.key.span, format!("`{k}` only applies to `from = \"command\"`")));
        }
    }
    let sort = match find(body, "sort") {
        None if is_glob => PopSort::Name,
        None => PopSort::None,
        Some(x) => match string(x, d).as_deref() {
            Some("name" | "alphabetical" | "natural") | None => PopSort::Name,
            Some("newest") if is_glob => PopSort::Newest,
            Some("oldest") if is_glob => PopSort::Oldest,
            Some("none" | "declared" | "linear") => PopSort::None,
            Some(other @ ("newest" | "oldest")) => {
                d.push(Diagnostic::error(x.value.span(), format!("`sort = \"{other}\"` needs a glob source")));
                PopSort::None
            }
            Some(other) => {
                d.push(
                    Diagnostic::error(x.value.span(), format!("unknown sort `{other}`"))
                        .with_help("use \"name\", \"newest\", \"oldest\" or \"none\""),
                );
                PopSort::Name
            }
        },
    };
    let show = show_count(body, d);
    let rest = find(body, "rest").map_or(Rest::More, |x| {
        let rest = match string(x, d).as_deref() {
            Some("hide") => Rest::Hide,
            Some("more") | None => Rest::More,
            Some(other) => {
                d.push(
                    Diagnostic::error(x.value.span(), format!("unknown `rest` `{other}`"))
                        .with_help("use \"more\" (one More… submenu) or \"hide\""),
                );
                Rest::More
            }
        };
        if show.is_none() {
            d.push(
                Diagnostic::warning(x.value.span(), "`rest` does nothing when the list shows all its entries")
                    .with_help("add `show = N` to show N entries"),
            );
        }
        rest
    });
    let default_label = if is_glob { "{filename}" } else { "{label}" };
    let (mut label, mut command, mut in_terminal) = (Template::parse_plain(default_label, vars), None, false);
    if let Some(item) = find(body, "item")
        && let Some(ib) = block(item, d)
    {
        check_keys(ib, KNOWN_POP_ITEM, "populate item", d);
        if let Some(l) = find(ib, "label")
            && let Some(text) = plain_string(l, vars, d)
        {
            label = Template::parse_plain(&text, vars);
        }
        command = find(ib, "command").and_then(|c| single_command(c, vars, d));
        in_terminal = find(ib, "in_terminal").and_then(|x| boolean(x, d)).unwrap_or(false);
    }
    Some(Populate {
        source,
        sort,
        show,
        rest,
        label,
        command,
        in_terminal,
        refresh_on_open: refresh_on(body, d),
        span: Pos(n.span),
    })
}

/// v2 read `depth = N` on a pattern such as `~/notes/*.md` as "files named `*.md` in this folder and
/// its subfolders, N levels down". In v3 that is `~/notes/**/*.md`; `depth` then bounds `**`.
/// Only a pattern whose wildcards are all in its last segment, and that has no `**`, is changed.
fn v2_recursive(pattern: &str) -> String {
    let (dir, last) = pattern.rsplit_once('/').unwrap_or(("", pattern));
    let wild = |s: &str| s.contains(['*', '?', '{', '[']);
    if pattern.split('/').any(|s| s == "**") || wild(dir) || !wild(last) {
        return pattern.to_owned();
    }
    if dir.is_empty() && !pattern.starts_with('/') { format!("**/{last}") } else { format!("{dir}/**/{last}") }
}

pub(super) fn glob_source(n: &Node, body: &[Node], d: &mut Diagnostics) -> Option<GlobSource> {
    let pattern = find(body, "pattern").and_then(|p| string(p, d)).unwrap_or_default();
    if pattern.is_empty() {
        d.push(Diagnostic::error(n.key.span, "`populate` needs a non-empty `pattern`"));
        return None;
    }
    let explicit = find(body, "depth").and_then(|x| integer(x, d));
    let depth = match explicit {
        None => DEFAULT_GLOB_DEPTH,
        Some(v) if v < 0 => MAX_DEPTH,
        Some(v) => u8::try_from(v).unwrap_or(MAX_DEPTH).min(MAX_DEPTH),
    };
    let pattern = if explicit.is_some() && depth > 0 { v2_recursive(&pattern) } else { pattern };
    let kind = match find(body, "type") {
        None => EntryKind::File,
        Some(x) => match string(x, d).as_deref() {
            Some("file" | "files") | None => EntryKind::File,
            Some("dir" | "dirs" | "folder" | "folders") => EntryKind::Dir,
            Some("any" | "all") => EntryKind::Any,
            Some(other) => {
                d.push(
                    Diagnostic::error(x.value.span(), format!("unknown entry type `{other}`"))
                        .with_help("use \"file\", \"dir\" or \"any\""),
                );
                EntryKind::File
            }
        },
    };
    let flag = |k: &str, d: &mut Diagnostics| find(body, k).and_then(|x| boolean(x, d)).unwrap_or(false);
    Some(GlobSource { pattern, kind, watch: flag("watch", d), depth, hierarchy: flag("hierarchy", d) })
}

/// `show = N` or `show = "all"` (the default); `limit = N` is its old name.
fn show_count(body: &[Node], d: &mut Diagnostics) -> Option<NonZeroU32> {
    let (x, old) = match (find(body, "show"), find(body, "limit")) {
        (Some(x), old) => {
            if let Some(old) = old {
                d.push(Diagnostic::warning(old.key.span, "`limit` is the old name of `show`; this list uses `show`"));
            }
            (x, false)
        }
        (None, Some(x)) => (x, true),
        (None, None) => return None,
    };
    if let Value::Scalar(s) = &x.value
        && s.text == "all"
        && !old
    {
        return None;
    }
    let count = integer(x, d)?;
    let n = u32::try_from(count).ok().and_then(NonZeroU32::new);
    if n.is_none() {
        d.push(
            Diagnostic::error(x.value.span(), format!("`{}` must be a positive number", x.key.text))
                .with_help("or write `show = \"all\"`"),
        );
    }
    if old {
        d.push(
            Diagnostic::warning(x.key.span, "`limit` is now called `show`")
                .with_help(format!("write `show = {count}`")),
        );
    }
    n
}

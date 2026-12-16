// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Items and their `live` blocks.

use super::DEFAULT_TIMEOUT_MS;
use super::keys::{KNOWN_CHART, KNOWN_ITEM, KNOWN_LIVE, KNOWN_ON_LIVE, NO_VARS, check_keys};
use super::signals::{explicit_signal, sanitize_signal};
use super::value::{
    block, boolean, commands, duration, emit, find, integer, is_false, is_true, notify, number, one_label,
    plain_string, single_command, string, string_list_spans,
};
use crate::ast::{Node, Value};
use crate::diag::{Diagnostic, Diagnostics, Span};
use crate::model::{
    Chart, ChartLabel, ChartStyle, ColorScheme, Command, Interval, Item, ItemKind, Live, Match, OnBlock, OnError, Pos,
    SeparatorStyle, Sort,
};
use crate::request::MIN_INTERVAL_MS;

/// How long a `stream` waits before it starts again, when the `live` block has no `refresh`.
const DEFAULT_STREAM_RESTART_MS: u64 = 5_000;

/// Lowers the `item` entries of a scope and orders them: items with `order` first (ascending, stable),
/// then the rest by `sort`.
pub(super) fn lower_items(nodes: &[Node], sort: Sort, d: &mut Diagnostics) -> Vec<Item> {
    let mut ordered = Vec::new();
    let mut unordered = Vec::new();
    for n in nodes.iter().filter(|n| n.key.text == "item") {
        let Some(name) = one_label(n, "item", d) else { continue };
        let Some(body) = block(n, d) else { continue };
        let (item, order) = lower_item(name, body, n.span, d);
        match order {
            Some(o) => ordered.push((o, item)),
            None => unordered.push(item),
        }
    }
    ordered.sort_by_key(|(o, _)| *o);
    same_keys(ordered.iter().map(|(_, i)| i).chain(&unordered), d);
    if sort == Sort::Name {
        // Separators stay where they are; each group between them is sorted on its own.
        for group in unordered.split_mut(|i| matches!(i.kind, ItemKind::Separator { .. })) {
            group.sort_by(|a, b| crate::natural::cmp(&a.name, &b.name));
        }
    }
    ordered.into_iter().map(|(_, i)| i).chain(unordered).collect()
}

/// Warns when two items of one scope (one menu) have the same `key`: only the first one runs.
fn same_keys<'a>(items: impl Iterator<Item = &'a Item>, d: &mut Diagnostics) {
    let mut seen: Vec<(char, &str)> = Vec::new();
    for item in items {
        let ItemKind::Action { key: Some(k), .. } = &item.kind else { continue };
        match seen.iter().find(|(s, _)| s == k) {
            Some((_, first)) => d.push(
                Diagnostic::warning(item.span.0, format!("`{}` and `{first}` both have key = \"{k}\"", item.name))
                    .with_help(format!("the key runs `{first}`; give `{}` another key", item.name)),
            ),
            None => seen.push((*k, &item.name)),
        }
    }
}

/// `key = "d"`: one letter or digit, kept in lowercase. Anything else is ignored with a warning.
fn menu_key(n: &Node, d: &mut Diagnostics) -> Option<char> {
    let text = string(n, d)?;
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
        _ => {
            d.push(
                Diagnostic::warning(n.value.span(), format!("`key = \"{text}\"` is not one letter or digit; ignored"))
                    .with_help("use a letter or a digit, such as key = \"d\" or key = \"1\""),
            );
            None
        }
    }
}

pub(super) fn lower_item(name: String, nodes: &[Node], span: Span, d: &mut Diagnostics) -> (Item, Option<i64>) {
    let span = Pos(span);
    check_keys(nodes, KNOWN_ITEM, "item", d);
    let order = find(nodes, "order").and_then(|n| integer(n, d));
    if let Some(sep) = find(nodes, "separator") {
        let style = match &sep.value {
            Value::Scalar(s) if !s.quoted && is_true(&s.text) => Some(SeparatorStyle::Plain),
            Value::Scalar(s) if !s.quoted && is_false(&s.text) => None,
            Value::Scalar(s) => Some(match s.text.as_str() {
                "top" => SeparatorStyle::Top,
                "bottom" => SeparatorStyle::Bottom,
                "both" => SeparatorStyle::Both,
                "none" | "true" | "line" => SeparatorStyle::Plain,
                other => {
                    d.push(
                        Diagnostic::warning(s.span, format!("unknown separator style `{other}`; drawing a plain line"))
                            .with_help("use true, \"top\", \"bottom\" or \"both\""),
                    );
                    SeparatorStyle::Plain
                }
            }),
            other => {
                d.push(Diagnostic::error(
                    other.span(),
                    format!("`separator` expects a boolean or a style, found {}", other.kind()),
                ));
                None
            }
        };
        if let Some(style) = style {
            for k in ["command", "emit", "live", "key"] {
                if let Some(n) = find(nodes, k) {
                    d.push(Diagnostic::warning(n.key.span, format!("`{k}` on a separator is ignored")));
                }
            }
            let show_label =
                find(nodes, "show_label").and_then(|n| boolean(n, d)).unwrap_or(style != SeparatorStyle::Plain);
            return (Item { name, kind: ItemKind::Separator { style, show_label }, span }, order);
        }
    }
    let commands = find(nodes, "command").and_then(|n| commands(&n.value, NO_VARS, d)).unwrap_or_default();
    let emit = find(nodes, "emit").and_then(|n| emit(n, NO_VARS, d));
    let notify = notify(nodes, NO_VARS, d);
    let in_terminal = find(nodes, "in_terminal").and_then(|n| boolean(n, d)).unwrap_or(false);
    let key = find(nodes, "key").and_then(|n| menu_key(n, d));
    if commands.is_empty() && emit.is_none() && notify.is_none() && find(nodes, "live").is_none() {
        d.push(
            Diagnostic::warning(span.0, format!("item `{name}` has no `command`; it does nothing when clicked"))
                .with_help("add `command = [...]`, or `separator = true` for a header"),
        );
    }
    let live = match find(nodes, "live") {
        None => None,
        Some(n) => match block(n, d) {
            None => None,
            Some(body) => match lower_live(&name, body, n.key.span, d) {
                Ok(l) => Some(Box::new(l)),
                Err(label) => return (Item { name, kind: ItemKind::Broken { label }, span }, order),
            },
        },
    };
    (Item { name, kind: ItemKind::Action { commands, emit, notify, live, in_terminal, key }, span }, order)
}

pub(super) fn lower_live(item: &str, nodes: &[Node], span: Span, d: &mut Diagnostics) -> Result<Live, String> {
    check_keys(nodes, KNOWN_LIVE, "live", d);
    // Every problem is reported in one pass; `broken` decides at the end.
    let mut broken: Option<&str> = None;
    let label_file = find(nodes, "label_file").and_then(|n| string(n, d)).filter(|s| !s.is_empty());
    let data_file = find(nodes, "data_file").and_then(|n| string(n, d)).filter(|s| !s.is_empty());
    let stream = find(nodes, "stream").and_then(|n| single_command(n, NO_VARS, d));
    let never = Interval::from_ms_clamped(u64::from(Interval::MAX_MS));
    let refresh = match find(nodes, "refresh") {
        Some(r) => duration(r, d).unwrap_or_else(|| {
            broken = Some("[!] invalid refresh");
            never
        }),
        // A file-driven label needs no polling.
        None if label_file.is_some() || data_file.is_some() => never,
        // a stream labels by itself; `refresh` only says when it starts again after it ends
        None if stream.is_some() => Interval::from_ms_clamped(DEFAULT_STREAM_RESTART_MS),
        None => {
            d.push(Diagnostic::error(span, "`live` needs `refresh`").with_help("for example: refresh = \"5s\""));
            broken = Some("[!] missing refresh");
            never
        }
    };
    let timeout = match find(nodes, "timeout") {
        Some(n) => duration(n, d).unwrap_or_else(|| {
            broken = Some("[!] invalid timeout");
            never
        }),
        None => Interval::from_ms_clamped(DEFAULT_TIMEOUT_MS),
    };
    let single = |key: &str, d: &mut Diagnostics| find(nodes, key).and_then(|n| single_command(n, NO_VARS, d));
    let update_label = single("update_label", d);
    let request = find(nodes, "request").map(|n| {
        let r = block(n, d).and_then(|body| super::request::lower_request(body, n.key.span, d));
        if r.is_none() {
            broken = broken.or(Some("[!] invalid request"));
        }
        (n.key.span, r)
    });
    let lua = find(nodes, "lua").and_then(|n| string(n, d)).filter(|s| !s.trim().is_empty());
    let update_tray_icon = single("update_tray_icon", d);
    let update_tooltip = single("update_tooltip", d);
    let commands = find(nodes, "command").and_then(|n| commands(&n.value, NO_VARS, d)).unwrap_or_default();
    let signal = match find(nodes, "signal_name") {
        Some(n) => string(n, d).map_or_else(|| sanitize_signal(item), |s| explicit_signal(&s)),
        None => sanitize_signal(item),
    };
    let mut on = Vec::new();
    for n in nodes.iter().filter(|n| n.key.text == "on") {
        if let Some(b) = lower_on_live(n, d) {
            on.push(b);
        }
    }
    let label_sources: Vec<&str> = [
        update_label.as_ref().map(|_| "update_label"),
        request.as_ref().map(|_| "request"),
        lua.as_ref().map(|_| "lua"),
        stream.as_ref().map(|_| "stream"),
        label_file.as_ref().map(|_| "label_file"),
        data_file.as_ref().map(|_| "data_file"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if let [a, b, ..] = label_sources.as_slice() {
        d.push(
            Diagnostic::error(span, format!("`live` has both `{a}` and `{b}`; they would overwrite each other"))
                .with_help("keep one source for the label"),
        );
        broken = broken.or(Some("[!] two label sources"));
    }
    let has_label = !label_sources.is_empty();
    let chart = find(nodes, "chart").and_then(|n| {
        let body = block(n, d)?;
        let chart = lower_chart(body, n.key.span, d);
        if !has_label {
            d.push(
                Diagnostic::error(n.key.span, "`chart` draws the label's numbers, but this `live` block has no label")
                    .with_help("add `update_label = \"...\"`, `request { }`, `lua` or `stream = \"...\"`"),
            );
            broken = broken.or(Some("[!] chart without a label"));
        }
        Some(chart)
    });
    if !on.is_empty() && !has_label {
        d.push(Diagnostic::warning(
            span,
            "`on` blocks only run with a label (`update_label`, `stream` or `label_file`); they are ignored here",
        ));
    }
    if !has_label && update_tray_icon.is_none() && update_tooltip.is_none() && commands.is_empty() {
        d.push(Diagnostic::error(span, "`live` has nothing to run").with_help(
            "add `update_label = \"...\"` (or `request`, `lua`, `stream`, `label_file`, `update_tray_icon`, `update_tooltip`, `command`)",
        ));
        broken = broken.or(Some("[!] live has nothing to run"));
    }
    let show_in_bar = find(nodes, "show_in_bar").and_then(|n| boolean(n, d)).unwrap_or(false);
    if show_in_bar && !has_label {
        d.push(Diagnostic::warning(span, "`show_in_bar` needs `update_label`, `stream` or `label_file`"));
    }
    let refresh_on_open = refresh_on(nodes, d);
    let on_error = match find(nodes, "on_error") {
        None => OnError::Keep,
        Some(n) => match string(n, d).as_deref() {
            Some("keep") | None => OnError::Keep,
            Some("show") => OnError::Show,
            Some(other) => {
                d.push(
                    Diagnostic::error(n.value.span(), format!("unknown `on_error` value `{other}`"))
                        .with_help("use \"keep\" (keep the last good label) or \"show\" (show the failed output)"),
                );
                OnError::Keep
            }
        },
    };
    // a request or a script runs in place of `update_label`
    let fetches = request.is_some() || lua.is_some();
    let update_label = update_label
        .or_else(|| request.and_then(|(_, r)| r).map(|r| Command::Request(Box::new(r))))
        .or_else(|| lua.map(|script| Command::Lua { script }));
    let refresh = if fetches && u64::from(refresh.ms()) < MIN_INTERVAL_MS {
        let at = find(nodes, "refresh").map_or(span, |n| n.value.span());
        d.push(Diagnostic::warning(
            at,
            format!("`request` and `lua` run at most once a second; using refresh = \"{MIN_INTERVAL_MS}ms\""),
        ));
        Interval::from_ms_clamped(MIN_INTERVAL_MS)
    } else {
        refresh
    };
    if let Some(label) = broken {
        return Err(label.into());
    }
    Ok(Live {
        refresh,
        timeout,
        update_label,
        update_tray_icon,
        update_tooltip,
        commands,
        on,
        signal,
        label_file,
        data_file,
        show_in_bar,
        refresh_on_open,
        on_error,
        stream,
        chart,
    })
}

/// `chart { points = 60  style = "line"  min = 0  max = 100  in_tray = true  color = "#3daee9" }`.
fn lower_chart(nodes: &[Node], span: Span, d: &mut Diagnostics) -> Chart {
    check_keys(nodes, KNOWN_CHART, "chart", d);
    let points = match find(nodes, "points") {
        None => Chart::DEFAULT_POINTS,
        Some(n) => integer(n, d).map_or(Chart::DEFAULT_POINTS, |v| {
            let (lo, hi) = (i64::from(Chart::MIN_POINTS), i64::from(Chart::MAX_POINTS));
            if !(lo..=hi).contains(&v) {
                d.push(Diagnostic::warning(
                    n.value.span(),
                    format!("`points` is outside {lo}..{hi}; using the nearest"),
                ));
            }
            u16::try_from(v.clamp(lo, hi)).unwrap_or(Chart::DEFAULT_POINTS)
        }),
    };
    let style = match find(nodes, "style") {
        None => ChartStyle::Line,
        Some(n) => match string(n, d) {
            None => ChartStyle::Line,
            Some(name) => ChartStyle::from_name(&name).unwrap_or_else(|| {
                let names: Vec<String> = ChartStyle::NAMES.iter().map(|(n, _)| format!("\"{n}\"")).collect();
                d.push(
                    Diagnostic::error(n.value.span(), format!("unknown chart style `{name}`"))
                        .with_help(format!("use one of {}", names.join(", "))),
                );
                ChartStyle::Line
            }),
        },
    };
    let min = find(nodes, "min").and_then(|n| number(n, d));
    let max = find(nodes, "max").and_then(|n| number(n, d));
    if let (Some(lo), Some(hi)) = (min, max)
        && lo >= hi
    {
        d.push(Diagnostic::error(span, format!("chart `min` ({lo}) must be below `max` ({hi})")));
    }
    let color = find(nodes, "color");
    let scheme = match color.map(|n| &n.value) {
        Some(Value::Scalar(s)) if s.text == "native" => ColorScheme::Native,
        Some(Value::Scalar(s)) if s.text == "palette" => ColorScheme::Palette,
        _ => ColorScheme::Auto,
    };
    let colors = color.filter(|_| scheme == ColorScheme::Auto).map_or_else(Vec::new, |n| {
        string_list_spans(n, d)
            .into_iter()
            .filter_map(|(text, sp)| {
                let rgb = parse_color(&text);
                if rgb.is_none() {
                    d.push(
                        Diagnostic::error(sp, format!("`{text}` is not a color"))
                            .with_help("write \"#rrggbb\" (for example \"#3daee9\"), \"native\" or \"palette\""),
                    );
                }
                rgb
            })
            .collect()
    });
    Chart {
        points,
        sample: find(nodes, "sample").and_then(|n| duration(n, d)),
        style,
        min,
        max,
        in_tray: find(nodes, "in_tray").and_then(|n| boolean(n, d)).unwrap_or(true),
        in_menu: find(nodes, "in_menu").and_then(|n| boolean(n, d)).unwrap_or(true),
        axes: find(nodes, "axes").and_then(|n| boolean(n, d)).unwrap_or(true),
        x_label: find(nodes, "x_label").and_then(|n| string(n, d)).filter(|s| !s.is_empty()),
        y_label: find(nodes, "y_label").and_then(|n| string(n, d)).filter(|s| !s.is_empty()),
        label: find(nodes, "label").map_or(ChartLabel::Entry, |n| match string(n, d).as_deref() {
            Some("above") => ChartLabel::Above,
            Some("below") => ChartLabel::Below,
            Some("entry") | None => ChartLabel::Entry,
            Some(other) => {
                d.push(
                    Diagnostic::error(n.value.span(), format!("unknown chart `label` `{other}`"))
                        .with_help("use \"entry\" (a clickable entry), \"above\" or \"below\" (text by the chart)"),
                );
                ChartLabel::Entry
            }
        }),
        colors,
        scheme,
        span: Pos(span),
    }
}

/// `#rrggbb`.
fn parse_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// `refresh_on = ["open", "wake"]`; returns whether "open" is listed ("wake" is always on).
pub(super) fn refresh_on(nodes: &[Node], d: &mut Diagnostics) -> bool {
    let Some(n) = find(nodes, "refresh_on") else { return false };
    let mut open = false;
    for (word, span) in string_list_spans(n, d) {
        match word.as_str() {
            "open" => open = true,
            "wake" => {}
            other => d.push(
                Diagnostic::error(span, format!("unknown `refresh_on` event `{other}`"))
                    .with_help("use \"open\" (the menu opens) or \"wake\" (always on)"),
            ),
        }
    }
    open
}

pub(super) fn lower_on_live(n: &Node, d: &mut Diagnostics) -> Option<OnBlock> {
    let kind = n.labels.first().map(|l| l.text.as_str());
    let matcher = match (kind, n.labels.get(1)) {
        (Some("exit"), Some(code)) => {
            if let Ok(c) = code.text.parse::<i32>() {
                Match::Exit(c)
            } else {
                d.push(Diagnostic::error(code.span, format!("`on exit` expects an exit code, found `{}`", code.text)));
                return None;
            }
        }
        (Some("output"), Some(s)) => Match::Output(s.text.clone()),
        (Some("timeout"), None) => Match::Timeout,
        (Some("error"), None) => Match::Error,
        _ => {
            d.push(
                Diagnostic::error(
                    n.key.span.to(n.labels.last().map_or(n.key.span, |l| l.span)),
                    "unknown `on` block in `live`",
                )
                .with_help("use `on exit <code>`, `on output \"text\"`, `on timeout` or `on error`"),
            );
            return None;
        }
    };
    let max_labels = if matches!(matcher, Match::Timeout | Match::Error) { 1 } else { 2 };
    if let Some(extra) = n.labels.get(max_labels) {
        d.push(Diagnostic::error(extra.span, "unexpected extra label"));
    }
    let body = block(n, d)?;
    check_keys(body, KNOWN_ON_LIVE, "on block", d);
    Some(OnBlock {
        matcher,
        label: find(body, "label").and_then(|n| plain_string(n, NO_VARS, d)),
        tray_icon: find(body, "tray_icon").and_then(|n| string(n, d)).filter(|s| !s.is_empty()),
        commands: find(body, "command").and_then(|n| commands(&n.value, NO_VARS, d)).unwrap_or_default(),
        emit: find(body, "emit").and_then(|n| emit(n, NO_VARS, d)),
        notify: notify(body, NO_VARS, d),
        span: Pos(n.span),
    })
}

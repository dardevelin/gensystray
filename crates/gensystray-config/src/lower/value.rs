// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Typed access to values: strings, numbers, durations, commands, placeholders.
//!
//! A wrong type is an error with the value's span; the caller gets `None` and carries on.

use super::keys::{KNOWN_EMIT, check_keys};
use crate::ast::{Node, Scalar, Value};
use crate::diag::{Diagnostic, Diagnostics, Span};
use crate::model::{Command, Emit, Interval, Pos, Signal};
use crate::template::{PlaceholderIssue, Template, Var, check_placeholders};

/// A string or an array of strings.
pub(super) fn string_list(n: &Node, d: &mut Diagnostics) -> Vec<String> {
    string_list_spans(n, d).into_iter().map(|(s, _)| s).collect()
}

pub(super) fn string_list_spans(n: &Node, d: &mut Diagnostics) -> Vec<(String, Span)> {
    match &n.value {
        Value::Scalar(s) => vec![(s.text.clone(), s.span)],
        Value::Array(items, _) => items
            .iter()
            .filter_map(|i| match i {
                Value::Scalar(s) => Some((s.text.clone(), s.span)),
                other => {
                    d.push(Diagnostic::error(other.span(), format!("expected a string, found {}", other.kind())));
                    None
                }
            })
            .collect(),
        Value::Block(_, sp) => {
            d.push(Diagnostic::error(*sp, format!("`{}` expects a string or a list of strings", n.key.text)));
            Vec::new()
        }
    }
}

/// A string whose placeholders are checked against `vars`.
pub(super) fn plain_string(n: &Node, vars: &[Var], d: &mut Diagnostics) -> Option<String> {
    let s = scalar(n, "a string", d)?;
    placeholders(&s.text, s.span, vars, d);
    Some(s.text.clone())
}

/// Reports placeholders that have no value here, and `{words}` that look like misspelt placeholders.
pub(super) fn placeholders(text: &str, span: Span, vars: &[Var], d: &mut Diagnostics) {
    let here = || {
        if vars.is_empty() {
            "no placeholders have a value here".to_owned()
        } else {
            let names: Vec<&str> = vars.iter().map(|v| v.token()).collect();
            format!("placeholders here: {}", names.join(" "))
        }
    };
    for issue in check_placeholders(text, vars) {
        match issue {
            PlaceholderIssue::NotHere { var, .. } => {
                d.push(Diagnostic::error(span, format!("`{}` has no value here", var.token())).with_help(here()));
            }
            PlaceholderIssue::Unknown { word, suggestion, .. } => d.push(
                Diagnostic::warning(span, format!("`{{{word}}}` is not a placeholder; it stays as written"))
                    .with_help(format!("did you mean `{}`? ({})", suggestion.token(), here())),
            ),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// values

pub(super) fn find<'a>(nodes: &'a [Node], key: &str) -> Option<&'a Node> {
    // The last one wins, as with UCL objects.
    nodes.iter().rev().find(|n| n.key.text == key)
}

pub(super) fn block<'a>(n: &'a Node, d: &mut Diagnostics) -> Option<&'a [Node]> {
    match &n.value {
        Value::Block(b, _) => Some(b),
        other => {
            d.push(Diagnostic::error(
                other.span(),
                format!("`{}` expects a block `{{ ... }}`, found {}", n.key.text, other.kind()),
            ));
            None
        }
    }
}

pub(super) fn one_label(n: &Node, what: &str, d: &mut Diagnostics) -> Option<String> {
    match n.labels.as_slice() {
        [l] => Some(l.text.clone()),
        [] => {
            d.push(
                Diagnostic::error(n.key.span, format!("`{what}` needs a name"))
                    .with_help(format!("{what} \"Name\" {{ ... }}")),
            );
            None
        }
        [_, extra, ..] => {
            d.push(
                Diagnostic::error(extra.span, format!("`{what}` takes one name"))
                    .with_help("quote names that contain spaces"),
            );
            None
        }
    }
}

pub(super) fn scalar<'a>(n: &'a Node, what: &str, d: &mut Diagnostics) -> Option<&'a Scalar> {
    match &n.value {
        Value::Scalar(s) => Some(s),
        other => {
            d.push(Diagnostic::error(other.span(), format!("`{}` expects {what}, found {}", n.key.text, other.kind())));
            None
        }
    }
}

pub(super) fn string(n: &Node, d: &mut Diagnostics) -> Option<String> {
    scalar(n, "a string", d).map(|s| s.text.clone())
}

pub(super) fn is_true(s: &str) -> bool {
    matches!(s, "true" | "yes" | "on")
}

pub(super) fn is_false(s: &str) -> bool {
    matches!(s, "false" | "no" | "off")
}

pub(super) fn boolean(n: &Node, d: &mut Diagnostics) -> Option<bool> {
    let s = scalar(n, "a boolean", d)?;
    let v = if is_true(&s.text) {
        true
    } else if is_false(&s.text) {
        false
    } else {
        d.push(Diagnostic::error(s.span, format!("`{}` expects true or false, found `{}`", n.key.text, s.text)));
        return None;
    };
    if s.quoted {
        d.push(Diagnostic::warning(s.span, format!("`{}` is a quoted string; write {v} without quotes", n.key.text)));
    }
    Some(v)
}

pub(super) fn integer(n: &Node, d: &mut Diagnostics) -> Option<i64> {
    let s = scalar(n, "an integer", d)?;
    let Ok(v) = s.text.parse::<i64>() else {
        d.push(Diagnostic::error(s.span, format!("`{}` expects an integer, found `{}`", n.key.text, s.text)));
        return None;
    };
    if s.quoted {
        d.push(Diagnostic::warning(s.span, format!("`{}` is a quoted string; write {v} without quotes", n.key.text)));
    }
    Some(v)
}

/// A finite number such as `0`, `100` or `2.5`, written without quotes.
pub(super) fn number(n: &Node, d: &mut Diagnostics) -> Option<f64> {
    let s = scalar(n, "a number", d)?;
    let v = s.text.parse::<f64>().ok().filter(|v| v.is_finite() && !s.text.contains(char::is_alphabetic));
    let Some(v) = v else {
        d.push(Diagnostic::error(s.span, format!("`{}` expects a number, found `{}`", n.key.text, s.text)));
        return None;
    };
    if s.quoted {
        d.push(Diagnostic::warning(s.span, format!("`{}` is a quoted string; write {v} without quotes", n.key.text)));
    }
    Some(v)
}

/// Parses `100ms`, `5s`, `2m`, `1h` (quoted or bare). Out-of-range values are clamped with a warning.
pub fn parse_duration_ms(text: &str) -> Option<u64> {
    let t = text.trim();
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let (num, unit) = t.split_at(digits);
    let n: u64 = num.parse().ok()?;
    let mult = match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return None,
    };
    n.checked_mul(mult).filter(|&v| v > 0)
}

pub(super) fn duration(n: &Node, d: &mut Diagnostics) -> Option<Interval> {
    let s = scalar(n, "a duration", d)?;
    let Some(ms) = parse_duration_ms(&s.text) else {
        d.push(
            Diagnostic::error(s.span, format!("invalid duration `{}`", s.text))
                .with_help("use a whole number with ms, s, m or h, for example \"500ms\" or \"5s\""),
        );
        return None;
    };
    let iv = Interval::from_ms_clamped(ms);
    if u64::from(iv.ms()) != ms {
        d.push(Diagnostic::warning(s.span, format!("`{}` is outside 100ms..24h; using {}ms", s.text, iv.ms())));
    }
    Some(iv)
}

/// A string command: a `#!` script or a shell string.
pub(super) fn string_command(s: &Scalar, vars: &[Var], d: &mut Diagnostics) -> Option<Command> {
    if s.text.trim().is_empty() {
        return None;
    }
    if !s.quoted && (is_true(&s.text) || is_false(&s.text) || s.text.parse::<f64>().is_ok()) {
        let what = if s.text.parse::<f64>().is_ok() { "a number" } else { "a boolean" };
        d.push(
            Diagnostic::error(s.span, format!("a command must be a string or an array, found {what}"))
                .with_help(format!("quote it: \"{}\", or write [\"program\", \"arg\"]", s.text)),
        );
        return None;
    }
    if let Some(rest) = s.text.strip_prefix("#!") {
        let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
        let interpreter: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        if interpreter.is_empty() {
            d.push(Diagnostic::error(s.span, "`#!` line names no interpreter"));
            return None;
        }
        if let Some(v) = vars.iter().find(|v| body.contains(v.token())) {
            d.push(
                Diagnostic::warning(s.span, format!("`{}` is not substituted inside a `#!` script", v.token()))
                    .with_help(format!("read the environment variable `{}` instead", v.env())),
            );
        }
        return Some(Command::Script { interpreter, body: body.to_owned() });
    }
    placeholders(&s.text, s.span, vars, d);
    match Template::parse_shell(&s.text, vars) {
        Ok(t) => {
            // a command with a placeholder runs under /bin/sh, where v2 used $SHELL
            if t.has_vars()
                && let Some(form) = t.bash_syntax()
            {
                d.push(
                    Diagnostic::warning(
                        s.span,
                        format!("`{form}` is bash syntax, and a command with a placeholder runs under /bin/sh (dash on Debian and Ubuntu)"),
                    )
                    .with_help("write it for sh (`[ ... ]` for `[[ ... ]]`), or put it in a heredoc that starts with #!/bin/bash and read $GST_FILEPATH or $GST_VALUE there"),
                );
            }
            Some(Command::Shell(t))
        }
        Err(e) => {
            d.push(Diagnostic::error(s.span, e.to_string()).with_help(e.help));
            None
        }
    }
}

pub(super) fn argv(items: &[Value], vars: &[Var], d: &mut Diagnostics) -> Option<Command> {
    let mut out = Vec::with_capacity(items.len());
    for v in items {
        match v {
            Value::Scalar(s) => {
                placeholders(&s.text, s.span, vars, d);
                out.push(Template::parse_plain(&s.text, vars));
            }
            other => {
                d.push(Diagnostic::error(
                    other.span(),
                    format!("a command argument must be a string, found {}", other.kind()),
                ));
                return None;
            }
        }
    }
    (!out.is_empty()).then_some(Command::Exec(out))
}

/// `"sh string"`, `["argv"]` or `[["argv"], ["argv"]]`.
pub(super) fn commands(v: &Value, vars: &[Var], d: &mut Diagnostics) -> Option<Vec<Command>> {
    match v {
        Value::Scalar(s) => Some(string_command(s, vars, d).into_iter().collect()),
        Value::Array(items, _) if items.iter().any(|i| matches!(i, Value::Array(..))) => {
            let mut out = Vec::new();
            for it in items {
                match it {
                    Value::Array(inner, _) => out.extend(argv(inner, vars, d)),
                    Value::Scalar(s) => out.extend(string_command(s, vars, d)),
                    Value::Block(_, sp) => d.push(Diagnostic::error(*sp, "a command cannot be a block")),
                }
            }
            Some(out)
        }
        Value::Array(items, _) => Some(argv(items, vars, d).into_iter().collect()),
        Value::Block(_, sp) => {
            d.push(Diagnostic::error(*sp, "a command must be a string or an array, found block"));
            None
        }
    }
}

pub(super) fn single_command(n: &Node, vars: &[Var], d: &mut Diagnostics) -> Option<Command> {
    let mut list = commands(&n.value, vars, d)?;
    if list.len() > 1 {
        d.push(Diagnostic::error(n.value.span(), format!("`{}` takes one command, not a list", n.key.text)));
        return None;
    }
    list.pop()
}

/// `notify = "text"`: a desktop notification. Placeholders follow the block's context.
pub(super) fn notify(nodes: &[Node], vars: &[Var], d: &mut Diagnostics) -> Option<Template> {
    find(nodes, "notify")
        .and_then(|n| plain_string(n, vars, d))
        .filter(|s| !s.is_empty())
        .map(|s| Template::parse_plain(&s, vars))
}

pub(super) fn emit(n: &Node, vars: &[Var], d: &mut Diagnostics) -> Option<Emit> {
    let body = block(n, d)?;
    check_keys(body, KNOWN_EMIT, "emit", d);
    let signal = find(body, "signal").and_then(|s| string(s, d)).unwrap_or_default();
    if signal.is_empty() {
        d.push(
            Diagnostic::error(n.key.span, "`emit` needs a non-empty `signal`")
                .with_help("emit { signal = \"name\"; value = \"payload\" }"),
        );
        return None;
    }
    let value = find(body, "value").and_then(|v| plain_string(v, vars, d)).map(|v| Template::parse_plain(&v, vars));
    Some(Emit { signal: Signal(signal), value, span: Pos(n.span) })
}

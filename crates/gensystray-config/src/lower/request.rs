// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `request { }` and `lua` in a `live` block.

use super::keys::{KNOWN_REQUEST, check_keys};
use super::value::{block, find, string};
use crate::ast::Node;
use crate::diag::{Diagnostic, Diagnostics, Span};
use crate::model::{Method, Request};
use crate::request::{
    check_body, check_header_name, check_header_value, check_url, env_parts, is_name, label_names, parse_path,
};

/// `request { url = "https://..."  method = "GET"  headers { }  body = "..."  select { }  label = "..." }`.
/// `None` when it cannot run; every problem is reported.
pub(super) fn lower_request(nodes: &[Node], span: Span, d: &mut Diagnostics) -> Option<Request> {
    check_keys(nodes, KNOWN_REQUEST, "request", d);
    let errors = error_count(d);
    // `${NAME}` must be well formed in every text that takes it
    let env_text = |n: &Node, d: &mut Diagnostics| -> Option<String> {
        let text = string(n, d)?;
        match env_parts(&text) {
            Ok(_) => Some(text),
            Err(e) => {
                d.push(Diagnostic::error(n.value.span(), e).with_help(
                    "write `${NAME}` for the environment variable NAME, such as \"Bearer ${GITHUB_TOKEN}\"",
                ));
                None
            }
        }
    };
    let url = match find(nodes, "url") {
        None => {
            d.push(
                Diagnostic::error(span, "`request` needs `url`")
                    .with_help("for example: url = \"https://api.example.com/status\""),
            );
            None
        }
        Some(n) => match env_text(n, d) {
            None => None,
            Some(url) => {
                // a `${NAME}` may stand anywhere; what is written must already be allowed (it is
                // checked again once the variables are filled in)
                let written = env_parts(&url)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| match p {
                        crate::request::Part::Text(t) => t,
                        crate::request::Part::Env(_) => "x",
                    })
                    .collect::<String>();
                if let Err(e) = check_url(&written) {
                    d.push(Diagnostic::error(n.value.span(), e));
                }
                Some(url)
            }
        },
    };
    let method = match find(nodes, "method") {
        None => Method::Get,
        Some(n) => match string(n, d) {
            None => Method::Get,
            Some(m) => Method::parse(&m).unwrap_or_else(|| {
                let names: Vec<&str> = Method::NAMES.iter().map(|(n, _)| *n).collect();
                d.push(
                    Diagnostic::error(n.value.span(), format!("unknown method `{m}`"))
                        .with_help(format!("use one of {}", names.join(", "))),
                );
                Method::Get
            }),
        },
    };
    let mut headers = Vec::new();
    if let Some(body) = find(nodes, "headers").and_then(|n| block(n, d)) {
        for h in body {
            let name = h.key.text.as_str();
            if let Err(e) = check_header_name(name) {
                d.push(Diagnostic::error(h.key.span, e));
                continue;
            }
            let Some(value) = env_text(h, d) else {
                continue;
            };
            if let Err(e) = check_header_value(&value) {
                d.push(Diagnostic::error(h.value.span(), e));
                continue;
            }
            headers.push((name.to_owned(), value));
        }
    }
    let body = match find(nodes, "body") {
        None => None,
        Some(n) => {
            let text = env_text(n, d);
            if let (Some(_), Err(e)) = (&text, check_body(method, true)) {
                d.push(Diagnostic::error(n.key.span, e).with_help("use method = \"POST\", \"PUT\" or \"PATCH\""));
            }
            text
        }
    };
    let mut select: Vec<(String, String)> = Vec::new();
    if let Some(body) = find(nodes, "select").and_then(|n| block(n, d)) {
        for s in body {
            let name = s.key.text.as_str();
            if !is_name(name) {
                d.push(
                    Diagnostic::error(s.key.span, format!("`{name}` is not a name"))
                        .with_help("use letters, digits and `_`, such as `stars` or `open_issues`"),
                );
                continue;
            }
            if select.iter().any(|(n, _)| n == name) {
                d.push(Diagnostic::error(s.key.span, format!("`{name}` is selected twice")));
                continue;
            }
            let Some(path) = string(s, d) else {
                continue;
            };
            if let Err(e) = parse_path(&path) {
                d.push(Diagnostic::error(s.value.span(), e));
                continue;
            }
            select.push((name.to_owned(), path));
        }
    }
    let label = find(nodes, "label").and_then(|n| string(n, d).map(|l| (n, l)));
    match &label {
        Some((n, l)) => {
            for name in label_names(l) {
                if !select.iter().any(|(s, _)| s == name) {
                    d.push(
                        Diagnostic::error(n.value.span(), format!("`{{{name}}}` is not selected"))
                            .with_help(format!("add `{name} = \"path\"` to `select`")),
                    );
                }
            }
        }
        None if select.len() > 1 => d.push(
            Diagnostic::error(span, "`request` selects several values but has no `label`")
                .with_help(format!("say how they show, such as label = \"{{{}}}\"", select[0].0)),
        ),
        None => {}
    }
    if error_count(d) > errors {
        return None;
    }
    Some(Request { url: url?, method, headers, body, select, label: label.map(|(_, l)| l) })
}

fn error_count(d: &Diagnostics) -> usize {
    d.iter().filter(|x| x.severity == crate::diag::Severity::Error).count()
}

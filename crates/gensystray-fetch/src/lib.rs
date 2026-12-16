// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Endpoints of gensystray's live requests: `request { }` over HTTP ([`http`]) and `lua` scripts
//! in a sandbox ([`lua`]).
//!
//! The core sees both as runs of a program (`Program::Request` and `Program::Lua`). The runner
//! calls [`request`] on a thread of its own; a script runs in a process of its own,
//! `gensystray __lua`, which calls [`lua::run`]. Either way the [`Outcome`] becomes the run's exit.
//! Nothing here is logged: an outcome carries the messages, and they name no secret.

pub mod http;
pub mod lua;

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use gensystray_config::model::Request;
use gensystray_config::request::{Step, expand_env, fill_label, parse_path, push_within, url_for_messages};
use serde_json::Value;

/// Longest label a request or a script makes, in bytes (the core shows far less): a short label
/// with large values, or a long first line, stops here.
pub const MAX_LABEL: usize = 64 * 1024;

/// How a request or a script ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The label: from a 2xx answer, or what the script returned.
    Done(String),
    /// The server answered with a status other than 2xx; its body, and a message.
    Status {
        code: u16,
        body: String,
        message: String,
    },
    /// No label; the reason, without secrets.
    Failed(String),
    TimedOut,
    /// The run was stopped (a reload, Exit).
    Cancelled,
}

/// The environment of a run: `${NAME}` and `env("NAME")` read it.
pub type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Sends `req` and makes its label: the selected values filled into `label`, the only selected
/// value, or the answer's first line.
pub fn request(req: &Request, env: Lookup<'_>, deadline: Instant, cancel: &AtomicBool) -> Outcome {
    let shown = url_for_messages(&req.url);
    let fill = |s: &str| expand_env(s, env);
    let out = match (|| -> Result<http::Outgoing, String> {
        Ok(http::Outgoing {
            method: req.method,
            url: fill(&req.url)?,
            headers: req.headers.iter().map(|(k, v)| Ok((k.clone(), fill(v)?))).collect::<Result<_, String>>()?,
            body: req.body.as_deref().map(fill).transpose()?,
        })
    })() {
        Ok(o) => o,
        Err(e) => return Outcome::Failed(format!("{shown}: {e}")),
    };
    let reply = match http::exchange(&out, deadline, cancel) {
        Ok(r) => r,
        Err(http::Failure::TimedOut) => return Outcome::TimedOut,
        Err(http::Failure::Cancelled) => return Outcome::Cancelled,
        Err(http::Failure::Other(e)) => return Outcome::Failed(format!("{shown}: {e}")),
    };
    if !(200..300).contains(&reply.status) {
        return Outcome::Status {
            code: reply.status,
            message: format!("{shown}: HTTP {}", reply.status),
            body: reply.body,
        };
    }
    match label(req, &reply.body) {
        Ok(l) => Outcome::Done(l),
        Err(e) => Outcome::Failed(format!("{shown}: {e}")),
    }
}

/// The label of a 2xx answer.
pub fn label(req: &Request, body: &str) -> Result<String, String> {
    if req.select.is_empty() {
        let mut label = String::new();
        push_within(
            &mut label,
            req.label.as_deref().unwrap_or_else(|| body.lines().next().unwrap_or_default()),
            MAX_LABEL,
        );
        return Ok(label);
    }
    let json: Value = serde_json::from_str(body).map_err(|e| format!("the answer is not JSON ({e})"))?;
    let mut values = Vec::with_capacity(req.select.len());
    for (name, path) in &req.select {
        let steps = parse_path(path).map_err(|e| format!("`{name}`: {e}"))?;
        let v = select(&json, &steps).ok_or_else(|| format!("`{name}`: `{path}` is not in the answer"))?;
        values.push((name.as_str(), text(v)));
    }
    let template = req.label.clone().unwrap_or_else(|| format!("{{{}}}", values[0].0));
    Ok(fill_label(&template, |n| values.iter().find(|(k, _)| *k == n).map(|(_, v)| v.as_str()), MAX_LABEL))
}

/// The value at `steps` in `v`. An index works on a list (`-1` is the last), and on an object as
/// the key with its text.
pub fn select<'a>(v: &'a Value, steps: &[Step]) -> Option<&'a Value> {
    steps.iter().try_fold(v, |v, step| match (step, v) {
        (Step::Key(k), Value::Object(o)) => o.get(k),
        (Step::Index(i), Value::Array(a)) => {
            let i = if *i < 0 {
                a.len().checked_sub(usize::try_from(i.unsigned_abs()).ok()?)?
            } else {
                usize::try_from(*i).ok()?
            };
            a.get(i)
        }
        (Step::Index(i), Value::Object(o)) => o.get(&i.to_string()),
        _ => None,
    })
}

/// A JSON value as label text: a string as it is, `null` as nothing, numbers and `true`/`false`
/// as JSON writes them, lists and objects as compact JSON.
pub fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gensystray_config::model::Method;

    fn req(select: &[(&str, &str)], label: Option<&str>) -> Request {
        Request {
            url: "https://x.example/".into(),
            method: Method::Get,
            headers: Vec::new(),
            body: None,
            select: select.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
            label: label.map(str::to_owned),
        }
    }

    const ANSWER: &str = r#"{"stargazers_count": 42, "owner": {"login": "dar"}, "items": [{"n": "a"}, {"n": "b"}],
        "ok": true, "none": null, "ratio": 0.5, "nested": {"x": [1, 2]}, "10": "ten", "a.b": "dotted"}"#;

    #[test]
    fn a_label_is_made_of_the_selected_values() {
        assert_eq!(label(&req(&[("s", "stargazers_count")], None), ANSWER).unwrap(), "42");
        let r =
            req(&[("s", "stargazers_count"), ("o", "owner.login"), ("last", "items[-1].n")], Some("★ {s} {o} {last}"));
        assert_eq!(label(&r, ANSWER).unwrap(), "★ 42 dar b");
        for (path, want) in [
            ("ok", "true"),
            ("none", ""),
            ("ratio", "0.5"),
            ("nested", r#"{"x":[1,2]}"#),
            ("items.0.n", "a"),
            ("10", "ten"),
            ("[\"a.b\"]", "dotted"),
        ] {
            assert_eq!(label(&req(&[("v", path)], None), ANSWER).unwrap(), want, "{path}");
        }
    }

    #[test]
    fn a_missing_value_or_a_body_that_is_not_json_is_a_failure() {
        let e = label(&req(&[("s", "nope.x")], None), ANSWER).unwrap_err();
        assert!(e.contains("`nope.x` is not in the answer"), "{e}");
        assert!(label(&req(&[("s", "items[5]")], None), ANSWER).is_err());
        assert!(label(&req(&[("s", "items[-3]")], None), ANSWER).is_err());
        assert!(label(&req(&[("s", "a")], None), "<html>").unwrap_err().contains("not JSON"));
    }

    #[test]
    fn without_select_the_label_is_the_first_line_or_the_fixed_label() {
        assert_eq!(label(&req(&[], None), "up\nmore").unwrap(), "up");
        assert_eq!(label(&req(&[], Some("online")), "whatever").unwrap(), "online");
    }

    #[test]
    fn a_variable_that_is_not_set_fails_without_sending() {
        let mut r = req(&[], None);
        r.headers.push(("Authorization".into(), "Bearer ${NOT_SET_ANYWHERE}".into()));
        let out = request(&r, &|_| None, Instant::now() + std::time::Duration::from_secs(5), &AtomicBool::new(false));
        assert_eq!(
            out,
            Outcome::Failed("https://x.example/: the environment variable `NOT_SET_ANYWHERE` is not set".into())
        );
    }
}

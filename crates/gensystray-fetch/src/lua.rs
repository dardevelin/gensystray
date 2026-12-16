// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `lua` scripts: Lua 5.4 in a sandbox.
//!
//! A script runs in a process of its own (`gensystray __lua`), which the runner kills at the item's
//! `timeout`: a long call inside Lua's C code (a pattern match on a large answer) cannot be stopped
//! from within. Inside that process the sandbox holds:
//! - only the `string`, `table`, `math` and `utf8` libraries and the safe base functions: no `os`,
//!   `io`, `package`/`require`, `debug`, `coroutine`, `load`, `loadfile`, `dofile`,
//!   `collectgarbage` or `string.dump`, so a script reads no file, runs no program and turns no
//!   text into code;
//! - at most [`MAX_MEMORY`] bytes;
//! - a time limit checked every [`HOOK_EVERY`] instructions, which `pcall` cannot catch. The hook
//!   does not run inside a `__gc` finalizer or a long C call, so the process also has a watchdog
//!   thread (`gensystray __lua`) and the runner's kill: those are what bound the time;
//! - at most [`MAX_REQUESTS`] requests, each with the rules of [`crate::http`].
//!
//! What it adds: `request{ url=, method=, headers={}, body= }` returns `{ status=, body=, headers= }`;
//! `json.decode(text)` and `json.encode(value)`; `env("NAME")` reads the command's environment.
//! The script returns the label: a string, a number, or a table with a `label` field.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use gensystray_config::model::Method;
use mlua::{Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, Value as LuaValue, VmState};
use serde_json::{Map, Number, Value};

use crate::http::{self, Failure, Outgoing};
use crate::{MAX_LABEL, Outcome};
use gensystray_config::request::push_within;

/// Most memory a script may use, in bytes.
pub const MAX_MEMORY: usize = 32 << 20;
/// Most requests one run of a script may send.
pub const MAX_REQUESTS: usize = 10;
/// The time limit is checked every this many instructions.
pub const HOOK_EVERY: u32 = 1_000;
/// Deepest JSON or table that `json.decode` and `json.encode` convert.
pub const MAX_DEPTH: usize = 64;
/// Longest text `json.decode` reads, in bytes: two whole answers. Its Rust copy is outside the
/// Lua memory limit, so it has a limit of its own.
pub const MAX_JSON_TEXT: usize = 2 << 20;
/// Most values `json.encode` writes, and most bytes of text in them: a table that holds the same
/// table or string many times would otherwise grow without limit outside the Lua memory limit.
pub const MAX_JSON_VALUES: usize = 200_000;
pub const MAX_JSON_BYTES: usize = 4 << 20;

const TIME_LIMIT: &str = "the script ran past its time limit";

/// Runs `script` until `deadline`; `env` is what `env("NAME")` reads.
pub fn run(script: &str, env: BTreeMap<String, String>, deadline: Instant) -> Outcome {
    match run_inner(script, env, deadline) {
        Ok(label) => Outcome::Done(label),
        Err(_) if Instant::now() >= deadline => Outcome::TimedOut,
        Err(e) => Outcome::Failed(e),
    }
}

fn run_inner(script: &str, env: BTreeMap<String, String>, deadline: Instant) -> Result<String, String> {
    let lua = sandbox(env, deadline).map_err(|e| first_line(&e))?;
    let value: LuaValue = lua.load(script).set_name("=lua").eval().map_err(|e| first_line(&e))?;
    let label = match value {
        LuaValue::String(s) => s.to_string_lossy(),
        LuaValue::Integer(_) | LuaValue::Number(_) => {
            lua.coerce_string(value).ok().flatten().map(|s| s.to_string_lossy()).unwrap_or_default()
        }
        LuaValue::Table(t) => match t.get::<LuaValue>("label").map_err(|e| first_line(&e))? {
            LuaValue::String(s) => s.to_string_lossy(),
            v @ (LuaValue::Integer(_) | LuaValue::Number(_)) => {
                lua.coerce_string(v).ok().flatten().map(|s| s.to_string_lossy()).unwrap_or_default()
            }
            _ => return Err("the returned table has no `label` (a string or a number)".into()),
        },
        _ => return Err("the script must return the label: a string, a number, or a table with `label`".into()),
    };
    let mut out = String::new();
    push_within(&mut out, &label, MAX_LABEL);
    Ok(out)
}

/// The first line of an error: a traceback follows it, which says nothing more to the user.
fn first_line(e: &mlua::Error) -> String {
    let text = e.to_string();
    text.lines().next().unwrap_or("the script failed").to_owned()
}

/// A Lua state with only the safe parts, the limits and gensystray's functions.
fn sandbox(env: BTreeMap<String, String>, deadline: Instant) -> mlua::Result<Lua> {
    let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8, LuaOptions::default())?;
    lua.set_memory_limit(MAX_MEMORY)?;
    let g = lua.globals();
    for name in ["dofile", "loadfile", "load", "loadstring", "require", "collectgarbage", "print"] {
        g.raw_set(name, LuaValue::Nil)?;
    }
    if let Ok(string) = g.raw_get::<Table>("string") {
        string.raw_set("dump", LuaValue::Nil)?;
    }
    let expired = move || Instant::now() >= deadline;
    // every coroutine too (none can be made, but a global hook leaves no gap)
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(HOOK_EVERY), move |_, _| {
        if expired() { Err(mlua::Error::runtime(TIME_LIMIT)) } else { Ok(VmState::Continue) }
    })?;
    // `pcall` and `xpcall` would catch the time limit: once it has passed, they raise it again
    for name in ["pcall", "xpcall"] {
        let original: Function = g.raw_get(name)?;
        let guarded = lua.create_function(move |_, args: MultiValue| {
            let result: MultiValue = original.call(args)?;
            if expired() { Err(mlua::Error::runtime(TIME_LIMIT)) } else { Ok(result) }
        })?;
        g.raw_set(name, guarded)?;
    }
    g.raw_set("env", lua.create_function(move |_, name: String| Ok(env.get(&name).cloned()))?)?;
    let sent = Rc::new(Cell::new(0usize));
    g.raw_set(
        "request",
        lua.create_function(move |lua, spec: Table| {
            if sent.get() >= MAX_REQUESTS {
                return Err(mlua::Error::runtime(format!("a script may send at most {MAX_REQUESTS} requests")));
            }
            sent.set(sent.get() + 1);
            lua_request(lua, &spec, deadline)
        })?,
    )?;
    let json = lua.create_table()?;
    json.raw_set(
        "decode",
        lua.create_function(|lua, text: mlua::LuaString| {
            if text.as_bytes().len() > MAX_JSON_TEXT {
                return Err(mlua::Error::runtime(format!("json.decode: longer than {} KiB", MAX_JSON_TEXT / 1024)));
            }
            let v: Value = serde_json::from_slice(&text.as_bytes())
                .map_err(|e| mlua::Error::runtime(format!("json.decode: not JSON ({e})")))?;
            to_lua(lua, &v, 0)
        })?,
    )?;
    json.raw_set(
        "encode",
        lua.create_function(|_, v: LuaValue| {
            let v = from_lua(&v, 0, &mut Budget { values: MAX_JSON_VALUES, bytes: MAX_JSON_BYTES })?;
            serde_json::to_string(&v).map_err(|e| mlua::Error::runtime(format!("json.encode: {e}")))
        })?,
    )?;
    g.raw_set("json", json)?;
    drop(g);
    Ok(lua)
}

/// `request{ url=, method=, headers={}, body= }`.
fn lua_request(lua: &Lua, spec: &Table, deadline: Instant) -> mlua::Result<Table> {
    let url: String = spec.get("url").map_err(|_| mlua::Error::runtime("request: `url` must be a string"))?;
    let method = match spec.get::<Option<String>>("method")? {
        None => Method::Get,
        Some(m) => Method::parse(&m).ok_or_else(|| mlua::Error::runtime(format!("request: unknown method `{m}`")))?,
    };
    let mut headers = Vec::new();
    if let Some(h) = spec.get::<Option<Table>>("headers")? {
        for pair in h.pairs::<String, String>() {
            headers.push(pair.map_err(|_| mlua::Error::runtime("request: `headers` must map names to strings"))?);
        }
    }
    // the method, the headers and the body are checked by `http::exchange`, as for `request { }`
    let body: Option<String> = spec.get("body")?;
    let out = Outgoing { method, url, headers, body };
    // a script is stopped by its process's kill; nothing else cancels it
    let reply = http::exchange(&out, deadline, &AtomicBool::new(false)).map_err(|f| match f {
        Failure::TimedOut | Failure::Cancelled => mlua::Error::runtime(TIME_LIMIT),
        // no URL in the message: a script builds it, often with a token from `env()` in its path
        Failure::Other(e) => mlua::Error::runtime(format!("request: {e}")),
    })?;
    let t = lua.create_table()?;
    t.raw_set("status", reply.status)?;
    t.raw_set("body", lua.create_string(reply.body.as_bytes())?)?;
    let h = lua.create_table()?;
    for (k, v) in reply.headers {
        h.raw_set(k, v)?;
    }
    t.raw_set("headers", h)?;
    Ok(t)
}

fn too_deep() -> mlua::Error {
    mlua::Error::runtime(format!("json: deeper than {MAX_DEPTH} levels"))
}

/// JSON to Lua: lists become sequences from 1, `null` becomes `nil`.
fn to_lua(lua: &Lua, v: &Value, depth: usize) -> mlua::Result<LuaValue> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    Ok(match v {
        Value::Null => LuaValue::Nil,
        Value::Bool(b) => LuaValue::Boolean(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => LuaValue::Integer(i),
            None => LuaValue::Number(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => LuaValue::String(lua.create_string(s)?),
        Value::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, x) in a.iter().enumerate() {
                t.raw_set(i + 1, to_lua(lua, x, depth + 1)?)?;
            }
            LuaValue::Table(t)
        }
        Value::Object(o) => {
            let t = lua.create_table_with_capacity(0, o.len())?;
            for (k, x) in o {
                t.raw_set(k.as_str(), to_lua(lua, x, depth + 1)?)?;
            }
            LuaValue::Table(t)
        }
    })
}

/// What `json.encode` may still write.
struct Budget {
    values: usize,
    bytes: usize,
}

impl Budget {
    fn take(&mut self, bytes: usize) -> mlua::Result<()> {
        if self.values == 0 || self.bytes < bytes {
            return Err(mlua::Error::runtime(format!(
                "json.encode: more than {MAX_JSON_VALUES} values or {} KiB of text",
                MAX_JSON_BYTES / 1024
            )));
        }
        self.values -= 1;
        self.bytes -= bytes;
        Ok(())
    }
}

/// Lua to JSON: a table whose keys are exactly 1..n is a list, else an object with string keys. A
/// table that holds itself is caught by the depth limit; a table or a text used many times, by the
/// budget.
fn from_lua(v: &LuaValue, depth: usize, budget: &mut Budget) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    budget.take(match v {
        LuaValue::String(s) => s.as_bytes().len(),
        _ => 0,
    })?;
    Ok(match v {
        LuaValue::Nil => Value::Null,
        LuaValue::Boolean(b) => Value::Bool(*b),
        LuaValue::Integer(i) => Value::Number((*i).into()),
        LuaValue::Number(f) => {
            Value::Number(Number::from_f64(*f).ok_or_else(|| mlua::Error::runtime("json.encode: NaN or infinity"))?)
        }
        LuaValue::String(s) => Value::String(s.to_str()?.to_owned()),
        LuaValue::Table(t) => {
            let n = t.raw_len();
            let pairs: Vec<(LuaValue, LuaValue)> = t.pairs::<LuaValue, LuaValue>().collect::<mlua::Result<_>>()?;
            if n > 0 && pairs.len() == n {
                let mut list = Vec::with_capacity(n);
                for i in 1..=n {
                    list.push(from_lua(&t.raw_get::<LuaValue>(i)?, depth + 1, budget)?);
                }
                Value::Array(list)
            } else {
                let mut map = Map::new();
                for (k, x) in &pairs {
                    let key = match k {
                        LuaValue::String(s) => s.to_str()?.to_owned(),
                        LuaValue::Integer(i) => i.to_string(),
                        _ => return Err(mlua::Error::runtime("json.encode: a key that is not a string or a number")),
                    };
                    budget.take(key.len())?;
                    map.insert(key, from_lua(x, depth + 1, budget)?);
                }
                Value::Object(map)
            }
        }
        _ => return Err(mlua::Error::runtime("json.encode: a function or other value that JSON cannot hold")),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn out(script: &str) -> Outcome {
        run(script, BTreeMap::from([("TOKEN".to_owned(), "abc".to_owned())]), soon())
    }

    fn failed(script: &str) -> String {
        match out(script) {
            Outcome::Failed(e) => e,
            other => panic!("{script}: {other:?}"),
        }
    }

    #[test]
    fn a_script_returns_its_label() {
        assert_eq!(out("return 'up'"), Outcome::Done("up".into()));
        assert_eq!(out("return 42"), Outcome::Done("42".into()));
        assert_eq!(out("return { label = 'x' .. 1 }"), Outcome::Done("x1".into()));
        assert_eq!(out("return env('TOKEN') .. (env('NOPE') or '-')"), Outcome::Done("abc-".into()));
        assert!(failed("return nil").contains("must return the label"));
        assert!(failed("return {}").contains("no `label`"));
        assert!(failed("error('boom')").contains("boom"));
        assert!(failed("this is not lua").contains("syntax error") || failed("this is not lua").contains("expected"));
    }

    #[test]
    fn json_goes_both_ways() {
        assert_eq!(
            out(
                r#"local t = json.decode('{"a":[1,2,{"b":"c"}],"n":null,"f":1.5}') return t.a[3].b .. #t.a .. tostring(t.n) .. t.f"#
            ),
            Outcome::Done("c3nil1.5".into())
        );
        assert_eq!(out("return json.encode({1, 2, 3})"), Outcome::Done("[1,2,3]".into()));
        assert_eq!(out("return json.encode({a = true})"), Outcome::Done(r#"{"a":true}"#.into()));
        assert!(failed("return json.decode('{')").contains("not JSON"));
        assert!(failed("local t = {} t.t = t return json.encode(t)").contains("deeper than"));
        assert!(failed("return json.encode({f = function() end})").contains("JSON cannot hold"));
        let deep = format!("return json.decode('{}{}')", "[".repeat(100), "]".repeat(100));
        assert!(failed(&deep).contains("deeper than"));
        assert!(failed("return json.encode(0/0)").contains("NaN"));
        // the same table many times: 2^40 values, from a few lines of Lua
        let e = failed("local t = {1} for i = 1, 40 do t = {t, t} end return json.encode(t)");
        assert!(e.contains("more than 200000 values"), "{e}");
        let e = failed("local s = string.rep('x', 1 << 20) return json.encode({s, s, s, s, s})");
        assert!(e.contains("KiB of text"), "{e}");
        let e = failed("return json.decode(string.rep(' ', 3 << 20) .. '1')");
        assert!(e.contains("longer than"), "{e}");
    }

    /// The sandbox: nothing reads a file, runs a program, loads code or reaches the C library.
    #[test]
    fn a_script_cannot_reach_the_system() {
        for name in [
            "os",
            "io",
            "package",
            "require",
            "debug",
            "coroutine",
            "load",
            "loadstring",
            "loadfile",
            "dofile",
            "collectgarbage",
            "print",
        ] {
            assert_eq!(out(&format!("return tostring({name})")), Outcome::Done("nil".into()), "{name}");
        }
        assert_eq!(out("return tostring(string.dump)"), Outcome::Done("nil".into()));
        // the string metatable gives no way back to a removed function
        assert_eq!(out("return tostring(getmetatable('').__index.dump)"), Outcome::Done("nil".into()));
    }

    #[test]
    fn a_script_stops_at_its_time_limit_even_inside_pcall() {
        let quick = Instant::now() + Duration::from_millis(200);
        let started = Instant::now();
        let r = run("while true do pcall(function() while true do end end) end", BTreeMap::new(), quick);
        assert_eq!(r, Outcome::TimedOut);
        let r = run(
            "while true do xpcall(function() while true do end end, function() end) end",
            BTreeMap::new(),
            quick + Duration::from_millis(200),
        );
        assert_eq!(r, Outcome::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[test]
    fn a_script_cannot_use_more_than_its_memory() {
        let e = failed("local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end return 'no'");
        assert!(e.contains("memory"), "{e}");
        assert!(
            failed("return string.rep('x', 1 << 40)").contains("memory")
                || failed("return string.rep('x', 1 << 40)").contains("too large")
        );
    }

    #[test]
    fn a_long_label_is_cut() {
        match out("return string.rep('é', 100000)") {
            Outcome::Done(l) => assert!(l.len() <= MAX_LABEL && l.is_char_boundary(l.len())),
            other => panic!("{other:?}"),
        }
    }

    /// Security review F3: a token in the path (bot and webhook URLs) never reaches a message.
    #[test]
    fn a_request_error_from_a_script_never_names_the_url() {
        let e = failed("return request{ url = 'https://api.invalid/bot' .. env('TOKEN') .. '/getMe' }.status");
        assert!(!e.contains("abc") && !e.contains("api.invalid"), "{e}");
        let e = failed("return request{ url = 'http://' .. env('TOKEN') .. '.example/' }.status");
        assert!(!e.contains("abc"), "{e}");
    }

    #[test]
    fn a_request_from_a_script_keeps_the_rules() {
        let e = failed("return request{ url = 'http://example.com/' }.status");
        assert!(e.contains("only for this machine"), "{e}");
        let e = failed("return request{ url = 'https://x.example/', body = 'x' }.status");
        assert!(e.contains("sends no body"), "{e}");
        let e = failed("return request{ url = 'https://x.example/', headers = { A = 'x\\r\\nB: y' } }.status");
        assert!(e.contains("line break"), "{e}");
        let e = failed("return request{ url = 'https://x.example/', headers = { Host = 'evil.example' } }.status");
        assert!(e.contains("sets `Host` itself"), "{e}");
        let e = failed("return request{ url = 'https://x.example/', method = 'TRACE' }.status");
        assert!(e.contains("unknown method"), "{e}");
    }
}

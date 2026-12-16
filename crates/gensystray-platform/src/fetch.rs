// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The runner's side of `request { }` and `lua` ([`gensystray_fetch`]).
//!
//! - A request runs on a thread of its own and reports one [`Event::ProcessExited`], as a process
//!   would: the label in stdout, a status other than 2xx as the exit code, a failure as
//!   [`Exit::Abnormal`] with its reason in stderr. A kill (a reload, Exit) cancels it; its late
//!   report is dropped by the core.
//! - A Lua script runs in a process: `gensystray __lua TIMEOUT_MS FILE` ([`lua_main`]), started as
//!   a `#!` script is, so it gets the same private file, environment, timeout and kill. The kill is
//!   what stops a call that never returns to Lua.
//!
//! Both read the command's environment: the login shell's, then the config's `env { }`, without
//! gensystray's reserved `GST_*` names.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use gensystray_core::config::model::Request;
use gensystray_core::{Event, Exit, RESERVED_ENV, RunId};
use gensystray_fetch::Outcome;

use crate::Input;
use crate::runner::MAX_STDOUT;

/// The hidden command that runs one Lua script.
pub const LUA_COMMAND: &str = "__lua";
/// Largest Lua script read, in bytes.
pub const MAX_SCRIPT: u64 = 1 << 20;
/// A request's thread: TLS and JSON need more than a pipe reader.
const REQUEST_STACK: usize = 1 << 20;
/// Most request threads at once. A cancelled request (a reload, Exit) keeps its thread, and its
/// place here, until the exchange ends at its deadline: reloads cannot pile up threads.
pub const MAX_IN_FLIGHT: usize = 32;
/// Time a run gets without a timeout (only supervised runs have them; this is a guard).
const NO_TIMEOUT: Duration = Duration::from_secs(30);

/// The environment of a request, built as the runner builds a process's: gensystray's own
/// environment (`own`), then the login shell's (`login`, empty when it is off or not read), without
/// gensystray's reserved names, then the run's own variables (`extra`: the config's `env { }` and
/// the core's `GST_*`). Names or values that are not UTF-8 are left out.
pub fn environment(
    own: impl IntoIterator<Item = (OsString, OsString)>,
    login: &[(OsString, OsString)],
    extra: &[(String, String)],
) -> BTreeMap<String, String> {
    let own: Vec<(OsString, OsString)> = own.into_iter().collect();
    let mut env: BTreeMap<String, String> =
        own.iter().chain(login).filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.to_str()?.to_owned()))).collect();
    for k in RESERVED_ENV {
        env.remove(*k);
    }
    env.extend(extra.iter().cloned());
    env
}

/// Request threads still running, cancelled ones included.
#[derive(Debug, Default, Clone)]
pub struct InFlight(Arc<AtomicUsize>);

impl InFlight {
    pub fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// Gives back a thread's place when the thread ends, however it ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Starts `req` on a thread; returns its cancel flag. With [`MAX_IN_FLIGHT`] threads running, the
/// request is not sent: the error becomes the run's failure.
pub fn start_request(
    tx: Sender<Input>,
    run: RunId,
    req: Request,
    env: BTreeMap<String, String>,
    timeout_ms: Option<u32>,
    in_flight: &InFlight,
) -> io::Result<Arc<AtomicBool>> {
    if in_flight.0.fetch_add(1, Ordering::Relaxed) >= MAX_IN_FLIGHT {
        in_flight.0.fetch_sub(1, Ordering::Relaxed);
        return Err(io::Error::other(format!("not sent: {MAX_IN_FLIGHT} requests are still running")));
    }
    let slot = Slot(Arc::clone(&in_flight.0));
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let limit = timeout_ms.map_or(NO_TIMEOUT, |ms| Duration::from_millis(u64::from(ms)));
    // a thread that cannot start drops its closure, and with it the slot
    std::thread::Builder::new().name(format!("run-{}-request", run.0)).stack_size(REQUEST_STACK).spawn(move || {
        let _slot = slot;
        let deadline = Instant::now() + limit;
        let outcome = gensystray_fetch::request(&req, &|k| env.get(k).cloned(), deadline, &flag);
        let _ = tx.send(Input::Core(exited(run, outcome)));
    })?;
    Ok(cancel)
}

/// Cancels a request started by [`start_request`].
pub fn cancel(flag: &AtomicBool) {
    flag.store(true, Ordering::Relaxed);
}

/// The run's exit, as the core reads a process's.
fn exited(run: RunId, outcome: Outcome) -> Event {
    let (exit, stdout, stderr) = match outcome {
        Outcome::Done(label) => (Exit::Code(0), label, String::new()),
        Outcome::Status { code, body, message } => (Exit::Code(i32::from(code)), cut(body, MAX_STDOUT), message),
        Outcome::Failed(message) => (Exit::Abnormal, String::new(), message),
        Outcome::TimedOut => (Exit::TimedOut, String::new(), String::new()),
        Outcome::Cancelled => (Exit::Abnormal, String::new(), "stopped".into()),
    };
    Event::ProcessExited { run, exit, stdout, stderr }
}

fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// The interpreter that runs a Lua script: gensystray itself, with the run's timeout.
pub fn lua_interpreter(timeout_ms: Option<u32>) -> io::Result<Vec<String>> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_str().ok_or_else(|| io::Error::other("gensystray's own path is not UTF-8"))?.to_owned();
    let ms = timeout_ms.map_or(NO_TIMEOUT.as_millis(), u128::from);
    Ok(vec![exe, LUA_COMMAND.to_owned(), ms.to_string()])
}

/// `gensystray __lua TIMEOUT_MS FILE`: runs the script in FILE and prints its label; a failure goes
/// to stderr with exit code 1. The runner kills this process at its timeout; the script's own time
/// limit comes a second later, as a guard.
pub fn lua_main(args: &[String]) -> u8 {
    let [ms, file] = args else {
        eprintln!("usage: gensystray {LUA_COMMAND} TIMEOUT_MS FILE");
        return 2;
    };
    let Ok(ms) = ms.parse::<u64>() else {
        eprintln!("{LUA_COMMAND}: `{ms}` is not a number of milliseconds");
        return 2;
    };
    let script = match read_script(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read the script: {e}");
            return 1;
        }
    };
    let env: BTreeMap<String, String> =
        std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
    let deadline = Instant::now() + Duration::from_millis(ms) + Duration::from_secs(1);
    // the Lua hook does not run inside a `__gc` finalizer or a long C call (a pattern match), so
    // the hook's limit can be passed; this thread ends the process at the same deadline, even if
    // the runner's kill never comes
    let watchdog = std::thread::Builder::new().name("lua-watchdog".into()).spawn(move || {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        eprintln!("the script ran past its time limit");
        std::process::exit(1);
    });
    if let Err(e) = watchdog {
        eprintln!("cannot start the script's time limit: {e}");
        return 1;
    }
    match gensystray_fetch::lua::run(&script, env, deadline) {
        Outcome::Done(label) => {
            println!("{label}");
            0
        }
        // the error is the run's output, as a script's own text would be (`on output`, `on_error`),
        // and goes to the log through stderr
        Outcome::Failed(e) | Outcome::Status { message: e, .. } => {
            println!("{e}");
            eprintln!("{e}");
            1
        }
        Outcome::TimedOut | Outcome::Cancelled => {
            eprintln!("the script ran past its time limit");
            1
        }
    }
}

/// The script file: a regular file (not a FIFO), at most [`MAX_SCRIPT`] bytes.
fn read_script(path: &str) -> io::Result<String> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut s = String::new();
    f.take(MAX_SCRIPT + 1).read_to_string(&mut s)?;
    if s.len() as u64 > MAX_SCRIPT {
        return Err(io::Error::other(format!("larger than {} KiB", MAX_SCRIPT / 1024)));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
    }

    /// The same order as a process gets: own, then login, minus reserved names, then the run's.
    #[test]
    fn the_environment_is_built_as_a_processs() {
        let own = os(&[("A", "own"), ("C", "own"), ("TOKEN", "own"), ("GST_VALUE", "own")]);
        let login = os(&[("A", "login"), ("B", "login"), ("GST_NAME", "login")]);
        let extra = [("A".to_owned(), "config".to_owned()), ("GST_INSTANCE".to_owned(), "work".to_owned())];
        let env = environment(own.clone(), &login, &extra);
        let get = |k: &str| env.get(k).map(String::as_str);
        assert_eq!(
            (get("A"), get("B"), get("C"), get("TOKEN")),
            (Some("config"), Some("login"), Some("own"), Some("own"))
        );
        assert!(get("GST_VALUE").is_none() && get("GST_NAME").is_none());
        // the core's own `GST_*` values reach the run
        assert_eq!(get("GST_INSTANCE"), Some("work"));
        // without a login shell (`login_env = false`, or not read): gensystray's own environment
        let env = environment(own, &[], &[]);
        assert_eq!(env.get("TOKEN").map(String::as_str), Some("own"));
    }

    /// A thread holds its place until it ends; past the limit nothing is sent.
    #[test]
    fn request_threads_are_limited_until_they_really_end() {
        let in_flight = InFlight::default();
        let (tx, rx) = std::sync::mpsc::channel();
        // a port with nothing on it: the request fails at once
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let req = Request {
            url: format!("http://127.0.0.1:{closed}/"),
            method: gensystray_core::config::model::Method::Get,
            headers: Vec::new(),
            body: None,
            select: Vec::new(),
            label: None,
        };
        in_flight.0.store(MAX_IN_FLIGHT, Ordering::Relaxed);
        let e = start_request(tx.clone(), RunId(1), req.clone(), BTreeMap::new(), Some(5_000), &in_flight).unwrap_err();
        assert!(e.to_string().contains("still running"), "{e}");
        assert_eq!(in_flight.count(), MAX_IN_FLIGHT);
        in_flight.0.store(0, Ordering::Relaxed);
        start_request(tx, RunId(2), req, BTreeMap::new(), Some(5_000), &in_flight).unwrap();
        let Ok(Input::Core(Event::ProcessExited { run, exit, .. })) = rx.recv_timeout(Duration::from_secs(5)) else {
            panic!("no report")
        };
        assert_eq!((run, exit), (RunId(2), Exit::Abnormal));
        // the slot is given back when the thread ends, just after its report
        let until = Instant::now() + Duration::from_secs(2);
        while in_flight.count() != 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(in_flight.count(), 0);
    }

    #[test]
    fn an_outcome_is_reported_as_an_exit() {
        let run = RunId(1);
        let ev = |o| exited(run, o);
        assert_eq!(
            ev(Outcome::Done("42".into())),
            Event::ProcessExited { run, exit: Exit::Code(0), stdout: "42".into(), stderr: String::new() }
        );
        assert!(matches!(
            ev(Outcome::Status { code: 404, body: "nope".into(), message: "x: HTTP 404".into() }),
            Event::ProcessExited { exit: Exit::Code(404), .. }
        ));
        assert!(matches!(ev(Outcome::TimedOut), Event::ProcessExited { exit: Exit::TimedOut, .. }));
        assert!(matches!(ev(Outcome::Failed("e".into())), Event::ProcessExited { exit: Exit::Abnormal, .. }));
    }
}

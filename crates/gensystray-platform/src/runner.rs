// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Process endpoint: runs [`CommandSpec`]s, enforces timeouts, reports exits.
//!
//! Invariants:
//! - stdin is `/dev/null`; every child gets its own process group, so a timeout kills its whole tree
//!   and a Ctrl-C on gensystray does not kill launched applications.
//! - Every spawn ends in exactly one [`Event::ProcessExited`], sent as soon as the child itself exits:
//!   after the exit the pipes are read for at most [`AFTER_EXIT`] more. A background job or a detached
//!   grandchild that keeps stdout or stderr open never delays the report, and it is not killed: its
//!   pipes stay drained (and the data dropped) until it closes them, so it never gets `SIGPIPE`.
//! - With capture, stdout is capped at [`MAX_STDOUT`] (the start is kept) and the last [`MAX_STDERR`]
//!   bytes of stderr are reported. A stream ([`Runner::stream`]) reports each line of stdout instead
//!   ([`Event::ProcessLine`], at most [`STREAM_LINES_PER_SECOND`] a second, always the latest line,
//!   each cut at [`MAX_LINE`] bytes), and has no timeout. Without capture (clicks, `on` blocks, watch and emit commands) the
//!   child gets no pipes at all: stdout and stderr are gensystray's own, so an application started
//!   from the menu keeps running, and keeps writing, after gensystray exits.
//! - A command that needs the login shell's environment ([`crate::login_env`]) never blocks the loop:
//!   the environment is captured on a thread the first time a command needs it, and commands wait in
//!   a list until it arrives ([`Input::LoginEnv`]). A command waits at most [`MAX_HOLD_MS`]: then it
//!   starts with gensystray's own environment, even if the shell never answers.
//! - Every child is reaped. A kill never hits a reused PID: the waiter first waits with `WNOWAIT` (the
//!   child stays a zombie, so its PID cannot be reused), marks the run finished under a lock, and only
//!   then reaps it. After that, the group is never signalled again.
//! - `#!` scripts and the scripts that `in_terminal` commands run (they set the environment, so a
//!   terminal server with its own environment still passes the values) are written to a private directory (0700, owned by us, not
//!   a symlink) and deleted after the run.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gensystray_core::config::model::LoginEnv;
use gensystray_core::{
    CommandSpec, Event, Exit, MAX_HOLD_MS, Program, RESERVED_ENV, RunId, STREAM_LINES_PER_SECOND, Terminal,
};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};

use crate::Input;

/// Largest captured stdout per run.
pub const MAX_STDOUT: usize = 64 * 1024;
/// How much of the end of stderr a run reports.
pub const MAX_STDERR: usize = 4 * 1024;
/// How long the pipes are still read after the child exited.
pub const AFTER_EXIT: Duration = Duration::from_millis(250);
/// Stack size of the per-child waiter and reader threads (they only read a pipe and wait).
const THREAD_STACK: usize = 64 * 1024;
/// Read size of the pipe readers.
const CHUNK: usize = 8 * 1024;
/// Longest line of a stream; the rest of a longer line is dropped.
pub const MAX_LINE: usize = 4 * 1024;

/// What a child's output is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    /// No pipes: the child writes where gensystray writes.
    Inherit,
    /// Collected and reported with the exit.
    Capture,
    /// Each line of stdout is reported as it comes.
    Lines,
}

/// macOS GUI apps start with a minimal `PATH`; these are added (when they exist) so Homebrew tools run.
#[cfg(target_os = "macos")]
const EXTRA_PATH: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
#[cfg(not(target_os = "macos"))]
const EXTRA_PATH: &[&str] = &[];

/// Known terminals in the order they are tried, with the arguments put before the command.
#[cfg_attr(all(not(target_os = "linux"), not(test)), expect(dead_code, reason = "Terminal::Default uses Terminal.app"))]
const TERMINALS: &[(&str, &[&str])] = &[
    ("foot", &[]),
    ("kitty", &[]),
    ("alacritty", &["-e"]),
    ("wezterm", &["start", "--"]),
    ("gnome-terminal", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("xterm", &["-e"]),
];

/// What the waiter and [`Runner::expire`] share about one run.
#[derive(Debug, Default)]
struct Flags {
    /// The child has exited (it may not be reaped yet). Its process group is never signalled again.
    finished: bool,
    /// The group was killed because the run passed its timeout.
    timed_out: bool,
}

#[derive(Debug)]
struct Running {
    pid: Pid,
    deadline: Option<Instant>,
    flags: Arc<Mutex<Flags>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // a poisoned lock only means a panic elsewhere; the data stays usable
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Spawns and supervises child processes.
#[derive(Debug)]
pub struct Runner {
    tx: Sender<Input>,
    shell: String,
    running: HashMap<RunId, Running>,
    private: Option<PathBuf>,
    /// Shell environments, by shell path: `None` while the capture runs.
    login: HashMap<String, Option<Env>>,
    /// Commands waiting for a login environment, in arrival order.
    waiting: Vec<Waiting>,
    /// Requests running on their threads ([`crate::fetch`]): their cancel flags.
    fetching: HashMap<RunId, Arc<AtomicBool>>,
    /// Request threads still running, cancelled ones included ([`crate::fetch::MAX_IN_FLIGHT`]).
    in_flight: crate::fetch::InFlight,
}

/// An environment as `(name, value)` pairs.
pub type Env = Vec<(OsString, OsString)>;

#[derive(Debug)]
struct Waiting {
    run: RunId,
    shell: String,
    spec: CommandSpec,
    output: Output,
    timeout_ms: Option<u32>,
    /// When it starts without the login environment.
    until: Instant,
}

impl Runner {
    /// `$SHELL` is read once here (v2 read it at parse time). Nothing runs until a command needs it.
    pub fn new(tx: Sender<Input>) -> Self {
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        Self {
            tx,
            shell,
            running: HashMap::new(),
            private: None,
            login: HashMap::new(),
            waiting: Vec::new(),
            fetching: HashMap::new(),
            in_flight: crate::fetch::InFlight::default(),
        }
    }

    /// The shell whose environment `which` asks for; `None` for gensystray's own.
    fn login_shell(&self, which: &LoginEnv) -> Option<String> {
        match which {
            LoginEnv::Off => None,
            LoginEnv::UserShell => Some(self.shell.clone()),
            LoginEnv::Shell(sh) => Some(sh.clone()),
        }
    }

    /// Starts reading the login environments that `config` asks for, so the first command does not
    /// wait for them. Configs with `login_env = false` start nothing.
    pub fn prepare(&mut self, config: &gensystray_core::config::model::Config) {
        for inst in &config.instances {
            let which = match &inst.tray.login_env {
                LoginEnv::Shell(sh) => LoginEnv::Shell(expand_home(sh)),
                other => other.clone(),
            };
            if let Some(shell) = self.login_shell(&which)
                && !self.login.contains_key(&shell)
            {
                self.capture(&shell);
            }
        }
    }

    /// Starts capturing the environment of `shell` on a thread; it reports [`Input::LoginEnv`].
    fn capture(&mut self, shell: &str) {
        self.login.insert(shell.to_owned(), None);
        let (tx, sh) = (self.tx.clone(), shell.to_owned());
        let started = std::thread::Builder::new().name("login-env".into()).stack_size(THREAD_STACK).spawn(move || {
            let result = crate::login_env::capture(&sh, crate::login_env::TIMEOUT);
            let _ = tx.send(Input::LoginEnv { shell: sh, result });
        });
        if let Err(e) = started {
            let _ = self.tx.send(Input::LoginEnv { shell: shell.to_owned(), result: Err(e.to_string()) });
        }
    }

    /// The environment of `shell` arrived: logs the outcome once and starts the commands waiting for
    /// it. Returns those runs; the caller tells the core ([`Event::ProcessStarted`]) at once.
    pub fn login_env_ready(&mut self, shell: &str, result: Result<Env, String>) -> Vec<RunId> {
        let env = match result {
            Ok(env) => {
                let path = env.iter().find(|(k, _)| k == "PATH").map(|(_, v)| v.to_string_lossy().into_owned());
                eprintln!("gensystray: commands use the environment of {shell} (PATH={})", path.unwrap_or_default());
                env
            }
            Err(why) => {
                eprintln!("gensystray: cannot read the environment of {shell} ({why}); commands use gensystray's own");
                Vec::new()
            }
        };
        self.login.insert(shell.to_owned(), Some(env));
        let (ready, rest): (Vec<Waiting>, Vec<Waiting>) =
            std::mem::take(&mut self.waiting).into_iter().partition(|w| w.shell == shell);
        self.waiting = rest;
        ready
            .into_iter()
            .map(|w| {
                self.launch(w.run, w.spec, w.output, w.timeout_ms);
                w.run
            })
            .collect()
    }

    /// Whether commands still wait for a login environment.
    pub fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Starts, with gensystray's own environment, the commands that waited [`MAX_HOLD_MS`] for a
    /// login shell that has not answered. Returns those runs, as [`Runner::login_env_ready`] does.
    /// A late answer still sets the environment for later commands.
    pub fn release_overdue(&mut self, now: Instant) -> Vec<RunId> {
        let mut shells: Vec<String> = self.waiting.iter().filter(|w| w.until <= now).map(|w| w.shell.clone()).collect();
        shells.sort();
        shells.dedup();
        let why = format!("no answer within {} s", MAX_HOLD_MS / 1000);
        shells.into_iter().flat_map(|sh| self.login_env_ready(&sh, Err(why.clone()))).collect()
    }

    /// Starts every waiting command with gensystray's own environment (the program is quitting).
    pub fn release_all(&mut self) -> Vec<RunId> {
        let mut shells: Vec<String> = self.waiting.iter().map(|w| w.shell.clone()).collect();
        shells.sort();
        shells.dedup();
        shells.into_iter().flat_map(|sh| self.login_env_ready(&sh, Err("gensystray is quitting".into()))).collect()
    }

    /// Earliest timeout among running children, or end of a hold for the login environment.
    pub fn next_deadline(&self) -> Option<Instant> {
        let holds = self.waiting.iter().map(|w| w.until);
        self.running.values().filter_map(|r| r.deadline).chain(holds).min()
    }

    /// Kills every child whose timeout has passed; they report [`Exit::TimedOut`].
    pub fn expire(&mut self, now: Instant) {
        for r in self.running.values_mut().filter(|r| r.deadline.is_some_and(|d| d <= now)) {
            r.deadline = None;
            let mut flags = lock(&r.flags);
            if !flags.finished {
                flags.timed_out = true;
                // The child is alive or an unreaped zombie, so its PID (= PGID) is still ours.
                let _ = rustix::process::kill_process_group(r.pid, Signal::KILL);
            }
        }
    }

    /// Kills the process group of a run, if it is still running. A run still waiting for its login
    /// environment is dropped and reports [`Exit::Abnormal`].
    pub fn kill(&mut self, run: RunId) {
        if let Some(i) = self.waiting.iter().position(|w| w.run == run) {
            self.waiting.remove(i);
            let _ = self.tx.send(Input::Core(Event::ProcessExited {
                run,
                exit: Exit::Abnormal,
                stdout: String::new(),
                stderr: "killed before it started".into(),
            }));
            return;
        }
        if let Some(flag) = self.fetching.get(&run) {
            crate::fetch::cancel(flag);
            return;
        }
        if let Some(r) = self.running.get_mut(&run) {
            r.deadline = None;
            let flags = lock(&r.flags);
            if !flags.finished {
                // The child is alive or an unreaped zombie, so its PID (= PGID) is still ours.
                let _ = rustix::process::kill_process_group(r.pid, Signal::KILL);
            }
        }
    }

    /// Forgets a run after its exit event reached the loop.
    pub fn reaped(&mut self, run: RunId) {
        self.running.remove(&run);
        self.fetching.remove(&run);
    }

    /// Starts `spec`. A command that cannot start reports [`Exit::Abnormal`] with the reason in
    /// `stderr`; the core writes the message that names the item.
    /// Starts a run, or holds it until the login shell's environment is read: then it returns
    /// false, and the caller tells the core ([`Event::ProcessWaiting`]).
    pub fn spawn(&mut self, run: RunId, spec: CommandSpec, capture: bool, timeout_ms: Option<u32>) -> bool {
        self.launch(run, spec, if capture { Output::Capture } else { Output::Inherit }, timeout_ms)
    }

    /// Starts a stream: a command that keeps running, whose stdout lines are reported as
    /// [`Event::ProcessLine`]. Held for the login environment as [`Runner::spawn`] is.
    pub fn stream(&mut self, run: RunId, spec: CommandSpec) -> bool {
        self.launch(run, spec, Output::Lines, None)
    }

    fn launch(&mut self, run: RunId, spec: CommandSpec, output: Output, timeout_ms: Option<u32>) -> bool {
        let login = match self.login_shell(&spec.login_env) {
            None => Vec::new(),
            Some(shell) => match self.login.get(&shell) {
                Some(Some(env)) => env.clone(),
                known => {
                    if known.is_none() {
                        self.capture(&shell);
                    }
                    let until = Instant::now() + Duration::from_millis(MAX_HOLD_MS);
                    self.waiting.push(Waiting { run, shell, spec, output, timeout_ms, until });
                    return false;
                }
            },
        };
        if let Err(e) = self.start(run, spec, &login, output, timeout_ms) {
            let _ = self.tx.send(Input::Core(Event::ProcessExited {
                run,
                exit: Exit::Abnormal,
                stdout: String::new(),
                stderr: format!("cannot start the command: {e}"),
            }));
        }
        true
    }

    fn private_dir(&mut self) -> io::Result<PathBuf> {
        if let Some(d) = &self.private {
            return Ok(d.clone());
        }
        let d = private_dir()?;
        self.private = Some(d.clone());
        Ok(d)
    }

    fn start(
        &mut self,
        run: RunId,
        spec: CommandSpec,
        login: &Env,
        output: Output,
        timeout_ms: Option<u32>,
    ) -> io::Result<()> {
        // not processes of their own: a request runs on a thread, a Lua script in gensystray itself
        let spec = match spec.program {
            Program::Request(req) => {
                let env = crate::fetch::environment(std::env::vars_os(), login, &spec.env);
                let flag = crate::fetch::start_request(self.tx.clone(), run, *req, env, timeout_ms, &self.in_flight)?;
                self.fetching.insert(run, flag);
                return Ok(());
            }
            Program::Lua { script } => CommandSpec {
                program: Program::Script { interpreter: crate::fetch::lua_interpreter(timeout_ms)?, body: script },
                ..spec
            },
            _ => spec,
        };
        // base PATH: the config's `env { PATH = … }`, else the login shell's, else gensystray's own
        let base = spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| "PATH" == k)
            .map(|(_, v)| OsString::from(v))
            .or_else(|| login.iter().find(|(k, _)| k == "PATH").map(|(_, v)| v.clone()))
            .or_else(|| std::env::var_os("PATH"));
        let path_var = search_path(&spec.path, base.as_ref(), EXTRA_PATH, Path::is_dir).or(base);
        // A script body is deleted by the waiter, unless a terminal runs it: the terminal (or `open`)
        // may return before the script starts, so the terminal command deletes it itself.
        let mut script: Option<PathBuf> = None;
        let inner: Vec<OsString> = match spec.program {
            Program::Exec(argv) => argv.into_iter().map(OsString::from).collect(),
            Program::Shell { script, posix } => {
                let sh = if posix { "/bin/sh" } else { self.shell.as_str() };
                vec![sh.into(), "-c".into(), script.into()]
            }
            Program::Script { interpreter, body } => {
                let file = self.write_script(run, &body)?;
                let argv = if spec.terminal.is_some() {
                    // sh -c 'f=$1; shift; "$@" "$f"; s=$?; rm -f -- "$f"; exit $s' sh FILE INTERPRETER...
                    let mut v: Vec<OsString> = vec![
                        "/bin/sh".into(),
                        "-c".into(),
                        "f=$1; shift; \"$@\" \"$f\"; s=$?; rm -f -- \"$f\"; exit $s".into(),
                        "sh".into(),
                        file.clone().into(),
                    ];
                    v.extend(interpreter.into_iter().map(OsString::from));
                    v
                } else {
                    script = Some(file.clone());
                    interpreter.into_iter().map(OsString::from).chain([file.clone().into()]).collect()
                };
                if argv.len() < 2 {
                    let _ = fs::remove_file(&file);
                    return Err(io::Error::other("empty interpreter"));
                }
                argv
            }
            // handled at the top
            Program::Request(_) | Program::Lua { .. } => return Err(io::Error::other("not a process")),
        };
        let argv = match &spec.terminal {
            None => inner,
            // A terminal may hand the command to a server with its own environment (footclient,
            // `kitty --single-instance`, `tmux new-window`): the values go in a private script, never
            // in the arguments, which other users can read.
            Some(Terminal::Custom(prefix)) => {
                let file = self.terminal_script(run, &inner, &spec.env, path_var.as_ref())?;
                prefix.iter().map(OsString::from).chain(["/bin/sh".into(), file.into()]).collect()
            }
            Some(Terminal::Default) => self.default_terminal(run, &inner, &spec.env, path_var.as_ref())?,
        };
        let (prog, args) = argv.split_first().ok_or_else(|| io::Error::other("empty command"))?;
        let mut cmd = Command::new(prog);
        cmd.args(args).envs(login.iter().map(|(k, v)| (k, v)));
        // a `GST_*` value from gensystray's own environment or the profile never reaches a command
        for k in RESERVED_ENV {
            cmd.env_remove(k);
        }
        let piped = || if output == Output::Inherit { Stdio::inherit() } else { Stdio::piped() };
        cmd.envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(piped())
            .stderr(piped())
            .process_group(0);
        if let Some(p) = &path_var {
            cmd.env("PATH", p);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Some(p) = &script {
                    let _ = fs::remove_file(p);
                }
                return Err(io::Error::new(e.kind(), format!("{}: {e}", prog.to_string_lossy())));
            }
        };
        let raw = i32::try_from(child.id()).map_err(io::Error::other)?;
        let pid = Pid::from_raw(raw).ok_or_else(|| io::Error::other("bad pid"))?;
        let flags = Arc::new(Mutex::new(Flags::default()));
        let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(u64::from(ms)));
        self.running.insert(run, Running { pid, deadline, flags: Arc::clone(&flags) });
        if let Err(e) = supervise(self.tx.clone(), run, &mut child, pid, flags, script, output == Output::Lines) {
            // no thread watches the child: kill and reap it here, and report the failure
            let _ = child.kill();
            let _ = child.wait();
            self.running.remove(&run);
            return Err(e);
        }
        Ok(())
    }

    /// A private, executable script that sets the environment, deletes itself and runs `inner`
    /// (`.command`, so Terminal.app opens it).
    fn terminal_script(
        &mut self,
        run: RunId,
        inner: &[OsString],
        env: &[(String, String)],
        path: Option<&OsString>,
    ) -> io::Result<PathBuf> {
        let dir = self.private_dir()?;
        let file = dir.join(format!("term-{}-{}.command", std::process::id(), run.0));
        let text = command_file(inner, env, path);
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o700).open(&file)?;
        f.write_all(text.as_bytes())?;
        Ok(file)
    }

    /// The platform terminal: `$TERMINAL` or the first known terminal on Linux, running the
    /// private script.
    #[cfg(not(target_os = "macos"))]
    fn default_terminal(
        &mut self,
        run: RunId,
        inner: &[OsString],
        env: &[(String, String)],
        path: Option<&OsString>,
    ) -> io::Result<Vec<OsString>> {
        let search = path.cloned().or_else(|| std::env::var_os("PATH")).unwrap_or_default();
        let user = std::env::var("TERMINAL").ok().filter(|t| !t.trim().is_empty());
        let prefix = terminal_prefix(user.as_deref(), |name| find_on_path(name, &search)).ok_or_else(|| {
            io::Error::other(
                "no terminal found: set $TERMINAL or tray { terminal = [\"kitty\", \"-e\"] }, or install one of \
                 foot, kitty, alacritty, wezterm, gnome-terminal, konsole, xfce4-terminal, xterm",
            )
        })?;
        let file = self.terminal_script(run, inner, env, path)?;
        Ok(prefix.into_iter().chain(["/bin/sh".into(), file.into()]).collect())
    }

    /// Terminal.app runs the private script in a new window (`open -a Terminal`).
    #[cfg(target_os = "macos")]
    fn default_terminal(
        &mut self,
        run: RunId,
        inner: &[OsString],
        env: &[(String, String)],
        path: Option<&OsString>,
    ) -> io::Result<Vec<OsString>> {
        let file = self.terminal_script(run, inner, env, path)?;
        Ok(vec!["open".into(), "-a".into(), "Terminal".into(), file.into()])
    }

    fn write_script(&mut self, run: RunId, body: &str) -> io::Result<PathBuf> {
        let dir = self.private_dir()?;
        let path = dir.join(format!("script-{}-{}", std::process::id(), run.0));
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        f.write_all(body.as_bytes())?;
        if !body.ends_with('\n') {
            f.write_all(b"\n")?;
        }
        Ok(path)
    }
}

/// What one pipe reader collected.
#[derive(Debug, Default)]
struct Collected {
    data: Vec<u8>,
    /// The waiter took the data; the reader only drains from now on.
    closed: bool,
}

/// Which part of a stream a reader keeps.
#[derive(Debug, Clone, Copy)]
enum Keep {
    /// The first `n` bytes (stdout).
    Head(usize),
    /// The last `n` bytes (stderr).
    Tail(usize),
}

/// Reads `pipe` to EOF into `into`, keeping the part `keep` asks for. Drops `done` at EOF.
fn read_pipe(mut pipe: impl Read, into: &Mutex<Collected>, keep: Keep, done: Sender<()>) {
    let mut buf = [0u8; CHUNK];
    loop {
        let n = match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut c = lock(into);
        if c.closed {
            continue;
        }
        match keep {
            Keep::Head(max) => {
                let room = max.saturating_sub(c.data.len());
                c.data.extend_from_slice(&buf[..n.min(room)]);
            }
            Keep::Tail(max) => {
                c.data.extend_from_slice(&buf[..n]);
                // trim in batches, not on every read
                if c.data.len() > 2 * max {
                    let cut = c.data.len() - max;
                    c.data.drain(..cut);
                }
            }
        }
    }
    drop(done);
}

/// The newest line of a stream that is not sent yet, shared by its reader and its forwarder.
#[derive(Debug, Default)]
struct Latest {
    line: Option<String>,
    /// The reader reached the end of the pipe.
    closed: bool,
}

type LineSlot = (Mutex<Latest>, Condvar);

/// Reads `pipe` line by line; each complete line (cut at [`MAX_LINE`] bytes) replaces the one not
/// sent yet. A last line without a newline counts too.
fn read_lines(mut pipe: impl Read, slot: &LineSlot) {
    let publish = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        lock(&slot.0).line = Some(text.trim_end_matches('\r').to_owned());
        slot.1.notify_one();
    };
    let mut buf = [0u8; CHUNK];
    let mut line = Vec::new();
    loop {
        let n = match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for &b in &buf[..n] {
            if b == b'\n' {
                publish(&line);
                line.clear();
            } else if line.len() < MAX_LINE {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        publish(&line);
    }
    lock(&slot.0).closed = true;
    slot.1.notify_one();
}

/// Sends the newest line of a stream at most [`STREAM_LINES_PER_SECOND`] times a second, until the
/// reader is done and every line is sent. Drops `done` then.
fn forward_lines(tx: &Sender<Input>, run: RunId, slot: &LineSlot, done: Sender<()>) {
    let gap = Duration::from_millis(1_000 / STREAM_LINES_PER_SECOND);
    loop {
        let line = {
            let mut latest = lock(&slot.0);
            loop {
                if let Some(l) = latest.line.take() {
                    break Some(l);
                }
                if latest.closed {
                    break None;
                }
                latest = slot.1.wait(latest).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let Some(line) = line else { break };
        if tx.send(Input::Core(Event::ProcessLine { run, line })).is_err() {
            break;
        }
        std::thread::sleep(gap);
    }
    drop(done);
}

/// Takes what a reader collected and tells it to only drain from now on.
fn take(c: &Mutex<Collected>, keep: Keep) -> String {
    let mut c = lock(c);
    c.closed = true;
    let mut data = std::mem::take(&mut c.data);
    if let Keep::Tail(max) = keep
        && data.len() > max
    {
        data.drain(..data.len() - max);
        // do not start in the middle of a UTF-8 sequence
        let skip = data.iter().take(3).take_while(|&&b| 0x80 == b & 0xC0).count();
        data.drain(..skip);
    }
    String::from_utf8_lossy(&data).into_owned()
}

fn thread(name: String, f: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new().name(name).stack_size(THREAD_STACK).spawn(f).map(drop)
}

/// Starts the reader threads and the waiter thread of one child.
fn supervise(
    tx: Sender<Input>,
    run: RunId,
    child: &mut Child,
    pid: Pid,
    flags: Arc<Mutex<Flags>>,
    script: Option<PathBuf>,
    lines: bool,
) -> io::Result<()> {
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let out = Arc::new(Mutex::new(Collected::default()));
    let err = Arc::new(Mutex::new(Collected::default()));
    let (out_keep, err_keep) = (Keep::Head(MAX_STDOUT), Keep::Tail(MAX_STDERR));
    match child.stdout.take() {
        Some(pipe) if lines => {
            let slot: Arc<LineSlot> = Arc::default();
            let reader = Arc::clone(&slot);
            thread(format!("run-{}-lines", run.0), move || read_lines(pipe, &reader))?;
            let (tx, done) = (tx.clone(), done_tx.clone());
            thread(format!("run-{}-send", run.0), move || forward_lines(&tx, run, &slot, done))?;
        }
        Some(pipe) => {
            let (into, done) = (Arc::clone(&out), done_tx.clone());
            thread(format!("run-{}-out", run.0), move || read_pipe(pipe, &into, out_keep, done))?;
        }
        None => {}
    }
    if let Some(pipe) = child.stderr.take() {
        let (into, done) = (Arc::clone(&err), done_tx.clone());
        thread(format!("run-{}-err", run.0), move || read_pipe(pipe, &into, err_keep, done))?;
    }
    drop(done_tx);
    // `Child` is moved into the waiter, which reaps it; the caller's handle has no pipes left.
    let raw = child.id();
    thread(format!("run-{}", run.0), move || {
        // Wait without reaping, mark finished, then reap: see the module invariants.
        // a signal can interrupt the wait: wait again, or a timeout could no longer kill the child
        while let Err(rustix::io::Errno::INTR) =
            rustix::process::waitid(WaitId::Pid(pid), WaitIdOptions::EXITED | WaitIdOptions::NOWAIT)
        {}
        let (status, timed_out) = {
            let mut f = lock(&flags);
            f.finished = true;
            (reap(raw), f.timed_out)
        };
        if let Some(p) = script {
            let _ = fs::remove_file(p);
        }
        // read what the pipes still hold, but never wait for a process that keeps them open
        let until = Instant::now() + AFTER_EXIT;
        // readers never send; recv returns when every reader is done (Disconnected) or at `until`
        let _ = done_rx.recv_timeout(until.saturating_duration_since(Instant::now()));
        let exit = match (timed_out, status) {
            (true, _) => Exit::TimedOut,
            (false, Some(code)) => Exit::Code(code),
            (false, None) => Exit::Abnormal,
        };
        let (stdout, stderr) = (take(&out, out_keep), take(&err, err_keep));
        let _ = tx.send(Input::Core(Event::ProcessExited { run, exit, stdout, stderr }));
    })
}

/// Reaps the zombie `pid`; `Some(code)` on a normal exit, `None` when killed by a signal.
fn reap(pid: u32) -> Option<i32> {
    let pid = Pid::from_raw(i32::try_from(pid).ok()?)?;
    loop {
        match rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty()) {
            Ok(Some((_, status))) => return status.exit_status(),
            Err(rustix::io::Errno::INTR) => {}
            Ok(None) | Err(_) => return None,
        }
    }
}

/// `~/x` → `$HOME/x`, as the core expands `tray { login_env = "~/…" }` for commands.
fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if !home.is_empty() => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => p.to_owned(),
    }
}

/// The `PATH` for a child: `extra` in front of `base`, then each of `fallback` that `exists` and is not
/// in it yet. `None` when nothing changes (the child inherits `PATH`).
fn search_path(
    extra: &[String],
    base: Option<&OsString>,
    fallback: &[&str],
    exists: impl Fn(&Path) -> bool,
) -> Option<OsString> {
    let base_dirs: Vec<PathBuf> = base.map(|b| std::env::split_paths(b).collect()).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = extra.iter().filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    let prepended = !dirs.is_empty();
    dirs.extend(base_dirs.iter().cloned());
    let mut appended = false;
    for f in fallback {
        let p = Path::new(f);
        if !dirs.iter().any(|d| d == p) && exists(p) {
            dirs.push(p.to_path_buf());
            appended = true;
        }
    }
    if !prepended && !appended {
        return None;
    }
    std::env::join_paths(dirs).ok()
}

/// The first executable `name` on `path`.
#[cfg_attr(target_os = "macos", expect(dead_code, reason = "only the Linux terminal lookup searches PATH"))]
fn find_on_path(name: &str, path: &OsString) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|d| d.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && 0 != m.permissions().mode() & 0o111))
}

/// The argv put in front of the command for `Terminal::Default` on Linux: `$TERMINAL -e` (most
/// terminals and `i3-sensible-terminal` accept `-e`), else the first known terminal that `find` finds.
#[cfg_attr(all(target_os = "macos", not(test)), expect(dead_code, reason = "Terminal::Default uses Terminal.app"))]
fn terminal_prefix(user: Option<&str>, find: impl Fn(&str) -> Option<PathBuf>) -> Option<Vec<OsString>> {
    if let Some(t) = user {
        return Some(vec![t.trim().into(), "-e".into()]);
    }
    TERMINALS.iter().find_map(|(name, args)| {
        let exe = find(name)?;
        Some(std::iter::once(exe.into_os_string()).chain(args.iter().map(OsString::from)).collect())
    })
}

/// POSIX `sh` single-quoting.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The text of a terminal script: delete itself, set the environment, run `argv`.
fn command_file(argv: &[OsString], env: &[(String, String)], path: Option<&OsString>) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("#!/bin/sh\n# written by gensystray for one `in_terminal` command\nrm -f -- \"$0\"\n");
    for (k, v) in env.iter().filter(|(k, _)| is_env_name(k) && "PATH" != k) {
        let _ = writeln!(s, "export {k}={}", sh_quote(v));
    }
    if let Some(p) = path {
        let _ = writeln!(s, "export PATH={}", sh_quote(&p.to_string_lossy()));
    }
    s.push_str("exec");
    for a in argv {
        s.push(' ');
        s.push_str(&sh_quote(&a.to_string_lossy()));
    }
    s.push('\n');
    s
}

fn is_env_name(k: &str) -> bool {
    !k.is_empty()
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && k.chars().all(|c| c.is_ascii_alphanumeric() || '_' == c)
}

/// `$XDG_RUNTIME_DIR/gensystray`, else `<tmp>/gensystray-<uid>`; created 0700 and checked.
pub(crate) fn private_dir() -> io::Result<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(r) if !r.is_empty() => PathBuf::from(r).join("gensystray"),
        _ => std::env::temp_dir().join(format!("gensystray-{uid}")),
    };
    match DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    check_private(&dir, uid)?;
    Ok(dir)
}

fn check_private(dir: &Path, uid: u32) -> io::Result<()> {
    let m = fs::symlink_metadata(dir)?;
    let mode = m.permissions().mode();
    if !m.is_dir() || m.uid() != uid || mode & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} is not a private directory owned by this user; refusing to write scripts there",
            dir.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct Exited {
        run: RunId,
        exit: Exit,
        stdout: String,
        stderr: String,
    }

    fn exit_of(rx: &mpsc::Receiver<Input>) -> Exited {
        match rx.recv_timeout(Duration::from_secs(10)).expect("an exit event") {
            Input::Core(Event::ProcessExited { run, exit, stdout, stderr }) => Exited { run, exit, stdout, stderr },
            other => panic!("unexpected {other:?}"),
        }
    }

    fn spec(p: Program) -> CommandSpec {
        CommandSpec {
            program: p,
            env: vec![("GST_VALUE".into(), "v w".into())],
            path: Vec::new(),
            terminal: None,
            login_env: LoginEnv::Off,
        }
    }

    fn sh(script: &str) -> Program {
        Program::Shell { script: script.into(), posix: true }
    }

    fn alive(pid: i32) -> bool {
        Pid::from_raw(pid).is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
    }

    fn kill_pid(pid: i32) {
        if let Some(p) = Pid::from_raw(pid) {
            let _ = rustix::process::kill_process(p, Signal::KILL);
        }
    }

    #[test]
    fn captures_stdout_and_exit_code_with_env() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        r.spawn(RunId(1), spec(sh("printf %s \"$GST_VALUE\"; exit 3")), true, None);
        let e = exit_of(&rx);
        assert_eq!((e.run, e.exit, e.stdout.as_str()), (RunId(1), Exit::Code(3), "v w"));
    }

    /// The lines a stream reported, then its exit.
    fn stream_events(rx: &mpsc::Receiver<Input>) -> (Vec<String>, Exited) {
        let mut lines = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("a stream event") {
                Input::Core(Event::ProcessLine { line, .. }) => lines.push(line),
                Input::Core(Event::ProcessExited { run, exit, stdout, stderr }) => {
                    return (lines, Exited { run, exit, stdout, stderr });
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn a_stream_reports_its_lines_the_latest_of_a_burst_and_then_its_exit() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        // a burst of three lines, a pause, a last line without a newline, an error and an exit code
        let script = "printf '1\\n2\\n3\\r\\n'; sleep 0.4; printf 'v=%s' \"$GST_VALUE\"; echo oops >&2; exit 4";
        assert!(r.stream(RunId(3), spec(sh(script))));
        let (lines, e) = stream_events(&rx);
        assert!(lines.contains(&"3".to_owned()), "the latest line of the burst is never lost: {lines:?}");
        assert_eq!(lines.last().map(String::as_str), Some("v=v w"), "{lines:?}");
        assert!(lines.len() <= 4, "{lines:?}");
        assert_eq!((e.run, e.exit, e.stdout.as_str(), e.stderr.trim()), (RunId(3), Exit::Code(4), "", "oops"));
    }

    #[test]
    fn a_stream_sends_at_most_ten_lines_a_second_and_a_kill_stops_it() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let long = "x".repeat(2 * MAX_LINE);
        // the pause lets the long line out before the flood replaces it
        let script = format!("echo {long}; sleep 0.3; while :; do echo tick; done");
        r.stream(RunId(4), spec(sh(&script)));
        std::thread::sleep(Duration::from_millis(1_050));
        r.kill(RunId(4));
        let (lines, e) = stream_events(&rx);
        assert_eq!(e.exit, Exit::Abnormal);
        assert_eq!(lines[0].len(), MAX_LINE, "a long line is cut");
        assert!(lines.len() <= 13, "{} lines in about a second", lines.len());
    }

    #[test]
    fn timeout_kills_the_whole_group_and_reports_timed_out() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        r.spawn(RunId(2), spec(sh("sleep 30 & sleep 30")), true, Some(100));
        std::thread::sleep(Duration::from_millis(200));
        r.expire(Instant::now());
        let started = Instant::now();
        assert_eq!(exit_of(&rx).exit, Exit::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2), "the background sleep delayed the report");
    }

    #[test]
    fn kill_reports_abnormal() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        r.spawn(RunId(9), spec(sh("sleep 30")), true, None);
        std::thread::sleep(Duration::from_millis(100));
        r.kill(RunId(9));
        assert_eq!(exit_of(&rx).exit, Exit::Abnormal);
    }

    #[test]
    fn background_job_neither_blocks_the_report_nor_dies() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let started = Instant::now();
        r.spawn(RunId(6), spec(sh("sleep 20 & echo hi $!")), true, Some(30_000));
        let e = exit_of(&rx);
        assert!(started.elapsed() < Duration::from_secs(1), "report took {:?}", started.elapsed());
        assert_eq!(e.exit, Exit::Code(0));
        let mut words = e.stdout.split_whitespace();
        assert_eq!(words.next(), Some("hi"), "{:?}", e.stdout);
        let pid: i32 = words.next().and_then(|p| p.parse().ok()).expect("background pid");
        r.reaped(e.run);
        r.expire(Instant::now() + Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(pid), "the background job was killed");
        kill_pid(pid);
    }

    #[test]
    fn detached_grandchild_holding_stdout_does_not_freeze_the_report() {
        let probe = Command::new("python3").arg("-c").arg("pass").status();
        if !probe.is_ok_and(|s| s.success()) {
            eprintln!("python3 not found; skipped");
            return;
        }
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let script = "import os, sys, time\n\
                      pid = os.fork()\n\
                      if pid == 0:\n    os.setsid()\n    time.sleep(20)\n    sys.exit(0)\n\
                      print('child', pid, flush=True)\n";
        let started = Instant::now();
        r.spawn(RunId(7), spec(Program::Exec(vec!["python3".into(), "-c".into(), script.into()])), true, None);
        let e = exit_of(&rx);
        assert!(started.elapsed() < Duration::from_secs(1), "report took {:?}", started.elapsed());
        assert_eq!(e.exit, Exit::Code(0));
        let pid: i32 = e.stdout.split_whitespace().nth(1).and_then(|p| p.parse().ok()).expect("grandchild pid");
        assert!(alive(pid));
        kill_pid(pid);
    }

    #[test]
    fn stderr_tail_is_reported_with_capture() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let p = sh("i=0; while [ $i -lt 700 ]; do printf 'xxxxxxxxx\\n' >&2; i=$((i+1)); done; echo end >&2; exit 2");
        r.spawn(RunId(8), spec(p), true, Some(10_000));
        let e = exit_of(&rx);
        assert_eq!((e.exit, e.stdout.as_str()), (Exit::Code(2), ""));
        assert!(e.stderr.ends_with("xxxxxxxxx\nend\n"), "{:?}", &e.stderr[e.stderr.len().saturating_sub(40)..]);
        assert!(e.stderr.len() <= MAX_STDERR && e.stderr.len() > MAX_STDERR - 20, "{}", e.stderr.len());
    }

    /// Review finding B: an application started from the menu must not write into a pipe that dies
    /// with gensystray. Without capture the child's stdout and stderr are gensystray's own files, so
    /// nothing of what it writes comes back through the runner.
    #[test]
    fn without_capture_the_child_gets_no_pipes() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        r.spawn(RunId(12), spec(sh("echo to-stderr >&2; echo to-stdout")), false, None);
        let e = exit_of(&rx);
        assert_eq!((e.exit, e.stdout.as_str(), e.stderr.as_str()), (Exit::Code(0), "", ""));
    }

    #[test]
    fn commands_wait_for_the_login_environment_without_blocking() {
        let dir = std::env::temp_dir().join(format!("gst-runner-login-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let shell = dir.join("slowsh");
        fs::write(&shell, "#!/bin/sh\nsleep 1\nGST_LOGIN=yes; export GST_LOGIN\nwhile [ \"$1\" != -c ]; do shift; done; shift\neval \"$1\"\n")
            .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut runner = Runner::new(tx);
        let mut job = spec(sh("printf %s \"$GST_LOGIN\""));
        job.login_env = LoginEnv::Shell(shell.to_string_lossy().into_owned());
        let started = Instant::now();
        runner.spawn(RunId(13), job.clone(), true, Some(5000));
        runner.spawn(RunId(14), job, true, Some(5000));
        assert!(started.elapsed() < Duration::from_millis(200), "spawn blocked for {:?}", started.elapsed());
        let (shell_name, result) = match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Input::LoginEnv { shell, result } => (shell, result),
            other => panic!("unexpected {other:?}"),
        };
        runner.login_env_ready(&shell_name, result);
        // both start at once when the environment arrives, so they may end in either order
        let mut ended = [exit_of(&rx), exit_of(&rx)].map(|e| (e.run, e.stdout));
        ended.sort_by_key(|e| e.0);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ended, [(RunId(13), "yes".to_owned()), (RunId(14), "yes".to_owned())]);
    }

    /// Second review, finding 7: a `GST_*` value from the profile (or gensystray's own environment)
    /// never reaches a command; only the values of its own context do.
    #[test]
    fn reserved_variables_are_never_inherited() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let path = std::env::var_os("PATH").unwrap_or_default();
        r.login_env_ready("/fake/sh", Ok(vec![("GST_VALUE".into(), "stale".into()), ("PATH".into(), path)]));
        let mut s = spec(sh("printf '%s|%s' \"${GST_VALUE-unset}\" \"${GST_FILEPATH-unset}\""));
        s.env.clear();
        s.login_env = LoginEnv::Shell("/fake/sh".into());
        r.spawn(RunId(16), s, true, Some(5000));
        assert_eq!(exit_of(&rx).stdout, "unset|unset");
    }

    /// Adversarial review, R1: a command held for a login shell that never answers starts after
    /// `MAX_HOLD_MS`, with gensystray's own environment.
    #[test]
    fn a_hold_ends_after_the_longest_wait() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let mut s = spec(sh("printf held"));
        s.login_env = LoginEnv::Shell("/nonexistent/never-answers".into());
        let before = Instant::now();
        assert!(!r.spawn(RunId(17), s, true, Some(5000)));
        let due = r.next_deadline().expect("a hold has an end");
        let hold = Duration::from_millis(MAX_HOLD_MS);
        assert!(before + hold <= due && due <= Instant::now() + hold);
        assert_eq!(r.release_overdue(Instant::now()), []);
        assert_eq!(r.release_overdue(due), [RunId(17)]);
        assert!(!r.has_waiting() && r.next_deadline() != Some(due));
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Input::Core(Event::ProcessExited { run, exit, stdout, .. }) => {
                    assert_eq!((run, exit, stdout.as_str()), (RunId(17), Exit::Code(0), "held"));
                    break;
                }
                Input::LoginEnv { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn killing_a_waiting_command_reports_it() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let mut s = spec(sh("true"));
        s.login_env = LoginEnv::Shell("/bin/sh".into());
        r.spawn(RunId(15), s, true, None);
        r.kill(RunId(15));
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Input::Core(Event::ProcessExited { run, exit, .. }) => {
                    assert_eq!((run, exit), (RunId(15), Exit::Abnormal));
                    break;
                }
                Input::LoginEnv { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn runs_shebang_scripts_from_a_private_file() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let p = Program::Script {
            interpreter: vec!["/bin/sh".into()],
            body: "echo \"script $0\" | grep -c gensystray".into(),
        };
        r.spawn(RunId(3), spec(p), true, Some(5000));
        let e = exit_of(&rx);
        assert_eq!((e.exit, e.stdout.trim()), (Exit::Code(0), "1"));
    }

    #[test]
    fn missing_program_reports_abnormal_exit_with_the_reason() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        r.spawn(RunId(4), spec(Program::Exec(vec!["/nonexistent/gst".into()])), true, None);
        // Native: spawn fails → Abnormal. Under binfmt emulation (amd64 container on Apple Silicon) the
        // emulator starts and the child exits 127 instead. Both mean "did not run".
        let e = exit_of(&rx);
        assert!(matches!(e.exit, Exit::Abnormal | Exit::Code(127)), "{:?}", e.exit);
        if Exit::Abnormal == e.exit {
            assert!(e.stderr.contains("/nonexistent/gst"), "{}", e.stderr);
        }
    }

    #[test]
    fn caps_captured_output() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        r.spawn(RunId(5), spec(sh("head -c 200000 /dev/zero | tr '\\0' a")), true, Some(5000));
        let e = exit_of(&rx);
        assert_eq!((e.exit, e.stdout.len()), (Exit::Code(0), MAX_STDOUT));
    }

    #[test]
    fn path_entries_are_searched_first() {
        let dir = std::env::temp_dir().join(format!("gst-path-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let probe = dir.join("gst-path-probe");
        fs::write(&probe, "#!/bin/sh\necho found\n").unwrap();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let mut s = spec(Program::Exec(vec!["gst-path-probe".into()]));
        s.path = vec![dir.to_string_lossy().into_owned()];
        r.spawn(RunId(10), s, true, Some(5000));
        let e = exit_of(&rx);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!((e.exit, e.stdout.as_str()), (Exit::Code(0), "found\n"), "{}", e.stderr);
    }

    /// Seventh review, finding 7: a terminal that is a client of a server with another environment
    /// (footclient, `wezterm start`, `tmux new-window`) still gives the command its values. The
    /// fake terminal runs the command with a clean environment, as such a server does.
    #[test]
    fn a_client_server_terminal_still_gets_the_values() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("gst-term-client-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-terminal-client");
        fs::write(
            &fake,
            "#!/bin/sh\n# the server's environment, not the client's\nexec env -i PATH=\"$PATH\" \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut runner = Runner::new(tx);
        let mut s = spec(Program::Shell { script: "printf '<%s>' \"${GST_FILEPATH}\"".into(), posix: true });
        s.env = vec![("GST_FILEPATH".into(), "/notes/todo.md".into())];
        s.terminal = Some(Terminal::Custom(vec![fake.to_string_lossy().into_owned()]));
        assert!(runner.spawn(RunId(1), s, true, Some(10_000)));
        let out = exit_of(&rx);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(out.stdout, "</notes/todo.md>", "the command in the terminal lost {{filepath}}");
    }

    #[test]
    fn custom_terminal_gets_the_command_appended() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let mut s = spec(Program::Exec(vec!["printf".into(), "%s|".into(), "a b".into(), "c".into()]));
        s.env.push(("GST_FILEPATH".into(), "it's".into()));
        // the terminal gets `/bin/sh <script>` appended; the script deletes itself
        s.terminal = Some(Terminal::Custom(vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf '%s|' \"$2\" >&2; f=$2; \"$@\"; [ -e \"$f\" ] && echo left >&2; exit 0".into(),
            "x".into(),
        ]));
        r.spawn(RunId(11), s, true, Some(5000));
        let e = exit_of(&rx);
        assert_eq!(e.stdout, "a b|c|");
        assert!(e.stderr.ends_with(".command|"), "{}", e.stderr);
    }

    #[test]
    fn search_path_prepends_and_adds_fallbacks_once() {
        let base = Some(OsString::from("/usr/bin:/opt/homebrew/bin"));
        let got = search_path(&["/x".into()], base.as_ref(), &["/opt/homebrew/bin", "/usr/local/bin"], |_| true);
        assert_eq!(got, Some(OsString::from("/x:/usr/bin:/opt/homebrew/bin:/usr/local/bin")));
        assert_eq!(search_path(&[], base.as_ref(), &["/opt/homebrew/bin"], |_| true), None);
        assert_eq!(search_path(&[], base.as_ref(), &["/nope"], |_| false), None);
    }

    #[test]
    fn terminal_prefix_uses_the_right_flag() {
        let only = |want: &'static str| move |n: &str| (n == want).then(|| PathBuf::from(format!("/bin/{n}")));
        let s = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(terminal_prefix(None, only("wezterm")), Some(s(&["/bin/wezterm", "start", "--"])));
        assert_eq!(terminal_prefix(None, only("xfce4-terminal")), Some(s(&["/bin/xfce4-terminal", "-x"])));
        assert_eq!(terminal_prefix(None, only("foot")), Some(s(&["/bin/foot"])));
        assert_eq!(terminal_prefix(Some("st"), only("foot")), Some(s(&["st", "-e"])));
        assert_eq!(terminal_prefix(None, |_| None), None);
    }

    /// The Lean model's `esc`, transliterated (proofs/ShQuote.lean).
    fn lean_sh_quote(v: &str) -> String {
        let esc: String = v.chars().map(|c| if c == '\'' { "'\\''".to_owned() } else { c.to_string() }).collect();
        format!("'{esc}'")
    }

    #[test]
    fn sh_quote_is_the_proved_function() {
        for v in ["", "it's", "''", "a b'c\"d$(x)`id`\\e\n$HOME;*", "a\\'b"] {
            assert_eq!(sh_quote(v), lean_sh_quote(v));
        }
    }

    /// The proof covers a model of the shell; this checks the model: random values quoted in the
    /// three contexts reach the program unchanged under the real /bin/sh.
    #[test]
    fn sh_quote_survives_a_real_shell() {
        const ALPHABET: &[char] =
            &['a', ' ', '\t', '\n', '\'', '"', '$', '`', '\\', ';', '&', '|', '(', '*', '#', '~', 'é'];
        let mut seed: u64 = 1;
        let mut script = String::new();
        let mut expected = Vec::new();
        for _ in 0..200 {
            let mut v = String::new();
            for _ in 0..8 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                v.push(ALPHABET[usize::try_from(seed >> 33).unwrap_or(0) % ALPHABET.len()]);
            }
            let q = sh_quote(&v);
            for (cmd, want) in [
                (format!("printf %s {q}"), v.clone()),
                (format!("printf %s 'x'{q}'y'"), format!("x{v}y")),
                (format!("printf %s \"x\"{q}\"y\""), format!("x{v}y")),
            ] {
                script.push_str(&cmd);
                script.push_str("; printf '\\000'\n");
                expected.push(want);
            }
        }
        let out = Command::new("/bin/sh").arg("-c").arg(&script).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let got: Vec<&str> = text.split('\0').collect();
        assert_eq!(got.len(), expected.len() + 1);
        for (g, e) in got.iter().zip(&expected) {
            assert_eq!(g, e);
        }
    }

    #[test]
    fn command_file_quotes_everything() {
        let argv = [OsString::from("echo"), OsString::from("it's")];
        let env = [("GST_VALUE".into(), "a'b".into()), ("bad name".into(), "x".into())];
        let text = command_file(&argv, &env, Some(&OsString::from("/p")));
        assert!(text.contains("export GST_VALUE='a'\\''b'\n"), "{text}");
        assert!(!text.contains("bad name"));
        assert!(text.ends_with("export PATH='/p'\nexec 'echo' 'it'\\''s'\n"), "{text}");
    }
}

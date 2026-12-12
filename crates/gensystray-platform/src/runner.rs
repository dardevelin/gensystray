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
//! - Captured stdout is capped at [`MAX_STDOUT`] (the start is kept); stderr is always read and its
//!   last [`MAX_STDERR`] bytes are reported. Without capture, stdout is inherited.
//! - Every child is reaped. A kill never hits a reused PID: the waiter first waits with `WNOWAIT` (the
//!   child stays a zombie, so its PID cannot be reused), marks the run finished under a lock, and only
//!   then reaps it. After that, the group is never signalled again.
//! - `#!` scripts and macOS `.command` files are written to a private directory (0700, owned by us, not
//!   a symlink) and deleted after the run.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gensystray_core::config::model::LoginEnv;
use gensystray_core::{CommandSpec, Event, Exit, Program, RunId, Terminal};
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
    /// Captured shell environments, by shell path.
    login: HashMap<String, Captured>,
}

type Env = Vec<(OsString, OsString)>;

/// One shell's environment ([`crate::login_env`]): captured on a background thread and waited for,
/// within its time limit, by the first command that needs it.
#[derive(Debug)]
enum Captured {
    Pending(mpsc::Receiver<Result<Env, String>>, Instant),
    Ready(Option<Env>),
}

impl Captured {
    fn start(shell: &str) -> Self {
        let (done, result) = mpsc::channel();
        let sh = shell.to_owned();
        let started = std::thread::Builder::new()
            .name("login-env".into())
            .stack_size(THREAD_STACK)
            .spawn(move || drop(done.send(crate::login_env::capture(&sh, crate::login_env::TIMEOUT))));
        match started {
            Ok(_) => Self::Pending(result, Instant::now() + crate::login_env::TIMEOUT + Duration::from_secs(1)),
            Err(_) => Self::Ready(None),
        }
    }

    /// Waits for a pending capture and logs its outcome once.
    fn finish(&mut self, shell: &str) -> Option<&Env> {
        if let Self::Pending(rx, until) = self {
            let env = match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Ok(env)) => {
                    let path = env.iter().find(|(k, _)| k == "PATH").map(|(_, v)| v.to_string_lossy().into_owned());
                    eprintln!(
                        "gensystray: commands use the environment of {shell} (PATH={})",
                        path.unwrap_or_default()
                    );
                    Some(env)
                }
                Ok(Err(why)) => {
                    eprintln!(
                        "gensystray: cannot read the environment of {shell} ({why}); commands use gensystray's own"
                    );
                    None
                }
                Err(_) => None,
            };
            *self = Self::Ready(env);
        }
        match self {
            Self::Ready(env) => env.as_ref(),
            Self::Pending(..) => None,
        }
    }
}

impl Runner {
    /// `$SHELL` is read once here (v2 read it at parse time); its environment is captured now, so the
    /// first command rarely waits.
    pub fn new(tx: Sender<Input>) -> Self {
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        let login = HashMap::from([(shell.clone(), Captured::start(&shell))]);
        Self { tx, shell, running: HashMap::new(), private: None, login }
    }

    /// The environment a command starts from: empty means gensystray's own.
    fn login_env(&mut self, which: &LoginEnv) -> Env {
        let shell = match which {
            LoginEnv::Off => return Vec::new(),
            LoginEnv::UserShell => self.shell.clone(),
            LoginEnv::Shell(sh) => sh.clone(),
        };
        let captured = self.login.entry(shell.clone()).or_insert_with(|| Captured::start(&shell));
        captured.finish(&shell).cloned().unwrap_or_default()
    }

    /// Earliest timeout among running children.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.running.values().filter_map(|r| r.deadline).min()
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

    /// Kills the process group of a run, if it is still running.
    pub fn kill(&mut self, run: RunId) {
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
    }

    /// Starts `spec`. A command that cannot start reports [`Exit::Abnormal`] with the reason in
    /// `stderr`; the core writes the message that names the item.
    pub fn spawn(&mut self, run: RunId, spec: CommandSpec, capture: bool, timeout_ms: Option<u32>) {
        if let Err(e) = self.start(run, spec, capture, timeout_ms) {
            let _ = self.tx.send(Input::Core(Event::ProcessExited {
                run,
                exit: Exit::Abnormal,
                stdout: String::new(),
                stderr: format!("cannot start the command: {e}"),
            }));
        }
    }

    fn private_dir(&mut self) -> io::Result<PathBuf> {
        if let Some(d) = &self.private {
            return Ok(d.clone());
        }
        let d = private_dir()?;
        self.private = Some(d.clone());
        Ok(d)
    }

    fn start(&mut self, run: RunId, spec: CommandSpec, capture: bool, timeout_ms: Option<u32>) -> io::Result<()> {
        let login = self.login_env(&spec.login_env);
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
        };
        let argv = match &spec.terminal {
            None => inner,
            Some(Terminal::Custom(prefix)) => prefix.iter().map(OsString::from).chain(inner).collect(),
            Some(Terminal::Default) => self.default_terminal(run, &inner, &spec.env, path_var.as_ref())?,
        };
        let (prog, args) = argv.split_first().ok_or_else(|| io::Error::other("empty command"))?;
        let mut cmd = Command::new(prog);
        cmd.args(args)
            .envs(login.iter().map(|(k, v)| (k, v)))
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(if capture { Stdio::piped() } else { Stdio::inherit() })
            .stderr(Stdio::piped())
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
        if let Err(e) = supervise(self.tx.clone(), run, &mut child, pid, flags, script) {
            // no thread watches the child: kill and reap it here, and report the failure
            let _ = child.kill();
            let _ = child.wait();
            self.running.remove(&run);
            return Err(e);
        }
        Ok(())
    }

    /// The platform terminal: `$TERMINAL` or the first known terminal on Linux.
    #[cfg(not(target_os = "macos"))]
    #[expect(clippy::unused_self, reason = "same signature as macOS, which writes to the private directory")]
    fn default_terminal(
        &mut self,
        _run: RunId,
        inner: &[OsString],
        _env: &[(String, String)],
        path: Option<&OsString>,
    ) -> io::Result<Vec<OsString>> {
        let path = path.cloned().or_else(|| std::env::var_os("PATH")).unwrap_or_default();
        let user = std::env::var("TERMINAL").ok().filter(|t| !t.trim().is_empty());
        let prefix = terminal_prefix(user.as_deref(), |name| find_on_path(name, &path)).ok_or_else(|| {
            io::Error::other(
                "no terminal found: set $TERMINAL or tray { terminal = [\"kitty\", \"-e\"] }, or install one of \
                 foot, kitty, alacritty, wezterm, gnome-terminal, konsole, xfce4-terminal, xterm",
            )
        })?;
        Ok(prefix.into_iter().chain(inner.iter().cloned()).collect())
    }

    /// Terminal.app: a private, executable `.command` file that sets the environment, deletes itself and
    /// runs the command; `open -a Terminal` runs it in a new window.
    #[cfg(target_os = "macos")]
    fn default_terminal(
        &mut self,
        run: RunId,
        inner: &[OsString],
        env: &[(String, String)],
        path: Option<&OsString>,
    ) -> io::Result<Vec<OsString>> {
        let dir = self.private_dir()?;
        let file = dir.join(format!("term-{}-{}.command", std::process::id(), run.0));
        let text = command_file(inner, env, path);
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o700).open(&file)?;
        f.write_all(text.as_bytes())?;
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
) -> io::Result<()> {
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let out = Arc::new(Mutex::new(Collected::default()));
    let err = Arc::new(Mutex::new(Collected::default()));
    let (out_keep, err_keep) = (Keep::Head(MAX_STDOUT), Keep::Tail(MAX_STDERR));
    if let Some(pipe) = child.stdout.take() {
        let (into, done) = (Arc::clone(&out), done_tx.clone());
        thread(format!("run-{}-out", run.0), move || read_pipe(pipe, &into, out_keep, done))?;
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
        let _ = rustix::process::waitid(WaitId::Pid(pid), WaitIdOptions::EXITED | WaitIdOptions::NOWAIT);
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
#[cfg_attr(all(not(target_os = "macos"), not(test)), expect(dead_code, reason = "only macOS writes a .command file"))]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The text of a macOS `.command` file: delete itself, set the environment, run `argv`.
#[cfg_attr(all(not(target_os = "macos"), not(test)), expect(dead_code, reason = "only macOS writes a .command file"))]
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

#[cfg_attr(all(not(target_os = "macos"), not(test)), expect(dead_code, reason = "only macOS writes a .command file"))]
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
    fn stderr_tail_is_reported_without_capture() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let p = sh("i=0; while [ $i -lt 700 ]; do printf 'xxxxxxxxx\\n' >&2; i=$((i+1)); done; echo end >&2; exit 2");
        r.spawn(RunId(8), spec(p), false, Some(10_000));
        let e = exit_of(&rx);
        assert_eq!((e.exit, e.stdout.as_str()), (Exit::Code(2), ""));
        assert!(e.stderr.ends_with("xxxxxxxxx\nend\n"), "{:?}", &e.stderr[e.stderr.len().saturating_sub(40)..]);
        assert!(e.stderr.len() <= MAX_STDERR && e.stderr.len() > MAX_STDERR - 20, "{}", e.stderr.len());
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

    #[test]
    fn custom_terminal_gets_the_command_appended() {
        let (tx, rx) = mpsc::channel();
        let mut r = Runner::new(tx);
        let mut s = spec(Program::Exec(vec!["a b".into(), "c".into()]));
        s.terminal =
            Some(Terminal::Custom(vec!["/bin/sh".into(), "-c".into(), "printf '%s|' \"$@\"".into(), "x".into()]));
        r.spawn(RunId(11), s, true, Some(5000));
        assert_eq!(exit_of(&rx).stdout, "a b|c|");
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

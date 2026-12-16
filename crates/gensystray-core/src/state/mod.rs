// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Core state and the single event router, `State::on_event`.
//!
//! The router only dispatches; each concern is its own module of pure code:
//! - [`live`]: live items (ticks, labels, `on` blocks, failures);
//! - [`populate`]: generated entries (globs, command output, file lines) and file events;
//! - [`click`]: menu activations, "open with", history;
//! - [`signals`]: `emit` chains;
//! - [`render`]: state → [`TrayModel`] (a pure function of the state).
//!
//! Runs: every process has a [`RunId`] and a generation; exits from an older generation are dropped.
//! Three kinds, by who started them:
//! - captured runs (labels, icons, tooltips, command sources) and a live item's `command`: supervised.
//!   They have a timeout, a reload or an Exit kills them, and captured runs are capped at
//!   [`MAX_CAPTURED_RUNS`];
//! - automated runs (`on` blocks, `on watch-*`, `on emit`): never killed, because they may start
//!   applications, but at most [`MAX_AUTOMATED_RUNS`] count at once. A run stops counting when it
//!   exits or after [`AUTOMATED_SLOT_MS`], so one that never ends cannot block the rest for long.
//!   Each instance has at most [`MAX_ALIVE_AUTOMATED`] alive and [`MAX_QUEUED_AUTOMATED`] waiting,
//!   so one instance never blocks another; more are dropped with a message. An accepted run is kept
//!   across a reload while its instance exists;
//! - launches (menu clicks): started at once, never killed.
//!
//! Waiting runs are in one FIFO queue owned here, so the caps are deterministic and replay-testable.
//! A new run never overtakes a waiting run of its kind.
//! Desktop notifications are capped at [`MAX_NOTIFICATIONS`] in any [`NOTIFY_WINDOW_MS`], and one
//! event delivers at most [`MAX_EMITS_PER_EVENT`] signals: a burst of file events or a wide emit
//! graph cannot start thousands of processes. What is dropped is reported once.
//!
//! A run that never reports is declared lost [`LOST_RUN_GRACE_MS`] after its timeout; a run the
//! runner holds for the login environment gets [`MAX_HOLD_MS`] more.

mod click;
mod live;
mod populate;
mod render;
mod signals;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gensystray_config::model::{Command, Config, Instance, LoginEnv, Tray};
use gensystray_config::template::{Template, Var, Vars};

use crate::glob::{self, Glob};
use crate::menu::TrayModel;
use crate::{
    CommandSpec, Effect, Env, Event, Exit, InstanceId, MAX_HOLD_MS, Millis, Program, RunId, Terminal, WatchId,
};

/// Delay between the first file event of a burst and the re-listing it causes.
pub const FS_DEBOUNCE_MS: u64 = 200;
/// A listing that has not reported after this long no longer holds back the next one.
pub const LIST_STALE_MS: u64 = 30_000;
/// How long "Undo last config change" stays in the menu.
pub const UNDO_WINDOW_MS: u64 = 60_000;
/// Most captured runs at once; more wait in a queue.
pub const MAX_CAPTURED_RUNS: usize = 16;
/// Most automated runs (`on` blocks, watch and emit commands) that count at once.
pub const MAX_AUTOMATED_RUNS: usize = 16;
/// An automated run stops counting against [`MAX_AUTOMATED_RUNS`] after this long.
pub const AUTOMATED_SLOT_MS: u64 = 30_000;
/// Most automated runs waiting, by instance; more are dropped.
pub const MAX_QUEUED_AUTOMATED: usize = 256;
/// Most automated runs alive at once, counted or not, by instance: commands that never end cannot
/// pile up.
pub const MAX_ALIVE_AUTOMATED: usize = 64;
/// A run that has not reported this long after its timeout is declared lost.
pub const LOST_RUN_GRACE_MS: u64 = 10_000;
/// Most desktop notifications in any [`NOTIFY_WINDOW_MS`]; more are dropped. Each one starts a
/// process, and they all go to the same desktop, so the cap is shared by every instance.
pub const MAX_NOTIFICATIONS: usize = 16;
/// The window of [`MAX_NOTIFICATIONS`].
pub const NOTIFY_WINDOW_MS: u64 = 10_000;
/// Most signal deliveries (one signal reaching its listeners) in one event; more are dropped. Cycles
/// are refused at load and `max_emit_depth` bounds a chain, but an acyclic graph where signals
/// fan out and join again (a diamond) delivers a signal 2^levels times.
pub const MAX_EMITS_PER_EVENT: usize = 256;
/// Most entries taken from command output or a file.
pub const MAX_LINES: usize = 1_000;
/// Longest label text kept from a command's output, in bytes.
const MAX_LABEL: usize = 512;
/// Most streams running at once, in all instances; more do not start (each is a process that
/// keeps running).
pub const MAX_STREAMS: usize = 32;

/// The whole runtime state. Owned by one thread; changed only by [`State::on_event`].
#[derive(Debug)]
pub struct State {
    env: Env,
    /// [`State::set_env`] changed `env` since the last config load.
    env_changed: bool,
    /// The environment the running config was loaded with (Undo restores it).
    loaded_env: Env,
    /// Time of the event being handled.
    now: Millis,
    generation: u32,
    next_instance: u32,
    next_run: u64,
    next_watch: u32,
    instances: Vec<Inst>,
    runs: HashMap<RunId, Run>,
    queue: VecDeque<Queued>,
    watches: HashMap<WatchId, (InstanceId, Target)>,
    config_error: Option<String>,
    warnings: Vec<String>,
    multi: bool,
    /// The config before the last reload, offered as "Undo last config change" until the deadline.
    /// The config before the last change, the environment it ran with, and when the offer ends.
    undo: Option<(Config, Env, Millis)>,
    /// Automated runs dropped in this event because the queue was full.
    dropped: usize,
    /// When the notifications of the last [`NOTIFY_WINDOW_MS`] were shown, oldest first.
    notified: VecDeque<Millis>,
    /// Notifications dropped since the last report, and when the next report may be made.
    notes_dropped: usize,
    notes_report_at: Millis,
    /// Signal deliveries in this event, and how many were dropped.
    emits: usize,
    emits_dropped: usize,
    /// When the changed config file loads ([`Event::ConfigFileChanged`]).
    config_due: Option<Millis>,
    /// Sequence number of the last listing or file read asked for.
    next_seq: u64,
    /// Sequence number of the last result applied, by watch.
    applied: HashMap<WatchId, u64>,
    /// A newer gensystray, from [`Event::UpdateChecked`].
    update: Option<crate::update::Update>,
}

/// What a watch feeds.
#[derive(Debug, Clone, Copy)]
enum Target {
    Pop(usize),
    LabelFile(usize),
}

#[derive(Debug)]
struct Inst {
    id: InstanceId,
    cfg: Instance,
    /// Shown only because the config could not be loaded at all.
    fallback: bool,
    lives: Vec<live::LiveSt>,
    pops: Vec<populate::PopSt>,
    /// The actions of the last rendered menu, by `ActionId::idx`.
    actions: HashMap<u64, Action>,
    /// From `update_tray_icon`.
    icon_current: Option<String>,
    /// From an `on` block's `tray_icon` (wins over `icon_current`).
    icon_override: Option<String>,
    tooltip_current: Option<String>,
    last_shown: Option<Arc<TrayModel>>,
}

/// What a menu entry does. Ids are derived from this value, so equal menus have equal ids.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Action {
    Item {
        sec: usize,
        item: usize,
        name: String,
    },
    File {
        pop: usize,
        path: String,
        is_dir: bool,
    },
    Line {
        pop: usize,
        label: String,
        value: String,
    },
    OpenConfig,
    /// The release page of [`State::update`].
    OpenUpdate,
    Undo,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// A menu click: output not captured, never killed, never queued.
    Launch,
    /// An `on` block, a watch or an emit command: output not captured, never killed, capped.
    Fire,
    /// A live item's `command`: not captured, but it counts as the item's run in flight.
    LiveFire(usize),
    Label(usize),
    Icon(usize),
    Tooltip(usize),
    /// A `from = "command"` populate source.
    Populate(usize),
    /// A live item's `stream`: it keeps running, and each line it prints is a label.
    Stream(usize),
}

impl Purpose {
    fn captures(self) -> bool {
        !matches!(self, Purpose::Launch | Purpose::Fire | Purpose::LiveFire(_) | Purpose::Stream(_))
    }

    /// Belongs to an item of the running config: a reload or an Exit kills it.
    fn supervised(self) -> bool {
        !matches!(self, Purpose::Launch | Purpose::Fire)
    }

    /// Runs that share a cap and a place in the queue.
    fn class(self) -> u8 {
        match self {
            _ if self.captures() => 0,
            Purpose::Fire => 1,
            Purpose::Stream(_) => 3,
            _ => 2,
        }
    }
}

#[derive(Debug)]
struct Run {
    inst: InstanceId,
    generation: u32,
    purpose: Purpose,
    /// Names the run in messages: "item `Deploy`".
    what: String,
    /// When to give up waiting for its exit.
    lost_at: Option<Millis>,
    started: Millis,
    timeout_ms: Option<u32>,
}

#[derive(Debug)]
struct Queued {
    inst: InstanceId,
    generation: u32,
    cmd: CommandSpec,
    purpose: Purpose,
    timeout_ms: Option<u32>,
    what: String,
}

/// A finished run (or a file read), as the handlers see it.
struct Finished<'a> {
    exit: Exit,
    stdout: &'a str,
    stderr: &'a str,
    /// Names the source in messages: "live item `Net` (`update_label`)".
    what: &'a str,
}

impl Finished<'_> {
    /// "item `x`: exited with 7: no such host".
    fn failure(&self) -> String {
        failure(self.what, self.exit, self.stderr)
    }
}

/// What `resolve` needs to know about the instance a command runs for.
struct CmdCtx<'a> {
    instance: Option<&'a str>,
    tray: &'a Tray,
    home: Option<&'a str>,
    config_dir: Option<&'a str>,
    in_terminal: bool,
}

fn first_line(s: &str) -> String {
    let line = s.split('\n').next().unwrap_or("").trim_end();
    let mut end = line.len().min(MAX_LABEL);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_owned()
}

/// The last non-empty line of a stderr tail, for messages.
fn last_line(s: &str) -> Option<&str> {
    s.lines().map(str::trim).rfind(|l| !l.is_empty())
}

fn describe(exit: Exit) -> String {
    match exit {
        Exit::Code(c) => format!("exited with {c}"),
        Exit::Abnormal => "crashed or could not start".into(),
        Exit::TimedOut => "timed out".into(),
    }
}

/// "item `x`: exited with 7: no such host".
fn failure(what: &str, exit: Exit, stderr: &str) -> String {
    match last_line(stderr) {
        Some(e) => format!("{what}: {}: {e}", describe(exit)),
        None => format!("{what}: {}", describe(exit)),
    }
}

/// Pushes a desktop notification if the block has one.
fn notify(out: &mut Vec<Effect>, title: &str, tpl: Option<&Template>, vars: &Vars<'_>) {
    if let Some(t) = tpl {
        out.push(Effect::Notify { title: title.to_owned(), body: t.render_plain(vars) });
    }
}

/// Resolves a configured command with template values into an exec-ready spec.
fn resolve(cmd: &Command, vars: &Vars<'_>, ctx: &CmdCtx<'_>) -> Result<CommandSpec, String> {
    let program = match cmd {
        Command::Exec(argv) => {
            let mut argv: Vec<String> = argv.iter().map(|t| t.render_plain(vars)).collect();
            // a program path `~/bin/x` works as in a shell (issue #2); arguments stay literal
            if let Some(first) = argv.first_mut()
                && first.starts_with("~/")
            {
                *first = glob::expand_home(first, ctx.home);
            }
            Program::Exec(argv)
        }
        // the values travel in the environment (`GST_*`), never in the script
        Command::Shell(t) if t.has_vars() => Program::Shell { script: t.render_shell(), posix: true },
        Command::Shell(t) => Program::Shell { script: t.source(), posix: false },
        Command::Script { interpreter, body } => {
            Program::Script { interpreter: interpreter.clone(), body: body.clone() }
        }
        Command::Request(r) => Program::Request(r.clone()),
        Command::Lua { script } => Program::Lua { script: script.clone() },
    };
    let mut env: Vec<(String, String)> = ctx.tray.env.clone();
    if let Some(name) = ctx.instance {
        env.push(("GST_INSTANCE".into(), name.to_owned()));
    }
    // A shell template refers to its variables even where they have no value: set those empty, so a
    // `GST_*` inherited from gensystray's own environment is never read instead.
    let used: Vec<Var> = match cmd {
        Command::Shell(t) => t.vars().collect(),
        _ => Vec::new(),
    };
    for v in Var::ALL {
        let value = match vars.opt(v) {
            Some(value) => value,
            None if used.contains(&v) => "",
            None => continue,
        };
        if value.contains('\0') {
            return Err(format!("{} contains a NUL byte", v.env()));
        }
        env.push((v.env().to_owned(), value.to_owned()));
    }
    let path = ctx.tray.path.iter().map(|p| glob::resolve_path(p, ctx.home, ctx.config_dir)).collect();
    let terminal = ctx.in_terminal.then(|| ctx.tray.terminal.clone().map_or(Terminal::Default, Terminal::Custom));
    let login_env = match &ctx.tray.login_env {
        LoginEnv::Shell(sh) => LoginEnv::Shell(glob::expand_home(sh, ctx.home)),
        other => other.clone(),
    };
    Ok(CommandSpec { program, env, path, terminal, login_env })
}

impl State {
    /// The config file now resolves elsewhere (a symlink was pointed at another file): relative
    /// paths follow, and the next config load applies even when its text is unchanged. Call it only
    /// for a config that loaded ([`Event::ConfigReplaced`] carries it): a config that failed to load keeps running with its
    /// own environment.
    pub(crate) fn set_env(&mut self, env: Env) {
        if env != self.env {
            self.env = env;
            self.env_changed = true;
        }
    }

    pub fn new(env: Env) -> Self {
        Self {
            loaded_env: env.clone(),
            env,
            env_changed: false,
            now: Millis(0),
            generation: 0,
            next_instance: 0,
            next_run: 0,
            next_watch: 0,
            instances: Vec::new(),
            runs: HashMap::new(),
            queue: VecDeque::new(),
            watches: HashMap::new(),
            config_error: None,
            warnings: Vec::new(),
            multi: false,
            undo: None,
            dropped: 0,
            notified: VecDeque::new(),
            notes_dropped: 0,
            notes_report_at: Millis(0),
            emits: 0,
            emits_dropped: 0,
            config_due: None,
            next_seq: 0,
            applied: HashMap::new(),
            update: None,
        }
    }

    /// When the loop must deliver [`Event::Deadline`] next, if ever.
    pub fn next_wakeup(&self) -> Option<Millis> {
        let lives = self.instances.iter().flat_map(|i| i.lives.iter().map(|l| l.due));
        // a running command source is due again only after it reports, so its past `due` is no wakeup
        let pops = self
            .instances
            .iter()
            .flat_map(|i| i.pops.iter().flat_map(|p| [p.relist_at(), p.due.filter(|_| !p.running)]).flatten());
        let lost = self.runs.values().filter_map(|r| r.lost_at);
        // a waiting automated run can start when the oldest counted one stops counting
        let slot = self
            .queue
            .iter()
            .any(|q| q.purpose == Purpose::Fire)
            .then(|| self.counted_fires().map(|r| r.started.plus(AUTOMATED_SLOT_MS)).min())
            .flatten();
        lives
            .chain(self.next_sample())
            .chain(pops)
            .chain(lost)
            .chain(slot)
            .chain(self.undo.as_ref().map(|(_, _, until)| *until))
            .chain(self.config_due)
            .min()
    }

    /// Number of running instances.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// The one entry point: an event in, effects out. Pure apart from mutating `self`.
    pub fn on_event(&mut self, now: Millis, ev: Event) -> Vec<Effect> {
        self.now = now;
        self.emits = 0;
        let mut out = Vec::new();
        match ev {
            Event::Deadline => self.on_deadline(&mut out),
            Event::ProcessExited { run, exit, stdout, stderr } => self.on_exit(run, exit, &stdout, &stderr, &mut out),
            Event::ProcessLine { run, line } => self.on_stream_line(run, &line, &mut out),
            Event::FsChanged { watch, path, kind } => self.on_fs(watch, &path, kind, &mut out),
            Event::DirListed { watch, seq, result } => {
                self.listing_done(watch, seq);
                if self.newest(watch, seq) {
                    self.on_listed(watch, result);
                }
            }
            Event::FileRead { watch, seq, result } => {
                if self.newest(watch, seq) {
                    self.on_file_read(watch, result, &mut out);
                }
            }
            Event::MenuActivated { instance, action } => self.on_click(instance, action, &mut out),
            Event::MenuOpened { instance } => self.on_menu_opened(instance, &mut out),
            Event::Woke => self.on_woke(&mut out),
            Event::ProcessWaiting { run } => self.on_waiting(run),
            Event::ProcessStarted { run } => self.on_started(run),
            Event::ConfigReplaced { config, warnings, env } => {
                if let Some(env) = env {
                    self.set_env(env);
                }
                self.warnings = warnings;
                self.on_config(*config, &mut out);
            }
            Event::ConfigFailed(msg) => self.on_config_failed(msg, &mut out),
            // each change starts the wait again
            Event::ConfigFileChanged => self.config_due = Some(now.plus(crate::CONFIG_SETTLE_MS)),
            Event::UpdateChecked(u) => self.update = u,
        }
        self.drain_queue(&mut out);
        self.number_requests(&mut out);
        if self.dropped > 0 {
            out.push(Effect::Log(format!(
                "{} automated commands dropped: more than {MAX_QUEUED_AUTOMATED} were waiting",
                std::mem::take(&mut self.dropped)
            )));
        }
        if self.emits_dropped > 0 {
            out.push(Effect::Log(format!(
                "{} signal deliveries dropped: one event may deliver at most {MAX_EMITS_PER_EVENT}",
                std::mem::take(&mut self.emits_dropped)
            )));
        }
        self.limit_notifications(&mut out);
        self.show_changed(&mut out);
        out
    }

    /// Keeps at most [`MAX_NOTIFICATIONS`] notifications in any [`NOTIFY_WINDOW_MS`] and drops the
    /// rest; the drops are reported at most once a window.
    fn limit_notifications(&mut self, out: &mut Vec<Effect>) {
        let now = self.now;
        while self.notified.front().is_some_and(|t| now.0.saturating_sub(t.0) >= NOTIFY_WINDOW_MS) {
            self.notified.pop_front();
        }
        let notified = &mut self.notified;
        let mut dropped = 0;
        out.retain(|e| {
            if !matches!(e, Effect::Notify { .. }) {
                return true;
            }
            if notified.len() < MAX_NOTIFICATIONS {
                notified.push_back(now);
                return true;
            }
            dropped += 1;
            false
        });
        self.notes_dropped += dropped;
        if self.notes_dropped > 0 && now >= self.notes_report_at {
            out.push(Effect::Log(format!(
                "{} notifications dropped: at most {MAX_NOTIFICATIONS} are shown in {} s",
                std::mem::take(&mut self.notes_dropped),
                NOTIFY_WINDOW_MS / 1_000
            )));
            self.notes_report_at = Millis(now.0 + NOTIFY_WINDOW_MS);
        }
    }

    /// Gives every listing and file read in `out` the next sequence number.
    fn number_requests(&mut self, out: &mut [Effect]) {
        for e in out {
            if let Effect::List { seq, .. } | Effect::ReadFile { seq, .. } = e {
                self.next_seq += 1;
                *seq = self.next_seq;
            }
            if let Effect::List { watch, seq, .. } = e {
                self.listing_numbered(*watch, *seq);
            }
        }
    }

    /// Whether a result with `seq` is not older than the last one applied for `watch` (results come
    /// from separate threads, so a slow early listing can arrive after a fast later one).
    fn newest(&mut self, watch: WatchId, seq: u64) -> bool {
        let applied = self.applied.entry(watch).or_insert(0);
        if seq < *applied {
            return false;
        }
        *applied = seq;
        true
    }

    fn on_deadline(&mut self, out: &mut Vec<Effect>) {
        let now = self.now;
        if self.config_due.is_some_and(|due| due <= now) {
            self.config_due = None;
            out.push(Effect::LoadConfig);
        }
        if self.undo.as_ref().is_some_and(|(_, _, until)| *until <= now) {
            self.undo = None;
        }
        let mut lost: Vec<RunId> =
            self.runs.iter().filter(|(_, r)| r.lost_at.is_some_and(|t| t <= now)).map(|(id, _)| *id).collect();
        lost.sort();
        for run in lost {
            let what = self.runs.get(&run).map(|r| r.what.clone()).unwrap_or_default();
            out.push(Effect::Log(format!("{what}: no exit reported after its timeout; giving up on it")));
            out.push(Effect::Kill(run));
            self.on_exit(run, Exit::TimedOut, "", "", out);
        }
        self.tick_samples();
        self.tick_lives(out);
        self.tick_pops(out);
    }

    // -----------------------------------------------------------------------------------------
    // runs

    fn spawn(
        &mut self,
        inst: InstanceId,
        cmd: CommandSpec,
        purpose: Purpose,
        timeout_ms: Option<u32>,
        what: String,
        out: &mut Vec<Effect>,
    ) {
        // runs already waiting go first: a new one of the same kind queues behind them
        let class = purpose.class();
        if self.queue.iter().any(|q| q.purpose.class() == class) {
            // start what may start now, so a full queue makes room before it refuses this run
            self.drain_queue(out);
        }
        let waiting = self.queue.iter().any(|q| q.purpose.class() == class);
        if waiting || !self.has_room(purpose, inst) {
            if purpose == Purpose::Fire {
                let queued = self.queue.iter().filter(|q| q.purpose == Purpose::Fire && q.inst == inst).count();
                if queued >= MAX_QUEUED_AUTOMATED {
                    self.dropped += 1;
                    return;
                }
                // say once, when the first one starts waiting for its instance's long-running commands
                if queued == 0 && self.alive_fires(inst) >= MAX_ALIVE_AUTOMATED {
                    out.push(Effect::Log(format!(
                        "{}{MAX_ALIVE_AUTOMATED} automated commands are still running; new ones wait until one ends",
                        self.inst_prefix(inst)
                    )));
                }
            }
            self.queue.push_back(Queued { inst, generation: self.generation, cmd, purpose, timeout_ms, what });
            return;
        }
        self.start(inst, cmd, purpose, timeout_ms, what, out);
    }

    /// Starts a run now, without looking at caps or the queue.
    fn start(
        &mut self,
        inst: InstanceId,
        cmd: CommandSpec,
        purpose: Purpose,
        timeout_ms: Option<u32>,
        what: String,
        out: &mut Vec<Effect>,
    ) {
        self.next_run += 1;
        let run = RunId(self.next_run);
        let lost_at = timeout_ms.map(|t| self.now.plus(u64::from(t) + LOST_RUN_GRACE_MS));
        let started = self.now;
        self.runs.insert(run, Run { inst, generation: self.generation, purpose, what, lost_at, started, timeout_ms });
        out.push(match purpose {
            Purpose::Stream(_) => Effect::Stream { run, cmd },
            _ => Effect::Spawn { run, cmd, capture: purpose.captures(), timeout_ms },
        });
    }

    /// The runner holds the run until the login environment is read, at most [`MAX_HOLD_MS`]: the
    /// lost-run clock gets that much more, so a hold that never ends still frees the run.
    fn on_waiting(&mut self, run: RunId) {
        let now = self.now;
        if let Some(r) = self.runs.get_mut(&run) {
            r.lost_at = r.timeout_ms.map(|t| now.plus(MAX_HOLD_MS + u64::from(t) + LOST_RUN_GRACE_MS));
        }
    }

    /// A held run started: its lost-run clock starts from now, so it gets its full timeout.
    fn on_started(&mut self, run: RunId) {
        let now = self.now;
        if let Some(r) = self.runs.get_mut(&run) {
            r.lost_at = r.timeout_ms.map(|t| now.plus(u64::from(t) + LOST_RUN_GRACE_MS));
            r.started = now;
        }
    }

    /// The program stops: kill every supervised run. Launches and automated runs keep running.
    pub fn shutdown(&mut self) -> Vec<Effect> {
        let mut kill: Vec<RunId> =
            self.runs.iter().filter(|(_, r)| r.purpose.supervised()).map(|(id, _)| *id).collect();
        kill.sort();
        for run in &kill {
            self.runs.remove(run);
        }
        self.queue.clear();
        kill.into_iter().map(Effect::Kill).collect()
    }

    /// Automated runs that still count against [`MAX_AUTOMATED_RUNS`].
    fn counted_fires(&self) -> impl Iterator<Item = &Run> {
        let now = self.now;
        self.runs.values().filter(move |r| r.purpose == Purpose::Fire && now < r.started.plus(AUTOMATED_SLOT_MS))
    }

    /// Automated runs of `inst` still alive, counted or not.
    fn alive_fires(&self, inst: InstanceId) -> usize {
        self.runs.values().filter(|r| r.purpose == Purpose::Fire && r.inst == inst).count()
    }

    /// "instance `work`: " in a multi-instance config, else nothing.
    fn inst_prefix(&self, inst: InstanceId) -> String {
        let name = self.inst_pos(inst).and_then(|i| self.instances[i].cfg.name.as_deref());
        name.map(|n| format!("instance `{n}`: ")).unwrap_or_default()
    }

    /// Whether a run of `purpose` for `inst` may start now.
    fn has_room(&self, purpose: Purpose, inst: InstanceId) -> bool {
        if purpose.captures() {
            self.runs.values().filter(|r| r.purpose.captures()).count() < MAX_CAPTURED_RUNS
        } else if purpose == Purpose::Fire {
            self.counted_fires().count() < MAX_AUTOMATED_RUNS && self.alive_fires(inst) < MAX_ALIVE_AUTOMATED
        } else if matches!(purpose, Purpose::Stream(_)) {
            self.runs.values().filter(|r| matches!(r.purpose, Purpose::Stream(_))).count() < MAX_STREAMS
        } else {
            true
        }
    }

    /// Starts queued runs, oldest first, while their kind has room; drops those from an older
    /// generation.
    fn drain_queue(&mut self, out: &mut Vec<Effect>) {
        let mut i = 0;
        while i < self.queue.len() {
            let (generation, purpose, inst) = (self.queue[i].generation, self.queue[i].purpose, self.queue[i].inst);
            if generation != self.generation {
                self.queue.remove(i);
            } else if self.has_room(purpose, inst) {
                let q = self.queue.remove(i).expect("in bounds");
                self.start(q.inst, q.cmd, q.purpose, q.timeout_ms, q.what, out);
            } else {
                i += 1;
            }
        }
    }

    fn on_exit(&mut self, run: RunId, exit: Exit, stdout: &str, stderr: &str, out: &mut Vec<Effect>) {
        let Some(r) = self.runs.remove(&run) else { return };
        if r.generation != self.generation {
            return;
        }
        let Some(ii) = self.inst_pos(r.inst) else { return };
        let done = Finished { exit, stdout, stderr, what: &r.what };
        match r.purpose {
            Purpose::Launch | Purpose::Fire => {
                if exit.failed() {
                    out.push(Effect::Log(done.failure()));
                }
            }
            Purpose::LiveFire(li) => {
                self.live_run_done(ii, li);
                if exit.failed() {
                    out.push(Effect::Log(done.failure()));
                }
            }
            Purpose::Label(li) => {
                self.live_run_done(ii, li);
                self.on_label(ii, li, &done, out);
            }
            Purpose::Icon(li) | Purpose::Tooltip(li) => {
                self.live_run_done(ii, li);
                let text = first_line(stdout);
                let inst = &mut self.instances[ii];
                if exit.failed() {
                    out.push(Effect::Log(done.failure()));
                } else if !text.is_empty() {
                    if matches!(r.purpose, Purpose::Icon(_)) {
                        inst.icon_current = Some(text);
                    } else {
                        inst.tooltip_current = Some(text);
                    }
                }
            }
            Purpose::Populate(pi) => self.on_source_output(ii, pi, &done, out),
            Purpose::Stream(li) => self.stream_ended(ii, li, &done, out),
        }
    }

    fn on_stream_line(&mut self, run: RunId, line: &str, out: &mut Vec<Effect>) {
        let Some(r) = self.runs.get(&run) else { return };
        let (Purpose::Stream(li), true) = (r.purpose, r.generation == self.generation) else { return };
        let what = r.what.clone();
        let Some(ii) = self.inst_pos(r.inst) else { return };
        self.on_label(ii, li, &Finished { exit: Exit::Code(0), stdout: line, stderr: "", what: &what }, out);
    }

    fn inst_pos(&self, id: InstanceId) -> Option<usize> {
        self.instances.iter().position(|i| i.id == id)
    }

    fn cmd_ctx(&self, ii: usize, in_terminal: bool) -> CmdCtx<'_> {
        let inst = &self.instances[ii];
        CmdCtx {
            instance: inst.cfg.name.as_deref(),
            tray: &inst.cfg.tray,
            home: self.env.home.as_deref(),
            config_dir: self.env.config_dir.as_deref(),
            in_terminal,
        }
    }

    fn resolve_path(&self, p: &str) -> String {
        glob::resolve_path(p, self.env.home.as_deref(), self.env.config_dir.as_deref())
    }

    fn parse_glob(&self, pattern: &str) -> Glob {
        Glob::parse(pattern, self.env.home.as_deref(), self.env.config_dir.as_deref())
    }

    // -----------------------------------------------------------------------------------------
    // config

    fn on_config_failed(&mut self, msg: String, out: &mut Vec<Effect>) {
        out.push(Effect::Log(format!("config error: {msg}")));
        self.config_error = Some(msg);
        if self.instances.is_empty() {
            // Nothing loaded yet: show a tray that says so, and wait for the file to be fixed.
            self.next_instance += 1;
            let cfg = Instance { name: None, tray: Tray::default(), sections: Vec::new() };
            let mut inst = self.build_inst(InstanceId(self.next_instance), cfg, None, out);
            inst.fallback = true;
            self.instances.push(inst);
        }
    }

    fn on_config(&mut self, cfg: Config, out: &mut Vec<Effect>) {
        let now = self.now;
        let had_error = self.config_error.take().is_some();
        let fallback = self.instances.iter().any(|i| i.fallback);
        let env_changed = std::mem::take(&mut self.env_changed);
        // Same meaning (only comments, spacing or order of unrelated text changed): nothing to do.
        if !env_changed
            && !fallback
            && !self.instances.is_empty()
            && self.instances.len() == cfg.instances.len()
            && self.instances.iter().zip(&cfg.instances).all(|(a, b)| a.cfg == *b)
        {
            if !had_error {
                out.push(Effect::Log("config unchanged in meaning; nothing to reload".into()));
            }
            return;
        }
        if !self.instances.is_empty() && !fallback {
            let instances = self.instances.iter().map(|i| i.cfg.clone()).collect();
            self.undo =
                Some((Config { instances, multi: self.multi }, self.loaded_env.clone(), now.plus(UNDO_WINDOW_MS)));
        }
        self.loaded_env = self.env.clone();
        self.multi = cfg.multi;
        self.generation = self.generation.wrapping_add(1);
        // Old supervised runs: kill; their late exits are dropped by the generation check.
        let mut stale: Vec<RunId> =
            self.runs.iter().filter(|(_, r)| r.purpose.supervised()).map(|(id, _)| *id).collect();
        stale.sort();
        for run in stale {
            self.runs.remove(&run);
            out.push(Effect::Kill(run));
        }
        // accepted automated runs stay (they are never killed either); the rest are re-asked
        let mut kept: VecDeque<Queued> = std::mem::take(&mut self.queue);
        kept.retain(|q| q.purpose == Purpose::Fire);
        self.applied.clear();
        let mut watches: Vec<WatchId> = self.watches.drain().map(|(w, _)| w).collect();
        watches.sort();
        out.extend(watches.into_iter().map(Effect::Unwatch));

        let mut old: Vec<Inst> = std::mem::take(&mut self.instances);
        // The error tray hands its id to the first real instance, so the icon keeps its place.
        let mut fallback_id = old.iter().position(|o| o.fallback).map(|p| old.remove(p).id);
        for icfg in cfg.instances {
            let prev = old.iter().position(|o| o.cfg.name == icfg.name).map(|p| old.remove(p));
            let id = prev.as_ref().map(|p| p.id).or_else(|| fallback_id.take()).unwrap_or_else(|| {
                self.next_instance += 1;
                InstanceId(self.next_instance)
            });
            // Relative paths now mean another folder: nothing listed, read or run under the old one
            // carries over (entries, labels, `on` block state); the instance keeps only its id.
            let prev = prev.filter(|_| !env_changed);
            let inst = self.build_inst(id, icfg, prev, out);
            self.instances.push(inst);
        }
        let before = kept.len();
        kept.retain(|q| self.instances.iter().any(|i| i.id == q.inst));
        if kept.len() < before {
            out.push(Effect::Log(format!(
                "{} waiting automated commands dropped: their instance was removed",
                before - kept.len()
            )));
        }
        for q in &mut kept {
            q.generation = self.generation;
        }
        self.queue = kept;
        for id in old.into_iter().map(|o| o.id).chain(fallback_id) {
            out.push(Effect::Remove(id));
        }
        if self.instances.is_empty() {
            out.push(Effect::Quit);
        }
    }

    fn build_inst(&mut self, id: InstanceId, cfg: Instance, prev: Option<Inst>, out: &mut Vec<Effect>) -> Inst {
        let lives = self.build_lives(id, &cfg, prev.as_ref(), out);
        let pops = self.build_pops(id, &cfg, prev.as_ref(), out);
        // A value from a live item survives a reload only while some live item can still set it.
        let any_live = |f: fn(&gensystray_config::model::Live) -> bool| {
            lives.iter().any(|l| live::live_of(&cfg, l.sec, l.item).is_some_and(f))
        };
        let keep = |on: bool, f: fn(&Inst) -> Option<String>| prev.as_ref().filter(|_| on).and_then(f);
        // the icon of the `on` block each kept item is in; the last such item wins
        let icon_override = lives
            .iter()
            .rev()
            .find_map(|l| live::live_of(&cfg, l.sec, l.item)?.on.get(l.last_matched?)?.tray_icon.clone());
        Inst {
            id,
            fallback: false,
            icon_current: keep(any_live(|l| l.update_tray_icon.is_some()), |p| p.icon_current.clone()),
            icon_override,
            tooltip_current: keep(any_live(|l| l.update_tooltip.is_some()), |p| p.tooltip_current.clone()),
            lives,
            pops,
            actions: HashMap::new(),
            last_shown: prev.and_then(|p| p.last_shown),
            cfg,
        }
    }

    // -----------------------------------------------------------------------------------------
    // menu open, wake

    fn on_menu_opened(&mut self, instance: InstanceId, out: &mut Vec<Effect>) {
        let Some(ii) = self.inst_pos(instance) else { return };
        self.refresh_lives(ii, true);
        self.refresh_sources(ii, true);
        self.on_deadline(out);
    }

    fn on_woke(&mut self, out: &mut Vec<Effect>) {
        out.push(Effect::Log("woke from sleep; refreshing live items".into()));
        for ii in 0..self.instances.len() {
            self.refresh_lives(ii, false);
            self.refresh_sources(ii, false);
            self.reread_files(ii, out);
        }
        self.on_deadline(out);
    }

    // -----------------------------------------------------------------------------------------
    // rendering

    /// Renders every instance and emits `Show` only for models that changed.
    fn show_changed(&mut self, out: &mut Vec<Effect>) {
        let ctx = render::Ctx {
            generation: self.generation,
            error: self.config_error.as_deref(),
            warnings: &self.warnings,
            undo: self.undo.is_some() && self.config_error.is_none(),
            env: &self.env,
            update: self.update.as_ref(),
        };
        for inst in &mut self.instances {
            let (model, actions) = render::render(inst, &ctx);
            inst.actions = actions;
            if inst.last_shown.as_deref() != Some(&model) {
                let model = Arc::new(model);
                inst.last_shown = Some(Arc::clone(&model));
                out.push(Effect::Show { instance: inst.id, model });
            }
        }
    }
}

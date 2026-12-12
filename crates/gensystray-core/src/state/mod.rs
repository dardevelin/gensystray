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
//! Captured runs (labels, icons, tooltips, command sources) are capped at [`MAX_CAPTURED_RUNS`]; the
//! rest wait in a FIFO queue owned here, so the cap is deterministic and replay-testable. A run that
//! never reports is declared lost [`LOST_RUN_GRACE_MS`] after its timeout.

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
use gensystray_config::template::{Template, Vars};

use crate::glob::{self, Glob};
use crate::menu::TrayModel;
use crate::{CommandSpec, Effect, Env, Event, Exit, InstanceId, Millis, Program, RunId, Terminal, WatchId};

/// Delay between the first file event of a burst and the re-listing it causes.
pub const FS_DEBOUNCE_MS: u64 = 200;
/// How long "Undo last config change" stays in the menu.
pub const UNDO_WINDOW_MS: u64 = 60_000;
/// Most captured runs at once; more wait in a queue.
pub const MAX_CAPTURED_RUNS: usize = 16;
/// A run that has not reported this long after its timeout is declared lost.
pub const LOST_RUN_GRACE_MS: u64 = 5_000;
/// Most entries taken from command output or a file.
pub const MAX_LINES: usize = 1_000;
/// Longest label text kept from a command's output, in bytes.
const MAX_LABEL: usize = 512;

/// The whole runtime state. Owned by one thread; changed only by [`State::on_event`].
#[derive(Debug)]
pub struct State {
    env: Env,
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
    undo: Option<(Config, Millis)>,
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
    actions: HashMap<u32, Action>,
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
    Item { sec: usize, item: usize, name: String },
    File { pop: usize, path: String, is_dir: bool },
    Line { pop: usize, label: String, value: String },
    OpenConfig,
    Undo,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// A click, an `on` block, a watch or emit command: output not captured.
    Fire,
    /// A live item's `command`: not captured, but it counts as the item's run in flight.
    LiveFire(usize),
    Label(usize),
    Icon(usize),
    Tooltip(usize),
    /// A `from = "command"` populate source.
    Populate(usize),
}

impl Purpose {
    fn captures(self) -> bool {
        !matches!(self, Purpose::Fire | Purpose::LiveFire(_))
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
        Command::Shell(t) if t.has_vars() => {
            Program::Shell { script: t.render_shell(vars).map_err(|e| e.to_string())?, posix: true }
        }
        Command::Shell(t) => Program::Shell { script: t.source(), posix: false },
        Command::Script { interpreter, body } => {
            Program::Script { interpreter: interpreter.clone(), body: body.clone() }
        }
    };
    let mut env: Vec<(String, String)> = ctx.tray.env.clone();
    if let Some(name) = ctx.instance {
        env.push(("GST_INSTANCE".into(), name.to_owned()));
    }
    for v in gensystray_config::template::Var::ALL {
        if let Some(value) = vars.opt(v) {
            if value.contains('\0') {
                return Err(format!("{} contains a NUL byte", v.env()));
            }
            env.push((v.env().to_owned(), value.to_owned()));
        }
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
    pub fn new(env: Env) -> Self {
        Self {
            env,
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
        }
    }

    /// When the loop must deliver [`Event::Deadline`] next, if ever.
    pub fn next_wakeup(&self) -> Option<Millis> {
        let lives = self.instances.iter().flat_map(|i| i.lives.iter().map(|l| l.due));
        let pops = self.instances.iter().flat_map(|i| i.pops.iter().flat_map(|p| [p.relist_due, p.due]).flatten());
        let lost = self.runs.values().filter_map(|r| r.lost_at);
        lives.chain(pops).chain(lost).chain(self.undo.as_ref().map(|(_, until)| *until)).min()
    }

    /// Number of running instances.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// The one entry point: an event in, effects out. Pure apart from mutating `self`.
    pub fn on_event(&mut self, now: Millis, ev: Event) -> Vec<Effect> {
        self.now = now;
        let mut out = Vec::new();
        match ev {
            Event::Deadline => self.on_deadline(&mut out),
            Event::ProcessExited { run, exit, stdout, stderr } => self.on_exit(run, exit, &stdout, &stderr, &mut out),
            Event::FsChanged { watch, path, kind } => self.on_fs(watch, &path, kind, &mut out),
            Event::DirListed { watch, result } => self.on_listed(watch, result),
            Event::FileRead { watch, result } => self.on_file_read(watch, result, &mut out),
            Event::MenuActivated { instance, action } => self.on_click(instance, action, &mut out),
            Event::MenuOpened { instance } => self.on_menu_opened(instance, &mut out),
            Event::Woke => self.on_woke(&mut out),
            Event::ConfigReplaced { config, warnings } => {
                self.warnings = warnings;
                self.on_config(*config, &mut out);
            }
            Event::ConfigFailed(msg) => self.on_config_failed(msg, &mut out),
        }
        self.drain_queue(&mut out);
        self.show_changed(&mut out);
        out
    }

    fn on_deadline(&mut self, out: &mut Vec<Effect>) {
        let now = self.now;
        if self.undo.as_ref().is_some_and(|(_, until)| *until <= now) {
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
        let captured = self.runs.values().filter(|r| r.purpose.captures()).count();
        if purpose.captures() && captured >= MAX_CAPTURED_RUNS {
            self.queue.push_back(Queued { inst, generation: self.generation, cmd, purpose, timeout_ms, what });
            return;
        }
        self.next_run += 1;
        let run = RunId(self.next_run);
        let lost_at = timeout_ms.map(|t| self.now.plus(u64::from(t) + LOST_RUN_GRACE_MS));
        self.runs.insert(run, Run { inst, generation: self.generation, purpose, what, lost_at });
        out.push(Effect::Spawn { run, cmd, capture: purpose.captures(), timeout_ms });
    }

    /// Starts queued runs while slots are free; drops those from an older generation.
    fn drain_queue(&mut self, out: &mut Vec<Effect>) {
        while self.runs.values().filter(|r| r.purpose.captures()).count() < MAX_CAPTURED_RUNS {
            let Some(q) = self.queue.pop_front() else { break };
            if q.generation == self.generation {
                self.spawn(q.inst, q.cmd, q.purpose, q.timeout_ms, q.what, out);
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
            Purpose::Fire => {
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
        }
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
        // Same meaning (only comments, spacing or order of unrelated text changed): nothing to do.
        if !fallback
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
            self.undo = Some((Config { instances, multi: self.multi }, now.plus(UNDO_WINDOW_MS)));
        }
        self.multi = cfg.multi;
        self.generation = self.generation.wrapping_add(1);
        // Old capture runs: kill; their late exits are dropped by the generation check.
        let mut stale: Vec<RunId> = self.runs.iter().filter(|(_, r)| r.purpose.captures()).map(|(id, _)| *id).collect();
        stale.sort();
        for run in stale {
            self.runs.remove(&run);
            out.push(Effect::Kill(run));
        }
        self.queue.clear();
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
            let inst = self.build_inst(id, icfg, prev, out);
            self.instances.push(inst);
        }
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
        let keep = |f: fn(&Inst) -> Option<String>| prev.as_ref().and_then(f);
        Inst {
            id,
            fallback: false,
            lives,
            pops,
            actions: HashMap::new(),
            icon_current: keep(|p| p.icon_current.clone()),
            icon_override: keep(|p| p.icon_override.clone()),
            tooltip_current: keep(|p| p.tooltip_current.clone()),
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

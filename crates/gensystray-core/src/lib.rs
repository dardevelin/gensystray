// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The pure core of gensystray (Graphen "nodes" and "graph").
//!
//! Endpoints turn the outside world into [`Event`]s; [`State::on_event`] turns each event into
//! [`Effect`]s; endpoints run them. The core never reads a clock, a file or the environment: time
//! arrives as [`Millis`], and the few environment facts it needs arrive once, in [`Env`].
#![forbid(unsafe_code)]

pub mod chart;
pub mod glob;
pub mod menu;
pub mod proto;
mod state;
pub mod update;

use std::sync::Arc;

pub use gensystray_config as config;
pub use menu::{Axes, ChartRow, Icon, Image, MenuChange, MenuNode, TrayModel, menu_change};
pub use state::State;

/// Monotonic milliseconds since the program started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Millis(pub u64);

impl Millis {
    #[must_use]
    pub fn plus(self, ms: u64) -> Millis {
        Millis(self.0.saturating_add(ms))
    }
}

/// Identifies a running instance (one tray icon). Never reused within a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceId(pub u32);

/// Identifies one spawned process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId(pub u64);

/// Identifies one directory watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WatchId(pub u32);

/// A clickable menu entry. Ids are stable for one config generation; clicks from an older generation
/// are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionId {
    pub generation: u32,
    /// The 64-bit hash of what the entry does (see the core's render).
    pub idx: u64,
}

/// Longest the runner holds a command for the login shell's environment, in milliseconds. By then
/// it starts the command with gensystray's own environment, even if the shell never answers.
pub const MAX_HOLD_MS: u64 = 8_000;
/// How long the config file must stay unchanged before it loads, in milliseconds: an editor saves
/// in several steps (write, rename, change of mode).
pub const CONFIG_SETTLE_MS: u64 = 150;
/// How much more wall-clock time than monotonic time must pass between two turns of the run loop
/// for the machine to have slept, in milliseconds.
pub const WAKE_JUMP_MS: u64 = 5_000;

/// The machine slept between two turns of the run loop: wall time advanced [`WAKE_JUMP_MS`] more
/// than monotonic time (which stops during sleep on macOS and Linux). A wall clock set back is no
/// wake.
pub fn woke(wall_step_ms: Option<u64>, mono_step_ms: u64) -> bool {
    wall_step_ms.zip(mono_step_ms.checked_add(WAKE_JUMP_MS)).is_some_and(|(w, limit)| w >= limit)
}

/// The update check may ask GitHub: any instance of the running config has `update_check`.
pub fn wants_update_check(cfg: &config::model::Config) -> bool {
    cfg.instances.iter().any(|i| i.tray.update_check)
}

/// Environment variables gensystray sets for commands. A command never inherits them from
/// gensystray's own environment or the login shell's: only the values of its own context.
pub const RESERVED_ENV: &[&str] =
    &["GST_FILEPATH", "GST_FILENAME", "GST_NAME", "GST_DIR", "GST_LABEL", "GST_VALUE", "GST_INSTANCE"];

/// Most lines of one stream delivered each second; between two, only the latest line is kept.
pub const STREAM_LINES_PER_SECOND: u64 = 10;

/// Facts about the environment, read once by the shell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    pub home: Option<String>,
    /// Directory of the config file: relative paths resolve here first.
    pub config_dir: Option<String>,
    /// The platform's "open with the default app" command (`open` on macOS, `xdg-open` on Linux).
    pub opener: Vec<String>,
    /// The config file itself, for the "Open config file" entry shown with errors.
    pub config_file: Option<String>,
    /// How the config file opens when no `open_with` rule matches it; empty = [`Env::opener`]. On
    /// macOS this falls back to the default text editor, since `.cfg` often has no application.
    pub config_opener: Vec<String>,
}

/// How a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Normal exit with this code.
    Code(i32),
    /// Killed by a signal or failed to start. Matches `on exit -1` (v2 behaviour) and `on error`.
    Abnormal,
    /// Killed because it ran past its timeout. Matches `on timeout`, `on error` and `on exit -1`.
    TimedOut,
}

impl Exit {
    pub fn code(self) -> i32 {
        match self {
            Exit::Code(c) => c,
            Exit::Abnormal | Exit::TimedOut => -1,
        }
    }

    /// Anything but exit code 0.
    pub fn failed(self) -> bool {
        !matches!(self, Exit::Code(0))
    }
}

/// What happened to a watched path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FsKind {
    Change,
    Create,
    Delete,
    /// Anything else (attributes, ...): triggers a re-list only.
    Other,
}

/// Everything that can happen to the core.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The time returned by [`State::next_wakeup`] has come.
    Deadline,
    ProcessExited {
        run: RunId,
        exit: Exit,
        stdout: String,
        /// The end of stderr (at most 4 KiB), for messages about failed commands.
        stderr: String,
    },
    FsChanged {
        watch: WatchId,
        path: String,
        kind: FsKind,
    },
    /// `seq` is the one of the [`Effect::List`] that asked; an older listing never replaces a newer one.
    DirListed {
        watch: WatchId,
        seq: u64,
        result: Result<Vec<glob::Entry>, String>,
    },
    /// The contents (at most 64 KiB) of a file read with [`Effect::ReadFile`], with its `seq`.
    FileRead {
        watch: WatchId,
        seq: u64,
        result: Result<String, String>,
    },
    MenuActivated {
        instance: InstanceId,
        action: ActionId,
    },
    /// A new, validated config. `env`: where it was found, when that may have changed (a reload of
    /// a symlinked file): relative paths follow, and the config applies even when its text did not
    /// change. A config that fails to load keeps its own environment.
    ConfigReplaced {
        config: Box<config::model::Config>,
        warnings: Vec<String>,
        env: Option<Env>,
    },
    /// The config file changed. The core waits [`CONFIG_SETTLE_MS`] for more changes (an editor
    /// saves in several steps), then asks for [`Effect::LoadConfig`].
    ConfigFileChanged,
    /// A menu is about to open (for `refresh_on = ["open"]`).
    MenuOpened {
        instance: InstanceId,
    },
    /// The machine woke from sleep (the shell saw wall time jump past monotonic time).
    Woke,
    /// A run started later than its [`Effect::Spawn`] (the runner waited for the login shell's
    /// The runner holds a run until the login shell's environment is read: it is not running yet,
    /// so it cannot be lost. Sent right after the [`Effect::Spawn`], before any later deadline.
    ProcessWaiting {
        run: RunId,
    },
    /// A held run started: its timeout counts from now.
    ProcessStarted {
        run: RunId,
    },
    /// The config file changed but does not load; the message is shown on every tray.
    ConfigFailed(String),
    /// A line of a stream's output (see [`Effect::Stream`]). The runner sends at most
    /// [`STREAM_LINES_PER_SECOND`] of them, always the latest.
    ProcessLine {
        run: RunId,
        line: String,
    },
    /// The shell checked for a newer gensystray: `Some` is offered by every instance with
    /// `update_check`; `None` (nothing newer) takes back an earlier offer.
    UpdateChecked(Option<update::Update>),
}

/// A resolved program, ready to exec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    Exec(Vec<String>),
    /// `posix = true`: the script contains spliced values and must run under `/bin/sh`.
    /// `posix = false`: run under `$SHELL` (fallback `/bin/sh`).
    Shell {
        script: String,
        posix: bool,
    },
    /// Write `body` to a private file and run `interpreter... file`.
    Script {
        interpreter: Vec<String>,
        body: String,
    },
    /// Not a process: gensystray sends the request itself, on a thread of its own, and reports it
    /// as a run ([`Event::ProcessExited`]): the label is the stdout, an HTTP status other than 2xx
    /// is the exit code, and a failure is [`Exit::Abnormal`] with the reason in stderr. `${NAME}`
    /// takes the command's environment.
    Request(Box<config::model::Request>),
    /// A Lua script, run in a sandbox by gensystray itself in a process of its own (the runner
    /// writes it to a private file and starts `gensystray __lua`), so the timeout kills it as it
    /// kills any command. What the script returns is the stdout; an error is exit code 1, with its
    /// first line as the stdout and the stderr.
    Lua {
        script: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: Program,
    /// Extra environment: `GST_*` values and the config's `env { }` block.
    pub env: Vec<(String, String)>,
    /// Directories put in front of `PATH` (the config's `path = [...]`).
    pub path: Vec<String>,
    /// Run inside a terminal window.
    pub terminal: Option<Terminal>,
    /// Which environment the command starts from (`tray { login_env }`); a shell path has `~` expanded.
    pub login_env: config::model::LoginEnv,
}

/// Which terminal runs an `in_terminal` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminal {
    /// The platform's: `$TERMINAL` or the first known terminal on Linux; Terminal.app on macOS.
    Default,
    /// `tray { terminal = ["kitty", "-e"] }`: the command's argv is appended.
    Custom(Vec<String>),
}

/// Everything the core can ask the world to do. This enum is the complete list of side effects.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Run a process. With `capture`, report [`Event::ProcessExited`] with its stdout; without, the
    /// result is only reaped.
    /// `timeout_ms: None` = never killed (click actions such as opening an editor).
    Spawn {
        run: RunId,
        cmd: CommandSpec,
        capture: bool,
        timeout_ms: Option<u32>,
    },
    /// Run a process that keeps running and report each line of its output ([`Event::ProcessLine`]),
    /// then [`Event::ProcessExited`] when it ends. No timeout; [`Effect::Kill`] stops it.
    Stream {
        run: RunId,
        cmd: CommandSpec,
    },
    /// Kill a process group started by `Spawn` or `Stream`.
    Kill(RunId),
    /// List `root` recursively to `depth` and report [`Event::DirListed`] with the same `seq`.
    List {
        watch: WatchId,
        root: String,
        depth: u8,
        seq: u64,
    },
    /// Watch `root` and its subdirectories to `depth`; report [`Event::FsChanged`].
    Watch {
        watch: WatchId,
        root: String,
        depth: u8,
    },
    Unwatch(WatchId),
    /// Watch one file; report [`Event::FsChanged`] for it.
    WatchFile {
        watch: WatchId,
        path: String,
    },
    /// Read a file (at most 64 KiB) and report [`Event::FileRead`] with the same `seq`.
    ReadFile {
        watch: WatchId,
        path: String,
        seq: u64,
        /// Read the last 64 KiB, from the start of a line, in place of the first.
        tail: bool,
    },
    /// Show a desktop notification.
    Notify {
        title: String,
        body: String,
    },
    /// Append a line to a history file (the shell adds the timestamp) and keep at most `limit` lines.
    History {
        path: String,
        limit: u32,
        entry: String,
    },
    /// Create or update the tray of an instance.
    Show {
        instance: InstanceId,
        model: Arc<TrayModel>,
    },
    /// Remove the tray of an instance.
    Remove(InstanceId),
    /// No instance is left.
    Quit,
    /// A message for the log (stderr).
    Log(String),
    /// Load the config file again, and answer [`Event::ConfigReplaced`] or [`Event::ConfigFailed`].
    LoadConfig,
}

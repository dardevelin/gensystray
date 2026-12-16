// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Typed configuration records. Every value here has already been validated.

use std::num::NonZeroU32;

use crate::diag::Span;

/// Where a record came from in the source. Two records that differ only in position are equal: model
/// equality means "same meaning", which is what reload uses to keep the state of unchanged items.
#[derive(Debug, Clone, Copy, Default, Eq)]
pub struct Pos(pub Span);

impl PartialEq for Pos {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
use crate::template::Template;

/// A whole config file: one or more instances.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub instances: Vec<Instance>,
    /// `true` when the file uses `instance "name" {}` blocks.
    pub multi: bool,
}

impl Config {
    pub fn instance(&self, name: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.name.as_deref() == Some(name))
    }
}

/// One tray icon with its menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    /// `None` in single-instance mode.
    pub name: Option<String>,
    pub tray: Tray,
    /// Final menu order: ordered named sections, the anonymous top-level section, unordered named sections.
    pub sections: Vec<Section>,
}

/// Which tray protocol to use on Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// `StatusNotifierItem` when a host is running, `XEmbed` otherwise.
    #[default]
    Auto,
    Sni,
    Xembed,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tray {
    pub icon: Option<String>,
    pub error_icon: Option<String>,
    pub tooltip: Option<String>,
    pub max_emit_depth: u16,
    pub backend: Backend,
    /// `popup`: on a `StatusNotifierItem` tray (KDE, waybar), a click opens gensystray's own menu,
    /// which shows charts; `false` keeps the desktop's menu, which shows text only.
    pub popup: bool,
    /// Text of the built-in last menu entry (default "Exit").
    pub exit_label: Option<String>,
    /// `open_config`: the text of a built-in entry above Exit that opens the config file; `None` = no entry.
    pub open_config: Option<String>,
    /// `update_check`: look for a newer gensystray once a day and offer it in the menu.
    pub update_check: bool,
    /// Append one line per click to this file (`~` allowed).
    pub history: Option<String>,
    /// Keep at most this many history lines (0 = unlimited).
    pub history_limit: u32,
    /// How files and folders open when their item has no command (first match wins).
    pub open_with: Vec<OpenRule>,
    /// Terminal for `in_terminal` commands; `None` = the platform's.
    pub terminal: Option<Vec<String>>,
    /// Directories put in front of `PATH` for every command (`~` allowed).
    pub path: Vec<String>,
    /// Extra environment for every command.
    pub env: Vec<(String, String)>,
    /// Which environment commands start with.
    pub login_env: LoginEnv,
}

/// `login_env`: the environment commands start with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LoginEnv {
    /// `true` (the default): the environment of the user's login shell, `$SHELL`.
    #[default]
    UserShell,
    /// `"/bin/bash"`: the environment of this shell, run as a login shell (`~` allowed).
    Shell(String),
    /// `false`: gensystray's own environment, as the desktop or launchd started it.
    Off,
}

/// `open_with { "*.md" = ["code"] }`: files whose name matches open with this command. The pattern
/// `*/` matches folders. Without `{filepath}` in the command, the path is appended as the last argument.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenRule {
    pub pattern: String,
    pub command: Command,
}

pub const DEFAULT_HISTORY_LIMIT: u32 = 100;

/// Text of the `open_config = true` entry.
pub const DEFAULT_OPEN_CONFIG_LABEL: &str = "Open config";

pub const DEFAULT_EMIT_DEPTH: u16 = 16;
pub const MAX_EMIT_DEPTH: u16 = 256;

/// Where separator lines go around an expanded section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lines {
    #[default]
    Both,
    Top,
    Bottom,
    None,
}

impl Lines {
    pub fn top(self) -> bool {
        matches!(self, Lines::Both | Lines::Top)
    }

    pub fn bottom(self) -> bool {
        matches!(self, Lines::Both | Lines::Bottom)
    }
}

/// How unordered items in a section are sorted. Sorting happens inside each group of items between
/// separators; separators never move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Declaration order.
    #[default]
    Declared,
    /// By name, natural order (`file2` before `file10`).
    Name,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    /// `None` = the anonymous section holding top-level items.
    pub label: Option<String>,
    pub expanded: bool,
    pub show_label: bool,
    pub lines: Lines,
    pub hierarchy_expanded: bool,
    pub items: Vec<Item>,
    pub populates: Vec<Populate>,
    pub on_watch: Vec<OnWatch>,
    pub on_emit: Vec<OnEmit>,
    /// Section rules, tried before the tray's.
    pub open_with: Vec<OpenRule>,
    pub span: Pos,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub name: String,
    pub kind: ItemKind,
    pub span: Pos,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    Separator {
        style: SeparatorStyle,
        show_label: bool,
    },
    Action {
        commands: Vec<Command>,
        emit: Option<Emit>,
        notify: Option<Template>,
        live: Option<Box<Live>>,
        /// Run the commands inside a terminal window.
        in_terminal: bool,
        /// `key`: a letter or digit (lowercase) that runs the item while its menu is open.
        key: Option<char>,
    },
    /// An item that could not be built; shown disabled with this text.
    Broken {
        label: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeparatorStyle {
    Plain,
    Top,
    Bottom,
    Both,
}

/// A program to run. Templates without placeholders are plain literals.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Direct exec, no shell. Placeholders fill whole argv elements.
    Exec(Vec<Template>),
    /// A shell string. With placeholders it runs under `/bin/sh` (spliced); without, under `$SHELL`.
    Shell(Template),
    /// A `#!` script: written to a private file and run as `interpreter... file`.
    Script { interpreter: Vec<String>, body: String },
    /// `request { }` in a `live` block: gensystray asks a web API itself; the answer, or the values
    /// picked from it, is the output.
    Request(Box<Request>),
    /// `lua = <<EOF ... EOF` in a `live` block: a script that gensystray runs in a sandbox; what it
    /// returns is the output.
    Lua { script: String },
}

impl Command {
    /// A `request` or a `lua` script: it reaches the network, so it starts at most once every
    /// [`crate::request::MIN_INTERVAL_MS`].
    pub fn fetches(&self) -> bool {
        matches!(self, Self::Request(_) | Self::Lua { .. })
    }
}

/// `request { }`: an HTTP request whose answer becomes a live item's label. Every text is checked
/// at load ([`crate::request`]); the URL is checked again when it is sent, after `${NAME}` is
/// filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// `https://...`, or `http://` to this machine only; `${NAME}` takes an environment variable.
    pub url: String,
    pub method: Method,
    /// Header names and values, in order; a value may hold `${NAME}`.
    pub headers: Vec<(String, String)>,
    /// Sent with POST, PUT and PATCH; may hold `${NAME}`.
    pub body: Option<String>,
    /// `select { name = "path" }`: values picked from a JSON answer, by name, in order.
    pub select: Vec<(String, String)>,
    /// What the label shows: `{name}` is a selected value. `None`: the only selected value, or the
    /// answer's first line when nothing is selected.
    pub label: Option<String>,
}

/// The HTTP method of a [`Request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Method {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    /// Each method with its name in the config.
    pub const NAMES: [(&'static str, Self); 5] = [
        ("GET", Self::Get),
        ("POST", Self::Post),
        ("PUT", Self::Put),
        ("PATCH", Self::Patch),
        ("DELETE", Self::Delete),
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, m)| *m == self).map_or("GET", |&(n, _)| n)
    }

    /// A method by its name, in any case.
    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|&(_, m)| m)
    }

    /// The method sends a body.
    pub fn has_body(self) -> bool {
        matches!(self, Self::Post | Self::Put | Self::Patch)
    }
}

/// Polling interval of a live item, 100 ms to 24 h.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Interval(NonZeroU32);

impl Interval {
    pub const MIN_MS: u32 = 100;
    pub const MAX_MS: u32 = 24 * 60 * 60 * 1000;

    /// Clamps into the allowed range.
    pub fn from_ms_clamped(ms: u64) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "clamped to MAX_MS which fits in u32")]
        let v = ms.clamp(u64::from(Self::MIN_MS), u64::from(Self::MAX_MS)) as u32;
        Self(NonZeroU32::new(v).expect("MIN_MS is non-zero"))
    }

    pub fn ms(self) -> u32 {
        self.0.get()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub refresh: Interval,
    /// Kill a run that takes longer than this.
    pub timeout: Interval,
    /// The label's command; also a `request { }` or a `lua` script ([`Command::Request`],
    /// [`Command::Lua`]), which run in its place.
    pub update_label: Option<Command>,
    pub update_tray_icon: Option<Command>,
    pub update_tooltip: Option<Command>,
    /// Side-effect commands run on every tick.
    pub commands: Vec<Command>,
    pub on: Vec<OnBlock>,
    /// Signal fired with the shown text whenever it changes.
    pub signal: String,
    /// Show the first line of this file as the label, updated when the file changes (no polling).
    pub label_file: Option<String>,
    /// A file of measurements, one line each, newest last: the label is its last line, and the
    /// chart shows its last `points` lines. Read again when the file changes (no polling).
    pub data_file: Option<String>,
    /// Show the label next to the tray icon too.
    pub show_in_bar: bool,
    /// Run again when the menu opens (`refresh_on = ["open"]`). A wake from sleep always refreshes.
    pub refresh_on_open: bool,
    /// What a failed run (non-zero exit, crash, timeout) shows when no `on` block matches.
    pub on_error: OnError,
    /// A command that keeps running: each line it prints is a new label, as if `update_label` had
    /// printed it. When it ends, it starts again at the next `refresh`.
    pub stream: Option<Command>,
    /// The label's numbers over time, drawn as a chart.
    pub chart: Option<Chart>,
}

impl Live {
    /// The file the label comes from, if any, and whether it is read from its end (`data_file`).
    pub fn watched_file(&self) -> Option<(&str, bool)> {
        self.label_file.as_deref().map(|f| (f, false)).or_else(|| self.data_file.as_deref().map(|f| (f, true)))
    }
}

/// `chart { }` in a `live` block: the numbers of each new label are one sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    /// Samples kept and drawn, [`Chart::MIN_POINTS`] to [`Chart::MAX_POINTS`].
    pub points: u16,
    /// The chart's own clock: one sample, the newest value, every `sample`, so the samples are
    /// evenly spaced whatever the source does. `None`: one sample per new label.
    pub sample: Option<Interval>,
    pub style: ChartStyle,
    /// Bottom and top of the scale; `None` follows the samples.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Draw the chart as the tray icon.
    pub in_tray: bool,
    /// Draw the chart in the menu, under the item's label.
    pub in_menu: bool,
    /// Where the menu shows the item's label next to the chart.
    pub label: ChartLabel,
    /// Label the menu chart's axes with its scale and its time window.
    pub axes: bool,
    /// Titles of the menu chart's axes, such as `"time"` and `"°C"`.
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    /// One color per series (`[r, g, b]`), reused in turn; empty = as `scheme` says.
    pub colors: Vec<[u8; 3]>,
    /// The colors without `colors`.
    pub scheme: ColorScheme,
    pub span: Pos,
}

/// Where the menu shows a charted item's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartLabel {
    /// Its usual clickable entry, with the chart under it.
    #[default]
    Entry,
    /// As text above the chart, in one row that is not clickable.
    Above,
    /// As text below the chart, in one row that is not clickable.
    Below,
}

/// A chart's colors when it names none (`color = "native"` or `"palette"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorScheme {
    /// The native look in the tray, the palette in the menu.
    #[default]
    Auto,
    /// One color everywhere: the platform's (on macOS the menu bar's own color, which follows
    /// light and dark mode).
    Native,
    /// The built-in palette everywhere, one color per series.
    Palette,
}

impl Chart {
    pub const MIN_POINTS: u16 = 2;
    pub const MAX_POINTS: u16 = 1_000;
    pub const DEFAULT_POINTS: u16 = 60;
}

/// How a chart draws its samples. The first group draws them over time; meter, ring, pie and
/// donut draw only the newest sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartStyle {
    #[default]
    Line,
    /// A line that keeps each value until the next.
    Step,
    /// A line with the space under it filled.
    Area,
    /// The series filled on top of each other: their sum is the top.
    StackedArea,
    /// One bar per sample, the series side by side.
    Bars,
    /// One bar per sample, the series on top of each other.
    StackedBars,
    /// Two series around a middle line: the first above, the second below (download and upload).
    Mirror,
    /// One dot per sample.
    Dots,
    /// One row per series, one cell per sample; the higher the value, the stronger the cell.
    Heatmap,
    /// The newest value of each series as a level, side by side (CPU cores, battery, disk).
    Meter,
    /// The newest value of each series as a ring that fills clockwise, up to three rings.
    Ring,
    /// The newest values as shares of their sum.
    Pie,
    /// A pie with a hole.
    Donut,
}

impl ChartStyle {
    /// Each style with its name in the config.
    pub const NAMES: [(&'static str, Self); 13] = [
        ("line", Self::Line),
        ("step", Self::Step),
        ("area", Self::Area),
        ("stacked_area", Self::StackedArea),
        ("bars", Self::Bars),
        ("stacked_bars", Self::StackedBars),
        ("mirror", Self::Mirror),
        ("dots", Self::Dots),
        ("heatmap", Self::Heatmap),
        ("meter", Self::Meter),
        ("ring", Self::Ring),
        ("pie", Self::Pie),
        ("donut", Self::Donut),
    ];

    /// The style called `name` in the config.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(n, _)| *n == name).map(|&(_, style)| style)
    }

    /// The style's name in the config.
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, s)| *s == self).map_or("line", |&(n, _)| n)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnError {
    /// Keep the last good label.
    #[default]
    Keep,
    /// Show the failed run's output (v2 behaviour).
    Show,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Match {
    Exit(i32),
    Output(String),
    /// The run took longer than `timeout`.
    Timeout,
    /// Any failure: non-zero exit, crash, timeout, cannot start.
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OnBlock {
    pub matcher: Match,
    pub label: Option<String>,
    pub commands: Vec<Command>,
    pub emit: Option<Emit>,
    /// Desktop notification shown when the block fires.
    pub notify: Option<Template>,
    /// Tray icon while this block matches (a file path or a theme icon name).
    pub tray_icon: Option<String>,
    pub span: Pos,
}

/// A signal name. `global.` names reach every instance; others stay in their instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Signal(pub String);

impl Signal {
    pub fn is_global(&self) -> bool {
        self.0.starts_with("global.")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Emit {
    pub signal: Signal,
    /// `None` = a signal without payload.
    pub value: Option<Template>,
    pub span: Pos,
}

/// Glob recursion depth, 0 (top directory only) to 64.
pub const MAX_DEPTH: u8 = 64;

/// The entries of a list past its `show` number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rest {
    /// In one "More…" submenu.
    #[default]
    More,
    /// Not shown.
    Hide,
}

/// Items generated at runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct Populate {
    pub source: Source,
    pub sort: PopSort,
    /// At most this many entries (`show = N`); `None` shows them all.
    pub show: Option<NonZeroU32>,
    /// What happens to the entries past `show`.
    pub rest: Rest,
    pub label: Template,
    /// Click command. `None`: files and folders open with `open_with` / the platform opener; lines
    /// from a command or a file are shown disabled.
    pub command: Option<Command>,
    pub in_terminal: bool,
    /// Run a command source again when the menu opens.
    pub refresh_on_open: bool,
    pub span: Pos,
}

impl Populate {
    /// The glob part, if this is a glob source.
    pub fn glob(&self) -> Option<&GlobSource> {
        match &self.source {
            Source::Glob(g) => Some(g),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Glob(GlobSource),
    /// One entry per output line; `label<TAB>value` lines split.
    Command {
        command: Command,
        refresh: Option<Interval>,
        timeout: Interval,
    },
    /// One entry per line of a watched file.
    Lines {
        file: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlobSource {
    /// Raw pattern; `~` and relative paths are resolved by the runtime. Wildcards (`*`, `?`, `**`,
    /// `{a,b}`) may appear in any path part.
    pub pattern: String,
    pub kind: EntryKind,
    pub watch: bool,
    /// How deep `**` reaches.
    pub depth: u8,
    pub hierarchy: bool,
}

/// What a glob lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EntryKind {
    #[default]
    File,
    Dir,
    Any,
}

/// Order of populated entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopSort {
    /// Natural order by label.
    Name,
    /// Most recently modified first (globs only).
    Newest,
    Oldest,
    /// As produced (command output, file lines).
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchKind {
    Change,
    Create,
    Delete,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OnWatch {
    pub kind: WatchKind,
    pub command: Option<Command>,
    pub emit: Option<Emit>,
    /// Desktop notification shown when the block fires.
    pub notify: Option<Template>,
    pub span: Pos,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OnEmit {
    pub signal: Signal,
    pub command: Option<Command>,
    pub emit: Option<Emit>,
    /// Desktop notification shown when the block fires.
    pub notify: Option<Template>,
    pub span: Pos,
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The core loop: receive one input, give it to the core, run the effects. Nothing else.
//!
//! Besides that, the loop is the shell's clock: it notices a wake from sleep (wall time jumped past
//! monotonic time) and feeds [`Event::Woke`]. With `--backend log` it also reads commands on stdin
//! (`click A > B`, `open`, `wake`, `quit`) so the whole program can be driven headless.

use std::collections::BTreeMap;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};

use gensystray_config::Severity;
use gensystray_config::model::{Backend, Config};
use gensystray_core::{Effect, Env, Event, InstanceId, Millis, Program, RunId, State, TrayModel};
use gensystray_platform::Input;
use gensystray_platform::fs::{FsWatcher, list, read_text};
use gensystray_platform::notify::{append_history, notify};
use gensystray_platform::runner::Runner;
use gensystray_platform::tray::{Tray, find_action};

use crate::cli::{self, RunOpts};

/// Quiet period after a config-file event before it is re-read (editors write in bursts).
const CONFIG_DEBOUNCE: Duration = Duration::from_millis(150);
/// Wall time running ahead of monotonic time by this much between two loop turns means the machine
/// slept (monotonic clocks stop during sleep on Linux and macOS).
const WAKE_JUMP: Duration = Duration::from_secs(5);

/// Why a config cannot be used.
enum LoadError {
    /// The file is unreadable or invalid: one `file:line:col: message` line per error. The tray shows it.
    Config(String),
    /// `--instance` names no instance of a valid config.
    Instance(String),
}

impl LoadError {
    fn text(&self) -> &str {
        match self {
            LoadError::Config(s) | LoadError::Instance(s) => s,
        }
    }
}

/// Loads, validates and filters the config. Full diagnostics go to stderr; warnings come back as one
/// `file:line:col: message` line each, for the core to show.
fn load(file: &Path, instance: Option<&str>) -> Result<(Config, Vec<String>), LoadError> {
    let src = cli::read(file).map_err(LoadError::Config)?;
    let name = file.display().to_string();
    let (cfg, diags) = gensystray_config::load(&src);
    if !diags.is_empty() {
        eprintln!("{}", diags.render(&name, &src));
    }
    let line = |d: &gensystray_config::Diagnostic| {
        let (line, col, _) = gensystray_config::diag::locate(&src, d.span.start as usize);
        format!("{name}:{line}:{col}: {}", d.message)
    };
    let Some(mut cfg) = cfg else {
        let errors: Vec<String> = diags.iter().filter(|d| Severity::Error == d.severity).map(line).collect();
        return Err(LoadError::Config(if errors.is_empty() {
            format!("{name}: invalid config")
        } else {
            errors.join("\n")
        }));
    };
    if let Some(want) = instance {
        cli::select_instance(&mut cfg, want).map_err(LoadError::Instance)?;
    }
    let warnings = diags.iter().filter(|d| Severity::Warning == d.severity).map(line).collect();
    Ok((cfg, warnings))
}

fn env_for(file: &Path) -> Env {
    let abs = std::fs::canonicalize(file).or_else(|_| std::path::absolute(file)).unwrap_or_else(|_| file.to_path_buf());
    Env {
        home: std::env::var("HOME").ok().filter(|h| !h.is_empty()),
        config_dir: cli::config_dir(file).map(|d| d.to_string_lossy().into_owned()),
        opener: vec![if cfg!(target_os = "macos") { "open" } else { "xdg-open" }.to_owned()],
        config_file: Some(abs.to_string_lossy().into_owned()),
        // `open` fails for a type no application claims (`.cfg` often), so fall back to the
        // default text editor
        config_opener: if cfg!(target_os = "macos") {
            ["/bin/sh", "-c", r#"open "$1" 2>/dev/null || open -t "$1""#, "open"].map(str::to_owned).to_vec()
        } else {
            Vec::new()
        },
    }
}

/// First run: writes the starter config to the default path.
fn write_starter(file: &Path) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(file)?;
    std::io::Write::write_all(&mut f, gensystray_config::STARTER.as_bytes())
}

pub fn run(opts: RunOpts) -> ExitCode {
    if opts.starter && !opts.file.exists() {
        match write_starter(&opts.file) {
            Ok(()) => eprintln!("gensystray: created {}; edit it, changes apply on save", opts.file.display()),
            Err(e) => eprintln!("gensystray: cannot create {}: {e}", opts.file.display()),
        }
    }
    // off until a config loads: a config with an error may be the one that turns it off
    let update_check = Arc::new(AtomicBool::new(false));
    let (first, backend_cfg, popup) = match load(&opts.file, opts.instance.as_deref()) {
        Ok((cfg, warnings)) => {
            update_check.store(wants_update_check(&cfg), Ordering::Relaxed);
            let backend = cfg.instances.first().map(|i| i.tray.backend);
            let popup = cfg.instances.first().is_none_or(|i| i.tray.popup);
            (Event::ConfigReplaced { config: Box::new(cfg), warnings }, backend, popup)
        }
        Err(LoadError::Instance(e)) => {
            eprintln!("gensystray: {e}");
            return ExitCode::FAILURE;
        }
        Err(LoadError::Config(e)) if opts.no_reload => {
            eprintln!("gensystray: {e}");
            return ExitCode::FAILURE;
        }
        Err(LoadError::Config(e)) => {
            eprintln!("gensystray: the config does not load; showing the error in the tray and waiting for a fix");
            (Event::ConfigFailed(e), None, true)
        }
    };
    let backend = opts.backend.clone().unwrap_or_else(|| {
        match backend_cfg {
            Some(Backend::Sni) => "sni",
            Some(Backend::Xembed) => "xembed",
            _ => "auto",
        }
        .to_owned()
    });
    let (tx, rx) = mpsc::channel::<Input>();
    quit_on_signals(tx.clone());
    let log = backend == "log";
    if !log && std::env::var_os(crate::update::OPT_OUT).is_none() {
        crate::update::start(tx.clone(), Arc::clone(&update_check));
    }
    let ctx = Ctx {
        file: opts.file,
        instance: opts.instance,
        tx: tx.clone(),
        reload: !opts.no_reload,
        log,
        update_check,
        popup,
    };

    if log {
        read_stdin(tx);
        let mut tray = gensystray_platform::tray::LogTray::default();
        return core_loop(&mut tray, &rx, &ctx, first);
    }
    start_ui(&backend, tx, rx, ctx, first)
}

#[cfg(target_os = "macos")]
fn start_ui(backend: &str, tx: Sender<Input>, rx: Receiver<Input>, ctx: Ctx, first: Event) -> ExitCode {
    if !matches!(backend, "auto" | "macos") {
        eprintln!("gensystray: backend `{backend}` is not available on macOS; using the menu bar");
    }
    gensystray_platform::tray::macos::run(tx, move |mut tray| {
        let _ = core_loop(&mut *tray, &rx, &ctx, first);
    })
}

/// How long `auto` waits for a `StatusNotifierItem` host on X11 (panels often start after us).
#[cfg(target_os = "linux")]
const SNI_WAIT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const SNI_POLL: Duration = Duration::from_millis(250);

#[cfg(target_os = "linux")]
#[expect(clippy::needless_pass_by_value, reason = "same signature as macOS, which moves rx and ctx into the UI thread")]
fn start_ui(backend: &str, tx: Sender<Input>, rx: Receiver<Input>, ctx: Ctx, first: Event) -> ExitCode {
    use gensystray_platform::tray::{sni, xembed};
    let helper = match backend {
        "sni" => None,
        "xembed" => {
            let Some(h) = xembed::find_helper() else {
                eprintln!(
                    "gensystray: the XEmbed helper `{}` was not found beside gensystray or on PATH",
                    xembed::HELPER_NAME
                );
                return ExitCode::FAILURE;
            };
            Some(h)
        }
        "auto" => auto_backend(),
        other => {
            eprintln!("gensystray: unknown backend `{other}` (use auto, sni, xembed or log)");
            return ExitCode::from(2);
        }
    };
    match (helper, popup_helper(ctx.popup)) {
        (Some(h), _) => core_loop(&mut xembed::XembedTray::new(tx, h), &rx, &ctx, first),
        (None, Some(h)) => core_loop(&mut sni::SniTray::with_popup(tx, h), &rx, &ctx, first),
        (None, None) => core_loop(&mut sni::SniTray::new(tx), &rx, &ctx, first),
    }
}

/// The helper that draws gensystray's own menu for a `StatusNotifierItem` icon, if `popup` is on,
/// the helper is installed and it can open a menu here (not on GNOME's Wayland, which lacks the
/// layer-shell protocol); else `None`, and the desktop's menu shows (text only).
#[cfg(target_os = "linux")]
fn popup_helper(popup: bool) -> Option<PathBuf> {
    use gensystray_platform::tray::xembed;
    if !popup {
        return None;
    }
    let Some(helper) = xembed::find_helper() else {
        eprintln!("gensystray: `{}` was not found, so the desktop's menu shows, without charts", xembed::HELPER_NAME);
        return None;
    };
    if !xembed::popup_works(&helper) {
        eprintln!(
            "gensystray: gensystray's own menu cannot open on this desktop (on Wayland it needs gtk-layer-shell \
             and a compositor that supports it), so the desktop's menu shows, without charts"
        );
        return None;
    }
    Some(helper)
}

/// `backend = auto` on Linux: `Some(helper)` for `XEmbed`, `None` for SNI.
///
/// Wayland has no `XEmbed`, so SNI. On X11, wait up to [`SNI_WAIT`] for an SNI host; without one use
/// the `XEmbed` helper if it is installed, else SNI anyway (its icon appears once a host starts).
#[cfg(target_os = "linux")]
fn auto_backend() -> Option<PathBuf> {
    use gensystray_platform::tray::{sni, xembed};
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|w| !w.is_empty()) {
        return None;
    }
    let until = Instant::now() + SNI_WAIT;
    loop {
        if sni::host_available() {
            return None;
        }
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(SNI_POLL);
    }
    let helper = xembed::find_helper();
    if helper.is_none() {
        eprintln!(
            "gensystray: no StatusNotifierItem host is running and the XEmbed helper `{}` was not found; \
             the icon appears when a tray that supports StatusNotifierItem starts (KDE, waybar, XFCE). \
             Install gensystray-xembed for i3bar or polybar.",
            xembed::HELPER_NAME
        );
    }
    helper
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn start_ui(_: &str, _: Sender<Input>, _: Receiver<Input>, _: Ctx, _: Event) -> ExitCode {
    eprintln!("gensystray: this platform has no tray backend; try --backend log");
    ExitCode::FAILURE
}

/// SIGTERM (logout, `systemctl stop`, `kill`), SIGINT and SIGHUP become [`Input::Quit`], so the
/// loop stops the config's commands before gensystray exits, as the Exit entry does. Without this
/// the default action ends the process at once and its commands keep running.
fn quit_on_signals(tx: Sender<Input>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = match signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "gensystray: cannot handle quit signals ({e}); a signal ends gensystray without stopping its commands"
            );
            return;
        }
    };
    let spawned = std::thread::Builder::new().name("signals".into()).stack_size(64 * 1024).spawn(move || {
        for _ in signals.forever() {
            if tx.send(Input::Quit).is_err() {
                break;
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!(
            "gensystray: cannot handle quit signals ({e}); a signal ends gensystray without stopping its commands"
        );
    }
}

/// `--backend log`: one thread forwards stdin lines to the loop. End of input stops the thread only.
fn read_stdin(tx: Sender<Input>) {
    let spawned = std::thread::Builder::new().name("stdin".into()).stack_size(64 * 1024).spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Input::Stdin(line)).is_err() {
                break;
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("gensystray: cannot read commands from stdin: {e}");
    }
}

const STDIN_HELP: &str = "\
commands:
  click LABEL          click a menu entry; submenus with ` > `, e.g. click Notes > todo.md
  open                 report that every menu opens
  wake                 report a wake from sleep
  quit                 exit";

/// What a stdin command asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Click(Vec<&'a str>),
    Open,
    Wake,
    Quit,
    Help,
}

fn parse_command(line: &str) -> Command<'_> {
    let line = line.trim();
    let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    match word {
        "click" if !rest.trim().is_empty() => Command::Click(rest.split(" > ").map(str::trim).collect()),
        "open" => Command::Open,
        "wake" => Command::Wake,
        "quit" | "exit" => Command::Quit,
        _ => Command::Help,
    }
}

/// A short, one-line description of a program for the log.
fn summary(p: &Program) -> String {
    const MAX: usize = 100;
    let s = match p {
        Program::Exec(argv) => argv.join(" "),
        Program::Shell { script, .. } => script.replace('\n', "; "),
        Program::Script { interpreter, .. } => format!("#!{} script", interpreter.join(" ")),
    };
    if s.chars().count() > MAX { format!("{}…", s.chars().take(MAX).collect::<String>()) } else { s }
}

/// What the loop needs besides the channel.
pub struct Ctx {
    file: PathBuf,
    instance: Option<String>,
    tx: Sender<Input>,
    reload: bool,
    /// `--backend log`: print runs and notifications, take stdin commands.
    log: bool,
    /// Whether the update check may ask GitHub: any instance of the running config has `update_check`.
    update_check: Arc<AtomicBool>,
    /// `popup` of the config's first instance: gensystray's own menu on a `StatusNotifierItem` tray.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "only Linux has StatusNotifierItem trays"))]
    popup: bool,
}

/// `update_check` of the config: on while any instance has it.
fn wants_update_check(cfg: &Config) -> bool {
    cfg.instances.iter().any(|i| i.tray.update_check)
}

/// Notices a wake from sleep: between two loop turns, wall time advanced [`WAKE_JUMP`] more than
/// monotonic time.
struct WakeDetector {
    wall: SystemTime,
    mono: Instant,
}

impl WakeDetector {
    fn new() -> Self {
        Self { wall: SystemTime::now(), mono: Instant::now() }
    }

    fn woke(&mut self) -> bool {
        let (wall, mono) = (SystemTime::now(), Instant::now());
        let wall_step = wall.duration_since(self.wall).unwrap_or_default();
        let mono_step = mono.duration_since(self.mono);
        (self.wall, self.mono) = (wall, mono);
        wall_step >= mono_step + WAKE_JUMP
    }
}

/// Most time [`stop`] waits for the login environment of commands started just before the quit.
const STOP_WAIT: Duration = Duration::from_secs(6);

/// Ends the program cleanly: kills the runs that belong to the config (labels, sources, live
/// commands), and starts the commands still waiting for the login environment (a click just before
/// Quit), waiting for it at most [`STOP_WAIT`]; after that they start with gensystray's own
/// environment. Applications already started keep running.
fn stop(state: &mut State, runner: &mut Runner, rx: &Receiver<Input>) -> ExitCode {
    for e in state.shutdown() {
        if let Effect::Kill(run) = e {
            runner.kill(run);
        }
    }
    let until = Instant::now() + STOP_WAIT;
    while runner.has_waiting() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left) {
            Ok(Input::LoginEnv { shell, result }) => {
                runner.login_env_ready(&shell, result);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    runner.release_all();
    ExitCode::SUCCESS
}

fn core_loop(tray: &mut dyn Tray, rx: &Receiver<Input>, ctx: &Ctx, first: Event) -> ExitCode {
    let start = Instant::now();
    let millis =
        |at: Instant| Millis(u64::try_from(at.saturating_duration_since(start).as_millis()).unwrap_or(u64::MAX));
    let instant = |m: Millis| start + Duration::from_millis(m.0);

    let mut state = State::new(env_for(&ctx.file));
    let mut runner = Runner::new(ctx.tx.clone());
    let mut watcher = match FsWatcher::new(ctx.tx.clone()) {
        Ok(w) => Some(w),
        Err(e) => {
            eprintln!("gensystray: file watching is unavailable ({e}); config reload and watch blocks are off");
            None
        }
    };
    if let Some(w) = &mut watcher
        && ctx.reload
        && let Err(e) = w.watch_config(&ctx.file)
    {
        eprintln!("gensystray: cannot watch {}: {e}", ctx.file.display());
    }
    // the last model of each instance, for `click` on stdin
    let mut models: BTreeMap<InstanceId, Arc<TrayModel>> = BTreeMap::new();
    let mut config_due: Option<Instant> = None;
    let mut wake = WakeDetector::new();
    if let Event::ConfigReplaced { config, .. } = &first {
        runner.prepare(config);
    }
    let mut effects = state.on_event(millis(Instant::now()), first);

    // runs the runner holds for the login environment; the core hears of them before any deadline
    let mut held: Vec<RunId> = Vec::new();
    loop {
        for e in effects.drain(..) {
            match e {
                Effect::Spawn { run, cmd, capture, timeout_ms } => {
                    if ctx.log {
                        eprintln!("run #{}: {}", run.0, summary(&cmd.program));
                    }
                    if !runner.spawn(run, cmd, capture, timeout_ms) {
                        held.push(run);
                    }
                }
                Effect::Stream { run, cmd } => {
                    if ctx.log {
                        eprintln!("stream #{}: {}", run.0, summary(&cmd.program));
                    }
                    if !runner.stream(run, cmd) {
                        held.push(run);
                    }
                }
                Effect::Kill(run) => runner.kill(run),
                Effect::List { watch, root, depth, seq } => list(&ctx.tx, watch, seq, root, depth),
                Effect::Watch { watch, root, depth } => {
                    if let Some(w) = &mut watcher {
                        w.watch(watch, &root, depth);
                    }
                }
                Effect::Unwatch(watch) => {
                    if let Some(w) = &mut watcher {
                        w.unwatch(watch);
                    }
                }
                Effect::WatchFile { watch, path } => {
                    if let Some(w) = &mut watcher {
                        w.watch_file(watch, &path);
                    }
                }
                Effect::ReadFile { watch, path, seq, tail } => read_text(&ctx.tx, watch, seq, path, tail),
                Effect::Notify { title, body } => {
                    if ctx.log {
                        eprintln!("notify: {title} — {body}");
                    }
                    notify(&title, &body);
                }
                Effect::History { path, limit, entry } => {
                    if let Err(e) = append_history(Path::new(&path), limit, &entry) {
                        eprintln!("gensystray: history {path}: {e}");
                    }
                }
                Effect::Show { instance, model } => {
                    models.insert(instance, Arc::clone(&model));
                    tray.show(instance, model);
                }
                Effect::Remove(instance) => {
                    models.remove(&instance);
                    tray.remove(instance);
                }
                Effect::Quit => return stop(&mut state, &mut runner, rx),
                Effect::Log(msg) => eprintln!("gensystray: {msg}"),
            }
        }
        if !held.is_empty() {
            let now = millis(Instant::now());
            for run in std::mem::take(&mut held) {
                effects.extend(state.on_event(now, Event::ProcessWaiting { run }));
            }
            continue;
        }

        let due = [state.next_wakeup().map(instant), runner.next_deadline(), config_due].into_iter().flatten().min();
        let input = match due {
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let now = Instant::now();
        if wake.woke() {
            effects.extend(state.on_event(millis(now), Event::Woke));
        }
        match input {
            Ok(Input::Core(ev)) => {
                if let Event::ProcessExited { run, .. } = &ev {
                    runner.reaped(*run);
                }
                effects.extend(state.on_event(millis(now), ev));
            }
            Ok(Input::ConfigFileChanged) => config_due = Some(now + CONFIG_DEBOUNCE),
            Ok(Input::LoginEnv { shell, result }) => {
                for run in runner.login_env_ready(&shell, result) {
                    effects.extend(state.on_event(millis(now), Event::ProcessStarted { run }));
                }
            }
            Ok(Input::Stdin(line)) => match parse_command(&line) {
                Command::Click(path) => {
                    let found = models.iter().next().and_then(|(id, m)| Some((*id, find_action(&m.menu, &path)?)));
                    match found {
                        Some((instance, action)) => {
                            effects.extend(state.on_event(millis(now), Event::MenuActivated { instance, action }));
                        }
                        None => eprintln!("click: no menu entry `{}`", path.join(" > ")),
                    }
                }
                Command::Open => {
                    for instance in models.keys().copied().collect::<Vec<_>>() {
                        effects.extend(state.on_event(millis(now), Event::MenuOpened { instance }));
                    }
                }
                Command::Wake => effects.extend(state.on_event(millis(now), Event::Woke)),
                Command::Quit => return stop(&mut state, &mut runner, rx),
                Command::Help => eprintln!("{STDIN_HELP}"),
            },
            Ok(Input::Quit) => return stop(&mut state, &mut runner, rx),
            Err(RecvTimeoutError::Disconnected) => return ExitCode::SUCCESS,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // timers are checked on every turn: a busy channel must not starve them
        runner.expire(now);
        for run in runner.release_overdue(now) {
            effects.extend(state.on_event(millis(now), Event::ProcessStarted { run }));
        }
        if config_due.is_some_and(|d| d <= now) {
            config_due = None;
            // a symlinked config may point somewhere else now
            if let Some(w) = &mut watcher
                && let Err(e) = w.watch_config(&ctx.file)
            {
                eprintln!("gensystray: cannot watch {}: {e}", ctx.file.display());
            }
            let ev = match load(&ctx.file, ctx.instance.as_deref()) {
                Ok((config, warnings)) => {
                    eprintln!("gensystray: reloaded {}", ctx.file.display());
                    // only a config that loads moves relative paths to where the file is now
                    state.set_env(env_for(&ctx.file));
                    runner.prepare(&config);
                    ctx.update_check.store(wants_update_check(&config), Ordering::Relaxed);
                    Event::ConfigReplaced { config: Box::new(config), warnings }
                }
                Err(e) => Event::ConfigFailed(e.text().to_owned()),
            };
            effects.extend(state.on_event(millis(now), ev));
        }
        if state.next_wakeup().is_some_and(|m| m <= millis(now)) {
            effects.extend(state.on_event(millis(now), Event::Deadline));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stdin_commands() {
        assert_eq!(parse_command("click Notes > todo.md"), Command::Click(vec!["Notes", "todo.md"]));
        assert_eq!(parse_command("click  Deploy now "), Command::Click(vec!["Deploy now"]));
        assert_eq!(parse_command("open"), Command::Open);
        assert_eq!(parse_command(" wake"), Command::Wake);
        assert_eq!(parse_command("quit"), Command::Quit);
        assert_eq!(parse_command("click"), Command::Help);
        assert_eq!(parse_command("dance"), Command::Help);
    }

    #[test]
    fn summaries_are_one_short_line() {
        assert_eq!(summary(&Program::Exec(vec!["echo".into(), "hi".into()])), "echo hi");
        let long = Program::Shell { script: format!("a\n{}", "x".repeat(200)), posix: false };
        let s = summary(&long);
        assert!(s.starts_with("a; x") && s.ends_with('…') && s.chars().count() == 101, "{s}");
    }

    #[test]
    fn wall_clock_jump_is_a_wake() {
        let mut w = WakeDetector::new();
        assert!(!w.woke());
        w.wall = SystemTime::now().checked_sub(Duration::from_secs(60)).unwrap();
        assert!(w.woke());
        assert!(!w.woke());
    }

    /// Adversarial review, R1 and R7: `stop()` ends within [`STOP_WAIT`] while other inputs keep
    /// arriving and the login environment never does, and it still starts the waiting launch.
    #[test]
    fn stop_ends_in_time_and_starts_waiting_launches() {
        use gensystray_config::model::LoginEnv;
        use gensystray_core::{CommandSpec, Exit};

        // The runner reports on its own channel; `stop()` reads another one, so the login
        // environment never reaches it (a capture that never reports).
        let (runner_tx, runner_rx) = mpsc::channel();
        let mut runner = Runner::new(runner_tx);
        let spec = CommandSpec {
            program: Program::Exec(vec!["true".into()]),
            env: Vec::new(),
            path: Vec::new(),
            terminal: None,
            login_env: LoginEnv::Shell("/bin/sh".into()),
        };
        assert!(!runner.spawn(RunId(1), spec, false, None), "the launch waits for the login environment");
        let (tx, rx) = mpsc::channel();
        let flood = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until && tx.send(Input::Stdin("wake".into())).is_ok() {
                std::thread::yield_now();
            }
        });
        let mut state = State::new(Env::default());
        let began = Instant::now();
        let _ = stop(&mut state, &mut runner, &rx);
        let took = began.elapsed();
        drop(rx);
        flood.join().unwrap();
        assert!(took < STOP_WAIT + Duration::from_secs(2), "stop() took {took:?}, limit {STOP_WAIT:?}");
        let started = runner_rx.iter().find_map(|i| match i {
            Input::Core(Event::ProcessExited { run, exit, .. }) => Some((run, exit)),
            _ => None,
        });
        assert_eq!(started, Some((RunId(1), Exit::Code(0))));
    }
}

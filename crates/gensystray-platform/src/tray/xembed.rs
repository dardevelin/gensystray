// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `XEmbed` backend (i3bar, polybar, stalonetray, other `XEmbed` trays).
//!
//! The daemon never links GTK. Each instance gets one `gensystray-xembed` helper process, which
//! draws one `GtkStatusIcon`. Snapshots go to its stdin in the [`proto`] line format; clicks come
//! back on its stdout as `activate <generation> <idx>` lines and menu openings as `opened`
//! ([`Event::MenuActivated`], [`Event::MenuOpened`]).
//!
//! One supervisor thread per instance starts the helper, reads its stdout and reaps it. When a helper
//! dies, the supervisor reports it on stderr, waits (1 s, doubling up to 30 s; reset after a minute of
//! healthy run) and starts a new one with the last snapshot, so the icon comes back without waiting
//! for the next model change. A helper that cannot open the display ([`proto::EXIT_NO_DISPLAY`]:
//! the X server is gone, so the session is over) is not restarted: the supervisor sends
//! [`Input::Quit`], and gensystray stops its commands and exits, as v2 (a GTK program) did.
//!
//! The same supervisor runs the helper as `--popup` for the SNI backend ([`Helper`]): the menu of a
//! `StatusNotifierItem` icon, opened by `popup <x> <y>` requests sent after the snapshot.
//!
//! A second thread per instance writes snapshots. The core thread only stores the newest snapshot
//! and wakes the writer, so a helper that stops reading (stopped, or stuck in GTK) can never block
//! the core: snapshots queued behind a full pipe collapse into the newest one.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gensystray_core::{Event, Icon, InstanceId, TrayModel, proto};

use crate::Input;
use crate::icons::{self, Resolved};
use crate::tray::{ClickSink, Tray};

/// The helper's file name.
pub const HELPER_NAME: &str = "gensystray-xembed";

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const STABLE_RUN: Duration = Duration::from_secs(60);
const REAP_GRACE: Duration = Duration::from_millis(500);

/// Finds the helper: beside the running executable first, then on `PATH`.
pub fn find_helper() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(HELPER_NAME)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path).map(|d| d.join(HELPER_NAME)).collect::<Vec<_>>();
    beside.into_iter().chain(on_path).find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && 0 != m.permissions().mode() & 0o111)
}

/// State shared by the core thread and one supervisor thread.
#[derive(Default)]
struct Link {
    /// The running helper's stdin; `None` while no helper runs.
    stdin: Option<ChildStdin>,
    /// The running helper, so that `remove` can kill a helper that ignores EOF.
    child: Option<Child>,
    /// The last snapshot, sent again to a restarted helper.
    last: Option<String>,
    /// `last` has not been written to the current helper yet.
    dirty: bool,
    /// Lines to write after the snapshot (popup requests), oldest first.
    pending: Vec<String>,
    /// Changes whenever a helper starts or stops, so the writer never puts back a stale pipe.
    epoch: u64,
    removed: bool,
}

#[derive(Default)]
pub(crate) struct Shared {
    link: Mutex<Link>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Link> {
        // a poisoned lock only means a panic elsewhere; the data stays usable
        self.link.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `line` for the helper, after the newest snapshot. Dropped when no helper runs: a
    /// popup request is for now, not for a helper that starts later.
    pub(crate) fn send(&self, line: String) {
        {
            let mut link = self.lock();
            if link.removed || link.child.is_none() {
                return;
            }
            link.pending.push(line);
        }
        self.wake.notify_all();
    }
}

/// Writes the newest snapshot whenever it changes, outside the lock. A write error means the helper
/// is dying; the supervisor restarts it and marks the snapshot dirty again.
fn write_loop(shared: &Shared) {
    loop {
        let (mut pipe, text, epoch) = {
            let link = shared.lock();
            let mut link = shared
                .wake
                .wait_while(link, |l| !(l.removed || (l.dirty || !l.pending.is_empty()) && l.stdin.is_some()))
                .unwrap_or_else(PoisonError::into_inner);
            if link.removed {
                return;
            }
            let Some(pipe) = link.stdin.take() else { continue };
            let mut text = if link.dirty { link.last.clone().unwrap_or_default() } else { String::new() };
            link.dirty = false;
            for line in link.pending.drain(..) {
                text.push_str(&line);
            }
            (pipe, text, link.epoch)
        };
        let ok = pipe.write_all(text.as_bytes()).and_then(|()| pipe.flush()).is_ok();
        let mut link = shared.lock();
        // put the pipe back only if it still belongs to the running helper
        if ok && link.epoch == epoch && !link.removed && link.stdin.is_none() {
            link.stdin = Some(pipe);
        }
    }
}

struct Supervisor {
    helper: PathBuf,
    args: &'static [&'static str],
    instance: InstanceId,
    clicks: ClickSink,
    shared: Arc<Shared>,
}

impl Supervisor {
    fn run(self) {
        let mut backoff = Duration::ZERO;
        loop {
            let started = Instant::now();
            let why = match self.run_once() {
                Ok(None) => return,
                Ok(Some(Ended::NoDisplay)) => {
                    eprintln!(
                        "gensystray: tray {}: the X display is gone (the xembed helper cannot open it); exiting",
                        self.instance.0
                    );
                    // the receiver is gone only while the program shuts down
                    let _ = self.clicks.send(Input::Quit);
                    return;
                }
                Ok(Some(Ended::Other(status))) => format!("exited ({status})"),
                Err(e) => format!("cannot start {} ({e})", self.helper.display()),
            };
            if started.elapsed() >= STABLE_RUN {
                backoff = Duration::ZERO;
            }
            backoff = (backoff * 2).clamp(BACKOFF_MIN, BACKOFF_MAX);
            eprintln!("gensystray: tray {}: xembed helper {why}; restart in {} s", self.instance.0, backoff.as_secs());
            let link = self.shared.lock();
            let (link, _) = self
                .shared
                .wake
                .wait_timeout_while(link, backoff, |l| !l.removed)
                .unwrap_or_else(PoisonError::into_inner);
            if link.removed {
                return;
            }
        }
    }

    /// Runs one helper until its stdout closes. `Ok(None)` when it stopped because of `remove`.
    fn run_once(&self) -> std::io::Result<Option<Ended>> {
        let mut child = Command::new(&self.helper)
            .args(self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("stdout not piped"))?;
        {
            let mut link = self.shared.lock();
            if link.removed {
                drop(child.stdin.take());
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            link.stdin = child.stdin.take();
            link.child = Some(child);
            link.epoch += 1;
            link.dirty = link.last.is_some();
            link.pending.clear();
        }
        self.shared.wake.notify_all();
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let ev = match proto::decode_helper(&line) {
                Some(proto::HelperMsg::Activate(action)) => Event::MenuActivated { instance: self.instance, action },
                Some(proto::HelperMsg::Opened) => Event::MenuOpened { instance: self.instance },
                None => continue,
            };
            // the receiver is gone only while the program shuts down
            let _ = self.clicks.send(Input::Core(ev));
        }
        let (child, removed) = {
            let mut link = self.shared.lock();
            link.stdin = None;
            link.epoch += 1;
            (link.child.take(), link.removed)
        };
        let ended = match child {
            Some(mut c) => match c.wait() {
                Ok(s) if s.code() == Some(i32::from(proto::EXIT_NO_DISPLAY)) => Ended::NoDisplay,
                Ok(s) => Ended::Other(s.to_string()),
                Err(e) => Ended::Other(e.to_string()),
            },
            None => Ended::Other("killed".to_owned()),
        };
        Ok((!removed).then_some(ended))
    }
}

/// How a helper ended on its own.
enum Ended {
    /// It could not open the display.
    NoDisplay,
    /// Any other end, described for the log.
    Other(String),
}

/// One helper process for one instance: the shared state, its supervisor and writer threads.
pub(crate) struct Helper {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Helper {
    /// Starts the supervisor of `helper` run with `args`, for `instance`. No process starts until
    /// the first snapshot, which [`Helper::show`] gives.
    pub(crate) fn start(
        helper: PathBuf,
        args: &'static [&'static str],
        instance: InstanceId,
        clicks: ClickSink,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let sup = Supervisor { helper, args, instance, clicks, shared: Arc::clone(&shared) };
        let thread = std::thread::Builder::new()
            .name(format!("xembed-{}", instance.0))
            .stack_size(128 * 1024)
            .spawn(move || sup.run())?;
        let w = Arc::clone(&shared);
        let writer = match std::thread::Builder::new()
            .name(format!("xembed-w-{}", instance.0))
            .stack_size(64 * 1024)
            .spawn(move || write_loop(&w))
        {
            Ok(h) => h,
            Err(e) => {
                shared.lock().removed = true;
                shared.wake.notify_all();
                let _ = thread.join();
                return Err(e);
            }
        };
        Ok(Self { shared, thread, writer })
    }

    /// Sends `model` (the newest snapshot wins; a restarted helper gets it again).
    pub(crate) fn show(&self, model: &TrayModel) {
        let text = snapshot(model);
        {
            let mut link = self.shared.lock();
            link.last = Some(text);
            link.dirty = true;
        }
        self.shared.wake.notify_all();
    }

    /// The link to the helper, for [`Shared::send`] from another thread.
    pub(crate) fn link(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// Closes stdin (the helper exits on EOF), waits briefly, kills it if needed, and joins.
    pub(crate) fn stop(self) {
        {
            let mut link = self.shared.lock();
            link.removed = true;
            link.stdin = None;
        }
        self.shared.wake.notify_all();
        let deadline = Instant::now() + REAP_GRACE;
        while !self.thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if !self.thread.is_finished()
            && let Some(c) = self.shared.lock().child.as_mut()
        {
            let _ = c.kill();
        }
        let _ = self.thread.join();
        // the kill above also ends a write blocked on a helper that stopped reading
        let _ = self.writer.join();
    }
}

/// `XEmbed` tray backend: one `gensystray-xembed` helper per instance.
pub struct XembedTray {
    clicks: ClickSink,
    helper: PathBuf,
    slots: HashMap<InstanceId, Helper>,
}

impl std::fmt::Debug for XembedTray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XembedTray")
            .field("helper", &self.helper)
            .field("instances", &self.slots.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl XembedTray {
    /// Creates the backend; `helper` is the path of `gensystray-xembed` (see [`find_helper`]).
    /// No process starts until the first [`Tray::show`].
    pub fn new(clicks: ClickSink, helper: PathBuf) -> Self {
        Self { clicks, helper, slots: HashMap::new() }
    }
}

/// How long [`popup_works`] waits for the helper's answer.
const PROBE_WAIT: Duration = Duration::from_secs(5);

/// Asks the helper (`--popup-probe`) whether it can open a menu of its own on this desktop: on X11
/// always; on Wayland when `gtk-layer-shell` is installed and the compositor supports it (KDE,
/// sway, Hyprland; not GNOME).
pub fn popup_works(helper: &Path) -> bool {
    let Ok(mut child) = Command::new(helper)
        .arg("--popup-probe")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let until = Instant::now() + PROBE_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// The daemon resolves the icon, so the helper never searches data directories.
fn snapshot(model: &TrayModel) -> String {
    let icon = match icons::resolve(&model.icon) {
        Resolved::File(p) => Icon::File(p.to_string_lossy().into_owned()),
        Resolved::Theme(n) => Icon::Theme(n),
        Resolved::Image(img) => Icon::Image(img),
    };
    if icon == model.icon {
        return proto::encode(model);
    }
    proto::encode(&TrayModel { icon, ..model.clone() })
}

impl Tray for XembedTray {
    fn show(&mut self, instance: InstanceId, model: Arc<TrayModel>) {
        if !self.slots.contains_key(&instance) {
            match Helper::start(self.helper.clone(), &[], instance, self.clicks.clone()) {
                Ok(s) => {
                    self.slots.insert(instance, s);
                }
                Err(e) => {
                    eprintln!("gensystray: tray {}: cannot start xembed supervisor thread: {e}", instance.0);
                    return;
                }
            }
        }
        if let Some(slot) = self.slots.get(&instance) {
            slot.show(&model);
        }
    }

    fn remove(&mut self, instance: InstanceId) {
        if let Some(s) = self.slots.remove(&instance) {
            s.stop();
        }
    }
}

impl Drop for XembedTray {
    fn drop(&mut self) {
        for (_, s) in self.slots.drain() {
            s.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_sends_resolved_theme_icons_unchanged() {
        let m = TrayModel {
            id: "x".into(),
            title: "T".into(),
            icon: Icon::Theme("battery".into()),
            tooltip: None,
            bar_text: None,
            menu: Vec::new(),
        };
        assert!(snapshot(&m).contains("icon theme battery\n"));
    }

    #[test]
    fn snapshot_resolves_missing_files_to_the_error_icon() {
        let m = TrayModel {
            id: "x".into(),
            title: "T".into(),
            icon: Icon::File("/nonexistent/a.png".into()),
            tooltip: None,
            bar_text: None,
            menu: Vec::new(),
        };
        assert!(!snapshot(&m).contains("/nonexistent/a.png"));
    }

    #[test]
    fn a_helper_that_stops_reading_never_blocks_show() {
        use gensystray_core::MenuNode;
        let dir = std::env::temp_dir().join(format!("gst-xembed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let helper = dir.join("stuck-helper");
        std::fs::write(&helper, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut tray = XembedTray::new(tx, helper);
        // each snapshot is ~100 KiB, more than a pipe buffer
        let menu: Vec<MenuNode> = (0..1000).map(|i| MenuNode::Label(format!("{i:0>100}"))).collect();
        let started = Instant::now();
        for n in 0..50 {
            let m = TrayModel {
                id: "x".into(),
                title: format!("T{n}"),
                icon: Icon::Default,
                tooltip: None,
                bar_text: None,
                menu: menu.clone(),
            };
            tray.show(InstanceId(1), Arc::new(m));
        }
        assert!(started.elapsed() < Duration::from_secs(2), "show blocked: {:?}", started.elapsed());
        let started = Instant::now();
        tray.remove(InstanceId(1));
        assert!(started.elapsed() < Duration::from_secs(3), "remove blocked: {:?}", started.elapsed());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Seventh review, finding 6: a helper that cannot open the display (the X server is gone)
    /// makes gensystray quit instead of being restarted forever; any other end is restarted.
    #[test]
    fn a_helper_without_a_display_quits_instead_of_restarting() {
        let dir = std::env::temp_dir().join(format!("gst-xembed-nodisplay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let starts = dir.join("starts");
        let helper = dir.join("no-display-helper");
        // the first start crashes as GTK does when the X server goes away, the next has no display
        let script = format!(
            "#!/bin/sh\necho x >> '{s}'\n[ \"$(wc -l < '{s}')\" -gt 1 ] && exit {code}\nexit 1\n",
            s = starts.display(),
            code = proto::EXIT_NO_DISPLAY
        );
        std::fs::write(&helper, script).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut tray = XembedTray::new(tx, helper);
        let m = TrayModel {
            id: "x".into(),
            title: "T".into(),
            icon: Icon::Default,
            tooltip: None,
            bar_text: None,
            menu: Vec::new(),
        };
        tray.show(InstanceId(1), Arc::new(m));
        let quit = loop {
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Input::Quit) => break true,
                Ok(_) => {}
                Err(_) => break false,
            }
        };
        std::thread::sleep(Duration::from_millis(1_500));
        let count = std::fs::read_to_string(&starts).map_or(0, |t| t.lines().count());
        tray.remove(InstanceId(1));
        std::fs::remove_dir_all(dir).unwrap();
        assert!(quit, "no Input::Quit after the helper lost its display");
        assert_eq!(count, 2, "the helper was started {count} times: once, restarted once, then not again");
    }
}

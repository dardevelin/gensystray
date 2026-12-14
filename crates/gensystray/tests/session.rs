// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The end of a session ends gensystray (seventh review, finding 6): when the X display or the
//! session bus goes away, the daemon stops its commands and exits, as v2 (a GTK program) did,
//! instead of running headless and starting a second copy at the next login.
//!
//! It also holds a check found with a real KDE Plasma tray: a `StatusNotifierItem` start that fails
//! (the watcher's name is taken but its object is not there yet, early in a Plasma login) is
//! retried without ending gensystray.
//!
//! Linux only, and ignored by default: they need Xvfb, `dbus-daemon` and (for `XEmbed`) the
//! `gensystray-xembed` helper beside the test binary's `gensystray`; the retry test also needs
//! `python3` with `gi` (`PyGObject`) for a stub watcher. In the container:
//! `cargo build -p gensystray-xembed && cargo test -p gensystray --test session -- --ignored`.

#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a failed setup step should fail the test loudly")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gensystray-session-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Waits for `child` to exit, at most `limit`; `None` when it still runs.
fn exited_within(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let until = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A config whose live command appends a line to `ticks` every second.
fn ticking(dir: &Path, ticks: &Path) -> PathBuf {
    let cfg = dir.join("g.cfg");
    std::fs::write(
        &cfg,
        format!(
            r#"tray {{ login_env = false }} item "Tick" {{ live {{ refresh = "1s" command = "echo t >> '{}'" }} }}"#,
            ticks.display()
        ),
    )
    .unwrap();
    cfg
}

fn lines(p: &Path) -> usize {
    std::fs::read_to_string(p).map_or(0, |t| t.lines().count())
}

/// Starts gensystray on `cfg` with `backend` and the given environment.
fn daemon(cfg: &Path, dir: &Path, backend: &str, env: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gensystray"));
    cmd.args(["--backend", backend, "--no-reload", "--config"])
        .arg(cfg)
        .env("HOME", dir)
        .env("GENSYSTRAY_NO_UPDATE_CHECK", "1")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.spawn().unwrap()
}

/// After the session resource went away: `daemon` exits in time and its live command stops.
fn assert_ends(mut daemon: Child, ticks: &Path, limit: Duration, what: &str) {
    let ended = exited_within(&mut daemon, limit);
    let at_end = lines(ticks);
    std::thread::sleep(Duration::from_secs(3));
    let later = lines(ticks);
    if ended.is_none() {
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
    assert!(
        ended.is_some(),
        "{} s after {what} gensystray still runs, and its live command ran {} more times in the last 3 s",
        limit.as_secs(),
        later - at_end
    );
    assert_eq!(later, at_end, "the live command kept running after gensystray exited");
}

#[test]
#[ignore = "needs Xvfb and the gensystray-xembed helper: see the module docs"]
fn the_daemon_ends_when_the_x_display_goes_away() {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_gensystray"));
    let helper = exe.with_file_name("gensystray-xembed");
    assert!(helper.exists(), "build the helper first: cargo build -p gensystray-xembed ({})", helper.display());
    let dir = scratch("display");
    let ticks = dir.join("ticks");
    let cfg = ticking(&dir, &ticks);
    let display = ":97";
    let mut xvfb = Command::new("Xvfb")
        .args([display, "-screen", "0", "320x200x24", "-nolisten", "tcp"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let mut d = daemon(&cfg, &dir, "xembed", &[("DISPLAY", display)]);
    std::thread::sleep(Duration::from_secs(4));
    assert!(d.try_wait().unwrap().is_none(), "control: gensystray runs while the display exists");
    assert!(lines(&ticks) > 0, "control: the live command runs while the display exists");
    // the session ends: the X server goes away
    let _ = xvfb.kill();
    let _ = xvfb.wait();
    assert_ends(d, &ticks, Duration::from_secs(15), "the X server went away");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "needs dbus-daemon: see the module docs"]
fn the_daemon_ends_when_the_session_bus_goes_away() {
    let dir = scratch("bus");
    let ticks = dir.join("ticks");
    let cfg = ticking(&dir, &ticks);
    let address = format!("unix:path={}", dir.join("bus").display());
    let mut bus = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--address", &address])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let mut d = daemon(&cfg, &dir, "sni", &[("DBUS_SESSION_BUS_ADDRESS", &address), ("DISPLAY", "")]);
    std::thread::sleep(Duration::from_secs(4));
    assert!(d.try_wait().unwrap().is_none(), "control: gensystray runs while the bus exists");
    assert!(lines(&ticks) > 0, "control: the live command runs while the bus exists");
    // the session ends: the bus goes away
    let _ = bus.kill();
    let _ = bus.wait();
    assert_ends(d, &ticks, Duration::from_secs(20), "the session bus went away");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Found with a real Plasma tray (desktop tests, `debug/rust/desktop.sh kde`): kded owned
/// `org.kde.StatusNotifierWatcher` before its object existed, the first start failed with
/// `UnknownObject`, and the retry thread overflowed its 64 KiB stack and aborted gensystray.
#[test]
#[ignore = "needs dbus-daemon and python3-gi: see the module docs"]
fn a_failed_status_notifier_start_is_retried_without_ending_the_daemon() {
    let dir = scratch("retry");
    let ticks = dir.join("ticks");
    let cfg = ticking(&dir, &ticks);
    let address = format!("unix:path={}", dir.join("bus").display());
    let mut bus = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--address", &address])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    // the watcher's name, without the object: registering with it fails
    let mut stub = Command::new("python3")
        .args([
            "-c",
            "from gi.repository import Gio, GLib\n\
             Gio.bus_own_name(Gio.BusType.SESSION, 'org.kde.StatusNotifierWatcher', 0, None, None, None)\n\
             GLib.MainLoop().run()",
        ])
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let mut d = daemon(&cfg, &dir, "sni", &[("DBUS_SESSION_BUS_ADDRESS", &address), ("DISPLAY", "")]);
    // the first retry comes after 1 s, the second after 2 s more
    let ended = exited_within(&mut d, Duration::from_secs(5));
    let ticked = lines(&ticks);
    let _ = d.kill();
    let _ = d.wait();
    let _ = stub.kill();
    let _ = stub.wait();
    let _ = bus.kill();
    let _ = bus.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ended.is_none(), "gensystray ended while it retried its StatusNotifierItem: {ended:?}");
    assert!(ticked > 0, "the live command ran while the tray retried");
}

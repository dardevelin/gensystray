// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Quit signals: SIGTERM (logout, `systemctl stop`, `kill`) stops the config's commands before
//! gensystray exits, as the Exit entry does (seventh review, finding 1).

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gensystray-signals-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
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

/// SIGTERM (systemd stop, logout, `pkill`) is a quit like any other: the commands that
/// belong to the config stop with gensystray. The live command here is a canary: it writes a
/// marker two seconds after it starts, unless it is stopped.
#[test]
fn sigterm_stops_running_live_commands() {
    let dir = scratch("sigterm");
    let marker = dir.join("finished");
    let cfg = dir.join("g.cfg");
    std::fs::write(
        &cfg,
        format!(
            r#"tray {{ login_env = false }} item "Sync" {{ live {{ refresh = "1h" command = "sleep 2; touch '{}'" }} }}"#,
            marker.display()
        ),
    )
    .expect("config");
    let mut child = Command::new(env!("CARGO_BIN_EXE_gensystray"))
        .args(["--backend", "log", "--no-reload", "--config"])
        .arg(&cfg)
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("gensystray starts");
    std::thread::sleep(Duration::from_millis(700));
    let term = Command::new("kill").args(["-TERM", &child.id().to_string()]).status().expect("kill runs");
    assert!(term.success(), "SIGTERM was sent");
    let ended = exited_within(&mut child, Duration::from_secs(8));
    if ended.is_none() {
        let _ = child.kill();
    }
    std::thread::sleep(Duration::from_millis(2_500));
    let survived = marker.exists();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ended.is_some(), "gensystray did not end after SIGTERM");
    assert!(!survived, "the live command kept running after gensystray got SIGTERM");
}

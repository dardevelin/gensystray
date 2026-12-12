// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! End-to-end checks of the new-user barriers (docs/rewrite/ux-fixes.md), through the real binary
//! with the log backend: the config is a temporary file, menu clicks come from stdin, and the menu
//! tree and command output are read from stdout and stderr.

#![expect(clippy::unwrap_used, reason = "a failed setup step should fail the test loudly")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gensystray-ux-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the tray on `cfg`, sends each stdin line after a pause, and returns stdout + stderr.
fn run(dir: &Path, cfg: &str, lines: &[&str]) -> String {
    run_with(dir, cfg, lines, &["--no-reload"])
}

fn run_with(dir: &Path, cfg: &str, lines: &[&str], extra: &[&str]) -> String {
    run_env(dir, cfg, lines, extra, &[])
}

/// Like [`run_with`], without the listed environment variables; the output ends with the exit status.
fn run_env(dir: &Path, cfg: &str, lines: &[&str], extra: &[&str], unset: &[&str]) -> String {
    let path = dir.join("g.cfg");
    std::fs::write(&path, cfg).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gensystray"))
        .args(["--backend", "log"])
        .args(extra)
        .arg("--config")
        .arg(&path)
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !unset.contains(&k.as_str())))
        .env("HOME", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        std::thread::sleep(Duration::from_millis(700));
        let _ = writeln!(stdin, "{line}");
    }
    std::thread::sleep(Duration::from_millis(700));
    let _ = writeln!(stdin, "quit");
    let out = child.wait_with_output().unwrap();
    format!(
        "{}{}\n[exit: {:?}]",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
        out.status.code()
    )
}

#[test]
fn barrier_2_and_7_folders_are_listed_and_open_with_a_rule() {
    let dir = scratch("folders");
    for d in ["p/alpha", "p/beta"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("p/readme.txt"), "").unwrap();
    let out = run(
        &dir,
        r#"tray { open_with { "*/" = ["echo", "OPENED"] } }
           section "P" { populate { pattern = "~/p/*" type = "dir" } }"#,
        &["click P > alpha"],
    );
    assert!(out.contains("    alpha\n    beta\n"), "{out}");
    assert!(!out.contains("readme.txt"), "{out}");
    assert!(out.contains(&format!("OPENED {}", dir.join("p/alpha").display())), "{out}");
}

#[test]
fn barrier_1_command_output_becomes_clickable_items() {
    let dir = scratch("lines");
    let out = run(
        &dir,
        r#"section "L" { populate { command = "printf 'web\tA1\ndb\tB2\n'" item { command = ["echo", "picked {value}"] } } }"#,
        &["click L > db"],
    );
    assert!(out.contains("    web\n    db\n"), "{out}");
    assert!(out.contains("picked B2"), "{out}");
}

#[test]
fn barrier_3_a_broken_config_shows_an_error_tray() {
    let dir = scratch("broken");
    // with reload on, the tray waits for the file to be fixed instead of exiting
    let out = run_with(&dir, "item \"A\" {\n  command = \"a\"\n", &[], &[]);
    assert!(out.contains("⚠ Config error"), "{out}");
    assert!(out.contains("Open config file"), "{out}");
}

#[test]
fn barrier_10_warnings_are_listed_in_the_menu() {
    let dir = scratch("warn");
    let out = run(&dir, r#"item "A" { comand = "a" }"#, &[]);
    assert!(out.contains("config warning"), "{out}");
    assert!(out.contains("did you mean `command`"), "{out}");
}

#[test]
fn barrier_4_a_failed_refresh_keeps_the_last_good_label() {
    let dir = scratch("keep");
    let counter = dir.join("n");
    let cfg = format!(
        r#"item "Net" {{ live {{
            refresh = "1h"  refresh_on = ["open"]
            update_label = "n=$(cat '{c}' 2>/dev/null || echo 0); echo $((n+1)) > '{c}'; [ $n -eq 0 ] && echo good || {{ echo 'no route' >&2; exit 3; }}"
        }} }}"#,
        c = counter.display()
    );
    let out = run(&dir, &cfg, &["open"]);
    assert!(out.contains("  good\n"), "{out}");
    assert!(out.contains("live item `Net` (update_label): exited with 3: no route"), "{out}");
    let last_tree = out.rsplit("[tray").next().unwrap();
    assert!(last_tree.contains("good"), "the last menu still shows `good`: {out}");
}

#[test]
fn live_fix_a_a_background_job_does_not_freeze_the_label() {
    let dir = scratch("bg");
    let out = run(&dir, r#"item "Bg" { live { refresh = "1h" update_label = "sleep 30 & echo started" } }"#, &[]);
    assert!(out.contains("  started\n"), "{out}");
}

/// Issue #1: v2 crashed when a live command changed a watched folder.
#[test]
fn issue_1_a_live_command_that_changes_a_watched_folder_does_not_crash() {
    let dir = scratch("issue1");
    let ports = dir.join("ports");
    std::fs::create_dir_all(&ports).unwrap();
    let script = dir.join("scan.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nd='{}'\nrm -f \"$d\"/*.kill\nn=$(date +%N | cut -c1-3)\ntouch \"$d/p$n.kill\" \"$d/q$n.kill\"\necho \"$n listening\"\n",
            ports.display()
        ),
    )
    .unwrap();
    Command::new("chmod").arg("+x").arg(&script).status().unwrap();
    let cfg = format!(
        r#"instance "port-kill" {{
             tray {{ icon = "dialog-information" tooltip = "Port Kill" }}
             section "Listening" {{
               expanded = true
               item "Scan" {{ live {{ refresh = "1s" update_label = "{script}" }} }}
               populate {{ pattern = "{ports}/*.kill" watch = true item {{ label = "{{filename}}" command = "echo {{filename}}" }} }}
             }}
           }}"#,
        script = script.display(),
        ports = ports.display()
    );
    let out = run(&dir, &cfg, &["open", "open", "open", "open", "open", "open"]);
    assert!(out.contains(".kill"), "watched entries appear: {out}");
    assert!(out.contains("listening"), "the live label updates: {out}");
    assert!(out.ends_with("[exit: Some(0)]"), "no crash, clean exit: {out}");
}

/// Issue #2: `~` in a command, launched without `$SHELL` (as `open` does on macOS).
#[test]
fn issue_2_tilde_commands_work_without_shell_set() {
    let dir = scratch("issue2");
    std::fs::create_dir_all(dir.join(".config/gensystray")).unwrap();
    let script = dir.join(".config/gensystray/port-scan.sh");
    std::fs::write(&script, "#!/bin/sh\necho scanned-ok\n").unwrap();
    Command::new("chmod").arg("+x").arg(&script).status().unwrap();
    let out = run_env(
        &dir,
        r#"item "Test" { live { refresh = "5s" update_label = "~/.config/gensystray/port-scan.sh" } }"#,
        &[],
        &["--no-reload"],
        &["SHELL"],
    );
    assert!(out.contains("  scanned-ok\n"), "{out}");
}

/// Review finding B: an application started from the menu keeps running, and can still write to
/// stderr, after gensystray exits.
#[test]
fn review_b_an_application_started_from_the_menu_outlives_gensystray() {
    let dir = scratch("survive");
    let done = dir.join("survived");
    let cfg =
        format!(r#"item "Launch" {{ command = "sleep 1.5; echo still-writing >&2; echo ok > '{}'" }}"#, done.display());
    // the click comes 700 ms after start and `quit` 700 ms later, before the command wakes up
    let out = run(&dir, &cfg, &["click Launch"]);
    assert!(out.ends_with("[exit: Some(0)]"), "{out}");
    assert!(out.contains("still-writing"), "{out}");
    assert_eq!(std::fs::read_to_string(&done).unwrap_or_default(), "ok\n", "{out}");
}

/// Review finding C: reading the config and the watched files must not count as a change; on Linux
/// it reloaded the config every 150 ms.
#[test]
fn review_c_reads_do_not_reload_the_config() {
    let dir = scratch("noloop");
    std::fs::write(dir.join("label.txt"), "from-file\n").unwrap();
    std::fs::write(dir.join("lines.txt"), "one\ntwo\n").unwrap();
    let cfg = r#"item "F" { live { label_file = "label.txt" } }
        section "L" { populate { from = "lines" file = "lines.txt" } }"#;
    let out = run_with(&dir, cfg, &["open", "open"], &[]);
    assert!(out.contains("from-file"), "{out}");
    // the run lasts about 2 s; the bug reloaded every 150 ms. One reload is allowed: macOS FSEvents
    // can report the config's own creation, written just before the start, after the watch began.
    assert!(out.matches("reloaded").count() <= 1, "{out}");
}

/// Runs the tray with `env` added; each step waits its milliseconds, then sends its line.
fn run_timed(dir: &Path, cfg: &str, steps: &[(u64, &str)], env: &[(&str, &Path)]) -> String {
    let path = dir.join("g.cfg");
    std::fs::write(&path, cfg).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gensystray"))
        .args(["--backend", "log", "--no-reload", "--config"])
        .arg(&path)
        .env("HOME", dir)
        .envs(env.iter().map(|(k, v)| (*k, *v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (ms, line) in steps {
        std::thread::sleep(Duration::from_millis(*ms));
        let _ = writeln!(stdin, "{line}");
    }
    let out = child.wait_with_output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Second review, finding 1: a click right before Quit, while the login environment is still being
/// read, still starts its command.
#[test]
fn review2_a_click_just_before_quit_still_runs() {
    let dir = scratch("clickquit");
    let shell = dir.join("slowsh");
    std::fs::write(&shell, "#!/bin/sh\nsleep 1\nwhile [ \"$1\" != -c ]; do shift; done; shift\neval \"$1\"\n").unwrap();
    Command::new("chmod").arg("+x").arg(&shell).status().unwrap();
    let done = dir.join("ran");
    let cfg = format!(r#"item "Run" {{ command = "echo ok > '{}'" }}"#, done.display());
    let out = run_timed(&dir, &cfg, &[(300, "click Run"), (20, "quit")], &[("SHELL", &shell)]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(std::fs::read_to_string(&done).unwrap_or_default(), "ok\n", "{out}");
}

/// Second review, finding 2: Quit stops a live item's running command (it belongs to the config).
#[test]
fn review2_quit_stops_running_live_commands() {
    let dir = scratch("quitkill");
    let marker = dir.join("finished");
    let cfg = format!(
        r#"tray {{ login_env = false }} item "Sync" {{ live {{ refresh = "1h" command = "sleep 1; touch '{}'" }} }}"#,
        marker.display()
    );
    let out = run_timed(&dir, &cfg, &[(400, "quit")], &[]);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!marker.exists(), "the live command kept running after Quit: {out}");
}

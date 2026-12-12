// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The environment of the user's login shell.
//!
//! A tray started by the desktop, launchd or systemd does not read the shell profile, so `PATH`
//! lacks `~/.local/bin`, Homebrew, cargo, nvm and friends, and commands need full paths. As editors
//! do, gensystray asks the login shell once, at startup, for its environment:
//! `$SHELL -l -i -c '<print the environment between markers>'`, with no terminal, stdin closed and a
//! time limit. Output before and after the markers (greetings, warnings) is ignored. If the shell
//! fails, hangs or prints nothing usable, commands get gensystray's own environment, as before.

use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the shell may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// How long the output is still read after the shell exited.
const AFTER_EXIT: Duration = Duration::from_millis(500);
/// Most output kept from the shell.
const MAX_OUTPUT: usize = 1 << 20;

/// Variables that describe the capturing shell itself, not the user's setup.
const VOLATILE: &[&str] = &["PWD", "OLDPWD", "SHLVL", "_", "PS1", "PS2", "PROMPT", "RPROMPT", "TERM"];

/// Runs `shell` as an interactive login shell and returns its environment.
///
/// # Errors
/// A message for the log: the shell could not start, timed out, failed, or printed no environment.
pub fn capture(shell: &str, timeout: Duration) -> Result<Vec<(OsString, OsString)>, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let marker = format!("__gensystray_env_{}_{nanos}__", std::process::id());
    let script = format!("printf '%s' '{marker}'; /usr/bin/env -0; printf '%s' '{marker}'");
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot start {shell}: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let (done, eof) = std::sync::mpsc::channel::<()>();
    let buf = Arc::new(Mutex::new(Vec::new()));
    let into = Arc::clone(&buf);
    std::thread::Builder::new()
        .name("login-env-read".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut b = into.lock().unwrap_or_else(PoisonError::into_inner);
                        if b.len() < MAX_OUTPUT {
                            b.extend_from_slice(&chunk[..n]);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            drop(done);
        })
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                // the whole group: an rc file may have started background jobs
                if let Some(pid) = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap_or(0)) {
                    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                }
                let _ = child.wait();
                return Err(format!("{shell} took longer than {} s", timeout.as_secs()));
            }
        }
    };
    // A job the profile started in the background can keep stdout open after the shell exits: wait
    // for the end of the output only briefly. The markers tell whether everything arrived.
    let _ = eof.recv_timeout(AFTER_EXIT);
    let out = std::mem::take(&mut *buf.lock().unwrap_or_else(PoisonError::into_inner));
    let env = parse(&out, marker.as_bytes()).ok_or_else(|| format!("{shell} printed no environment ({status})"))?;
    Ok(env)
}

/// The `KEY=value` entries between the two markers, without [`VOLATILE`] ones.
fn parse(out: &[u8], marker: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let start = find(out, marker)? + marker.len();
    let len = find(&out[start..], marker)?;
    let body = &out[start..start + len];
    let env: Vec<(OsString, OsString)> = body
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|&b| b == b'=')?;
            let (k, v) = (&entry[..eq], &entry[eq + 1..]);
            let name_ok = !k.is_empty() && k.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_');
            (name_ok && !VOLATILE.iter().any(|x| x.as_bytes() == k))
                .then(|| (OsString::from_vec(k.to_vec()), OsString::from_vec(v.to_vec())))
        })
        .collect();
    env.iter().any(|(k, _)| k == "PATH").then_some(env)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_shell(name: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gst-login-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        // skips the flags up to `-c`, like a shell would read them, then runs the profile and the command
        std::fs::write(&p, format!("#!/bin/sh\nwhile [ \"$1\" != -c ]; do shift; done; shift\n{body}\neval \"$1\"\n"))
            .unwrap();
        Command::new("chmod").arg("+x").arg(&p).status().unwrap();
        p
    }

    #[test]
    fn reads_the_profile_environment_and_ignores_noise() {
        let sh = fake_shell(
            "profile",
            "echo 'Welcome back!'\nPATH=\"/from/profile:$PATH\"; GST_FROM_RC='a b=c'; export PATH GST_FROM_RC",
        );
        let env = capture(sh.to_str().unwrap(), TIMEOUT).unwrap();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.to_string_lossy().into_owned());
        assert!(get("PATH").unwrap().starts_with("/from/profile:"));
        assert_eq!(get("GST_FROM_RC").as_deref(), Some("a b=c"));
        assert_eq!(get("SHLVL"), None, "volatile variables are dropped");
    }

    #[test]
    fn a_hanging_profile_times_out() {
        let sh = fake_shell("hang", "sleep 30");
        let t = Instant::now();
        let err = capture(sh.to_str().unwrap(), Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("took longer"), "{err}");
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_background_job_holding_stdout_does_not_delay_the_capture() {
        let sh = fake_shell("bg", "sleep 30 &");
        let t = Instant::now();
        let env = capture(sh.to_str().unwrap(), TIMEOUT).unwrap();
        assert!(env.iter().any(|(k, _)| k == "PATH"));
        assert!(t.elapsed() < Duration::from_secs(3), "took {:?}", t.elapsed());
    }

    #[test]
    fn a_missing_shell_is_an_error_not_a_panic() {
        // the message depends on how the system reports it: a start error, or a child that exits 127
        assert!(capture("/nonexistent/shell", TIMEOUT).is_err());
    }

    #[test]
    fn parses_only_between_the_markers() {
        let out = b"noise PATH=/bad\0M\0PATH=/good\0X=1\0SHLVL=2\0Mtrailing";
        let env = parse(out, b"M").unwrap();
        assert_eq!(
            env,
            [(OsString::from("PATH"), OsString::from("/good")), (OsString::from("X"), OsString::from("1"))]
        );
    }
}

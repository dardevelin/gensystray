// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Desktop notifications and the click history file.
//!
//! Notifications use the platform's own tool with plain argv (no shell, no script text built from
//! user data): `notify-send` on Linux (any freedesktop notification server), `osascript` with the
//! title and body passed as `argv` items on macOS.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Shows a notification; failures are logged, never fatal.
pub fn notify(title: &str, body: &str) {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("osascript");
        c.args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
        ]);
        c.args([title, body]);
        c
    } else {
        let mut c = Command::new("notify-send");
        c.args(notify_send_args(title, body));
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            let _ = std::thread::Builder::new().stack_size(32 * 1024).spawn(move || child.wait());
        }
        Err(e) => eprintln!("gensystray: cannot show a notification ({e}); is notify-send installed?"),
    }
}

/// `notify-send`'s arguments. The summary is plain text in the freedesktop spec; the body is
/// markup for servers with `body-markup`, so it is escaped and shows as written.
fn notify_send_args(title: &str, body: &str) -> [String; 4] {
    ["--app-name=gensystray".into(), "--".into(), title.into(), markup_text(body)]
}

/// `s` as text in markup (the SNI tooltip's HTML, a notification body): `& < > " '` escaped.
pub(crate) fn markup_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a Unix time (UTC; civil-from-days, no time-zone database needed).
pub fn iso8601(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Appends `<timestamp>\t<entry>` and trims the file to the last `limit` lines (0 = no limit).
pub fn append_history(path: &Path, limit: u32, entry: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = format!("{}\t{}\n", iso8601(now), entry.replace('\n', " "));
    OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())?;
    if limit > 0 {
        let text = fs::read_to_string(path)?;
        let lines: Vec<&str> = text.lines().collect();
        let keep = limit as usize;
        if lines.len() > keep {
            replace_file(path, &(lines[lines.len() - keep..].join("\n") + "\n"))?;
        }
    }
    Ok(())
}

/// Replaces the contents of `path` atomically: writes a new, private temporary file beside it (never
/// an existing file, never through a symlink) and renames it over `path`. A symlinked `path` keeps
/// its link: the file it points to is replaced. The file keeps its permission bits (a new file gets
/// 0600), so a private config stays private.
///
/// # Errors
/// The I/O error of the write or the rename; the temporary file is removed.
pub fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.gensystray-{}.tmp", std::process::id()));
    // only a file this call created is ever removed
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let keep = fs::metadata(&target).ok().map(|m| fs::Permissions::from_mode(m.permissions().mode() & 0o7777));
    let res = f
        .write_all(text.as_bytes())
        .and_then(|()| keep.map_or(Ok(()), |p| f.set_permissions(p)))
        .and_then(|()| fs::rename(&tmp, &target));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod review_tests {
    use super::*;

    /// The 2026-12-15 review: freedesktop notification servers with `body-markup` (GNOME, KDE,
    /// dunst, mako) read the body as markup, and it can hold a file name or a command's output.
    #[test]
    fn a_notification_body_is_text_not_markup() {
        assert_eq!(markup_text("<a href='x'>a&b</a>\"\n"), "&lt;a href=&#39;x&#39;&gt;a&amp;b&lt;/a&gt;&quot;\n");
        assert_eq!(
            notify_send_args("T <b>", "<i>x</i>"),
            ["--app-name=gensystray", "--", "T <b>", "&lt;i&gt;x&lt;/i&gt;"]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seventh review, finding 10: replacing a private file keeps it private.
    #[test]
    fn replacing_a_file_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("gst-replace-mode-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("gensystray.cfg");
        fs::write(&file, "tray { env { TOKEN = \"secret\" } }\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        replace_file(&file, "tray { }\n").unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(format!("{mode:o}"), "600", "a private file became readable by others");
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn trimming_never_touches_a_neighbour_file_and_keeps_a_symlink() {
        let dir = std::env::temp_dir().join(format!("gst-hist-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // v3.0.0-alpha.1 wrote the trimmed history to `history.tmp` beside it
        fs::write(dir.join("history.tmp"), "precious").unwrap();
        fs::write(dir.join("real.log"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("real.log"), dir.join("history.log")).unwrap();
        for i in 0..4 {
            append_history(&dir.join("history.log"), 2, &format!("item{i}")).unwrap();
        }
        assert_eq!(fs::read_to_string(dir.join("history.tmp")).unwrap(), "precious");
        assert!(fs::symlink_metadata(dir.join("history.log")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(dir.join("real.log")).unwrap().lines().count(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_taken_temporary_name_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("gst-replace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("h.log");
        fs::write(&target, "old").unwrap();
        let taken = dir.join(format!(".h.log.gensystray-{}.tmp", std::process::id()));
        fs::write(&taken, "not ours").unwrap();
        assert!(replace_file(&target, "new").is_err());
        assert_eq!(fs::read_to_string(&taken).unwrap(), "not ours");
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn history_keeps_the_last_lines() {
        let p = std::env::temp_dir().join(format!("gst-hist-{}/h.log", std::process::id()));
        for i in 0..5 {
            append_history(&p, 3, &format!("item{i}")).unwrap();
        }
        let t = fs::read_to_string(&p).unwrap();
        let tail: Vec<&str> = t.lines().map(|l| l.split('\t').nth(1).unwrap()).collect();
        assert_eq!(tail, ["item2", "item3", "item4"]);
        fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }
}

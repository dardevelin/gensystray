// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The update check's I/O. Once a day it asks GitHub for gensystray's releases with `curl` (on
//! macOS and nearly every Linux system), keeps the versions it found in a cache file so a restart
//! does not ask again, and tells the core what it found ([`Event::UpdateChecked`]). The choice of
//! version is the core's ([`gensystray_core::update::newer`]).
//!
//! It runs while any instance has `update_check` on (the default), and only after a config has
//! loaded. `--backend log` and `GENSYSTRAY_NO_UPDATE_CHECK` (set to any value) turn it off.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gensystray_core::Event;
use gensystray_core::update::{Update, Version, newer};
use gensystray_platform::Input;
use serde::Deserialize;

const RELEASES_API: &str = "https://api.github.com/repos/dardevelin/gensystray/releases?per_page=30";
/// Between two checks.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// After start, when the cache is older than a day: not during the rush of a login.
const FIRST_DELAY: Duration = Duration::from_secs(60);
/// The longest sleep. The thread then looks at the wall clock again, so a check that falls due
/// while the computer sleeps runs soon after it wakes (a sleeping thread's timer may not count
/// the time the computer was suspended).
const NAP: Duration = Duration::from_secs(60 * 60);
/// The most of the answer accepted; 30 releases with their notes are far less.
const MAX_ANSWER: u64 = 4 << 20;
/// The most of the cache file read; it holds 30 versions at most.
const MAX_CACHE: u64 = 64 << 10;
/// The environment variable that turns the check off.
pub const OPT_OUT: &str = "GENSYSTRAY_NO_UPDATE_CHECK";
/// The AUR package of the pre-releases (`packaging/arch/aur.sh`).
const AUR_PACKAGE: &str = "gensystray-alpha";

/// Starts the check on its own thread. `enabled` follows the config (any instance's
/// `update_check`, off until a config loads); while it is off, no request is made and nothing is
/// reported.
pub fn start(tx: Sender<Input>, enabled: Arc<AtomicBool>) {
    let Some(current) = Version::parse(env!("CARGO_PKG_VERSION")) else { return };
    let Some(cache) = cache_file() else { return };
    let exe = std::env::current_exe().and_then(fs::canonicalize).ok();
    let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
        let report = |releases: &[Version]| {
            if enabled.load(Ordering::Relaxed) {
                let update = newer(&current, releases)
                    .map(|version| Update { version, how: how(Path::new("/"), exe.as_deref()) });
                let _ = tx.send(Input::Core(Event::UpdateChecked(update)));
            }
        };
        let now = SystemTime::now();
        let mut due = match read_cache(&cache) {
            Some((checked, releases)) => {
                report(&releases);
                checked + DAY
            }
            None => now,
        };
        due = due.max(now + FIRST_DELAY);
        let mut failed_before = false;
        loop {
            let now = SystemTime::now();
            // a clock set back would otherwise put the next check far away
            due = due.min(now + DAY);
            if let Ok(left) = due.duration_since(now)
                && !left.is_zero()
            {
                std::thread::sleep(left.min(NAP));
                continue;
            }
            due = now + DAY;
            if !enabled.load(Ordering::Relaxed) {
                continue;
            }
            match fetch() {
                Ok(releases) => {
                    failed_before = false;
                    if let Err(e) = write_cache(&cache, now, &releases) {
                        eprintln!("gensystray: update check: cannot write {}: {e}", cache.display());
                    }
                    report(&releases);
                }
                // said once: a machine that is offline would otherwise log it every day
                Err(e) if !failed_before => {
                    failed_before = true;
                    eprintln!("gensystray: update check failed ({e}); trying again in a day");
                }
                Err(_) => {}
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("gensystray: cannot start the update check: {e}");
    }
}

/// curl of the system: `/usr/bin/curl` (macOS always has it), else the first on `PATH` (NixOS).
fn curl() -> &'static str {
    ["/usr/bin/curl", "/bin/curl"].into_iter().find(|c| Path::new(c).is_file()).unwrap_or("curl")
}

/// The released versions, from GitHub's releases listing.
fn fetch() -> Result<Vec<Version>, String> {
    let mut child = Command::new(curl())
        // -q (first) skips ~/.curlrc; no -L: the API answers this URL without a redirect
        .args(["-q", "-fsS", "--proto", "=https", "--connect-timeout", "10", "--max-time", "30"])
        .args(["--max-filesize", &MAX_ANSWER.to_string()])
        .args(["-H", "Accept: application/vnd.github+json", "-A"])
        .arg(format!("gensystray/{}", env!("CARGO_PKG_VERSION")))
        .arg(RELEASES_API)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    let answer = read_answer(&mut child);
    if answer.is_err() {
        let _ = child.kill();
    }
    // always reaped, so no exited curl is left behind
    let status = child.wait().map_err(|e| e.to_string())?;
    let (body, err) = answer?;
    if !status.success() {
        return Err(format!("curl: {}", err.trim()));
    }
    releases(&body, cfg!(target_os = "macos"))
}

/// curl's output and the start of its error text. An answer longer than [`MAX_ANSWER`] is an
/// error, never cut short.
fn read_answer(child: &mut Child) -> Result<(Vec<u8>, String), String> {
    let mut body = Vec::new();
    if let Some(out) = child.stdout.take() {
        out.take(MAX_ANSWER + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    }
    if body.len() as u64 > MAX_ANSWER {
        return Err(format!("the answer is longer than {} MiB", MAX_ANSWER >> 20));
    }
    let mut err = Vec::new();
    if let Some(e) = child.stderr.take() {
        let _ = e.take(4096).read_to_end(&mut err);
    }
    Ok((body, String::from_utf8_lossy(&err).into_owned()))
}

/// One entry of GitHub's releases listing; other fields are ignored.
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// The versions of the published releases in a releases listing. Only a tag in its canonical
/// form names a version ([`Version::from_tag`]). With `macos_app`, only releases that carry the
/// macOS app count: it is attached after the Linux packages, so a release is not offered to a Mac
/// before the app exists.
fn releases(body: &[u8], macos_app: bool) -> Result<Vec<Version>, String> {
    let list: Vec<Release> =
        serde_json::from_slice(body).map_err(|e| format!("the answer is not a releases listing ({e})"))?;
    if list.is_empty() {
        return Err("the answer lists no releases".into());
    }
    Ok(list
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let v = Version::from_tag(&r.tag_name)?;
            let app = format!("GenSysTray-{v}-macos.zip");
            (!macos_app || r.assets.iter().any(|a| a.name == app)).then_some(v)
        })
        .collect())
}

/// How this installation upgrades: the running program `exe` came from a Homebrew cask (macOS)
/// or the AUR package (Arch). `root` is `/` except in tests.
fn how(root: &Path, exe: Option<&Path>) -> Option<String> {
    let exe = exe?;
    if cfg!(target_os = "macos") {
        // a cask installs the app (into /Applications unless told otherwise) and keeps its
        // record in the Caskroom
        if !exe.ancestors().any(|a| a.file_name().is_some_and(|n| n == "GenSysTray.app")) {
            return None;
        }
        return ["opt/homebrew/Caskroom", "usr/local/Caskroom"].iter().find_map(|room| {
            ["gensystray@alpha", "gensystray"]
                .iter()
                .find(|cask| root.join(room).join(cask).is_dir())
                .map(|cask| format!("brew upgrade --cask {cask}"))
        });
    }
    if exe != root.join("usr/bin/gensystray") {
        return None;
    }
    // pacman keeps one folder per installed package: `<name>-<version>-<release>`
    let prefix = format!("{AUR_PACKAGE}-");
    let installed = fs::read_dir(root.join("var/lib/pacman/local")).ok()?.flatten().any(|e| {
        e.file_name()
            .to_str()
            .and_then(|n| n.strip_prefix(&prefix))
            .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
    });
    installed.then(|| format!("update the AUR package {AUR_PACKAGE} (yay -Syu or paru -Syu)"))
}

/// `~/Library/Caches/com.dbrasdasilva.gensystray/releases` on macOS, else
/// `$XDG_CACHE_HOME/gensystray/releases` or `~/.cache/gensystray/releases`.
fn cache_file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    let dir = if cfg!(target_os = "macos") {
        home?.join("Library/Caches/com.dbrasdasilva.gensystray")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|d| Path::new(d).is_absolute())
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".cache")))?
            .join("gensystray")
    };
    Some(dir.join("releases"))
}

/// `checked <unix seconds>`, then one version per line.
fn format_cache(checked: SystemTime, releases: &[Version]) -> String {
    let secs = checked.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut s = format!("checked {secs}\n");
    for v in releases {
        s.push_str(&v.to_string());
        s.push('\n');
    }
    s
}

/// The cache, when all of it is valid: complete lines, a time not in the future, and versions in
/// the form [`format_cache`] writes them.
fn parse_cache(s: &str) -> Option<(SystemTime, Vec<Version>)> {
    if !s.ends_with('\n') {
        return None;
    }
    let mut lines = s.lines();
    let secs: u64 = lines.next()?.strip_prefix("checked ")?.parse().ok()?;
    let checked = UNIX_EPOCH.checked_add(Duration::from_secs(secs))?;
    // a time in the future (a clock set back) counts as stale
    if checked > SystemTime::now() {
        return None;
    }
    let releases = lines.map(|l| Version::parse(l).filter(|v| v.to_string() == l)).collect::<Option<Vec<_>>>()?;
    Some((checked, releases))
}

/// Reads only a regular file (not a link, a FIFO or a device) of at most [`MAX_CACHE`] bytes.
fn read_cache(file: &Path) -> Option<(SystemTime, Vec<Version>)> {
    if !fs::symlink_metadata(file).ok()?.is_file() {
        return None;
    }
    let f = File::open(file).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut s = String::new();
    f.take(MAX_CACHE + 1).read_to_string(&mut s).ok()?;
    if s.len() as u64 > MAX_CACHE {
        return None;
    }
    parse_cache(&s)
}

/// Writes the cache in a private folder (0700): a new temporary file (0600, never an existing file
/// or a link) renamed over the cache file, so a link put there is replaced, not followed.
fn write_cache(file: &Path, checked: SystemTime, releases: &[Version]) -> io::Result<()> {
    let dir = file.parent().ok_or_else(|| io::Error::other("the cache file has no folder"))?;
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(io::Error::other(format!("{} is not a folder", dir.display())));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let tmp = dir.join(format!(".releases.{}.tmp", std::process::id()));
    // one left by an earlier process with the same id; a link is removed, not followed
    let _ = fs::remove_file(&tmp);
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let res = f.write_all(format_cache(checked, releases).as_bytes()).and_then(|()| fs::rename(&tmp, file));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gst-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_cache_reads_back_what_was_written() {
        let at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let releases = [v("3.0.0-alpha.4"), v("2.6.0")];
        let text = format_cache(at, &releases);
        assert_eq!(text, "checked 1700000000\n3.0.0-alpha.4\n2.6.0\n");
        assert_eq!(parse_cache(&text), Some((at, releases.to_vec())));
        for bad in [
            "",
            "checked x\n",
            "3.0.0\n",
            "checked 99999999999999999999\n",
            "checked 1700000000\n3.0.0-alpha.1",
            "checked 1700000000\nv3.0.0\n",
            "checked 1700000000\n3.01.0\n",
            "checked 1700000000\n3.0.0 rm -rf\n",
        ] {
            assert_eq!(parse_cache(bad), None, "{bad:?}");
        }
        let future = SystemTime::now() + DAY;
        assert_eq!(parse_cache(&format_cache(future, &[])), None, "a time in the future is stale");
    }

    #[test]
    fn the_cache_is_private_and_never_followed_through_a_link() {
        let dir = temp("cache");
        let file = dir.join("gensystray/releases");
        let at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        write_cache(&file, at, &[v("3.0.0")]).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(format!("{:o}", mode(file.parent().unwrap())), "700");
        assert_eq!(format!("{:o}", mode(&file)), "600");
        assert_eq!(read_cache(&file), Some((at, vec![v("3.0.0")])));

        // a link in its place: not read, and replaced on the next write; its target is untouched
        let other = dir.join("other");
        fs::write(&other, "keep\n").unwrap();
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&other, &file).unwrap();
        assert_eq!(read_cache(&file), None);
        write_cache(&file, at, &[v("3.0.1")]).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep\n");
        assert!(fs::symlink_metadata(&file).unwrap().is_file());

        // too large: not read
        fs::write(&file, format!("checked 1700000000\n{}", "3.0.0\n".repeat(20_000))).unwrap();
        assert_eq!(read_cache(&file), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_listing_gives_the_canonical_tags_of_published_releases() {
        let body = br#"[
          {"tag_name": "v3.0.0-alpha.5", "draft": true, "assets": []},
          {"tag_name": "v3.0.0-alpha.4", "prerelease": true, "body": "\"tag_name\": \"v9.9.9\"",
           "assets": [{"name": "GenSysTray-3.0.0-alpha.4-macos.zip"}, {"name": "x.tar.gz"}]},
          {"tag_name": "v3.0.0-alpha.3", "assets": [{"name": "gensystray-3.0.0-alpha.3-x86_64-linux.tar.gz"}]},
          {"tag_name": "v3.01.0", "assets": [{"name": "GenSysTray-3.1.0-macos.zip"}]},
          {"tag_name": "nightly"}
        ]"#;
        assert_eq!(releases(body, false), Ok(vec![v("3.0.0-alpha.4"), v("3.0.0-alpha.3")]));
        assert_eq!(releases(body, true), Ok(vec![v("3.0.0-alpha.4")]), "a Mac waits for the app");
        // an answer cut short, another document, or no releases: an error, never a guess
        for bad in [&body[..body.len() - 2], br#"{"message": "Not Found"}"#, b"[]", b""] {
            assert!(releases(bad, false).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }

    /// The real listing: `cargo test -p gensystray --bin gensystray -- --ignored fetch`.
    #[test]
    #[ignore = "asks GitHub over the network"]
    fn fetch_reads_the_real_releases_listing() {
        let releases = fetch().unwrap();
        assert!(releases.contains(&v("3.0.0-alpha.4")), "{releases:?}");
    }

    #[test]
    fn the_running_program_names_its_upgrade_command() {
        let root = temp("how");
        let macos = cfg!(target_os = "macos");
        let app = root.join("Applications/GenSysTray.app/Contents/MacOS/gensystray");
        let usr = root.join("usr/bin/gensystray");
        let elsewhere = root.join("home/me/.cargo/bin/gensystray");
        let installed = if macos { &app } else { &usr };
        assert_eq!(how(&root, Some(installed)), None, "nothing installed");
        fs::create_dir_all(root.join("opt/homebrew/Caskroom/gensystray@alpha/3.0.0-alpha.4")).unwrap();
        // the v3 package from the release page and a similar name are not the AUR package
        for other in ["gensystray-3.0.0alpha4-1", "gensystray-alphabet-1.0-1"] {
            fs::create_dir_all(root.join("var/lib/pacman/local").join(other)).unwrap();
        }
        let brew = "brew upgrade --cask gensystray@alpha".to_owned();
        assert_eq!(how(&root, Some(installed)), macos.then(|| brew.clone()));
        fs::create_dir_all(root.join("var/lib/pacman/local/gensystray-alpha-3.0.0alpha4-1")).unwrap();
        let aur = "update the AUR package gensystray-alpha (yay -Syu or paru -Syu)".to_owned();
        assert_eq!(how(&root, Some(installed)), Some(if macos { brew } else { aur }));
        // another copy than the installed one, or no known path: no command
        assert_eq!(how(&root, Some(&elsewhere)), None);
        assert_eq!(how(&root, None), None);
        fs::remove_dir_all(&root).unwrap();
    }
}

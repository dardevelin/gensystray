// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! File-system endpoints: directory listing for glob populate, and watching (globs + the config file).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use gensystray_core::glob::Entry;
use gensystray_core::{Event, FsKind, WatchId};
use notify::event::{AccessKind, AccessMode, ModifyKind, RenameMode};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::Input;

/// Most entries one listing returns; protects against a pattern over a huge tree.
pub const MAX_ENTRIES: usize = 10_000;

/// Lists `root` to `depth` on a short-lived thread and reports [`Event::DirListed`].
pub fn list(tx: &Sender<Input>, watch: WatchId, seq: u64, root: String, depth: u8) {
    let tx = tx.clone();
    let spawned = std::thread::Builder::new().name("list".into()).stack_size(256 * 1024).spawn(move || {
        let result = walk(Path::new(&root), depth);
        let _ = tx.send(Input::Core(Event::DirListed { watch, seq, result }));
    });
    if let Err(e) = spawned {
        eprintln!("gensystray: cannot start a listing thread: {e}");
    }
}

/// Walks a tree. Directories are listed too (`is_dir`); symlinked directories are skipped (v2 rule);
/// symlinked files are listed. `mtime` is in seconds since the Unix epoch, 0 if unknown.
pub fn walk(root: &Path, depth: u8) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, String, u8)> = vec![(root.to_path_buf(), String::new(), 0)];
    let mut first = true;
    while let Some((dir, prefix, level)) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if first => return Err(format!("{}: {e}", root.display())),
            Err(_) => continue,
        };
        first = false;
        for ent in rd.flatten() {
            let Ok(ft) = ent.file_type() else { continue };
            let name = ent.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            // follows symlinks: a symlinked file reports its target's time
            let meta = fs::metadata(ent.path()).ok();
            let is_dir = if ft.is_symlink() {
                if meta.as_ref().is_some_and(fs::Metadata::is_dir) {
                    continue;
                }
                false
            } else {
                ft.is_dir()
            };
            if is_dir && level < depth {
                stack.push((ent.path(), rel.clone(), level + 1));
            }
            let mtime = meta.and_then(|m| m.modified().ok()).map_or(0, epoch_secs);
            out.push(Entry { rel, is_dir, mtime });
            if out.len() >= MAX_ENTRIES {
                eprintln!("gensystray: {} has more than {MAX_ENTRIES} entries; the list is cut", root.display());
                return Ok(out);
            }
        }
    }
    Ok(out)
}

fn epoch_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Largest text [`read_text`] reports; the rest of the file is ignored.
pub const MAX_TEXT: u64 = 64 * 1024;

/// Reads a file (at most [`MAX_TEXT`] bytes, invalid UTF-8 replaced) on a short-lived thread and
/// reports [`Event::FileRead`].
pub fn read_text(tx: &Sender<Input>, watch: WatchId, seq: u64, path: String) {
    let tx = tx.clone();
    let spawned = std::thread::Builder::new().name("read".into()).stack_size(64 * 1024).spawn(move || {
        let result = read_capped(Path::new(&path)).map_err(|e| format!("{path}: {e}"));
        let _ = tx.send(Input::Core(Event::FileRead { watch, seq, result }));
    });
    if let Err(e) = spawned {
        eprintln!("gensystray: cannot start a read thread: {e}");
    }
}

fn read_capped(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    fs::File::open(path)?.take(MAX_TEXT).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Default)]
struct Routes {
    watches: Vec<(WatchId, PathBuf)>,
    files: Vec<(WatchId, PathBuf)>,
    /// The config file, and the file a symlinked config points to.
    config: Vec<PathBuf>,
}

/// One OS watcher (inotify / `FSEvents`) shared by every glob and the config file.
pub struct FsWatcher {
    inner: RecommendedWatcher,
    routes: Arc<Mutex<Routes>>,
    /// Watched directories with their mode and reference count.
    dirs: HashMap<PathBuf, (RecursiveMode, usize)>,
    /// Directories watched on behalf of single files.
    file_dirs: Vec<(WatchId, PathBuf)>,
    /// Directories watched for the config file (its own, and its symlink target's).
    config_dirs: Vec<PathBuf>,
}

impl std::fmt::Debug for FsWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsWatcher").field("dirs", &self.dirs.keys().collect::<Vec<_>>()).finish_non_exhaustive()
    }
}

fn kinds(ev: &notify::Event) -> Vec<(PathBuf, FsKind)> {
    let one = |k: FsKind| ev.paths.iter().map(|p| (p.clone(), k)).collect();
    match ev.kind {
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => one(FsKind::Create),
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => one(FsKind::Delete),
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => one(FsKind::Change),
        // Opening or reading changes nothing. These must be dropped: gensystray's own reads of the
        // config and of watched files would otherwise start the next read, without end.
        EventKind::Access(_) => Vec::new(),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            let mut v = Vec::new();
            if let Some(a) = ev.paths.first() {
                v.push((a.clone(), FsKind::Delete));
            }
            if let Some(b) = ev.paths.get(1) {
                v.push((b.clone(), FsKind::Create));
            }
            v
        }
        // FSEvents reports renames without a direction: decide by existence.
        EventKind::Modify(ModifyKind::Name(_)) => {
            ev.paths.iter().map(|p| (p.clone(), if p.exists() { FsKind::Create } else { FsKind::Delete })).collect()
        }
        // Linux reports a finished write as close-write (above); macOS has no close events.
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) if cfg!(target_os = "macos") => one(FsKind::Change),
        _ => one(FsKind::Other),
    }
}

impl FsWatcher {
    pub fn new(tx: Sender<Input>) -> notify::Result<Self> {
        let routes = Arc::new(Mutex::new(Routes::default()));
        let r = Arc::clone(&routes);
        let inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(ev) = res else { return };
            let routes = r.lock().unwrap_or_else(PoisonError::into_inner);
            for (path, kind) in kinds(&ev) {
                if routes.config.contains(&path) {
                    let _ = tx.send(Input::ConfigFileChanged);
                    continue;
                }
                for (id, file) in &routes.files {
                    if path == *file {
                        let p = path.to_string_lossy().into_owned();
                        let _ = tx.send(Input::Core(Event::FsChanged { watch: *id, path: p, kind }));
                    }
                }
                for (id, root) in &routes.watches {
                    if path.starts_with(root) && path != *root {
                        let p = path.to_string_lossy().into_owned();
                        let _ = tx.send(Input::Core(Event::FsChanged { watch: *id, path: p, kind }));
                    }
                }
            }
        })?;
        Ok(Self { inner, routes, dirs: HashMap::new(), file_dirs: Vec::new(), config_dirs: Vec::new() })
    }

    fn add_dir(&mut self, dir: &Path, mode: RecursiveMode) -> notify::Result<()> {
        match self.dirs.get_mut(dir) {
            Some((m, n)) if *m == mode || *m == RecursiveMode::Recursive => {
                *n += 1;
                Ok(())
            }
            Some((m, n)) => {
                // Upgrade a non-recursive watch to recursive.
                self.inner.unwatch(dir)?;
                self.inner.watch(dir, RecursiveMode::Recursive)?;
                *m = RecursiveMode::Recursive;
                *n += 1;
                Ok(())
            }
            None => {
                self.inner.watch(dir, mode)?;
                self.dirs.insert(dir.to_path_buf(), (mode, 1));
                Ok(())
            }
        }
    }

    fn drop_dir(&mut self, dir: &Path) {
        if let Some((_, n)) = self.dirs.get_mut(dir) {
            *n -= 1;
            if *n == 0 {
                self.dirs.remove(dir);
                let _ = self.inner.unwatch(dir);
            }
        }
    }

    /// Watches the config file through its directory, so editors' atomic renames are seen. A symlinked
    /// config (GNU Stow, home-manager, a dotfiles repository) is edited where the link points, so that
    /// directory is watched too. Call it again after every reload: a link may now point elsewhere.
    ///
    /// The link is followed even while its target file is missing (a deployment that removes and
    /// writes it again): its directory is watched, so the new file reloads. When even that cannot
    /// be resolved, the earlier watches stay.
    pub fn watch_config(&mut self, path: &Path) -> notify::Result<()> {
        let old = std::mem::take(&mut self.config_dirs);
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if let Err(e) = self.add_dir(dir, RecursiveMode::NonRecursive) {
            self.config_dirs = old;
            return Err(e);
        }
        self.config_dirs.push(dir.to_path_buf());
        // FSEvents reports canonical paths (/private/var/... on macOS).
        let canon =
            fs::canonicalize(dir).map_or_else(|_| path.to_path_buf(), |d| d.join(path.file_name().unwrap_or_default()));
        let mut config = vec![canon.clone()];
        let is_link = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
        let mut followed = !is_link;
        if let Some(target) = fs::canonicalize(path).ok().or_else(|| link_target(path))
            && target != canon
            && let (Some(target_dir), Some(name)) = (target.parent(), target.file_name())
            && let Ok(target_dir) = fs::canonicalize(target_dir)
        {
            match self.add_dir(&target_dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    config.push(target_dir.join(name));
                    self.config_dirs.push(target_dir);
                    followed = true;
                }
                Err(e) => eprintln!("gensystray: cannot watch {}: {e}", target_dir.display()),
            }
        }
        let mut routes = self.routes.lock().unwrap_or_else(PoisonError::into_inner);
        if followed {
            routes.config = config;
            drop(routes);
            for d in old {
                self.drop_dir(&d);
            }
        } else {
            // keep watching where the link pointed last
            for p in config {
                if !routes.config.contains(&p) {
                    routes.config.push(p);
                }
            }
            drop(routes);
            for d in old {
                if self.config_dirs.contains(&d) {
                    self.drop_dir(&d);
                } else {
                    self.config_dirs.push(d);
                }
            }
        }
        Ok(())
    }

    /// Watches one file through its directory (atomic saves replace the inode).
    pub fn watch_file(&mut self, id: WatchId, path: &str) {
        let path = Path::new(path);
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if let Err(e) = self.add_dir(dir, RecursiveMode::NonRecursive) {
            eprintln!("gensystray: cannot watch {}: {e}", path.display());
            return;
        }
        let canon =
            fs::canonicalize(dir).map_or_else(|_| path.to_path_buf(), |d| d.join(path.file_name().unwrap_or_default()));
        let mut routes = self.routes.lock().unwrap_or_else(PoisonError::into_inner);
        routes.files.push((id, canon.clone()));
        if canon != path {
            routes.files.push((id, path.to_path_buf()));
        }
        drop(routes);
        self.file_dirs.push((id, dir.to_path_buf()));
    }

    /// Watches a glob root (recursively when `depth > 0`). Events under it become [`Event::FsChanged`].
    pub fn watch(&mut self, id: WatchId, root: &str, depth: u8) {
        let root = Path::new(root);
        let mode = if depth > 0 { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        if let Err(e) = self.add_dir(root, mode) {
            eprintln!("gensystray: cannot watch {}: {e}", root.display());
            return;
        }
        let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut routes = self.routes.lock().unwrap_or_else(PoisonError::into_inner);
        routes.watches.push((id, canon.clone()));
        if canon != root {
            routes.watches.push((id, root.to_path_buf()));
        }
    }

    pub fn unwatch(&mut self, id: WatchId) {
        let roots: Vec<PathBuf> = {
            let mut routes = self.routes.lock().unwrap_or_else(PoisonError::into_inner);
            let roots = routes.watches.iter().filter(|(w, _)| *w == id).map(|(_, r)| r.clone()).collect();
            routes.watches.retain(|(w, _)| *w != id);
            routes.files.retain(|(w, _)| *w != id);
            roots
        };
        let file_dirs: Vec<PathBuf> = self.file_dirs.iter().filter(|(w, _)| *w == id).map(|(_, d)| d.clone()).collect();
        self.file_dirs.retain(|(w, _)| *w != id);
        for d in file_dirs {
            self.drop_dir(&d);
        }
        for r in roots {
            if self.dirs.contains_key(&r) {
                self.drop_dir(&r);
            }
        }
    }
}

/// Where a symlink points, followed link by link, whether or not the final file exists.
fn link_target(path: &Path) -> Option<PathBuf> {
    let mut p = path.to_path_buf();
    for _ in 0..40 {
        match fs::read_link(&p) {
            Ok(t) => p = if t.is_absolute() { t } else { p.parent()?.join(t) },
            Err(_) => return Some(p),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_respects_depth_and_skips_symlinked_dirs() {
        let base = std::env::temp_dir().join(format!("gst-walk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("a/b")).unwrap();
        fs::write(base.join("top.md"), "").unwrap();
        fs::write(base.join("a/mid.md"), "").unwrap();
        fs::write(base.join("a/b/deep.md"), "").unwrap();
        std::os::unix::fs::symlink(base.join("a"), base.join("link")).unwrap();
        let rels = |d| {
            let mut v: Vec<String> = walk(&base, d).unwrap().into_iter().map(|e| e.rel).collect();
            v.sort();
            v
        };
        assert_eq!(rels(0), ["a", "top.md"]);
        assert_eq!(rels(1), ["a", "a/b", "a/mid.md", "top.md"]);
        assert_eq!(rels(2), ["a", "a/b", "a/b/deep.md", "a/mid.md", "top.md"]);
        assert!(walk(&base.join("missing"), 0).is_err());
        let entries = walk(&base, 0).unwrap();
        let dir = entries.iter().find(|e| e.rel == "a").unwrap();
        let file = entries.iter().find(|e| e.rel == "top.md").unwrap();
        assert!(dir.is_dir && !file.is_dir);
        assert!(file.mtime > 1_600_000_000 && dir.mtime > 1_600_000_000, "{entries:?}");
        fs::remove_dir_all(&base).unwrap();
    }

    fn event(kind: EventKind) -> notify::Event {
        notify::Event::new(kind).add_path(PathBuf::from("/c/gensystray.cfg"))
    }

    /// Review finding C: reading a file must not count as a change (it caused endless reloads).
    #[test]
    fn reads_are_not_changes() {
        for k in [
            AccessKind::Open(AccessMode::Any),
            AccessKind::Read,
            AccessKind::Close(AccessMode::Read),
            AccessKind::Close(AccessMode::Execute),
        ] {
            assert!(kinds(&event(EventKind::Access(k))).is_empty(), "{k:?}");
        }
        let written = kinds(&event(EventKind::Access(AccessKind::Close(AccessMode::Write))));
        assert_eq!(written, [(PathBuf::from("/c/gensystray.cfg"), FsKind::Change)]);
    }

    #[test]
    fn a_symlinked_config_reloads_when_its_target_changes() {
        use std::sync::mpsc;
        use std::time::Duration;
        let base = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("gst-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("dotfiles")).unwrap();
        fs::create_dir_all(base.join("config")).unwrap();
        let target = base.join("dotfiles/gensystray.cfg");
        fs::write(&target, "item \"a\" { command = \"true\" }\n").unwrap();
        let link = base.join("config/gensystray.cfg");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch_config(&link).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        fs::write(&target, "item \"b\" { command = \"true\" }\n").unwrap();
        let mut seen = false;
        while let Ok(input) = rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(input, Input::ConfigFileChanged) {
                seen = true;
                break;
            }
        }
        fs::remove_dir_all(&base).unwrap();
        assert!(seen, "no reload after the link target changed");
    }

    /// Second review, finding 11: after the link is pointed at another file, edits there reload.
    #[test]
    fn a_retargeted_config_link_is_followed_after_watching_again() {
        use std::sync::mpsc;
        use std::time::Duration;
        let base = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("gst-relink-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for d in ["a", "b", "config"] {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        fs::write(base.join("a/g.cfg"), "a").unwrap();
        fs::write(base.join("b/g.cfg"), "b").unwrap();
        let link = base.join("config/g.cfg");
        std::os::unix::fs::symlink(base.join("a/g.cfg"), &link).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch_config(&link).unwrap();
        let tmp = base.join("config/g.cfg.new");
        std::os::unix::fs::symlink(base.join("b/g.cfg"), &tmp).unwrap();
        fs::rename(&tmp, &link).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        w.watch_config(&link).unwrap();
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
        fs::write(base.join("b/g.cfg"), "b2").unwrap();
        let mut seen = false;
        while let Ok(input) = rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(input, Input::ConfigFileChanged) {
                seen = true;
                break;
            }
        }
        fs::remove_dir_all(&base).unwrap();
        assert!(seen, "no reload after the new link target changed");
    }

    /// Third review: the link's target is removed and written again later; that still reloads.
    #[test]
    fn a_config_link_whose_target_is_briefly_missing_still_reloads() {
        use std::sync::mpsc;
        use std::time::Duration;
        let base = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("gst-gone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for d in ["a", "config"] {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        fs::write(base.join("a/g.cfg"), "a").unwrap();
        let link = base.join("config/g.cfg");
        std::os::unix::fs::symlink(base.join("a/g.cfg"), &link).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch_config(&link).unwrap();
        fs::remove_file(base.join("a/g.cfg")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        w.watch_config(&link).unwrap();
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
        fs::write(base.join("a/g.cfg"), "a2").unwrap();
        let mut seen = false;
        while let Ok(input) = rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(input, Input::ConfigFileChanged) {
                seen = true;
                break;
            }
        }
        fs::remove_dir_all(&base).unwrap();
        assert!(seen, "no reload after the link target came back");
    }

    #[test]
    fn read_capped_reads_the_whole_file_up_to_the_cap() {
        let p = std::env::temp_dir().join(format!("gst-read-{}", std::process::id()));
        fs::write(&p, "one\ntwo\n").unwrap();
        assert_eq!(read_capped(&p).unwrap(), "one\ntwo\n");
        fs::write(&p, vec![b'a'; 100_000]).unwrap();
        assert_eq!(read_capped(&p).unwrap().len(), 64 * 1024);
        fs::remove_file(&p).unwrap();
    }
}

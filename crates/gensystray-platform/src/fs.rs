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
pub fn list(tx: &Sender<Input>, watch: WatchId, root: String, depth: u8) {
    let tx = tx.clone();
    let spawned = std::thread::Builder::new().name("list".into()).stack_size(256 * 1024).spawn(move || {
        let result = walk(Path::new(&root), depth);
        let _ = tx.send(Input::Core(Event::DirListed { watch, result }));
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
pub fn read_text(tx: &Sender<Input>, watch: WatchId, path: String) {
    let tx = tx.clone();
    let spawned = std::thread::Builder::new().name("read".into()).stack_size(64 * 1024).spawn(move || {
        let result = read_capped(Path::new(&path)).map_err(|e| format!("{path}: {e}"));
        let _ = tx.send(Input::Core(Event::FileRead { watch, result }));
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
    config: Option<PathBuf>,
}

/// One OS watcher (inotify / `FSEvents`) shared by every glob and the config file.
pub struct FsWatcher {
    inner: RecommendedWatcher,
    routes: Arc<Mutex<Routes>>,
    /// Watched directories with their mode and reference count.
    dirs: HashMap<PathBuf, (RecursiveMode, usize)>,
    /// Directories watched on behalf of single files.
    file_dirs: Vec<(WatchId, PathBuf)>,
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
                if routes.config.as_deref() == Some(path.as_path()) {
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
        Ok(Self { inner, routes, dirs: HashMap::new(), file_dirs: Vec::new() })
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

    /// Watches the config file through its directory, so editors' atomic renames are seen.
    pub fn watch_config(&mut self, path: &Path) -> notify::Result<()> {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        self.add_dir(dir, RecursiveMode::NonRecursive)?;
        // FSEvents reports canonical paths (/private/var/... on macOS).
        let canon =
            fs::canonicalize(dir).map_or_else(|_| path.to_path_buf(), |d| d.join(path.file_name().unwrap_or_default()));
        self.routes.lock().unwrap_or_else(PoisonError::into_inner).config = Some(canon);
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

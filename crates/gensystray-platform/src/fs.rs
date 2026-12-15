// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! File-system endpoints: directory listing for glob populate, and watching (globs + the config file).

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
            // a name that is not UTF-8 cannot be shown or given back exactly: left out
            let Some(name) = ent.file_name().to_str().map(str::to_owned) else { continue };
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
pub fn read_text(tx: &Sender<Input>, watch: WatchId, seq: u64, path: String, tail: bool) {
    let tx = tx.clone();
    let spawned = std::thread::Builder::new().name("read".into()).stack_size(64 * 1024).spawn(move || {
        let read = if tail { read_tail(Path::new(&path)) } else { read_capped(Path::new(&path)) };
        let result = read.map_err(|e| format!("{path}: {e}"));
        let _ = tx.send(Input::Core(Event::FileRead { watch, seq, result }));
    });
    if let Err(e) = spawned {
        eprintln!("gensystray: cannot start a read thread: {e}");
    }
}

/// Opens a regular file for reading (through links). Without blocking: opening a FIFO would wait
/// for a writer, and reading a device need never end; both are refused.
fn open_regular(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file =
        fs::OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed()).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

fn read_capped(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    open_regular(path)?.take(MAX_TEXT).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// The last [`MAX_TEXT`] bytes of a file, without the cut line at their start.
fn read_tail(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = open_regular(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(MAX_TEXT);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(MAX_TEXT).read_to_end(&mut buf)?;
    if start > 0 {
        let cut = buf.iter().position(|&b| b == b'\n').map_or(buf.len(), |i| i + 1);
        buf.drain(..cut);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Default)]
struct Routes {
    watches: Vec<(WatchId, PathBuf)>,
    files: Vec<(WatchId, PathBuf)>,
    /// The config file, and the file a symlinked config points to.
    config: Vec<PathBuf>,
}

/// How long the forwarder gathers file events before it hands them to the loop: a burst of writes
/// to one file becomes one event a window.
const BATCH: Duration = Duration::from_millis(50);

/// Most distinct events waiting for the loop; past it, a glob gets one event that re-lists it.
const MAX_PENDING: usize = 4_096;

/// Most folders one glob watch holds on Linux (one inotify watch each).
pub const MAX_WATCHED_DIRS: usize = 1_024;

/// What the forwarder hands to the loop.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Out {
    Config,
    Fs(WatchId, PathBuf, FsKind),
}

/// Events from the OS watcher, waiting for the forwarder thread.
#[derive(Debug, Default)]
struct Queue {
    /// Distinct events, each with the order of its last occurrence: a repeated event moves to the
    /// end, so the last create-or-delete of a path stays last.
    events: HashMap<Out, u64>,
    next: u64,
    /// Globs that had more events than fit: each gets one event that re-lists it.
    overflow: Vec<(WatchId, PathBuf)>,
    /// Folders created or removed under a glob watched folder by folder (Linux).
    tree: Vec<(PathBuf, FsKind)>,
    /// Glob watches whose subfolders are still to be watched.
    fill: Vec<WatchId>,
    closed: bool,
}

impl Queue {
    fn push(&mut self, out: Out) -> bool {
        if self.events.len() >= MAX_PENDING && out != Out::Config && !self.events.contains_key(&out) {
            return false;
        }
        self.next += 1;
        self.events.insert(out, self.next);
        true
    }

    fn is_empty(&self) -> bool {
        self.events.is_empty() && self.overflow.is_empty() && self.tree.is_empty() && self.fill.is_empty()
    }
}

#[derive(Debug, Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The folders a glob watch holds on Linux: the ones its listing enters.
#[derive(Debug)]
struct Tree {
    root: PathBuf,
    depth: u8,
    dirs: BTreeSet<PathBuf>,
    /// Warned that [`MAX_WATCHED_DIRS`] was reached.
    warned: bool,
}

/// The OS watcher and the folders it watches. Lock order: never lock the routes or the queue while
/// holding this and calling `inner`: the OS watcher's thread takes them to deliver events.
struct Os {
    inner: RecommendedWatcher,
    /// Watched folders (canonical paths) with their mode and reference count.
    dirs: HashMap<PathBuf, (RecursiveMode, usize)>,
    trees: HashMap<WatchId, Tree>,
}

impl Os {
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
                // a removed folder's watch is already gone
                let _ = self.inner.unwatch(dir);
            }
        }
    }

    /// Adds `dirs` to the folders of `watch`, up to [`MAX_WATCHED_DIRS`].
    fn add_tree_dirs(&mut self, watch: WatchId, dirs: Vec<PathBuf>) {
        for d in dirs {
            let Some(t) = self.trees.get_mut(&watch) else { return };
            if t.dirs.contains(&d) {
                continue;
            }
            if t.dirs.len() >= MAX_WATCHED_DIRS {
                if !t.warned {
                    t.warned = true;
                    eprintln!(
                        "gensystray: {} has more than {MAX_WATCHED_DIRS} folders to watch; changes in the others are \
                         seen at the next listing (lower its depth)",
                        t.root.display()
                    );
                }
                return;
            }
            t.dirs.insert(d.clone());
            if let Err(e) = self.add_dir(&d, RecursiveMode::NonRecursive)
                && let Some(t) = self.trees.get_mut(&watch)
            {
                t.dirs.remove(&d);
                if !t.warned {
                    t.warned = true;
                    eprintln!("gensystray: cannot watch {}: {e}", d.display());
                }
            }
        }
    }

    /// Forgets the folders of every tree at or below `gone` (removed or moved away).
    fn remove_tree_dirs(&mut self, gone: &Path) {
        let mut drop = Vec::new();
        for t in self.trees.values_mut() {
            let below: Vec<PathBuf> = t.dirs.iter().filter(|d| d.starts_with(gone)).cloned().collect();
            for d in below {
                t.dirs.remove(&d);
                drop.push(d);
            }
        }
        for d in drop {
            self.drop_dir(&d);
        }
    }
}

/// The folders below `dir` that a listing enters, to `levels` levels (1: its subfolders), at most
/// `cap`: symlinked folders are skipped, as [`walk`] does.
fn subdirs(dir: &Path, levels: u8, cap: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0u8)];
    while let Some((d, level)) = stack.pop() {
        if level >= levels {
            continue;
        }
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for ent in rd.flatten() {
            if !ent.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            out.push(ent.path());
            if out.len() >= cap {
                return out;
            }
            stack.push((ent.path(), level + 1));
        }
    }
    out
}

/// The forwarder thread: waits for events, gathers them for [`BATCH`], updates the folders of the
/// trees, then sends each distinct event once, in the order of its last occurrence.
fn forward(shared: &Shared, os: &Mutex<Os>, tx: &Sender<Input>) {
    loop {
        {
            let mut q = shared.lock();
            while !q.closed && q.is_empty() {
                q = shared.ready.wait(q).unwrap_or_else(PoisonError::into_inner);
            }
            if q.closed {
                return;
            }
        }
        std::thread::sleep(BATCH);
        let mut q = shared.lock();
        if q.closed {
            return;
        }
        let mut events: Vec<(Out, u64)> = q.events.drain().collect();
        let overflow = std::mem::take(&mut q.overflow);
        let tree = std::mem::take(&mut q.tree);
        let fill = std::mem::take(&mut q.fill);
        drop(q);
        // new folders first, so changes in them are seen as soon as possible
        for watch in fill {
            fill_tree(os, watch);
        }
        for (path, kind) in tree {
            tree_changed(os, &path, kind);
        }
        events.sort_by_key(|(_, order)| *order);
        let sent = events.into_iter().map(|(out, _)| out).chain(overflow.into_iter().map(|(watch, root)| {
            // any path re-lists the glob; `Other` runs no `on watch-*` block
            Out::Fs(watch, root, FsKind::Other)
        }));
        for out in sent {
            let input = match out {
                Out::Config => Input::ConfigFileChanged,
                Out::Fs(watch, path, kind) => {
                    Input::Core(Event::FsChanged { watch, path: path.to_string_lossy().into_owned(), kind })
                }
            };
            if tx.send(input).is_err() {
                return;
            }
        }
    }
}

fn lock_os(os: &Mutex<Os>) -> MutexGuard<'_, Os> {
    os.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Watches the folders below a glob's root that its listing enters (off the loop's thread).
fn fill_tree(os: &Mutex<Os>, watch: WatchId) {
    let Some((root, depth)) = lock_os(os).trees.get(&watch).map(|t| (t.root.clone(), t.depth)) else { return };
    let found = subdirs(&root, depth, MAX_WATCHED_DIRS + 1);
    lock_os(os).add_tree_dirs(watch, found);
}

/// A folder under a glob watched folder by folder was created (watch it, and its subfolders the
/// listing enters) or removed (forget it and those below).
fn tree_changed(os: &Mutex<Os>, path: &Path, kind: FsKind) {
    if kind == FsKind::Delete {
        lock_os(os).remove_tree_dirs(path);
        return;
    }
    // a symlinked folder is not entered
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let trees: Vec<(WatchId, u8)> = lock_os(os)
        .trees
        .iter()
        .filter_map(|(id, t)| {
            let level = path.strip_prefix(&t.root).ok()?.components().count();
            let level = u8::try_from(level).ok().filter(|l| (1..=t.depth).contains(l))?;
            Some((*id, t.depth - level))
        })
        .collect();
    for (watch, left) in trees {
        let mut found = vec![path.to_path_buf()];
        found.extend(subdirs(path, left, MAX_WATCHED_DIRS));
        lock_os(os).add_tree_dirs(watch, found);
    }
}

/// One OS watcher (inotify / `FSEvents`) shared by every glob and the config file.
///
/// Events go through a forwarder thread that gathers them for [`BATCH`] and sends each distinct one
/// once, so a burst of writes does not flood the loop. Folders are watched by their canonical path,
/// so two watches of one folder (one through a symlink) share one OS watch. On Linux a glob with a
/// depth watches only the folders its listing enters, not every folder below its root.
pub struct FsWatcher {
    os: Arc<Mutex<Os>>,
    routes: Arc<Mutex<Routes>>,
    shared: Arc<Shared>,
    /// Watch globs folder by folder (inotify) instead of with one recursive watch (`FSEvents`).
    per_dir: bool,
    /// Folders watched for globs.
    glob_dirs: Vec<(WatchId, PathBuf)>,
    /// Folders watched on behalf of single files.
    file_dirs: Vec<(WatchId, PathBuf)>,
    /// Folders watched for the config file (its own, and its symlink target's).
    config_dirs: Vec<PathBuf>,
}

impl std::fmt::Debug for FsWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let dirs: Vec<PathBuf> = lock_os(&self.os).dirs.keys().cloned().collect();
        f.debug_struct("FsWatcher").field("dirs", &dirs).finish_non_exhaustive()
    }
}

impl Drop for FsWatcher {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.ready.notify_all();
    }
}

/// The canonical path of a folder (`FSEvents` and inotify report events under it), or `dir`.
fn canonical(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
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
        Self::with_mode(tx, cfg!(target_os = "linux"))
    }

    /// `per_dir`: watch globs folder by folder (see [`FsWatcher`]); the default on Linux.
    fn with_mode(tx: Sender<Input>, per_dir: bool) -> notify::Result<Self> {
        let routes = Arc::new(Mutex::new(Routes::default()));
        let shared = Arc::new(Shared::default());
        let (r, s) = (Arc::clone(&routes), Arc::clone(&shared));
        let inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(ev) = res else { return };
            let routes = r.lock().unwrap_or_else(PoisonError::into_inner);
            let mut q = s.lock();
            for (path, kind) in kinds(&ev) {
                if routes.config.contains(&path) {
                    q.push(Out::Config);
                    continue;
                }
                for (id, file) in &routes.files {
                    if path == *file {
                        q.push(Out::Fs(*id, path.clone(), kind));
                    }
                }
                let mut under = false;
                for (id, root) in &routes.watches {
                    if path.starts_with(root) && path != *root {
                        under = true;
                        if !q.push(Out::Fs(*id, path.clone(), kind)) && !q.overflow.iter().any(|(w, _)| w == id) {
                            q.overflow.push((*id, root.clone()));
                        }
                    }
                }
                if per_dir && under && matches!(kind, FsKind::Create | FsKind::Delete) {
                    q.tree.push((path, kind));
                }
            }
            drop(q);
            s.ready.notify_one();
        })?;
        let os = Arc::new(Mutex::new(Os { inner, dirs: HashMap::new(), trees: HashMap::new() }));
        let (s, o) = (Arc::clone(&shared), Arc::clone(&os));
        std::thread::Builder::new()
            .name("fs-events".into())
            .stack_size(256 * 1024)
            .spawn(move || forward(&s, &o, &tx))
            .map_err(|e| notify::Error::generic(&format!("cannot start the file event thread: {e}")))?;
        Ok(Self { os, routes, shared, per_dir, glob_dirs: Vec::new(), file_dirs: Vec::new(), config_dirs: Vec::new() })
    }

    fn add_dir(&self, dir: &Path, mode: RecursiveMode) -> notify::Result<()> {
        lock_os(&self.os).add_dir(dir, mode)
    }

    fn drop_dir(&self, dir: &Path) {
        lock_os(&self.os).drop_dir(dir);
    }

    fn routes(&self) -> MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(PoisonError::into_inner)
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
        let dir = canonical(path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")));
        if let Err(e) = self.add_dir(&dir, RecursiveMode::NonRecursive) {
            self.config_dirs = old;
            return Err(e);
        }
        // FSEvents reports canonical paths (/private/var/... on macOS).
        let canon = dir.join(path.file_name().unwrap_or_default());
        self.config_dirs.push(dir);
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
        let mut routes = self.routes();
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
        let dir = canonical(path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")));
        if let Err(e) = self.add_dir(&dir, RecursiveMode::NonRecursive) {
            eprintln!("gensystray: cannot watch {}: {e}", path.display());
            return;
        }
        let canon = dir.join(path.file_name().unwrap_or_default());
        let mut routes = self.routes();
        routes.files.push((id, canon.clone()));
        if canon != path {
            routes.files.push((id, path.to_path_buf()));
        }
        drop(routes);
        self.file_dirs.push((id, dir));
    }

    /// Watches a glob root to `depth` levels. Events under it become [`Event::FsChanged`].
    ///
    /// On Linux the root is watched at once and the folders its listing enters (to `depth`, no
    /// symlinked folders, at most [`MAX_WATCHED_DIRS`]) by the event thread; folders created later
    /// are added as they appear. Elsewhere one recursive watch covers the root.
    pub fn watch(&mut self, id: WatchId, root: &str, depth: u8) {
        let given = Path::new(root);
        let canon = canonical(given);
        let mode = if depth > 0 && !self.per_dir { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        if let Err(e) = self.add_dir(&canon, mode) {
            eprintln!("gensystray: cannot watch {}: {e}", given.display());
            return;
        }
        self.glob_dirs.push((id, canon.clone()));
        if self.per_dir && depth > 0 {
            let tree = Tree { root: canon.clone(), depth, dirs: BTreeSet::new(), warned: false };
            lock_os(&self.os).trees.insert(id, tree);
        }
        let mut routes = self.routes();
        routes.watches.push((id, canon.clone()));
        if canon != given {
            routes.watches.push((id, given.to_path_buf()));
        }
        drop(routes);
        if self.per_dir && depth > 0 {
            self.shared.lock().fill.push(id);
            self.shared.ready.notify_one();
        }
    }

    pub fn unwatch(&mut self, id: WatchId) {
        {
            let mut routes = self.routes();
            routes.watches.retain(|(w, _)| *w != id);
            routes.files.retain(|(w, _)| *w != id);
        }
        let mut dirs: Vec<PathBuf> = Vec::new();
        for list in [&mut self.file_dirs, &mut self.glob_dirs] {
            dirs.extend(list.iter().filter(|(w, _)| *w == id).map(|(_, d)| d.clone()));
            list.retain(|(w, _)| *w != id);
        }
        let mut os = lock_os(&self.os);
        if let Some(t) = os.trees.remove(&id) {
            dirs.extend(t.dirs);
        }
        for d in dirs {
            os.drop_dir(&d);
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

    /// The 2026-12-15 review: a FIFO as `label_file` or `data_file` blocked its read thread for
    /// ever (opening a FIFO waits for a writer), one thread per change of the file.
    #[test]
    fn a_fifo_is_refused_not_waited_for() {
        let dir = std::env::temp_dir().join(format!("gst-fifo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let fifo = dir.join("status");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        for tail in [false, true] {
            let (tx, rx) = std::sync::mpsc::channel();
            let path = fifo.clone();
            std::thread::spawn(move || {
                let r = if tail { read_tail(&path) } else { read_capped(&path) };
                let _ = tx.send(r.map_err(|e| e.to_string()));
            });
            let got = rx.recv_timeout(Duration::from_secs(2));
            assert!(matches!(got, Ok(Err(_))), "tail={tail}: {got:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The 2026-12-15 review: a file name that is not UTF-8 was listed with U+FFFD in place of its
    /// bytes, so a click opened another file of that name, or none.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_is_not_listed() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = std::env::temp_dir().join(format!("gst-utf8-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(std::ffi::OsStr::from_bytes(b"bad\xff.txt")), "").unwrap();
        fs::write(dir.join("good.txt"), "").unwrap();
        let names: Vec<String> = walk(&dir, 0).unwrap().into_iter().map(|e| e.rel).collect();
        assert_eq!(names, ["good.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tail_read_keeps_the_end_of_a_big_file_from_a_whole_line() {
        let path = std::env::temp_dir().join(format!("gst-tail-{}", std::process::id()));
        let line = "12345678\n";
        let lines = usize::try_from(MAX_TEXT).unwrap() / line.len() + 100;
        let mut text = line.repeat(lines);
        text.push_str("last 42\n");
        fs::write(&path, &text).unwrap();
        let tail = read_tail(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert!(tail.ends_with("last 42\n"));
        assert!(tail.starts_with(line), "{:?}", &tail[..20]);
        assert!(tail.len() <= usize::try_from(MAX_TEXT).unwrap());
    }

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

    fn scratch(name: &str) -> PathBuf {
        let dir =
            fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("gst-fsw-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The file events that arrive within `wait`.
    fn fs_events(rx: &std::sync::mpsc::Receiver<Input>, wait: Duration) -> Vec<(WatchId, String, FsKind)> {
        let until = std::time::Instant::now() + wait;
        let mut out = Vec::new();
        while let Ok(input) = rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            if let Input::Core(Event::FsChanged { watch, path, kind }) = input {
                out.push((watch, path, kind));
            }
        }
        out
    }

    fn text(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// Seventh review, finding 9: a burst of writes to one file reaches the loop as a few events,
    /// not one per write on the loop's unbounded channel.
    #[test]
    fn a_write_burst_reaches_the_loop_as_a_few_events() {
        let dir = scratch("burst");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch(WatchId(1), &text(&dir), 0);
        std::thread::sleep(Duration::from_millis(300));
        let file = dir.join("busy.log");
        for i in 0..2_000 {
            fs::write(&file, format!("{i}\n")).unwrap();
        }
        let got = fs_events(&rx, Duration::from_millis(1_500));
        drop(w);
        fs::remove_dir_all(&dir).unwrap();
        assert!(got.len() <= 100, "2000 writes to one file put {} events on the loop's channel", got.len());
        assert!(got.iter().any(|(_, p, _)| p.ends_with("busy.log")), "the writes were reported: {got:?}");
    }

    /// Gathering events keeps their meaning: a file deleted and written again exists, so its last
    /// create-or-delete event is a create.
    #[test]
    fn the_last_event_of_a_recreated_file_is_a_create() {
        let dir = scratch("sticky");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch(WatchId(1), &text(&dir), 0);
        std::thread::sleep(Duration::from_millis(300));
        let file = dir.join("note.txt");
        for _ in 0..5 {
            fs::write(&file, "x").unwrap();
            fs::remove_file(&file).unwrap();
        }
        fs::write(&file, "x").unwrap();
        let all = fs_events(&rx, Duration::from_millis(1_500));
        drop(w);
        let kinds: Vec<FsKind> = all
            .iter()
            .filter(|(_, p, k)| p.ends_with("note.txt") && matches!(k, FsKind::Create | FsKind::Delete))
            .map(|(_, _, k)| *k)
            .collect();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(kinds.last(), Some(&FsKind::Create), "the file exists, but the events end with a delete: {kinds:?}");
    }

    /// The real folder and a link to it, for the two tests below.
    fn linked(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = scratch(name);
        let real = dir.join("real");
        let link = dir.join("link");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        (dir, real, link)
    }

    /// Seventh review, macOS: two watches of one folder, one through a symlink, both report.
    #[test]
    fn two_watches_of_one_folder_one_through_a_link_both_report() {
        let (dir, real, link) = linked("both");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch(WatchId(1), &text(&real), 0);
        w.watch(WatchId(2), &text(&link), 0);
        std::thread::sleep(Duration::from_millis(300));
        fs::write(real.join("new.txt"), "x").unwrap();
        let all = fs_events(&rx, Duration::from_millis(1_500));
        drop(w);
        fs::remove_dir_all(&dir).unwrap();
        for id in [WatchId(1), WatchId(2)] {
            assert!(all.iter().any(|(w, p, _)| *w == id && p.ends_with("new.txt")), "{id:?} did not report: {all:?}");
        }
    }

    /// Seventh review, finding 14: removing one watch leaves another watch of the same folder
    /// working, also when one was registered through a symlink and the other by the real path.
    #[test]
    fn unwatching_a_linked_root_keeps_the_watch_of_the_real_one() {
        let (dir, real, link) = linked("unwatch");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = FsWatcher::new(tx).unwrap();
        w.watch(WatchId(1), &text(&real), 0);
        w.watch(WatchId(2), &text(&link), 0);
        w.unwatch(WatchId(2));
        std::thread::sleep(Duration::from_millis(300));
        fs::write(real.join("new.txt"), "x").unwrap();
        let all = fs_events(&rx, Duration::from_millis(1_500));
        drop(w);
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            all.iter().any(|(id, p, _)| *id == WatchId(1) && p.ends_with("new.txt")),
            "watch 1 no longer reports files after watch 2 (same folder, through a link) was removed: {all:?}"
        );
        assert!(!all.iter().any(|(id, _, _)| *id == WatchId(2)), "the removed watch still reports: {all:?}");
    }

    /// Seventh review, finding 5 (the Linux mode, here on every system): a glob watched folder by
    /// folder sees changes in the folders its listing enters, also in one created after the watch
    /// began, and none deeper than its depth.
    #[test]
    fn a_folder_by_folder_glob_follows_its_depth() {
        let dir = scratch("tree");
        fs::create_dir_all(dir.join("old/deep")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = FsWatcher::with_mode(tx, true).unwrap();
        w.watch(WatchId(1), &text(&dir), 1);
        std::thread::sleep(Duration::from_millis(500));
        fs::create_dir(dir.join("new")).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        fs::create_dir(dir.join("new/deeper")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        for f in ["old/a.txt", "new/b.txt", "old/deep/c.txt", "new/deeper/d.txt"] {
            fs::write(dir.join(f), "x").unwrap();
        }
        let all = fs_events(&rx, Duration::from_millis(1_500));
        drop(w);
        fs::remove_dir_all(&dir).unwrap();
        let seen = |f: &str| all.iter().any(|(_, p, _)| p.ends_with(f));
        assert!(seen("old/a.txt"), "a folder at level 1: {all:?}");
        assert!(seen("new/b.txt"), "a folder created at level 1 after the watch began: {all:?}");
        assert!(!seen("old/deep/c.txt") && !seen("new/deeper/d.txt"), "a file below the depth: {all:?}");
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

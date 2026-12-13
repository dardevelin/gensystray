// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! How many inotify watches a glob watch holds. In its own test binary, with one test, because it
//! counts the inotify watches of the whole process.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gensystray_core::WatchId;
use gensystray_platform::fs::{FsWatcher, MAX_WATCHED_DIRS, walk};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gst-linux-watch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::canonicalize(&dir).expect("temp dir resolves")
}

/// inotify watches of this process: the `inotify wd:` lines of every file descriptor.
fn inotify_watches() -> usize {
    let mut n = 0;
    for fd in std::fs::read_dir("/proc/self/fdinfo").expect("procfs").flatten() {
        if let Ok(info) = std::fs::read_to_string(fd.path()) {
            n += info.lines().filter(|l| l.starts_with("inotify wd:")).count();
        }
    }
    n
}

/// The watch count once it reaches `want` (the event thread adds folders in the background), or
/// what it is after 5 s.
fn settled(before: usize, want: usize) -> usize {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let n = inotify_watches().saturating_sub(before);
        if n == want || Instant::now() > until {
            // a little longer, to see that it stays there
            std::thread::sleep(Duration::from_millis(200));
            return inotify_watches().saturating_sub(before);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn listed_dirs(root: &Path, depth: u8) -> usize {
    1 + walk(root, depth).expect("listing").iter().filter(|e| e.is_dir).count()
}

/// Seventh review, finding 5: a glob watch holds one inotify watch for each folder its listing
/// enters (to its depth, no symlinked folders), not one for every folder below its root; folders
/// created or removed later are added and dropped by the same rule; a huge tree is capped; and
/// dropping the watcher frees them all.
#[test]
fn a_glob_watch_holds_one_inotify_watch_per_folder_its_listing_enters() {
    let dir = scratch("depth");
    let root = dir.join("root");
    // 3 folders at level 1, and below each a tree the listing never enters at depth 1
    for a in ["a", "b", "c"] {
        for i in 0..40 {
            std::fs::create_dir_all(root.join(format!("{a}/node_modules/pkg{i}/lib"))).expect("dirs");
        }
    }
    // a symlinked folder that leads outside the root; the lister skips it
    let outside = dir.join("outside");
    for i in 0..40 {
        std::fs::create_dir_all(outside.join(format!("big{i}"))).expect("dirs");
    }
    std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");

    let before = inotify_watches();
    let (tx, _rx) = mpsc::channel();
    let mut w = FsWatcher::new(tx).expect("watcher");
    w.watch(WatchId(1), &root.to_string_lossy(), 1);
    // root, a, b, c (the listing visits 7 folders: these, and the node_modules it lists but does not enter)
    assert_eq!(listed_dirs(&root, 1), 7);
    assert_eq!(settled(before, 4), 4, "depth 1: root and its three folders");

    // a folder created at level 1 is watched; one at level 2 is not
    std::fs::create_dir(root.join("d")).expect("dir");
    assert_eq!(settled(before, 5), 5, "a new folder at level 1 is watched");
    std::fs::create_dir(root.join("a/new")).expect("dir");
    assert_eq!(settled(before, 5), 5, "a new folder at level 2 is not watched at depth 1");
    // a removed folder is dropped
    std::fs::remove_dir(root.join("d")).expect("rmdir");
    assert_eq!(settled(before, 4), 4, "a removed folder is dropped");

    // a second glob over a huge folder is capped
    let huge = dir.join("huge");
    for i in 0..MAX_WATCHED_DIRS + 50 {
        std::fs::create_dir_all(huge.join(format!("d{i}"))).expect("dirs");
    }
    w.watch(WatchId(2), &huge.to_string_lossy(), 1);
    let want = 4 + 1 + MAX_WATCHED_DIRS;
    assert_eq!(settled(before, want), want, "a glob holds at most {MAX_WATCHED_DIRS} folders and its root");
    w.unwatch(WatchId(2));
    assert_eq!(settled(before, 4), 4, "unwatch frees the folders of that glob only");

    drop(w);
    assert_eq!(settled(before, 0), 0, "dropping the watcher frees every watch");
    let _ = std::fs::remove_dir_all(&dir);
}

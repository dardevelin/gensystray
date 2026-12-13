// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Glob populate, pure part: pattern parsing, matching, and turning a directory listing into entries.
//!
//! A pattern splits into a literal root directory (what the endpoint lists and watches) and the
//! segments below it. Wildcards may appear in any segment:
//! - `*` any run of characters, `?` one character (never `/`);
//! - `{a,b}` either alternative (`*.{md,txt}`);
//! - `**` a whole segment: zero or more directories, down to the populate's `depth`.
//!
//! A name starting with `.` (a dotfile) matches only a pattern segment that starts with `.`, and `**`
//! never enters dot directories, as in shells.

use gensystray_config::model::{EntryKind, PopSort};
use gensystray_config::natural;

/// A parsed pattern: the directory to list, and the segments to match below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glob {
    /// Absolute literal directory (no wildcards).
    pub root: String,
    segs: Vec<Seg>,
    /// Most path segments below the root a match may have (set by [`Glob::limited`]).
    max_parts: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    /// `**`.
    Any,
    /// A segment pattern with `{a,b}` already expanded into alternatives.
    Pat(Vec<String>),
}

fn has_wildcard(s: &str) -> bool {
    s.contains(['*', '?', '{', '['])
}

impl Glob {
    /// Parses `pattern`, expanding `~` and resolving a relative pattern against `base`.
    pub fn parse(pattern: &str, home: Option<&str>, base: Option<&str>) -> Glob {
        let abs = resolve_path(pattern, home, base);
        let parts: Vec<&str> = abs.split('/').collect();
        // The root ends before the first segment with a wildcard; a pattern without wildcards
        // lists its parent directory and matches its last segment.
        let first_wild = parts.iter().position(|p| has_wildcard(p)).unwrap_or(parts.len().saturating_sub(1));
        let root = parts[..first_wild].join("/");
        let root = if root.is_empty() { "/".to_owned() } else { root };
        let segs = parts[first_wild..]
            .iter()
            .filter(|p| !p.is_empty())
            .map(|p| if *p == "**" { Seg::Any } else { Seg::Pat(expand_braces(p)) })
            .collect();
        Glob { root, segs, max_parts: None }
    }

    /// Limits matches to the levels a listing to `depth` reaches, so a file event deeper than the
    /// listing (the OS watch is recursive) never matches.
    #[must_use]
    pub fn limited(mut self, depth: u8) -> Glob {
        self.max_parts = Some(usize::from(self.walk_depth(depth)) + 1);
        self
    }

    /// How many directory levels below the root the endpoint must list (0 = the root only).
    pub fn walk_depth(&self, max: u8) -> u8 {
        if self.segs.contains(&Seg::Any) {
            max
        } else {
            u8::try_from(self.segs.len().saturating_sub(1)).unwrap_or(u8::MAX).min(max)
        }
    }

    /// Whether a path relative to the root (`a/b/c.md`) matches.
    pub fn matches_rel(&self, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
        self.max_parts.is_none_or(|max| parts.len() <= max) && match_segs(&self.segs, &parts)
    }

    /// The part of an absolute path below the root; `None` when it is not below the root.
    pub fn rel_of<'p>(&self, path: &'p str) -> Option<&'p str> {
        let rest = path.strip_prefix(self.root.trim_end_matches('/'))?;
        rest.strip_prefix('/').filter(|r| !r.is_empty())
    }
}

/// Whether `parts` match `segs`, in segments × parts steps whatever the number of `**` (a
/// backtracking match takes exponential time on `**/**/**/…`).
fn match_segs(segs: &[Seg], parts: &[&str]) -> bool {
    // reach[j]: the segments so far match exactly `parts[..j]`
    let mut reach = vec![false; parts.len() + 1];
    reach[0] = true;
    for seg in segs {
        let mut next = vec![false; parts.len() + 1];
        match seg {
            // zero directories, or one more (never a dot directory)
            Seg::Any => {
                for j in 0..=parts.len() {
                    next[j] = reach[j] || (j > 0 && next[j - 1] && !parts[j - 1].starts_with('.'));
                }
            }
            Seg::Pat(alts) => {
                for j in 1..=parts.len() {
                    next[j] = reach[j - 1] && alts.iter().any(|a| segment_matches(a, parts[j - 1]));
                }
            }
        }
        if !next.contains(&true) {
            return false;
        }
        reach = next;
    }
    reach[parts.len()]
}

/// Most alternatives one segment's braces expand to; the rest are ignored.
pub const MAX_ALTERNATIVES: usize = 256;
/// Deepest brace nesting that expands; braces nested deeper stay literal, so the expansion's
/// recursion (and stack use) is bounded whatever the pattern.
pub const MAX_BRACE_NESTING: usize = 16;

/// `*.{md,txt}` → `["*.md", "*.txt"]`; nested and repeated groups expand, to at most
/// [`MAX_ALTERNATIVES`] distinct results. An unbalanced `{` or a group without a comma stays
/// literal, and so does a group nested deeper than [`MAX_BRACE_NESTING`].
///
/// The groups are combined left to right and duplicates are removed after each one, so the work
/// grows with the number of groups times the cap, never with the number of branches: `{a,}`
/// repeated forty times has 2^40 branches but only 41 results.
fn expand_braces(s: &str) -> Vec<String> {
    expand_nested(s, 1)
}

/// [`expand_braces`] for a group's contents at nesting `level` (the top is 1).
fn expand_nested(s: &str, level: usize) -> Vec<String> {
    if level > MAX_BRACE_NESTING {
        return vec![s.to_owned()];
    }
    let mut out = vec![String::new()];
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        let mut depth = 0;
        let mut close = None;
        let mut commas = Vec::new();
        for (i, c) in rest[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                ',' if depth == 1 => commas.push(open + i),
                _ => {}
            }
        }
        let Some(close) = close else { break };
        if commas.is_empty() {
            // `{x}` is not a choice: keep it literal
            append(&mut out, &rest[..=close]);
        } else {
            append(&mut out, &rest[..open]);
            let starts = std::iter::once(open + 1).chain(commas.iter().map(|c| c + 1));
            let ends = commas.iter().copied().chain(std::iter::once(close));
            // the alternatives are capped too, so a wide group never builds more than the cap
            let alts = distinct(starts.zip(ends).flat_map(|(b, e)| expand_nested(&rest[b..e], level + 1)));
            out = distinct(out.iter().flat_map(|p| alts.iter().map(move |a| format!("{p}{a}"))));
        }
        rest = &rest[close + 1..];
    }
    append(&mut out, rest);
    out
}

fn append(out: &mut [String], text: &str) {
    for o in out {
        o.push_str(text);
    }
}

/// The first [`MAX_ALTERNATIVES`] distinct strings, in order.
fn distinct(all: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    all.filter(|t| seen.insert(t.clone())).take(MAX_ALTERNATIVES).collect()
}

/// One segment against one name, with the dotfile rule.
pub fn segment_matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    matches(pattern, name)
}

/// `*` and `?` wildcard match of one name (no `/`, no dotfile rule).
pub fn matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Expands `~` and resolves a relative path against `base` (the config directory).
pub fn resolve_path(p: &str, home: Option<&str>, base: Option<&str>) -> String {
    let e = expand_home(p, home);
    match base {
        Some(b) if !e.starts_with('/') => format!("{}/{}", b.trim_end_matches('/'), e.trim_start_matches("./")),
        _ => e,
    }
}

/// `~` or `~/x` → home; `~user` is left alone.
pub fn expand_home(p: &str, home: Option<&str>) -> String {
    match (home, p.strip_prefix('~')) {
        (Some(h), Some("")) => h.to_owned(),
        (Some(h), Some(rest)) if rest.starts_with('/') => format!("{}{rest}", h.trim_end_matches('/')),
        _ => p.to_owned(),
    }
}

/// One directory entry, as reported by the lister endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path relative to the listed root, `/`-separated.
    pub rel: String,
    pub is_dir: bool,
    /// Modification time, seconds since the Unix epoch (0 if unknown).
    pub mtime: u64,
}

/// A matched file or folder, or a directory holding matches (with `hierarchy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Leaf { path: String, name: String, is_dir: bool, mtime: u64 },
    Dir { name: String, children: Vec<Node> },
}

/// How a listing becomes entries.
#[derive(Debug, Clone, Copy)]
pub struct Build {
    pub kind: EntryKind,
    pub hierarchy: bool,
    pub sort: PopSort,
}

/// Turns a listing into menu entries: filter by pattern and kind, nest (with `hierarchy`), sort.
/// `label_of(path)` gives the label the entry will show, which is what name sorting uses.
pub fn build(glob: &Glob, entries: &[Entry], opts: Build, label_of: &dyn Fn(&str) -> String) -> Vec<Node> {
    let root = glob.root.trim_end_matches('/');
    let mut top = Vec::new();
    for e in entries {
        let wanted = match opts.kind {
            EntryKind::File => !e.is_dir,
            EntryKind::Dir => e.is_dir,
            EntryKind::Any => true,
        };
        if !wanted || !glob.matches_rel(&e.rel) {
            continue;
        }
        let mut parts: Vec<&str> = e.rel.split('/').collect();
        let name = parts.pop().unwrap_or(&e.rel).to_owned();
        let leaf = Node::Leaf { path: format!("{root}/{}", e.rel), name, is_dir: e.is_dir, mtime: e.mtime };
        if opts.hierarchy {
            insert(&mut top, &parts, leaf);
        } else {
            top.push(leaf);
        }
    }
    sort(&mut top, opts.sort, label_of);
    top
}

fn insert(level: &mut Vec<Node>, dirs: &[&str], leaf: Node) {
    let Some((first, rest)) = dirs.split_first() else {
        level.push(leaf);
        return;
    };
    let pos = level.iter().position(|n| matches!(n, Node::Dir { name, .. } if name == first));
    let idx = pos.unwrap_or_else(|| {
        level.push(Node::Dir { name: (*first).to_owned(), children: Vec::new() });
        level.len() - 1
    });
    if let Node::Dir { children, .. } = &mut level[idx] {
        insert(children, rest, leaf);
    }
}

/// Sort key: modification time, label, and the path as a final tie-break so the order is total.
fn sort_key(n: &Node, label_of: &dyn Fn(&str) -> String) -> (u64, String, String) {
    match n {
        Node::Leaf { path, mtime, .. } => (*mtime, label_of(path), path.clone()),
        Node::Dir { name, .. } => (0, name.clone(), String::new()),
    }
}

fn sort(level: &mut Vec<Node>, how: PopSort, label_of: &dyn Fn(&str) -> String) {
    if how != PopSort::None {
        let mut keyed: Vec<((u64, String, String), Node)> =
            level.drain(..).map(|n| (sort_key(&n, label_of), n)).collect();
        let by_label =
            |a: &(u64, String, String), b: &(u64, String, String)| natural::cmp(&a.1, &b.1).then_with(|| a.2.cmp(&b.2));
        match how {
            PopSort::Newest => keyed.sort_by(|a, b| b.0.0.cmp(&a.0.0).then_with(|| by_label(&a.0, &b.0))),
            PopSort::Oldest => keyed.sort_by(|a, b| a.0.0.cmp(&b.0.0).then_with(|| by_label(&a.0, &b.0))),
            PopSort::Name | PopSort::None => keyed.sort_by(|a, b| by_label(&a.0, &b.0)),
        }
        level.extend(keyed.into_iter().map(|(_, n)| n));
    }
    for n in level {
        if let Node::Dir { children, .. } = n {
            sort(children, how, label_of);
        }
    }
}

/// Splits command output or file text into `(label, value)` entries: one per non-empty line,
/// `label<TAB>value` splits, a plain line is both. At most `max` entries.
pub fn lines(text: &str, max: usize) -> Vec<(String, String)> {
    text.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
        .take(max)
        .map(|l| match l.split_once('\t') {
            Some((label, value)) => (label.trim().to_owned(), value.trim().to_owned()),
            None => (l.trim().to_owned(), l.trim().to_owned()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gensystray_config::testkit::Rng;

    /// Adversarial review, R6: deeply nested braces fit a small thread stack. A stack overflow
    /// aborts the process, so a child copy of this test runs the expansion.
    #[test]
    fn deep_brace_nesting_fits_a_small_stack() {
        const CHILD: &str = "GENSYSTRAY_BRACES_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let name = std::thread::current().name().unwrap().to_owned();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "brace expansion failed on a 2 MiB stack ({}): {}",
                result.status,
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let pattern = format!("{}b{}", "{a,".repeat(10_000), "}".repeat(10_000));
                let all = expand_braces(&pattern);
                assert!(all.len() <= MAX_ALTERNATIVES && all[0] == "a", "{:?}", &all[..2]);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn braces_nested_too_deep_stay_literal() {
        let nest = |n: usize| format!("{}b{}", "{a,".repeat(n), "}".repeat(n));
        assert_eq!(expand_braces(&nest(MAX_BRACE_NESTING)), ["a", "b"]);
        let deep = expand_braces(&nest(MAX_BRACE_NESTING + 1));
        assert_eq!(deep, ["a", format!("{}b{}", "{a,", "}").as_str()]);
        // a wide group of one repeated choice builds one result, not one per branch
        assert_eq!(expand_braces(&format!("{{{}}}", vec!["x"; 100_000].join(","))), ["x"]);
    }

    fn g(p: &str) -> Glob {
        Glob::parse(p, Some("/home/u"), Some("/cfg"))
    }

    #[test]
    fn star_and_question_mark() {
        assert!(matches("*.md", "notes.md"));
        assert!(matches("a?c", "abc"));
        assert!(!matches("*.md", "notes.mdx"));
        assert!(matches("*", ""));
        assert!(matches("*a*b", "xxaybyb"));
    }

    #[test]
    fn dotfiles_only_when_asked() {
        assert!(!segment_matches("*.md", ".secret.md"));
        assert!(segment_matches(".*.md", ".secret.md"));
        assert!(!g("~/n/*").matches_rel(".git"));
    }

    #[test]
    fn root_stops_at_the_first_wildcard() {
        assert_eq!(g("~/projects/*").root, "/home/u/projects");
        assert_eq!(g("~/projects/*/.git/HEAD").root, "/home/u/projects");
        assert_eq!(g("docs/*.pdf").root, "/cfg/docs");
        assert_eq!(g("/etc/hosts").root, "/etc");
        assert_eq!(g("/*").root, "/");
    }

    #[test]
    fn wildcards_in_any_segment() {
        let p = g("~/projects/*/.git/HEAD");
        assert_eq!(p.walk_depth(8), 2);
        assert!(p.matches_rel("alpha/.git/HEAD"));
        assert!(!p.matches_rel("alpha/.git/config"));
        assert!(!p.matches_rel("alpha/HEAD"));
    }

    #[test]
    fn double_star_spans_directories_but_not_dot_dirs() {
        let p = g("~/n/**/*.md");
        assert_eq!(p.walk_depth(8), 8);
        assert!(p.matches_rel("a.md"));
        assert!(p.matches_rel("x/y/a.md"));
        assert!(!p.matches_rel(".obsidian/a.md"));
        assert!(!p.matches_rel("x/a.txt"));
    }

    #[test]
    fn brace_expansion_is_bounded() {
        let t = std::time::Instant::now();
        assert_eq!(expand_braces(&"{a,b}".repeat(30)).len(), MAX_ALTERNATIVES);
        // few distinct results from very many branches (found by the second review)
        assert_eq!(expand_braces(&"{a,a}".repeat(40)), ["a".repeat(40)]);
        // every distinct result is kept, however many branches lead to it
        let all = expand_braces(&"{a,}".repeat(40));
        assert_eq!(all.len(), 41);
        assert!((0..=40).all(|n| all.contains(&"a".repeat(n))));
        assert_eq!(expand_braces(&"{x,{a,}}".repeat(30)).len(), MAX_ALTERNATIVES);
        assert!(t.elapsed() < std::time::Duration::from_secs(1), "{:?}", t.elapsed());
    }

    #[test]
    fn braces_expand() {
        assert_eq!(expand_braces("*.{md,txt}"), ["*.md", "*.txt"]);
        assert_eq!(expand_braces("{a,b}{1,2}"), ["a1", "a2", "b1", "b2"]);
        assert_eq!(expand_braces("x{y}z"), ["x{y}z"]);
        assert_eq!(expand_braces("open{"), ["open{"]);
        assert_eq!(expand_braces("{a,{b,c}}d{e}"), ["ad{e}", "bd{e}", "cd{e}"]);
        assert_eq!(expand_braces("{a,b}x{"), ["ax{", "bx{"]);
        assert!(g("~/n/*.{md,txt}").matches_rel("a.txt"));
    }

    fn e(rel: &str, is_dir: bool, mtime: u64) -> Entry {
        Entry { rel: rel.into(), is_dir, mtime }
    }

    fn names(nodes: &[Node]) -> Vec<String> {
        nodes
            .iter()
            .map(|n| match n {
                Node::Leaf { name, .. } => name.clone(),
                Node::Dir { name, .. } => format!("{name}/"),
            })
            .collect()
    }

    fn base(p: &str) -> String {
        p.rsplit('/').next().unwrap_or(p).to_owned()
    }

    #[test]
    fn folders_natural_sort_and_newest_first() {
        let entries =
            vec![e("readme.txt", false, 5), e("alpha", true, 1), e("beta", true, 3), e("gamma project", true, 2)];
        let dirs = Build { kind: EntryKind::Dir, hierarchy: false, sort: PopSort::Name };
        assert_eq!(names(&build(&g("~/p/*"), &entries, dirs, &base)), ["alpha", "beta", "gamma project"]);
        let newest = Build { sort: PopSort::Newest, ..dirs };
        assert_eq!(names(&build(&g("~/p/*"), &entries, newest, &base)), ["beta", "gamma project", "alpha"]);
        let files = vec![e("file10", false, 0), e("file2", false, 0), e("file1", false, 0)];
        let any = Build { kind: EntryKind::File, hierarchy: false, sort: PopSort::Name };
        assert_eq!(names(&build(&g("~/p/*"), &files, any, &base)), ["file1", "file2", "file10"]);
    }

    #[test]
    fn hierarchy_nests_by_directory() {
        let entries = vec![e("b.md", false, 0), e("sub", true, 0), e("sub/z.md", false, 0), e("sub/a.md", false, 0)];
        let opts = Build { kind: EntryKind::File, hierarchy: true, sort: PopSort::Name };
        let tree = build(&g("~/n/**/*.md"), &entries, opts, &base);
        assert_eq!(names(&tree), ["b.md", "sub/"]);
        let Node::Dir { children, .. } = &tree[1] else { panic!() };
        assert_eq!(names(children), ["a.md", "z.md"]);
    }

    #[test]
    fn lines_split_on_tab() {
        assert_eq!(
            lines("web\tabc123\n\n  db  \r\n", 10),
            [("web".to_owned(), "abc123".to_owned()), ("db".to_owned(), "db".to_owned())]
        );
        assert_eq!(lines("a\nb\nc", 2).len(), 2);
    }

    /// The obvious exponential definition of `*` and `?`.
    fn reference(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|k| reference(rest, &n[k..])),
            Some(('?', rest)) => !n.is_empty() && reference(rest, &n[1..]),
            Some((c, rest)) => n.first() == Some(c) && reference(rest, &n[1..]),
        }
    }

    /// Property (b): the linear matcher agrees with the reference on random patterns and names.
    #[test]
    fn matcher_agrees_with_the_reference() {
        let mut rng = Rng::new(7);
        for _ in 0..20_000 {
            let p = rng.word(&['a', 'b', '*', '?'], 7);
            let n = rng.word(&['a', 'b'], 8);
            let (pc, nc): (Vec<char>, Vec<char>) = (p.chars().collect(), n.chars().collect());
            assert_eq!(matches(&p, &n), reference(&pc, &nc), "{p:?} vs {n:?}");
        }
    }

    /// Seventh review, finding 13: several `**` match in segments × parts steps (backtracking took
    /// exponential time on `**/**/…` against a deep path that does not match).
    #[test]
    fn several_double_stars_match_in_bounded_time() {
        let g = Glob::parse(&format!("/r/{}x", "**/".repeat(12)), None, None);
        let start = std::time::Instant::now();
        assert!(!g.matches_rel(&format!("{}y", "d/".repeat(40))));
        assert!(g.matches_rel(&format!("{}x", "d/".repeat(40))));
        assert!(start.elapsed() < std::time::Duration::from_secs(1), "{:?}", start.elapsed());
    }

    /// `**` agrees with "any number of non-dot directories, then the rest".
    #[test]
    fn double_star_agrees_with_the_reference() {
        let mut rng = Rng::new(11);
        let g = Glob::parse("/r/**/a*", None, None);
        for _ in 0..5_000 {
            let segs: Vec<String> =
                (0..rng.below(4)).map(|_| rng.word(&['a', 'b', '.'], 3)).filter(|s| !s.is_empty()).collect();
            let rel = segs.join("/");
            let expected = segs
                .split_last()
                .is_some_and(|(last, dirs)| segment_matches("a*", last) && dirs.iter().all(|d| !d.starts_with('.')));
            assert_eq!(g.matches_rel(&rel), expected, "{rel:?}");
        }
    }
}

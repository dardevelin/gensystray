// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Placeholder templates (`{filepath}`, `{filename}`, `{value}`, ...) in commands and labels.
//!
//! A template is split into parts once, at parse time. In a shell command a placeholder is not
//! replaced by its value: it becomes a reference to an environment variable (`{value}` →
//! `$GST_VALUE`), and the runner puts the value in the child's environment. The value is never part
//! of the script text, and the shell does not parse the result of a variable expansion as shell
//! syntax. So a value is always one argument, and it is never read as code, with exceptions the
//! command itself chooses: a placeholder written as the command name (`{filepath}` alone runs that
//! file, as a scripts folder intends), and a command that evaluates the value again: `eval`,
//! `sh -c "$x"`, and arithmetic, because bash evaluates `a[$(cmd)]` in `$((...))`, `((...))`,
//! `let` and `[[ ... -eq ... ]]`. A placeholder written inside `$((...))` or `((...))` is refused
//! for that reason; a value used in arithmetic through a variable must be checked to be a number
//! first. The macOS terminal wrapper writes the values into its script file with the
//! runner's `sh_quote`, the function proved in `proofs/ShQuote.lean`.
//!
//! The quote context of each placeholder only decides how the reference is written, so that the
//! value stays one word:
//!
//! | context | `x{v}y` renders as |
//! |---|---|
//! | unquoted | `x"${GST_V}"y` |
//! | `'...'` | `'x'"${GST_V}"'y'` (close, expand, reopen) |
//! | `"..."` or a heredoc | `"x${GST_V}y"` |
//!
//! Inside `$(...)` and backticks the context starts again, as in the shell. Templates with
//! placeholders run under `/bin/sh`: `${NAME}` is POSIX syntax.

use std::fmt::{self, Write as _};

/// A value that a template can refer to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Var {
    /// `{filepath}`: absolute path of the file.
    FilePath,
    /// `{filename}`: base name with extension.
    FileName,
    /// `{name}`: base name without its last extension.
    Name,
    /// `{dir}`: path of the parent directory.
    Dir,
    /// `{label}`: the label part of a populated line.
    Label,
    /// `{value}`: an emit payload, or the value part of a populated line.
    Value,
}

impl Var {
    pub const fn token(self) -> &'static str {
        match self {
            Var::FilePath => "{filepath}",
            Var::FileName => "{filename}",
            Var::Name => "{name}",
            Var::Dir => "{dir}",
            Var::Label => "{label}",
            Var::Value => "{value}",
        }
    }

    /// Environment variable that carries the same value for child processes.
    pub const fn env(self) -> &'static str {
        match self {
            Var::FilePath => "GST_FILEPATH",
            Var::FileName => "GST_FILENAME",
            Var::Name => "GST_NAME",
            Var::Dir => "GST_DIR",
            Var::Label => "GST_LABEL",
            Var::Value => "GST_VALUE",
        }
    }

    pub const ALL: [Var; 6] = [Var::FilePath, Var::FileName, Var::Name, Var::Dir, Var::Label, Var::Value];
}

/// Shell quote context of a placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quote {
    None,
    Single,
    Double,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Lit(String),
    Var(Var, Quote),
}

/// A parsed template. With no placeholders it is a plain literal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Template {
    parts: Vec<Part>,
}

/// Why a template was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    /// Byte offset of the placeholder inside the template text.
    pub offset: usize,
    pub var: Var,
    pub reason: &'static str,
    /// What to write instead.
    pub help: String,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` {}", self.var.token(), self.reason)
    }
}

/// The check to write before using a value as a number (see [`TemplateError`] for arithmetic).
fn number_check(env: &str) -> String {
    format!("check that it is a number first: case ${env} in ''|*[!0-9]*) exit 1;; esac; then use ${env}")
}

/// The values available when a template is rendered.
#[derive(Debug, Clone, Copy, Default)]
pub struct Vars<'a> {
    pub filepath: Option<&'a str>,
    pub filename: Option<&'a str>,
    pub name: Option<&'a str>,
    pub dir: Option<&'a str>,
    pub label: Option<&'a str>,
    pub value: Option<&'a str>,
}

impl<'a> Vars<'a> {
    pub fn get(&self, v: Var) -> &'a str {
        self.opt(v).unwrap_or("")
    }

    /// The value of `v`, if this context has one.
    pub fn opt(&self, v: Var) -> Option<&'a str> {
        match v {
            Var::FilePath => self.filepath,
            Var::FileName => self.filename,
            Var::Name => self.name,
            Var::Dir => self.dir,
            Var::Label => self.label,
            Var::Value => self.value,
        }
    }

    /// The file placeholders of `path`.
    pub fn file(path: &'a str) -> Self {
        let filename = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
        let name = match filename.rfind('.') {
            Some(i) if i > 0 => &filename[..i],
            _ => filename,
        };
        let dir = path.trim_end_matches('/').rsplit_once('/').map_or("", |(d, _)| if d.is_empty() { "/" } else { d });
        Self { filepath: Some(path), filename: Some(filename), name: Some(name), dir: Some(dir), ..Self::default() }
    }
}

/// A placeholder problem found by [`check_placeholders`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceholderIssue {
    /// A known placeholder in a context where it has no value.
    NotHere { offset: usize, var: Var },
    /// `{word}` that is not a placeholder but looks like a misspelt one.
    Unknown { offset: usize, word: String, suggestion: Var },
}

/// Finds placeholders used where they have no value, and `{words}` close to a placeholder name.
/// Other `{...}` text is left alone, so `awk '{print $3}'` and `{{.Names}}` stay quiet.
pub fn check_placeholders(s: &str, allowed: &[Var]) -> Vec<PlaceholderIssue> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(rel) = s[i..].find('{') {
        let start = i + rel;
        i = start + 1;
        let Some(len) = s[start + 1..].find('}') else { break };
        let word = &s[start + 1..start + 1 + len];
        if word.is_empty() || !word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
            continue;
        }
        if let Some(var) = Var::ALL.into_iter().find(|v| &v.token()[1..v.token().len() - 1] == word) {
            if !allowed.contains(&var) {
                out.push(PlaceholderIssue::NotHere { offset: start, var });
            }
            continue;
        }
        let close = allowed
            .iter()
            .copied()
            .map(|v| (distance(word, &v.token()[1..v.token().len() - 1]), v))
            .filter(|(dist, _)| *dist <= 2 || (word.len() > 3 && v_name_contains(word)))
            .min_by_key(|(dist, _)| *dist);
        if let Some((_, suggestion)) = close {
            out.push(PlaceholderIssue::Unknown { offset: start, word: word.to_owned(), suggestion });
        }
    }
    out
}

/// `dirname`, `basename`, `path`, `file`… are common guesses for the file placeholders.
fn v_name_contains(word: &str) -> bool {
    ["dir", "name", "path", "file", "label", "value"].iter().any(|k| word.contains(k))
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn find_var(s: &str, allowed: &[Var]) -> Option<Var> {
    Var::ALL.into_iter().find(|v| allowed.contains(v) && s.starts_with(v.token()))
}

impl Template {
    /// A template with no placeholders.
    pub fn literal(s: impl Into<String>) -> Self {
        Self { parts: vec![Part::Lit(s.into())] }
    }

    /// Parses a non-shell template (labels, argv elements, emit values). Only `allowed` placeholders
    /// are recognised; any other `{...}` text stays literal (v2 behaviour, so `awk '{print $3}'` works).
    pub fn parse_plain(s: &str, allowed: &[Var]) -> Self {
        let mut t = Self::default();
        let mut lit = String::new();
        let mut i = 0;
        while i < s.len() {
            if let Some(v) = find_var(&s[i..], allowed) {
                t.flush(&mut lit);
                t.parts.push(Part::Var(v, Quote::None));
                i += v.token().len();
            } else {
                let c = s[i..].chars().next().expect("in bounds");
                lit.push(c);
                i += c.len_utf8();
            }
        }
        t.flush(&mut lit);
        t
    }

    /// Parses a shell template, recording the quote context of each placeholder.
    ///
    /// The context only decides how the variable reference is written (see the module docs); it is
    /// never needed for safety, because the value itself is not in the script. A context this lexer
    /// gets wrong gives wrong quoting at worst (word splitting, or the literal text `${GST_VALUE}`),
    /// never code. Refused, because the reference would not expand: a placeholder right after a
    /// backslash inside `"..."` or a heredoc, and one in a heredoc with a quoted delimiter.
    #[expect(clippy::many_single_char_names, reason = "a small hand-written lexer; short names read best")]
    pub fn parse_shell(s: &str, allowed: &[Var]) -> Result<Self, TemplateError> {
        #[derive(Clone, Copy, PartialEq, Default)]
        enum St {
            #[default]
            Normal,
            Single,
            Double,
            /// The body of a heredoc: no quote characters, `$` expands.
            Heredoc,
        }
        let b = s.as_bytes();
        let mut t = Self::default();
        let mut lit = String::new();
        let mut st = St::Normal;
        // `$(`, `(` and backtick levels: the byte that closes each, the state to return to, whether
        // it is arithmetic (`$((`, `((`), where `<<` is a shift and never a heredoc, and the heredoc
        // to resume when the level started inside a heredoc body.
        let mut levels: Vec<Level<St>> = Vec::new();
        let mut comment = false;
        // heredocs announced on the current line: delimiter, quoted (no expansion), `<<-`
        let mut pending: std::collections::VecDeque<(String, bool, bool)> = std::collections::VecDeque::new();
        // the heredoc whose body is being read
        let mut here: Option<(String, bool, bool)> = None;
        let mut i = 0;
        while i < s.len() {
            // a heredoc body ends at a line that is exactly its delimiter
            if st == St::Heredoc
                && (i == 0 || b[i - 1] == b'\n')
                && let Some((delim, _, strip)) = &here
            {
                let line = s[i..].split('\n').next().unwrap_or("");
                let body = if *strip { line.trim_start_matches('\t') } else { line };
                if body == delim {
                    lit.push_str(line);
                    i += line.len();
                    here = None;
                    st = St::Normal;
                    continue;
                }
            }
            if let Some(v) = find_var(&s[i..], allowed) {
                let tok = v.token();
                if comment {
                    // inert text: keep it as written
                    lit.push_str(tok);
                    i += tok.len();
                    continue;
                }
                let q = match st {
                    St::Normal => Quote::None,
                    St::Single => Quote::Single,
                    St::Double | St::Heredoc => Quote::Double,
                };
                if st == St::Heredoc && here.as_ref().is_some_and(|h| h.1) {
                    return Err(TemplateError {
                        offset: i,
                        var: v,
                        reason: "cannot be used inside a quoted heredoc (<<'END'): its text is not expanded",
                        help: "remove the quotes around the heredoc's delimiter (<<END)".into(),
                    });
                }
                // bash evaluates the text of an arithmetic expression, array subscripts and the
                // `$(...)` in them included: a value there could run commands
                if st == St::Normal && arith(&levels) {
                    return Err(TemplateError {
                        offset: i,
                        var: v,
                        reason: "cannot be used inside $((...)) or ((...)): the shell evaluates it as an expression",
                        help: number_check(v.env()),
                    });
                }
                let backslashes = b[..i].iter().rev().take_while(|&&c| c == b'\\').count();
                if q == Quote::Double && backslashes % 2 == 1 {
                    return Err(TemplateError {
                        offset: i,
                        var: v,
                        reason: "cannot follow a backslash inside \"...\"",
                        help: format!("write ${} there instead, or remove the backslash", v.env()),
                    });
                }
                t.flush(&mut lit);
                t.parts.push(Part::Var(v, q));
                i += tok.len();
                continue;
            }
            let c = s[i..].chars().next().expect("in bounds");
            let next = b.get(i + 1).copied();
            let prev = if i == 0 { None } else { Some(b[i - 1]) };
            let mut step = c.len_utf8();
            if comment {
                if c == '\n' {
                    comment = false;
                    if !arith(&levels)
                        && let Some(h) = pending.pop_front()
                    {
                        here = Some(h);
                        st = St::Heredoc;
                    }
                }
            } else {
                match st {
                    St::Normal => match c {
                        // `\{value}` stays literal text, as `\{` is a plain `{` to the shell
                        '\\' => step += s[i + 1..].chars().next().map_or(0, char::len_utf8),
                        '\'' => st = St::Single,
                        '"' => st = St::Double,
                        '`' if levels.last().is_some_and(|l| l.close == b'`') => {
                            st = close_level(&mut levels, &mut here);
                        }
                        '`' => levels.push(Level::new(b'`', St::Normal, false)),
                        '$' if next == Some(b'(') && b.get(i + 2) == Some(&b'(') => {
                            levels.push(Level::new(b')', St::Normal, true));
                            levels.push(Level::new(b')', St::Normal, true));
                            step = 3;
                        }
                        '$' if next == Some(b'(') => {
                            levels.push(Level::new(b')', St::Normal, false));
                            step = 2;
                        }
                        '(' if next == Some(b'(') || arith(&levels) => {
                            levels.push(Level::new(b')', St::Normal, true));
                        }
                        '(' => levels.push(Level::new(b')', St::Normal, false)),
                        ')' if levels.last().is_some_and(|l| l.close == b')') => {
                            st = close_level(&mut levels, &mut here);
                        }
                        '#' if prev.is_none_or(|p| p.is_ascii_whitespace() || p == b';') => comment = true,
                        // `<<WORD` starts a heredoc; `<<<` is a here-string; inside `$((...))` and
                        // `((...))` `<<` is a shift
                        '<' if next == Some(b'<') && b.get(i + 2) == Some(&b'<') => step = 3,
                        '<' if next == Some(b'<') && !arith(&levels) => {
                            let mut j = i + 2;
                            let strip = b.get(j) == Some(&b'-');
                            j += usize::from(strip);
                            while b.get(j).is_some_and(|c| *c == b' ' || *c == b'\t') {
                                j += 1;
                            }
                            let (delim, quoted, end) = heredoc_word(s, j);
                            // `<<''` is a heredoc too: it ends at the first empty line
                            if !delim.is_empty() || quoted {
                                pending.push_back((delim, quoted, strip));
                            }
                            step = end - i;
                        }
                        '\n' if !arith(&levels) && !pending.is_empty() => {
                            here = pending.pop_front();
                            st = St::Heredoc;
                        }
                        _ => {}
                    },
                    St::Single => {
                        if c == '\'' {
                            st = St::Normal;
                        }
                    }
                    St::Double => match c {
                        '\\' => step += usize::from(next.is_some_and(|n| matches!(n, b'$' | b'`' | b'"' | b'\\'))),
                        '"' => st = St::Normal,
                        // a substitution inside "..." starts a new quoting level
                        '`' => {
                            levels.push(Level::new(b'`', St::Double, false));
                            st = St::Normal;
                        }
                        '$' if next == Some(b'(') && b.get(i + 2) == Some(&b'(') => {
                            levels.push(Level::new(b')', St::Double, true));
                            levels.push(Level::new(b')', St::Normal, true));
                            st = St::Normal;
                            step = 3;
                        }
                        '$' if next == Some(b'(') => {
                            levels.push(Level::new(b')', St::Double, false));
                            st = St::Normal;
                            step = 2;
                        }
                        _ => {}
                    },
                    // an unquoted heredoc expands `$(...)` and backticks, which may hold heredocs of their own
                    St::Heredoc if here.as_ref().is_some_and(|h| !h.1) => match c {
                        '\\' => step += usize::from(next.is_some_and(|n| matches!(n, b'$' | b'`' | b'\\'))),
                        '`' => {
                            levels.push(Level { here: here.take(), ..Level::new(b'`', St::Heredoc, false) });
                            st = St::Normal;
                        }
                        '$' if next == Some(b'(') && b.get(i + 2) == Some(&b'(') => {
                            levels.push(Level { here: here.take(), ..Level::new(b')', St::Heredoc, true) });
                            levels.push(Level::new(b')', St::Normal, true));
                            st = St::Normal;
                            step = 3;
                        }
                        '$' if next == Some(b'(') => {
                            levels.push(Level { here: here.take(), ..Level::new(b')', St::Heredoc, false) });
                            st = St::Normal;
                            step = 2;
                        }
                        _ => {}
                    },
                    St::Heredoc => {}
                }
            }
            lit.push_str(&s[i..(i + step).min(s.len())]);
            i += step;
        }
        t.flush(&mut lit);
        Ok(t)
    }

    fn flush(&mut self, lit: &mut String) {
        if !lit.is_empty() {
            self.parts.push(Part::Lit(std::mem::take(lit)));
        }
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub fn has_vars(&self) -> bool {
        self.parts.iter().any(|p| matches!(p, Part::Var(..)))
    }

    pub fn vars(&self) -> impl Iterator<Item = Var> + '_ {
        self.parts.iter().filter_map(|p| match p {
            Part::Var(v, _) => Some(*v),
            Part::Lit(_) => None,
        })
    }

    /// The original text, placeholders included.
    pub fn source(&self) -> String {
        self.parts
            .iter()
            .map(|p| match p {
                Part::Lit(s) => s.as_str(),
                Part::Var(v, _) => v.token(),
            })
            .collect()
    }

    /// Renders with raw values (labels, argv elements, emit payloads).
    pub fn render_plain(&self, vars: &Vars<'_>) -> String {
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(s) => out.push_str(s),
                Part::Var(v, _) => out.push_str(vars.get(*v)),
            }
        }
        out
    }

    /// Renders a shell template: each placeholder becomes a reference to its `GST_*` environment
    /// variable, quoted for its context. The values are passed in the environment, never in the script.
    pub fn render_shell(&self) -> String {
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(s) => out.push_str(s),
                Part::Var(v, q) => {
                    let name = v.env();
                    let _ = match q {
                        Quote::None => write!(out, "\"${{{name}}}\""),
                        Quote::Double => write!(out, "${{{name}}}"),
                        Quote::Single => write!(out, "'\"${{{name}}}\"'"),
                    };
                }
            }
        }
        out
    }
}

/// A `$(`, `(` or backtick level of [`Template::parse_shell`].
struct Level<S> {
    /// The byte that closes it.
    close: u8,
    /// The state to return to.
    ret: S,
    /// `$((`, `((`: `<<` is a shift here.
    arith: bool,
    /// The heredoc whose body this level interrupts: resumed when it closes.
    here: Option<(String, bool, bool)>,
}

impl<S> Level<S> {
    fn new(close: u8, ret: S, arith: bool) -> Self {
        Self { close, ret, arith, here: None }
    }
}

/// Closes the innermost level: returns its state, and resumes the heredoc it interrupted.
fn close_level<S: Copy + Default>(levels: &mut Vec<Level<S>>, here: &mut Option<(String, bool, bool)>) -> S {
    match levels.pop() {
        Some(l) => {
            if l.here.is_some() {
                *here = l.here;
            }
            l.ret
        }
        None => S::default(),
    }
}

/// Whether the innermost level is arithmetic.
fn arith<S>(levels: &[Level<S>]) -> bool {
    levels.last().is_some_and(|l| l.arith)
}

/// The heredoc delimiter word that starts at `start`: the word with its quotes removed, whether
/// any part was quoted (the body is then not expanded), and where the word ends. Quoted parts may
/// hold spaces (`<<'END MARK'`).
fn heredoc_word(s: &str, start: usize) -> (String, bool, usize) {
    let b = s.as_bytes();
    let mut delim = String::new();
    let mut quoted = false;
    let mut j = start;
    while j < b.len() {
        match b[j] {
            b'\'' => {
                quoted = true;
                let end = s[j + 1..].find('\'').map_or(s.len(), |e| j + 1 + e);
                delim.push_str(&s[j + 1..end]);
                j = (end + 1).min(s.len());
            }
            b'"' => {
                // inside "...", a backslash escapes `"`, `\`, `$` and backtick
                quoted = true;
                j += 1;
                while j < b.len() && b[j] != b'"' {
                    if b[j] == b'\\' && b.get(j + 1).is_some_and(|n| matches!(n, b'"' | b'\\' | b'$' | b'`')) {
                        j += 1;
                    }
                    let c = s[j..].chars().next().expect("in bounds");
                    delim.push(c);
                    j += c.len_utf8();
                }
                j = (j + 1).min(s.len());
            }
            b'\\' => {
                quoted = true;
                if let Some(c) = s[j + 1..].chars().next() {
                    delim.push(c);
                    j += 1 + c.len_utf8();
                } else {
                    j += 1;
                }
            }
            c if c.is_ascii_whitespace() || matches!(c, b';' | b'|' | b'&' | b'<' | b'>' | b'(' | b')') => break,
            _ => {
                let c = s[j..].chars().next().expect("in bounds");
                delim.push(c);
                j += c.len_utf8();
            }
        }
    }
    (delim, quoted, j)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Rng;

    const ALL: &[Var] = &[Var::FilePath, Var::FileName, Var::Value];

    fn render(tpl: &str) -> String {
        Template::parse_shell(tpl, ALL).unwrap().render_shell()
    }

    /// Runs `script` under /bin/sh with every `GST_*` placeholder variable set to `value`.
    fn run(script: &str, value: &str) -> String {
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .env("GST_FILEPATH", value)
            .env("GST_FILENAME", value)
            .env("GST_VALUE", value)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    const NASTY: &str = "a b'c\"d$(touch /tmp/gst_pwned)`id`\\e\n$HOME;*";

    #[test]
    fn renders_references_not_values() {
        assert_eq!(render("printf %s {value}"), r#"printf %s "${GST_VALUE}""#);
        assert_eq!(render("printf %s 'x{filename}y'"), r#"printf %s 'x'"${GST_FILENAME}"'y'"#);
        assert_eq!(render(r#"printf %s "x{value}y""#), r#"printf %s "x${GST_VALUE}y""#);
    }

    #[test]
    fn every_context_passes_the_value_unchanged() {
        assert_eq!(run(&render("printf %s {filepath}"), NASTY), NASTY);
        assert_eq!(run(&render("printf %s 'x{filename}y'"), NASTY), format!("x{NASTY}y"));
        assert_eq!(run(&render("printf %s \"x {value} $((1+1))\""), NASTY), format!("x {NASTY} 2"));
    }

    /// Both injections the v3.0.0-alpha.1 review found: a placeholder after `"$(...)"` and after a
    /// backslash inside "...".
    #[test]
    fn review_injections_are_closed() {
        let value = "'; echo INJECTED; #";
        assert_eq!(run(&render(r#"printf %s "$(true) 'x{value}'""#), value), format!(" 'x{value}'"));
        assert!(Template::parse_shell(r#"echo "v\{value}""#, ALL).is_err());
        assert!(Template::parse_shell(r#"echo "v\\{value}""#, ALL).is_ok());
    }

    #[test]
    fn placeholders_work_inside_substitutions() {
        assert_eq!(run(&render("printf %s \"$(printf %s {value})\""), "a  b"), "a  b");
        assert_eq!(run(&render("printf %s $(printf %s {value} | tr a b)"), "aa"), "bb");
        assert_eq!(run(&render("printf %s \"`printf %s {value}`\""), "a b"), "a b");
        assert_eq!(run(&render("cat <<E\n{value}\nE"), "x\nE\necho no"), "x\nE\necho no\n");
    }

    /// Second review, finding 8: `<<` in arithmetic is no heredoc, and a heredoc ends at its delimiter.
    #[test]
    fn heredocs_end_and_shifts_are_not_heredocs() {
        assert_eq!(run(&render("echo $((1 << 2))\nprintf '<%s>' {value}"), "one two"), "4\n<one two>");
        assert_eq!(run(&render("echo $(( 1<<3 ))\nprintf '<%s>' {value}"), "a b"), "8\n<a b>");
        assert_eq!(run(&render("cat <<E\n{value}\nE\nprintf '<%s>' {value}"), "a b"), "a b\n<a b>");
        assert_eq!(run(&render("cat <<-E\n\t{value}\n\tE\nprintf '<%s>' {value}"), "a b"), "a b\n<a b>");
        // `<<<` is a here-string (bash, zsh; dash has none): not a heredoc
        assert_eq!(render("cat <<< {value}"), r#"cat <<< "${GST_VALUE}""#);
        assert!(Template::parse_shell("cat <<'E'\n{value}\nE", ALL).is_err());
        assert!(Template::parse_shell("cat <<\"E\"\n{value}\nE", ALL).is_err());
        // third review: heredocs inside a subshell or a substitution, and quoted delimiters with spaces
        assert!(Template::parse_shell("(cat <<'E'\n{value}\nE\n)", ALL).is_err());
        assert!(Template::parse_shell("x=$(cat <<'E'\n{value}\nE\n)", ALL).is_err());
        assert_eq!(run(&render("(cat <<E\n{value}\nE\n)"), "a b"), "a b\n");
        assert_eq!(run(&render("echo \"$(cat <<E\n{value}\nE\n)\""), "a b"), "a b\n");
        assert_eq!(run(&render("cat <<'END MARK'\nabc\nEND MARK\nprintf '<%s>' {value}"), "one two"), "abc\n<one two>");
        assert_eq!(run(&render("echo \"$((2 << 1))\" {value}"), "x"), "4 x\n");
        // fourth review: empty and escaped quoted delimiters, and a quoted heredoc nested in an
        // unquoted one's substitution
        assert!(Template::parse_shell("cat <<''\n{value}\n\necho", ALL).is_err());
        assert!(Template::parse_shell("cat <<\"A\\\"B\"\n{value}\nA\"B", ALL).is_err());
        assert!(Template::parse_shell("cat <<O\n$(cat <<'I'\n{value}\nI\n)\nO", ALL).is_err());
        assert_eq!(run(&render("cat <<O\n[$(printf %s {value})]\nO\nprintf '<%s>' {value}"), "a  b"), "[a  b]\n<a  b>");
        assert_eq!(run(&render("cat <<O\n`printf %s {value}`\nO"), "a  b"), "a  b\n");
    }

    /// Fifth review: bash evaluates arithmetic text, `a[$(cmd)]` included, so no placeholder may
    /// be inside `$((...))` or `((...))`; the help shows the number check to write instead.
    #[test]
    fn placeholders_in_arithmetic_are_refused() {
        for t in [
            "echo $(( {value} + 1 ))",
            "(( {value} > 2 )) && echo big",
            "echo \"$(( {value} ))\"",
            "echo $(( (1 + {value}) ))",
        ] {
            let e = Template::parse_shell(t, ALL).expect_err(t);
            assert!(e.help.contains("case $GST_VALUE"), "{t}: {}", e.help);
        }
        // the shell's own arithmetic beside a placeholder still works
        assert_eq!(run(&render("echo $((1 + 2)) {value}"), "a"), "3 a\n");
        assert_eq!(run(&render("echo \"$(echo {value})\""), "$((1))"), "$((1))\n");
    }

    #[test]
    fn escaped_placeholder_stays_literal() {
        assert_eq!(run(&render(r"printf %s \{value}"), "v"), "{value}");
        assert_eq!(run(&render(r#"printf %s \"{value}"#), "v w"), "\"v w");
    }

    #[test]
    fn placeholder_in_a_comment_is_inert() {
        let t = Template::parse_shell("true # {value}", ALL).unwrap();
        assert!(!t.has_vars());
        assert_eq!(t.render_shell(), "true # {value}");
    }

    #[test]
    fn unknown_braces_stay_literal() {
        let t = Template::parse_shell("uptime | awk '{print $3}'", ALL).unwrap();
        assert!(!t.has_vars());
        assert_eq!(t.source(), "uptime | awk '{print $3}'");
    }

    #[test]
    fn placeholders_outside_allowed_set_stay_literal() {
        let t = Template::parse_plain("{value} {filename}", &[Var::FileName]);
        assert_eq!(t.render_plain(&Vars { filename: Some("n"), ..Vars::default() }), "{value} n");
    }

    #[test]
    fn source_round_trips() {
        let src = "notify-send 'New' \"{filename}\" {filepath}";
        assert_eq!(Template::parse_shell(src, ALL).unwrap().source(), src);
    }

    /// Random values in every context, through the real /bin/sh: no value ever runs a command, and in
    /// the contexts with a defined result the program receives the value unchanged.
    #[test]
    fn random_values_never_run_and_arrive_unchanged() {
        const ALPHABET: &[char] = &[
            'a', 'Z', ' ', '\t', '\n', '\'', '"', '$', '`', '\\', ';', '&', '|', '<', '>', '(', ')', '*', '?', '[',
            ']', '{', '}', '#', '~', '!', '%', '=', 'é', '😀',
        ];
        // (template, expected output for value v: None = not checked, only the marker)
        type Expect = fn(&str) -> Option<String>;
        let dir = std::env::temp_dir().join(format!("gst-tpl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join("ran");
        let m = mark.display().to_string();
        let contexts: &[(&str, Expect)] = &[
            ("printf %s {value}", |v| Some(v.to_owned())),
            ("printf %s 'x{value}y'", |v| Some(format!("x{v}y"))),
            ("printf %s \"x{value}y\"", |v| Some(format!("x{v}y"))),
            ("printf %s \"$(true) 'x{value}'\"", |v| Some(format!(" 'x{v}'"))),
            ("printf %s \"$(printf '%s.' {value})\"", |v| Some(format!("{v}."))),
            ("printf %s ${GST_UNSET_X:-{value}}", |_| None),
            ("printf %s `printf %s {value}`", |_| None),
            ("cat <<E\n{value}\nE", |v| Some(format!("{v}\n"))),
            ("cat <<E\n{value}\nE\nprintf %s {value}", |v| Some(format!("{v}\n{v}"))),
            ("echo $((1 << 1))\nprintf %s {value}", |v| Some(format!("2\n{v}"))),
            ("(cat <<E\n{value}\nE\n)", |v| Some(format!("{v}\n"))),
            ("cat <<'A B'\nx\nA B\nprintf %s {value}", |v| Some(format!("x\n{v}"))),
            ("cat <<O\n$(printf '[%s]' {value})\nO\nprintf %s {value}", |v| Some(format!("[{v}]\n{v}"))),
            ("true # {value}", |_| Some(String::new())),
        ];
        let mut rng = Rng::new(7);
        let mut values: Vec<String> = (0..60).map(|_| rng.word(ALPHABET, 12)).collect();
        values.extend([
            format!("$(touch {m})"),
            format!("`touch {m}`"),
            format!("'; touch {m}; '"),
            format!("\"; touch {m}; \""),
            format!("\\'; touch {m}; #"),
            format!("x\nE\ntouch {m}"),
        ]);
        for v in &values {
            for (tpl, expect) in contexts {
                let got = run(&render(tpl), v);
                assert!(!mark.exists(), "value {v:?} ran a command in {tpl:?}");
                if let Some(want) = expect(v) {
                    assert_eq!(got, want, "value {v:?} in {tpl:?}");
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

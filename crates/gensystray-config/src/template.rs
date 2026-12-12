// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Placeholder templates (`{filepath}`, `{filename}`, `{value}`, ...) and injection-safe shell splicing.
//!
//! A template is split into parts once, at parse time. For shell templates every placeholder also
//! records the POSIX `sh` quote context it sits in, so rendering can splice the value as one
//! single-quoted word whatever the surrounding quotes are:
//!
//! | context | `x{v}y` renders as |
//! |---|---|
//! | unquoted | `x'val'y` |
//! | `'...'` | `'x''val''y'` (close, insert, reopen) |
//! | `"..."` | `"x"'val'"y"` (close, insert, reopen) |
//!
//! Contexts that cannot be classified safely (backticks, `$(...)`, `${...}`, comments, heredocs) are
//! refused at parse time. Spliced templates must run under `/bin/sh`, never `$SHELL`: the quoting is POSIX
//! syntax, and shells such as fish or csh quote differently.

use std::fmt;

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
    pub context: &'static str,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` cannot be used inside {}", self.var.token(), self.context)
    }
}

/// A value that cannot be passed to a child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NulInValue(pub Var);

impl fmt::Display for NulInValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "value of `{}` contains a NUL byte", self.0.token())
    }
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

/// Single-quotes `s` for POSIX sh: `it's` → `'it'\''s'`.
pub fn sh_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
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
    #[expect(clippy::many_single_char_names, reason = "a small hand-written lexer; short names read best")]
    pub fn parse_shell(s: &str, allowed: &[Var]) -> Result<Self, TemplateError> {
        #[derive(Clone, Copy, PartialEq)]
        enum St {
            Normal,
            Single,
            Double,
        }
        let b = s.as_bytes();
        let mut t = Self::default();
        let mut lit = String::new();
        let mut st = St::Normal;
        // Constructs inside which a placeholder is refused, innermost last.
        let mut opaque: Vec<&'static str> = Vec::new();
        let mut comment = false;
        let mut heredoc_seen = false;
        let mut heredoc_active = false;
        let mut i = 0;
        while i < s.len() {
            if let Some(v) = find_var(&s[i..], allowed) {
                let context = if comment {
                    Some("a shell comment")
                } else if heredoc_active {
                    Some("a heredoc")
                } else {
                    opaque.last().copied()
                };
                if let Some(context) = context {
                    return Err(TemplateError { offset: i, var: v, context });
                }
                let q = match st {
                    St::Normal => Quote::None,
                    St::Single => Quote::Single,
                    St::Double => Quote::Double,
                };
                t.flush(&mut lit);
                t.parts.push(Part::Var(v, q));
                i += v.token().len();
                continue;
            }
            let c = s[i..].chars().next().expect("in bounds");
            let next = b.get(i + 1).copied();
            let prev = if i == 0 { None } else { Some(b[i - 1]) };
            let mut step = c.len_utf8();
            if comment {
                if c == '\n' {
                    comment = false;
                    if heredoc_seen {
                        heredoc_active = true;
                    }
                }
            } else {
                match st {
                    St::Normal => match c {
                        '\\' => step += s[i + 1..].chars().next().map_or(0, char::len_utf8),
                        '\'' => st = St::Single,
                        '"' => st = St::Double,
                        '`' => toggle(&mut opaque, "backticks"),
                        '$' if next == Some(b'(') => {
                            opaque.push("`$(...)`");
                            step = 2;
                        }
                        '$' if next == Some(b'{') => {
                            opaque.push("`${...}`");
                            step = 2;
                        }
                        '(' if !opaque.is_empty() => opaque.push("`$(...)`"),
                        ')' if opaque.last() == Some(&"`$(...)`") => {
                            opaque.pop();
                        }
                        '}' if opaque.last() == Some(&"`${...}`") => {
                            opaque.pop();
                        }
                        '#' if prev.is_none_or(|p| p.is_ascii_whitespace() || p == b';') => comment = true,
                        '<' if next == Some(b'<') => {
                            heredoc_seen = true;
                            step = 2;
                        }
                        '\n' if heredoc_seen => heredoc_active = true,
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
                        '`' => toggle(&mut opaque, "backticks"),
                        '$' if next == Some(b'(') => {
                            opaque.push("`$(...)`");
                            st = St::Normal; // `$(` inside "..." opens a new quoting level
                            step = 2;
                        }
                        '$' if next == Some(b'{') => {
                            opaque.push("`${...}`");
                            step = 2;
                        }
                        '}' if opaque.last() == Some(&"`${...}`") => {
                            opaque.pop();
                        }
                        _ => {}
                    },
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

    /// Renders a shell template, splicing each value as one single-quoted word.
    pub fn render_shell(&self, vars: &Vars<'_>) -> Result<String, NulInValue> {
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(s) => out.push_str(s),
                Part::Var(v, q) => {
                    let val = vars.get(*v);
                    if val.contains('\0') {
                        return Err(NulInValue(*v));
                    }
                    let quoted = sh_quote(val);
                    match q {
                        Quote::None => out.push_str(&quoted),
                        Quote::Single => {
                            out.push('\'');
                            out.push_str(&quoted);
                            out.push('\'');
                        }
                        Quote::Double => {
                            out.push('"');
                            out.push_str(&quoted);
                            out.push('"');
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

fn toggle(stack: &mut Vec<&'static str>, ctx: &'static str) {
    if stack.last() == Some(&ctx) {
        stack.pop();
    } else {
        stack.push(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Rng;

    const ALL: &[Var] = &[Var::FilePath, Var::FileName, Var::Value];

    fn shell(tpl: &str, value: &str) -> String {
        let t = Template::parse_shell(tpl, ALL).unwrap();
        t.render_shell(&Vars { filepath: Some(value), filename: Some(value), value: Some(value), ..Vars::default() })
            .unwrap()
    }

    /// Runs the rendered command under /bin/sh and returns what `printf %s` received.
    fn sh_output(script: &str) -> String {
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(script).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    const NASTY: &str = "a b'c\"d$(touch /tmp/gst_pwned)`id`\\e\n$HOME;*";

    #[test]
    fn unquoted_placeholder_is_one_word() {
        assert_eq!(sh_output(&shell("printf %s {filepath}", NASTY)), NASTY);
    }

    #[test]
    fn single_quoted_placeholder_is_safe() {
        assert_eq!(sh_output(&shell("printf %s 'x{filename}y'", NASTY)), format!("x{NASTY}y"));
    }

    #[test]
    fn double_quoted_placeholder_is_safe() {
        assert_eq!(sh_output(&shell("printf %s \"x {value} $((1+1))\"", NASTY)), format!("x {NASTY} 2"));
    }

    #[test]
    fn escaped_quote_does_not_confuse_context() {
        assert_eq!(sh_output(&shell(r#"printf %s \"{value}"#, "v w")), "\"v w");
    }

    #[test]
    fn refuses_placeholder_in_command_substitution() {
        let e = Template::parse_shell("echo $(cat {filepath})", ALL).unwrap_err();
        assert_eq!(e.context, "`$(...)`");
        assert!(Template::parse_shell("echo \"$(cat {filepath})\"", ALL).is_err());
        assert!(Template::parse_shell("echo `cat {filepath}`", ALL).is_err());
        assert!(Template::parse_shell("echo ${X:-{value}}", ALL).is_err());
    }

    #[test]
    fn allows_placeholder_after_closed_substitution() {
        assert!(Template::parse_shell("cd $(dirname x) && open {filepath}", ALL).is_ok());
    }

    #[test]
    fn refuses_placeholder_in_comment_and_heredoc() {
        assert!(Template::parse_shell("true # {value}", ALL).is_err());
        assert!(Template::parse_shell("cat <<E\n{value}\nE", ALL).is_err());
        assert!(Template::parse_shell("echo a#{value}", ALL).is_ok());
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
    fn refuses_nul_in_value() {
        let t = Template::parse_shell("echo {value}", ALL).unwrap();
        assert!(t.render_shell(&Vars { value: Some("a\0b"), ..Vars::default() }).is_err());
    }

    #[test]
    fn source_round_trips() {
        let src = "notify-send 'New' \"{filename}\" {filepath}";
        assert_eq!(Template::parse_shell(src, ALL).unwrap().source(), src);
    }

    /// The Lean model's `esc`, transliterated (proofs/ShQuote.lean).
    fn lean_sh_quote(v: &str) -> String {
        let esc: String = v.chars().map(|c| if c == '\'' { "'\\''".to_owned() } else { c.to_string() }).collect();
        format!("'{esc}'")
    }

    #[test]
    fn sh_quote_is_the_proved_function() {
        for v in ["", "it's", "''", NASTY, "a\\'b"] {
            assert_eq!(sh_quote(v), lean_sh_quote(v));
        }
    }

    /// Property (a): random values spliced in all three quoting contexts reach the program
    /// unchanged under the real /bin/sh. The proof covers the model; this checks the model.
    #[test]
    fn sh_quote_splices_survive_a_real_shell() {
        const ALPHABET: &[char] = &[
            'a', 'Z', ' ', '\t', '\n', '\'', '"', '$', '`', '\\', ';', '&', '|', '<', '>', '(', ')', '*', '?', '[',
            ']', '{', '}', '#', '~', '!', '%', '=', 'é', '😀',
        ];
        let contexts = ["printf %s {value}", "printf %s 'x{value}y'", "printf %s \"x{value}y\""];
        let mut rng = Rng::new(1);
        let mut script = String::new();
        let mut expected = Vec::new();
        for _ in 0..300 {
            let v = rng.word(ALPHABET, 11);
            for (i, ctx) in contexts.iter().enumerate() {
                script.push_str(&shell(ctx, &v));
                script.push_str("; printf '\\000'\n");
                expected.push(if i == 0 { v.clone() } else { format!("x{v}y") });
            }
        }
        let out = sh_output(&script);
        let got: Vec<&str> = out.split('\0').collect();
        assert_eq!(got.len(), expected.len() + 1, "one result per command");
        for (g, e) in got.iter().zip(&expected) {
            assert_eq!(g, e);
        }
    }
}

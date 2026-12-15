// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Placeholder templates (`{filepath}`, `{filename}`, `{value}`, ...) in commands and labels.
//!
//! A template is split into parts once, at parse time. In a shell command a placeholder is not
//! replaced by its value: it becomes a reference to an environment variable (`{value}` →
//! `$GST_VALUE`), and the runner puts the value in the child's environment. The value is never part
//! of the script text, so the shell never parses it as shell syntax, and the quoting below keeps it
//! one word.
//!
//! A shell still evaluates a value in some places: as arithmetic (`$((...))`, `${v:...}`, array
//! subscripts), as a variable name (`read`, `unset`, `declare`), or as code (`eval`, `trap`). bash,
//! mksh and zsh run `a[$(cmd)]` there. [`shell`] refuses a placeholder in every such place it knows,
//! at load time, with help that says what to write instead. It cannot follow a variable the command
//! evaluates later (`x={value}; echo $((x))`), so the docs ask for a number check first. A
//! placeholder written as the command name runs that file, as a scripts folder intends. The macOS
//! terminal wrapper writes the values into its script file with the runner's `sh_quote`, the
//! function proved in `proofs/ShQuote.lean`.
//!
//! The quote context of each placeholder only decides how the reference is written, so that the
//! value stays one word:
//!
//! | context | `x{v}y` renders as |
//! |---|---|
//! | unquoted | `x"${GST_V}"y` |
//! | `'...'` | `'x'"${GST_V}"'y'` (close, expand, reopen) |
//! | `"..."` or a heredoc | `"x${GST_V}y"` |
//! | `$'...'` | `$'x'"${GST_V}"$'y'` |
//!
//! Inside `$(...)` and backticks the context starts again, as in the shell. Templates with
//! placeholders run under `/bin/sh`: `${NAME}` is POSIX syntax.

use std::fmt::{self, Write as _};

mod shell;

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
    /// `$'...'`
    Ansi,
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
    /// The first bash, ksh or zsh form in a shell template (`[[`, `$'...'`, `<(...)`), which
    /// `/bin/sh` may not have.
    bash: Option<&'static str>,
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
    let b = s.as_bytes();
    let mut i = 0;
    while let Some(rel) = s[i..].find('{') {
        let start = i + rel;
        // a placeholder is lowercase letters and `_` up to `}`: the scan stops at any other byte,
        // so each byte is read once (finding `}` again from every `{` was quadratic)
        let len = b[start + 1..].iter().take_while(|&&c| c.is_ascii_lowercase() || c == b'_').count();
        i = start + 1 + len;
        if 0 == len || b.get(i) != Some(&b'}') {
            continue;
        }
        let word = &s[start + 1..i];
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
        Self { parts: vec![Part::Lit(s.into())], bash: None }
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

    /// Parses a shell template, recording the quote context of each placeholder (see
    /// [`shell`]). Refused: a placeholder the shell would read again as code or as an expression
    /// (see the module docs), one right after a backslash inside `"..."` or a heredoc, and one in a
    /// heredoc with a quoted delimiter, where the reference would not expand.
    pub fn parse_shell(s: &str, allowed: &[Var]) -> Result<Self, TemplateError> {
        shell::parse(s, allowed)
    }

    fn flush(&mut self, lit: &mut String) {
        if !lit.is_empty() {
            self.parts.push(Part::Lit(std::mem::take(lit)));
        }
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// The first form of a shell template that POSIX `sh` does not have (`[[ ... ]]`, `$'...'`,
    /// `<(...)`, `((...))`, arrays, `${v/a/b}`): dash, the `/bin/sh` of Debian and Ubuntu, fails on it.
    pub fn bash_syntax(&self) -> Option<&'static str> {
        self.bash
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
                        Quote::Ansi => write!(out, "'\"${{{name}}}\"$'"),
                    };
                }
            }
        }
        out
    }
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

    /// The 2026-12-15 review: a builtin that evaluates its argument, or takes a variable name, was
    /// not found behind a prefix with options (`time -p eval`, run by bash as `/bin/sh`), behind
    /// `coproc`, `exec` or zsh's precommand modifiers, or as `wait -p`, `print -v` and `enable -f`.
    #[test]
    fn a_builtin_that_evaluates_is_found_behind_every_prefix() {
        for t in [
            "time -p eval {value}",
            "time -p read {value}",
            "! time -p eval {value}",
            "if time -p eval {value}; then :; fi",
            "x=1 time -p eval {value}",
            "coproc eval {value}",
            "coproc N { eval {value}; }",
            "exec eval {value}",
            "noglob eval {value}",
            "nocorrect eval {value}",
            "- eval {value}",
            "wait -n -p {value}",
            "wait -np {value}",
            "print -v {value} x",
            "print -rv {value} x",
            "printf -v {value} x",
            "enable -f {value} x",
        ] {
            assert!(Template::parse_shell(t, ALL).is_err(), "accepted: {t}");
        }
        // data stays data: the same words with the value as a plain argument
        for t in [
            "time -p printf %s {value}",
            "coproc printf %s {value}",
            "exec printf %s {value}",
            "wait {value}",
            "print -r -- {value}",
            "printf -- -v{value}",
        ] {
            assert!(Template::parse_shell(t, ALL).is_ok(), "refused: {t}");
        }
    }

    /// The 2026-12-15 review: a million `{` took 29 s to check, and 80 000 nested `$(` 5 s, on the
    /// thread that runs the tray. Both are linear now (and deep nesting is refused).
    #[test]
    fn checking_a_template_takes_linear_time() {
        let t = std::time::Instant::now();
        assert_eq!(check_placeholders(&"{".repeat(1_000_000), ALL), []);
        assert_eq!(check_placeholders(&"{valu".repeat(200_000), ALL), []);
        assert!(Template::parse_shell(&"$(".repeat(80_000), ALL).is_ok(), "no placeholder: runs as written");
        let deep = format!("{}echo {{value}}", "$(".repeat(80_000));
        assert!(Template::parse_shell(&deep, ALL).unwrap_err().reason.contains("64 levels"));
        let fine = format!("{}echo {{value}}{}", "$(".repeat(60), ")".repeat(60));
        assert!(Template::parse_shell(&fine, ALL).is_ok());
        assert!(t.elapsed() < std::time::Duration::from_secs(3), "{:?}", t.elapsed());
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

    /// Seventh review, finding 2, and the shell-safety run: bash, mksh and zsh evaluate a value in
    /// these places (quoted or not, and through the commands nested in them), so each is refused.
    #[test]
    fn placeholders_where_a_shell_evaluates_them_are_refused() {
        for t in [
            r#"(( "{value}" > 1 )) && echo big"#,
            "echo $(( '{value}' ))",
            "echo $(( $(echo {value}) + 1 ))",
            "echo $(( `echo {value}` + 1 ))",
            "echo $[ {value} ]",
            "echo $(\\\n( {value} ))",
            r#"x=abcdef; echo "${x:{value}:1}""#,
            "echo ${x#{value}} ${x/{value}/y}",
            "arr=(1 2); echo ${arr[{value}]}",
            "a[{value}]=1",
            "a=({value})",
            "echo \"`echo \\`echo {value}\\``\"",
            "let x={value}",
            "let x=$(echo {value})",
            "eval echo {value}",
            "trap 'echo {value}' EXIT",
            "declare -i n={value}",
            "export {value}",
            "f() { local {value}; }",
            "read {value}",
            "unset {value}",
            "printf -v {value} x",
            "[ {value} -eq 0 ]",
            "if test \"$(echo {value})\" -gt 1; then :; fi",
            "[[ -v {value} ]]",
            "exit {value}",
        ] {
            assert!(Template::parse_shell(t, ALL).is_err(), "accepted: {t}");
        }
        // the same builtins with the value as plain data
        for t in [
            "f() { local x={value}; }",
            "export NAME={value}",
            "[ -f {filepath} ] && cat {filepath}",
            "test {value} = yes",
            "read -r line < {filepath}",
            "case {value} in *.log) echo log;; esac",
            "echo ${HOME:-{value}} \"${X:+{value}}\"",
            "echo `basename {filepath}`",
        ] {
            assert!(Template::parse_shell(t, ALL).is_ok(), "refused: {t}");
        }
    }

    /// Seventh review, finding 8, and the quote-state cases of the shell-safety run: where the lexer
    /// used to lose the shell's quoting, the value now arrives as one unchanged word.
    #[test]
    fn the_quote_state_follows_the_shell() {
        let v = "a  b *";
        // a pattern's `)` does not end the substitution (bash 3.2, macOS /bin/sh, gets this wrong
        // itself, so the rendering is checked, and the form with `(1)` is run)
        assert_eq!(
            render(r#"x="$(case 1 in 1) printf '<%s>' {value};; esac)""#),
            r#"x="$(case 1 in 1) printf '<%s>' "${GST_VALUE}";; esac)""#
        );
        assert_eq!(run(&render("x=$(case 1 in (1) printf %s {value};; esac); printf %s \"$x\""), v), v);
        // `$'...'` (dash before 0.5.13 has none, so the rendering is checked): `\'` does not end it
        assert_eq!(render("printf %s $'it\\'s' {value}"), r#"printf %s $'it\'s' "${GST_VALUE}""#);
        assert_eq!(render("printf %s $'<{value}>'"), r#"printf %s $'<'"${GST_VALUE}"$'>'"#);
        assert_eq!(run(&render("printf '<%s>' {value}|# \"\ncat"), v), "<a  b *>");
        assert_eq!(run(&render("(# \"\nprintf %s {value})"), v), v);
        assert_eq!(run(&render("true &&# '\nprintf %s {value}"), v), v);
        // no comment inside ${...}
        assert_eq!(run(&render("printf %s ${GST_UNSET_X:- #x} {value}"), v), format!("#x{v}"));
        assert_eq!(run(&render("cat <<E\r\nx\r\nE\r\nprintf '<%s>' {value}\r\n"), v), "x\r\n<a  b *\r>");
        assert_eq!(run(&render("cat <<E\\\nOF\nx\nEOF\nprintf '<%s>' {value}"), v), "x\n<a  b *>");
        // ksh93 ends "..." at a nested quote inside ${...}: the reference closes the inner quotes
        assert_eq!(render(r#"echo "${X:-"{value}"}""#), r#"echo "${X:-""${GST_VALUE}""}""#);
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

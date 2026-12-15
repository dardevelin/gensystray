// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The shell lexer behind [`Template::parse_shell`].
//!
//! It follows the quoting of a POSIX shell (and the bash, ksh and zsh forms a command may use)
//! closely enough to know two things about each placeholder:
//!
//! - its quote context, which decides how the variable reference is written;
//! - whether the shell would read the value again as code or as an expression. A placeholder is
//!   refused there: inside `$((...))`, `((...))` or `$[...]` (in any quote state, and in the
//!   commands nested in them), inside `${...}` other than its default or alternative value
//!   (`:-`, `:=`, `:?`, `:+`), in an array subscript or an array assignment, inside backticks that
//!   hold a backslash (the shell reads their text again), and as an argument of a builtin that
//!   evaluates it or takes a variable name (`let`, `eval`, `read`, `declare`, `test` with a number
//!   operator, ...).
//!
//! Each simple command is followed word by word, so a placeholder knows which command it belongs
//! to, at every level of `$(...)` around it. Where the lexer cannot tell, it refuses.

use std::collections::VecDeque;

use super::{Part, Quote, Template, TemplateError, Var, find_var, number_check};

/// Words that start a compound command or join commands: the command name comes after them.
const RESERVED: &[&str] = &["!", "{", "}", "if", "then", "else", "elif", "fi", "do", "done", "while", "until"];
/// Words that run the command after them, with options of their own first (`time -p`, `command -p`):
/// the command name is the first word after them that is not an option. `coproc` may name the
/// coprocess first (`coproc NAME { ...; }`); `noglob`, `nocorrect` and `-` are zsh's.
const PREFIXES: &[&str] = &["command", "builtin", "exec", "time", "coproc", "noglob", "nocorrect", "-"];
/// Builtins that evaluate an argument as code or as an arithmetic expression in some shell
/// (`exit`, `return`, `shift`, `break`, `continue` in zsh; `ulimit` in mksh), or load code from a
/// file it names (`enable -f` in bash).
const EVALUATING: &[&str] =
    &["let", "eval", "trap", "alias", "exit", "return", "shift", "break", "continue", "ulimit", "enable"];
/// Builtins with an option that takes a variable name: `printf -v` (bash), `print -v` (zsh),
/// `wait -p` (bash 5.1).
const NAME_OPTIONS: &[(&str, char)] = &[("printf", 'v'), ("print", 'v'), ("wait", 'p')];
/// Builtins that take variable names: bash, mksh and zsh evaluate a subscript in a name (`a[$(cmd)]`).
const NAMING: &[&str] = &["read", "unset", "mapfile", "readarray", "getopts"];
/// Builtins that assign variables. A value after `NAME=` stays data, unless an option changes how
/// it is read (`-i` evaluates it, `-n` makes it a name).
const ASSIGNING: &[&str] = &["declare", "typeset", "local", "export", "readonly"];
const TESTS: &[&str] = &["test", "[", "[["];
/// Test operators whose operands bash, mksh or zsh evaluate as arithmetic or as variable names.
const EVALUATING_TESTS: &[&str] = &["-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-v", "-R"];

const ARITH: &str = "cannot be used inside $((...)), ((...)) or $[...]: the shell evaluates it as an expression";
const PARAM: &str =
    "cannot be used inside ${...} except after :- := :? or :+: the shell evaluates it there, or uses it as a pattern";
const ARRAY: &str =
    "cannot be used in an array subscript or an array assignment: the shell evaluates a subscript as an expression";
const BACKTICK: &str = "cannot be used inside backticks that contain a backslash: the shell removes the backslashes and reads the text again";
const EVALUATES: &str = "cannot be an argument of this builtin: some shells evaluate it as code or as an expression";
const NAMES: &str = "cannot be a variable name: some shells evaluate a subscript in a name, `a[$(cmd)]`";
const QUOTED_HEREDOC: &str = "cannot be used inside a quoted heredoc (<<'END'): its text is not expanded";
const AFTER_BACKSLASH: &str = "cannot follow a backslash inside \"...\"";
const TOO_DEEP: &str =
    "cannot be used in a command nested this deeply: gensystray follows at most 64 levels of $(...), ${...} and (...)";

/// The most levels of `$(...)`, `${...}`, `(...)` and backticks the lexer follows in a template
/// with a placeholder. Real commands use a few; deeper text would cost time on every keystroke of a
/// config save (each character looks at the open levels).
const MAX_NESTING: usize = 64;

/// Marks a placeholder inside the text of a word, so it never reads as a keyword or an option.
const MARK: &str = "\0";

pub(super) fn parse(s: &str, allowed: &[Var]) -> Result<Template, TemplateError> {
    // every refusal is about a placeholder: a template without one runs as written
    let Some(first) = s.char_indices().find_map(|(k, _)| find_var(&s[k..], allowed).map(|v| (k, v))) else {
        return Ok(Template::literal(s));
    };
    let mut lx = Lexer {
        first,
        s,
        b: s.as_bytes(),
        allowed,
        out: Template::default(),
        lit: String::new(),
        st: St::Normal,
        levels: vec![Level::new(Kind::Top, 0, St::Normal)],
        comment: false,
        pending: VecDeque::new(),
        here: None,
    };
    lx.run()?;
    Ok(lx.out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    Normal,
    Single,
    /// `$'...'`: a backslash escapes the next character.
    Ansi,
    Double,
    /// The body of a heredoc.
    Heredoc,
}

/// Where a `${...}` is: before its operator, in a default or alternative value, or elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Param {
    Name,
    Word,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Top,
    /// `$(...)`, and `<(...)` / `>(...)`.
    Subst,
    /// `(...)`: a subshell, or a function's parentheses.
    Paren,
    Backtick,
    /// `$((`, `((`, `$[`, a subscript, and the parentheses and brackets inside them.
    Arith,
    /// `NAME=(...)`.
    Array,
    /// `${...}`; `dq` when it is inside "..." or a heredoc, where `'` is a plain character.
    Param {
        at: Param,
        dq: bool,
    },
}

impl Kind {
    /// Whether commands run at this level.
    fn has_commands(self) -> bool {
        matches!(self, Kind::Top | Kind::Subst | Kind::Paren | Kind::Backtick)
    }
}

#[derive(Debug, Clone)]
struct Heredoc {
    delim: String,
    /// A quoted delimiter: the body is not expanded.
    quoted: bool,
    /// `<<-`: leading tabs are removed.
    strip: bool,
}

/// Where a `case` command is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    /// The word after `case`.
    Subject,
    /// Waiting for `in`.
    In,
    /// Patterns, up to `)`.
    Pattern,
    /// Commands, up to `;;`.
    Body,
}

/// What a placeholder is to a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// An argument (or the command name).
    Arg,
    /// After `NAME=` in a word.
    Value,
    /// A redirection target, a here-string, a `case` subject or pattern: never an argument.
    Data,
}

#[derive(Debug)]
struct Use {
    offset: usize,
    var: Var,
    role: Role,
}

/// The simple command being read at one level.
#[derive(Debug, Default)]
struct Cmd {
    /// Its finished words, quotes removed (redirections left out).
    words: Vec<String>,
    /// The current word: its text with quotes removed, and as written.
    word: String,
    raw: String,
    in_word: bool,
    /// The next word is a redirection target, and the current one is.
    redirect_next: bool,
    redirect: bool,
    /// Inside `[[ ... ]]`, where `&&`, `<` and `(` belong to the test.
    test: bool,
    /// The placeholders in it, nested levels included.
    uses: Vec<Use>,
}

#[derive(Debug)]
struct Level {
    kind: Kind,
    /// The byte that closes it.
    close: u8,
    /// The state to return to.
    ret: St,
    /// Backticks: the offset of the closing backtick, found as the shell finds it.
    end: Option<usize>,
    /// The heredoc whose body this level interrupts: resumed when it closes.
    here: Option<Heredoc>,
    /// `${...}`: unquoted `{` not yet closed, and the length of the name read so far.
    braces: usize,
    name_len: usize,
    case: Vec<Case>,
    cmd: Cmd,
}

impl Level {
    fn new(kind: Kind, close: u8, ret: St) -> Self {
        Self { kind, close, ret, end: None, here: None, braces: 0, name_len: 0, case: Vec::new(), cmd: Cmd::default() }
    }

    fn role(&self) -> Role {
        if matches!(self.case.last(), Some(Case::Subject | Case::In | Case::Pattern)) {
            return Role::Data;
        }
        let c = &self.cmd;
        if if c.in_word { c.redirect } else { c.redirect_next } {
            Role::Data
        } else if assignment_len(&c.word).is_some() {
            Role::Value
        } else {
            Role::Arg
        }
    }
}

struct Lexer<'a> {
    /// The first placeholder: where a template too deep to follow is refused.
    first: (usize, Var),
    s: &'a str,
    b: &'a [u8],
    allowed: &'a [Var],
    out: Template,
    lit: String,
    st: St,
    /// Never empty: `levels[0]` is the top level.
    levels: Vec<Level>,
    comment: bool,
    /// Heredocs announced on the current line.
    pending: VecDeque<Heredoc>,
    /// The heredoc whose body is being read.
    here: Option<Heredoc>,
}

impl Lexer<'_> {
    /// Notes a form that POSIX `sh` does not have (the first one is reported).
    fn bash(&mut self, form: &'static str) {
        self.out.bash.get_or_insert(form);
    }

    fn run(&mut self) -> Result<(), TemplateError> {
        let mut i = 0;
        while i < self.s.len() {
            if self.levels.len() > MAX_NESTING {
                let (offset, var) = self.first;
                return Err(TemplateError {
                    offset,
                    var,
                    reason: TOO_DEEP,
                    help: "move the inner commands into a heredoc script that reads $GST_VALUE".into(),
                });
            }
            if let Some(len) = self.heredoc_end(i) {
                self.lit.push_str(&self.s[i..i + len]);
                i += len;
                self.here = None;
                self.st = St::Normal;
                continue;
            }
            if let Some(k) = self.levels.iter().rposition(|l| l.kind == Kind::Backtick && l.end == Some(i)) {
                // the closing backtick ends whatever is still open inside
                while self.levels.len() > k {
                    self.close()?;
                }
                self.lit.push('`');
                i += 1;
                continue;
            }
            if let Some(v) = find_var(&self.s[i..], self.allowed) {
                if self.comment {
                    // inert text: kept as written
                    self.lit.push_str(v.token());
                } else {
                    self.placeholder(i, v)?;
                }
                i += v.token().len();
                continue;
            }
            let c = self.s[i..].chars().next().expect("in bounds");
            let step = if self.comment {
                if c == '\n' {
                    self.comment = false;
                    self.normal(i, c)?
                } else {
                    c.len_utf8()
                }
            } else {
                match self.st {
                    St::Normal => self.normal(i, c)?,
                    St::Single => {
                        if c == '\'' {
                            self.word("'", "");
                            self.st = St::Normal;
                        } else {
                            self.word_char(c);
                        }
                        c.len_utf8()
                    }
                    St::Ansi => match c {
                        '\\' => {
                            let n = self.s[i + 1..].chars().next().map_or(0, char::len_utf8);
                            self.word_text(&self.s[i..i + 1 + n]);
                            1 + n
                        }
                        '\'' => {
                            self.word("'", "");
                            self.st = St::Normal;
                            1
                        }
                        _ => {
                            self.word_char(c);
                            c.len_utf8()
                        }
                    },
                    St::Double => self.double(i, c)?,
                    St::Heredoc if self.here.as_ref().is_some_and(|h| !h.quoted) => match c {
                        '\\' => {
                            1 + usize::from(self.b.get(i + 1).is_some_and(|n| matches!(n, b'$' | b'`' | b'\\' | b'\n')))
                        }
                        '`' => self.backtick(i, St::Heredoc)?,
                        '$' => self.dollar(i, St::Heredoc),
                        _ => c.len_utf8(),
                    },
                    St::Heredoc => c.len_utf8(),
                }
            };
            let end = (i + step).min(self.s.len());
            self.lit.push_str(&self.s[i..end]);
            i = end;
        }
        self.flush();
        // the end of the text ends every open command
        while self.levels.len() > 1 {
            self.close()?;
        }
        self.boundary(0)
    }

    fn top(&self) -> &Level {
        self.levels.last().expect("never empty")
    }

    fn top_mut(&mut self) -> &mut Level {
        self.levels.last_mut().expect("never empty")
    }

    fn flush(&mut self) {
        if !self.lit.is_empty() {
            self.out.parts.push(Part::Lit(std::mem::take(&mut self.lit)));
        }
    }

    /// The end of `pat` at `i`, where a line continuation (backslash, newline) may sit between
    /// its bytes, as the shell removes those before it reads operators.
    fn seq(&self, i: usize, pat: &[u8]) -> Option<usize> {
        let mut j = i;
        for (k, &p) in pat.iter().enumerate() {
            if k > 0 {
                while self.b.get(j) == Some(&b'\\') && self.b.get(j + 1) == Some(&b'\n') {
                    j += 2;
                }
            }
            if self.b.get(j) != Some(&p) {
                return None;
            }
            j += 1;
        }
        Some(j)
    }

    /// The length of the delimiter line that ends the heredoc body at `i`, if one does.
    fn heredoc_end(&self, i: usize) -> Option<usize> {
        if self.st != St::Heredoc {
            return None;
        }
        let h = self.here.as_ref()?;
        // in an unquoted body, a backslash before the newline joins the lines
        let line_start =
            i == 0 || (self.b[i - 1] == b'\n' && (h.quoted || backslashes_before(self.b, i - 1).is_multiple_of(2)));
        if !line_start {
            return None;
        }
        let line = self.s[i..].split('\n').next().unwrap_or("");
        let body = if h.strip { line.trim_start_matches('\t') } else { line };
        (body == h.delim).then_some(line.len())
    }

    fn push(&mut self, kind: Kind, close: u8, ret: St) {
        let mut l = Level::new(kind, close, ret);
        if ret == St::Heredoc {
            l.here = self.here.take();
        }
        self.levels.push(l);
    }

    /// Closes the innermost level: ends its command, returns to its state, and resumes the heredoc
    /// it interrupted.
    fn close(&mut self) -> Result<(), TemplateError> {
        if self.levels.len() == 1 {
            return Ok(());
        }
        if self.top().kind.has_commands() {
            self.boundary(self.levels.len() - 1)?;
        }
        let l = self.levels.pop().expect("more than one level");
        if l.here.is_some() {
            self.here = l.here;
        }
        self.st = l.ret;
        Ok(())
    }

    /// Adds `c` to the current word of the innermost level, if commands run there.
    fn word_char(&mut self, c: char) {
        let mut buf = [0; 4];
        let c = c.encode_utf8(&mut buf);
        self.word(c, c);
    }

    fn word_text(&mut self, text: &str) {
        self.word(text, text);
    }

    fn word(&mut self, raw: &str, plain: &str) {
        if self.st == St::Heredoc {
            return;
        }
        let l = self.top_mut();
        if !l.kind.has_commands() {
            return;
        }
        let c = &mut l.cmd;
        if !c.in_word {
            c.in_word = true;
            c.redirect = std::mem::take(&mut c.redirect_next);
            c.word.clear();
            c.raw.clear();
        }
        c.raw.push_str(raw);
        c.word.push_str(plain);
    }

    /// Ends the current word of level `j`.
    fn end_word(&mut self, j: usize) {
        let l = &mut self.levels[j];
        let c = &mut l.cmd;
        if !c.in_word {
            return;
        }
        c.in_word = false;
        c.raw.clear();
        let w = std::mem::take(&mut c.word);
        if std::mem::take(&mut c.redirect) {
            return;
        }
        match l.case.last_mut() {
            Some(at @ Case::Subject) => {
                *at = Case::In;
                return;
            }
            Some(at @ Case::In) => {
                if w == "in" {
                    *at = Case::Pattern;
                } else {
                    l.case.pop();
                }
                return;
            }
            Some(Case::Pattern) => {
                if w == "esac" {
                    l.case.pop();
                    c.words.push(w);
                }
                return;
            }
            Some(Case::Body) | None => {}
        }
        let at_start = c.words.iter().all(|w| RESERVED.contains(&w.as_str()) || assignment_len(w).is_some());
        if at_start {
            match w.as_str() {
                "case" => l.case.push(Case::Subject),
                "esac" if l.case.last() == Some(&Case::Body) => {
                    l.case.pop();
                }
                "[[" => {
                    c.test = true;
                    self.out.bash.get_or_insert("[[ ... ]]");
                }
                "function" => {
                    self.out.bash.get_or_insert("function");
                }
                _ => {}
            }
        }
        if c.test && w == "]]" {
            c.test = false;
        }
        c.words.push(w);
    }

    /// Ends the simple command of level `j` and checks how its placeholders are used.
    fn boundary(&mut self, j: usize) -> Result<(), TemplateError> {
        self.end_word(j);
        let cmd = std::mem::take(&mut self.levels[j].cmd);
        check(&cmd)
    }

    /// A redirection operator at level `j`: a number before it is its file descriptor, and the next
    /// word is its target.
    fn redirect(&mut self, j: usize, target: bool) {
        let c = &mut self.levels[j].cmd;
        if c.in_word && !c.raw.is_empty() && c.raw.bytes().all(|b| b.is_ascii_digit()) {
            c.in_word = false;
            c.redirect = false;
            c.word.clear();
            c.raw.clear();
        } else {
            self.end_word(j);
        }
        self.levels[j].cmd.redirect_next = target;
    }

    fn placeholder(&mut self, i: usize, v: Var) -> Result<(), TemplateError> {
        let err = |reason: &'static str, help: String| Err(TemplateError { offset: i, var: v, reason, help });
        if self.st == St::Heredoc && self.here.as_ref().is_some_and(|h| h.quoted) {
            return err(QUOTED_HEREDOC, "remove the quotes around the heredoc's delimiter (<<END)".into());
        }
        // bash evaluates arithmetic text, `a[$(cmd)]` included, and the output of the commands in it
        if self.levels.iter().any(|l| l.kind == Kind::Arith) {
            return err(ARITH, number_check(v.env()));
        }
        if self.levels.iter().any(|l| l.kind == Kind::Array) {
            return err(ARRAY, format!("use the value through a variable whose name is fixed: v={}", v.token()));
        }
        if self.levels.iter().any(|l| matches!(l.kind, Kind::Param { at, .. } if at != Param::Word)) {
            return err(
                PARAM,
                format!("put it in a variable first (v={}), then use ${{v...}}; {}", v.token(), number_check(v.env())),
            );
        }
        let in_dq_param = matches!(self.top().kind, Kind::Param { dq: true, .. });
        let quote = match self.st {
            St::Normal if in_dq_param => Quote::Double,
            // "${x:-"{v}"}": ksh93 ends the outer quotes at the inner ones, so close the inner
            // quotes around the reference; every shell keeps an unquoted part there as one word
            St::Double if in_dq_param => Quote::None,
            St::Normal => Quote::None,
            St::Single => Quote::Single,
            St::Ansi => Quote::Ansi,
            St::Double | St::Heredoc => Quote::Double,
        };
        let double_quoted = matches!(self.st, St::Double | St::Heredoc) || (self.st == St::Normal && in_dq_param);
        if double_quoted && !backslashes_before(self.b, i).is_multiple_of(2) {
            return err(AFTER_BACKSLASH, format!("write ${} there instead, or remove the backslash", v.env()));
        }
        self.word(v.token(), MARK);
        let top = self.levels.len() - 1;
        for j in 0..=top {
            let l = &self.levels[j];
            // the command that announced a heredoc ended before its body: the body is its input
            let owner =
                (j == top && self.st == St::Heredoc) || self.levels.get(j + 1).is_some_and(|n| n.here.is_some());
            if !l.kind.has_commands() || owner {
                continue;
            }
            if l.cmd.in_word && subscript_open(&l.cmd.raw) {
                return err(ARRAY, format!("use the value through a variable whose name is fixed: v={}", v.token()));
            }
            let role = l.role();
            self.levels[j].cmd.uses.push(Use { offset: i, var: v, role });
        }
        self.flush();
        self.out.parts.push(Part::Var(v, quote));
        Ok(())
    }

    fn normal(&mut self, i: usize, c: char) -> Result<usize, TemplateError> {
        let top = self.levels.len() - 1;
        let kind = self.top().kind;
        if let Kind::Param { at: Param::Name, dq } = kind {
            if let Some(step) = self.param_name(i, c, dq)? {
                return Ok(step);
            }
            // anything else after `${NAME`: an operator that is not a default value; POSIX has
            // only `#`, `##`, `%` and `%%` of them
            if !matches!(c, '#' | '%') {
                self.bash("${...} substitution, substring or case change");
            }
            self.top_mut().kind = Kind::Param { at: Param::Other, dq };
            return self.normal(i, c);
        }
        let cmds = kind.has_commands();
        let in_param = matches!(kind, Kind::Param { .. });
        let dq = matches!(kind, Kind::Param { dq: true, .. });
        let test = cmds && self.top().cmd.test;
        let len = c.len_utf8();
        Ok(match c {
            '\\' => {
                if self.b.get(i + 1) == Some(&b'\n') {
                    // a line continuation: the word goes on
                    return Ok(2);
                }
                // `\{value}` stays literal text, as `\{` is a plain `{` to the shell
                let n = self.s[i + 1..].chars().next().map_or(0, char::len_utf8);
                let s = self.s;
                self.word(&s[i..i + 1 + n], &s[i + 1..i + 1 + n]);
                1 + n
            }
            '\'' if !dq => {
                self.word("'", "");
                self.st = St::Single;
                1
            }
            '"' => {
                self.word("\"", "");
                self.st = St::Double;
                1
            }
            '`' => self.backtick(i, St::Normal)?,
            '$' => self.dollar(i, St::Normal),
            '(' => self.open_paren(i)?,
            ')' => {
                if cmds {
                    self.end_word(top);
                }
                if test {
                    self.word_char(c);
                } else if cmds && self.top().case.last() == Some(&Case::Pattern) {
                    *self.top_mut().case.last_mut().expect("in a pattern") = Case::Body;
                    self.boundary(top)?;
                } else if self.top().close == b')' {
                    self.close()?;
                } else {
                    self.word_char(c);
                }
                1
            }
            '[' if kind == Kind::Arith => {
                self.push(Kind::Arith, b']', St::Normal);
                1
            }
            ']' if self.top().close == b']' => {
                self.close()?;
                1
            }
            '{' if in_param => {
                self.top_mut().braces += 1;
                1
            }
            '}' if in_param => {
                if self.top().braces > 0 {
                    self.top_mut().braces -= 1;
                } else {
                    self.close()?;
                }
                1
            }
            '#' if cmds && !self.top().cmd.in_word => {
                self.comment = true;
                1
            }
            '\n' if cmds && !test => {
                self.boundary(top)?;
                if let Some(h) = self.pending.pop_front() {
                    self.here = Some(h);
                    self.st = St::Heredoc;
                }
                1
            }
            // blanks end a word; inside `[[ ... ]]` a newline is a blank too
            ' ' | '\t' | '\n' if cmds => {
                self.end_word(top);
                1
            }
            ';' if cmds && !test => {
                let body = self.top().case.last() == Some(&Case::Body);
                // `;;`, `;&` and `;;&` end a case item
                if body
                    && let Some(e) = self.seq(i, b";;&").or_else(|| self.seq(i, b";;")).or_else(|| self.seq(i, b";&"))
                {
                    self.boundary(top)?;
                    *self.top_mut().case.last_mut().expect("in a case body") = Case::Pattern;
                    return Ok(e - i);
                }
                self.boundary(top)?;
                1
            }
            '&' if cmds && !test => {
                if let Some(e) = self.seq(i, b"&&") {
                    self.boundary(top)?;
                    e - i
                } else if let Some(e) = self.seq(i, b"&>") {
                    self.bash("&> redirection");
                    self.redirect(top, true);
                    self.seq(i, b"&>>").unwrap_or(e) - i
                } else {
                    self.boundary(top)?;
                    1
                }
            }
            '|' if cmds && !test => {
                if self.top().case.last() == Some(&Case::Pattern) {
                    // between two patterns
                    self.end_word(top);
                    1
                } else {
                    let e = self.seq(i, b"||").or_else(|| self.seq(i, b"|&")).unwrap_or(i + 1);
                    self.boundary(top)?;
                    e - i
                }
            }
            '<' | '>' if cmds && !test => self.angle(i, c),
            _ => {
                self.word_char(c);
                len
            }
        })
    }

    /// `${` before its operator: a name, a special parameter, a subscript, `}` or a default-value
    /// operator. `None` for anything else.
    fn param_name(&mut self, i: usize, c: char, dq: bool) -> Result<Option<usize>, TemplateError> {
        let n = self.top().name_len;
        let step = match c {
            '}' => {
                self.close()?;
                return Ok(Some(1));
            }
            ':' => {
                let Some(e) = [b":-", b":=", b":?", b":+"].iter().find_map(|p| self.seq(i, *p)) else {
                    return Ok(None);
                };
                self.top_mut().kind = Kind::Param { at: Param::Word, dq };
                return Ok(Some(e - i));
            }
            '-' | '=' | '?' | '+' if n > 0 => {
                self.top_mut().kind = Kind::Param { at: Param::Word, dq };
                return Ok(Some(1));
            }
            '[' if n > 0 => {
                self.push(Kind::Arith, b']', St::Normal);
                1
            }
            '#' if n == 0 => 1,
            c if c.is_ascii_alphanumeric() || c == '_' => 1,
            '@' | '*' | '?' | '$' | '!' | '-' if n == 0 => 1,
            _ => return Ok(None),
        };
        // `${!x}` reads another variable through x
        if c == '!' {
            self.bash("${!...}");
            self.top_mut().kind = Kind::Param { at: Param::Other, dq };
        }
        self.top_mut().name_len += 1;
        Ok(Some(step))
    }

    fn open_paren(&mut self, i: usize) -> Result<usize, TemplateError> {
        let top = self.levels.len() - 1;
        let kind = self.top().kind;
        if kind == Kind::Arith {
            self.push(Kind::Arith, b')', St::Normal);
            return Ok(1);
        }
        if !kind.has_commands() || self.top().cmd.test {
            self.word_char('(');
            return Ok(1);
        }
        if self.top().case.last() == Some(&Case::Pattern) {
            // the optional `(` before a pattern
            return Ok(1);
        }
        let c = &self.top().cmd;
        if c.in_word && c.word.ends_with('=') && assignment_len(&c.word).is_some() {
            self.word_char('(');
            self.bash("NAME=(...) arrays");
            self.push(Kind::Array, b')', St::Normal);
            return Ok(1);
        }
        self.boundary(top)?;
        // `((` is an arithmetic command; its second `(` is read next, inside it
        let kind = if self.seq(i, b"((").is_some() {
            self.bash("((...))");
            Kind::Arith
        } else {
            Kind::Paren
        };
        self.push(kind, b')', St::Normal);
        Ok(1)
    }

    /// `<` or `>` at a level where commands run: a heredoc, a here-string, a process substitution
    /// or a redirection.
    fn angle(&mut self, i: usize, c: char) -> usize {
        let top = self.levels.len() - 1;
        if let Some(e) = self.seq(i, b"<<<") {
            self.bash("<<< here-strings");
            self.redirect(top, true);
            return e - i;
        }
        if let Some(e) = self.seq(i, b"<<") {
            self.redirect(top, false);
            let strip = self.b.get(e) == Some(&b'-');
            let mut j = e + usize::from(strip);
            while self.b.get(j).is_some_and(|c| matches!(c, b' ' | b'\t')) {
                j += 1;
            }
            let (delim, quoted, end) = heredoc_word(self.s, j);
            // `<<''` is a heredoc too: it ends at the first empty line
            if !delim.is_empty() || quoted {
                self.pending.push_back(Heredoc { delim, quoted, strip });
            }
            return end - i;
        }
        if let Some(e) = self.seq(i, b"<(").or_else(|| self.seq(i, b">(")) {
            self.bash("<(...) process substitution");
            let s = self.s;
            self.word(&s[i..e], &s[i..e]);
            self.push(Kind::Subst, b')', St::Normal);
            return e - i;
        }
        self.redirect(top, true);
        let ops: &[&[u8]] = if c == '<' { &[b"<&", b"<>"] } else { &[b">>", b">&", b">|"] };
        ops.iter().find_map(|p| self.seq(i, p)).unwrap_or(i + 1) - i
    }

    fn double(&mut self, i: usize, c: char) -> Result<usize, TemplateError> {
        Ok(match c {
            '\\' => {
                let n = usize::from(self.b.get(i + 1).is_some_and(|n| matches!(n, b'$' | b'`' | b'"' | b'\\' | b'\n')));
                let s = self.s;
                self.word_text(&s[i..i + 1 + n]);
                1 + n
            }
            '"' => {
                self.word("\"", "");
                self.st = St::Normal;
                1
            }
            '`' => self.backtick(i, St::Double)?,
            '$' => self.dollar(i, St::Double),
            _ => {
                self.word_char(c);
                c.len_utf8()
            }
        })
    }

    /// `$` in `ret` (Normal, Double or Heredoc): a substitution, arithmetic, a parameter, `$'...'`.
    fn dollar(&mut self, i: usize, ret: St) -> usize {
        let s = self.s;
        let dq = ret != St::Normal || matches!(self.top().kind, Kind::Param { dq: true, .. });
        let e = if let Some(e) = self.seq(i, b"$((") {
            self.word(&s[i..e], &s[i..e]);
            self.push(Kind::Arith, b')', ret);
            self.push(Kind::Arith, b')', St::Normal);
            e
        } else if let Some(e) = self.seq(i, b"$(") {
            self.word(&s[i..e], &s[i..e]);
            self.push(Kind::Subst, b')', ret);
            e
        } else if let Some(e) = self.seq(i, b"$[") {
            self.bash("$[...]");
            self.word(&s[i..e], &s[i..e]);
            self.push(Kind::Arith, b']', ret);
            e
        } else if let Some(e) = self.seq(i, b"${") {
            self.word(&s[i..e], &s[i..e]);
            self.push(Kind::Param { at: Param::Name, dq }, b'}', ret);
            e
        } else if ret == St::Normal
            && !dq
            && let Some(e) = self.seq(i, b"$'")
        {
            self.bash("$'...'");
            self.word(&s[i..e], "");
            self.st = St::Ansi;
            return e - i;
        } else {
            self.word("$", "$");
            return 1;
        };
        self.st = St::Normal;
        e - i
    }

    /// A backtick that opens a command substitution. Its end is the next backtick without a
    /// backslash before it, as the shell finds it, whatever the quotes inside.
    fn backtick(&mut self, i: usize, ret: St) -> Result<usize, TemplateError> {
        let mut j = i + 1;
        let mut backslash = false;
        while j < self.b.len() && self.b[j] != b'`' {
            if self.b[j] == b'\\' {
                backslash = true;
                j += 1;
            }
            j += 1;
        }
        let end = j.min(self.b.len());
        if backslash {
            // the shell removes one level of backslashes and reads the text again: refuse
            // placeholders in it rather than follow both readings
            let inner = &self.s[i + 1..end];
            if let Some((k, v)) =
                inner.char_indices().find_map(|(k, _)| find_var(&inner[k..], self.allowed).map(|v| (k, v)))
            {
                return Err(TemplateError {
                    offset: i + 1 + k,
                    var: v,
                    reason: BACKTICK,
                    help: "write $(...) instead of the backticks".into(),
                });
            }
            let stop = (end + 1).min(self.b.len());
            let s = self.s;
            self.word(&s[i..stop], &s[i..stop]);
            return Ok(stop - i);
        }
        self.word("`", "`");
        self.push(Kind::Backtick, b'`', ret);
        self.top_mut().end = (end < self.b.len()).then_some(end);
        self.st = St::Normal;
        Ok(1)
    }
}

/// Checks how a finished command uses its placeholders.
fn check(cmd: &Cmd) -> Result<(), TemplateError> {
    let Some(first) = cmd.uses.iter().find(|u| u.role != Role::Data) else { return Ok(()) };
    let all: Vec<&str> = cmd.words.iter().map(String::as_str).collect();
    let Some((at, name)) = command_name(&all) else { return Ok(()) };
    let args = &all[at + 1..];
    let fail =
        |u: &Use, reason: &'static str, help: String| Err(TemplateError { offset: u.offset, var: u.var, reason, help });
    let eval_help = |u: &Use| format!("`{name}` evaluates its argument; {}", number_check(u.var.env()));
    let name_help = |u: &Use| format!("use a fixed variable name, and the value as its value (NAME={})", u.var.token());
    if matches!(name, "case" | "for" | "select") {
        return Ok(());
    }
    if EVALUATING.contains(&name) {
        return fail(first, EVALUATES, eval_help(first));
    }
    if NAMING.contains(&name) {
        return fail(first, NAMES, name_help(first));
    }
    if ASSIGNING.contains(&name) {
        if args.iter().any(|a| a.starts_with('-') || a.starts_with('+')) {
            return fail(first, EVALUATES, eval_help(first));
        }
        if let Some(u) = cmd.uses.iter().find(|u| u.role == Role::Arg) {
            return fail(u, NAMES, name_help(u));
        }
    }
    if let Some(&(_, opt)) = NAME_OPTIONS.iter().find(|(n, _)| *n == name)
        && options(args).any(|o| o.contains(opt))
    {
        return fail(first, NAMES, name_help(first));
    }
    if TESTS.contains(&name) && args.iter().any(|a| EVALUATING_TESTS.contains(a)) {
        return fail(first, EVALUATES, eval_help(first));
    }
    Ok(())
}

/// The command a simple command runs, and its index: the first word that is not a reserved word, an
/// assignment, a prefix ([`PREFIXES`]) or an option of a prefix, or the name of a coprocess.
fn command_name<'a>(words: &[&'a str]) -> Option<(usize, &'a str)> {
    let mut after_prefix = false;
    let mut i = 0;
    while let Some(&w) = words.get(i) {
        if RESERVED.contains(&w) || assignment_len(w).is_some() || (after_prefix && w.starts_with('-') && w != "-") {
            i += 1;
            continue;
        }
        if PREFIXES.contains(&w) {
            // `coproc NAME { ...; }` and `coproc NAME (...)`: NAME names the coprocess
            if "coproc" == w && words.get(i + 2).is_some_and(|n| n.starts_with('{') || n.starts_with('(')) {
                i += 1;
            }
            after_prefix = true;
            i += 1;
            continue;
        }
        return Some((i, w));
    }
    None
}

/// The options of a builtin: its first words that start with `-`, up to `--`.
fn options<'a>(args: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    args.iter().copied().take_while(|a| a.starts_with('-') && *a != "--" && *a != "-")
}

/// The length of `NAME=`, `NAME+=` or `NAME[...]=` at the start of `w`.
fn assignment_len(w: &str) -> Option<usize> {
    let b = w.as_bytes();
    if !b.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') {
        return None;
    }
    let mut j = b.iter().position(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).unwrap_or(b.len());
    if b.get(j) == Some(&b'[') {
        j += b[j..].iter().position(|c| *c == b']')? + 1;
    }
    j += usize::from(b.get(j) == Some(&b'+'));
    (b.get(j) == Some(&b'=')).then_some(j + 1)
}

/// Whether `raw`, the start of a word, is `NAME[` with the subscript still open.
fn subscript_open(raw: &str) -> bool {
    let b = raw.as_bytes();
    if !b.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') {
        return false;
    }
    let j = b.iter().position(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).unwrap_or(b.len());
    b.get(j) == Some(&b'[') && !b[j..].contains(&b']')
}

/// The number of backslashes right before offset `i`.
fn backslashes_before(b: &[u8], i: usize) -> usize {
    b[..i].iter().rev().take_while(|&&c| c == b'\\').count()
}

/// The heredoc delimiter word that starts at `start`: the word with its quotes removed, whether
/// any part was quoted (the body is then not expanded), and where the word ends. Quoted parts may
/// hold spaces (`<<'END MARK'`). A line continuation inside it is removed; a carriage return is
/// part of it, as the shell reads it.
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
            b'\\' if b.get(j + 1) == Some(&b'\n') => j += 2,
            b'\\' => {
                quoted = true;
                if let Some(c) = s[j + 1..].chars().next() {
                    delim.push(c);
                    j += 1 + c.len_utf8();
                } else {
                    j += 1;
                }
            }
            b' ' | b'\t' | b'\n' | b';' | b'|' | b'&' | b'<' | b'>' | b'(' | b')' => break,
            _ => {
                let c = s[j..].chars().next().expect("in bounds");
                delim.push(c);
                j += c.len_utf8();
            }
        }
    }
    (delim, quoted, j)
}

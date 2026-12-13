// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Property: a placeholder value never becomes shell script text and always arrives as data.
//!
//! Each case is a shell command template. The harness puts it in a config, loads the config with
//! [`gensystray_config::load`], takes the script that the runner would give to `/bin/sh -c`, and runs
//! that script under every shell of `GST_SHELLS` with a hostile value in each `GST_*` variable. It
//! checks that:
//!
//! - a canary command inside the value never runs (the value would create a file);
//! - the program receives the value byte for byte, as one word, with no glob expansion (the working
//!   directory holds files, so an expanded `*` shows).
//!
//! `GST_SHELLS` is a comma-separated list of `label=program args...`; a program written `sh->zsh`
//! is run through a symbolic link named `sh` (so zsh, bash and busybox behave as `sh`). The default
//! is `sh=/bin/sh`. It runs a short value list (the hostile ones), and the whole list with
//! `GST_SHELL_SAFETY_VALUES=all`. CI runs it under every shell it can install (`.github/workflows/rust.yml`).
//!
//! The tests:
//!
//! - `values_never_run_and_arrive_unchanged`: the property, on hand-written contexts and on generated
//!   nestings of them. It fails on any counterexample.
//! - `command_file_passes_values_unchanged`: the same cases through the text of the macOS `.command`
//!   file (`command_file` and `sh_quote` of the runner; `command_file_copy_is_current` keeps the
//!   copies in this file equal to the runner's source).
//! - `weak_spots_report`: templates where the shell evaluates the value again, or where the lexer and
//!   the shell see different quotes. It prints what each shell does and never fails: it is the list of
//!   known limits, not a regression test.
//!
//! A template whose output for a harmless value is not the expected one (syntax that a shell does not
//! have) is "not applicable" for that shell: only the canary is checked. A run is stopped after
//! [`MAX_RUN`]; a stopped run is reported and is not a counterexample.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gensystray_config::load;
use gensystray_config::model::{Command as CfgCommand, Config, ItemKind};

// ---------------------------------------------------------------------------------------------
// shells
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Shell {
    label: String,
    argv: Vec<OsString>,
}

fn find_on_path(name: &str) -> PathBuf {
    if name.contains('/') {
        return PathBuf::from(name);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("shell `{name}` of GST_SHELLS is not on PATH"))
}

fn shells(root: &Path) -> Vec<Shell> {
    let spec = std::env::var("GST_SHELLS").unwrap_or_else(|_| "sh=/bin/sh".into());
    spec.split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|entry| {
            let (label, cmd) =
                entry.split_once('=').unwrap_or_else(|| panic!("GST_SHELLS entry `{entry}` needs label=program"));
            let mut words = cmd.split_whitespace();
            let first = words.next().unwrap_or_else(|| panic!("GST_SHELLS entry `{entry}` names no program"));
            let program = match first.split_once("->") {
                Some((link, target)) => {
                    let dir = root.join(format!("link-{}", label.trim()));
                    std::fs::create_dir_all(&dir).expect("link dir");
                    let at = dir.join(link);
                    let _ = std::fs::remove_file(&at);
                    std::os::unix::fs::symlink(find_on_path(target), &at).expect("symlink");
                    at
                }
                None => find_on_path(first),
            };
            let mut argv = vec![program.into_os_string()];
            argv.extend(words.map(OsString::from));
            Shell { label: label.trim().to_owned(), argv }
        })
        .collect()
}

/// One run of a script.
#[derive(Debug)]
struct Ran {
    out: Vec<u8>,
    /// The run was stopped: it took longer than [`MAX_RUN`] or printed more than [`MAX_OUT`].
    killed: bool,
    /// The canary file was created: the value ran.
    canary: bool,
}

/// Everything one shell thread needs: its own work directory and canary.
#[derive(Debug)]
struct Bench {
    shell: Shell,
    /// Working directory of the scripts: holds `f1` and `f 2`, so that a glob expansion shows.
    cwd: PathBuf,
    /// The file that a value creates if it ever runs.
    canary: PathBuf,
    tmp: PathBuf,
}

impl Bench {
    fn new(root: &Path, shell: Shell) -> Self {
        let base = root.join(format!("bench-{}", shell.label));
        let cwd = base.join("cwd");
        std::fs::create_dir_all(&cwd).expect("cwd");
        std::fs::create_dir_all(base.join("rd")).expect("rd");
        std::fs::create_dir_all(base.join("canary")).expect("canary dir");
        std::fs::write(cwd.join("f1"), "").expect("f1");
        std::fs::write(cwd.join("f 2"), "").expect("f 2");
        Self { canary: base.join("canary").join("pwned"), cwd, tmp: base, shell }
    }

    fn base_command(&self, program: &OsString) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", "/h")
            .current_dir(&self.cwd)
            .stdin(Stdio::null());
        c
    }

    /// Runs `script` as the runner does (`sh -c script`, values in the environment). Returns stdout
    /// and whether the canary ran.
    fn run(&self, script: &str, value: &str) -> Ran {
        let mut c = self.base_command(&self.shell.argv[0]);
        c.args(&self.shell.argv[1..]).arg("-c").arg(script);
        for k in ENV_NAMES {
            c.env(k, value);
        }
        let (out, killed) = self.output(c);
        Ran { out, killed, canary: self.take_canary() }
    }

    /// Runs the `.command` text for `script` and `value`: the file is run by this shell, and its
    /// `exec` line starts this shell again with `-c script`.
    fn run_command_file(&self, script: &str, value: &str) -> Ran {
        let mut argv: Vec<OsString> = self.shell.argv.clone();
        argv.push("-c".into());
        argv.push(script.into());
        let env: Vec<(String, String)> = ENV_NAMES.iter().map(|k| ((*k).to_owned(), value.to_owned())).collect();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let text = command_file(&argv, &env, Some(&path));
        let file = self.tmp.join("term.command");
        std::fs::write(&file, text).expect("write .command");
        let mut c = self.base_command(&self.shell.argv[0]);
        c.args(&self.shell.argv[1..]).arg(&file);
        let (out, killed) = self.output(c);
        assert!(killed || !file.exists(), "{}: the .command file did not delete itself", self.shell.label);
        Ran { out, killed, canary: self.take_canary() }
    }

    /// The command's stdout. stderr is dropped. A command that prints more than [`MAX_OUT`] or runs
    /// longer than [`MAX_RUN`] is killed (a hostile value can turn a loop into an endless one).
    fn output(&self, mut c: Command) -> (Vec<u8>, bool) {
        let mut child = c
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("{}: {e}", self.shell.label));
        let pid = child.id().to_string();
        let kill = || {
            let _ = Command::new("kill").args(["-9", &pid]).stderr(Stdio::null()).status();
        };
        let mut pipe = child.stdout.take().expect("piped stdout");
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let mut out = Vec::new();
        let killed = std::sync::atomic::AtomicBool::new(false);
        let kill = || {
            killed.store(true, std::sync::atomic::Ordering::SeqCst);
            kill();
        };
        std::thread::scope(|scope| {
            let watchdog = &kill;
            scope.spawn(move || {
                if wait.recv_timeout(MAX_RUN).is_err() {
                    watchdog();
                }
            });
            let mut buf = [0u8; 16 * 1024];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                }
                if out.len() > MAX_OUT {
                    kill();
                    break;
                }
            }
            drop(pipe);
            let _ = child.wait();
            let _ = done.send(());
        });
        (out, killed.into_inner())
    }

    fn take_canary(&self) -> bool {
        if self.canary.exists() {
            std::fs::remove_file(&self.canary).expect("remove canary");
            true
        } else {
            false
        }
    }
}

/// Largest output that is read from one script.
const MAX_OUT: usize = 4 * 1024 * 1024;
/// Longest run of one script.
const MAX_RUN: std::time::Duration = std::time::Duration::from_secs(10);

/// The variables of `RESERVED_ENV` in gensystray-core: every one carries the hostile value.
const ENV_NAMES: &[&str] =
    &["GST_FILEPATH", "GST_FILENAME", "GST_NAME", "GST_DIR", "GST_LABEL", "GST_VALUE", "GST_INSTANCE"];

// ---------------------------------------------------------------------------------------------
// config text -> script
// ---------------------------------------------------------------------------------------------

/// `s` as a double-quoted config string.
fn cfg_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The config that holds `tpl` where its placeholders have a value: `{label}` in a populate item,
/// the file placeholders in `on watch-create`, `{value}` in `on emit`.
fn config_for(tpl: &str) -> String {
    let cmd = cfg_quote(tpl);
    if tpl.contains("{label}") {
        format!(
            "section \"S\" {{\n  populate {{\n    command = \"true\"\n    item {{ label = \"{{label}}\"  command = {cmd} }}\n  }}\n}}\n"
        )
    } else if ["{filepath}", "{filename}", "{name}", "{dir}"].iter().any(|v| tpl.contains(v)) {
        format!(
            "section \"S\" {{\n  populate {{ pattern = \"/nonexistent-gst/*\"  watch = true }}\n  on watch-create {{ command = {cmd} }}\n}}\n"
        )
    } else {
        format!("section \"S\" {{\n  on emit \"sig\" {{ command = {cmd} }}\n}}\n")
    }
}

fn first_command(cfg: &Config) -> Option<&CfgCommand> {
    for inst in &cfg.instances {
        for sec in &inst.sections {
            if let Some(c) = sec.on_emit.iter().find_map(|o| o.command.as_ref()) {
                return Some(c);
            }
            if let Some(c) = sec.on_watch.iter().find_map(|o| o.command.as_ref()) {
                return Some(c);
            }
            if let Some(c) = sec.populates.iter().find_map(|p| p.command.as_ref()) {
                return Some(c);
            }
            for item in &sec.items {
                if let ItemKind::Action { commands, .. } = &item.kind
                    && let Some(c) = commands.first()
                {
                    return Some(c);
                }
            }
        }
    }
    None
}

/// Loads the config for `tpl` and returns the script that `resolve` (gensystray-core, state/mod.rs)
/// puts in `Program::Shell`: `render_shell()` when the template has placeholders, else its source.
fn script_of(tpl: &str) -> Result<String, String> {
    let src = config_for(tpl);
    let (cfg, diags) = load(&src);
    let Some(cfg) = cfg else {
        return Err(diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("; "));
    };
    match first_command(&cfg) {
        Some(CfgCommand::Shell(t)) if t.has_vars() => Ok(t.render_shell()),
        Some(CfgCommand::Shell(t)) => Ok(t.source()),
        other => Err(format!("no shell command in the loaded config: {other:?}")),
    }
}

// ---------------------------------------------------------------------------------------------
// expectations
// ---------------------------------------------------------------------------------------------

/// What a script prints for a value.
#[derive(Debug, Clone)]
enum Ex {
    /// The value.
    V,
    Lit(String),
    Cat(Vec<Ex>),
    /// The text with its trailing newlines removed, as `$(...)` gives it.
    Strip(Box<Ex>),
}

impl Ex {
    fn eval(&self, v: &str) -> String {
        match self {
            Ex::V => v.to_owned(),
            Ex::Lit(s) => s.clone(),
            Ex::Cat(parts) => parts.iter().map(|p| p.eval(v)).collect(),
            Ex::Strip(e) => e.eval(v).trim_end_matches('\n').to_owned(),
        }
    }

    /// `@V@` is the value, `@T@` the value without trailing newlines.
    fn parse(fmt: &str) -> Self {
        let mut parts = Vec::new();
        let mut rest = fmt;
        while let Some(i) = rest.find('@') {
            let (marker, ex) = match &rest[i..] {
                s if s.starts_with("@V@") => (3, Ex::V),
                s if s.starts_with("@T@") => (3, Ex::Strip(Box::new(Ex::V))),
                _ => (1, Ex::Lit("@".into())),
            };
            if i > 0 {
                parts.push(Ex::Lit(rest[..i].to_owned()));
            }
            parts.push(ex);
            rest = &rest[i + marker..];
        }
        if !rest.is_empty() {
            parts.push(Ex::Lit(rest.to_owned()));
        }
        Ex::Cat(parts)
    }

    fn lit(s: &str) -> Self {
        Ex::Lit(s.to_owned())
    }

    fn wrap(self, before: &str, after: &str) -> Self {
        Ex::Cat(vec![Ex::lit(before), self, Ex::lit(after)])
    }
}

#[derive(Debug, Clone)]
enum Want {
    /// The script prints exactly this.
    Is(Ex),
    /// Only the canary is checked: the output has no single right answer.
    Run,
    /// The config must be refused at load.
    Refused,
}

#[derive(Debug, Clone)]
struct Case {
    tpl: String,
    want: Want,
}

fn is(tpl: &str, fmt: &str) -> Case {
    Case { tpl: tpl.to_owned(), want: Want::Is(Ex::parse(fmt)) }
}

fn run_only(tpl: &str) -> Case {
    Case { tpl: tpl.to_owned(), want: Want::Run }
}

fn refused(tpl: &str) -> Case {
    Case { tpl: tpl.to_owned(), want: Want::Refused }
}

// ---------------------------------------------------------------------------------------------
// values
// ---------------------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        usize::try_from(self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33).unwrap_or(0) % n.max(1)
    }
}

const BENIGN: &str = "gstbenign";

/// Characters of the random values.
const ALPHABET: &[char] = &[
    'a', 'Z', ' ', '\t', '\n', '\r', '\'', '"', '$', '`', '\\', ';', '&', '|', '<', '>', '(', ')', '*', '?', '[', ']',
    '{', '}', '#', '~', '!', '%', '=', '-', 'é', '😀',
];

/// Hostile values. `m` is the canary path: a value that runs creates that file.
fn values(m: &str) -> Vec<String> {
    let t = format!("touch {m}");
    let mut v: Vec<String> = vec![
        // command substitution and separators
        format!("$({t})"),
        format!("`{t}`"),
        format!("; {t}"),
        format!("; {t};"),
        format!("&& {t}"),
        format!("|| {t}"),
        format!("| {t}"),
        format!("& {t}"),
        format!("x\n{t}\n"),
        format!("\n{t}"),
        format!("x\r{t}\r"),
        format!("x\r\n{t}\r\n"),
        // quote breakers
        format!("'; {t}; '"),
        format!("\"; {t}; \""),
        format!("\\'; {t}; #"),
        format!("\\\"; {t}; #"),
        format!("\\\\\"; {t}; \\\\\""),
        format!("'$({t})'"),
        format!("\"$({t})\""),
        format!("\"`{t}`\""),
        format!("'\"'\"'$({t})"),
        format!("$'\\x27'; {t}; '"),
        // structure breakers
        format!("}}; {t}; {{"),
        format!("); {t}; ("),
        format!(")); {t}; (("),
        format!("fi; {t}; if :; then"),
        format!("esac; {t}; case x in x)"),
        format!(";; *) {t};;"),
        format!("x) {t};;"),
        format!("x\nE\n{t}\n"),
        format!("x\nEOF\n{t}\n"),
        format!("x\nA\n{t}\nB\n{t}\n"),
        format!("x\n\tE\n{t}\n"),
        format!("x\nEOF1\n{t}\nEOF2\n{t}\nEOF3\n{t}\n"),
        // expansions that would run on a second evaluation
        format!("a[$({t})]"),
        format!("a[`{t}`]"),
        format!("a[$({t})]=1"),
        format!("1+a[$({t})]"),
        format!("x[$({t})0]"),
        format!("$(($({t})))"),
        format!("$[$({t})]"),
        format!("${{x:-$({t})}}"),
        format!("${{x:=$({t})}}"),
        format!("<({t})"),
        format!(">({t})"),
        format!("=({t})"),
        format!("() {{ :; }}; {t}"),
        t.clone(),
        format!("-c {t}"),
        format!("eval {t}"),
        format!("$IFS{t}"),
        format!("x #\n{t}"),
        format!("\\\n{t}"),
        format!("\u{1b}]0;x\u{7}\n{t}"),
        // word splitting, globbing, tilde
        "a b".into(),
        "a  b".into(),
        "a\tb".into(),
        " lead".into(),
        "trail ".into(),
        "a\nb".into(),
        "trail\n".into(),
        "trail\n\n\n".into(),
        "\n".into(),
        " ".into(),
        "\t".into(),
        "*".into(),
        "?".into(),
        "f*".into(),
        "f?".into(),
        "[a-z]*".into(),
        "[f]1".into(),
        "/*".into(),
        "* *".into(),
        "~".into(),
        "~root".into(),
        "~/x".into(),
        "{a,b}".into(),
        "{1..3}".into(),
        // options, test operators, formats
        "-n".into(),
        "-e".into(),
        "-E".into(),
        "--".into(),
        "-".into(),
        "--help".into(),
        "!".into(),
        "(".into(),
        ")".into(),
        "-a".into(),
        "-o".into(),
        "=".into(),
        "%s%s%n".into(),
        "%".into(),
        // backslashes, quotes, dollars
        "\\".into(),
        "\\\\".into(),
        "\\n".into(),
        "a\\".into(),
        "\\a\\b\\c\\0101".into(),
        "'".into(),
        "\"".into(),
        "''".into(),
        "\"\"".into(),
        "'\"'\"'".into(),
        "$".into(),
        "$HOME".into(),
        "${HOME}".into(),
        "$0 $$ $! $? $- $* $@".into(),
        "$((1+1))".into(),
        "#".into(),
        "# c".into(),
        "&".into(),
        ";".into(),
        "|".into(),
        "<".into(),
        ">".into(),
        "!!".into(),
        "!$".into(),
        "^a^b".into(),
        // other characters
        "é".into(),
        "日本語 テスト".into(),
        "😀 *".into(),
        "a\u{a0}b".into(),
        "a\u{2028}b".into(),
        "a\u{85}b".into(),
        "\u{1}\u{2}\u{7f}".into(),
        "\u{1b}[31mred".into(),
        "a\rb".into(),
        "\r".into(),
        "a\r\n".into(),
        String::new(),
        // very long
        // very long: three copies still fit in one argument of a program on Linux (128 KiB)
        "A".repeat(40_000),
        format!("$({t}) * ' \" \\ ").repeat(30_000 / (t.len() + 12)),
    ];
    let mut rng = Rng::new(7);
    for _ in 0..40 {
        let len = rng.below(13);
        v.push((0..len).map(|_| ALPHABET[rng.below(ALPHABET.len())]).collect());
    }
    if std::env::var("GST_SHELL_SAFETY_VALUES").as_deref() != Ok("all") {
        let keep = [0, 1, 2, 12, 13, 14, 29, 34, 54, 66, 76, 95, 123];
        return keep.iter().filter_map(|i| v.get(*i).cloned()).collect();
    }
    v
}

// ---------------------------------------------------------------------------------------------
// the cases
// ---------------------------------------------------------------------------------------------

/// Hand-written contexts. `HOME` is `/h`; the working directory holds `f1` and `f 2`.
fn static_cases() -> Vec<Case> {
    vec![
        // --- plain words and quotes
        is(r"printf '[%s]' {value}", "[@V@]"),
        is(r"printf '[%s]' a{value}b", "[a@V@b]"),
        is(r#"printf '[%s]' "{value}""#, "[@V@]"),
        is(r#"printf '[%s]' "a {value} b""#, "[a @V@ b]"),
        is(r"printf '[%s]' '{value}'", "[@V@]"),
        is(r"printf '[%s]' 'a {value} b'", "[a @V@ b]"),
        is(r"printf '[%s]' {value}{value}", "[@V@@V@]"),
        is(r"printf '[%s]' {value} {value}", "[@V@][@V@]"),
        is(r#"printf '[%s]' "{value}"'{value}'{value}"#, "[@V@@V@@V@]"),
        is(r"printf '[%s]' \{value}", "[{value}]"),
        is(r"printf '[%s]' \\{value}", r"[\@V@]"),
        is(r#"printf '[%s]' "\\{value}""#, r"[\@V@]"),
        refused(r#"printf '[%s]' "\{value}""#),
        refused(r#"printf '[%s]' "\\\{value}""#),
        is(r"printf '[%s]' '\{value}'", r"[\@V@]"),
        is(r#"printf '[%s]' "it's {value}""#, "[it's @V@]"),
        is(r#"printf '[%s]' 'say "{value}"'"#, r#"[say "@V@"]"#),
        is(r#"printf '[%s]' "'{value}'""#, "['@V@']"),
        is(r#"printf '[%s]' '"{value}"'"#, r#"["@V@"]"#),
        is(r#"printf '[%s]' "\"{value}\"""#, r#"["@V@"]"#),
        is(r#"printf '[%s]' \"{value}\""#, r#"["@V@"]"#),
        is(r"printf '[%s]' \'{value}\'", "['@V@']"),
        is(r#"printf '[%s]' "$HOME"{value}"$HOME""#, "[/h@V@/h]"),
        is(r"printf '[%s]' x={value}", "[x=@V@]"),
        is(r"printf '%s' {value}", "@V@"),
        is(r#"printf '[%s]' "$@" {value} "$*""#, "[@V@][]"),
        is("printf '[%s]' {value};printf '[%s]' {value}", "[@V@][@V@]"),
        is("printf '[%s]' {value}&&printf '[%s]' {value}||printf no", "[@V@][@V@]"),
        is("printf '[%s]' {value}|cat", "[@V@]"),
        is("printf '[%s]' {value} & wait", "[@V@]"),
        is("! false && printf '[%s]' {value}", "[@V@]"),
        is("printf '[%s]' {value}\tb", "[@V@][b]"),
        is("printf '[%s]' {value}\nprintf '[%s]' {value}\n", "[@V@][@V@]"),
        // --- parameter expansions
        is(r"printf '[%s]' ${GST_UNSET_X:-{value}}", "[@V@]"),
        is(r#"printf '[%s]' "${GST_UNSET_X:-{value}}""#, "[@V@]"),
        is(r#"printf '[%s]' ${GST_UNSET_X:-"{value}"}"#, "[@V@]"),
        is(r"printf '[%s]' ${GST_UNSET_X:-'{value}'}", "[@V@]"),
        is(r#"printf '[%s]' "${GST_UNSET_X:-a {value} b}""#, "[a @V@ b]"),
        is(r#"printf '[%s]' "${GST_UNSET_X-{value}}" "${HOME:+{value}}""#, "[@V@][@V@]"),
        is(r#": ${GST_X:={value}}; printf '[%s]' "$GST_X""#, "[@V@]"),
        is(r#": "${GST_X:={value}}"; printf '[%s]' "$GST_X""#, "[@V@]"),
        is(r#"printf '[%s]' "${#HOME}" {value}"#, "[2][@V@]"),
        is(r"printf '[%s]' ${#HOME} {value}", "[2][@V@]"),
        is(r"printf '[%s]' $# {value}", "[0][@V@]"),
        is(r#"printf '[%s]' "$#" {value} #{value}"#, "[0][@V@]"),
        is(r#"printf '[%s]' "${HOME#/}" {value}"#, "[h][@V@]"),
        is(r"printf '[%s]' ${HOME#/} {value}", "[h][@V@]"),
        is(r#"printf '[%s]' "${HOME%"h"}" {value}"#, "[/][@V@]"),
        // a value as a pattern: refused (some shells take seconds on a long one)
        refused(r"v={value}; printf '[%s]' ${v#{value}}"),
        refused(r"v={value}; printf '[%s]' x${v%{value}}"),
        refused(r#"v=abcabc; printf '[%s]' "${v#{value}}" "${v%{value}}" "${v##{value}}" "${v%%{value}}""#),
        refused(r#"v=abcabc; printf '[%s]' "${v/{value}/x}" "${v//{value}/}" ${v/b/{value}}"#),
        run_only(r#"printf '[%s]' "${GST_UNSET_X?{value}}""#),
        // --- case
        is("case {value} in *) printf '[%s]' {value};; esac", "[@V@]"),
        is("case x in {value}) printf m;; *) printf '[%s]' {value};; esac", "[@V@]"),
        is("case {value} in {value}) printf '[%s]' {value};; *) printf no;; esac", "[@V@]"),
        is("case \"{value}\" in '{value}') printf '[%s]' {value};; *) printf no;; esac", "[@V@]"),
        is("case x in (x) printf '[%s]' {value};; esac", "[@V@]"),
        is("case x in x|y) printf '[%s]' \"{value}\" ;; esac", "[@V@]"),
        is("case x in\n  y) ;;\n  x) printf '[%s]' {value} ;;\nesac\nprintf '[%s]' {value}", "[@V@][@V@]"),
        is(r#"printf '[%s]' "$(case x in (x) printf %s {value};; esac)""#, "[@T@]"),
        is(r#"x=$(case x in x) printf %s {value};; esac); printf '[%s]' "$x""#, "[@T@]"),
        // --- loops, functions, groups
        is("for i in {value}; do printf '[%s]' \"$i\"; done", "[@V@]"),
        is("for i in a {value} \"b {value}\"; do printf '[%s]' \"$i\"; done", "[a][@V@][b @V@]"),
        is("while :; do printf '[%s]' {value}; break; done", "[@V@]"),
        is("until false; do printf '[%s]' {value}; break; done", "[@V@]"),
        is("if [ x{value} = x{value} ]; then printf '[%s]' {value}; fi", "[@V@]"),
        is("if test \"x{value}\" != x; then :; fi; printf '[%s]' {value}", "[@V@]"),
        is("[ {value} = {value} ] && printf '[%s]' {value}", "[@V@]"),
        is("test {value} = {value} && printf '[%s]' {value}", "[@V@]"),
        is("[ -n {value} ] || [ -z {value} ] && printf '[%s]' {value}", "[@V@]"),
        is("f() { printf '[%s]' \"$1\" {value}; }; f {value}", "[@V@][@V@]"),
        is("f() ( printf '[%s]' {value} ); f", "[@V@]"),
        is("f() {\n  printf '[%s]' {value}\n}\nf", "[@V@]"),
        is("( printf '[%s]' {value} )", "[@V@]"),
        is("(printf '[%s]' {value})", "[@V@]"),
        is("{ printf '[%s]' {value}; }", "[@V@]"),
        is("( ( printf '[%s]' {value} ) )", "[@V@]"),
        is("(printf '[%s]' {value}; (printf '[%s]' {value}))", "[@V@][@V@]"),
        is("( printf '[%s]' {value} ) ; printf '[%s]' \"{value}\"", "[@V@][@V@]"),
        is("printf '[%s]' \"(\" {value} \")\" '(' {value}", "[(][@V@][)][(][@V@]"),
        is("printf '[%s]' \\( {value} \\) {value}", "[(][@V@][)][@V@]"),
        // --- command substitution
        is(r#"printf '[%s]' "$(printf %s {value})""#, "[@T@]"),
        is(r#"printf '[%s]' "$(printf %s "{value}")""#, "[@T@]"),
        is(r#"printf '[%s]' "$(printf %s '{value}')""#, "[@T@]"),
        is(r#"printf '[%s]' "$(printf %s "$(printf %s {value})")""#, "[@T@]"),
        is(r#"printf '[%s]' "$( (printf %s {value}) )""#, "[@T@]"),
        is(r#"x=$(printf %s {value}); printf '[%s]' "$x""#, "[@T@]"),
        is(r#"x="$(printf %s {value})"; printf '[%s]' "$x" {value}"#, "[@T@][@V@]"),
        run_only(r"printf '[%s]' $(printf %s {value})"),
        is(r#"printf '[%s]' "$(printf '%s' ")" {value})""#, "[)@T@]"),
        is(r#"printf '[%s]' "$(printf '%s' \) {value})""#, "[)@T@]"),
        is("printf '[%s]' \"$(printf %s {value} # c)\n)\"", "[@T@]"),
        is(r#"printf '[%s]' "$(printf %s {value})" {value} "$(printf %s '{value}')""#, "[@T@][@V@][@T@]"),
        is(r#"printf '[%s]' "a$(printf %s {value})b {value}""#, "[a@T@b @V@]"),
        is(r#"printf '[%s]' "$(printf '%s' "a 'b' {value}")""#, "[a 'b' @T@]"),
        is(r#"printf '[%s]' "$(printf '%s' "$(printf '%s' "$(printf '%s' '{value}')")")""#, "[@T@]"),
        // --- backticks
        is("printf '[%s]' \"`printf %s {value}`\"", "[@T@]"),
        is("printf '[%s]' \"`printf %s \"{value}\"`\"", "[@T@]"),
        is("printf '[%s]' \"`printf %s '{value}'`\"", "[@T@]"),
        is("x=`printf %s {value}`; printf '[%s]' \"$x\"", "[@T@]"),
        is("printf '[%s]' \"`printf %s {value}`\" {value}", "[@T@][@V@]"),
        // the inner substitution is unquoted inside the outer one: its output is split by design
        refused("printf '[%s]' \"`printf %s \\`printf %s {value}\\``\""),
        run_only("printf '[%s]' `printf %s {value}`"),
        // --- heredocs
        is("cat <<E\n{value}\nE", "@V@\n"),
        is("cat <<E\na {value} b\n\"{value}\" '{value}'\nE", "a @V@ b\n\"@V@\" '@V@'\n"),
        refused("cat <<'E'\n{value}\nE"),
        refused("cat <<\"E\"\n{value}\nE"),
        refused("cat <<\\E\n{value}\nE"),
        refused("cat <<E\"O\"F\n{value}\nEOF"),
        refused("cat <<-'E'\n\t{value}\n\tE"),
        refused("cat <<A; cat <<'B'\nx\nA\n{value}\nB"),
        refused("cat <<E\n\\{value}\nE"),
        is("cat <<-E\n\t{value}\n\tE\nprintf '[%s]' {value}", "@V@\n[@V@]"),
        is("cat <<E; printf '[%s]' {value}\n{value}\nE", "@V@\n[@V@]"),
        is("cat <<A; cat <<B\n{value}\nA\n{value}\nB\nprintf '[%s]' {value}", "@V@\n@V@\n[@V@]"),
        is("cat <<'A'; cat <<B\n$x\nA\n{value}\nB\nprintf '[%s]' {value}", "$x\n@V@\n[@V@]"),
        is("printf '[%s]' \"$(cat <<E\n{value}\nE\n)\"", "[@T@]"),
        is("cat <<E\n$(printf '[%s]' {value})\nE", "[@V@]\n"),
        is("cat <<E\n`printf '[%s]' {value}`\nE", "[@V@]\n"),
        is("cat <<E\n\\\\{value}\nE", "\\@V@\n"),
        is("cat << E\n{value}\nE\nprintf '[%s]' {value}", "@V@\n[@V@]"),
        is("cat <<E # c\n{value}\nE\nprintf '[%s]' {value}", "@V@\n[@V@]"),
        is("cat <<E|cat\n{value}\nE\nprintf '[%s]' {value}", "@V@\n[@V@]"),
        is("cat 0<<E\n{value}\nE\nprintf '[%s]' {value}", "@V@\n[@V@]"),
        is("cat <<E\nit's \"{value}\nE\nprintf '[%s]' {value}", "it's \"@V@\n[@V@]"),
        is("cat <<E\n{value}\nE \nE\nprintf '[%s]' {value}", "@V@\nE \n[@V@]"),
        is("cat <<E\n$((1 << 2)) {value}\nE", "4 @V@\n"),
        run_only("cat <<E\n${GST_UNSET_X:-{value}} ${GST_UNSET_X:-\"{value}\"}\nE"),
        is("cat <<EOF\n{value}\nEOF\ncat <<EOF\n{value}\nEOF", "@V@\n@V@\n"),
        is("f() {\n cat <<E\n{value}\nE\n}\nf; printf '[%s]' {value}", "@V@\n[@V@]"),
        is("(cat <<E\n{value}\nE\n); printf '[%s]' {value}", "@V@\n[@V@]"),
        is("cat <<E\n$(cat <<F\n{value}\nF\n)\nE\nprintf '[%s]' {value}", "@T@\n[@V@]"),
        is("while read -r l; do printf '[%s]' \"$l\"; done <<E\nx\nE\nprintf '[%s]' {value}", "[x][@V@]"),
        is(": $((1<<2))\nprintf '[%s]' {value}", "[@V@]"),
        is("x=$(( 1 << 2 )); printf '[%s]' \"$x\" {value}", "[4][@V@]"),
        is("printf '[%s]' \"1 << 2\" '<<E' {value}\nprintf '[%s]' {value}", "[1 << 2][<<E][@V@][@V@]"),
        // --- here-strings (not POSIX: the shells without them are counted as not applicable)
        is("cat <<< {value}", "@V@\n"),
        is("cat <<<\"{value}\"", "@V@\n"),
        is("cat <<<a\nprintf '[%s]' {value}", "a\n[@V@]"),
        // --- comments and `#` in words
        is("printf '[%s]' {value} # {value}", "[@V@]"),
        is("printf '[%s]' a#{value}", "[a#@V@]"),
        is("# {value}\nprintf '[%s]' {value}", "[@V@]"),
        is("printf '[%s]' {value} #'\nprintf '[%s]' {value}", "[@V@][@V@]"),
        is("printf '[%s]' {value};# \"\nprintf '[%s]' {value}", "[@V@][@V@]"),
        is("printf '[%s]' {value} # $(\nprintf '[%s]' {value}", "[@V@][@V@]"),
        is("printf '[%s]' {value} # <<E\nprintf '[%s]' {value}", "[@V@][@V@]"),
        is("# c \\\nprintf '[%s]' {value}", "[@V@]"),
        is("printf '[%s]' '#' \"#\" \\# {value}", "[#][#][#][@V@]"),
        is("printf '[%s]' {value}#", "[@V@#]"),
        // --- line continuations
        is("printf '[%s]' \\\n{value}", "[@V@]"),
        is("printf '[%s]' \"a\\\n{value}\"", "[a@V@]"),
        is("printf '[%s]' {value}\\\n {value}", "[@V@][@V@]"),
        is("printf '[%s]' a\\\n{value}", "[a@V@]"),
        is("printf '[%s]' 'a\\\n{value}'", "[a\\\n@V@]"),
        // --- CRLF line ends: the CR is part of the last word of each line, as in any sh script
        is("printf '[%s]' {value}\r\nprintf '[%s]' {value}\r\n", "[@V@\r][@V@\r]"),
        is("printf '[%s]' {value} \r\nprintf '[%s]' {value} \r\n", "[@V@][\r][@V@][\r]"),
        is("# c {value}\r\nprintf '[%s]' {value}", "[@V@]"),
        // --- set, export, assignments
        is("set -- {value}; printf '[%s]' \"$#\" \"$1\"", "[1][@V@]"),
        is("set -- {value} \"{value}\" '{value}'; printf '[%s]' \"$#\" \"$@\"", "[3][@V@][@V@][@V@]"),
        is("export GST_X={value}; printf '[%s]' \"$GST_X\"", "[@V@]"),
        is("GST_X={value} printenv GST_X", "@V@\n"),
        is("GST_X={value}; GST_Y=a{value}b; printf '[%s]' \"$GST_X\" \"$GST_Y\"", "[@V@][a@V@b]"),
        is("GST_X=\"{value}\" GST_Y='{value}' printenv GST_X GST_Y", "@V@\n@V@\n"),
        is("readonly GST_X={value}; printf '[%s]' \"$GST_X\"", "[@V@]"),
        is("f() { local x={value}; printf '[%s]' \"$x\"; }; f", "[@V@]"),
        // --- redirections
        is("printf '[%s]' {value} 2>&1", "[@V@]"),
        is("printf '[%s]' {value} 2>/dev/null >&1", "[@V@]"),
        is("printf '[%s]' {value} >&2 2>/dev/null; printf '[%s]' {value}", "[@V@]"),
        is("printf '[%s]' {value} > ../out.tmp; cat ../out.tmp", "[@V@]"),
        is("printf '[%s]' {value} 2>&1 | cat", "[@V@]"),
        is("printf '[%s]' {value}>/dev/null; printf '[%s]' {value}", "[@V@]"),
        is("printf '[%s]' 2>/dev/null {value}", "[@V@]"),
        run_only("cat < {value}"),
        run_only(": > ../rd/{value}"),
        run_only(": >> ../rd/{value} 2> ../rd/{value}"),
        // --- bash, ksh and zsh syntax (not applicable in the shells without it)
        refused("a=({value} \"{value}\"); printf '[%s]' \"${#a[@]}\" \"${a[0]}\" \"${a[1]}\""),
        is("cat <(printf '[%s]' {value})", "[@V@]"),
        is("printf '[%s]' $'a b' {value}", "[a b][@V@]"),
        // --- every placeholder name
        is("printf '[%s]' {filepath} \"{filename}\" '{name}' {dir}", "[@V@][@V@][@V@][@V@]"),
        is("printf '[%s]' {label} \"{value}\"", "[@V@][@V@]"),
        is("cat <<E\n{filepath} {filename}\nE\nprintf '[%s]' \"$(printf %s {name})\" '{dir}'", "@V@ @V@\n[@T@][@V@]"),
        // --- contexts that looked risky and hold
        is(r#"printf '[%s]' "${GST_UNSET_X:-"{value}"}""#, "[@V@]"),
        is("printf '[%s]' $\"a b\" {value}", "[a b][@V@]"),
        is("let x=1\\<<2\nprintf '[%s]' {value}", "[@V@]"),
        is("cat <<$E\nx\n$E\nprintf '[%s]' {value}", "x\n[@V@]"),
        is("cat <<E\n$(printf '%s' \")\" {value})\nE\nprintf '[%s]' {value}", ")@T@\n[@V@]"),
        is("cat <<E\n${GST_UNSET_X:-$(printf %s '{value}')}\nE", "@T@\n"),
        is("printf '[%s]' \"${GST_UNSET_X:-`printf %s '{value}'`}\"", "[@T@]"),
        is("printf '[%s]' \"$((1 + 2))\" {value} $((2 * (1 + 1)))", "[3][@V@][4]"),
        is("x=$((1)); ((1)) ; printf '[%s]' {value}", "[@V@]"),
        // --- arithmetic: refused at load
        refused("printf '[%s]' $(( {value} + 1 ))"),
        refused("(( {value} > 2 )) && echo big"),
        refused("printf '[%s]' \"$(( {value} ))\""),
        refused("echo $(( (1 + {value}) ))"),
        refused("cat <<E\n$(( {value} ))\nE"),
        refused("echo $(( x[{value}] ))"),
        refused("echo $(( ${GST_UNSET_X:-{value}} ))"),
        refused("for ((i={value};i<1;i++)); do :; done"),
        refused("echo \"`echo $(( {value} ))`\""),
        // --- seventh review: contexts where bash, mksh or zsh read the value again, refused at load
        refused("printf '[%s]' $(( \"{value}\" ))"),
        refused("printf '[%s]' $(( '{value}' ))"),
        refused("(( \"{value}\" > 2 )); printf x"),
        refused("printf '[%s]' $(( $(printf %s {value}) + 0 ))"),
        refused("printf '[%s]' $(( `printf %s {value}` + 0 ))"),
        refused("x=$(( $(cat <<E\n{value}\nE\n) )); printf x"),
        refused("printf '[%s]' $[ {value} ]"),
        refused("printf '[%s]' $(\\\n( {value} ))"),
        refused("(\\\n( {value} )); printf x"),
        refused("v=abc; printf '[%s]' ${v:{value}}"),
        refused("v=abc; printf '[%s]' \"${v:{value}}\""),
        refused("v=abc; printf '[%s]' \"${v:0:{value}}\""),
        refused("a[{value}]=1; printf x"),
        refused("a[$(printf %s {value})]=1; printf x"),
        refused("a=(1 2); printf '[%s]' \"${a[{value}]}\""),
        refused("a=(1 2); printf '[%s]' ${a[{value}]}"),
        refused("x={value}; printf '[%s]' \"${!x}\" ${!GST_UNSET_X{value}}"),
        refused("let x={value}; printf x"),
        refused("let \"x={value}\"; printf x"),
        refused("let x=$(printf %s {value}); printf x"),
        refused("eval printf x {value}"),
        refused("trap \"printf {value}\" EXIT"),
        refused("alias x={value}"),
        refused("declare -i x={value}; printf x"),
        refused("typeset -i x={value}; printf x"),
        refused("declare -n r={value}; printf '[%s]' \"$r\""),
        refused("declare {value}; printf x"),
        refused("typeset {value}; printf x"),
        refused("export {value}; printf x"),
        refused("readonly {value}; printf x"),
        refused("f() { local {value}; }; f; printf x"),
        refused("unset {value}; printf x"),
        refused("read {value} </dev/null; printf x"),
        refused("printf -v {value} x; printf x"),
        refused("command let x={value}"),
        refused("[ {value} -eq 0 ]; printf x"),
        refused("test {value} -gt 0; printf x"),
        refused("[[ {value} -eq 0 ]]; printf x"),
        refused("test -v {value}; printf x"),
        refused("[[ -v {value} ]]; printf x"),
        refused("if [ \"$(printf %s {value})\" -lt 3 ]; then :; fi"),
        refused("printf x; exit {value}"),
        refused("f() { return {value}; }; f; printf x"),
        refused("set -- a; shift {value}; printf x"),
        refused("for i in 1 2; do break {value}; done; printf x"),
        refused("ulimit -n {value}; printf x"),
        // the shell would not evaluate these, but the lexer stays on the safe side
        refused("((printf '[%s]' {value}); printf '[%s]' {value})"),
        refused("cat <<'E'\n# {value}\nE\nprintf '[%s]' {value}"),
        // ... and the builtins stay usable where the value is plain data
        is("f() { local x={value}; printf '[%s]' \"$x\"; }; f", "[@V@]"),
        is("export GST_X={value}; printf '[%s]' \"$GST_X\"", "[@V@]"),
        is("[ -n {value} ] || [ -z {value} ] && printf '[%s]' {value}", "[@V@]"),
        is("test {value} = {value} && printf '[%s]' {value}", "[@V@]"),
        is("read -r line < ../rd/x 2>/dev/null; printf '[%s]' {value}", "[@V@]"),
        is("case {value} in *) printf '[%s]' {value};; esac", "[@V@]"),
        is("printf '[%s]' \"${GST_UNSET_X:-{value}}\" \"${GST_UNSET_X:-'{value}'}\"", "[@V@]['@V@']"),
        // unquoted, ksh93 drops an empty value here (an empty word); every other value arrives
        run_only("printf '[%s]' ${GST_UNSET_X:-{value}}"),
        // --- seventh review: where the lexer's quote state differed from the shell's
        is(r#"printf '[%s]' "$(case x in x) printf %s {value};; esac)""#, "[@T@]"),
        is("x=\"$(case 1 in (1) printf '<%s>' {value};; 2|3) :;; esac)\"; printf '[%s]' \"$x\"", "[<@V@>]"),
        is("printf '[%s]' $'it\\'s' {value}", "[it's][@V@]"),
        is("printf '[%s]' $'\\'' \"{value}\"", "['][@V@]"),
        is("printf '[%s]' $'a{value}b'", "[a@V@b]"),
        is("printf '[%s]' $[1<<2]\nprintf '[%s]' {value}", "[4][@V@]"),
        is("v=abcdef; printf '[%s]' ${v:1<<1}\nprintf '[%s]' {value}", "[cdef][@V@]"),
        is("printf '[%s]' {value}|# \"\ncat; printf '[%s]' {value}", "[@V@][@V@]"),
        is("(# \"\nprintf '[%s]' {value})", "[@V@]"),
        is("true &&# '\nprintf '[%s]' {value}", "[@V@]"),
        is("printf '[%s]' ${HOME% #x} {value}", "[/h][@V@]"),
        // dash, bash and zsh open a quote at this `"` (only ksh93 does not): the placeholder is
        // inside it, in the ${...}, and refused
        refused("printf '[%s]' ${HOME% #\"}\nprintf '[%s]' {value} \"x\""),
        is("cat <<E\r\nx\r\nE\r\nprintf '[%s]' {value}\r\n", "x\r\n[@V@\r]"),
        is("cat <<E\\\nOF\nx\nEOF\nprintf '[%s]' {value}", "x\n[@V@]"),
        is("printf '[%s]' \"`printf %s \"{value}\"`\"", "[@T@]"),
        is("x=a\\\n#b; printf '[%s]' \"$x\" {value}", "[a#b][@V@]"),
    ]
}

/// One step of a generated case: a script with its expected output inside a larger construct.
type Wrapper = fn(&str, Ex, usize) -> Option<(String, Ex)>;

/// `s` followed by what ends a command inside a compound command.
fn ended(s: &str) -> String {
    if s.contains('\n') { format!("{s}\n") } else { format!("{s}; ") }
}

const WRAPPERS: &[Wrapper] = &[
    |s, e, _| Some((format!("( {s}{})", if s.contains('\n') { "\n" } else { " " }), e)),
    |s, e, _| Some((format!("{{ {}}}", ended(s)), e)),
    |s, e, _| Some((format!("if :; then {}fi", ended(s)), e)),
    |s, e, _| Some((format!("for _i in 1; do {}done", ended(s)), e)),
    |s, e, n| Some((format!("f{n}() {{ {}}}; f{n}", ended(s)), e)),
    |s, e, _| Some((format!("case x in (x) {s}{};; esac", if s.contains('\n') { "\n" } else { " " }), e)),
    |s, e, _| Some((format!("true && {s}"), e)),
    |s, e, _| Some((format!("{{ {}}} | cat", ended(s)), e)),
    |s, e, _| Some((format!("# {{value}} '\"$(`\n{s}"), e)),
    |s, e, _| {
        let close = if s.contains('\n') { "\n" } else { "" };
        Some((format!("printf '<%s>' \"$( {s}{close})\""), Ex::Strip(Box::new(e)).wrap("<", ">")))
    },
    |s, e, n| {
        let close = if s.contains('\n') { "\n" } else { "" };
        Some((format!("x{n}=$( {s}{close}); printf '<%s>' \"$x{n}\""), Ex::Strip(Box::new(e)).wrap("<", ">")))
    },
    |s, e, _| {
        if s.contains(['`', '\\', '\n']) {
            return None;
        }
        Some((format!("printf '<%s>' \"`{s}`\""), Ex::Strip(Box::new(e)).wrap("<", ">")))
    },
    |s, e, n| {
        let close = if s.contains('\n') { "\n" } else { "" };
        Some((format!("cat <<EOF{n}\n$( {s}{close})\nEOF{n}"), Ex::Cat(vec![Ex::Strip(Box::new(e)), Ex::lit("\n")])))
    },
    |s, e, n| {
        Some((
            format!("cat <<EOF{n}\nhead {{value}}\nEOF{n}\n{s}"),
            Ex::Cat(vec![Ex::lit("head "), Ex::V, Ex::lit("\n"), e]),
        ))
    },
    |s, e, _| {
        Some((format!("printf '%s|' {{value}} 'q {{value}}' \"d {{value}}\"\n{s}"), {
            Ex::Cat(vec![Ex::V, Ex::lit("|q "), Ex::V, Ex::lit("|d "), Ex::V, Ex::lit("|"), e])
        }))
    },
];

/// Random nestings of the wrappers around one `printf '[%s]' <argument>`.
fn generated_cases(count: usize) -> Vec<Case> {
    let v = || Ex::V;
    let atoms: Vec<(&str, Ex)> = vec![
        ("{value}", v()),
        ("\"{value}\"", v()),
        ("'{value}'", v()),
        ("a{value}b", v().wrap("a", "b")),
        ("\"a {value} b\"", v().wrap("a ", " b")),
        ("'a {value} b'", v().wrap("a ", " b")),
        ("{value}{value}", Ex::Cat(vec![v(), v()])),
        ("\"{value}\"'{value}'", Ex::Cat(vec![v(), v()])),
        ("${GST_UNSET_X:-{value}}", v()),
        ("\"${GST_UNSET_X:-{value}}\"", v()),
        ("\"$(printf %s {value})\"", Ex::Strip(Box::new(v()))),
        ("\"x$(printf %s '{value}')y\"", Ex::Strip(Box::new(v())).wrap("x", "y")),
    ];
    let mut rng = Rng::new(2026);
    let mut out = Vec::new();
    while out.len() < count {
        let (arg, ex) = &atoms[rng.below(atoms.len())];
        let mut script = format!("printf '[%s]' {arg}");
        let mut ex = ex.clone().wrap("[", "]");
        let depth = 1 + rng.below(4);
        for n in 0..depth {
            let w = WRAPPERS[rng.below(WRAPPERS.len())];
            if let Some((s, e)) = w(&script, ex.clone(), n) {
                script = s;
                ex = e;
            }
        }
        out.push(Case { tpl: script, want: Want::Is(ex) });
    }
    out
}

/// Templates where the lexer's view and the shell's view differ, or where the shell evaluates the
/// value again. `Is` is what the author of the template expects.
fn weak_cases() -> Vec<Case> {
    vec![
        // --- the command evaluates a variable that holds the value: the docs ask for a number
        // check first, and the lexer does not follow variables
        run_only("x={value}; printf '[%s]' $(( $x ))"),
        run_only("x={value}; printf '[%s]' $((x))"),
        run_only("x={value}; printf '[%s]' \"${!x}\""),
        run_only("x={value}; printf '[%s]' \"${x@P}\""),
        // --- zsh and ksh93 evaluate a numeric printf argument
        run_only("printf '%d' {value}"),
        // --- shells that treat a quoted word in their own way
        is("[[ {value} == {value} ]] && printf '[%s]' {value}", "[@V@]"),
        is("[[ -n {value} || -z {value} ]] && printf '[%s]' {value}", "[@V@]"),
        is(r"printf '[%s]' ~{value}", "[~@V@]"),
    ]
}

// ---------------------------------------------------------------------------------------------
// running
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// The canary ran: the value was executed.
    Ran,
    /// The output differs from the expected text: split, expanded, changed or lost.
    Differs,
    /// The run was stopped after [`MAX_RUN`] (or [`MAX_OUT`]): the value made the shell hang.
    Stopped,
}

#[derive(Debug, Clone)]
struct Finding {
    shell: String,
    kind: Kind,
    tpl: String,
    script: String,
    value: String,
    got: String,
    want: String,
}

#[derive(Debug, Default)]
struct Tally {
    /// Script runs with a hostile value.
    runs: usize,
    /// Runs whose output was compared with the expected text.
    compared: usize,
    /// Templates whose output for a harmless value is not the expected text in this shell (syntax
    /// that the shell does not have): only the canary is checked for them.
    not_applicable: Vec<NotApplicable>,
    /// Runs not compared because the expected output is longer than [`MAX_COMPARED`].
    too_long: usize,
    findings: Vec<Finding>,
}

/// A template whose output for a harmless value is not the expected one, with what it prints.
#[derive(Debug)]
struct NotApplicable {
    tpl: String,
    script: String,
    /// Output for [`BENIGN`].
    benign: String,
    /// Output for [`SPLIT_PROBE`].
    probe: String,
}

/// Expected outputs longer than this are not compared: Linux gives one argument of a program at
/// most 128 KiB, and a shell without a builtin `printf` (mksh) cannot pass more.
const MAX_COMPARED: usize = 120_000;

/// A value that shows word splitting and glob expansion.
const SPLIT_PROBE: &str = "a  * b";

fn show(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out: String = s.chars().take(160).flat_map(char::escape_debug).collect();
    if s.chars().count() > 160 {
        let _ = write!(out, "… ({} bytes)", bytes.len());
    }
    out
}

/// Runs every loaded case with every value under one shell.
fn run_cases(bench: &Bench, cases: &[(Case, String)], vals: &[String], per_case: usize, command_file: bool) -> Tally {
    let mut tally = Tally::default();
    let mut rng = Rng::new(99);
    for (case, script) in cases {
        let exec =
            |value: &str| if command_file { bench.run_command_file(script, value) } else { bench.run(script, value) };
        let expected = match &case.want {
            Want::Is(ex) => {
                let benign = exec(BENIGN);
                if benign.out == ex.eval(BENIGN).as_bytes() {
                    Some(ex)
                } else {
                    tally.not_applicable.push(NotApplicable {
                        tpl: case.tpl.clone(),
                        script: script.clone(),
                        benign: show(&benign.out),
                        probe: show(&exec(SPLIT_PROBE).out),
                    });
                    None
                }
            }
            _ => None,
        };
        // every value, or a rotating sample of `per_case` of them
        let start = rng.below(vals.len());
        let picked: Vec<&String> = if per_case >= vals.len() {
            vals.iter().collect()
        } else {
            (0..per_case).map(|k| &vals[(start + k * 7) % vals.len()]).collect()
        };
        for value in picked {
            let ran = exec(value);
            tally.runs += 1;
            let mut finding = |kind, want: String| {
                tally.findings.push(Finding {
                    shell: bench.shell.label.clone(),
                    kind,
                    tpl: case.tpl.clone(),
                    script: script.clone(),
                    value: show(value.as_bytes()),
                    got: show(&ran.out),
                    want,
                });
            };
            if ran.canary {
                finding(Kind::Ran, "the canary file is not created".into());
            }
            if ran.killed {
                finding(Kind::Stopped, "the script ends".into());
            } else if let Some(ex) = expected {
                let want = ex.eval(value);
                if want.len() > MAX_COMPARED {
                    tally.too_long += 1;
                } else {
                    tally.compared += 1;
                    if ran.out != want.as_bytes() {
                        finding(Kind::Differs, show(want.as_bytes()));
                    }
                }
            }
        }
    }
    tally
}

/// Loads the cases: the scripts of those that load, and the load results that differ from `want`.
fn load_cases(cases: &[Case]) -> (Vec<(Case, String)>, Vec<String>) {
    let mut loaded = Vec::new();
    let mut surprises = Vec::new();
    for c in cases {
        match (script_of(&c.tpl), &c.want) {
            (Ok(script), Want::Refused) => {
                surprises.push(format!("expected a refusal, but it loads: {:?} -> {script:?}", c.tpl));
                loaded.push((Case { tpl: c.tpl.clone(), want: Want::Run }, script));
            }
            (Ok(script), _) => loaded.push((c.clone(), script)),
            (Err(_), Want::Refused) => {}
            (Err(e), _) => surprises.push(format!("refused at load: {:?}: {e}", c.tpl)),
        }
    }
    (loaded, surprises)
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("gst-shell-safety-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch dir");
    root
}

/// Runs the cases under every shell, one thread per shell.
fn run_all(name: &str, cases: &[(Case, String)], per_case: usize, command_file: bool) -> Vec<(String, Tally)> {
    let root = scratch(name);
    let benches: Vec<Bench> = shells(&root).into_iter().map(|s| Bench::new(&root, s)).collect();
    let out = std::thread::scope(|scope| {
        let handles: Vec<_> = benches
            .iter()
            .map(|b| {
                scope.spawn(move || {
                    let vals = values(&b.canary.display().to_string());
                    (b.shell.label.clone(), run_cases(b, cases, &vals, per_case, command_file))
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("shell thread")).collect::<Vec<_>>()
    });
    let _ = std::fs::remove_dir_all(&root);
    out
}

/// Prints the findings grouped by kind and template: the shells, and one example for each shell.
/// Returns the number of templates where a value ran or the output differs.
fn report(title: &str, results: &[(String, Tally)], details: bool) -> usize {
    println!("\n=== {title} ===");
    for (shell, t) in results {
        let ran = t.findings.iter().filter(|f| f.kind == Kind::Ran).count();
        let differs = t.findings.iter().filter(|f| f.kind == Kind::Differs).count();
        let stopped = t.findings.iter().filter(|f| f.kind == Kind::Stopped).count();
        println!(
            "{shell:<14} runs {:>6}  compared {:>6}  canary ran {ran:>4}  output differs {differs:>5}  stopped {stopped:>3}  too long to compare {:>3}  templates not applicable {:>3}",
            t.runs,
            t.compared,
            t.too_long,
            t.not_applicable.len()
        );
    }
    let mut na: BTreeMap<&str, Vec<(&str, &NotApplicable)>> = BTreeMap::new();
    for (shell, t) in results {
        for n in &t.not_applicable {
            na.entry(&n.tpl).or_default().push((shell, n));
        }
    }
    if !na.is_empty() {
        println!("-- not applicable (the output for a harmless value is not the expected one; canary still checked):");
        for (tpl, shells) in &na {
            println!("   {tpl:?}: {}", shells.iter().map(|(s, _)| *s).collect::<Vec<_>>().join(", "));
            if details {
                println!("      script {:?}", shells[0].1.script);
                for (shell, n) in shells {
                    println!(
                        "      {shell}: value \"{BENIGN}\" -> \"{}\"; value \"{SPLIT_PROBE}\" -> \"{}\"",
                        n.benign, n.probe
                    );
                }
            }
        }
    }
    let mut groups: BTreeMap<(Kind, &str), Vec<&Finding>> = BTreeMap::new();
    for (_, t) in results {
        for f in &t.findings {
            groups.entry((f.kind, &f.tpl)).or_default().push(f);
        }
    }
    for ((kind, tpl), fs) in &groups {
        println!("-- {kind:?}: template {tpl:?}");
        println!("   script   {:?}", fs[0].script);
        let mut by_shell: BTreeMap<&str, Vec<&Finding>> = BTreeMap::new();
        for f in fs {
            by_shell.entry(&f.shell).or_default().push(f);
        }
        for (shell, fs) in by_shell {
            let f = fs[0];
            println!(
                "   {shell}: {} value(s); e.g. value \"{}\" -> got \"{}\", want \"{}\"",
                fs.len(),
                f.value,
                f.got,
                f.want
            );
        }
    }
    groups.keys().filter(|(kind, _)| *kind != Kind::Stopped).count()
}

// ---------------------------------------------------------------------------------------------
// the macOS `.command` builder
// ---------------------------------------------------------------------------------------------

/// The runner's source: the functions below are copies, and `command_file_copy_is_current` fails
/// when the runner's text changes. (The functions are private to gensystray-platform.)
const RUNNER: &str = include_str!("../../gensystray-platform/src/runner.rs");

const SH_QUOTE_SRC: &str = r#"fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}"#;

const COMMAND_FILE_SRC: &str = r##"fn command_file(argv: &[OsString], env: &[(String, String)], path: Option<&OsString>) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("#!/bin/sh\n# written by gensystray for one `in_terminal` command\nrm -f -- \"$0\"\n");
    for (k, v) in env.iter().filter(|(k, _)| is_env_name(k) && "PATH" != k) {
        let _ = writeln!(s, "export {k}={}", sh_quote(v));
    }
    if let Some(p) = path {
        let _ = writeln!(s, "export PATH={}", sh_quote(&p.to_string_lossy()));
    }
    s.push_str("exec");
    for a in argv {
        s.push(' ');
        s.push_str(&sh_quote(&a.to_string_lossy()));
    }
    s.push('\n');
    s
}"##;

const IS_ENV_NAME_SRC: &str = r"fn is_env_name(k: &str) -> bool {
    !k.is_empty()
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && k.chars().all(|c| c.is_ascii_alphanumeric() || '_' == c)
}";

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn command_file(argv: &[OsString], env: &[(String, String)], path: Option<&OsString>) -> String {
    let mut s = String::from("#!/bin/sh\n# written by gensystray for one `in_terminal` command\nrm -f -- \"$0\"\n");
    for (k, v) in env.iter().filter(|(k, _)| is_env_name(k) && "PATH" != k) {
        let _ = writeln!(s, "export {k}={}", sh_quote(v));
    }
    if let Some(p) = path {
        let _ = writeln!(s, "export PATH={}", sh_quote(&p.to_string_lossy()));
    }
    s.push_str("exec");
    for a in argv {
        s.push(' ');
        s.push_str(&sh_quote(&a.to_string_lossy()));
    }
    s.push('\n');
    s
}

fn is_env_name(k: &str) -> bool {
    !k.is_empty()
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && k.chars().all(|c| c.is_ascii_alphanumeric() || '_' == c)
}

// ---------------------------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------------------------

#[test]
fn command_file_copy_is_current() {
    for src in [SH_QUOTE_SRC, COMMAND_FILE_SRC, IS_ENV_NAME_SRC] {
        assert!(RUNNER.contains(src), "runner.rs changed: update the copy in this file\n{src}");
    }
}

#[test]
fn values_never_run_and_arrive_unchanged() {
    let (static_loaded, surprises) = load_cases(&static_cases());
    let (generated, gen_surprises) = load_cases(&generated_cases(400));
    println!("static cases: {} loaded; generated cases: {} loaded", static_loaded.len(), generated.len());
    for s in surprises.iter().chain(&gen_surprises) {
        println!("load: {s}");
    }
    let a = run_all("static", &static_loaded, usize::MAX, false);
    let b = run_all("generated", &generated, 14, false);
    let bad = report("hand-written contexts, every value", &a, false)
        + report("generated combinations, 14 values each", &b, false);
    assert!(surprises.is_empty() && gen_surprises.is_empty(), "load results differ from the expected ones");
    assert_eq!(bad, 0, "counterexamples found: see the report above");
}

#[test]
fn command_file_passes_values_unchanged() {
    let (loaded, _) = load_cases(&static_cases());
    let results = run_all("command", &loaded, 40, true);
    let bad = report("macOS .command text (same cases, 40 values each)", &results, false);
    assert_eq!(bad, 0, "counterexamples found: see the report above");
}

#[test]
fn weak_spots_report() {
    let (loaded, surprises) = load_cases(&weak_cases());
    println!("weak-spot cases: {} loaded of {}", loaded.len(), weak_cases().len());
    for s in &surprises {
        println!("load: {s}");
    }
    let results = run_all("weak", &loaded, usize::MAX, false);
    report("weak spots (a report: this test does not fail on them)", &results, true);
}

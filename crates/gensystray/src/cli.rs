// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Argument parsing and the `check` / `migrate` subcommands (small programs that do one thing).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use gensystray_config::model::{Config, ItemKind, Section};
use gensystray_core::Icon;

pub const USAGE: &str = "\
usage:
  gensystray [run] [--config FILE] [--instance NAME] [--backend auto|sni|xembed|log] [--no-reload]
  gensystray check [FILE]              validate a config file and explain any problem
  gensystray migrate [FILE] [--write]  update a v2 config for v3 (prints the result unless --write)
  gensystray --version | --help

config file: --config, else $GENSYSTRAY_PATH, else $XDG_CONFIG_HOME/gensystray/gensystray.cfg,
else ~/.config/gensystray/gensystray.cfg";

#[derive(Debug)]
pub struct RunOpts {
    pub file: PathBuf,
    /// `file` is the default path (no `--config`, no `$GENSYSTRAY_PATH`): a missing file is created
    /// from the starter config.
    pub starter: bool,
    pub instance: Option<String>,
    pub backend: Option<String>,
    pub no_reload: bool,
}

#[derive(Debug)]
pub enum Cmd {
    Run(RunOpts),
    Check { file: PathBuf },
    Migrate { file: PathBuf, write: bool },
    Help,
    Version,
}

/// Default config path, as documented in [`USAGE`]. The flag is `false` when `$GENSYSTRAY_PATH` chose
/// the file (the user named it, so a missing file is an error, not a first run).
pub fn default_config() -> Result<(PathBuf, bool), String> {
    if let Some(p) = std::env::var_os("GENSYSTRAY_PATH").filter(|p| !p.is_empty()) {
        return Ok((PathBuf::from(p), false));
    }
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|p| !p.is_empty()) {
        let p = PathBuf::from(x).join("gensystray/gensystray.cfg");
        if p.is_file() {
            return Ok((p, true));
        }
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).ok_or("HOME is not set")?;
    Ok((PathBuf::from(home).join(".config/gensystray/gensystray.cfg"), true))
}

pub fn parse(args: &[String]) -> Result<Cmd, String> {
    let mut sub: Option<&str> = None;
    let mut file: Option<PathBuf> = None;
    let mut instance = None;
    let mut backend = None;
    let mut write = false;
    let mut no_reload = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (a.as_str(), None),
        };
        let mut value =
            |name: &str| inline.clone().or_else(|| it.next().cloned()).ok_or(format!("{name} needs a value"));
        match flag {
            "-h" | "--help" => return Ok(Cmd::Help),
            "-V" | "--version" => return Ok(Cmd::Version),
            "-c" | "--config" => file = Some(PathBuf::from(value("--config")?)),
            "--instance" => instance = Some(value("--instance")?),
            "--backend" => backend = Some(value("--backend")?),
            "--write" => write = true,
            "--no-reload" => no_reload = true,
            s if s.starts_with('-') => return Err(format!("unknown option `{s}`")),
            "run" | "check" | "migrate" | "help" | "version" if sub.is_none() => sub = Some(flag),
            s if file.is_none() && matches!(sub, Some("check" | "migrate")) => file = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument `{s}`")),
        }
    }
    let (file, starter) = match file {
        Some(f) => (f, false),
        None => default_config()?,
    };
    Ok(match sub {
        Some("help") => Cmd::Help,
        Some("version") => Cmd::Version,
        Some("check") => Cmd::Check { file },
        Some("migrate") => Cmd::Migrate { file, write },
        _ => Cmd::Run(RunOpts { file, starter, instance, backend, no_reload }),
    })
}

pub fn read(file: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if meta.len() > gensystray_config::lexer::MAX_SOURCE_LEN as u64 {
        return Err(format!("{}: larger than 4 MiB", file.display()));
    }
    std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))
}

/// Keeps only the instance `want`. The error lists the instance names the config has.
pub fn select_instance(cfg: &mut Config, want: &str) -> Result<(), String> {
    if cfg.instances.iter().any(|i| i.name.as_deref() == Some(want)) {
        cfg.instances.retain(|i| i.name.as_deref() == Some(want));
        return Ok(());
    }
    let names: Vec<String> = cfg.instances.iter().filter_map(|i| i.name.as_deref()).map(|n| format!("'{n}'")).collect();
    Err(if names.is_empty() {
        format!("instance '{want}' not found: the config has no `instance \"name\" {{ }}` blocks")
    } else {
        format!("instance '{want}' not found; the config has {}", names.join(", "))
    })
}

/// The directory relative config paths resolve against: the config file's directory.
pub fn config_dir(file: &Path) -> Option<PathBuf> {
    let abs = std::fs::canonicalize(file).or_else(|_| std::path::absolute(file)).ok()?;
    abs.parent().map(Path::to_path_buf)
}

/// Warnings for icon files that do not exist (theme names are not checked). Paths resolve like the
/// core resolves them: `~` against `$HOME`, `./x` against the config directory.
pub fn missing_icons(cfg: &Config, home: Option<&str>, base: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for inst in &cfg.instances {
        let scope = inst.name.as_deref().map_or_else(|| "tray".to_owned(), |n| format!("instance '{n}': tray"));
        for (key, spec) in [("icon", &inst.tray.icon), ("error_icon", &inst.tray.error_icon)] {
            let Some(spec) = spec else { continue };
            if let Icon::File(path) = Icon::resolve(spec, home, base)
                && !Path::new(&path).exists()
            {
                out.push(format!("{scope}.{key}: icon file {path} does not exist"));
            }
        }
    }
    out
}

fn count_items(secs: &[Section]) -> usize {
    secs.iter().map(|s| s.items.iter().filter(|i| !matches!(i.kind, ItemKind::Separator { .. })).count()).sum()
}

pub fn check(file: &Path) -> ExitCode {
    let src = match read(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("gensystray: {e}");
            return ExitCode::FAILURE;
        }
    };
    let name = file.display().to_string();
    let (cfg, diags) = gensystray_config::load(&src);
    if !diags.is_empty() {
        eprintln!("{}", diags.render(&name, &src));
    }
    if let Some(c) = cfg {
        let items: usize = c.instances.iter().map(|i| count_items(&i.sections)).sum();
        let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
        let base = config_dir(file).map(|d| d.to_string_lossy().into_owned());
        let icons = missing_icons(&c, home.as_deref(), base.as_deref());
        for w in &icons {
            eprintln!("warning: {name}: {w}");
        }
        let warnings = diags.iter().count() + icons.len();
        println!("{name}: ok ({} instance(s), {items} item(s), {warnings} warning(s))", c.instances.len());
        ExitCode::SUCCESS
    } else {
        let errors = diags.iter().filter(|d| d.severity == gensystray_config::Severity::Error).count();
        println!("{name}: {errors} error(s)");
        ExitCode::FAILURE
    }
}

/// Saves the original config as `<file>.v2.bak`, or `.v2.bak.1`, `.2`… when that exists: an earlier
/// backup is never overwritten. The backup is a new file, never written through a symlink.
fn backup(file: &Path, src: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    let base = format!("{}.v2.bak", file.display());
    for n in 0..1000 {
        let path = PathBuf::from(if n == 0 { base.clone() } else { format!("{base}.{n}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => return f.write_all(src.as_bytes()).map(|()| path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(format!("too many backups beside {}", file.display())))
}

pub fn migrate(file: &Path, write: bool) -> ExitCode {
    let src = match read(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("gensystray: {e}");
            return ExitCode::FAILURE;
        }
    };
    let name = file.display().to_string();
    match gensystray_config::migrate::migrate(&src) {
        Err(d) => {
            eprintln!("{}\ngensystray: fix the errors above first; nothing was changed", d.render(&name, &src));
            ExitCode::FAILURE
        }
        Ok(m) => {
            for n in &m.notes {
                eprintln!("note: {n}");
            }
            // some v2 forms have no automatic v3 equivalent: the result must load, or nothing is written
            let (cfg, diags) = gensystray_config::load(&m.text);
            let loads = cfg.is_some();
            if !loads {
                eprintln!("{}", diags.render(&format!("{name} (migrated)"), &m.text));
            }
            if !write {
                print!("{}", m.text);
                return if loads { ExitCode::SUCCESS } else { ExitCode::FAILURE };
            }
            if !loads {
                eprintln!(
                    "gensystray: the migrated config would not load (errors above); edit those lines by hand \
                     first; nothing was changed"
                );
                return ExitCode::FAILURE;
            }
            if m.text == src {
                eprintln!("{name}: already up to date");
                return ExitCode::SUCCESS;
            }
            let res = backup(file, &src).and_then(|b| {
                gensystray_platform::notify::replace_file(file, &m.text)?;
                Ok(b)
            });
            match res {
                Ok(backup) => {
                    eprintln!("{name}: migrated ({} change(s)); backup in {}", m.edits, backup.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("gensystray: {name}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_never_overwrite_an_earlier_one() {
        let dir = std::env::temp_dir().join(format!("gst-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("g.cfg");
        assert_eq!(backup(&file, "first").unwrap(), dir.join("g.cfg.v2.bak"));
        assert_eq!(backup(&file, "second").unwrap(), dir.join("g.cfg.v2.bak.1"));
        assert_eq!(std::fs::read_to_string(dir.join("g.cfg.v2.bak")).unwrap(), "first");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Third review: `migrate` never writes a config that would not load.
    #[test]
    fn migrate_refuses_a_result_that_would_not_load() {
        let dir = std::env::temp_dir().join(format!("gst-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("g.cfg");
        let v2 = "section \"N\" { on emit \"x\" { command = \"echo \\\"v\\\\{value}\\\"\" } }\n";
        std::fs::write(&file, v2).unwrap();
        assert_eq!(migrate(&file, true), ExitCode::FAILURE);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), v2);
        assert!(!dir.join("g.cfg.v2.bak").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn v2_instance_flag_still_works() {
        let Cmd::Run(o) = parse(&s(&["--instance", "work", "--config", "/c"])).unwrap() else { panic!() };
        assert_eq!((o.instance.as_deref(), o.file.to_str()), (Some("work"), Some("/c")));
        let Cmd::Run(o) = parse(&s(&["--instance=home", "-c", "/c"])).unwrap() else { panic!() };
        assert_eq!(o.instance.as_deref(), Some("home"));
    }

    #[test]
    fn explicit_config_is_never_a_first_run() {
        let Cmd::Run(o) = parse(&s(&["--config", "/c"])).unwrap() else { panic!() };
        assert!(!o.starter);
    }

    #[test]
    fn unknown_instance_lists_the_names() {
        let (cfg, _) = gensystray_config::load(r#"instance "work" { } instance "home" { }"#);
        let mut cfg = cfg.unwrap();
        let e = select_instance(&mut cfg.clone(), "wrok").unwrap_err();
        assert!(e.contains("'work', 'home'"), "{e}");
        select_instance(&mut cfg, "home").unwrap();
        assert_eq!(cfg.instances.len(), 1);
        let (single, _) = gensystray_config::load(r#"item "A" { command = "x" }"#);
        let e = select_instance(&mut single.unwrap(), "work").unwrap_err();
        assert!(e.contains("no `instance"), "{e}");
    }

    #[test]
    fn missing_icon_files_are_reported_theme_names_are_not() {
        let src = r#"tray { icon = "./nope.png" error_icon = "battery" }"#;
        let (cfg, _) = gensystray_config::load(src);
        let w = missing_icons(&cfg.unwrap(), Some("/h"), Some("/cfg"));
        assert_eq!(w, ["tray.icon: icon file /cfg/nope.png does not exist"]);
        let (cfg, _) = gensystray_config::load(r#"tray { icon = "~/x.png" }"#);
        let w = missing_icons(&cfg.unwrap(), Some("/nonexistent-home"), None);
        assert_eq!(w, ["tray.icon: icon file /nonexistent-home/x.png does not exist"]);
    }

    #[test]
    fn subcommands_take_a_file() {
        assert!(matches!(parse(&s(&["check", "/x.cfg"])).unwrap(), Cmd::Check { file } if file == Path::new("/x.cfg")));
        assert!(matches!(parse(&s(&["migrate", "/x.cfg", "--write"])).unwrap(), Cmd::Migrate { write: true, .. }));
        assert!(parse(&s(&["--bogus"])).is_err());
    }
}

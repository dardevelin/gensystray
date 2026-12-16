// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Menu activations: items, files and folders ("open with"), populated lines, and the built-in
//! entries (open config, undo, exit). Every click is recorded in the history file when configured.

use gensystray_config::model::{Command, ItemKind, OpenRule};
use gensystray_config::template::{Template, Vars};

use super::{Action, Purpose, State, notify, resolve};
use crate::glob;
use crate::{ActionId, CommandSpec, Effect, InstanceId, RunId};

/// The first rule whose pattern matches: `*/` matches folders, other patterns match the file name.
fn open_rule<'a>(rules: &'a [OpenRule], name: &str, is_dir: bool) -> Option<&'a Command> {
    rules
        .iter()
        .find(|r| if r.pattern == "*/" { is_dir } else { !is_dir && glob::matches(&r.pattern, name) })
        .map(|r| &r.command)
}

/// An `open_with` command for `path`: placeholders when it has them, else the path as last argument.
fn with_path(cmd: &Command, path: &str) -> Command {
    let has_vars = match cmd {
        Command::Exec(argv) => argv.iter().any(Template::has_vars),
        Command::Shell(t) => t.has_vars(),
        // never in `open_with` (only a `live` block has them); they take no path
        Command::Script { .. } | Command::Request(_) | Command::Lua { .. } => true,
    };
    if has_vars {
        return cmd.clone();
    }
    match cmd {
        Command::Exec(argv) => {
            let mut argv = argv.clone();
            argv.push(Template::literal(path));
            Command::Exec(argv)
        }
        // the path goes in as "$1", so it needs no quoting
        Command::Shell(t) => Command::Exec(
            [
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                format!("{} \"$1\"", t.source()),
                "gensystray".to_owned(),
                path.to_owned(),
            ]
            .iter()
            .map(Template::literal)
            .collect(),
        ),
        Command::Script { .. } | Command::Request(_) | Command::Lua { .. } => cmd.clone(),
    }
}

impl State {
    pub(super) fn on_click(&mut self, instance: InstanceId, action: ActionId, out: &mut Vec<Effect>) {
        if action.generation != self.generation {
            return;
        }
        let Some(ii) = self.inst_pos(instance) else { return };
        let Some(a) = self.instances[ii].actions.get(&action.idx).cloned() else { return };
        match a {
            Action::Item { sec, item, .. } => self.click_item(ii, sec, item, out),
            Action::File { pop, path, is_dir } => self.click_file(ii, pop, &path, is_dir, out),
            Action::Line { pop, label, value } => self.click_line(ii, pop, &label, &value, out),
            Action::OpenConfig => self.open_config(ii, out),
            Action::OpenUpdate => {
                if let Some(url) = self.update.as_ref().map(crate::update::Update::url) {
                    self.open_path(ii, &url, "release notes", out);
                }
            }
            Action::Undo => {
                if let Some((cfg, env, _)) = self.undo.take() {
                    out.push(Effect::Log("restored the config from before the last change".into()));
                    self.set_env(env);
                    self.on_config(cfg, out);
                    self.undo = None;
                }
            }
            Action::Exit => self.exit_instance(ii, out),
        }
    }

    fn record(&self, ii: usize, what: &str, out: &mut Vec<Effect>) {
        let inst = &self.instances[ii];
        if let Some(p) = &inst.cfg.tray.history {
            let entry = format!("{}\t{what}", inst.cfg.name.as_deref().unwrap_or("-"));
            out.push(Effect::History { path: self.resolve_path(p), limit: inst.cfg.tray.history_limit, entry });
        }
    }

    fn run_fire(&mut self, ii: usize, spec: Result<CommandSpec, String>, what: String, out: &mut Vec<Effect>) {
        let id = self.instances[ii].id;
        match spec {
            Ok(s) => self.spawn(id, s, Purpose::Launch, None, what, out),
            Err(e) => out.push(Effect::Log(format!("{what}: {e}"))),
        }
    }

    fn click_item(&mut self, ii: usize, sec: usize, item: usize, out: &mut Vec<Effect>) {
        let inst = &self.instances[ii];
        let it = &inst.cfg.sections[sec].items[item];
        let ItemKind::Action { commands, emit, notify: note, in_terminal, .. } = &it.kind else { return };
        let name = it.name.clone();
        self.record(ii, &name, out);
        notify(out, &name, note.as_ref(), &Vars::default());
        let ctx = self.cmd_ctx(ii, *in_terminal);
        let jobs: Vec<_> = commands.iter().map(|c| resolve(c, &Vars::default(), &ctx)).collect();
        let emit = emit.as_ref().map(|e| (e.signal.clone(), e.value.as_ref().map(Template::source)));
        let what = format!("item `{name}`");
        for j in jobs {
            self.run_fire(ii, j, what.clone(), out);
        }
        if let Some((sig, v)) = emit {
            self.emit(self.instances[ii].id, sig, v, out);
        }
    }

    fn click_file(&mut self, ii: usize, pi: usize, path: &str, is_dir: bool, out: &mut Vec<Effect>) {
        self.record(ii, path, out);
        let inst = &self.instances[ii];
        let Some(p) = inst.pops.get(pi) else { return };
        let sec = &inst.cfg.sections[p.sec];
        let pop = &sec.populates[p.pop];
        let name = path.rsplit('/').next().unwrap_or(path);
        let what = format!("`{name}` in `{}`", sec.label.as_deref().unwrap_or("menu"));
        if let Some(c) = &pop.command {
            let spec = resolve(c, &Vars::file(path), &self.cmd_ctx(ii, pop.in_terminal));
            return self.run_fire(ii, spec, what, out);
        }
        let rule =
            open_rule(&sec.open_with, name, is_dir).or_else(|| open_rule(&inst.cfg.tray.open_with, name, is_dir));
        if let Some(c) = rule {
            let spec = resolve(&with_path(c, path), &Vars::file(path), &self.cmd_ctx(ii, pop.in_terminal));
            return self.run_fire(ii, spec, what, out);
        }
        self.open_path(ii, path, &what, out);
    }

    /// The config file: the tray's `open_with` rule for its name, else [`crate::Env::config_opener`],
    /// else the platform opener.
    fn open_config(&mut self, ii: usize, out: &mut Vec<Effect>) {
        let Some(file) = self.env.config_file.clone() else { return };
        self.record(ii, "open config", out);
        let what = "open config file";
        let name = file.rsplit('/').next().unwrap_or(&file);
        if let Some(c) = open_rule(&self.instances[ii].cfg.tray.open_with, name, false) {
            let spec = resolve(&with_path(c, &file), &Vars::file(&file), &self.cmd_ctx(ii, false));
            return self.run_fire(ii, spec, what.to_owned(), out);
        }
        if self.env.config_opener.is_empty() {
            return self.open_path(ii, &file, what, out);
        }
        let mut argv = self.env.config_opener.clone();
        argv.push(file);
        let spec = resolve(
            &Command::Exec(argv.iter().map(Template::literal).collect()),
            &Vars::default(),
            &self.cmd_ctx(ii, false),
        );
        self.run_fire(ii, spec, what.to_owned(), out);
    }

    /// Opens a path with the platform opener (`open`, `xdg-open`).
    fn open_path(&mut self, ii: usize, path: &str, what: &str, out: &mut Vec<Effect>) {
        let mut argv = self.env.opener.clone();
        if argv.is_empty() {
            out.push(Effect::Log(format!("{what}: no opener known on this platform; set `open_with`")));
            return;
        }
        argv.push(path.to_owned());
        let spec = resolve(
            &Command::Exec(argv.iter().map(Template::literal).collect()),
            &Vars::default(),
            &self.cmd_ctx(ii, false),
        );
        self.run_fire(ii, spec, what.to_owned(), out);
    }

    fn click_line(&mut self, ii: usize, pi: usize, label: &str, value: &str, out: &mut Vec<Effect>) {
        self.record(ii, label, out);
        let inst = &self.instances[ii];
        let Some(p) = inst.pops.get(pi) else { return };
        let sec = &inst.cfg.sections[p.sec];
        let pop = &sec.populates[p.pop];
        let Some(c) = &pop.command else { return };
        let vars = Vars { label: Some(label), value: Some(value), ..Vars::default() };
        let spec = resolve(c, &vars, &self.cmd_ctx(ii, pop.in_terminal));
        let what = format!("`{label}` in `{}`", sec.label.as_deref().unwrap_or("menu"));
        self.run_fire(ii, spec, what, out);
    }

    fn exit_instance(&mut self, ii: usize, out: &mut Vec<Effect>) {
        let inst = self.instances.remove(ii);
        let mut watches: Vec<_> = self.watches.iter().filter(|(_, (i, _))| *i == inst.id).map(|(w, _)| *w).collect();
        watches.sort();
        for w in watches {
            self.watches.remove(&w);
            out.push(Effect::Unwatch(w));
        }
        let mut kill: Vec<RunId> =
            self.runs.iter().filter(|(_, r)| r.inst == inst.id && r.purpose.supervised()).map(|(id, _)| *id).collect();
        kill.sort();
        for run in kill {
            self.runs.remove(&run);
            out.push(Effect::Kill(run));
        }
        self.queue.retain(|q| q.inst != inst.id);
        out.push(Effect::Remove(inst.id));
        if self.instances.is_empty() {
            out.push(Effect::Quit);
        }
    }
}

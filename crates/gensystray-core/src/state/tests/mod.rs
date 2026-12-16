// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Tests of the core: events in, effects out.
//!
//! - [`golden`]: the v2 behaviours, step by step;
//! - [`ux`]: one test per barrier and live-command fix in docs/rewrite/ux-fixes.md;
//! - [`model`]: random event sequences, with the invariants checked after every step.

mod charts;
mod golden;
mod model;
mod requests;
mod review;
mod ux;

use std::sync::Arc;

use super::*;
use crate::menu::{Icon, MenuNode, TrayModel};
use crate::{ActionId, FsKind};
use gensystray_config::load;

fn start(src: &str) -> (State, Vec<Effect>) {
    let (cfg, d) = load(src);
    let cfg = cfg.unwrap_or_else(|| panic!("{}", d.render("t", src)));
    let mut st = State::new(Env {
        home: Some("/home/u".into()),
        config_dir: Some("/cfg".into()),
        opener: vec!["xdg-open".into()],
        config_file: Some("/cfg/gensystray.cfg".into()),
        config_opener: Vec::new(),
    });
    let fx = st.on_event(Millis(0), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg), env: None });
    (st, fx)
}

fn spawns(fx: &[Effect]) -> Vec<(RunId, Program)> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Spawn { run, cmd, .. } => Some((*run, cmd.program.clone())),
            _ => None,
        })
        .collect()
}

/// The value of environment variable `key` in the `n`-th spawn of `fx`.
fn env_of<'a>(fx: &'a [Effect], n: usize, key: &str) -> Option<&'a str> {
    let cmd = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Spawn { cmd, .. } => Some(cmd),
            _ => None,
        })
        .nth(n)?;
    cmd.env.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn shown(fx: &[Effect]) -> Option<Arc<TrayModel>> {
    fx.iter().rev().find_map(|e| match e {
        Effect::Show { model, .. } => Some(Arc::clone(model)),
        _ => None,
    })
}

fn action(model: &TrayModel, label: &str) -> ActionId {
    fn find(nodes: &[MenuNode], label: &str) -> Option<ActionId> {
        nodes.iter().find_map(|n| match n {
            MenuNode::Action { label: l, action, .. } if l == label => Some(*action),
            MenuNode::Submenu { children, .. } => find(children, label),
            _ => None,
        })
    }
    find(&model.menu, label).unwrap_or_else(|| panic!("no `{label}` in {:?}", model.menu))
}

fn exited(st: &mut State, t: u64, run: RunId, exit: Exit, stdout: &str, stderr: &str) -> Vec<Effect> {
    st.on_event(Millis(t), Event::ProcessExited { run, exit, stdout: stdout.into(), stderr: stderr.into() })
}

fn specs(fx: &[Effect]) -> Vec<(RunId, CommandSpec)> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Spawn { run, cmd, .. } => Some((*run, cmd.clone())),
            _ => None,
        })
        .collect()
}

fn logs(fx: &[Effect]) -> Vec<String> {
    fx.iter().filter_map(|e| if let Effect::Log(l) = e { Some(l.clone()) } else { None }).collect()
}

/// Every label in the menu, depth-first; submenus as `name>`.
fn labels(nodes: &[MenuNode]) -> Vec<String> {
    let mut out = Vec::new();
    for n in nodes {
        match n {
            MenuNode::Action { label, .. } | MenuNode::Label(label) => out.push(label.clone()),
            MenuNode::Submenu { label, children } => {
                out.push(format!("{label}>"));
                out.extend(labels(children));
            }
            MenuNode::Separator => out.push("--".into()),
            MenuNode::Chart(row) => {
                let (w, h) = (row.image.width, row.image.height);
                out.push(match (&row.text, row.below) {
                    (None, _) => format!("[chart {w}x{h}]"),
                    (Some(t), false) => format!("[{t} / chart {w}x{h}]"),
                    (Some(t), true) => format!("[chart {w}x{h} / {t}]"),
                });
            }
        }
    }
    out
}

fn list_watch(fx: &[Effect]) -> WatchId {
    fx.iter().find_map(|e| if let Effect::List { watch, .. } = e { Some(*watch) } else { None }).unwrap()
}

/// Answers the first listing in `fx` with no entries, as the endpoint would.
fn answer_listing(st: &mut State, t: u64, fx: &[Effect]) {
    let (watch, seq) = fx
        .iter()
        .find_map(|e| if let Effect::List { watch, seq, .. } = e { Some((*watch, *seq)) } else { None })
        .unwrap();
    st.on_event(Millis(t), Event::DirListed { watch, seq, result: Ok(Vec::new()) });
}

fn entry(rel: &str, is_dir: bool, mtime: u64) -> glob::Entry {
    glob::Entry { rel: rel.into(), is_dir, mtime }
}

fn click(st: &mut State, t: u64, model: &TrayModel, label: &str) -> Vec<Effect> {
    let a = action(model, label);
    st.on_event(Millis(t), Event::MenuActivated { instance: InstanceId(1), action: a })
}

fn exec(argv: &[&str]) -> Program {
    Program::Exec(argv.iter().map(|s| (*s).to_owned()).collect())
}

fn action_ids(nodes: &[MenuNode]) -> Vec<ActionId> {
    let mut out = Vec::new();
    for n in nodes {
        match n {
            MenuNode::Action { action, .. } => out.push(*action),
            MenuNode::Submenu { children, .. } => out.extend(action_ids(children)),
            _ => {}
        }
    }
    out
}

impl State {
    /// Invariants that hold after every event; the model tests assert them after each step.
    fn check_invariants(&self) {
        let current = |r: &Run| r.generation == self.generation;
        // the cap
        let captured = self.runs.values().filter(|r| r.purpose.captures()).count();
        assert!(captured <= MAX_CAPTURED_RUNS, "{captured} captured runs");
        // stale capture runs are gone, not merely ignored
        assert!(self.runs.values().filter(|r| r.purpose.captures()).all(current), "stale capture run kept");
        assert!(self.queue.iter().all(|q| q.generation == self.generation), "stale queued run kept");
        // a queued run waits only while the cap is full
        assert!(self.queue.is_empty() || captured == MAX_CAPTURED_RUNS, "queued runs while slots are free");
        // render is a pure function of the state: same state, same model and same ids
        let ctx = render::Ctx {
            generation: self.generation,
            error: self.config_error.as_deref(),
            warnings: &self.warnings,
            undo: self.undo.is_some() && self.config_error.is_none(),
            env: &self.env,
            update: self.update.as_ref(),
        };
        for inst in &self.instances {
            let (a, ids_a) = render::render(inst, &ctx);
            let (b, ids_b) = render::render(inst, &ctx);
            assert!(a == b && ids_a == ids_b, "render is not deterministic");
            assert_eq!(inst.last_shown.as_deref(), Some(&a), "the shown model is stale");
            assert_eq!(inst.actions, ids_a, "the action table is stale");
        }
        for inst in &self.instances {
            let owned = |p: &dyn Fn(Purpose) -> bool| {
                let running = self.runs.values().filter(|r| current(r) && r.inst == inst.id && p(r.purpose)).count();
                running + self.queue.iter().filter(|q| q.inst == inst.id && p(q.purpose)).count()
            };
            // in-flight accounting: every run an item started, and nothing else
            for (li, l) in inst.lives.iter().enumerate() {
                let n = owned(
                    &|p| matches!(p, Purpose::LiveFire(i) | Purpose::Label(i) | Purpose::Icon(i) | Purpose::Tooltip(i) if i == li),
                );
                assert_eq!(usize::from(l.inflight), n, "live item {li}: inflight {} but {n} runs", l.inflight);
            }
            for (pi, p) in inst.pops.iter().enumerate() {
                let n = owned(&|q| q == Purpose::Populate(pi));
                assert_eq!(usize::from(p.running), n, "populate {pi}: running {} but {n} runs", p.running);
            }
            // every action id of the shown menu resolves
            if let Some(m) = &inst.last_shown {
                for a in action_ids(&m.menu) {
                    assert!(a.generation == self.generation && inst.actions.contains_key(&a.idx), "dangling {a:?}");
                }
            }
        }
    }
}

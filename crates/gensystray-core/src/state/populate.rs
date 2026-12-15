// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Populated entries: globs (files and folders), command output, and lines of a watched file.
//!
//! - glob: listed by the endpoint ([`Effect::List`]); with `watch`, file events re-list after a
//!   debounce and run the section's `on watch-*` blocks once per matching file. A glob has at most
//!   one listing in flight: events that come while it walks give one more listing when it reports;
//! - command: run at start, every `refresh`, on menu open (`refresh_on`) and after a wake; a failed
//!   run keeps the previous entries;
//! - lines: read at start and whenever the file changes.

use gensystray_config::model::{Instance, Source, WatchKind};
use gensystray_config::template::Vars;

use super::{FS_DEBOUNCE_MS, Finished, Inst, LIST_STALE_MS, MAX_LINES, Purpose, State, Target, notify, resolve};
use crate::glob::{self, Build, Glob};
use crate::{Effect, FsKind, InstanceId, Millis, WatchId};

#[derive(Debug)]
pub(super) struct PopSt {
    pub sec: usize,
    pub pop: usize,
    pub watch: Option<WatchId>,
    pub glob: Option<Glob>,
    /// Glob entries.
    pub nodes: Vec<glob::Node>,
    /// Command or file entries: (label, value).
    pub lines: Vec<(String, String)>,
    pub error: Option<String>,
    /// A debounced re-list after file events.
    pub relist_due: Option<Millis>,
    /// The listing in flight: when it was asked for, and its `seq` (0 until numbered).
    pub listing: Option<(Millis, u64)>,
    /// Next run of a command source.
    pub due: Option<Millis>,
    pub running: bool,
}

impl PopSt {
    /// When the next re-list may start: when it is due, but not while a listing is in flight (a
    /// listing that never reports stops counting after [`LIST_STALE_MS`]).
    pub fn relist_at(&self) -> Option<Millis> {
        self.relist_due.map(|due| match self.listing {
            Some((asked, _)) => due.max(asked.plus(LIST_STALE_MS)),
            None => due,
        })
    }
}

impl State {
    pub(super) fn build_pops(
        &mut self,
        id: InstanceId,
        cfg: &Instance,
        prev: Option<&Inst>,
        out: &mut Vec<Effect>,
    ) -> Vec<PopSt> {
        let mut pops = Vec::new();
        for (si, sec) in cfg.sections.iter().enumerate() {
            for (pi, pop) in sec.populates.iter().enumerate() {
                // Keep the entries of an unchanged populate until fresh ones arrive (no flash).
                let kept = prev.and_then(|p| {
                    p.pops.iter().find(|o| {
                        p.cfg.sections[o.sec].label == sec.label && p.cfg.sections[o.sec].populates[o.pop] == *pop
                    })
                });
                let mut st = PopSt {
                    sec: si,
                    pop: pi,
                    watch: None,
                    glob: None,
                    nodes: kept.map(|k| k.nodes.clone()).unwrap_or_default(),
                    lines: kept.map(|k| k.lines.clone()).unwrap_or_default(),
                    error: None,
                    relist_due: None,
                    listing: None,
                    due: None,
                    running: false,
                };
                match &pop.source {
                    Source::Glob(g) => {
                        let watch = self.new_watch(id, pops.len());
                        let parsed = self.parse_glob(&g.pattern).limited(g.depth);
                        let depth = parsed.walk_depth(g.depth);
                        out.push(Effect::List { watch, root: parsed.root.clone(), depth, seq: 0 });
                        st.listing = Some((self.now, 0));
                        if g.watch {
                            out.push(Effect::Watch { watch, root: parsed.root.clone(), depth });
                        }
                        st.watch = Some(watch);
                        st.glob = Some(parsed);
                    }
                    Source::Command { .. } => st.due = Some(self.now),
                    Source::Lines { file } => {
                        let watch = self.new_watch(id, pops.len());
                        let path = self.resolve_path(file);
                        out.push(Effect::WatchFile { watch, path: path.clone() });
                        out.push(Effect::ReadFile { watch, path, seq: 0, tail: false });
                        st.watch = Some(watch);
                    }
                }
                pops.push(st);
            }
        }
        pops
    }

    /// Records the `seq` of the listing just asked for `watch`, so its result ends the flight.
    pub(super) fn listing_numbered(&mut self, watch: WatchId, seq: u64) {
        if let Some(p) = self.pop_of(watch)
            && let Some((_, s)) = &mut p.listing
            && *s == 0
        {
            *s = seq;
        }
    }

    /// The listing `seq` of `watch` reported: another one may start.
    pub(super) fn listing_done(&mut self, watch: WatchId, seq: u64) {
        if let Some(p) = self.pop_of(watch)
            && p.listing.is_some_and(|(_, s)| s == seq)
        {
            p.listing = None;
        }
    }

    fn pop_of(&mut self, watch: WatchId) -> Option<&mut PopSt> {
        let &(iid, Target::Pop(pi)) = self.watches.get(&watch)? else { return None };
        let ii = self.inst_pos(iid)?;
        self.instances[ii].pops.get_mut(pi)
    }

    fn new_watch(&mut self, id: InstanceId, pop: usize) -> WatchId {
        self.next_watch += 1;
        let watch = WatchId(self.next_watch);
        self.watches.insert(watch, (id, Target::Pop(pop)));
        watch
    }

    /// Runs due command sources and due re-lists.
    pub(super) fn tick_pops(&mut self, out: &mut Vec<Effect>) {
        let now = self.now;
        for ii in 0..self.instances.len() {
            for pi in 0..self.instances[ii].pops.len() {
                let inst = &mut self.instances[ii];
                let p = &mut inst.pops[pi];
                if p.relist_at().is_some_and(|d| d <= now) {
                    p.relist_due = None;
                    if let (Some(watch), Some(g), Source::Glob(gs)) =
                        (p.watch, &p.glob, &inst.cfg.sections[p.sec].populates[p.pop].source)
                    {
                        out.push(Effect::List { watch, root: g.root.clone(), depth: g.walk_depth(gs.depth), seq: 0 });
                        p.listing = Some((now, 0));
                    }
                }
                if p.due.is_some_and(|d| d <= now) && !p.running {
                    self.run_source(ii, pi, out);
                }
            }
        }
    }

    fn run_source(&mut self, ii: usize, pi: usize, out: &mut Vec<Effect>) {
        let now = self.now;
        let inst = &self.instances[ii];
        let p = &inst.pops[pi];
        let sec = &inst.cfg.sections[p.sec];
        let Source::Command { command, refresh, timeout } = &sec.populates[p.pop].source else { return };
        let what = format!("populate in `{}` (command)", sec.label.as_deref().unwrap_or("menu"));
        let next = refresh.map(|r| now.plus(u64::from(r.ms())));
        let timeout = Some(timeout.ms());
        let spec = resolve(command, &Vars::default(), &self.cmd_ctx(ii, false));
        let id = inst.id;
        let p = &mut self.instances[ii].pops[pi];
        p.due = next;
        match spec {
            Ok(spec) => {
                p.running = true;
                self.spawn(id, spec, Purpose::Populate(pi), timeout, what, out);
            }
            Err(e) => out.push(Effect::Log(format!("{what}: {e}"))),
        }
    }

    /// Makes command sources due now: all, or only those with `refresh_on = ["open"]`; globs re-list.
    pub(super) fn refresh_sources(&mut self, ii: usize, only_on_open: bool) {
        let now = self.now;
        let inst = &mut self.instances[ii];
        for p in &mut inst.pops {
            let pop = &inst.cfg.sections[p.sec].populates[p.pop];
            match pop.source {
                Source::Command { .. } if !p.running && (!only_on_open || pop.refresh_on_open) => p.due = Some(now),
                Source::Glob(_) if !only_on_open => p.relist_due = Some(now),
                _ => {}
            }
        }
    }

    pub(super) fn on_source_output(&mut self, ii: usize, pi: usize, done: &Finished<'_>, out: &mut Vec<Effect>) {
        let Some(p) = self.instances[ii].pops.get_mut(pi) else { return };
        p.running = false;
        if done.exit.failed() {
            let msg = done.failure();
            if p.error.as_deref() != Some(&msg) {
                out.push(Effect::Log(msg.clone()));
            }
            p.error = Some(msg);
        } else {
            p.error = None;
            p.lines = glob::lines(done.stdout, MAX_LINES);
        }
    }

    pub(super) fn on_file_read(&mut self, watch: WatchId, result: Result<String, String>, out: &mut Vec<Effect>) {
        let Some(&(iid, target)) = self.watches.get(&watch) else { return };
        let Some(ii) = self.inst_pos(iid) else { return };
        match target {
            Target::LabelFile(li) => self.on_label_file(ii, li, result, out),
            Target::Pop(pi) => {
                let Some(p) = self.instances[ii].pops.get_mut(pi) else { return };
                match result {
                    Ok(text) => {
                        p.error = None;
                        p.lines = glob::lines(&text, MAX_LINES);
                    }
                    Err(e) => {
                        // a missing file is an empty list, not an error worth a warning each time
                        p.lines.clear();
                        p.error = Some(e);
                    }
                }
            }
        }
    }

    pub(super) fn on_listed(&mut self, watch: WatchId, result: Result<Vec<glob::Entry>, String>) {
        let Some(&(iid, Target::Pop(pi))) = self.watches.get(&watch) else { return };
        let Some(ii) = self.inst_pos(iid) else { return };
        let inst = &mut self.instances[ii];
        let Some(p) = inst.pops.get_mut(pi) else { return };
        let pop = &inst.cfg.sections[p.sec].populates[p.pop];
        let (Some(g), Source::Glob(gs)) = (&p.glob, &pop.source) else { return };
        match result {
            Ok(entries) => {
                let label = |path: &str| pop.label.render_plain(&Vars::file(path));
                let opts = Build { kind: gs.kind, hierarchy: gs.hierarchy, sort: pop.sort };
                p.nodes = glob::build(g, &entries, opts, &label);
                p.error = None;
            }
            Err(e) => {
                p.nodes.clear();
                p.error = Some(e);
            }
        }
    }

    pub(super) fn on_fs(&mut self, watch: WatchId, path: &str, kind: FsKind, out: &mut Vec<Effect>) {
        let now = self.now;
        let Some(&(iid, target)) = self.watches.get(&watch) else { return };
        let Some(ii) = self.inst_pos(iid) else { return };
        let pi = match target {
            Target::LabelFile(li) => {
                let inst = &self.instances[ii];
                let file = inst.lives.get(li).and_then(|l| {
                    let (path, tail) = super::live::live_of(&inst.cfg, l.sec, l.item)?.watched_file()?;
                    Some((path.to_owned(), tail))
                });
                if let Some((f, tail)) = file {
                    out.push(Effect::ReadFile { watch, path: self.resolve_path(&f), seq: 0, tail });
                }
                return;
            }
            Target::Pop(pi) => pi,
        };
        let inst = &mut self.instances[ii];
        let p = &mut inst.pops[pi];
        if let Source::Lines { file } = &inst.cfg.sections[p.sec].populates[p.pop].source {
            let file = file.clone();
            out.push(Effect::ReadFile { watch, path: self.resolve_path(&file), seq: 0, tail: false });
            return;
        }
        if p.relist_due.is_none() {
            p.relist_due = Some(now.plus(FS_DEBOUNCE_MS));
        }
        let wk = match kind {
            FsKind::Change => WatchKind::Change,
            FsKind::Create => WatchKind::Create,
            FsKind::Delete => WatchKind::Delete,
            FsKind::Other => return,
        };
        let sec_idx = p.sec;
        let matches = |q: &PopSt| {
            q.glob
                .as_ref()
                .and_then(|g| g.rel_of(path))
                .is_some_and(|rel| q.glob.as_ref().is_some_and(|g| g.matches_rel(rel)))
        };
        if !matches(p) {
            return;
        }
        // Fire once per section: only the first watched glob that matches owns the event.
        let owner = inst.pops.iter().position(|o| {
            o.sec == sec_idx
                && inst.cfg.sections[sec_idx].populates[o.pop].glob().is_some_and(|g| g.watch)
                && matches(o)
        });
        if owner != Some(pi) {
            return;
        }
        let vars = Vars::file(path);
        let sec = &self.instances[ii].cfg.sections[sec_idx];
        let title = sec.label.clone().unwrap_or_default();
        let mut jobs = Vec::new();
        let mut emits = Vec::new();
        for w in sec.on_watch.iter().filter(|w| w.kind == wk) {
            notify(out, &title, w.notify.as_ref(), &vars);
            if let Some(c) = &w.command {
                jobs.push(resolve(c, &vars, &self.cmd_ctx(ii, false)));
            }
            if let Some(e) = &w.emit {
                emits.push((e.signal.clone(), e.value.as_ref().map(|t| t.render_plain(&vars))));
            }
        }
        let what = format!("on watch in `{title}`");
        for j in jobs {
            match j {
                Ok(s) => self.spawn(iid, s, Purpose::Fire, None, what.clone(), out),
                Err(e) => out.push(Effect::Log(format!("{what}: {e}"))),
            }
        }
        for (sig, v) in emits {
            self.emit(iid, sig, v, out);
        }
    }
}

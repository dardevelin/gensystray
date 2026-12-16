// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Live items: scheduled runs, labels, `on` blocks and failures.
//!
//! Rules:
//! - one run at a time per item: a tick while any of the item's commands still runs is skipped;
//! - after a long gap (sleep), an item fires once and is rescheduled from now;
//! - `on` blocks fire only when the matching block changes (a transition);
//! - `on output` matches the output whatever the exit code (v2 behaviour);
//! - a failed run (non-zero exit, crash, timeout) keeps the last good label unless an `on` block
//!   matches or `on_error = "show"`; a failure no `on` block handles is logged once per distinct
//!   message;
//! - the commands, notification and emit of a matching block run even before the item has a label;
//! - the item's signal fires only when the shown text changes;
//! - a `stream` keeps running and does not count as a run in flight; each line is a label, and when
//!   it ends it starts again at the next tick;
//! - a `chart` takes the numbers of every good label (not a failure, not an `on` block's label) as
//!   one sample, and redraws its image only when a sample arrives;
//! - a chart with `sample` keeps only the newest numbers, and takes them as one sample at each tick
//!   of its own clock, so its samples are evenly spaced and it redraws at most once a tick. The first
//!   value is a sample at once and starts the clock; a failure keeps the last value; after a long
//!   gap the clock takes one sample and starts again from now.

use std::collections::VecDeque;
use std::sync::Arc;

use gensystray_config::model::{Command, Instance, Interval, ItemKind, Live, Match, OnError};
use gensystray_config::request::MIN_INTERVAL_MS;
use gensystray_config::template::{Template, Vars};

use super::{CmdCtx, Finished, Inst, MAX_STREAMS, Purpose, State, Target, first_line, notify, resolve};
use crate::chart::{self, Sample};
use crate::menu::{Axes, Image};
use crate::{Effect, Exit, InstanceId, Millis, WatchId};

#[derive(Debug, Clone)]
pub(super) struct LiveSt {
    pub sec: usize,
    pub item: usize,
    pub due: Millis,
    /// Runs of this item still going (label, icon, tooltip and `command`).
    pub inflight: u8,
    pub label: Option<String>,
    pub last_matched: Option<usize>,
    pub last_text: Option<String>,
    /// The last failure message logged, so a failing item does not repeat it every tick.
    pub last_error: Option<String>,
    /// The `label_file` watch, if any.
    pub file: Option<WatchId>,
    /// The `stream` is running.
    pub streaming: bool,
    /// The chart's samples, oldest first, and their drawings for the tray icon and the menu.
    pub samples: VecDeque<Sample>,
    pub image: Option<Arc<Image>>,
    pub menu_image: Option<Arc<Image>>,
    pub menu_axes: Option<Axes>,
    /// When each sample came, while they come over time (not from a `data_file`).
    pub times: VecDeque<Millis>,
    /// When its `request` or `lua` last started: the next start waits until
    /// [`MIN_INTERVAL_MS`] later, whatever made it due (a tick, a menu open, a wake, a reload).
    pub last_fetch: Option<Millis>,
    /// A chart with `sample`: the newest numbers, and the next tick of its clock (`None` until the
    /// first value).
    pub latest: Option<Sample>,
    pub sample_due: Option<Millis>,
}

/// How far apart the samples are, in milliseconds: measured while they come over time, else the
/// `refresh` of an item that polls; `None` for samples read from a file at once.
fn step(l: &LiveSt, live: &Live) -> Option<u64> {
    if let Some(every) = live.chart.as_ref().and_then(|c| c.sample) {
        return Some(u64::from(every.ms()));
    }
    match (l.times.front(), l.times.back()) {
        (Some(first), Some(last)) if l.times.len() == l.samples.len() && l.times.len() > 1 && last.0 > first.0 => {
            Some((last.0 - first.0) / (l.times.len() as u64 - 1))
        }
        _ if l.times.len() == l.samples.len() && live.update_label.is_some() => Some(u64::from(live.refresh.ms())),
        _ => None,
    }
}

/// Draws the chart's samples again: the tray icon, the menu strip and its axes.
fn redraw(l: &mut LiveSt, live: &Live) {
    let Some(c) = live.chart.as_ref() else { return };
    l.image = c.in_tray.then(|| Arc::new(chart::render(&l.samples, c)));
    l.menu_image = c.in_menu.then(|| Arc::new(chart::render_menu(&l.samples, c)));
    l.menu_axes = c.in_menu.then(|| chart::axes(&l.samples, c, step(l, live))).flatten();
}

/// The `live` block of an item.
pub(super) fn live_of(cfg: &Instance, sec: usize, item: usize) -> Option<&Live> {
    match &cfg.sections[sec].items[item].kind {
        ItemKind::Action { live: Some(l), .. } => Some(l),
        _ => None,
    }
}

impl State {
    pub(super) fn build_lives(
        &mut self,
        id: InstanceId,
        cfg: &Instance,
        prev: Option<&Inst>,
        out: &mut Vec<Effect>,
    ) -> Vec<LiveSt> {
        let now = self.now;
        let mut lives = Vec::new();
        for (si, sec) in cfg.sections.iter().enumerate() {
            for (ii, item) in sec.items.iter().enumerate() {
                let Some(live) = live_of(cfg, si, ii) else { continue };
                // An unchanged item keeps its text and its schedule, so a reload neither flashes names
                // nor restarts every command.
                let kept = prev.and_then(|p| {
                    p.lives.iter().find(|l| {
                        p.cfg.sections[l.sec].items[l.item].name == item.name
                            && live_of(&p.cfg, l.sec, l.item).is_some_and(|ol| ol == live)
                    })
                });
                let file = live.watched_file().map(|(path, tail)| {
                    self.next_watch += 1;
                    let watch = WatchId(self.next_watch);
                    let path = self.resolve_path(path);
                    self.watches.insert(watch, (id, Target::LabelFile(lives.len())));
                    out.push(Effect::WatchFile { watch, path: path.clone() });
                    out.push(Effect::ReadFile { watch, path, seq: 0, tail });
                    watch
                });
                lives.push(LiveSt {
                    sec: si,
                    item: ii,
                    // the reload killed a kept item's runs (all of them are supervised), so it runs again now
                    // a stream is killed by the reload too, and starts again at once
                    due: kept.filter(|k| k.inflight == 0 && live.stream.is_none()).map_or(now, |k| k.due),
                    inflight: 0,
                    label: kept.and_then(|k| k.label.clone()),
                    last_matched: kept.and_then(|k| k.last_matched),
                    last_text: kept.and_then(|k| k.last_text.clone()),
                    last_error: kept.and_then(|k| k.last_error.clone()),
                    file,
                    streaming: false,
                    samples: kept.map(|k| k.samples.clone()).unwrap_or_default(),
                    image: kept.and_then(|k| k.image.clone()),
                    menu_image: kept.and_then(|k| k.menu_image.clone()),
                    menu_axes: kept.and_then(|k| k.menu_axes.clone()),
                    times: kept.map(|k| k.times.clone()).unwrap_or_default(),
                    // by name, so that saving a changed config again and again does not ask more often
                    last_fetch: prev.and_then(|p| {
                        p.lives.iter().find(|l| p.cfg.sections[l.sec].items[l.item].name == item.name)?.last_fetch
                    }),
                    latest: kept.and_then(|k| k.latest.clone()),
                    sample_due: kept.and_then(|k| k.sample_due),
                });
            }
        }
        lives
    }

    /// Takes one sample for every chart whose `sample` clock is due: its newest value.
    pub(super) fn tick_samples(&mut self) {
        let now = self.now;
        for inst in &mut self.instances {
            for l in &mut inst.lives {
                let Some(due) = l.sample_due.filter(|d| *d <= now) else { continue };
                let Some(live) = live_of(&inst.cfg, l.sec, l.item) else { continue };
                let (Some(c), Some(latest)) = (live.chart.as_ref(), l.latest.clone()) else { continue };
                let every = u64::from(c.sample.map_or(Interval::MAX_MS, Interval::ms));
                chart::push(&mut l.samples, latest, c.points);
                // on time, the clock keeps its beat; after a long gap it starts again from now
                let next = due.plus(every);
                l.sample_due = Some(if next > now { next } else { now.plus(every) });
                redraw(l, live);
            }
        }
    }

    /// When the next chart clock ticks, if any.
    pub(super) fn next_sample(&self) -> Option<Millis> {
        self.instances.iter().flat_map(|i| i.lives.iter().filter_map(|l| l.sample_due)).min()
    }

    /// Ticks every live item that is due, in a fixed order: due time, instance, item.
    pub(super) fn tick_lives(&mut self, out: &mut Vec<Effect>) {
        let now = self.now;
        let mut due: Vec<(Millis, usize, usize)> = Vec::new();
        for (ii, inst) in self.instances.iter().enumerate() {
            due.extend(inst.lives.iter().enumerate().filter(|(_, l)| l.due <= now).map(|(li, l)| (l.due, ii, li)));
        }
        due.sort();
        for (_, ii, li) in due {
            self.tick_live(ii, li, out);
        }
    }

    fn tick_live(&mut self, ii: usize, li: usize, out: &mut Vec<Effect>) {
        let now = self.now;
        let inst = &mut self.instances[ii];
        let (sec, item) = (inst.lives[li].sec, inst.lives[li].item);
        let Some(live) = live_of(&inst.cfg, sec, item) else { return };
        let (refresh, fetches) = (live.refresh.ms(), live.update_label.as_ref().is_some_and(Command::fetches));
        if fetches && let Some(last) = inst.lives[li].last_fetch {
            let earliest = last.plus(MIN_INTERVAL_MS);
            if now < earliest {
                inst.lives[li].due = earliest;
                return;
            }
        }
        // After a long gap, fire once and reschedule from now: missed periods are not replayed.
        inst.lives[li].due = now.plus(u64::from(refresh));
        if inst.lives[li].inflight > 0 {
            return;
        }
        if fetches {
            inst.lives[li].last_fetch = Some(now);
        }
        let inst = &self.instances[ii];
        let Some(live) = live_of(&inst.cfg, sec, item) else { return };
        let name = inst.cfg.sections[sec].items[item].name.clone();
        let timeout = Some(live.timeout.ms());
        let ctx = self.cmd_ctx(ii, false);
        let mut jobs = Vec::new();
        for c in &live.commands {
            jobs.push((
                resolve(c, &Vars::default(), &ctx),
                Purpose::LiveFire(li),
                format!("live item `{name}` (command)"),
            ));
        }
        for (cmd, p, key) in [
            (&live.update_label, Purpose::Label(li), "update_label"),
            (&live.update_tray_icon, Purpose::Icon(li), "update_tray_icon"),
            (&live.update_tooltip, Purpose::Tooltip(li), "update_tooltip"),
        ] {
            if let Some(c) = cmd {
                let key = match c {
                    Command::Request(_) => "request",
                    Command::Lua { .. } => "lua",
                    _ => key,
                };
                jobs.push((resolve(c, &Vars::default(), &ctx), p, format!("live item `{name}` ({key})")));
            }
        }
        let started = jobs.iter().filter(|(spec, ..)| spec.is_ok()).count();
        let stream = (!self.instances[ii].lives[li].streaming)
            .then(|| live.stream.as_ref().map(|c| resolve(c, &Vars::default(), &ctx)))
            .flatten();
        self.instances[ii].lives[li].inflight = u8::try_from(started).unwrap_or(u8::MAX);
        let id = self.instances[ii].id;
        for (spec, p, what) in jobs {
            match spec {
                Ok(spec) => self.spawn(id, spec, p, timeout, what, out),
                Err(e) => out.push(Effect::Log(format!("{what}: {e}"))),
            }
        }
        let what = format!("live item `{name}` (stream)");
        match stream {
            None => {}
            Some(Err(e)) => out.push(Effect::Log(format!("{what}: {e}"))),
            Some(Ok(_)) if !self.has_room(Purpose::Stream(li), id) => {
                let l = &mut self.instances[ii].lives[li];
                let msg = format!("{what}: not started, {MAX_STREAMS} streams are already running");
                if l.last_error.as_deref() != Some(&msg) {
                    out.push(Effect::Log(msg.clone()));
                    l.last_error = Some(msg);
                }
            }
            Some(Ok(spec)) => {
                self.instances[ii].lives[li].streaming = true;
                self.start(id, spec, Purpose::Stream(li), None, what, out);
            }
        }
    }

    /// The stream ended: it starts again at the next tick. A failure goes through the label rules
    /// (an `on error` block, or the log); a clean end is logged once.
    pub(super) fn stream_ended(&mut self, ii: usize, li: usize, done: &Finished<'_>, out: &mut Vec<Effect>) {
        let refresh = {
            let inst = &self.instances[ii];
            let Some(l) = inst.lives.get(li) else { return };
            live_of(&inst.cfg, l.sec, l.item).map_or(0, |v| v.refresh.ms())
        };
        let Some(l) = self.instances[ii].lives.get_mut(li) else { return };
        l.streaming = false;
        if done.exit.failed() {
            self.on_label(ii, li, &Finished { stdout: "", ..*done }, out);
            return;
        }
        let msg = format!("{}: ended; it starts again every {} ms", done.what, refresh);
        if l.last_error.as_deref() != Some(&msg) {
            out.push(Effect::Log(msg.clone()));
            l.last_error = Some(msg);
        }
    }

    pub(super) fn live_run_done(&mut self, ii: usize, li: usize) {
        if let Some(l) = self.instances[ii].lives.get_mut(li) {
            l.inflight = l.inflight.saturating_sub(1);
        }
    }

    /// Makes live items due now: all of them, or only those with `refresh_on = ["open"]`.
    pub(super) fn refresh_lives(&mut self, ii: usize, only_on_open: bool) {
        let now = self.now;
        let inst = &mut self.instances[ii];
        for l in &mut inst.lives {
            let Some(live) = live_of(&inst.cfg, l.sec, l.item) else { continue };
            let polls = live.update_label.is_some()
                || live.update_tray_icon.is_some()
                || live.update_tooltip.is_some()
                || !live.commands.is_empty();
            if polls && l.inflight == 0 && (!only_on_open || live.refresh_on_open) {
                l.due = now;
            }
        }
    }

    /// Reads every `label_file` and `data_file` again (after a wake).
    pub(super) fn reread_files(&mut self, ii: usize, out: &mut Vec<Effect>) {
        let inst = &self.instances[ii];
        for l in &inst.lives {
            if let (Some(watch), Some((path, tail))) =
                (l.file, live_of(&inst.cfg, l.sec, l.item).and_then(|v| v.watched_file()))
            {
                out.push(Effect::ReadFile { watch, path: self.resolve_path(path), seq: 0, tail });
            }
        }
    }

    pub(super) fn on_label_file(
        &mut self,
        ii: usize,
        li: usize,
        result: Result<String, String>,
        out: &mut Vec<Effect>,
    ) {
        let name = {
            let inst = &self.instances[ii];
            inst.lives.get(li).map(|l| inst.cfg.sections[l.sec].items[l.item].name.clone()).unwrap_or_default()
        };
        let data = {
            let inst = &self.instances[ii];
            inst.lives.get(li).and_then(|l| live_of(&inst.cfg, l.sec, l.item)).is_some_and(|v| v.data_file.is_some())
        };
        let what = format!("live item `{name}` ({})", if data { "data_file" } else { "label_file" });
        match result {
            Ok(text) if data => {
                // the newest lines are the chart; the last one is also the label
                let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                let Some((last, before)) = lines.split_last() else { return };
                let inst = &mut self.instances[ii];
                if let Some(l) = inst.lives.get_mut(li)
                    && let Some(c) = live_of(&inst.cfg, l.sec, l.item).and_then(|v| v.chart.as_ref())
                {
                    // with its own clock, a chart takes only the newest line, as for any label
                    if c.sample.is_some() {
                        self.on_label(
                            ii,
                            li,
                            &Finished { exit: Exit::Code(0), stdout: last, stderr: "", what: &what },
                            out,
                        );
                        return;
                    }
                    l.samples.clear();
                    // read at once, so they have no times
                    l.times.clear();
                    let keep = before.len().saturating_sub(usize::from(c.points));
                    for line in &before[keep..] {
                        chart::push(&mut l.samples, chart::numbers(line), c.points);
                    }
                }
                self.on_label(ii, li, &Finished { exit: Exit::Code(0), stdout: last, stderr: "", what: &what }, out);
            }
            Ok(text) => {
                self.on_label(ii, li, &Finished { exit: Exit::Code(0), stdout: &text, stderr: "", what: &what }, out);
            }
            Err(e) => {
                self.on_label(ii, li, &Finished { exit: Exit::Abnormal, stdout: "", stderr: &e, what: &what }, out);
            }
        }
    }

    /// A new label text (from `update_label` or `label_file`).
    pub(super) fn on_label(&mut self, ii: usize, li: usize, done: &Finished<'_>, out: &mut Vec<Effect>) {
        let (exit, text) = (done.exit, first_line(done.stdout));
        let inst = &mut self.instances[ii];
        let (id, name) = (inst.id, inst.cfg.name.clone());
        let Some(l) = inst.lives.get_mut(li) else { return };
        let Some(live) = live_of(&inst.cfg, l.sec, l.item) else { return };
        let item_name = inst.cfg.sections[l.sec].items[l.item].name.clone();
        // v2 rule: `on output` looks at the output whatever the exit code (`systemctl is-active`,
        // `grep` and `ping` print the answer and exit non-zero)
        let matched = live.on.iter().position(|b| match &b.matcher {
            Match::Exit(c) => *c == exit.code(),
            Match::Output(s) => text.contains(s.as_str()),
            Match::Timeout => exit == Exit::TimedOut,
            Match::Error => exit.failed(),
        });
        // failures an `on` block does not handle: log each distinct one once
        if exit.failed() && matched.is_none() {
            let msg = done.failure();
            if l.last_error.as_deref() != Some(&msg) {
                out.push(Effect::Log(msg.clone()));
                l.last_error = Some(msg);
            }
        } else {
            l.last_error = None;
        }
        let mut fire = Vec::new();
        let mut emit = None;
        if matched != l.last_matched {
            let had_icon = l.last_matched.and_then(|m| live.on.get(m)).is_some_and(|b| b.tray_icon.is_some());
            l.last_matched = matched;
            match matched.map(|m| &live.on[m]) {
                Some(b) => {
                    notify(out, &item_name, b.notify.as_ref(), &Vars::default());
                    fire.extend(b.commands.iter().cloned());
                    emit = b.emit.as_ref().map(|e| (e.signal.clone(), e.value.as_ref().map(Template::source)));
                    if b.tray_icon.is_some() {
                        inst.icon_override.clone_from(&b.tray_icon);
                    } else if had_icon {
                        inst.icon_override = None;
                    }
                }
                None if had_icon => inst.icon_override = None,
                None => {}
            }
        }
        // `None`: a failure before any good value, so the item keeps showing its name
        let shown = match matched.and_then(|m| live.on[m].label.clone()) {
            Some(label) => Some(label),
            // a failure keeps the last good label, unless a block handles it and there is output to show
            None if exit.failed() && (matched.is_none() || text.is_empty()) && live.on_error == OnError::Keep => {
                l.label.clone()
            }
            None => Some(text.clone()),
        };
        if let Some(c) = live.chart.as_ref().filter(|_| !exit.failed()) {
            let sample = chart::numbers(&text);
            match c.sample {
                _ if sample.is_empty() => {}
                // its own clock takes the newest value; the first one is a sample at once
                Some(every) => {
                    if l.sample_due.is_none() {
                        chart::push(&mut l.samples, sample.clone(), c.points);
                        l.sample_due = Some(self.now.plus(u64::from(every.ms())));
                        redraw(l, live);
                    }
                    l.latest = Some(sample);
                }
                None => {
                    chart::push(&mut l.samples, sample, c.points);
                    l.times.push_back(self.now);
                    while l.times.len() > l.samples.len() {
                        l.times.pop_front();
                    }
                    redraw(l, live);
                }
            }
        }
        let changed = shown.as_ref().is_some_and(|s| l.last_text.as_deref() != Some(s.as_str()));
        let signal = gensystray_config::model::Signal(live.signal.clone());
        if let Some(s) = &shown {
            l.label = Some(s.clone());
            l.last_text = Some(s.clone());
        }
        let ctx = CmdCtx {
            instance: name.as_deref(),
            tray: &inst.cfg.tray,
            home: self.env.home.as_deref(),
            config_dir: self.env.config_dir.as_deref(),
            in_terminal: false,
        };
        let jobs: Vec<_> = fire.iter().map(|c| resolve(c, &Vars::default(), &ctx)).collect();
        let what = format!("live item `{item_name}` (on block)");
        // `on` block commands are automated runs: never killed, they may start an application
        for spec in jobs {
            match spec {
                Ok(s) => self.spawn(id, s, Purpose::Fire, None, what.clone(), out),
                Err(e) => out.push(Effect::Log(format!("{what}: {e}"))),
            }
        }
        if let Some((sig, value)) = emit {
            self.emit(id, sig, value, out);
        }
        if changed {
            self.emit(id, signal, shown, out);
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `emit` chains: a signal reaches the `on emit` blocks of its instance (or of every instance for
//! `global.*` names), which may emit further signals.
//!
//! The chain runs breadth-first inside one event: each level is resolved here and its commands are
//! spawned together. Cycles are rejected when the config loads; `max_emit_depth` bounds a chain and
//! [`MAX_EMITS_PER_EVENT`] the deliveries of one event, which grow exponentially in an emit diamond.

use std::collections::VecDeque;

use gensystray_config::model::Signal;
use gensystray_config::template::Vars;

use super::{MAX_EMITS_PER_EVENT, Purpose, State, notify, resolve};
use crate::{Effect, InstanceId};

impl State {
    pub(super) fn emit(&mut self, origin: InstanceId, signal: Signal, value: Option<String>, out: &mut Vec<Effect>) {
        let mut queue: VecDeque<(InstanceId, Signal, Option<String>, u16)> = VecDeque::new();
        queue.push_back((origin, signal, value, 0));
        while let Some((from, sig, value, depth)) = queue.pop_front() {
            if self.emits >= MAX_EMITS_PER_EVENT {
                // this one and the rest of the queue
                self.emits_dropped += 1 + queue.len();
                return;
            }
            self.emits += 1;
            let mut jobs = Vec::new();
            for (ii, inst) in self.instances.iter().enumerate() {
                if !(sig.is_global() || inst.id == from) {
                    continue;
                }
                if depth >= inst.cfg.tray.max_emit_depth {
                    out.push(Effect::Log(format!(
                        "emit `{}` dropped: chain deeper than {}",
                        sig.0, inst.cfg.tray.max_emit_depth
                    )));
                    continue;
                }
                let vars = Vars { value: value.as_deref().or(Some("")), ..Vars::default() };
                for oe in inst.cfg.sections.iter().flat_map(|s| s.on_emit.iter()).filter(|oe| oe.signal == sig) {
                    notify(out, &sig.0, oe.notify.as_ref(), &vars);
                    if let Some(c) = &oe.command {
                        jobs.push((inst.id, resolve(c, &vars, &self.cmd_ctx(ii, false))));
                    }
                    if let Some(e) = &oe.emit {
                        let v = e.value.as_ref().map(|t| t.render_plain(&vars));
                        queue.push_back((inst.id, e.signal.clone(), v, depth + 1));
                    }
                }
            }
            let what = format!("on emit `{}`", sig.0);
            for (id, spec) in jobs {
                match spec {
                    Ok(s) => self.spawn(id, s, Purpose::Fire, None, what.clone(), out),
                    Err(e) => out.push(Effect::Log(format!("{what}: {e}"))),
                }
            }
        }
    }
}

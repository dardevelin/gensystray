// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Model-based tests: random event sequences, invariants after every step, and a reference model
//! of the `on` blocks of one item.

use super::*;
use gensystray_config::testkit::Rng;

const MODEL_A: &str = r#"
    tray { tooltip = "T" }
    item "Svc" { live { refresh = "2s" timeout = "5s" update_label = "svc-check"
        on exit 0 { label = "UP" command = ["up"] }
        on exit 1 { label = "DOWN" command = ["down"] } } }
    item "Sync" { live { refresh = "1s" timeout = "3s" command = "sync-cmd" update_label = "sync-label" } }
    item "Bat" { live { refresh = "1h" update_label = "bat" refresh_on = ["open"] show_in_bar = true } }
    section "C" { populate { command = "list" refresh = "3s" item { command = ["use", "{value}"] } } }
    section "G" { populate { pattern = "~/g/*" watch = true } on watch-create { command = "echo {filename}" } }
    item "Plain" { command = "plain" }
"#;

/// The reference model of the `Svc` item's `on` blocks: which block matched last.
fn svc_block(exit: Exit) -> Option<usize> {
    match exit {
        Exit::Code(0) => Some(0),
        Exit::Code(1) => Some(1),
        _ => None,
    }
}

fn on_block_fires(fx: &[Effect]) -> usize {
    spawns(fx).iter().filter(|(_, p)| *p == exec(&["up"]) || *p == exec(&["down"])).count()
}

#[test]
fn random_event_sequences_keep_every_invariant() {
    let model_b = MODEL_A.replace("\"plain\"", "\"plain2\"");
    for seed in 1..=60_u64 {
        let mut rng = Rng::new(seed);
        let (mut st, fx) = start(MODEL_A);
        st.check_invariants();
        let glob_watch = list_watch(&fx);
        let mut now = 0_u64;
        let mut epoch = st.generation;
        let mut use_b = false;
        // runs the core started and has not seen finish: (run, epoch, is the Svc label run)
        let mut alive: Vec<(RunId, u32, bool)> = Vec::new();
        let mut last_model = shown(&fx);
        let mut svc_last: Option<usize> = None;
        for step in 0..300 {
            now += [0, 10, 500, 1000, 2500, 7000][rng.below(6)];
            let pick = rng.below(100);
            let mut expected_fires = 0;
            let mut stale = false;
            let ev = match pick {
                0..=29 => Event::Deadline,
                30..=64 if !alive.is_empty() => {
                    let (run, e, is_svc) = alive.remove(rng.below(alive.len()));
                    let exit =
                        [Exit::Code(0), Exit::Code(1), Exit::Code(2), Exit::TimedOut, Exit::Abnormal][rng.below(5)];
                    if e == epoch && is_svc {
                        let m = svc_block(exit);
                        expected_fires = usize::from(m.is_some() && m != svc_last);
                        svc_last = m;
                    }
                    stale = e != epoch;
                    let stdout = ["", "x\n", "a\tb\nc\n"][rng.below(3)].to_owned();
                    Event::ProcessExited { run, exit, stdout, stderr: "err\n".into() }
                }
                65..=72 => Event::MenuOpened { instance: InstanceId(1) },
                73..=76 => Event::Woke,
                77..=81 => {
                    use_b = !use_b;
                    let (cfg, _) = load(if use_b { &model_b } else { MODEL_A });
                    Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new(), env: None }
                }
                82..=89 => match &last_model {
                    Some(m) => {
                        let ids = action_ids(&m.menu);
                        let a = ids[rng.below(ids.len())];
                        let exit_label = action(m, "Exit");
                        if a == exit_label {
                            Event::Deadline
                        } else {
                            Event::MenuActivated { instance: InstanceId(1), action: a }
                        }
                    }
                    None => Event::Deadline,
                },
                90..=94 => Event::FsChanged {
                    watch: glob_watch,
                    path: format!("/home/u/g/f{}", rng.below(3)),
                    kind: [FsKind::Create, FsKind::Change, FsKind::Delete][rng.below(3)],
                },
                _ => Event::DirListed {
                    seq: 0,
                    watch: glob_watch,
                    result: Ok((0..rng.below(4)).map(|i| entry(&format!("f{i}"), false, i as u64)).collect()),
                },
            };
            let fx = st.on_event(Millis(now), ev);
            // a reload: a new config, or the undo entry
            let reload = st.generation != epoch;
            st.check_invariants();
            if stale {
                assert_eq!(fx, [], "seed {seed} step {step}: a stale exit changed something");
            }
            if reload {
                epoch = st.generation;
                // capture runs were killed and forgotten; the model keeps them to deliver late exits
                for e in alive.iter_mut().filter(|a| fx.contains(&Effect::Kill(a.0))) {
                    e.1 = u32::MAX;
                }
            }
            // a run given up by the watchdog counts as a timeout
            for k in fx.iter().filter_map(|e| if let Effect::Kill(r) = e { Some(*r) } else { None }) {
                if let Some(pos) = alive.iter().position(|a| a.0 == k && a.1 == epoch) {
                    if alive[pos].2 {
                        svc_last = None;
                    }
                    alive.remove(pos);
                }
            }
            if !reload {
                assert_eq!(on_block_fires(&fx), expected_fires, "seed {seed} step {step}: on block fired wrongly");
            }
            for (run, p) in spawns(&fx) {
                let is_svc = p == Program::Shell { script: "svc-check".into(), posix: false };
                alive.push((run, epoch, is_svc));
            }
            if let Some(m) = shown(&fx) {
                last_model = Some(m);
            }
        }
    }
}

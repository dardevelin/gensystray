// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! One test per finding of the v3.0.0-alpha.1 review (docs/rewrite/review-alpha1.md).

use super::*;

/// Every `Spawn` in `fx` with its capture flag and timeout.
fn spawn_flags(fx: &[Effect]) -> Vec<(RunId, bool, Option<u32>)> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Spawn { run, capture, timeout_ms, .. } => Some((*run, *capture, *timeout_ms)),
            _ => None,
        })
        .collect()
}

/// D: v2 matched `on output` whatever the exit code; `systemctl is-active` prints "inactive" and
/// exits 3. A failure that an `on` block handles is not logged as an error.
#[test]
fn d_on_output_matches_a_failing_exit_like_v2() {
    let (mut st, _) = start(
        r#"item "Svc" { live { refresh = "10s" update_label = "systemctl is-active x"
            on output "inactive" { label = "down" command = ["alert"] } } }"#,
    );
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let fx = exited(&mut st, 1, run, Exit::Code(3), "inactive\n", "");
    assert_eq!(labels(&shown(&fx).unwrap().menu)[0], "down");
    assert_eq!(spawns(&fx)[0].1, exec(&["alert"]));
    assert!(logs(&fx).is_empty(), "{:?}", logs(&fx));
}

/// D, second half: a matching `on output` block without a label shows the output, not the old label.
#[test]
fn d_a_handled_failure_shows_its_output() {
    let (mut st, _) =
        start(r#"item "Svc" { live { refresh = "10s" update_label = "probe" on output "bad" { command = ["x"] } } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let fx = exited(&mut st, 1, run, Exit::Code(0), "good", "");
    assert_eq!(labels(&shown(&fx).unwrap().menu)[0], "good");
    let run = spawns(&st.on_event(Millis(10_000), Event::Deadline))[0].0;
    let fx = exited(&mut st, 10_001, run, Exit::Code(1), "bad", "");
    assert_eq!(labels(&shown(&fx).unwrap().menu)[0], "bad");
}

/// E: a command source slower than its refresh must not make the loop spin.
#[test]
fn e_a_slow_command_source_does_not_spin_the_loop() {
    let (mut st, _) = start(r#"section "C" { populate { command = "slow" refresh = "1s" timeout = "60s" } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    // 1 s later the source is due again but still running: the next wakeup is the lost-run check
    // (60 s timeout + grace), not a time in the past.
    assert_eq!(spawns(&st.on_event(Millis(1_000), Event::Deadline)).len(), 0);
    assert!(st.next_wakeup().is_some_and(|t| t > Millis(1_000)), "{:?}", st.next_wakeup());
    // when it reports, it is due at once
    exited(&mut st, 2_000, run, Exit::Code(0), "a\n", "");
    assert_eq!(st.next_wakeup(), Some(Millis(1_000)));
    assert_eq!(spawns(&st.on_event(Millis(2_000), Event::Deadline)).len(), 1);
}

const LIVE_CMD: &str = r#"item "Sync" { live { refresh = "60s" command = ["sync-now"] } }"#;

/// F: a reload kills a live item's running `command` before it starts the next one, so two copies
/// never run at once.
#[test]
fn f_reload_kills_the_running_live_command_before_restarting_it() {
    let (mut st, _) = start(LIVE_CMD);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let (cfg, _) = load(&format!("{LIVE_CMD}\nitem \"Other\" {{ command = \"true\" }}"));
    let fx = st
        .on_event(Millis(5), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new(), env: None });
    assert!(fx.contains(&Effect::Kill(run)), "{fx:?}");
    let fx = st.on_event(Millis(5), Event::Deadline);
    assert_eq!(spawns(&fx).len(), 1);
}

/// F, second half: Exit kills a live item's running `command` too.
#[test]
fn f_exit_kills_the_running_live_command() {
    let (mut st, fx) = start(LIVE_CMD);
    let m = shown(&fx).unwrap();
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let fx = click(&mut st, 1, &m, "Exit");
    assert!(fx.contains(&Effect::Kill(run)), "{fx:?}");
    assert!(fx.contains(&Effect::Quit));
}

const WATCHED: &str = r#"section "In" { populate { pattern = "~/in/*" watch = true }
    on watch-create { command = ["handle", "{filepath}"] } }"#;

fn create(st: &mut State, t: u64, watch: WatchId, n: usize) -> Vec<Effect> {
    st.on_event(Millis(t), Event::FsChanged { watch, path: format!("/home/u/in/f{n}"), kind: FsKind::Create })
}

/// G: a burst of watch events starts at most `MAX_AUTOMATED_RUNS` commands; the rest wait and start
/// as runs exit, or when a run has counted for `AUTOMATED_SLOT_MS`. None is killed.
#[test]
fn g_watch_commands_are_capped_and_never_killed() {
    let (mut st, fx) = start(WATCHED);
    let w = list_watch(&fx);
    answer_listing(&mut st, 0, &fx);
    let mut started = Vec::new();
    for n in 0..20 {
        started.extend(spawn_flags(&create(&mut st, 1, w, n)));
    }
    assert_eq!(started.len(), MAX_AUTOMATED_RUNS);
    assert!(started.iter().all(|(_, capture, timeout)| !capture && timeout.is_none()));
    // one exits: one waiting run starts
    assert_eq!(spawns(&exited(&mut st, 2, started[0].0, Exit::Code(0), "", "")).len(), 1);
    // the others never exit: after the slot time the last 3 start anyway
    st.on_event(Millis(1 + FS_DEBOUNCE_MS), Event::Deadline); // the re-list
    assert_eq!(st.next_wakeup(), Some(Millis(1 + AUTOMATED_SLOT_MS)));
    let fx = st.on_event(Millis(1 + AUTOMATED_SLOT_MS), Event::Deadline);
    assert_eq!(spawns(&fx).len(), 3);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Kill(_))));
}

/// G, second half: the waiting list is bounded; what does not fit is dropped with one message.
#[test]
fn g_a_flood_of_watch_events_is_dropped_with_one_message() {
    let (mut st, fx) = start(WATCHED);
    let w = list_watch(&fx);
    for n in 0..(MAX_AUTOMATED_RUNS + MAX_QUEUED_AUTOMATED) {
        create(&mut st, 1, w, n);
    }
    let fx = create(&mut st, 1, w, 100_000);
    assert_eq!(spawns(&fx).len(), 0);
    assert!(logs(&fx).iter().any(|l| l.contains("1 automated commands dropped")), "{:?}", logs(&fx));
}

/// B (core half): a menu click is a launch: not captured, no timeout, never queued.
#[test]
fn b_clicks_are_launches() {
    let (mut st, fx) = start(r#"item "Editor" { command = ["code"] }"#);
    let m = shown(&fx).unwrap();
    let fx = click(&mut st, 1, &m, "Editor");
    let (_, capture, timeout) = spawn_flags(&fx)[0];
    assert_eq!((capture, timeout), (false, None));
}

/// I: the first run fails before the item ever had a label; its `on error` block still runs its
/// commands and its emit.
#[test]
fn i_a_first_failure_still_runs_the_on_block() {
    let (mut st, _) = start(
        r#"item "Net" { live { refresh = "10s" update_label = "ping"
                on error { command = ["alert"] emit { signal = "down" } } } }
            section "S" { on emit "down" { command = ["handler"] } }"#,
    );
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let fx = exited(&mut st, 1, run, Exit::Code(2), "", "unreachable");
    let progs: Vec<Program> = spawns(&fx).into_iter().map(|(_, p)| p).collect();
    assert_eq!(progs, [exec(&["alert"]), exec(&["handler"])]);
    // no output and no label yet: the item keeps showing its name, so the menu does not change
    assert!(shown(&fx).is_none());
}

/// Medium finding: listings run on separate threads, so a slow early one can arrive after a fast
/// later one; it must not replace the newer entries. (Only a listing older than `LIST_STALE_MS`
/// lets a second one start.)
#[test]
fn an_older_listing_never_replaces_a_newer_one() {
    let (mut st, fx) = start(r#"section "N" { populate { pattern = "~/n/*.md" watch = true } }"#);
    let first =
        fx.iter().find_map(|e| if let Effect::List { watch, seq, .. } = e { Some((*watch, *seq)) } else { None });
    let (w, old_seq) = first.unwrap();
    st.on_event(Millis(1), Event::FsChanged { watch: w, path: "/home/u/n/new.md".into(), kind: FsKind::Create });
    assert_eq!(st.next_wakeup(), Some(Millis(LIST_STALE_MS)));
    let fx = st.on_event(Millis(LIST_STALE_MS), Event::Deadline);
    let new_seq = fx.iter().find_map(|e| if let Effect::List { seq, .. } = e { Some(*seq) } else { None }).unwrap();
    assert!(new_seq > old_seq);
    let t = LIST_STALE_MS + 100;
    let fx = st
        .on_event(Millis(t), Event::DirListed { watch: w, seq: new_seq, result: Ok(vec![entry("new.md", false, 0)]) });
    assert_eq!(labels(&shown(&fx).unwrap().menu), ["N>", "new.md", "Exit"]);
    let fx = st.on_event(Millis(t + 1), Event::DirListed { watch: w, seq: old_seq, result: Ok(Vec::new()) });
    assert!(shown(&fx).is_none(), "the old, empty listing was applied");
}

/// Medium finding: after a reload, an icon or tooltip from a live item that no longer exists goes away.
#[test]
fn a_removed_live_item_leaves_no_icon_behind() {
    let src =
        r#"item "Net" { live { refresh = "10s" update_label = "ping" on exit 1 { tray_icon = "network-offline" } } }"#;
    let (mut st, _) = start(src);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let fx = exited(&mut st, 1, run, Exit::Code(1), "", "");
    assert_eq!(shown(&fx).unwrap().icon, Icon::Theme("network-offline".into()));
    let (cfg, _) = load(r#"item "Other" { command = "true" }"#);
    let fx = st
        .on_event(Millis(5), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new(), env: None });
    assert_eq!(shown(&fx).unwrap().icon, Icon::Default);
}

/// Second review, finding 10: a watch event deeper than `depth` (the OS watch is recursive) does
/// not run the watch command for a file the menu does not list.
#[test]
fn watch_events_respect_depth() {
    let (mut st, fx) = start(
        r#"section "N" { populate { pattern = "~/n/*.md" depth = 1 watch = true }
            on watch-create { command = ["seen", "{filepath}"] } }"#,
    );
    let w = list_watch(&fx);
    let ev = |path: &str| Event::FsChanged { watch: w, path: path.into(), kind: FsKind::Create };
    assert_eq!(spawns(&st.on_event(Millis(1), ev("/home/u/n/a/one.md"))).len(), 1);
    assert_eq!(spawns(&st.on_event(Millis(2), ev("/home/u/n/a/b/two.md"))).len(), 0);
}

/// Second review, finding 4: a new automated run never overtakes one that is waiting.
#[test]
fn new_automated_runs_queue_behind_waiting_ones() {
    let (mut st, fx) = start(WATCHED);
    let w = list_watch(&fx);
    for n in 0..=MAX_AUTOMATED_RUNS {
        create(&mut st, 1, w, n);
    }
    // the 17th waits; at the slot time a new event arrives in the same step as the free slots
    let fx = create(&mut st, 1 + AUTOMATED_SLOT_MS, w, 999);
    let first = specs(&fx).into_iter().next().map(|(_, s)| s.program);
    assert_eq!(first, Some(exec(&["handle", &format!("/home/u/in/f{MAX_AUTOMATED_RUNS}")])));
}

/// Second review, finding 5: automated runs that never end cannot pile up without bound.
#[test]
fn automated_runs_alive_at_once_are_bounded() {
    let (mut st, fx) = start(WATCHED);
    let w = list_watch(&fx);
    let mut started = 0;
    for round in 0..10u64 {
        for n in 0..MAX_AUTOMATED_RUNS {
            started += spawns(&create(&mut st, 1 + round * AUTOMATED_SLOT_MS, w, n)).len();
        }
        started += spawns(&st.on_event(Millis(1 + round * AUTOMATED_SLOT_MS), Event::Deadline)).len();
    }
    assert_eq!(started, MAX_ALIVE_AUTOMATED);
}

/// Second review, finding 2: quitting kills the runs of the config, not the launched applications.
#[test]
fn shutdown_kills_supervised_runs_only() {
    let (mut st, fx) = start(&format!("{LIVE_CMD}\nitem \"App\" {{ command = [\"app\"] }}"));
    let m = shown(&fx).unwrap();
    let live = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let app = spawns(&click(&mut st, 1, &m, "App"))[0].0;
    let kills = st.shutdown();
    assert!(kills.contains(&Effect::Kill(live)));
    assert!(!kills.contains(&Effect::Kill(app)));
}

/// Second review, finding 6: a run that started late (it waited for the login environment) gets
/// its full timeout before it is declared lost.
#[test]
fn a_late_start_restarts_the_lost_run_clock() {
    let (mut st, _) = start(r#"item "Net" { live { refresh = "1h" timeout = "2s" update_label = "ping" } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    assert_eq!(st.next_wakeup(), Some(Millis(2_000 + LOST_RUN_GRACE_MS)));
    st.on_event(Millis(5_000), Event::ProcessStarted { run });
    assert_eq!(st.next_wakeup(), Some(Millis(5_000 + 2_000 + LOST_RUN_GRACE_MS)));
}

/// Third review: a held run (the runner waits for the login environment) is not declared lost
/// while the runner may still hold it; adversarial review, R1: it is, once that hold is over.
#[test]
fn a_held_run_is_lost_only_after_the_longest_hold() {
    let (mut st, _) = start(r#"item "Net" { live { refresh = "1h" timeout = "1s" update_label = "ping" } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    st.on_event(Millis(0), Event::ProcessWaiting { run });
    assert_eq!(st.next_wakeup(), Some(Millis(MAX_HOLD_MS + 1_000 + LOST_RUN_GRACE_MS)));
    st.on_event(Millis(11_500), Event::ProcessStarted { run });
    assert_eq!(st.next_wakeup(), Some(Millis(11_500 + 1_000 + LOST_RUN_GRACE_MS)));
}

/// Third review: with a full queue, a new automated run that arrives when slots free up is queued
/// behind the older ones, not dropped.
#[test]
fn a_full_queue_makes_room_before_it_drops() {
    let (mut st, fx) = start(WATCHED);
    let w = list_watch(&fx);
    for n in 0..MAX_AUTOMATED_RUNS + MAX_QUEUED_AUTOMATED {
        create(&mut st, 1, w, n);
    }
    let fx = create(&mut st, 1 + AUTOMATED_SLOT_MS, w, 9_999);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Log(m) if m.contains("dropped"))), "{fx:?}");
    assert_eq!(spawns(&fx).len(), MAX_AUTOMATED_RUNS);
}

/// Third review: the config file now resolves to another folder (its symlink was pointed
/// elsewhere): the same text reloads, so relative paths follow.
#[test]
fn a_new_config_folder_reloads_even_unchanged_text() {
    let src = r#"section "N" { populate { pattern = "./notes/*.md" } }"#;
    let (mut st, fx) = start(src);
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, .. } if root.starts_with("/cfg/"))), "{fx:?}");
    st.set_env(Env {
        home: Some("/home/u".into()),
        config_dir: Some("/other".into()),
        opener: vec!["xdg-open".into()],
        config_file: Some("/other/gensystray.cfg".into()),
        config_opener: Vec::new(),
    });
    let config = Box::new(load(src).0.unwrap());
    let fx = st.on_event(Millis(5), Event::ConfigReplaced { config, warnings: Vec::new(), env: None });
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, .. } if root == "/other/notes")), "{fx:?}");
}

/// Fourth review: Undo after a move to another folder returns to the old folder as well.
#[test]
fn undo_restores_the_config_folder() {
    let src = r#"section "N" { populate { pattern = "./notes/*.md" } }"#;
    let (mut st, _) = start(src);
    st.set_env(Env {
        home: Some("/home/u".into()),
        config_dir: Some("/other".into()),
        opener: vec!["xdg-open".into()],
        config_file: Some("/other/gensystray.cfg".into()),
        config_opener: Vec::new(),
    });
    let fx = st.on_event(
        Millis(5),
        Event::ConfigReplaced { config: Box::new(load(src).0.unwrap()), warnings: Vec::new(), env: None },
    );
    let m = shown(&fx).unwrap();
    let fx = click(&mut st, 6, &m, "Undo last config change");
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, .. } if root == "/cfg/notes")), "{fx:?}");
}

/// Adversarial review, R1: runs held for a login environment that never arrives free their slots.
#[test]
fn held_runs_that_never_start_free_their_slots() {
    let src = (0..=MAX_CAPTURED_RUNS)
        .map(|i| {
            format!(r#"item "L{i}" {{ live {{ refresh = "1h" timeout = "1s" update_label = ["probe", "{i}"] }} }}"#)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (mut st, _) = start(&src);
    let held = spawn_flags(&st.on_event(Millis(0), Event::Deadline));
    assert_eq!(held.len(), MAX_CAPTURED_RUNS);
    for &(run, capture, timeout) in &held {
        assert!(capture && timeout == Some(1000));
        st.on_event(Millis(0), Event::ProcessWaiting { run });
    }
    // No ProcessStarted or exit ever arrives. Give the clock a full day of refreshes.
    let queued = exec(&["probe", &MAX_CAPTURED_RUNS.to_string()]);
    let mut started = false;
    for hour in 1..=24 {
        let fx = st.on_event(Millis(hour * 3_600_000), Event::Deadline);
        started |= spawns(&fx).iter().any(|(_, p)| *p == queued);
    }
    let stuck = held.iter().filter(|(id, ..)| st.runs.contains_key(id)).count();
    assert_eq!((stuck, started), (0, true), "after a day (original runs still held, queued probe started)");
}

fn replace_config(src: &str) -> Event {
    Event::ConfigReplaced { config: Box::new(load(src).0.unwrap()), warnings: Vec::new(), env: None }
}

/// Adversarial review, R2: an accepted `on` block command waiting in the queue survives a reload.
#[test]
fn a_waiting_transition_command_survives_an_unrelated_reload() {
    let src = format!(
        r#"{WATCHED}
        item "Svc" {{ live {{ refresh = "10s" update_label = ["probe"]
            on output "down" {{ command = ["alert"] }} }} }}"#
    );
    let (mut st, fx) = start(&src);
    let w = list_watch(&fx);
    let probe = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let busy: Vec<_> = (0..MAX_AUTOMATED_RUNS).flat_map(|n| spawns(&create(&mut st, 1, w, n))).collect();
    assert_eq!(busy.len(), MAX_AUTOMATED_RUNS);
    let alert = exec(&["alert"]);
    assert_eq!(spawns(&exited(&mut st, 2, probe, Exit::Code(0), "down", "")), []);
    assert!(st.queue.iter().any(|q| q.purpose == Purpose::Fire && q.cmd.program == alert));

    let mut effects =
        st.on_event(Millis(3), replace_config(&format!("{src}\nitem \"Other\" {{ command = \"true\" }}")));
    for (run, _) in busy {
        effects.extend(exited(&mut st, 4, run, Exit::Code(0), "", ""));
    }
    let tick = st.on_event(Millis(10_000), Event::Deadline);
    let (again, _) = spawns(&tick).into_iter().find(|(_, p)| *p == exec(&["probe"])).unwrap();
    effects.extend(tick);
    effects.extend(exited(&mut st, 10_001, again, Exit::Code(0), "down", ""));
    let runs = spawns(&effects);
    assert_eq!(runs.iter().filter(|(_, p)| *p == alert).count(), 1, "expected one alert after reload, got {runs:?}");
}

/// Adversarial review, R3: after the config folder changes, nothing from the old folder is shown
/// or clickable, even when the text is the same.
#[test]
fn a_new_config_folder_drops_entries_from_the_old_one() {
    let src = r#"item "Status" { live { label_file = "./status" } }
        section "Notes" { populate { pattern = "./notes/*.md" } }"#;
    let (mut st, fx) = start(src);
    for effect in fx {
        match effect {
            Effect::ReadFile { watch, seq, path, .. } => {
                assert_eq!(path, "/cfg/status");
                st.on_event(Millis(1), Event::FileRead { watch, seq, result: Ok("old status".into()) });
            }
            Effect::List { watch, seq, root, .. } => {
                assert_eq!(root, "/cfg/notes");
                st.on_event(Millis(1), Event::DirListed { watch, seq, result: Ok(vec![entry("old.md", false, 0)]) });
            }
            _ => {}
        }
    }
    let old = labels(&st.instances[0].last_shown.as_ref().unwrap().menu);
    assert!(old.contains(&"old status".into()) && old.contains(&"old.md".into()));
    st.set_env(Env {
        config_dir: Some("/other".into()),
        config_file: Some("/other/gensystray.cfg".into()),
        ..st.env.clone()
    });
    let fx = st.on_event(Millis(2), replace_config(src));
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, .. } if root == "/other/notes")));
    assert!(fx.iter().any(|e| matches!(e, Effect::ReadFile { path, .. } if path == "/other/status")));
    let menu = shown(&fx).unwrap();
    let first = labels(&menu.menu);
    let clicks =
        if first.contains(&"old.md".into()) { spawns(&click(&mut st, 3, &menu, "old.md")) } else { Vec::new() };
    assert!(!first.iter().any(|s| s == "old.md" || s == "old status"), "first menu {first:?}, click {clicks:?}");
}

/// Adversarial review, R4: long-running automated commands of one instance never block another,
/// even after the first instance is removed.
#[test]
fn long_running_automation_of_one_instance_never_blocks_another() {
    let other = format!("instance \"B\" {{ {} }}", WATCHED.replace("handle", "other"));
    let (mut st, fx) = start(&format!("instance \"A\" {{ {WATCHED} }}\n{other}"));
    let a = list_watch(&fx);
    for n in 0..MAX_ALIVE_AUTOMATED {
        let round = u64::try_from(n / MAX_AUTOMATED_RUNS).unwrap();
        let fx = create(&mut st, 1 + round * AUTOMATED_SLOT_MS, a, n);
        assert_eq!(spawns(&fx).len(), 1);
    }
    let day = 86_400_000;
    st.on_event(Millis(day), Event::Deadline);
    let reload = st.on_event(Millis(day + 1), replace_config(&other));
    assert!(reload.contains(&Effect::Remove(InstanceId(1))));
    let b = list_watch(&reload);
    let mut fx = create(&mut st, day + 2, b, 999);
    fx.extend(st.on_event(Millis(2 * day), Event::Deadline));
    let alive = st.runs.values().filter(|r| r.inst == InstanceId(1) && r.purpose == Purpose::Fire).count();
    assert!(
        spawns(&fx).iter().any(|(_, p)| *p == exec(&["other", "/home/u/in/f999"])),
        "B never started, {alive} runs from removed A still alive, queued {}, next wake {:?}",
        st.queue.len(),
        st.next_wakeup()
    );
}

/// Adversarial review, R4: when an instance's long-running automated commands fill its share, the
/// log says so once, and the new commands wait instead of being lost.
#[test]
fn a_full_share_of_long_running_automation_is_reported_once() {
    let (mut st, fx) = start(WATCHED);
    let w = list_watch(&fx);
    for n in 0..MAX_ALIVE_AUTOMATED {
        let round = u64::try_from(n / MAX_AUTOMATED_RUNS).unwrap();
        assert_eq!(spawns(&create(&mut st, 1 + round * AUTOMATED_SLOT_MS, w, n)).len(), 1);
    }
    let later = 10 * AUTOMATED_SLOT_MS;
    let full = |fx: &[Effect]| fx.iter().filter(|e| matches!(e, Effect::Log(m) if m.contains("still running"))).count();
    let first = create(&mut st, later, w, 1_000);
    assert_eq!((spawns(&first).len(), full(&first)), (0, 1), "{first:?}");
    let second = create(&mut st, later + 1, w, 1_001);
    assert_eq!((spawns(&second).len(), full(&second)), (0, 0), "{second:?}");
    let run = *st.runs.keys().min().unwrap();
    let fx = exited(&mut st, later + 2, run, Exit::Code(0), "", "");
    assert_eq!(spawns(&fx), [(spawns(&fx)[0].0, exec(&["handle", "/home/u/in/f1000"]))]);
}

/// Seventh review, finding 9: a glob has at most one listing in flight. File events that come
/// while the lister still walks start no other walk (one thread each); when it reports, the burst
/// gives one more listing, so the entries catch up.
#[test]
fn a_glob_has_one_listing_in_flight() {
    let (mut st, fx) = start(r#"section "W" { populate { pattern = "/gst/w/*.txt" watch = true } }"#);
    let w = list_watch(&fx);
    answer_listing(&mut st, 10, &fx);
    let event = |i: u64| Event::FsChanged { watch: w, path: format!("/gst/w/f{i}.txt"), kind: FsKind::Create };
    let lists = |fx: &[Effect]| {
        fx.iter().filter_map(|e| if let Effect::List { seq, .. } = e { Some(*seq) } else { None }).collect::<Vec<_>>()
    };
    // a file event, then the debounced re-list: this listing is now in flight
    st.on_event(Millis(1_000), event(0));
    let first = lists(&st.on_event(Millis(1_000 + FS_DEBOUNCE_MS), Event::Deadline));
    assert_eq!(first.len(), 1, "the file event re-lists");
    let mut more = 0;
    for round in 1..=20u64 {
        st.on_event(Millis(1_000 + round * 300), event(round));
        more += lists(&st.on_event(Millis(1_000 + round * 300 + 250), Event::Deadline)).len();
    }
    assert_eq!(more, 0, "{more} more listings started while the first was still walking");
    // the listing reports: the events that came meanwhile give exactly one more
    let t = 8_000;
    st.on_event(Millis(t), Event::DirListed { watch: w, seq: first[0], result: Ok(Vec::new()) });
    assert_eq!(st.next_wakeup(), Some(Millis(1_000 + 300 + FS_DEBOUNCE_MS)), "the re-list is due at once");
    assert_eq!(lists(&st.on_event(Millis(t), Event::Deadline)).len(), 1);
    assert_eq!(lists(&st.on_event(Millis(t + 1_000), Event::Deadline)).len(), 0);
}

/// Seventh review, finding 9: a listing that never reports (its thread could not start) holds back
/// the next one only for `LIST_STALE_MS`, so the glob keeps updating.
#[test]
fn a_listing_that_never_reports_stops_holding_back_the_next() {
    let (mut st, fx) = start(r#"section "W" { populate { pattern = "/gst/w/*.txt" watch = true } }"#);
    let w = list_watch(&fx);
    st.on_event(Millis(1), Event::FsChanged { watch: w, path: "/gst/w/a.txt".into(), kind: FsKind::Create });
    assert_eq!(st.next_wakeup(), Some(Millis(LIST_STALE_MS)));
    let fx = st.on_event(Millis(LIST_STALE_MS), Event::Deadline);
    assert_eq!(fx.iter().filter(|e| matches!(e, Effect::List { .. })).count(), 1);
}

fn notifications(fx: &[Effect]) -> usize {
    fx.iter().filter(|e| matches!(e, Effect::Notify { .. })).count()
}

/// Seventh review, finding 4: a burst of file events shows a bounded number of notifications (each
/// one is a process), the drops are reported once, and notifications come back after the window.
#[test]
fn a_burst_of_file_events_shows_a_bounded_number_of_notifications() {
    let (mut st, fx) = start(
        r#"section "W" {
            populate { pattern = "/gst/w/*.txt" watch = true }
            on watch-create { notify = "new file {filename}" }
        }"#,
    );
    let watch = list_watch(&fx);
    let (mut shown, mut reports) = (0, 0);
    for i in 0..5_000u64 {
        let ev = Event::FsChanged { watch, path: format!("/gst/w/f{i}.txt"), kind: FsKind::Create };
        // the whole burst arrives within one debounce period
        let out = st.on_event(Millis(10), ev);
        shown += notifications(&out);
        reports += logs(&out).iter().filter(|m| m.contains("notifications dropped")).count();
    }
    // the first drop is reported at once, the rest when the window ends
    assert_eq!((shown, reports), (MAX_NOTIFICATIONS, 1));
    let ev = Event::FsChanged { watch, path: "/gst/w/late.txt".into(), kind: FsKind::Create };
    let out = st.on_event(Millis(10 + NOTIFY_WINDOW_MS), ev);
    assert_eq!(notifications(&out), 1, "{out:?}");
    assert!(logs(&out).iter().any(|m| m.contains("4983 notifications dropped")), "{:?}", logs(&out));
}

/// Seventh review, finding 13: one click does a bounded amount of work whatever the (acyclic) emit
/// graph: here each signal has two listeners that both emit the next one, a 2^12 fan-out.
#[test]
fn an_emit_diamond_does_bounded_work() {
    use std::fmt::Write as _;
    const LEVELS: usize = 12;
    let mut cfg = String::from("section \"S\" {\n    item \"go\" { command = \"true\" emit { signal = \"s0\" } }\n");
    for k in 0..LEVELS {
        for _ in 0..2 {
            let _ = writeln!(cfg, "    on emit \"s{k}\" {{ command = [\"n\"] emit {{ signal = \"s{}\" }} }}", k + 1);
        }
    }
    cfg.push_str("}\n");
    let (mut st, fx) = start(&cfg);
    let model = shown(&fx).expect("a menu");
    let out = click(&mut st, 100, &model, "go");
    assert!(
        out.len() <= 2 * MAX_EMITS_PER_EVENT,
        "one click on a {LEVELS}-level emit graph gave {} effects",
        out.len()
    );
    let dropped =
        |fx: &[Effect]| logs(fx).into_iter().filter(|m| m.contains("signal deliveries dropped")).collect::<Vec<_>>();
    let first = dropped(&out);
    assert_eq!(first.len(), 1, "{:?}", logs(&out));
    // the next event starts with a fresh budget, so it delivers (and drops) as many
    assert_eq!(dropped(&click(&mut st, 200, &model, "go")), first);
}

/// The 2026-12-15 review: a file name with a right-to-left override showed in the menu as another
/// file type (`invoice\u{202E}fdp.command` as `invoicecommand.pdf`), and a click opens what it is.
/// A status file's control characters reached the panel as well.
#[test]
fn a_file_name_or_a_status_cannot_disguise_itself_in_the_menu() {
    let src = r#"item "Status" { live { label_file = "./status" } }
        section "Files" { populate { pattern = "./in/*" } }"#;
    let (mut st, fx) = start(src);
    let mut last = Vec::new();
    for effect in fx {
        match effect {
            Effect::ReadFile { watch, seq, .. } => {
                last = st.on_event(Millis(1), Event::FileRead { watch, seq, result: Ok("ok\u{1b}[2J\u{7}".into()) });
            }
            Effect::List { watch, seq, .. } => {
                let found = vec![entry("invoice\u{202E}fdp.command", false, 0)];
                last = st.on_event(Millis(1), Event::DirListed { watch, seq, result: Ok(found) });
            }
            _ => {}
        }
    }
    let model = shown(&last).unwrap();
    let all = labels(&model.menu);
    assert!(all.iter().any(|l| l == "invoicefdp.command"), "{all:?}");
    assert!(all.iter().any(|l| l == "ok[2J"), "{all:?}");
    assert!(
        all.iter().all(|l| !l.chars().any(|c| c.is_control() || ('\u{202A}'..='\u{202E}').contains(&c))),
        "{all:?}"
    );
}

/// The 2026-12-15 architecture review: the run loop timed the reload of a changed config file,
/// and moved the config folder with a call outside `on_event`. Both are events now, so a replay of
/// the events alone gives the same reloads.
#[test]
fn a_changed_config_file_loads_once_it_settles() {
    let (mut st, _) = start(r#"item "A" { command = "a" }"#);
    assert!(!st.on_event(Millis(1000), Event::ConfigFileChanged).iter().any(|e| matches!(e, Effect::LoadConfig)));
    assert_eq!(st.next_wakeup(), Some(Millis(1000 + crate::CONFIG_SETTLE_MS)));
    // another change before then starts the wait again
    st.on_event(Millis(1100), Event::ConfigFileChanged);
    let early = st.on_event(Millis(1200), Event::Deadline);
    assert!(!early.iter().any(|e| matches!(e, Effect::LoadConfig)));
    let due = st.on_event(Millis(1100 + crate::CONFIG_SETTLE_MS), Event::Deadline);
    assert_eq!(due.iter().filter(|e| matches!(e, Effect::LoadConfig)).count(), 1);
    assert!(!st.on_event(Millis(5000), Event::Deadline).iter().any(|e| matches!(e, Effect::LoadConfig)));
}

#[test]
fn a_replaced_config_brings_its_folder_in_the_event() {
    let src = r#"section "N" { populate { pattern = "./notes/*.md" } }"#;
    let (mut st, _) = start(src);
    let env =
        Env { config_dir: Some("/other".into()), config_file: Some("/other/gensystray.cfg".into()), ..st.env.clone() };
    let config = Box::new(load(src).0.unwrap());
    let fx = st.on_event(Millis(5), Event::ConfigReplaced { config, warnings: Vec::new(), env: Some(env) });
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, .. } if root == "/other/notes")), "{fx:?}");
    // a reload without a new folder keeps it
    let config = Box::new(load(src).0.unwrap());
    st.on_event(Millis(6), Event::ConfigReplaced { config, warnings: Vec::new(), env: None });
    assert_eq!(st.env.config_dir.as_deref(), Some("/other"));
}

#[test]
fn a_wake_is_wall_time_jumping_past_monotonic_time() {
    assert!(crate::woke(Some(65_000), 60_000));
    assert!(!crate::woke(Some(64_999), 60_000));
    assert!(crate::woke(Some(3_600_000), 10));
    // a wall clock set back, or one that cannot be read, is no wake
    assert!(!crate::woke(None, 10));
    assert!(!crate::woke(Some(u64::MAX), u64::MAX));
}

#[test]
fn the_update_check_is_on_while_any_instance_wants_it() {
    let cfg = |s: &str| load(s).0.unwrap();
    assert!(crate::wants_update_check(&cfg(r#"item "A" { command = "a" }"#)), "on by default");
    assert!(!crate::wants_update_check(&cfg(r#"tray { update_check = false } item "A" { command = "a" }"#)));
    let mixed = r#"instance "a" { tray { update_check = false } item "A" { command = "a" } }
        instance "b" { item "B" { command = "b" } }"#;
    assert!(crate::wants_update_check(&cfg(mixed)));
}

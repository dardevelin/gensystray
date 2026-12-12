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
    let fx = st.on_event(Millis(5), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new() });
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
/// later one; it must not replace the newer entries.
#[test]
fn an_older_listing_never_replaces_a_newer_one() {
    let (mut st, fx) = start(r#"section "N" { populate { pattern = "~/n/*.md" watch = true } }"#);
    let first =
        fx.iter().find_map(|e| if let Effect::List { watch, seq, .. } = e { Some((*watch, *seq)) } else { None });
    let (w, old_seq) = first.unwrap();
    st.on_event(Millis(1), Event::FsChanged { watch: w, path: "/home/u/n/new.md".into(), kind: FsKind::Create });
    let fx = st.on_event(Millis(1 + FS_DEBOUNCE_MS), Event::Deadline);
    let new_seq = fx.iter().find_map(|e| if let Effect::List { seq, .. } = e { Some(*seq) } else { None }).unwrap();
    assert!(new_seq > old_seq);
    let fx = st.on_event(
        Millis(300),
        Event::DirListed { watch: w, seq: new_seq, result: Ok(vec![entry("new.md", false, 0)]) },
    );
    assert_eq!(labels(&shown(&fx).unwrap().menu), ["N>", "new.md", "Exit"]);
    let fx = st.on_event(Millis(301), Event::DirListed { watch: w, seq: old_seq, result: Ok(Vec::new()) });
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
    let fx = st.on_event(Millis(5), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new() });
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

/// Third review: a held run (the runner waits for the login environment) is never declared lost
/// while it waits, however long the loop was delayed.
#[test]
fn a_held_run_is_never_lost_while_it_waits() {
    let (mut st, _) = start(r#"item "Net" { live { refresh = "1h" timeout = "1s" update_label = "ping" } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    st.on_event(Millis(0), Event::ProcessWaiting { run });
    assert_eq!(st.next_wakeup(), Some(Millis(3_600_000)));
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
    });
    let config = Box::new(load(src).0.unwrap());
    let fx = st.on_event(Millis(5), Event::ConfigReplaced { config, warnings: Vec::new() });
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
    });
    let fx =
        st.on_event(Millis(5), Event::ConfigReplaced { config: Box::new(load(src).0.unwrap()), warnings: Vec::new() });
    let m = shown(&fx).unwrap();
    let fx = click(&mut st, 6, &m, "Undo last config change");
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, .. } if root == "/cfg/notes")), "{fx:?}");
}

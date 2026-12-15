// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The v2 behaviours: live labels and `on` blocks, emit chains, globs, reload, undo.

use super::*;

const LIVE: &str = r#"
        tray { icon = "./i.png" tooltip = "T" }
        item "Svc" { live {
            refresh = "5s"
            update_label = "check"
            on exit 0 { label = "UP" command = ["notify-send", "up"] }
            on exit 1 { label = "DOWN" }
        } }
        section "S" { on emit "svc" { command = "echo {value}" } }
    "#;

#[test]
fn first_show_has_name_then_label_follows_output() {
    let (mut st, fx) = start(LIVE);
    let m = shown(&fx).unwrap();
    assert_eq!(m.icon, Icon::File("/cfg/i.png".into()));
    assert!(matches!(&m.menu[0], MenuNode::Action { label, .. } if label == "Svc"));
    // Startup schedules the first tick immediately.
    assert_eq!(st.next_wakeup(), Some(Millis(0)));
    let fx = st.on_event(Millis(0), Event::Deadline);
    let runs = spawns(&fx);
    assert_eq!(runs.len(), 1);
    assert_eq!(st.next_wakeup(), Some(Millis(5000)));

    // exit 0 → "UP", fires its command once, and emits `svc` with the shown text.
    let fx = st.on_event(
        Millis(10),
        Event::ProcessExited { run: runs[0].0, exit: Exit::Code(0), stdout: "x\n".into(), stderr: String::new() },
    );
    let progs: Vec<Program> = spawns(&fx).into_iter().map(|(_, p)| p).collect();
    assert_eq!(progs[0], Program::Exec(vec!["notify-send".into(), "up".into()]));
    assert_eq!(progs[1], Program::Shell { script: "echo \"${GST_VALUE}\"".into(), posix: true });
    assert_eq!(env_of(&fx, 1, "GST_VALUE"), Some("UP"));
    assert!(matches!(&shown(&fx).unwrap().menu[0], MenuNode::Action { label, .. } if label == "UP"));

    // Same state again: no transition, no emit, no Show.
    let fx = st.on_event(Millis(5000), Event::Deadline);
    let run = spawns(&fx)[0].0;
    let fx = st.on_event(
        Millis(5010),
        Event::ProcessExited { run, exit: Exit::Code(0), stdout: "x".into(), stderr: String::new() },
    );
    assert!(fx.is_empty(), "{fx:?}");
}

#[test]
fn a_tick_while_running_is_skipped() {
    let (mut st, _) = start(LIVE);
    let fx = st.on_event(Millis(0), Event::Deadline);
    assert_eq!(spawns(&fx).len(), 1);
    let fx = st.on_event(Millis(5000), Event::Deadline);
    assert_eq!(spawns(&fx), [] as [(RunId, Program); 0]);
}

#[test]
fn long_gap_fires_once_and_reschedules_from_now() {
    let (mut st, _) = start(LIVE);
    let fx = st.on_event(Millis(0), Event::Deadline);
    let run = spawns(&fx)[0].0;
    st.on_event(
        Millis(1),
        Event::ProcessExited { run, exit: Exit::Code(1), stdout: String::new(), stderr: String::new() },
    );
    let fx = st.on_event(Millis(3_600_000), Event::Deadline);
    assert_eq!(spawns(&fx).len(), 1);
    assert_eq!(st.next_wakeup(), Some(Millis(3_605_000)));
}

#[test]
fn exits_from_an_old_generation_are_dropped() {
    let (mut st, _) = start(LIVE);
    let fx = st.on_event(Millis(0), Event::Deadline);
    let run = spawns(&fx)[0].0;
    let (cfg, _) = load(&LIVE.replace("refresh = \"5s\"", "refresh = \"6s\""));
    let fx = st
        .on_event(Millis(1), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    assert!(fx.contains(&Effect::Kill(run)));
    let fx = st.on_event(
        Millis(2),
        Event::ProcessExited { run, exit: Exit::Code(0), stdout: String::new(), stderr: String::new() },
    );
    assert_eq!(fx, [] as [Effect; 0]);
}

#[test]
fn stale_clicks_are_ignored() {
    let src = r#"item "A" { command = ["a"] }"#;
    let (mut st, fx) = start(src);
    let a = action(&shown(&fx).unwrap(), "A");
    let fx = st.on_event(Millis(0), Event::MenuActivated { instance: InstanceId(1), action: a });
    assert_eq!(spawns(&fx)[0].1, Program::Exec(vec!["a".into()]));
    let (cfg, _) = load(&format!("{src} item \"B\" {{ command = [\"b\"] }}"));
    st.on_event(Millis(1), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    let fx = st.on_event(Millis(2), Event::MenuActivated { instance: InstanceId(1), action: a });
    assert_eq!(spawns(&fx), [] as [(RunId, Program); 0]);
}

#[test]
fn emit_chain_runs_breadth_first_in_one_step() {
    let src = r#"
            item "Build" { command = ["make"] emit { signal = "built"; value = "ok" } }
            section "P" {
                on emit "built" { command = ["test", "{value}"] emit { signal = "tested"; value = "{value}!" } }
                on emit "tested" { command = "notify {value}" }
            }"#;
    let (mut st, fx) = start(src);
    let a = action(&shown(&fx).unwrap(), "Build");
    let fx = st.on_event(Millis(0), Event::MenuActivated { instance: InstanceId(1), action: a });
    let progs: Vec<Program> = spawns(&fx).into_iter().map(|(_, p)| p).collect();
    assert_eq!(
        progs,
        [
            Program::Exec(vec!["make".into()]),
            Program::Exec(vec!["test".into(), "ok".into()]),
            Program::Shell { script: "notify \"${GST_VALUE}\"".into(), posix: true },
        ]
    );
    assert_eq!(env_of(&fx, 2, "GST_VALUE"), Some("ok!"));
}

#[test]
fn global_signals_cross_instances_and_plain_ones_do_not() {
    let src = r#"
            instance "a" { item "G" { command = ["x"] emit { signal = "global.done" } }
                           item "L" { command = ["x"] emit { signal = "local" } } }
            instance "b" { section "S" { on emit "global.done" { command = ["got-global"] }
                                         on emit "local" { command = ["got-local"] } } }"#;
    let (mut st, fx) = start(src);
    let models: Vec<Arc<TrayModel>> = fx
        .iter()
        .filter_map(|e| if let Effect::Show { model, .. } = e { Some(Arc::clone(model)) } else { None })
        .collect();
    let g = action(&models[0], "G");
    let l = action(&models[0], "L");
    let fx = st.on_event(Millis(0), Event::MenuActivated { instance: InstanceId(1), action: g });
    assert!(spawns(&fx).iter().any(|(_, p)| *p == Program::Exec(vec!["got-global".into()])));
    let fx = st.on_event(Millis(0), Event::MenuActivated { instance: InstanceId(1), action: l });
    assert!(!spawns(&fx).iter().any(|(_, p)| *p == Program::Exec(vec!["got-local".into()])));
}

#[test]
fn glob_listing_watch_events_and_debounce() {
    let src = r#"section "N" { expanded = true show_label = false separators = false
            populate { from = "glob" pattern = "~/n/*.md" watch = true item { command = ["open", "{filepath}"] } }
            on watch-create { command = "echo new {filename}" } }"#;
    let (mut st, fx) = start(src);
    let w = fx
        .iter()
        .find_map(|e| if let Effect::Watch { watch, root, .. } = e { Some((*watch, root.clone())) } else { None })
        .unwrap();
    assert_eq!(w.1, "/home/u/n");
    let entries = vec![
        glob::Entry { rel: "b.md".into(), is_dir: false, mtime: 0 },
        glob::Entry { rel: "a.txt".into(), is_dir: false, mtime: 0 },
    ];
    let seq = fx.iter().find_map(|e| if let Effect::List { seq, .. } = e { Some(*seq) } else { None }).unwrap();
    let fx = st.on_event(Millis(0), Event::DirListed { seq, watch: w.0, result: Ok(entries) });
    let m = shown(&fx).unwrap();
    let open = action(&m, "b.md");
    let fx = st.on_event(Millis(1), Event::MenuActivated { instance: InstanceId(1), action: open });
    assert_eq!(spawns(&fx)[0].1, Program::Exec(vec!["open".into(), "/home/u/n/b.md".into()]));

    // A non-matching file fires nothing; a matching one fires the watch command; both arm one re-list.
    let fx =
        st.on_event(Millis(100), Event::FsChanged { watch: w.0, path: "/home/u/n/x.txt".into(), kind: FsKind::Create });
    assert_eq!(spawns(&fx), [] as [(RunId, Program); 0]);
    let fx = st
        .on_event(Millis(150), Event::FsChanged { watch: w.0, path: "/home/u/n/it's.md".into(), kind: FsKind::Create });
    assert_eq!(spawns(&fx)[0].1, Program::Shell { script: "echo new \"${GST_FILENAME}\"".into(), posix: true });
    assert_eq!(env_of(&fx, 0, "GST_FILENAME"), Some("it's.md"));
    assert_eq!(st.next_wakeup(), Some(Millis(300)));
    let fx = st.on_event(Millis(300), Event::Deadline);
    assert_eq!(fx.iter().filter(|e| matches!(e, Effect::List { .. })).count(), 1);
}

#[test]
fn config_failure_shows_error_and_recovery_clears_it() {
    let (mut st, _) = start(r#"tray { icon = "a" tooltip = "T" } item "A" { command = "x" }"#);
    let fx = st.on_event(Millis(0), Event::ConfigFailed("line 3: oops".into()));
    let m = shown(&fx).unwrap();
    assert_eq!(m.icon, Icon::Error(None));
    assert_eq!(m.tooltip.as_deref(), Some("config error: line 3: oops"));
    let (cfg, _) = load(r#"tray { icon = "a" tooltip = "T" } item "A" { command = "x" }"#);
    let fx = st
        .on_event(Millis(1), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    assert_eq!(shown(&fx).unwrap().tooltip.as_deref(), Some("T"));
}

#[test]
fn exit_removes_instance_and_quits_when_last() {
    let (mut st, fx) = start(r#"item "A" { command = "x" }"#);
    let exit = action(&shown(&fx).unwrap(), "Exit");
    let fx = st.on_event(Millis(0), Event::MenuActivated { instance: InstanceId(1), action: exit });
    assert!(fx.contains(&Effect::Remove(InstanceId(1))));
    assert!(fx.contains(&Effect::Quit));
}

#[test]
fn renders_sections_and_separators_like_v2() {
    let (_, fx) = start(
        r#"
            item "Top" { command = "x" }
            item "G" { separator = "both" }
            section "Sub" { item "In" { command = "x" } }
            section "Inline" { expanded = true separators = "top" item "I" { command = "x" } }"#,
    );
    let m = shown(&fx).unwrap();
    let kinds: Vec<String> = m
        .menu
        .iter()
        .map(|n| match n {
            MenuNode::Action { label, .. } => format!("A:{label}"),
            MenuNode::Label(l) => format!("L:{l}"),
            MenuNode::Separator => "---".into(),
            MenuNode::Submenu { label, .. } => format!("S:{label}"),
            MenuNode::Chart(row) => format!("C:{}x{}", row.image.width, row.image.height),
        })
        .collect();
    assert_eq!(kinds, ["A:Top", "---", "L:G", "---", "S:Sub", "---", "L:Inline", "A:I", "A:Exit"]);
}

#[test]
fn reload_that_only_moves_text_keeps_labels_and_glob_entries() {
    let (mut st, _) = start(LIVE);
    let fx = st.on_event(Millis(0), Event::Deadline);
    let run = spawns(&fx)[0].0;
    st.on_event(
        Millis(1),
        Event::ProcessExited { run, exit: Exit::Code(1), stdout: String::new(), stderr: String::new() },
    );
    let shifted = format!("# a new comment line\n\n{LIVE}");
    let (cfg, _) = load(&shifted);
    let fx = st
        .on_event(Millis(2), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    // Same meaning: nothing is killed, re-shown or re-run.
    assert_eq!(fx, [Effect::Log("config unchanged in meaning; nothing to reload".into())]);
    // A real change keeps the label of the unchanged live item.
    let (cfg, _) = load(&LIVE.replace("tooltip = \"T\"", "tooltip = \"U\""));
    let fx = st
        .on_event(Millis(3), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    assert!(matches!(&shown(&fx).unwrap().menu[0], MenuNode::Action { label, .. } if label == "DOWN"));
    assert_eq!(spawns(&fx), []);
}

#[test]
fn click_records_history_and_notifies() {
    let (mut st, fx) = start(
        r#"tray { history = "~/h.log" history_limit = 5 exit_label = "Sair" }
               item "Deploy" { command = ["d"] notify = "deploying" }"#,
    );
    let m = shown(&fx).unwrap();
    assert!(matches!(m.menu.last(), Some(MenuNode::Action { label, .. }) if label == "Sair"));
    let fx = st.on_event(Millis(0), Event::MenuActivated { instance: InstanceId(1), action: action(&m, "Deploy") });
    assert!(fx.contains(&Effect::History { path: "/home/u/h.log".into(), limit: 5, entry: "-\tDeploy".into() }));
    assert!(fx.contains(&Effect::Notify { title: "Deploy".into(), body: "deploying".into() }));
}

#[test]
fn label_file_drives_the_label_without_polling() {
    let (mut st, fx) =
        start(r#"item "Stream" { live { label_file = "msg.txt" on output "LIVE" { notify = "on air" } } }"#);
    let (watch, path) = fx
        .iter()
        .find_map(|e| if let Effect::ReadFile { watch, path, .. } = e { Some((*watch, path.clone())) } else { None })
        .unwrap();
    assert_eq!(path, "/cfg/msg.txt");
    assert!(fx.contains(&Effect::WatchFile { watch, path: path.clone() }));
    // No polling: the only deadline is a day away.
    assert_eq!(st.next_wakeup(), Some(Millis(0)));
    let fx = st.on_event(Millis(0), Event::Deadline);
    assert_eq!(spawns(&fx), []);
    let fx = st.on_event(Millis(5), Event::FileRead { seq: 0, watch, result: Ok("LIVE now\nmore".into()) });
    assert!(fx.contains(&Effect::Notify { title: "Stream".into(), body: "on air".into() }));
    assert!(matches!(&shown(&fx).unwrap().menu[0], MenuNode::Action { label, .. } if label == "LIVE now"));
    let fx = st.on_event(Millis(9), Event::FsChanged { watch, path: path.clone(), kind: FsKind::Change });
    assert!(matches!(&fx[..], [Effect::ReadFile { watch: w, path: p, .. }] if *w == watch && *p == path), "{fx:?}");
}

#[test]
fn undo_restores_the_previous_config_within_the_window() {
    let (mut st, _) = start(r#"item "Old" { command = "x" }"#);
    let (cfg, _) = load(r#"item "New" { command = "x" }"#);
    let fx = st.on_event(
        Millis(10),
        Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None },
    );
    let m = shown(&fx).unwrap();
    let undo = action(&m, "Undo last config change");
    let fx = st.on_event(Millis(20), Event::MenuActivated { instance: InstanceId(1), action: undo });
    let m = shown(&fx).unwrap();
    action(&m, "Old");
    assert!(!format!("{:?}", m.menu).contains("Undo"));
    // The offer expires.
    let (cfg, _) = load(r#"item "Newer" { command = "x" }"#);
    st.on_event(Millis(30), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    assert_eq!(st.next_wakeup(), Some(Millis(30 + UNDO_WINDOW_MS)));
    let fx = st.on_event(Millis(30 + UNDO_WINDOW_MS), Event::Deadline);
    assert!(!format!("{:?}", shown(&fx).unwrap().menu).contains("Undo"));
}

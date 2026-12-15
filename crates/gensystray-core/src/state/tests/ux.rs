// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! One test per barrier and live-command fix (docs/rewrite/ux-fixes.md).

use super::*;

#[test]
fn barrier_2_folders_list_and_open_with_the_platform_opener() {
    let (mut st, fx) = start(r#"section "P" { populate { pattern = "~/p/*" type = "dir" } }"#);
    let w = list_watch(&fx);
    assert!(fx.iter().any(|e| matches!(e, Effect::List { root, depth: 0, .. } if root == "/home/u/p")));
    let fx = st.on_event(
        Millis(1),
        Event::DirListed {
            seq: 0,
            watch: w,
            result: Ok(vec![entry("readme.txt", false, 0), entry("beta", true, 0), entry("alpha", true, 0)]),
        },
    );
    let m = shown(&fx).unwrap();
    assert_eq!(labels(&m.menu), ["P>", "alpha", "beta", "Exit"]);
    let fx = click(&mut st, 2, &m, "alpha");
    assert_eq!(spawns(&fx)[0].1, exec(&["xdg-open", "/home/u/p/alpha"]));
}

#[test]
fn barrier_7_open_with_rules_by_name_folder_and_section() {
    let src = r#"
        tray { open_with { "*.md" = ["code"]  "*/" = ["code", "-n"]  "*.log" = "less -R" } }
        section "N" {
            open_with { "*.md" = ["typora", "{filepath}"] }
            populate { pattern = "~/n/*" type = "any" }
        }
        section "M" { populate { pattern = "~/m/*" } }"#;
    let (mut st, fx) = start(src);
    let ws: Vec<WatchId> =
        fx.iter().filter_map(|e| if let Effect::List { watch, .. } = e { Some(*watch) } else { None }).collect();
    st.on_event(
        Millis(1),
        Event::DirListed { seq: 0, watch: ws[0], result: Ok(vec![entry("a.md", false, 0), entry("dir", true, 0)]) },
    );
    let fx = st.on_event(
        Millis(1),
        Event::DirListed {
            seq: 0,
            watch: ws[1],
            result: Ok(vec![entry("b.md", false, 0), entry("x.log", false, 0), entry("y.bin", false, 0)]),
        },
    );
    let m = shown(&fx).unwrap();
    // the section rule wins and uses its placeholder
    assert_eq!(spawns(&click(&mut st, 2, &m, "a.md"))[0].1, exec(&["typora", "/home/u/n/a.md"]));
    // "*/" matches folders; the path is appended
    assert_eq!(spawns(&click(&mut st, 3, &m, "dir"))[0].1, exec(&["code", "-n", "/home/u/n/dir"]));
    // the tray rule applies in another section
    assert_eq!(spawns(&click(&mut st, 4, &m, "b.md"))[0].1, exec(&["code", "/home/u/m/b.md"]));
    // a shell string gets the path as "$1": no quoting to get wrong
    assert_eq!(
        spawns(&click(&mut st, 5, &m, "x.log"))[0].1,
        exec(&["/bin/sh", "-c", "less -R \"$1\"", "gensystray", "/home/u/m/x.log"])
    );
    // no rule: the platform opener
    assert_eq!(spawns(&click(&mut st, 6, &m, "y.bin"))[0].1, exec(&["xdg-open", "/home/u/m/y.bin"]));
}

#[test]
fn barrier_1_command_output_becomes_items_without_editing_the_config() {
    let src = r#"section "Containers" { populate {
        command = "docker ps"  refresh = "30s"
        item { label = "restart {label}"  command = ["docker", "restart", "{value}"] }
    } }"#;
    let (mut st, fx) = start(src);
    assert!(spawns(&fx).is_empty(), "sources run on the first deadline, like live items");
    let fx = st.on_event(Millis(0), Event::Deadline);
    let (run, spec) = specs(&fx).remove(0);
    assert_eq!(spec.program, Program::Shell { script: "docker ps".into(), posix: false });
    let fx = exited(&mut st, 5, run, Exit::Code(0), "web\tabc123\ndb\n", "");
    let m = shown(&fx).unwrap();
    assert_eq!(labels(&m.menu), ["Containers>", "restart web", "restart db", "Exit"]);
    let fx = click(&mut st, 6, &m, "restart web");
    let (_, spec) = specs(&fx).remove(0);
    assert_eq!(spec.program, exec(&["docker", "restart", "abc123"]));
    assert!(spec.env.contains(&("GST_LABEL".into(), "web".into())));
    assert!(spec.env.contains(&("GST_VALUE".into(), "abc123".into())));

    // A failed refresh keeps the entries and says why, once.
    assert_eq!(st.next_wakeup(), Some(Millis(30_000)));
    let run = spawns(&st.on_event(Millis(30_000), Event::Deadline))[0].0;
    let fx = exited(&mut st, 30_001, run, Exit::Code(1), "", "Cannot connect to the Docker daemon\n");
    assert_eq!(logs(&fx), ["populate in `Containers` (command): exited with 1: Cannot connect to the Docker daemon"]);
    assert!(shown(&fx).is_none(), "entries are kept");
}

#[test]
fn barrier_1_lines_of_a_watched_file_without_a_command_are_labels() {
    let (mut st, fx) = start(
        r#"section "Hosts" { expanded = true show_label = false separators = false populate { file = "~/hosts.txt" } }"#,
    );
    let (w, path) = fx
        .iter()
        .find_map(|e| if let Effect::ReadFile { watch, path, .. } = e { Some((*watch, path.clone())) } else { None })
        .unwrap();
    assert_eq!(path, "/home/u/hosts.txt");
    assert!(fx.iter().any(|e| matches!(e, Effect::WatchFile { watch, .. } if *watch == w)));
    let fx = st.on_event(Millis(1), Event::FileRead { seq: 0, watch: w, result: Ok("alpha\nbeta\n".into()) });
    let m = shown(&fx).unwrap();
    assert_eq!(m.menu[..2], [MenuNode::Label("alpha".into()), MenuNode::Label("beta".into())]);
    // a change re-reads the file at once
    let fx = st.on_event(Millis(2), Event::FsChanged { watch: w, path, kind: FsKind::Change });
    assert!(fx.iter().any(|e| matches!(e, Effect::ReadFile { .. })));
}

#[test]
fn barrier_8_long_lists_sort_newest_and_overflow_into_more() {
    let (mut st, fx) = start(r#"section "D" { populate { pattern = "~/d/*" sort = "newest" show = 2 } }"#);
    let w = list_watch(&fx);
    let entries = vec![
        entry("a", false, 1),
        entry("b", false, 4),
        entry("c", false, 3),
        entry("d", false, 2),
        entry("e", false, 0),
    ];
    let m = shown(&st.on_event(Millis(1), Event::DirListed { seq: 0, watch: w, result: Ok(entries) })).unwrap();
    assert_eq!(labels(&m.menu), ["D>", "b", "c", "More…>", "d", "a", "e", "Exit"]);
}

/// `rest = "hide"`: the newest entries only, no "More…".
#[test]
fn rest_hide_shows_only_the_first_entries() {
    let (mut st, fx) =
        start(r#"section "D" { populate { pattern = "~/d/*" sort = "newest" show = 2 rest = "hide" } }"#);
    let w = list_watch(&fx);
    let entries = vec![entry("a", false, 1), entry("b", false, 4), entry("c", false, 3), entry("d", false, 2)];
    let m = shown(&st.on_event(Millis(1), Event::DirListed { seq: 0, watch: w, result: Ok(entries) })).unwrap();
    assert_eq!(labels(&m.menu), ["D>", "b", "c", "Exit"]);
}

const FLAKY: &str = r#"item "Net" { live {
    refresh = "10s"  timeout = "2s"  update_label = "ping"
    on timeout { label = "net: no answer" }
} }"#;

#[test]
fn barrier_4_failures_keep_the_last_good_label_and_log_once() {
    let (mut st, _) = start(r#"item "Net" { live { refresh = "10s" update_label = "ping" } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let m = shown(&exited(&mut st, 1, run, Exit::Code(0), "12 ms", "")).unwrap();
    assert_eq!(labels(&m.menu)[0], "12 ms");
    let run = spawns(&st.on_event(Millis(10_000), Event::Deadline))[0].0;
    let fx = exited(&mut st, 10_001, run, Exit::Code(2), "", "ping: unknown host\n");
    assert!(shown(&fx).is_none(), "the label stays `12 ms`");
    assert_eq!(logs(&fx), ["live item `Net` (update_label): exited with 2: ping: unknown host"]);
    let run = spawns(&st.on_event(Millis(20_000), Event::Deadline))[0].0;
    assert!(
        logs(&exited(&mut st, 20_001, run, Exit::Code(2), "", "ping: unknown host\n")).is_empty(),
        "same failure, no repeat"
    );
}

#[test]
fn barrier_4_on_error_show_shows_the_failed_output() {
    let (mut st, _) = start(r#"item "Net" { live { refresh = "10s" update_label = "ping" on_error = "show" } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let m = shown(&exited(&mut st, 1, run, Exit::Code(1), "unreachable", "")).unwrap();
    assert_eq!(labels(&m.menu)[0], "unreachable");
}

#[test]
fn live_fix_b_timeouts_match_on_timeout_and_lost_runs_are_given_up() {
    let (mut st, _) = start(FLAKY);
    let fx = st.on_event(Millis(0), Event::Deadline);
    let run = spawns(&fx)[0].0;
    assert!(fx.iter().any(|e| matches!(e, Effect::Spawn { timeout_ms: Some(2000), .. })));
    let m = shown(&exited(&mut st, 2000, run, Exit::TimedOut, "", "")).unwrap();
    assert_eq!(labels(&m.menu)[0], "net: no answer");

    // A run whose exit never arrives is killed and counted as a timeout 10 s after its timeout; the
    // tick at 20 s is skipped because the run is still in flight.
    let run = spawns(&st.on_event(Millis(10_000), Event::Deadline))[0].0;
    assert_eq!(spawns(&st.on_event(Millis(20_000), Event::Deadline)).len(), 0);
    assert_eq!(st.next_wakeup(), Some(Millis(22_000)));
    let fx = st.on_event(Millis(22_000), Event::Deadline);
    assert!(fx.contains(&Effect::Kill(run)));
    assert!(logs(&fx)[0].contains("no exit reported"));
    // and the item runs again on its schedule
    assert_eq!(spawns(&st.on_event(Millis(30_000), Event::Deadline)).len(), 1);
}

#[test]
fn live_fix_c_a_slow_command_counts_as_in_flight() {
    let (mut st, _) = start(r#"item "Sync" { live { refresh = "1s" command = "sleep 10" } }"#);
    let fx = st.on_event(Millis(0), Event::Deadline);
    let run = spawns(&fx)[0].0;
    assert!(fx.iter().any(|e| matches!(e, Effect::Spawn { capture: false, .. })));
    for t in 1..=5 {
        assert!(spawns(&st.on_event(Millis(t * 1000), Event::Deadline)).is_empty(), "no pile-up at {t}s");
    }
    exited(&mut st, 5500, run, Exit::Code(0), "", "");
    assert_eq!(spawns(&st.on_event(Millis(6000), Event::Deadline)).len(), 1);
}

#[test]
fn barrier_5_on_blocks_can_switch_the_tray_icon_and_restore_it() {
    let src = r#"tray { icon = "base" } item "Bat" { live { refresh = "1m" update_label = "b"
        on output "charging" { tray_icon = "bolt" } } }"#;
    let (mut st, _) = start(src);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let m = shown(&exited(&mut st, 1, run, Exit::Code(0), "80% charging", "")).unwrap();
    assert_eq!(m.icon, Icon::Theme("bolt".into()));
    let run = spawns(&st.on_event(Millis(60_000), Event::Deadline))[0].0;
    let m = shown(&exited(&mut st, 60_001, run, Exit::Code(0), "79%", "")).unwrap();
    assert_eq!(m.icon, Icon::Theme("base".into()));
}

#[test]
fn live_fix_e_menu_open_and_wake_refresh_now() {
    let src = r#"item "A" { live { refresh = "1h" update_label = "a" refresh_on = ["open"] } }
                 item "B" { live { refresh = "1h" update_label = "b" } }"#;
    let (mut st, _) = start(src);
    for (run, _) in spawns(&st.on_event(Millis(0), Event::Deadline)) {
        exited(&mut st, 1, run, Exit::Code(0), "x", "");
    }
    let opened = st.on_event(Millis(10), Event::MenuOpened { instance: InstanceId(1) });
    assert_eq!(spawns(&opened), [(RunId(3), Program::Shell { script: "a".into(), posix: false })]);
    let woke = st.on_event(Millis(20), Event::Woke);
    assert_eq!(spawns(&woke).len(), 1, "A is still running; B refreshes");
    assert_eq!(spawns(&woke)[0].1, Program::Shell { script: "b".into(), posix: false });
}

#[test]
fn live_fix_f_reload_keeps_the_schedule_of_unchanged_items() {
    let src = r#"item "A" { live { refresh = "1h" update_label = "a" } } item "X" { command = "x" }"#;
    let (mut st, _) = start(src);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    exited(&mut st, 1, run, Exit::Code(0), "x", "");
    let (cfg, _) = load(&src.replace("\"x\" }", "\"y\" }"));
    let fx = st
        .on_event(Millis(5), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new(), env: None });
    assert_eq!(spawns(&fx), []);
    assert_eq!(st.next_wakeup(), Some(Millis(60_005)), "only the undo window ends first");
    assert_eq!(spawns(&st.on_event(Millis(60_005), Event::Deadline)), []);
    assert_eq!(st.next_wakeup(), Some(Millis(3_600_000)), "not restarted by the reload");
}

#[test]
fn live_fix_f_captured_runs_are_capped_and_queued_in_order() {
    let src = (0..20)
        .map(|i| format!("item \"L{i}\" {{ live {{ refresh = \"1h\" update_label = \"echo {i}\" }} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (mut st, _) = start(&src);
    let first = spawns(&st.on_event(Millis(0), Event::Deadline));
    assert_eq!(first.len(), MAX_CAPTURED_RUNS);
    let fx = exited(&mut st, 1, first[0].0, Exit::Code(0), "0", "");
    assert_eq!(spawns(&fx)[0].1, Program::Shell { script: "echo 16".into(), posix: false });
}

#[test]
fn barrier_3_a_broken_config_at_startup_shows_an_error_tray_with_open_config() {
    let mut st = State::new(Env {
        home: Some("/home/u".into()),
        config_dir: Some("/cfg".into()),
        opener: vec!["open".into()],
        config_file: Some("/cfg/gensystray.cfg".into()),
        config_opener: Vec::new(),
    });
    let diag = "error: this `{` is not closed\n --> /cfg/gensystray.cfg:3:12\n";
    let fx = st.on_event(Millis(0), Event::ConfigFailed(diag.into()));
    let m = shown(&fx).unwrap();
    assert!(matches!(m.icon, Icon::Error(_)));
    assert_eq!(m.tooltip.as_deref(), Some("config error: line 3: this `{` is not closed"));
    assert_eq!(
        labels(&m.menu),
        ["⚠ Config error", "    line 3: this `{` is not closed", "Open config file", "--", "Exit"]
    );
    assert_eq!(spawns(&click(&mut st, 1, &m, "Open config file"))[0].1, exec(&["open", "/cfg/gensystray.cfg"]));
    // fixing the file turns the error tray into the real one, in place
    let (cfg, _) = load(r#"item "A" { command = "a" }"#);
    let fx = st
        .on_event(Millis(2), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new(), env: None });
    assert!(!fx.iter().any(|e| matches!(e, Effect::Remove(_))), "no Remove: the icon keeps its place");
    assert!(fx.iter().any(|e| matches!(e, Effect::Show { instance: InstanceId(1), .. })));
    assert_eq!(labels(&shown(&fx).unwrap().menu), ["A", "Exit"]);
}

#[test]
fn barrier_10_warnings_are_listed_in_the_menu() {
    let (cfg, _) = load(r#"item "A" { command = "a" }"#);
    let mut st = State::new(Env::default());
    let warnings = vec!["/cfg/g.cfg:4:3: unknown key `comand`; did you mean `command`?".to_owned()];
    let m =
        shown(&st.on_event(Millis(0), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings, env: None }))
            .unwrap();
    assert_eq!(
        labels(&m.menu),
        ["⚠ 1 config warning>", "line 4: unknown key `comand`; did you mean `command`?", "--", "A", "Exit"]
    );
}

#[test]
fn barrier_10_undo_is_hidden_while_the_config_is_broken() {
    let (mut st, _) = start(r#"item "A" { command = "a" }"#);
    let (cfg, _) = load(r#"item "B" { command = "b" }"#);
    st.on_event(Millis(1), Event::ConfigReplaced { config: Box::new(cfg.unwrap()), warnings: Vec::new(), env: None });
    let m = shown(&st.on_event(Millis(2), Event::ConfigFailed("bad".into()))).unwrap();
    assert!(!labels(&m.menu).iter().any(|l| l.contains("Undo")));
}

#[test]
fn barrier_5_show_in_bar_puts_live_text_next_to_the_icon() {
    let (mut st, _) = start(r#"item "Bat" { live { refresh = "1m" update_label = "b" show_in_bar = true } }"#);
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    assert_eq!(shown(&exited(&mut st, 1, run, Exit::Code(0), "81%", "")).unwrap().bar_text.as_deref(), Some("81%"));
}

#[test]
fn barrier_7_in_terminal_and_tray_env_and_path_reach_every_command() {
    let src = r#"tray { terminal = ["kitty", "-e"]  path = ["~/.local/bin"]  env { EDITOR = "nvim" } }
                 item "htop" { command = "htop" in_terminal = true }
                 item "plain" { command = "true" }"#;
    let (mut st, fx) = start(src);
    let m = shown(&fx).unwrap();
    let (_, spec) = specs(&click(&mut st, 1, &m, "htop")).remove(0);
    assert_eq!(spec.terminal, Some(Terminal::Custom(vec!["kitty".into(), "-e".into()])));
    assert_eq!(spec.path, ["/home/u/.local/bin"]);
    assert!(spec.env.contains(&("EDITOR".into(), "nvim".into())));
    let (_, spec) = specs(&click(&mut st, 2, &m, "plain")).remove(0);
    assert_eq!(spec.terminal, None);
}

#[test]
fn equal_menus_get_equal_action_ids() {
    let (mut st, fx) = start(r#"item "A" { command = "a" } item "B" { live { refresh = "1s" update_label = "b" } }"#);
    let before = action(&shown(&fx).unwrap(), "A");
    let run = spawns(&st.on_event(Millis(0), Event::Deadline))[0].0;
    let after = action(&shown(&exited(&mut st, 1, run, Exit::Code(0), "new", "")).unwrap(), "A");
    assert_eq!(before, after);
}

#[test]
fn issue_2_a_program_path_with_tilde_runs_from_home() {
    let (mut st, fx) = start(r#"item "S" { command = ["~/bin/scan", "~/stays-literal"] }"#);
    let m = shown(&fx).unwrap();
    assert_eq!(spawns(&click(&mut st, 1, &m, "S"))[0].1, exec(&["/home/u/bin/scan", "~/stays-literal"]));
}

/// `open_config = true`: an entry above Exit opens the config with the tray's `open_with` rule for
/// its name, else the shell's config opener, else the platform opener.
#[test]
fn open_config_adds_an_entry_that_opens_the_config_file() {
    let (mut st, fx) = start(r#"tray { open_config = true } item "A" { command = "a" }"#);
    let m = shown(&fx).unwrap();
    assert_eq!(labels(&m.menu), ["A", "Open config", "Exit"]);
    assert_eq!(spawns(&click(&mut st, 1, &m, "Open config"))[0].1, exec(&["xdg-open", "/cfg/gensystray.cfg"]));

    let (mut st, fx) =
        start(r#"tray { open_config = "Edit" open_with { "*.cfg" = ["code", "-n"] } } item "A" { command = "a" }"#);
    let m = shown(&fx).unwrap();
    assert_eq!(spawns(&click(&mut st, 1, &m, "Edit"))[0].1, exec(&["code", "-n", "/cfg/gensystray.cfg"]));

    let mut st = State::new(Env {
        home: Some("/home/u".into()),
        config_dir: Some("/cfg".into()),
        opener: vec!["open".into()],
        config_file: Some("/cfg/gensystray.cfg".into()),
        config_opener: vec!["/bin/sh".into(), "-c".into(), "open \"$1\" || open -t \"$1\"".into(), "open".into()],
    });
    let (cfg, _) = load(r#"tray { open_config = true } item "A" { command = "a" }"#);
    let fx = st
        .on_event(Millis(0), Event::ConfigReplaced { warnings: Vec::new(), config: Box::new(cfg.unwrap()), env: None });
    let m = shown(&fx).unwrap();
    assert_eq!(
        spawns(&click(&mut st, 1, &m, "Open config"))[0].1,
        exec(&["/bin/sh", "-c", "open \"$1\" || open -t \"$1\"", "open", "/cfg/gensystray.cfg"])
    );
}

/// Each instance of a multi-instance config decides for itself.
#[test]
fn open_config_follows_each_instance() {
    let (_, fx) = start(
        r#"tray { open_config = true }
           instance "work" { item "A" { command = "a" } }
           instance "home" { tray { open_config = false } item "B" { command = "b" } }"#,
    );
    let menus: Vec<Vec<String>> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Show { model, .. } => Some(labels(&model.menu)),
            _ => None,
        })
        .collect();
    assert_eq!(menus, [vec!["A", "Open config", "Exit"], vec!["B", "Exit"]]);
}

/// A newer gensystray: a submenu above Open config with the upgrade command (when the shell knows
/// it) and the release page; an instance with `update_check = false` does not show it.
#[test]
fn an_update_is_offered_where_update_check_is_on() {
    let (mut st, _) = start(
        r#"tray { open_config = true }
           instance "work" { item "A" { command = "a" } }
           instance "home" { tray { update_check = false } item "B" { command = "b" } }"#,
    );
    let update = crate::update::Update {
        version: crate::update::Version::parse("3.0.0-alpha.5").unwrap(),
        how: Some("brew upgrade --cask gensystray@alpha".into()),
    };
    let fx = st.on_event(Millis(1), Event::UpdateChecked(Some(update)));
    let models: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Show { model, .. } => Some(Arc::clone(model)),
            _ => None,
        })
        .collect();
    assert_eq!(models.len(), 1, "only the instance with update_check changes");
    let m = &models[0];
    assert_eq!(
        labels(&m.menu),
        [
            "A",
            "Update available: 3.0.0-alpha.5>",
            "brew upgrade --cask gensystray@alpha",
            "Release notes",
            "Open config",
            "Exit"
        ]
    );
    assert_eq!(
        spawns(&click(&mut st, 2, m, "Release notes"))[0].1,
        exec(&["xdg-open", "https://github.com/dardevelin/gensystray/releases/tag/v3.0.0-alpha.5"])
    );
    // a later check that finds nothing newer (the release was withdrawn) takes the entry back
    let fx = st.on_event(Millis(2), Event::UpdateChecked(None));
    let menus: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Show { model, .. } => Some(labels(&model.menu)),
            _ => None,
        })
        .collect();
    assert_eq!(menus, [vec!["A", "Open config", "Exit"]]);
}

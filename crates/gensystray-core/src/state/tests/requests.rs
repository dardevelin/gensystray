// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! `request { }` and `lua` in a `live` block: the core starts them as the label's run and reads
//! their result as it reads a command's.

use super::*;

const STARS: &str = r#"item "Stars" { live {
    refresh = "5m"
    timeout = "10s"
    request { url = "https://api.example.com/r" headers { Authorization = "Bearer ${TOKEN}" }
              select { s = "stargazers_count" } label = "★ {s}" }
    on exit 404 { label = "gone" }
    chart { }
} }"#;

/// Loads `src` and runs the first tick, which starts the live items.
fn boot(src: &str) -> (State, Vec<Effect>) {
    let (mut st, mut fx) = start(src);
    fx.extend(st.on_event(Millis(0), Event::Deadline));
    (st, fx)
}

fn label_of(fx: &[Effect]) -> Vec<String> {
    shown(fx).map(|m| labels(&m.menu)).unwrap_or_default()
}

#[test]
fn a_request_is_the_label_run_with_the_items_timeout() {
    let (_, fx) = boot(STARS);
    let runs: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Spawn { cmd, capture, timeout_ms, .. } => Some((cmd.program.clone(), *capture, *timeout_ms)),
            _ => None,
        })
        .collect();
    let [(Program::Request(r), true, Some(10_000))] = runs.as_slice() else { panic!("{runs:?}") };
    // `${TOKEN}` is filled in by the endpoint, from the command's environment, never by the core
    assert_eq!(r.headers[0].1, "Bearer ${TOKEN}");
    assert_eq!(r.label.as_deref(), Some("★ {s}"));
}

#[test]
fn a_request_answer_is_the_label_and_a_status_is_its_exit_code() {
    let (mut st, fx) = boot(STARS);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "★ 42", "");
    assert!(label_of(&fx).contains(&"★ 42".to_owned()), "{:?}", label_of(&fx));
    // the chart takes the answer's number
    assert!(shown(&fx).unwrap().menu.iter().any(|n| matches!(n, MenuNode::Chart(_))));
    // `on exit 404` matches the HTTP status
    let fx = st.on_event(Millis(300_010), Event::Deadline);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 300_020, run, Exit::Code(404), "Not Found", "https://api.example.com/r: HTTP 404");
    assert!(label_of(&fx).contains(&"gone".to_owned()), "{:?}", label_of(&fx));
}

#[test]
fn a_failed_request_keeps_the_last_label_and_logs_once() {
    let (mut st, fx) = boot(STARS);
    let run = spawns(&fx)[0].0;
    exited(&mut st, 10, run, Exit::Code(0), "★ 42", "");
    let mut logged = Vec::new();
    for t in [300_010, 600_020] {
        let fx = st.on_event(Millis(t), Event::Deadline);
        let run = spawns(&fx)[0].0;
        let fx = exited(&mut st, t + 5, run, Exit::Abnormal, "", "https://api.example.com/r: the host is not found");
        assert!(label_of(&fx).is_empty() || label_of(&fx).contains(&"★ 42".to_owned()));
        logged.extend(logs(&fx));
    }
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("live item `Stars` (request)") && logged[0].contains("host is not found"), "{logged:?}");
}

#[test]
fn a_lua_script_is_the_label_run() {
    let (mut st, fx) = boot("item \"L\" { live { refresh = \"1m\" lua = <<EOF\nreturn 'up'\nEOF\n } }");
    let runs = spawns(&fx);
    let [(run, Program::Lua { script })] = runs.as_slice() else { panic!("{fx:?}") };
    assert_eq!(script, "return 'up'");
    let run = *run;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "up\n", "");
    assert!(label_of(&fx).contains(&"up".to_owned()));
}

#[test]
fn a_reload_kills_a_running_request() {
    let (mut st, fx) = boot(STARS);
    let run = spawns(&fx)[0].0;
    let cfg = load(&STARS.replace("5m", "10m")).0.unwrap();
    let fx = st.on_event(Millis(5), Event::ConfigReplaced { config: Box::new(cfg), warnings: Vec::new(), env: None });
    assert!(fx.contains(&Effect::Kill(run)), "{fx:?}");
    // its late answer is dropped
    let fx = exited(&mut st, 6, run, Exit::Code(0), "★ stale", "");
    assert!(!label_of(&fx).contains(&"★ stale".to_owned()));
}

/// Opening the menu, a wake or a reload makes the item due at once, but a request still starts at
/// most once a second: it waits for the rest of the second, then runs.
#[test]
fn a_request_starts_at_most_once_a_second_whatever_makes_it_due() {
    let src = r#"item "Q" { live {
        refresh = "1m"
        refresh_on = ["open"]
        request { url = "https://api.example.com/q" }
    } }"#;
    let (mut st, fx) = boot(src);
    let run = spawns(&fx)[0].0;
    exited(&mut st, 100, run, Exit::Code(0), "1", "");
    let mut starts = Vec::new();
    for t in [200, 300, 400] {
        let fx = st.on_event(Millis(t), Event::MenuOpened { instance: InstanceId(1) });
        starts.extend(spawns(&fx).into_iter().map(|_| t));
        let fx = st.on_event(Millis(t + 10), Event::Woke);
        starts.extend(spawns(&fx).into_iter().map(|_| t + 10));
    }
    let fx = reload(&mut st, 500, &src.replace("/q", "/r"));
    starts.extend(spawns(&fx).into_iter().map(|_| 500));
    assert!(starts.is_empty(), "{starts:?}");
    // it is held, not dropped: the deadline is the end of the second
    assert_eq!(st.next_wakeup(), Some(Millis(1000)));
    let fx = st.on_event(Millis(1000), Event::Deadline);
    let runs = spawns(&fx);
    let [(_, Program::Request(r))] = runs.as_slice() else { panic!("{fx:?}") };
    assert_eq!(r.url, "https://api.example.com/r");
}

/// A command item is not held: only what reaches the network is.
#[test]
fn a_command_item_still_refreshes_on_every_open() {
    let (mut st, fx) = boot(r#"item "C" { live { refresh = "1m" refresh_on = ["open"] update_label = "date" } }"#);
    let run = spawns(&fx)[0].0;
    exited(&mut st, 100, run, Exit::Code(0), "d", "");
    let fx = st.on_event(Millis(200), Event::MenuOpened { instance: InstanceId(1) });
    assert_eq!(spawns(&fx).len(), 1);
}

/// Replaces the config at `t` and runs the tick that follows.
fn reload(st: &mut State, t: u64, src: &str) -> Vec<Effect> {
    let (cfg, d) = load(src);
    let cfg = cfg.unwrap_or_else(|| panic!("{}", d.render("t", src)));
    let mut fx =
        st.on_event(Millis(t), Event::ConfigReplaced { config: Box::new(cfg), warnings: Vec::new(), env: None });
    fx.extend(st.on_event(Millis(t), Event::Deadline));
    fx
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Streams (`live { stream }`) and charts (`live { chart { } }`).

use std::fmt::Write as _;

use super::*;

/// The run of the stream started in `fx`.
fn stream_run(fx: &[Effect]) -> RunId {
    fx.iter()
        .find_map(|e| match e {
            Effect::Stream { run, .. } => Some(*run),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no stream started: {fx:?}"))
}

/// Loads `src` and runs the first tick, which starts the live items.
fn boot(src: &str) -> (State, Vec<Effect>) {
    let (mut st, mut fx) = start(src);
    fx.extend(st.on_event(Millis(0), Event::Deadline));
    (st, fx)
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

fn line(st: &mut State, t: u64, run: RunId, text: &str) -> Vec<Effect> {
    st.on_event(Millis(t), Event::ProcessLine { run, line: text.into() })
}

#[test]
fn each_line_of_a_stream_is_a_label_and_it_starts_again_after_it_ends() {
    let (mut st, fx) = boot(r#"item "GPU" { live { stream = "gpu-mon" refresh = "2s" } }"#);
    let run = stream_run(&fx);
    assert!(spawns(&fx).is_empty(), "a stream is no captured run");
    let m = shown(&line(&mut st, 10, run, "GPU 37%")).unwrap();
    assert_eq!(labels(&m.menu)[0], "GPU 37%");
    let m = shown(&line(&mut st, 20, run, "GPU 40%")).unwrap();
    assert_eq!(labels(&m.menu)[0], "GPU 40%");
    // still running at the next tick: not started twice
    let fx = st.on_event(Millis(2_000), Event::Deadline);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Stream { .. })), "{fx:?}");
    // a clean end is logged once and keeps the label; the next tick starts it again
    let fx = exited(&mut st, 2_500, run, Exit::Code(0), "", "");
    assert_eq!(logs(&fx), ["live item `GPU` (stream): ended; it starts again every 2000 ms"]);
    assert!(shown(&fx).is_none(), "the label stays");
    let fx = st.on_event(Millis(4_000), Event::Deadline);
    let again = stream_run(&fx);
    assert_ne!(again, run);
    // a failure follows the label rules: logged, the last good label kept
    let fx = exited(&mut st, 4_100, again, Exit::Code(1), "", "nvidia-smi: not found");
    assert_eq!(logs(&fx), ["live item `GPU` (stream): exited with 1: nvidia-smi: not found"]);
    // a line from an ended stream is dropped
    assert_eq!(line(&mut st, 4_200, again, "GPU 99%"), Vec::new());
}

#[test]
fn a_reload_and_exit_stop_the_stream_and_a_reload_starts_it_again() {
    let src = r#"item "GPU" { live { stream = "gpu-mon" } }"#;
    let (mut st, fx) = boot(src);
    let run = stream_run(&fx);
    let fx = reload(&mut st, 100, &format!("{src}\nitem \"Other\" {{ command = \"x\" }}"));
    assert!(fx.contains(&Effect::Kill(run)), "{fx:?}");
    let again = stream_run(&fx);
    assert!(st.shutdown().contains(&Effect::Kill(again)));
}

#[test]
fn streams_beyond_the_cap_wait_and_say_so_once() {
    let src = (0..=MAX_STREAMS).fold(String::new(), |mut s, i| {
        let _ = writeln!(s, "item \"S{i}\" {{ live {{ stream = \"s\" }} }}");
        s
    });
    let (mut st, fx) = boot(&src);
    let started = fx.iter().filter(|e| matches!(e, Effect::Stream { .. })).count();
    assert_eq!(started, MAX_STREAMS);
    assert_eq!(logs(&fx).iter().filter(|l| l.contains("streams are already running")).count(), 1);
    let fx = st.on_event(Millis(5_000), Event::Deadline);
    assert!(logs(&fx).iter().all(|l| !l.contains("streams are already running")), "said once");
}

const CPU: &str = r#"item "CPU" { live {
    update_label = "cpu"  refresh = "1s"
    chart { min = 0  max = 100  points = 10 }
    on output "alarm" { tray_icon = "dialog-warning" }
} }"#;

#[test]
fn a_chart_in_the_tray_is_the_icon_once_it_has_a_sample() {
    let (mut st, fx) = boot(CPU);
    assert_eq!(shown(&fx).unwrap().icon, Icon::Default, "no sample yet");
    let run = spawns(&fx)[0].0;
    let m = shown(&exited(&mut st, 10, run, Exit::Code(0), "37\n", "")).unwrap();
    let Icon::Image(img) = &m.icon else { panic!("{:?}", m.icon) };
    assert_eq!((img.width, img.height), (crate::chart::SIZE, crate::chart::SIZE));
    assert_eq!(labels(&m.menu)[0], "37", "the menu still shows the label");
    // a failure adds no sample, and the image stays
    let fx = st.on_event(Millis(1_000), Event::Deadline);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 1_010, run, Exit::Code(1), "", "boom");
    assert!(shown(&fx).is_none(), "nothing changed: {fx:?}");
    // an `on` block's icon (an alert) wins over the chart
    let fx = st.on_event(Millis(2_000), Event::Deadline);
    let run = spawns(&fx)[0].0;
    let m = shown(&exited(&mut st, 2_010, run, Exit::Code(0), "alarm\n", "")).unwrap();
    assert_eq!(m.icon, Icon::Theme("dialog-warning".into()));
}

#[test]
fn a_reload_that_keeps_the_item_keeps_its_samples() {
    let (mut st, fx) = boot(CPU);
    let run = spawns(&fx)[0].0;
    let before = shown(&exited(&mut st, 10, run, Exit::Code(0), "37\n", "")).unwrap();
    let fx = reload(&mut st, 100, &format!("{CPU}\nitem \"Other\" {{ command = \"x\" }}"));
    assert_eq!(shown(&fx).unwrap().icon, before.icon, "the chart survives the reload");
}

#[test]
fn a_chart_not_in_the_tray_leaves_the_icon_alone() {
    let (mut st, fx) = boot(
        r#"tray { icon = "cpu" }
           item "CPU" { live { update_label = "cpu" refresh = "1s" chart { in_tray = false } } }"#,
    );
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    assert_eq!(shown(&fx).unwrap().icon, Icon::Theme("cpu".into()));
}

#[test]
fn the_menu_shows_the_chart_under_its_item_unless_turned_off() {
    let (mut st, fx) = boot(r#"item "CPU" { live { update_label = "cpu" refresh = "1s" chart { } } }"#);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "CPU 37%\n", "");
    assert_eq!(labels(&shown(&fx).unwrap().menu), ["CPU 37%", "[chart 300x72]", "Exit"]);
    let (mut st, fx) =
        boot(r#"item "CPU" { live { update_label = "cpu" refresh = "1s" chart { in_menu = false style = "ring" } } }"#);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    let m = shown(&fx).unwrap();
    assert_eq!(labels(&m.menu), ["37", "Exit"]);
    assert!(matches!(m.icon, Icon::Image(_)), "still in the tray");
}

#[test]
fn the_label_can_be_text_above_or_below_the_chart_in_place_of_an_entry() {
    for (place, row) in [("above", "[CPU 37% / chart 300x72]"), ("below", "[chart 300x72 / CPU 37%]")] {
        let src =
            format!(r#"item "CPU" {{ live {{ update_label = "cpu" refresh = "1s" chart {{ label = "{place}" }} }} }}"#);
        let (mut st, fx) = boot(&src);
        let run = spawns(&fx)[0].0;
        let fx = exited(&mut st, 10, run, Exit::Code(0), "CPU 37%\n", "");
        assert_eq!(labels(&shown(&fx).unwrap().menu), [row, "Exit"], "{place}");
    }
}

#[test]
fn a_data_file_charts_its_newest_lines_and_labels_its_last() {
    let (mut st, fx) = boot(r#"item "Temp" { live { data_file = "temps.log" chart { points = 3 } } }"#);
    let watch = fx
        .iter()
        .find_map(|e| match e {
            Effect::ReadFile { watch, path, tail: true, .. } if path == "/cfg/temps.log" => Some(*watch),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no read from the end: {fx:?}"));
    // no polling: nothing runs
    assert_eq!(spawns(&fx), []);
    let fx = st.on_event(Millis(5), Event::FileRead { seq: 0, watch, result: Ok("10\n20\n\n30\n40 C\n".into()) });
    assert_eq!(labels(&shown(&fx).unwrap().menu), ["40 C", "[chart 300x72]", "Exit"]);
    // the window is the last 3 lines
    let samples: Vec<_> = st.instances[0].lives[0].samples.iter().cloned().collect();
    assert_eq!(samples, [vec![Some(20.0)], vec![Some(30.0)], vec![Some(40.0)]]);
    // the file grew: the window moves, it does not add the old lines again
    st.on_event(Millis(9), Event::FileRead { seq: 0, watch, result: Ok("20\n30\n40\n50\n".into()) });
    let samples: Vec<_> = st.instances[0].lives[0].samples.iter().cloned().collect();
    assert_eq!(samples, [vec![Some(30.0)], vec![Some(40.0)], vec![Some(50.0)]]);
}

#[test]
fn the_menu_chart_has_axes_from_its_scale_and_the_time_between_samples() {
    let (mut st, fx) = boot(
        r#"item "CPU" { live { update_label = "cpu" refresh = "1s" chart { points = 30 max = 100 y_label = "%" } } }"#,
    );
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    let axes = |fx: &[Effect]| {
        shown(fx)
            .unwrap()
            .menu
            .iter()
            .find_map(|n| if let MenuNode::Chart(row) = n { row.axes.clone() } else { None })
            .unwrap()
    };
    // one sample: the window is `points` times `refresh`
    let a = axes(&fx);
    assert_eq!(a.y, Some(("100".into(), "0".into())));
    assert_eq!(a.x, Some(("-30s".into(), "now".into())));
    assert_eq!(a.y_title.as_deref(), Some("%"));
    // then the time measured between samples
    let fx = st.on_event(Millis(2010), Event::Deadline);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 2020, run, Exit::Code(0), "40\n", "");
    assert_eq!(axes(&fx).x, Some(("-1m".into(), "now".into())));
}

#[test]
fn an_item_key_goes_to_its_entry_or_to_the_chart_row_that_stands_for_it() {
    let keys = |fx: &[Effect]| {
        shown(fx)
            .unwrap()
            .menu
            .iter()
            .filter_map(|n| match n {
                MenuNode::Action { label, key, .. } => Some((label.clone(), *key)),
                MenuNode::Chart(r) => Some(("chart".to_owned(), r.key)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (mut st, fx) =
        boot(r#"item "CPU" { command = ["top"] key = "c" live { update_label = "cpu" refresh = "1s" chart { } } }"#);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    assert_eq!(keys(&fx), [("37".into(), Some('c')), ("chart".into(), None), ("Exit".into(), None)]);
    let (mut st, fx) = boot(
        r#"item "CPU" { command = ["top"] key = "c" live { update_label = "cpu" refresh = "1s" chart { label = "above" } } }"#,
    );
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    assert_eq!(keys(&fx), [("chart".into(), Some('c')), ("Exit".into(), None)]);
}

#[test]
fn clicking_a_chart_runs_its_item_and_a_chart_of_an_item_without_a_command_does_nothing() {
    let chart_action = |fx: &[Effect]| {
        shown(fx).unwrap().menu.iter().find_map(|n| if let MenuNode::Chart(r) = n { Some(r.action) } else { None })
    };
    for place in ["entry", "above"] {
        let src = format!(
            r#"item "CPU" {{ command = ["top"] live {{ update_label = "cpu" refresh = "1s" chart {{ label = "{place}" }} }} }}"#
        );
        let (mut st, fx) = boot(&src);
        let run = spawns(&fx)[0].0;
        let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
        let action = chart_action(&fx).flatten().unwrap_or_else(|| panic!("{place}: the chart is not clickable"));
        let fx = st.on_event(Millis(20), Event::MenuActivated { instance: InstanceId(1), action });
        assert_eq!(spawns(&fx).len(), 1, "{place}: the click runs `top`");
    }
    let (mut st, fx) = boot(r#"item "CPU" { live { update_label = "cpu" refresh = "1s" chart { } } }"#);
    let run = spawns(&fx)[0].0;
    let fx = exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    assert_eq!(chart_action(&fx), Some(None));
}

/// The samples of the first live item, as the first series.
fn series(st: &State) -> Vec<Option<f64>> {
    st.instances[0].lives[0].samples.iter().map(|s| s[0]).collect()
}

#[test]
fn a_chart_with_its_own_clock_takes_the_newest_value_once_a_tick() {
    let (mut st, fx) = boot(r#"item "GPU" { live { stream = "gpu-mon" chart { sample = "250ms" points = 60 } } }"#);
    let run = stream_run(&fx);
    // the first value is a sample at once, and starts the clock
    let fx = line(&mut st, 10, run, "1");
    assert!(matches!(shown(&fx).unwrap().icon, Icon::Image(_)));
    assert_eq!(series(&st), [Some(1.0)]);
    assert_eq!(st.next_wakeup(), Some(Millis(260)));
    // between ticks only the label changes, and only the newest value counts
    line(&mut st, 20, run, "2");
    let fx = line(&mut st, 30, run, "3");
    assert_eq!(labels(&shown(&fx).unwrap().menu)[0], "3");
    assert_eq!(series(&st), [Some(1.0)]);
    let image = st.instances[0].lives[0].image.clone();
    let fx = st.on_event(Millis(260), Event::Deadline);
    assert_eq!(series(&st), [Some(1.0), Some(3.0)]);
    assert!(shown(&fx).is_some(), "the tick redraws");
    assert_ne!(st.instances[0].lives[0].image, image);
    // no new value: the tick repeats the last one, so the axis stays even
    st.on_event(Millis(510), Event::Deadline);
    assert_eq!(series(&st), [Some(1.0), Some(3.0), Some(3.0)]);
    assert_eq!(st.next_wakeup(), Some(Millis(760)));
    // late by less than a tick: the clock keeps its beat
    line(&mut st, 600, run, "4");
    st.on_event(Millis(800), Event::Deadline);
    assert_eq!(series(&st).len(), 4);
    assert_eq!(st.next_wakeup(), Some(Millis(1_010)));
    // after a long gap (sleep): one sample, then the clock starts again from now
    st.on_event(Millis(60_000), Event::Deadline);
    assert_eq!(series(&st), [Some(1.0), Some(3.0), Some(3.0), Some(4.0), Some(4.0)]);
    assert_eq!(st.next_wakeup(), Some(Millis(60_250)));
    // the window under the menu chart is `points` times `sample`
    let axes = st.instances[0].lives[0].menu_axes.clone().unwrap();
    assert_eq!(axes.x, Some(("-15s".into(), "now".into())));
}

#[test]
fn a_clocked_chart_keeps_its_last_value_through_a_failure_and_a_reload() {
    let src = r#"item "CPU" { live { update_label = "cpu" refresh = "1s" chart { sample = "500ms" } } }"#;
    let (mut st, fx) = boot(src);
    let run = spawns(&fx)[0].0;
    exited(&mut st, 10, run, Exit::Code(0), "37\n", "");
    // the next run fails: the clock goes on with the last good value
    let fx = st.on_event(Millis(1_000), Event::Deadline);
    let run = spawns(&fx)[0].0;
    exited(&mut st, 1_010, run, Exit::Code(1), "", "boom");
    st.on_event(Millis(1_510), Event::Deadline);
    assert_eq!(series(&st), [Some(37.0), Some(37.0), Some(37.0)]);
    // a reload that keeps the item keeps its samples and its clock
    reload(&mut st, 1_600, &format!("{src}\nitem \"Other\" {{ command = \"x\" }}"));
    assert_eq!(series(&st).len(), 3);
    assert_eq!(st.instances[0].lives[0].sample_due, Some(Millis(2_010)));
}

#[test]
fn a_data_file_with_its_own_clock_takes_only_its_newest_line() {
    let (mut st, fx) = boot(r#"item "Temp" { live { data_file = "temps.log" chart { sample = "1s" } } }"#);
    let watch = fx
        .iter()
        .find_map(|e| match e {
            Effect::ReadFile { watch, tail: true, .. } => Some(*watch),
            _ => None,
        })
        .unwrap();
    let fx = st.on_event(Millis(5), Event::FileRead { seq: 0, watch, result: Ok("10\n20\n30\n".into()) });
    assert_eq!(labels(&shown(&fx).unwrap().menu)[0], "30");
    assert_eq!(series(&st), [Some(30.0)]);
    st.on_event(Millis(9), Event::FileRead { seq: 0, watch, result: Ok("30\n40\n".into()) });
    st.on_event(Millis(1_005), Event::Deadline);
    assert_eq!(series(&st), [Some(30.0), Some(40.0)]);
}

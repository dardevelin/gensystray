// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Lowering tests: accepted configs, errors and warnings, and error positions.

use super::*;
use crate::model::{Command, Match, SeparatorStyle, Source};

mod accepts {
    use super::*;

    fn ok(src: &str) -> Config {
        let (c, d) = load(src);
        assert!(!d.has_errors(), "{}", d.render("t", src));
        c.unwrap()
    }

    fn errs(src: &str) -> Diagnostics {
        let (c, d) = load(src);
        assert!(c.is_none(), "expected errors");
        d
    }

    fn items(c: &Config) -> Vec<&str> {
        c.instances[0].sections.iter().flat_map(|s| s.items.iter().map(|i| i.name.as_str())).collect()
    }

    #[test]
    fn login_env_is_on_off_or_a_shell() {
        use crate::model::LoginEnv;
        let le = |src: &str| ok(src).instances[0].tray.login_env.clone();
        assert_eq!(le(r#"item "a" { command = "x" }"#), LoginEnv::UserShell, "on by default");
        assert_eq!(le(r#"tray { login_env = false } item "a" { command = "x" }"#), LoginEnv::Off);
        assert_eq!(le(r#"tray { login_env = true } item "a" { command = "x" }"#), LoginEnv::UserShell);
        assert_eq!(
            le(r#"tray { login_env = "/bin/bash" } item "a" { command = "x" }"#),
            LoginEnv::Shell("/bin/bash".into())
        );
        let d = errs(r#"tray { login_env = "bash" } item "a" { command = "x" }"#);
        assert!(d.render("t", "").contains("full shell path"));
    }

    #[test]
    fn update_check_is_on_unless_turned_off() {
        let uc = |src: &str| ok(src).instances.iter().map(|i| i.tray.update_check).collect::<Vec<_>>();
        assert_eq!(uc(r#"item "a" { command = "x" }"#), [true]);
        assert_eq!(uc(r#"tray { update_check = false } item "a" { command = "x" }"#), [false]);
        assert_eq!(
            uc(r#"tray { update_check = false } instance "a" { item "x" { command = "x" } }
                  instance "b" { tray { update_check = true } item "y" { command = "y" } }"#),
            [false, true]
        );
    }

    fn live(c: &Config) -> &crate::model::Live {
        c.instances[0]
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .find_map(|i| match &i.kind {
                ItemKind::Action { live: Some(l), .. } => Some(&**l),
                _ => None,
            })
            .expect("a live item")
    }

    #[test]
    fn a_stream_labels_by_itself_and_restarts_after_five_seconds_by_default() {
        let c = ok(r#"item "GPU" { live { stream = "nvidia-smi -l 1" } }"#);
        let l = live(&c);
        assert!(l.stream.is_some() && l.update_label.is_none());
        assert_eq!(l.refresh.ms(), 5_000);
        let c = ok(r#"item "GPU" { live { stream = "x" refresh = "30s" on output "hot" { label = "!" } } }"#);
        assert_eq!(live(&c).refresh.ms(), 30_000);
        let d = errs(r#"item "GPU" { live { stream = "x" update_label = "y" refresh = "1s" } }"#);
        assert!(d.render("t", "").contains("both `update_label` and `stream`"), "{}", d.render("t", ""));
    }

    #[test]
    fn a_chart_has_defaults_and_checks_its_values() {
        use crate::model::{ChartStyle, ColorScheme};
        let c = ok(r#"item "CPU" { live { update_label = "cpu" refresh = "1s" chart { } } }"#);
        let chart = live(&c).chart.clone().unwrap();
        assert_eq!(
            (chart.points, chart.style, chart.min, chart.max, chart.in_tray),
            (60, ChartStyle::Line, None, None, true)
        );
        assert_eq!(chart.colors, Vec::<[u8; 3]>::new());
        let c = ok(r##"item "Net" { live { stream = "net" chart {
            points = 120 style = "area" min = 0 max = 12.5 in_tray = false color = ["#ff0000", "#00Aa00"]
        } } }"##);
        let chart = live(&c).chart.clone().unwrap();
        assert_eq!(
            (chart.points, chart.style, chart.min, chart.max, chart.in_tray),
            (120, ChartStyle::Area, Some(0.0), Some(12.5), false)
        );
        assert_eq!(chart.colors, [[255, 0, 0], [0, 0xaa, 0]]);
        for (word, scheme) in [("native", ColorScheme::Native), ("palette", ColorScheme::Palette)] {
            let c = ok(&format!(
                r#"item "C" {{ live {{ update_label = "x" refresh = "1s" chart {{ color = "{word}" }} }} }}"#
            ));
            let chart = live(&c).chart.clone().unwrap();
            assert_eq!((chart.scheme, chart.colors.len()), (scheme, 0));
        }
        for (src, msg) in [
            (r#"item "C" { live { command = "x" refresh = "1s" chart { } } }"#, "has no label"),
            (
                r#"item "C" { live { update_label = "x" refresh = "1s" chart { style = "radar" } } }"#,
                "unknown chart style `radar`",
            ),
            (
                r#"item "C" { live { update_label = "x" refresh = "1s" chart { color = "red" } } }"#,
                "`red` is not a color",
            ),
            (
                r#"item "C" { live { update_label = "x" refresh = "1s" chart { min = 5 max = 5 } } }"#,
                "must be below `max`",
            ),
            (r#"item "C" { live { update_label = "x" refresh = "1s" chart { max = "lots" } } }"#, "expects a number"),
            (
                r#"item "A" { live { update_label = "x" refresh = "1s" chart { } } }
                   item "B" { live { update_label = "y" refresh = "1s" chart { } } }"#,
                "both draw a chart in the tray icon",
            ),
        ] {
            let d = errs(src);
            assert!(d.render("t", src).contains(msg), "{msg}: {}", d.render("t", src));
        }
        // the label by the chart; an item with a command stays clickable through its chart
        let c = ok(r#"item "C" { live { update_label = "x" refresh = "1s" chart { label = "below" } } }"#);
        assert_eq!(live(&c).chart.as_ref().unwrap().label, crate::model::ChartLabel::Below);
        ok(r#"item "C" { command = "top" live { update_label = "x" refresh = "1s" chart { label = "above" } } }"#);
        let d = errs(r#"item "C" { live { update_label = "x" refresh = "1s" chart { label = "left" } } }"#);
        assert!(d.render("t", "").contains("unknown chart `label` `left`"));
        // a second chart kept out of the tray is fine, and `points` is clamped with a warning
        let src = r#"item "A" { live { update_label = "x" refresh = "1s" chart { points = 5000 } } }
                     item "B" { live { update_label = "y" refresh = "1s" chart { in_tray = false } } }"#;
        let (c, d) = load(src);
        assert_eq!(live(&c.unwrap()).chart.as_ref().unwrap().points, 1_000);
        assert!(d.render("t", src).contains("outside 2..1000"));
    }

    #[test]
    fn a_chart_may_have_its_own_clock() {
        let c = ok(r#"item "C" { live { update_label = "x" refresh = "1s" chart { } } }"#);
        assert_eq!(live(&c).chart.as_ref().unwrap().sample, None);
        let c = ok(r#"item "C" { live { stream = "x" chart { sample = "250ms" } } }"#);
        assert_eq!(live(&c).chart.as_ref().unwrap().sample.map(crate::model::Interval::ms), Some(250));
        // clamped like `refresh`, with a warning
        let src = r#"item "C" { live { stream = "x" chart { sample = "10ms" } } }"#;
        let (c, d) = load(src);
        assert_eq!(live(&c.unwrap()).chart.as_ref().unwrap().sample.map(crate::model::Interval::ms), Some(100));
        assert!(d.render("t", src).contains("outside 100ms..24h"), "{}", d.render("t", src));
        let src = r#"item "C" { live { stream = "x" chart { sample = "fast" } } }"#;
        assert!(errs(src).render("t", src).contains("invalid duration `fast`"));
    }

    #[test]
    fn show_and_rest_set_a_long_list_and_limit_still_works_with_a_warning() {
        use crate::model::Rest;
        let list = |src: &str| {
            let (c, d) = load(src);
            let c = c.unwrap_or_else(|| panic!("{}", d.render("t", src)));
            let p = c.instances[0].sections.iter().flat_map(|s| &s.populates).next().cloned().unwrap();
            (p.show.map(std::num::NonZeroU32::get), p.rest, d.render("t", src))
        };
        let (show, rest, msgs) = list(r#"section "D" { populate { pattern = "~/d/*" } }"#);
        assert_eq!((show, rest, msgs.as_str()), (None, Rest::More, ""));
        let (show, rest, _) = list(r#"section "D" { populate { pattern = "~/d/*" show = 5 } }"#);
        assert_eq!((show, rest), (Some(5), Rest::More));
        let (show, rest, _) = list(r#"section "D" { populate { pattern = "~/d/*" show = 5 rest = "hide" } }"#);
        assert_eq!((show, rest), (Some(5), Rest::Hide));
        let (show, _, msgs) = list(r#"section "D" { populate { pattern = "~/d/*" show = "all" rest = "hide" } }"#);
        assert_eq!(show, None);
        assert!(msgs.contains("`rest` does nothing"), "{msgs}");
        let (show, _, msgs) = list(r#"section "D" { populate { pattern = "~/d/*" limit = 7 } }"#);
        assert_eq!(show, Some(7));
        assert!(msgs.contains("`limit` is now called `show`") && msgs.contains("show = 7"), "{msgs}");
        for (src, msg) in [
            (r#"section "D" { populate { pattern = "~/d/*" show = 0 } }"#, "must be a positive number"),
            (r#"section "D" { populate { pattern = "~/d/*" show = 3 rest = "scroll" } }"#, "unknown `rest` `scroll`"),
        ] {
            let d = errs(src);
            assert!(d.render("t", src).contains(msg), "{}", d.render("t", src));
        }
    }

    #[test]
    fn open_config_is_off_on_or_a_label() {
        let oc = |src: &str| ok(src).instances[0].tray.open_config.clone();
        assert_eq!(oc(r#"item "a" { command = "x" }"#), None, "off by default");
        assert_eq!(oc(r#"tray { open_config = true } item "a" { command = "x" }"#).as_deref(), Some("Open config"));
        assert_eq!(
            oc(r#"tray { open_config = "Edit config" } item "a" { command = "x" }"#).as_deref(),
            Some("Edit config")
        );
        assert_eq!(oc(r#"tray { open_config = false } item "a" { command = "x" }"#), None);
        // an instance can turn off what the shared tray turned on
        let c =
            ok(r#"tray { open_config = true } instance "a" { tray { open_config = false } item "x" { command = "x" } }
            instance "b" { item "y" { command = "y" } }"#);
        assert_eq!(
            c.instances.iter().map(|i| i.tray.open_config.as_deref()).collect::<Vec<_>>(),
            [None, Some("Open config")]
        );
        for bad in [r#"open_config = """#, "open_config = maybe"] {
            let src = format!(r#"tray {{ {bad} }} item "a" {{ command = "x" }}"#);
            assert!(errs(&src).render("t", &src).contains("`open_config` expects"), "{bad}");
        }
    }

    #[test]
    fn orders_items_and_sections_like_v2() {
        let c = ok(r#"
            tray { icon = "x" }
            section "Late" { item "s" { command = "a" } }
            item "c" { command = "a" }
            item "b" { command = "a" order = 2 }
            item "a" { command = "a" order = 1 }
            section "Early" { order = 1 item "e" { command = "a" } }
        "#);
        let labels: Vec<Option<&str>> = c.instances[0].sections.iter().map(|s| s.label.as_deref()).collect();
        assert_eq!(labels, [Some("Early"), None, Some("Late")]);
        assert_eq!(items(&c), ["e", "a", "b", "c", "s"]);
    }

    #[test]
    fn named_sections_keep_declaration_order_unless_sorted() {
        let c = ok(
            r#"section "S" { item "b" { command = "x" } item "--" { separator = true } item "a" { command = "x" } }"#,
        );
        assert_eq!(items(&c), ["b", "--", "a"]);
        let c = ok(r#"section "S" { sort = "name" item "b" { command = "x" } item "a" { command = "x" } }"#);
        assert_eq!(items(&c), ["a", "b"]);
    }

    #[test]
    fn parses_live_with_on_blocks() {
        let c = ok(r#"item "Svc" { live {
            refresh = "5s"
            update_label = ["sh", "-c", "exit 0"]
            on exit 0 { label = "UP" command = ["notify-send", "up"] }
            on output "fail" { label = "DOWN" }
        } }"#);
        let ItemKind::Action { live: Some(l), .. } = &c.instances[0].sections[0].items[0].kind else { panic!() };
        assert_eq!(l.refresh.ms(), 5000);
        assert_eq!(l.on.len(), 2);
        assert_eq!(l.on[0].matcher, Match::Exit(0));
        assert_eq!(l.on[1].matcher, Match::Output("fail".into()));
        assert_eq!(l.signal, "svc");
    }

    #[test]
    fn accepts_unquoted_duration() {
        let c = ok(r#"item "c" { live { refresh = 2s update_label = "date" } }"#);
        let ItemKind::Action { live: Some(l), .. } = &c.instances[0].sections[0].items[0].kind else { panic!() };
        assert_eq!(l.refresh.ms(), 2000);
    }

    #[test]
    fn missing_refresh_is_an_error() {
        let d = errs(r#"item "c" { live { update_label = "date" } }"#);
        assert!(d.iter().any(|x| x.message.contains("refresh")));
    }

    #[test]
    fn an_item_key_is_one_letter_or_digit_and_two_items_cannot_share_one() {
        let c = ok(r#"item "A" { command = "a"  key = "D" }
                     item "B" { command = "b"  key = "7" }
                     item "C" { command = "c" }"#);
        let keys: Vec<Option<char>> = c.instances[0].sections[0]
            .items
            .iter()
            .map(|i| match &i.kind {
                ItemKind::Action { key, .. } => *key,
                _ => None,
            })
            .collect();
        assert_eq!(keys, [Some('d'), Some('7'), None]);
        for bad in ["", "dd", "?", "é"] {
            let (c, d) = load(&format!(r#"item "A" {{ command = "a"  key = "{bad}" }}"#));
            assert!(c.is_some() && !d.has_errors(), "{bad}: a warning, not an error");
            assert!(d.iter().any(|w| w.message.contains("is not one letter or digit")), "{bad}");
        }
        let (_, d) = load(r#"item "A" { command = "a"  key = "x" }  item "B" { command = "b"  key = "x" }"#);
        let w = d.iter().find(|w| w.message.contains("both have key")).expect("a warning for the shared key");
        assert_eq!(w.help.as_deref(), Some("the key runs `A`; give `B` another key"));
    }

    #[test]
    fn unknown_key_warns_with_suggestion() {
        let (_, d) = load(r#"tray { icno = "x" }"#);
        let w = d.iter().next().unwrap();
        assert_eq!(w.help.as_deref(), Some("did you mean `icon`?"));
    }

    #[test]
    fn shebang_interpreter_is_split() {
        let c = ok("item \"s\" { command = <<EOD\n#!/usr/bin/env python3\nprint(1)\nEOD\n}");
        let ItemKind::Action { commands, .. } = &c.instances[0].sections[0].items[0].kind else { panic!() };
        assert_eq!(
            commands[0],
            Command::Script { interpreter: vec!["/usr/bin/env".into(), "python3".into()], body: "print(1)".into() }
        );
    }

    #[test]
    fn placeholders_without_a_value_are_errors() {
        let d = errs(r#"item "s" { command = "echo {filepath}" }"#);
        assert!(d.iter().any(|e| e.message.contains("`{filepath}` has no value here")), "{d:?}");
        let d = errs(r#"item "s" { live { update_label = "x" on exit 3 { label = "e {value}" } } }"#);
        assert!(d.iter().any(|e| e.message.contains("`{value}` has no value here")), "{d:?}");
    }

    #[test]
    fn misspelt_placeholders_warn_and_awk_stays_quiet() {
        let (c, d) = load(
            r#"section "N" { populate { pattern = "~/n/*" item { label = "{dirname}" command = ["awk", "{print $1}", "{filepath}"] } } }"#,
        );
        assert!(c.is_some());
        let w: Vec<String> = d.iter().map(|x| format!("{} {:?}", x.message, x.help)).collect();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("{dirname}") && w[0].contains("{dir}"), "{w:?}");
    }

    #[test]
    fn populate_command_is_spliced() {
        let c = ok(r#"section "N" { populate { from = "glob" pattern = "~/n/*.md" watch = true
            item { label = "{filename}"; command = "xdg-open {filepath}" } }
            on watch-create { command = "notify-send 'New' '{filename}'" } }"#);
        let sec = &c.instances[0].sections[1];
        let Some(Command::Shell(t)) = &sec.populates[0].command else { panic!() };
        assert!(t.has_vars());
        assert_eq!(sec.on_watch.len(), 1);
    }

    #[test]
    fn v2_depth_on_a_file_pattern_searches_subfolders() {
        let pat = |src: &str| {
            let c = ok(src);
            let Source::Glob(g) = &c.instances[0].sections[1].populates[0].source else { panic!() };
            (g.pattern.clone(), g.depth)
        };
        assert_eq!(pat(r#"section "N" { populate { pattern = "~/n/*.md" depth = 2 } }"#), ("~/n/**/*.md".into(), 2));
        assert_eq!(pat(r#"section "N" { populate { pattern = "~/n/*.md" depth = 0 } }"#), ("~/n/*.md".into(), 0));
        assert_eq!(pat(r#"section "N" { populate { pattern = "~/n/*.md" } }"#).0, "~/n/*.md");
        assert_eq!(pat(r#"section "N" { populate { pattern = "~/s/*/.git/HEAD" depth = 3 } }"#).0, "~/s/*/.git/HEAD");
        assert_eq!(pat(r#"section "N" { populate { pattern = "~/n/**/*.md" depth = 3 } }"#).0, "~/n/**/*.md");
    }

    #[test]
    fn accepts_placeholder_in_command_substitution() {
        ok(
            r#"section "N" { on emit "x" { command = "echo $(cat {value})" } item "i" { command = "c" emit { signal = "x" } } }"#,
        );
    }

    #[test]
    fn rejects_placeholder_after_backslash_in_double_quotes() {
        let d = errs(r#"section "N" { on emit "x" { command = "echo \"v\\{value}\"" } }"#);
        assert!(d.iter().any(|x| x.help.as_deref().is_some_and(|h| h.contains("$GST_VALUE"))), "{d:?}");
    }

    #[test]
    fn multi_instance_and_duplicates() {
        let c = ok(r#"instance "a" { tray { icon = "x" } } instance "b" { tray { icon = "y" } }"#);
        assert_eq!(c.instances.len(), 2);
        assert!(c.multi);
        errs(r#"instance "a" {} instance "a" {}"#);
    }

    #[test]
    fn rejects_emit_cycle() {
        let d = errs(
            r#"
            item "go" { command = "x" emit { signal = "a" } }
            section "S" {
                on emit "a" { emit { signal = "b" } }
                on emit "b" { emit { signal = "a" } }
            }"#,
        );
        assert!(d.iter().any(|x| x.message.contains("emit cycle")));
    }

    #[test]
    fn global_signals_link_instances() {
        let src = r#"
            instance "a" { item "x" { command = "y" emit { signal = "global.done" } } }
            instance "b" { section "S" { on emit "global.done" { command = "z" } } }"#;
        let (_, d) = load(src);
        assert!(!d.iter().any(|x| x.message.contains("nothing emits")), "{}", d.render("t", src));
    }

    #[test]
    fn separator_styles() {
        let c = ok(
            r#"item "a" { separator = true } item "b" { separator = "top" } item "c" { separator = "both" show_label = false }"#,
        );
        let kinds: Vec<_> = c.instances[0].sections[0].items.iter().map(|i| i.kind.clone()).collect();
        assert_eq!(kinds[0], ItemKind::Separator { style: SeparatorStyle::Plain, show_label: false });
        assert_eq!(kinds[1], ItemKind::Separator { style: SeparatorStyle::Top, show_label: true });
        assert_eq!(kinds[2], ItemKind::Separator { style: SeparatorStyle::Both, show_label: false });
    }

    #[test]
    fn sanitizes_signal_like_v2() {
        assert_eq!(sanitize_signal("My Clock-2!"), "my_clock_2");
        assert_eq!(sanitize_signal("__"), "unnamed");
        // an item label is no explicit name: v2 turned `global.CPU` into `global_cpu`
        assert_eq!(sanitize_signal("global.CPU"), "global_cpu");
        assert_eq!(explicit_signal("global.My CPU"), "global.my_cpu");
    }

    #[test]
    fn non_string_argv_is_an_error() {
        errs(r#"item "x" { command = ["sleep", { a = 1 }] }"#);
    }

    #[test]
    fn every_example_config_loads() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "cfg") {
                let src = std::fs::read_to_string(&p).unwrap();
                let (c, d) = load(&src);
                assert!(c.is_some(), "{}:\n{}", p.display(), d.render(&p.display().to_string(), &src));
                n += 1;
            }
        }
        assert!(n >= 10);
    }
}

mod positions {
    use super::*;

    fn first_error_line(src: &str) -> (usize, String) {
        let (_, d) = load(src);
        let e = d.iter().find(|e| e.severity == crate::Severity::Error).expect("an error");
        let line = src[..e.span.start as usize].matches('\n').count() + 1;
        (line, e.message.clone())
    }

    #[test]
    fn unterminated_string_points_at_its_quote() {
        let src = "item \"a\" { command = \"x\" }\nitem \"b\" { command = \"oops }\nitem \"c\" { command = \"y\" }\n";
        assert_eq!(first_error_line(src).0, 2, "{:?}", first_error_line(src));
    }

    #[test]
    fn unclosed_item_is_blamed_not_its_section() {
        let src = "section \"S\" {\n  item \"a\" { command = \"x\"\n  item \"b\" { command = \"y\" }\n}\n";
        let (line, msg) = first_error_line(src);
        assert_eq!(line, 2, "{msg}");
    }
}

/// One test per config-side barrier in docs/rewrite/ux-fixes.md.
mod barriers {
    use super::*;
    use crate::Severity;

    fn messages(src: &str) -> Vec<(Severity, String)> {
        let (_, d) = load(src);
        d.iter().map(|e| (e.severity, e.message.clone())).collect()
    }

    fn has(src: &str, sev: Severity, needle: &str) -> bool {
        messages(src).iter().any(|(s, m)| *s == sev && m.contains(needle))
    }

    #[test]
    fn barrier_5_two_items_driving_the_tray_icon_warn() {
        let src = r#"item "A" { live { refresh = "1m" update_tray_icon = "a" } }
                     item "B" { live { refresh = "1m" update_tray_icon = "b" } }"#;
        assert!(has(src, Severity::Warning, "both set the tray icon"), "{:?}", messages(src));
    }

    #[test]
    fn barrier_11_a_command_must_be_a_string_or_an_array() {
        assert!(has(r#"item "A" { command = 42 }"#, Severity::Error, "must be a string or an array"));
        assert!(has(r#"item "A" { command = true }"#, Severity::Error, "must be a string or an array"));
    }

    #[test]
    fn barrier_11_an_item_that_does_nothing_warns() {
        assert!(has(r#"item "A" { }"#, Severity::Warning, "it does nothing when clicked"));
    }

    #[test]
    fn barrier_11_every_live_error_is_reported_in_one_pass() {
        let errors: Vec<String> = messages(r#"item "A" { live { timeout = "soon" } }"#)
            .into_iter()
            .filter(|(s, _)| *s == Severity::Error)
            .map(|(_, m)| m)
            .collect();
        assert!(errors.len() >= 3, "missing refresh, bad timeout and nothing to run, together: {errors:?}");
    }

    #[test]
    fn barrier_12_sorting_keeps_separators_in_place_and_numbers_by_value() {
        let (c, _) = load(
            r#"section "S" { sort = "name"
                item "b10" { command = "x" } item "b2" { command = "x" }
                item "---" { separator = true }
                item "a" { command = "x" } }"#,
        );
        let names: Vec<String> = c.unwrap().instances[0]
            .sections
            .iter()
            .filter(|s| s.label.as_deref() == Some("S"))
            .flat_map(|s| s.items.iter().map(|i| i.name.clone()))
            .collect();
        assert_eq!(names, ["b2", "b10", "---", "a"]);
    }

    #[test]
    fn barrier_13_top_level_items_and_tray_are_shared_by_every_instance() {
        let (c, d) = load(
            r#"tray { tooltip = "shared" }
               item "Common" { command = "c" }
               instance "work" { tray { tooltip = "Work" } item "VPN" { command = "v" } }
               instance "home" { item "Music" { command = "m" } }"#,
        );
        assert!(!d.has_errors(), "{}", d.render("t", ""));
        let c = c.unwrap();
        let names = |i: usize| -> Vec<String> {
            c.instances[i].sections.iter().flat_map(|s| s.items.iter().map(|it| it.name.clone())).collect()
        };
        assert_eq!(names(0), ["VPN", "Common"]);
        assert_eq!(names(1), ["Music", "Common"]);
        assert_eq!(c.instances[0].tray.tooltip.as_deref(), Some("Work"), "the instance wins");
        assert_eq!(c.instances[1].tray.tooltip.as_deref(), Some("shared"));
    }
}

/// Seventh review, finding 11: a command with a placeholder runs under /bin/sh, where v2 used
/// `$SHELL`, so bash syntax in it gets a warning.
#[test]
fn bash_syntax_in_a_placeholder_command_is_warned_about() {
    let cfg = r#"
tray { icon = "gensystray" }
section "Logs" {
    populate { pattern = "/var/log/*.log" item { command = "[[ {filename} == *.log ]] && tail -f {filepath}" in_terminal = true } }
    item "plain" { command = "[[ -f /etc/hosts ]] && echo ok" }
}
"#;
    let (c, d) = load(cfg);
    assert!(c.is_some(), "{}", d.render("t", cfg));
    let warned: Vec<&str> = d.iter().filter(|x| x.message.contains("/bin/sh")).map(|x| x.message.as_str()).collect();
    // the command without a placeholder runs under $SHELL, as in v2: no warning
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].contains("[[ ... ]]"), "{warned:?}");
}

mod requests {
    use super::*;
    use crate::model::{ItemKind, Live, Method, Request};

    fn live(src: &str) -> Live {
        let (c, d) = load(src);
        assert!(!d.has_errors(), "{}", d.render("t", src));
        match &c.unwrap().instances[0].sections[0].items[0].kind {
            ItemKind::Action { live: Some(l), .. } => (**l).clone(),
            other => panic!("{other:?}"),
        }
    }

    fn request(src: &str) -> Request {
        match live(src).update_label {
            Some(Command::Request(r)) => *r,
            other => panic!("{other:?}"),
        }
    }

    fn message(src: &str) -> String {
        let (_, d) = load(src);
        assert!(d.has_errors(), "expected an error: {src}");
        d.render("t", src)
    }

    #[test]
    fn a_request_is_the_label_command() {
        let r = request(
            r#"item "Stars" { live { refresh = "5m" request {
                url = "https://api.github.com/repos/o/r"
                headers { Accept = "application/json"  Authorization = "Bearer ${GITHUB_TOKEN}" }
                select { stars = "stargazers_count"  owner = "owner.login" }
                label = "★ {stars} by {owner}"
            } } }"#,
        );
        assert_eq!(r.url, "https://api.github.com/repos/o/r");
        assert_eq!(r.method, Method::Get);
        assert_eq!(r.headers[1], ("Authorization".into(), "Bearer ${GITHUB_TOKEN}".into()));
        assert_eq!(r.select, [("stars".into(), "stargazers_count".into()), ("owner".into(), "owner.login".into())]);
        assert_eq!(r.label.as_deref(), Some("★ {stars} by {owner}"));
        let post = request(
            r#"item "P" { live { refresh = "1m" request { url = "http://localhost:8080/q" method = "post" body = "{\"a\":1}" } } }"#,
        );
        assert_eq!((post.method, post.body.as_deref()), (Method::Post, Some(r#"{"a":1}"#)));
    }

    #[test]
    fn a_lua_script_is_the_label_command() {
        let l = live("item \"L\" { live { refresh = \"30s\" lua = <<EOF\nreturn \"hi\"\nEOF\n } }");
        assert_eq!(l.update_label, Some(Command::Lua { script: "return \"hi\"".into() }));
    }

    #[test]
    fn a_request_or_a_script_runs_at_most_once_a_second() {
        let src = r#"item "S" { live { refresh = "200ms" request { url = "https://x.example/" } } }"#;
        assert_eq!(live(src).refresh.ms(), 1_000);
        assert!(load(src).1.render("t", src).contains("at most once a second"));
    }

    #[test]
    fn a_request_is_checked_at_load() {
        let item = |body: &str| format!(r#"item "R" {{ live {{ refresh = "1m" request {{ {body} }} }} }}"#);
        for (body, says) in [
            (r#"method = "GET""#, "needs `url`"),
            (r#"url = "http://example.com/""#, "only for this machine"),
            (r#"url = "https://user:pw@example.com/""#, "user name or password"),
            (r#"url = "http://localhost@evil.example/""#, "user name or password"),
            (r#"url = "ftp://example.com/""#, "only https:// is allowed"),
            (r#"url = "https://127.1/""#, "four numbers"),
            (r#"url = "https://app.localhost/""#, "write localhost"),
            (r#"url = "https://x.example/${A-B}""#, "not an environment variable name"),
            (r#"url = "https://x.example/" method = "TRACE""#, "unknown method"),
            (r#"url = "https://x.example/" body = "x""#, "sends no body"),
            (r#"url = "https://x.example/" headers { "Bad Name" = "x" }"#, "not a header name"),
            (r#"url = "https://x.example/" headers { Host = "evil.example" }"#, "sets `Host` itself"),
            (r#"url = "https://x.example/" select { "1x" = "a" }"#, "is not a name"),
            (r#"url = "https://x.example/" select { a = "b..c" }"#, "is not a path"),
            (r#"url = "https://x.example/" select { a = "b" c = "d" }"#, "has no `label`"),
            (r#"url = "https://x.example/" select { a = "b" } label = "{a} {zzz}""#, "`{zzz}` is not selected"),
        ] {
            let src = item(body);
            let m = message(&src);
            assert!(m.contains(says), "{body}: {m}");
        }
        // an http URL to another machine cannot hide in a variable
        assert!(message(&item(r#"url = "http://${HOST}/""#)).contains("only for this machine"));
        // but https may name its host in one: it is checked again when it is sent
        request(&item(r#"url = "https://${HOST}/v1""#));
    }

    #[test]
    fn a_request_and_another_label_source_cannot_share_an_item() {
        let m = message(
            r#"item "R" { live { refresh = "1m" update_label = "date" request { url = "https://x.example/" } } }"#,
        );
        assert!(m.contains("both `update_label` and `request`"), "{m}");
        let m = message(
            "item \"R\" { live { refresh = \"1m\" lua = \"return 1\" request { url = \"https://x.example/\" } } }",
        );
        assert!(m.contains("both `request` and `lua`"), "{m}");
    }

    #[test]
    fn a_request_feeds_a_chart() {
        let l = live(
            r#"item "T" { live { refresh = "1m" request { url = "https://x.example/t" select { t = "temp" } } chart { } } }"#,
        );
        assert!(l.chart.is_some());
    }
}

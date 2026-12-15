// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Linux tray smoke test: shows one tray with a small menu and prints every click it receives.
//!
//! ```text
//! linux_tray_demo sni                    # StatusNotifierItem (needs a StatusNotifierWatcher)
//! linux_tray_demo xembed [helper-path]   # XEmbed through gensystray-xembed (needs an X tray)
//! ```
//! `DEMO_TICK=1` changes a label every second (in-place label updates). `DEMO_ICON=<path|name>` sets
//! the icon. Prints `ready`, then `click <instance> <generation> <idx>` per click.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::Duration;

    use gensystray_core::{ActionId, Event, Icon, InstanceId, MenuNode, TrayModel};
    use gensystray_platform::Input;
    use gensystray_platform::tray::Tray;
    use gensystray_platform::tray::sni::{SniTray, host_available};
    use gensystray_platform::tray::xembed::{XembedTray, find_helper};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let (tx, rx) = channel();
    let mut tray: Box<dyn Tray> = match args.first().map(String::as_str) {
        Some("sni") => {
            println!("host_available={}", host_available());
            Box::new(SniTray::new(tx))
        }
        Some("xembed") => {
            let Some(helper) = args.get(1).map(std::path::PathBuf::from).or_else(find_helper) else {
                eprintln!("gensystray-xembed not found");
                return std::process::ExitCode::FAILURE;
            };
            println!("helper={}", helper.display());
            Box::new(XembedTray::new(tx, helper))
        }
        _ => {
            eprintln!("usage: linux_tray_demo sni | xembed [helper]");
            return std::process::ExitCode::FAILURE;
        }
    };
    let icon =
        std::env::var("DEMO_ICON").map_or(Icon::Theme("utilities-terminal".into()), |s| Icon::resolve(&s, None, None));
    let act =
        |label: &str, idx| MenuNode::Action { label: label.into(), action: ActionId { generation: 1, idx }, key: None };
    let model = |tick: u32| TrayModel {
        id: "gensystray-demo".into(),
        title: "gensystray demo".into(),
        icon: icon.clone(),
        tooltip: Some(format!("demo tooltip {tick}")),
        bar_text: Some(format!("{tick}")),
        menu: vec![
            MenuNode::Label("Header_with_underscore".into()),
            act("First action", 0),
            act(&format!("Live {tick}"), 1),
            MenuNode::Separator,
            MenuNode::Submenu { label: "More".into(), children: vec![act("Nested action", 2)] },
        ],
    };
    let instance = InstanceId(0);
    tray.show(instance, Arc::new(model(0)));
    println!("ready");
    let _ = std::io::stdout().flush();
    let tick_every = std::env::var_os("DEMO_TICK").map(|_| Duration::from_secs(1));
    let mut tick = 0;
    loop {
        let got = match tick_every {
            Some(d) => rx.recv_timeout(d),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match got {
            Ok(Input::Core(Event::MenuActivated { instance, action })) => {
                println!("click {} {} {}", instance.0, action.generation, action.idx);
                let _ = std::io::stdout().flush();
            }
            Ok(other) => println!("input {other:?}"),
            Err(RecvTimeoutError::Timeout) => {
                tick += 1;
                tray.show(instance, Arc::new(model(tick)));
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    tray.remove(instance);
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("linux_tray_demo: Linux only");
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Manual test of the macOS tray backend.
//!
//! `cargo run -p gensystray-platform --example macos_demo [-- /path/to/icon.png]`
//!
//! Shows a menu with a clock label that changes every second (also while the menu is open), a
//! submenu, separators, a disabled label, an action that changes the menu structure, and Exit.
//!
//! With `--selftest` (no user needed): after 2 s it opens the menu and prints the first item's title
//! and the run-loop mode once a second. Expected: the clock changes in `NSEventTrackingRunLoopMode`;
//! after "Add extra item" (tick 2) the open menu keeps its structure; the reopened menu has the extra
//! item ("PASS"); then Exit and exit code 0. Other apps taking focus can close the menu early.

#[cfg(target_os = "macos")]
fn main() {
    demo::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macos_demo: this example runs on macOS only");
}

#[cfg(target_os = "macos")]
mod demo {
    use std::sync::Arc;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use gensystray_core::{ActionId, Event, Icon, InstanceId, MenuNode, TrayModel};
    use gensystray_platform::Input;
    use gensystray_platform::tray::{Tray, macos};

    const HELLO: u32 = 0;
    const TOGGLE: u32 = 1;
    const NESTED: u32 = 2;
    const EXIT: u32 = 3;
    const EXTRA: u32 = 4;

    fn action(label: &str, idx: u32) -> MenuNode {
        MenuNode::Action { label: label.to_owned(), action: ActionId { generation: 1, idx }, key: None }
    }

    fn clock() -> String {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        format!("UTC {:02}:{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60)
    }

    fn model(icon: &Icon, extra: bool) -> Arc<TrayModel> {
        let time = clock();
        let mut menu = vec![
            MenuNode::Label(time.clone()),
            MenuNode::Separator,
            action("Say hello", HELLO),
            action(if extra { "Remove extra item" } else { "Add extra item" }, TOGGLE),
        ];
        if extra {
            menu.push(action("Extra item", EXTRA));
        }
        menu.extend([
            MenuNode::Submenu {
                label: "More".into(),
                children: vec![
                    MenuNode::Label(format!("also {time}")),
                    MenuNode::Separator,
                    action("Nested action", NESTED),
                ],
            },
            MenuNode::Label("A disabled label".into()),
            MenuNode::Separator,
            action("Exit", EXIT),
        ]);
        Arc::new(TrayModel {
            id: "gensystray-demo".into(),
            title: "gensystray demo".into(),
            icon: icon.clone(),
            tooltip: Some(format!("gensystray demo, {time}")),
            bar_text: Some(time.clone()),
            menu,
        })
    }

    pub(super) fn main() {
        let mut args = std::env::args().skip(1).peekable();
        if args.peek().is_some_and(|a| "--selftest" == a) {
            args.next();
            crate::selftest::install();
        }
        let icon = args.next().map_or_else(|| Icon::Theme("clock".into()), Icon::File);
        let (clicks, inputs) = channel();
        macos::run(clicks, move |mut tray: Box<dyn Tray + Send>| {
            let instance = InstanceId(0);
            let mut extra = false;
            loop {
                tray.show(instance, model(&icon, extra));
                match inputs.recv_timeout(Duration::from_secs(1)) {
                    Ok(Input::Core(Event::MenuActivated { action, .. })) => {
                        eprintln!("macos_demo: clicked {action:?}");
                        match action.idx {
                            EXIT => break,
                            TOGGLE => extra = !extra,
                            _ => {}
                        }
                    }
                    Ok(other) => eprintln!("macos_demo: input {other:?}"),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            tray.remove(instance);
            eprintln!("macos_demo: core returned");
        });
    }
}

/// Opens the menu from inside the process and checks that updates arrive while it tracks.
#[cfg(target_os = "macos")]
mod selftest {
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSButton, NSMenu, NSMenuDidBeginTrackingNotification, NSView};
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};

    thread_local! {
        static MENU: RefCell<Option<Retained<NSMenu>>> = const { RefCell::new(None) };
        static TICKS: Cell<u32> = const { Cell::new(0) };
    }

    /// Call on the main thread before `macos::run`.
    #[expect(unsafe_code, reason = "block-based NSNotificationCenter and NSTimer APIs")]
    pub(super) fn install() {
        let center = NSNotificationCenter::defaultCenter();
        let on_track = RcBlock::new(|n: NonNull<NSNotification>| {
            // SAFETY: the notification center passes a valid notification for the block's duration.
            let note = unsafe { n.as_ref() };
            let menu = note.object().and_then(|o| o.downcast::<NSMenu>().ok());
            MENU.with_borrow_mut(|m| {
                if m.is_none() {
                    *m = menu;
                }
            });
        });
        // SAFETY: the name is an AppKit constant; queue `None` delivers on the posting (main) thread;
        // the block captures nothing, so it is sendable.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSMenuDidBeginTrackingNotification),
                None,
                None,
                &on_track,
            )
        };
        std::mem::forget(observer); // observe for the life of the process

        after(2.0, open_menu);

        let tick = RcBlock::new(|t: NonNull<NSTimer>| {
            // SAFETY: the run loop passes the firing timer, valid for the block's duration.
            on_tick(unsafe { t.as_ref() });
        });
        // SAFETY: as above; NSRunLoopCommonModes is a Foundation constant, and the main run loop
        // retains the timer.
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(1.0, true, &tick);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }

    /// Clicks the status item button; this returns only when the menu closes.
    #[expect(unsafe_code, reason = "performClick: takes an untyped sender")]
    fn open_menu() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // the button sits inside the status bar window's content view
        let button = NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .filter_map(|w| w.contentView())
            .find_map(|v| find_button(&v));
        let Some(button) = button else {
            eprintln!("selftest: FAIL no status item button");
            std::process::exit(2);
        };
        eprintln!("selftest: opening the menu");
        // SAFETY: `performClick:` accepts a nil sender.
        unsafe { button.performClick(None) };
        eprintln!("selftest: menu closed");
    }

    fn find_button(view: &NSView) -> Option<Retained<NSButton>> {
        view.subviews().iter().find_map(|v| match v.downcast::<NSButton>() {
            Ok(button) => Some(button),
            Err(v) => find_button(&v),
        })
    }

    /// Phase 1 (ticks 1-4): the clock changes in place while the menu is open; tick 2 changes the
    /// menu structure, which must wait until the menu closes. Phase 2 (tick 5): the reopened menu has
    /// the new structure; then Exit.
    fn on_tick(timer: &NSTimer) {
        let Some(menu) = MENU.with_borrow(Clone::clone) else {
            return;
        };
        let n = TICKS.get() + 1;
        TICKS.set(n);
        let title = menu.itemAtIndex(0).map(|i| i.title().to_string()).unwrap_or_default();
        let mode = NSRunLoop::currentRunLoop().currentMode().map(|m| m.to_string()).unwrap_or_default();
        let extra = menu.indexOfItemWithTitle(&NSString::from_str("Extra item")) >= 0;
        eprintln!("selftest: tick {n}: first item {title:?}, extra item {extra}, run-loop mode {mode}");
        match n {
            2 => activate(&menu, "Add extra item"),
            4 => {
                menu.cancelTracking();
                MENU.set(None);
                after(1.0, open_menu);
            }
            5.. => {
                timer.invalidate();
                eprintln!("selftest: {} reopened menu has the new structure", if extra { "PASS" } else { "FAIL" });
                menu.cancelTracking();
                activate(&menu, "Exit");
            }
            _ => {}
        }
    }

    fn activate(menu: &NSMenu, title: &str) {
        let index = menu.indexOfItemWithTitle(&NSString::from_str(title));
        eprintln!("selftest: activating {title:?} (index {index})");
        menu.performActionForItemAtIndex(index);
    }

    /// Runs `f` once after `secs` on the main run loop (default mode).
    #[expect(unsafe_code, reason = "block-based NSTimer API")]
    fn after(secs: f64, f: fn()) {
        let block = RcBlock::new(move |_: NonNull<NSTimer>| f());
        // SAFETY: the block captures only a fn pointer, so it is sendable; it runs on this run loop.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(secs, false, &block) };
    }
}

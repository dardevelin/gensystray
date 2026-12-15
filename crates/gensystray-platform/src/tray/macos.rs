// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! macOS tray backend: one `AppKit` `NSStatusItem` per instance, driven from the main thread.
//!
//! The core thread owns a [`MacTray`]. Its [`Tray`] calls are queued on a channel, and a block is
//! scheduled on the main `CFRunLoop` in `kCFRunLoopCommonModes`. Common modes include the event-tracking
//! mode, so updates also run while a menu is open (`dispatch_async` to the main queue would wait until
//! the menu closes). An open menu is never replaced: when the new menu has the same shape (node kinds,
//! nesting and action ids), item titles change in place; otherwise the new menu waits for
//! `menuDidClose:`.
//!
//! The bar text (`show_in_bar`) is the status item's title, right of the image. `menuWillOpen:` reports
//! [`Event::MenuOpened`] on the click channel (for `refresh_on = ["open"]`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use block2::RcBlock;
use gensystray_core::{ActionId, ChartRow, Event, Icon, InstanceId, MenuChange, MenuNode, TrayModel, menu_change};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSApplicationTerminateReply,
    NSCellImagePosition, NSColor, NSFont, NSImage, NSImageView, NSMenu, NSMenuDelegate, NSMenuItem, NSStatusBar,
    NSStatusItem, NSTextField, NSVariableStatusItemLength, NSView,
};
use objc2_core_foundation::{CFRunLoop, kCFRunLoopCommonModes};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize, NSString};

use crate::Input;
use crate::icons::{self, Resolved};
use crate::tray::{ClickSink, Tray};

/// Height of a menu-bar icon in points.
const ICON_HEIGHT: f64 = 18.0;

/// Shown in the menu bar when no image loads.
const FALLBACK_TITLE: &str = "GST";

/// Work for the main thread.
#[derive(Debug)]
enum Command {
    Show(InstanceId, Arc<TrayModel>),
    Remove(InstanceId),
    /// The core returned (code 0) or panicked (code 101).
    Exit(i32),
}

/// True while a drain block is queued on the main run loop and has not started yet.
static DRAIN_QUEUED: AtomicBool = AtomicBool::new(false);

/// State that only the main thread touches.
struct MainState {
    clicks: ClickSink,
    commands: Receiver<Command>,
    trays: HashMap<InstanceId, Retained<TrayItem>>,
}

thread_local! {
    static MAIN: RefCell<Option<MainState>> = const { RefCell::new(None) };
}

/// Runs `NSApplication` on the calling (main) thread with the Accessory activation policy (no Dock icon,
/// not in Cmd+Tab). Spawns one thread that runs `core(tray)`; `tray` is a `Box<dyn Tray + Send>` whose
/// show/remove calls are forwarded to the main thread. When `core` returns, the process exits with code
/// 0 (code 101 if `core` panics). Never returns.
///
/// # Panics
///
/// Panics if it is not called on the main thread, or if the core thread cannot be spawned.
pub fn run(clicks: ClickSink, core: impl FnOnce(Box<dyn Tray + Send>) + Send + 'static) -> ! {
    let mtm = MainThreadMarker::new().expect("gensystray: tray::macos::run must be called on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    // a quit request (logout, restart, a quit Apple event) stops the core first; the delegate must
    // live until the process exits, and NSApplication holds it weakly
    let delegate = AppDelegate::new(mtm, clicks.clone());
    app.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*delegate)));

    let (tx, rx) = channel();
    MAIN.with_borrow_mut(|m| {
        *m = Some(MainState { clicks, commands: rx, trays: HashMap::new() });
    });

    std::thread::Builder::new()
        .name("gensystray-core".into())
        .spawn(move || {
            let tray = MacTray { commands: tx.clone() };
            let code = match catch_unwind(AssertUnwindSafe(|| core(Box::new(tray)))) {
                Ok(()) => 0,
                Err(_) => 101,
            };
            MacTray { commands: tx }.post(Command::Exit(code));
        })
        .expect("gensystray: cannot spawn the core thread");

    app.run();
    drop(delegate);
    std::process::exit(0)
}

define_class!(
    /// Turns a quit request into [`Input::Quit`], so the core stops the config's commands before
    /// the process exits (when the core returns, [`Command::Exit`] ends the process).
    // SAFETY: NSObject has no subclassing requirements, and AppDelegate does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GenSysTrayAppDelegate"]
    #[ivars = ClickSink]
    struct AppDelegate;

    // SAFETY: NSObjectProtocol has no extra requirements.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: the signature matches NSApplicationDelegate's `applicationShouldTerminate:`.
    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            if self.ivars().send(Input::Quit).is_ok() {
                // the core exits the process once it has stopped its commands
                NSApplicationTerminateReply::TerminateLater
            } else {
                NSApplicationTerminateReply::TerminateNow
            }
        }
    }
);

impl AppDelegate {
    #[expect(unsafe_code, reason = "calling the inherited NSObject initialiser")]
    fn new(mtm: MainThreadMarker, clicks: ClickSink) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(clicks);
        // SAFETY: NSObject's `init` takes no arguments and returns an initialised object.
        unsafe { msg_send![super(this), init] }
    }
}

/// The [`Tray`] handle the core thread uses. Every call is forwarded to the main thread.
#[derive(Debug)]
struct MacTray {
    commands: Sender<Command>,
}

impl MacTray {
    fn post(&self, command: Command) {
        if self.commands.send(command).is_ok() && !DRAIN_QUEUED.swap(true, Ordering::AcqRel) {
            schedule_drain();
        }
    }
}

impl Tray for MacTray {
    fn show(&mut self, instance: InstanceId, model: Arc<TrayModel>) {
        self.post(Command::Show(instance, model));
    }

    fn remove(&mut self, instance: InstanceId) {
        self.post(Command::Remove(instance));
    }
}

/// Queues [`drain`] on the main run loop in the common modes and wakes the loop. Any thread.
#[expect(unsafe_code, reason = "CFRunLoopPerformBlock and the kCFRunLoopCommonModes extern static")]
fn schedule_drain() {
    let Some(main) = CFRunLoop::main() else {
        return;
    };
    let block = RcBlock::new(drain);
    // SAFETY: kCFRunLoopCommonModes is an immutable CFString constant that CoreFoundation initialises
    // before any code runs.
    let mode = unsafe { kCFRunLoopCommonModes };
    // SAFETY: CFRunLoopPerformBlock and CFRunLoopWakeUp are documented thread-safe and are meant to be
    // called on another thread's run loop. `mode` is a run-loop mode string (a CFString, as the CFType
    // parameter requires). The block captures nothing, so running it on the main thread shares no data;
    // CoreFoundation copies the block, so it outlives `block`.
    unsafe { main.perform_block(mode.map(|m| &**m), Some(&block)) };
    main.wake_up();
}

/// Applies the queued commands. Runs on the main thread, also during menu tracking.
fn drain() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    DRAIN_QUEUED.store(false, Ordering::Release);
    let commands: Vec<Command> =
        MAIN.with_borrow(|m| m.as_ref().map(|m| m.commands.try_iter().collect()).unwrap_or_default());
    for (i, command) in commands.iter().enumerate() {
        match command {
            Command::Show(instance, model) => {
                // a later command for the same instance supersedes this snapshot
                let superseded = commands[i + 1..].iter().any(|c| match c {
                    Command::Show(other, _) | Command::Remove(other) => other == instance,
                    Command::Exit(_) => false,
                });
                if !superseded && let Some(item) = tray_item(mtm, *instance) {
                    item.apply(model, mtm);
                }
            }
            Command::Remove(instance) => {
                // take it out of the map first: removing the status item can call the delegate
                let item = MAIN.with_borrow_mut(|m| m.as_mut().and_then(|m| m.trays.remove(instance)));
                if let Some(item) = item {
                    item.detach();
                }
            }
            Command::Exit(code) => std::process::exit(*code),
        }
    }
}

/// Returns the tray item of `instance`, creating it on first use.
fn tray_item(mtm: MainThreadMarker, instance: InstanceId) -> Option<Retained<TrayItem>> {
    let (existing, clicks) = MAIN.with_borrow(|m| {
        let m = m.as_ref()?;
        Some((m.trays.get(&instance).cloned(), m.clicks.clone()))
    })?;
    if existing.is_some() {
        return existing;
    }
    let item = TrayItem::new(mtm, instance, clicks);
    MAIN.with_borrow_mut(|m| {
        if let Some(m) = m.as_mut() {
            m.trays.insert(instance, item.clone());
        }
    });
    Some(item)
}

#[derive(Debug)]
struct TrayIvars {
    instance: InstanceId,
    clicks: ClickSink,
    status: Retained<NSStatusItem>,
    menu_open: Cell<bool>,
    /// The model whose icon and tooltip are shown.
    look: RefCell<Option<Arc<TrayModel>>>,
    /// The model whose menu is attached.
    menu_model: RefCell<Option<Arc<TrayModel>>>,
    /// A model whose menu waits for the open menu to close.
    pending: RefCell<Option<Arc<TrayModel>>>,
    /// One entry per menu node, pre-order, parallel to `menu_model`.
    items: RefCell<Vec<Retained<NSMenuItem>>>,
    /// Actions of the attached menu; an item's tag is its index here.
    actions: RefCell<Vec<ActionId>>,
    /// The views of each chart row, pre-order, parallel to the menu's `Chart` nodes; `None` for a
    /// chart whose image did not decode.
    charts: RefCell<Vec<Option<ChartParts>>>,
}

define_class!(
    /// Click target and menu delegate of one status item.
    // SAFETY: NSObject has no subclassing requirements, and TrayItem does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GenSysTrayItem"]
    #[ivars = TrayIvars]
    struct TrayItem;

    impl TrayItem {
        // SAFETY: the signature matches an action method: `- (void)gstActivate:(NSMenuItem *)sender`.
        #[unsafe(method(gstActivate:))]
        fn activate(&self, sender: &NSMenuItem) {
            let iv = self.ivars();
            let action: Option<ActionId> =
                usize::try_from(sender.tag()).ok().and_then(|i| iv.actions.borrow().get(i).copied());
            if let Some(action) = action {
                // the core is gone only while the process exits
                let _ = iv.clicks.send(Input::Core(Event::MenuActivated { instance: iv.instance, action }));
            }
        }
    }

    // SAFETY: NSObjectProtocol has no extra requirements.
    unsafe impl NSObjectProtocol for TrayItem {}

    // SAFETY: the signatures match NSMenuDelegate's `menuWillOpen:` and `menuDidClose:`.
    unsafe impl NSMenuDelegate for TrayItem {
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            let iv = self.ivars();
            iv.menu_open.set(true);
            // for `refresh_on = ["open"]`; the core is gone only while the process exits
            let _ = iv.clicks.send(Input::Core(Event::MenuOpened { instance: iv.instance }));
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            self.menu_closed();
        }
    }
);

impl TrayItem {
    fn new(mtm: MainThreadMarker, instance: InstanceId, clicks: ClickSink) -> Retained<Self> {
        let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let this = Self::alloc(mtm).set_ivars(TrayIvars {
            instance,
            clicks,
            status,
            menu_open: Cell::new(false),
            look: RefCell::new(None),
            menu_model: RefCell::new(None),
            pending: RefCell::new(None),
            items: RefCell::new(Vec::new()),
            actions: RefCell::new(Vec::new()),
            charts: RefCell::new(Vec::new()),
        });
        init_object(this)
    }

    /// Shows `model`: icon, tooltip and menu.
    fn apply(&self, model: &Arc<TrayModel>, mtm: MainThreadMarker) {
        let iv = self.ivars();
        let old_look = iv.look.replace(Some(Arc::clone(model)));
        if let Some(button) = iv.status.button(mtm) {
            let icon_changed = old_look.as_ref().is_none_or(|o| o.icon != model.icon);
            if icon_changed {
                button.setImage(load_image(&model.icon).as_deref());
                button.setImagePosition(NSCellImagePosition::ImageLeft);
            }
            if icon_changed || old_look.as_ref().is_none_or(|o| o.bar_text != model.bar_text) {
                // the bar text (`show_in_bar`) sits right of the image; without an image the fallback
                // title keeps the item clickable
                let title = match (&model.bar_text, button.image().is_some()) {
                    (Some(text), _) => NSString::from_str(text),
                    (None, true) => NSString::new(),
                    (None, false) => NSString::from_str(FALLBACK_TITLE),
                };
                button.setTitle(&title);
            }
            if old_look.as_ref().is_none_or(|o| o.tooltip != model.tooltip) {
                button.setToolTip(model.tooltip.as_deref().map(NSString::from_str).as_deref());
            }
        }

        let shown = iv.menu_model.borrow().clone();
        match shown {
            // the items' tags index the attached menu's actions: in place only when they stay
            Some(shown) if MenuChange::Content == menu_change(&shown.menu, &model.menu) => {
                self.update_titles(&shown.menu, &model.menu);
                iv.menu_model.replace(Some(Arc::clone(model)));
                iv.pending.replace(None);
            }
            _ if iv.menu_open.get() => {
                iv.pending.replace(Some(Arc::clone(model)));
            }
            _ => self.attach_menu(model, mtm),
        }
    }

    /// Changes the titles that differ, and the charts in place; `old` and `new` have the same shape.
    ///
    /// A chart row keeps its view: its image and texts change, and its frame never shrinks. Giving
    /// the item a new view while the menu is open made `AppKit` lay the menu out again under the
    /// pointer several times a second, and the highlight jumped between entries.
    fn update_titles(&self, old: &[MenuNode], new: &[MenuNode]) {
        fn walk(
            old: &[MenuNode],
            new: &[MenuNode],
            items: &mut std::slice::Iter<'_, Retained<NSMenuItem>>,
            charts: &mut std::slice::Iter<'_, Option<ChartParts>>,
            open: bool,
        ) {
            for (o, n) in old.iter().zip(new) {
                let Some(item) = items.next() else { return };
                match (o, n) {
                    (MenuNode::Action { label: a, .. }, MenuNode::Action { label: b, .. })
                    | (MenuNode::Label(a), MenuNode::Label(b)) => {
                        if a != b {
                            item.setTitle(&NSString::from_str(b));
                        }
                    }
                    (MenuNode::Submenu { label: a, children: oc }, MenuNode::Submenu { label: b, children: nc }) => {
                        if a != b {
                            item.setTitle(&NSString::from_str(b));
                        }
                        walk(oc, nc, items, charts, open);
                    }
                    // a chart that changed is redrawn in place, also while the menu is open
                    (MenuNode::Chart(a), MenuNode::Chart(b)) => {
                        if let Some(Some(parts)) = charts.next()
                            && a != b
                        {
                            parts.update(b, open);
                        }
                    }
                    _ => {}
                }
            }
        }
        let items = self.ivars().items.borrow().clone();
        let charts = self.ivars().charts.borrow();
        walk(old, new, &mut items.iter(), &mut charts.iter(), self.ivars().menu_open.get());
    }

    /// Builds a new `NSMenu` for `model` and attaches it to the status item.
    fn attach_menu(&self, model: &Arc<TrayModel>, mtm: MainThreadMarker) {
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(self)));
        let mut built = Built::default();
        self.fill(&menu, &model.menu, &mut built, mtm);
        let iv = self.ivars();
        iv.items.replace(built.items);
        iv.actions.replace(built.actions);
        iv.charts.replace(built.charts);
        iv.menu_model.replace(Some(Arc::clone(model)));
        iv.pending.replace(None);
        iv.status.setMenu(Some(&menu));
    }

    fn fill(&self, menu: &NSMenu, nodes: &[MenuNode], built: &mut Built, mtm: MainThreadMarker) {
        for node in nodes {
            let item = match node {
                MenuNode::Action { label, action, key } => {
                    let item = titled_item(mtm, label);
                    let tag = isize::try_from(built.actions.len()).unwrap_or(isize::MAX);
                    built.actions.push(*action);
                    set_target(&item, self);
                    item.setTag(tag);
                    set_key(&item, *key);
                    item
                }
                MenuNode::Label(label) => {
                    let item = titled_item(mtm, label);
                    item.setEnabled(false);
                    item
                }
                MenuNode::Separator => NSMenuItem::separatorItem(mtm),
                MenuNode::Chart(row) => {
                    // an empty title: a bare NSMenuItem is titled "NSMenuItem"
                    let item = titled_item(mtm, "");
                    if let Some(action) = row.action {
                        // the view sends the item's action when it is clicked
                        let tag = isize::try_from(built.actions.len()).unwrap_or(isize::MAX);
                        built.actions.push(action);
                        set_target(&item, self);
                        item.setTag(tag);
                        set_key(&item, row.key);
                    }
                    let parts = ChartParts::new(row, mtm);
                    item.setView(parts.as_ref().map(|p| &*p.view));
                    built.charts.push(parts);
                    item
                }
                MenuNode::Submenu { label, children } => {
                    let item = titled_item(mtm, label);
                    let sub = NSMenu::new(mtm);
                    sub.setAutoenablesItems(false);
                    built.items.push(item.clone());
                    menu.addItem(&item);
                    self.fill(&sub, children, built, mtm);
                    item.setSubmenu(Some(&sub));
                    continue;
                }
            };
            menu.addItem(&item);
            built.items.push(item);
        }
    }

    /// The menu closed: attach the menu that waited.
    fn menu_closed(&self) {
        let iv = self.ivars();
        iv.menu_open.set(false);
        let pending = iv.pending.take();
        if let (Some(model), Some(mtm)) = (pending, MainThreadMarker::new()) {
            self.attach_menu(&model, mtm);
        }
    }

    /// Removes the status item from the menu bar.
    fn detach(&self) {
        let iv = self.ivars();
        iv.pending.replace(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&iv.status);
    }
}

#[expect(unsafe_code, reason = "calling the inherited NSObject initialiser")]
fn init_object(this: objc2::rc::PartialInit<TrayItem>) -> Retained<TrayItem> {
    // SAFETY: `this` is a freshly allocated TrayItem with its ivars set; NSObject's `init` takes no
    // arguments and returns the initialised object.
    unsafe { msg_send![super(this), init] }
}

#[expect(unsafe_code, reason = "NSMenuItem target and action are untyped Objective-C references")]
fn set_target(item: &NSMenuItem, target: &TrayItem) {
    // SAFETY: TrayItem implements `gstActivate:` with the action-method signature. The menu item keeps
    // a weak reference to the target; MainState.trays keeps the TrayItem alive while its menu exists.
    unsafe {
        item.setTarget(Some(target));
        item.setAction(Some(sel!(gstActivate:)));
    }
}

fn titled_item(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&NSString::from_str(title));
    item
}

/// True when both menus have the same node kinds, nesting and action ids.
/// The item's key (`key = "d"`): pressed while the menu is open, with no modifier, it runs the
/// item; the menu shows it at the right of the entry.
fn set_key(item: &NSMenuItem, key: Option<char>) {
    if let Some(k) = key {
        item.setKeyEquivalent(&NSString::from_str(&k.to_string()));
        item.setKeyEquivalentModifierMask(objc2_app_kit::NSEventModifierFlags::empty());
    }
}

/// Loads the menu-bar image for `icon`; `None` means "show the fallback title".
fn load_image(icon: &Icon) -> Option<Retained<NSImage>> {
    match icons::resolve(icon) {
        Resolved::File(path) => image_from_file(&path).or_else(default_image),
        Resolved::Theme(name) => symbol_image(&name).or_else(default_image),
        Resolved::Image(img) => drawn_image(&img).or_else(default_image),
    }
}

/// A chart drawn by gensystray, at the menu-bar height. Without colors of its own it is a template
/// image, so the menu bar colors it for light and dark mode.
fn drawn_image(img: &gensystray_core::Image) -> Option<Retained<NSImage>> {
    let data = NSData::from_vec(icons::png(img));
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    let width = f64::from(img.width) * ICON_HEIGHT / f64::from(img.height.max(1));
    image.setSize(NSSize::new(width, ICON_HEIGHT));
    image.setTemplate(img.template);
    Some(image)
}

define_class!(
    /// A chart's row in the menu. When its item runs something, it takes every click inside it (not
    /// its image or text), and a click closes the menu and sends the action, as a plain menu item
    /// would; otherwise it takes no clicks.
    // SAFETY: NSView has no subclassing requirements we break, and ChartView does not implement Drop.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GenSysTrayChartView"]
    struct ChartView;

    impl ChartView {
        // SAFETY: the signature matches NSView's `- (NSView *)hitTest:(NSPoint)point`.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            // `point` is in the superview's coordinates, as the frame is
            let f = self.frame();
            let inside = point.x >= f.origin.x
                && point.x < f.origin.x + f.size.width
                && point.y >= f.origin.y
                && point.y < f.origin.y + f.size.height;
            // a chart that a click does not run claims no clicks
            let clicks = self.enclosingMenuItem().is_some_and(|i| i.action().is_some());
            if inside && clicks { std::ptr::from_ref::<NSView>(self).cast_mut() } else { std::ptr::null_mut() }
        }

        // SAFETY: the signature matches NSView's `- (void)drawRect:(NSRect)dirtyRect`.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            // a view in a menu item draws its own highlight: a rounded tint of the accent color,
            // light enough that the chart and its text keep their colors
            let highlighted = self.enclosingMenuItem().is_some_and(|i| i.isHighlighted() && i.action().is_some());
            if highlighted {
                let b = self.bounds();
                let (dx, dy) = HIGHLIGHT_INSET;
                let rect = NSRect::new(
                    NSPoint::new(b.origin.x + dx, b.origin.y + dy),
                    NSSize::new((b.size.width - 2.0 * dx).max(0.0), (b.size.height - 2.0 * dy).max(0.0)),
                );
                NSColor::controlAccentColor().colorWithAlphaComponent(HIGHLIGHT_ALPHA).setFill();
                objc2_app_kit::NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, HIGHLIGHT_RADIUS, HIGHLIGHT_RADIUS)
                    .fill();
            }
        }

        // SAFETY: the signature matches NSResponder's `- (void)mouseUp:(NSEvent *)event`.
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &objc2_app_kit::NSEvent) {
            let Some(item) = self.enclosingMenuItem() else { return };
            if item.action().is_none() {
                return;
            }
            let Some(menu) = open_menu_of(&item) else { return };
            let index = menu.indexOfItem(&item);
            menu.cancelTracking();
            menu.performActionForItemAtIndex(index);
        }
    }
);

#[expect(unsafe_code, reason = "a menu item does not keep its menu alive")]
fn open_menu_of(item: &NSMenuItem) -> Option<Retained<NSMenu>> {
    // SAFETY: called only while the item's menu is open and tracking a click in it, so the menu
    // (kept by its status item) is alive; the returned reference is retained.
    unsafe { item.menu() }
}

#[expect(unsafe_code, reason = "calling NSView's designated initialiser on the subclass")]
fn new_chart_view(frame: NSRect, mtm: MainThreadMarker) -> Retained<NSView> {
    // SAFETY: ChartView adds no ivars; `initWithFrame:` is NSView's designated initialiser and
    // returns the initialised view.
    let view: Retained<ChartView> = unsafe { msg_send![ChartView::alloc(mtm), initWithFrame: frame] };
    Retained::into_super(view)
}

/// Space around a chart in the menu, in points: the menu's own inset at the sides; the space
/// between the chart and its text, and between the chart and its axes' text.
const CHART_INSET: (f64, f64) = (14.0, 3.0);
const CHART_TEXT_GAP: f64 = 2.0;
const AXIS_GAP: f64 = 4.0;
/// The highlight of a clickable chart row: inset from the row's edges (as the menu's own
/// selection is), its corner radius, and how strong the accent color is.
const HIGHLIGHT_INSET: (f64, f64) = (5.0, 1.0);
const HIGHLIGHT_RADIUS: f64 = 5.0;
const HIGHLIGHT_ALPHA: f64 = 0.18;
/// The size of the axes' text, in points.
const AXIS_FONT: f64 = 10.0;
/// The height of a line of the axes' text, in points (a label of [`AXIS_FONT`] sized to fit).
const AXIS_FONT_LINE: f64 = 13.0;

/// What [`TrayItem::fill`] makes for a menu, pre-order.
#[derive(Debug, Default)]
struct Built {
    items: Vec<Retained<NSMenuItem>>,
    actions: Vec<ActionId>,
    charts: Vec<Option<ChartParts>>,
}

/// The views of one chart row, made once and kept while its menu is attached, so that a new
/// sample changes their contents instead of replacing the row's view.
#[derive(Debug)]
struct ChartParts {
    view: Retained<NSView>,
    chart: Retained<NSImageView>,
    /// The item's label as text above or below the chart.
    text: Option<Retained<NSTextField>>,
    /// The scale's top and bottom.
    y: Option<(Retained<NSTextField>, Retained<NSTextField>)>,
    /// The window's start and end.
    x: Option<(Retained<NSTextField>, Retained<NSTextField>)>,
    x_title: Option<Retained<NSTextField>>,
    y_title: Option<Retained<NSTextField>>,
    below: bool,
}

/// The measured sizes of a chart row's parts, in points: what [`chart_layout`] places.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ChartSizes {
    chart: (f64, f64),
    text: Option<(f64, f64)>,
    /// The scale's top and bottom labels.
    y: Option<((f64, f64), (f64, f64))>,
    /// The window's start and end labels.
    x: Option<((f64, f64), (f64, f64))>,
    x_title: Option<(f64, f64)>,
    y_title: Option<(f64, f64)>,
    /// The height of a line of the axes' text.
    small_h: f64,
    below: bool,
}

/// Where [`chart_layout`] puts each part: origins, in points from the row's bottom left (`AppKit`
/// counts y from the bottom), and the row's size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ChartLayout {
    size: (f64, f64),
    chart: (f64, f64),
    text: Option<(f64, f64)>,
    y: Option<((f64, f64), (f64, f64))>,
    x: Option<((f64, f64), (f64, f64))>,
    x_title: Option<(f64, f64)>,
    y_title: Option<(f64, f64)>,
}

/// Lays out a chart row: the scale right-aligned at the left of the chart, the window and its
/// title under it, the scale's title above it, the item's text above or below all of it, with the
/// menu's inset around. The row is at least `min_width` wide: while the menu is open its width
/// only grows, so the menu keeps its layout under the pointer as the texts change.
fn chart_layout(s: &ChartSizes, min_width: f64) -> ChartLayout {
    let (cw, ch) = s.chart;
    // across: the inset, the scale's column, the chart
    let column = s.y.map_or(0.0, |((tw, _), (bw, _))| tw.max(bw) + AXIS_GAP);
    let chart_x = CHART_INSET.0 + column;
    // up from the bottom: the text below, the window, the chart, the scale's title, the text above
    let mut at = CHART_INSET.1;
    let mut place = |height: f64, gap: f64| {
        let y = at;
        at += height + gap;
        y
    };
    let text_h = s.text.map_or(0.0, |(_, h)| h);
    let text_below = (s.below && s.text.is_some()).then(|| place(text_h, CHART_TEXT_GAP));
    let x_row = (s.x.is_some() || s.x_title.is_some()).then(|| place(s.small_h, 0.0));
    let chart_y = place(ch, 0.0);
    let y_title_y = s.y_title.map(|_| place(s.small_h, 0.0));
    let text_above = (!s.below && s.text.is_some()).then(|| place(text_h, 0.0) + CHART_TEXT_GAP);
    let height = at + if text_above.is_some() { CHART_TEXT_GAP } else { 0.0 } + CHART_INSET.1;
    let text_w = s.text.map_or(0.0, |(w, _)| w);
    let width = ((chart_x + cw).max(CHART_INSET.0 + text_w) + CHART_INSET.0).max(min_width);
    ChartLayout {
        size: (width, height),
        chart: (chart_x, chart_y),
        text: text_below.or(text_above).map(|y| (CHART_INSET.0, y)),
        // right-aligned in the column, level with the chart's top and bottom
        y: s.y.map(|((tw, th), (bw, _))| {
            ((chart_x - AXIS_GAP - tw, chart_y + ch - th), (chart_x - AXIS_GAP - bw, chart_y))
        }),
        x: x_row.zip(s.x).map(|(ry, (_, (rw, _)))| ((chart_x, ry), (chart_x + cw - rw, ry))),
        x_title: x_row.zip(s.x_title).map(|(ry, (tw, _))| (chart_x + (cw - tw) / 2.0, ry)),
        y_title: y_title_y.map(|y| (CHART_INSET.0, y)),
    }
}

impl ChartParts {
    /// The row for a chart in the menu, with the item's label as text above or below it when the
    /// row has one, and its axes. The image shows at half its pixel size in points (its pixels are
    /// for a Retina screen). (An item's own image would be drawn in the small image column instead.)
    fn new(row: &ChartRow, mtm: MainThreadMarker) -> Option<Self> {
        let image = chart_image(&row.image)?;
        let chart = NSImageView::imageViewWithImage(&image, mtm);
        if row.image.template {
            // a template takes the menu's text color, in light and dark mode
            chart.setContentTintColor(Some(&NSColor::labelColor()));
        }
        // the item's text in the menu's own font and text color, not dimmed: it is information
        let text = row.text.as_deref().map(|t| {
            let label = NSTextField::labelWithString(&NSString::from_str(t), mtm);
            label.setFont(Some(&NSFont::menuFontOfSize(0.0)));
            label
        });
        // the axes' text, small and in the secondary color
        let small = |t: &str| {
            let label = NSTextField::labelWithString(&NSString::from_str(t), mtm);
            label.setFont(Some(&NSFont::systemFontOfSize(AXIS_FONT)));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            label
        };
        let axes = row.axes.clone().unwrap_or_default();
        let parts = Self {
            view: new_chart_view(NSRect::ZERO, mtm),
            chart,
            text,
            y: axes.y.as_ref().map(|(top, bottom)| (small(top), small(bottom))),
            x: axes.x.as_ref().map(|(left, right)| (small(left), small(right))),
            x_title: axes.x_title.as_deref().map(small),
            y_title: axes.y_title.as_deref().map(small),
            below: row.below,
        };
        parts.view.addSubview(&parts.chart);
        for label in parts.labels() {
            parts.view.addSubview(label);
        }
        parts.lay_out(true);
        Some(parts)
    }

    /// Every text of the row.
    fn labels(&self) -> Vec<&Retained<NSTextField>> {
        let mut all: Vec<&Retained<NSTextField>> = self.text.iter().collect();
        for (a, b) in self.y.iter().chain(&self.x) {
            all.extend([a, b]);
        }
        all.extend(self.x_title.iter().chain(&self.y_title));
        all
    }

    /// Shows `row`, which has the same shape (texts and axes in the same places): a new image and
    /// new texts, laid out again in the same view. While the menu is `open` the row keeps its size:
    /// `AppKit` does not support resizing a menu item's view while it tracks the menu.
    fn update(&self, row: &ChartRow, open: bool) {
        if let Some(image) = chart_image(&row.image) {
            self.chart.setImage(Some(&image));
        }
        let set = |l: &Option<Retained<NSTextField>>, t: Option<&str>| {
            if let (Some(l), Some(t)) = (l, t) {
                l.setStringValue(&NSString::from_str(t));
            }
        };
        set(&self.text, row.text.as_deref());
        let axes = row.axes.clone().unwrap_or_default();
        if let (Some((top, bottom)), Some((t, b))) = (&self.y, &axes.y) {
            top.setStringValue(&NSString::from_str(t));
            bottom.setStringValue(&NSString::from_str(b));
        }
        if let (Some((left, right)), Some((l, r))) = (&self.x, &axes.x) {
            left.setStringValue(&NSString::from_str(l));
            right.setStringValue(&NSString::from_str(r));
        }
        set(&self.x_title, axes.x_title.as_deref());
        set(&self.y_title, axes.y_title.as_deref());
        self.lay_out(!open);
    }

    /// Measures the parts and places them with [`chart_layout`]. The row never gets narrower, and
    /// it changes size only when `resize` (the menu is closed).
    fn lay_out(&self, resize: bool) {
        let size = |l: &NSTextField| {
            l.sizeToFit();
            let f = l.frame().size;
            (f.width, f.height)
        };
        let pair =
            |p: &Option<(Retained<NSTextField>, Retained<NSTextField>)>| p.as_ref().map(|(a, b)| (size(a), size(b)));
        let image = self.chart.image().map_or(NSSize::new(0.0, 0.0), |i| i.size());
        let small_h = AXIS_FONT_LINE;
        let sizes = ChartSizes {
            chart: (image.width, image.height),
            text: self.text.as_deref().map(size),
            y: pair(&self.y),
            x: pair(&self.x),
            x_title: self.x_title.as_deref().map(size),
            y_title: self.y_title.as_deref().map(size),
            small_h,
            below: self.below,
        };
        let l = chart_layout(&sizes, self.view.frame().size.width);
        let at = |v: &NSView, (x, y): (f64, f64)| v.setFrameOrigin(NSPoint::new(x, y));
        if resize {
            self.view.setFrameSize(NSSize::new(l.size.0, l.size.1));
        }
        self.chart.setFrame(NSRect::new(NSPoint::new(l.chart.0, l.chart.1), image));
        if let (Some(t), Some(p)) = (&self.text, l.text) {
            at(t, p);
        }
        if let (Some((top, bottom)), Some((pt, pb))) = (&self.y, l.y) {
            at(top, pt);
            at(bottom, pb);
        }
        if let (Some((left, right)), Some((pl, pr))) = (&self.x, l.x) {
            at(left, pl);
            at(right, pr);
        }
        if let (Some(t), Some(p)) = (&self.x_title, l.x_title) {
            at(t, p);
        }
        if let (Some(t), Some(p)) = (&self.y_title, l.y_title) {
            at(t, p);
        }
    }
}

/// A chart image for the menu, at half its pixel size in points.
fn chart_image(img: &gensystray_core::Image) -> Option<Retained<NSImage>> {
    let data = NSData::from_vec(icons::png(img));
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    image.setSize(NSSize::new(f64::from(img.width) / 2.0, f64::from(img.height) / 2.0));
    image.setTemplate(img.template);
    Some(image)
}

fn default_image() -> Option<Retained<NSImage>> {
    icons::asset(icons::DEFAULT_ICON).and_then(|p| image_from_file(&p))
}

/// Loads an image file for the menu bar, following Apple's file-name conventions:
/// - a name containing `Template` (`fooTemplate.png`) is a template image: the menu bar recolours it
///   for light and dark mode; any other image keeps its colours;
/// - a name ending in `@2x` is drawn at half its pixel size (pixel-exact on Retina);
///   any other image is scaled to the menu-bar height, aspect kept.
fn image_from_file(path: &Path) -> Option<Retained<NSImage>> {
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path.to_str()?))?;
    let size = image.size();
    if size.height <= 0.0 || size.width <= 0.0 {
        return None;
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    // pixel size, not `size()`: that depends on the DPI written in the file
    let pixels = image.representations().firstObject().map(|r| (r.pixelsWide(), r.pixelsHigh()));
    if let (true, Some((w, h))) = (stem.ends_with("@2x"), pixels)
        && w > 0
        && h > 0
    {
        #[expect(clippy::cast_precision_loss, reason = "icon sizes are tiny")]
        image.setSize(NSSize::new(w as f64 / 2.0, h as f64 / 2.0));
    } else {
        image.setSize(NSSize::new(size.width * ICON_HEIGHT / size.height, ICON_HEIGHT));
    }
    image.setTemplate(stem.contains("Template"));
    Some(image)
}

/// An SF Symbol, drawn as a template so it follows the menu-bar appearance.
fn symbol_image(name: &str) -> Option<Retained<NSImage>> {
    // the freedesktop name the error icon falls back to
    let name = if "dialog-error" == name { "exclamationmark.triangle" } else { name };
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)?;
    image.setTemplate(true);
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes() -> ChartSizes {
        ChartSizes {
            chart: (150.0, 36.0),
            text: Some((40.0, 16.0)),
            y: Some(((22.0, 13.0), (8.0, 13.0))),
            x: Some(((20.0, 13.0), (24.0, 13.0))),
            x_title: Some((26.0, 13.0)),
            y_title: Some((10.0, 13.0)),
            small_h: 13.0,
            below: false,
        }
    }

    #[test]
    fn a_chart_row_puts_the_scale_left_the_window_under_and_the_text_on_top() {
        let l = chart_layout(&sizes(), 0.0);
        // the scale's column is as wide as its widest label
        assert_eq!(l.chart.0, CHART_INSET.0 + 22.0 + AXIS_GAP);
        let ((top, _), (bottom, _)) = l.y.unwrap();
        assert_eq!(top + 22.0, l.chart.0 - AXIS_GAP, "right-aligned");
        assert_eq!(bottom + 8.0, l.chart.0 - AXIS_GAP, "right-aligned");
        // from the bottom: the window, the chart, the scale's title, the text
        let ((_, window_y), _) = l.x.unwrap();
        assert_eq!(window_y, CHART_INSET.1);
        assert_eq!(l.chart.1, window_y + 13.0);
        assert_eq!(l.y_title.unwrap().1, l.chart.1 + 36.0);
        assert!(l.text.unwrap().1 > l.y_title.unwrap().1);
        assert_eq!(l.size.0, l.chart.0 + 150.0 + CHART_INSET.0);
        // text below: it goes under the window
        let l = chart_layout(&ChartSizes { below: true, ..sizes() }, 0.0);
        assert_eq!(l.text.unwrap().1, CHART_INSET.1);
        assert!(l.x.unwrap().0.1 > l.text.unwrap().1);
    }

    #[test]
    fn a_chart_row_never_gets_narrower_and_its_height_does_not_follow_the_texts() {
        let wide = chart_layout(&sizes(), 0.0);
        // the scale's labels get shorter (250 -> 9): the row keeps its width
        let s = ChartSizes { y: Some(((7.0, 13.0), (7.0, 13.0))), ..sizes() };
        let narrow = chart_layout(&s, wide.size.0);
        assert_eq!(narrow.size, wide.size);
        // a longer text widens it, when the menu is closed and it may resize
        let s = ChartSizes { text: Some((400.0, 16.0)), ..sizes() };
        assert_eq!(chart_layout(&s, wide.size.0).size, (CHART_INSET.0 * 2.0 + 400.0, wide.size.1));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The only unsafe code of the helper: a hand-written binding to the few GTK3 calls it needs, and
//! safe owners around the returned objects. `gtk-layer-shell`, which places the popup on Wayland,
//! is loaded at run time ([`Layer`]), so the helper runs without it on X11.
//!
//! All GTK objects here are raw pointers, so the owner types are neither `Send` nor `Sync`, and every
//! call stays on the GTK main thread. Signal handlers carry no user data; they call into
//! [`crate::app`], which keeps its state in a thread-local.

use std::ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::{self, NonNull};

use gensystray_core::MenuNode;

type Gpointer = *mut c_void;
type Gboolean = c_int;
type GCallback = Option<unsafe extern "C" fn()>;
type GUnixFdSourceFunc = extern "C" fn(c_int, c_uint, Gpointer) -> Gboolean;
type GtkMenuPositionFunc = unsafe extern "C" fn(Gpointer, *mut c_int, *mut c_int, *mut Gboolean, Gpointer);

/// `GdkRectangle`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Rect {
    pub x: c_int,
    pub y: c_int,
    pub width: c_int,
    pub height: c_int,
}

const GRAVITY_NORTH_WEST: c_int = 1;
const GRAVITY_SOUTH_WEST: c_int = 7;
const RTLD_NOW: c_int = 2;

const G_IO_IN: c_uint = 1;
const G_IO_ERR: c_uint = 8;
const G_IO_HUP: c_uint = 16;

// linked through pkg-config in build.rs
unsafe extern "C" {
    fn gdk_set_allowed_backends(backends: *const c_char);
    fn gtk_init_check(argc: *mut c_int, argv: *mut *mut *mut c_char) -> Gboolean;
    fn gtk_main();
    fn gtk_main_quit();
    fn gtk_get_current_event_time() -> u32;

    fn gtk_status_icon_new() -> Gpointer;
    fn gtk_status_icon_set_from_pixbuf(icon: Gpointer, pixbuf: Gpointer);
    fn gtk_status_icon_set_from_file(icon: Gpointer, filename: *const c_char);
    fn gtk_status_icon_set_from_icon_name(icon: Gpointer, name: *const c_char);
    fn gtk_status_icon_set_tooltip_text(icon: Gpointer, text: *const c_char);
    fn gtk_status_icon_set_has_tooltip(icon: Gpointer, has: Gboolean);
    fn gtk_status_icon_set_title(icon: Gpointer, title: *const c_char);
    fn gtk_status_icon_get_size(icon: Gpointer) -> c_int;
    fn gtk_status_icon_position_menu(
        menu: Gpointer,
        x: *mut c_int,
        y: *mut c_int,
        push_in: *mut Gboolean,
        icon: Gpointer,
    );

    fn gtk_menu_new() -> Gpointer;
    fn gtk_menu_item_new() -> Gpointer;
    fn gtk_image_new_from_pixbuf(pixbuf: Gpointer) -> Gpointer;
    fn gtk_image_set_from_pixbuf(image: Gpointer, pixbuf: Gpointer);
    fn gtk_container_add(container: Gpointer, widget: Gpointer);
    fn gtk_box_new(orientation: c_int, spacing: c_int) -> Gpointer;
    fn gtk_label_new(text: *const c_char) -> Gpointer;
    fn gtk_label_set_text(label: Gpointer, text: *const c_char);
    fn gtk_label_set_xalign(label: Gpointer, xalign: f32);
    fn gtk_label_set_markup(label: Gpointer, markup: *const c_char);
    fn gtk_grid_new() -> Gpointer;
    fn gtk_grid_attach(grid: Gpointer, child: Gpointer, left: c_int, top: c_int, width: c_int, height: c_int);
    fn gtk_grid_set_column_spacing(grid: Gpointer, spacing: c_uint);
    fn gtk_widget_set_halign(widget: Gpointer, align: c_int);
    fn gtk_widget_set_valign(widget: Gpointer, align: c_int);
    fn gtk_box_pack_start(container: Gpointer, child: Gpointer, expand: Gboolean, fill: Gboolean, padding: c_uint);
    fn gtk_box_pack_end(container: Gpointer, child: Gpointer, expand: Gboolean, fill: Gboolean, padding: c_uint);
    fn gtk_box_set_center_widget(container: Gpointer, widget: Gpointer);
    fn gdk_pixbuf_scale_simple(src: Gpointer, width: c_int, height: c_int, interp: c_int) -> Gpointer;
    fn gtk_menu_item_new_with_label(label: *const c_char) -> Gpointer;
    fn gtk_separator_menu_item_new() -> Gpointer;
    fn gtk_menu_item_set_submenu(item: Gpointer, submenu: Gpointer);
    fn gtk_menu_item_set_label(item: Gpointer, label: *const c_char);
    fn gtk_menu_shell_append(shell: Gpointer, child: Gpointer);
    fn gtk_menu_shell_activate_item(shell: Gpointer, item: Gpointer, force_deactivate: Gboolean);
    fn gtk_bin_get_child(bin: Gpointer) -> Gpointer;
    fn gtk_accel_label_set_accel(label: Gpointer, key: c_uint, mods: c_uint);
    fn gdk_unicode_to_keyval(wc: u32) -> c_uint;
    fn gdk_keyval_to_unicode(keyval: c_uint) -> u32;
    fn gdk_event_get_keyval(event: Gpointer, keyval: *mut c_uint) -> Gboolean;
    fn gdk_event_get_state(event: Gpointer, state: *mut c_uint) -> Gboolean;
    fn gtk_menu_popup(
        menu: Gpointer,
        parent_shell: Gpointer,
        parent_item: Gpointer,
        func: Option<GtkMenuPositionFunc>,
        data: Gpointer,
        button: c_uint,
        time: u32,
    );
    fn gtk_widget_set_sensitive(widget: Gpointer, sensitive: Gboolean);
    fn gtk_widget_show_all(widget: Gpointer);
    fn gtk_widget_get_visible(widget: Gpointer) -> Gboolean;
    fn gtk_widget_destroy(widget: Gpointer);
    fn gtk_menu_popup_at_rect(
        menu: Gpointer,
        rect_window: Gpointer,
        rect: *const Rect,
        rect_anchor: c_int,
        menu_anchor: c_int,
        trigger_event: Gpointer,
    );
    fn gtk_menu_popup_at_widget(
        menu: Gpointer,
        widget: Gpointer,
        widget_anchor: c_int,
        menu_anchor: c_int,
        trigger_event: Gpointer,
    );
    fn gtk_window_new(kind: c_int) -> Gpointer;
    fn gtk_widget_set_size_request(widget: Gpointer, width: c_int, height: c_int);
    fn gtk_widget_set_opacity(widget: Gpointer, opacity: f64);
    fn gtk_widget_show(widget: Gpointer);
    fn gtk_widget_hide(widget: Gpointer);
    fn gdk_get_default_root_window() -> Gpointer;
    fn gdk_display_get_default() -> Gpointer;
    fn gdk_display_get_monitor_at_point(display: Gpointer, x: c_int, y: c_int) -> Gpointer;
    fn gdk_monitor_get_geometry(monitor: Gpointer, geometry: *mut Rect);
    fn gdk_monitor_get_workarea(monitor: Gpointer, workarea: *mut Rect);
    fn g_type_name_from_instance(instance: Gpointer) -> *const c_char;

    fn dlopen(filename: *const c_char, flags: c_int) -> Gpointer;
    fn dlsym(handle: Gpointer, symbol: *const c_char) -> Gpointer;

    fn gdk_pixbuf_new_from_file_at_size(path: *const c_char, w: c_int, h: c_int, err: *mut Gpointer) -> Gpointer;
    fn gdk_pixbuf_new_from_bytes(
        data: Gpointer,
        colorspace: c_int,
        has_alpha: Gboolean,
        bits_per_sample: c_int,
        width: c_int,
        height: c_int,
        rowstride: c_int,
    ) -> Gpointer;
    fn g_bytes_new(data: *const c_void, size: usize) -> Gpointer;
    fn g_bytes_unref(bytes: Gpointer);

    fn g_object_ref_sink(obj: Gpointer) -> Gpointer;
    fn g_object_unref(obj: Gpointer);
    fn g_signal_connect_data(
        instance: Gpointer,
        signal: *const c_char,
        handler: GCallback,
        data: Gpointer,
        destroy: Gpointer,
        flags: c_int,
    ) -> c_ulong;
    fn g_unix_fd_add(fd: c_int, cond: c_uint, func: GUnixFdSourceFunc, data: Gpointer) -> c_uint;
    fn g_idle_add(func: extern "C" fn(Gpointer) -> Gboolean, data: Gpointer) -> c_uint;
}

/// A C string for GTK; interior NULs (never valid in a label or path) are dropped.
/// The widgets of a chart in the menu that change with it: its image, the item's text, and the
/// scale's top and bottom and the window's start and end.
#[derive(Debug, Clone, Copy)]
struct ChartParts {
    image: NonNull<c_void>,
    text: Option<NonNull<c_void>>,
    scale: [Option<NonNull<c_void>>; 4],
}

const ALIGN_START: c_int = 1;
const ALIGN_END: c_int = 2;

/// Puts a chart in the menu `item`: the item's text above or below it, the scale at its left,
/// the window and its title under it, the scale's title above the scale.
fn chart_row(item: NonNull<c_void>, row: &gensystray_core::ChartRow) -> Option<ChartParts> {
    let pixbuf = Pixbuf::chart(&row.image)?;
    // SAFETY (every call below): GTK is initialised; each new widget is floating until the
    // container it is added to sinks it; the image takes its own reference to the pixbuf; texts
    // are copied.
    let (column, grid, image) =
        unsafe { (gtk_box_new(1, 2), gtk_grid_new(), gtk_image_new_from_pixbuf(pixbuf.0.as_ptr())) };
    let (column, grid, image) = (NonNull::new(column)?, NonNull::new(grid)?, NonNull::new(image)?);
    unsafe { gtk_grid_set_column_spacing(grid.as_ptr(), 4) };
    let axes = row.axes.clone().unwrap_or_default();
    let small = |t: &str, h: c_int, v: c_int| {
        let label = NonNull::new(unsafe { gtk_label_new(ptr::null()) })?;
        set_small(label, t);
        unsafe {
            gtk_widget_set_halign(label.as_ptr(), h);
            gtk_widget_set_valign(label.as_ptr(), v);
        }
        Some(label)
    };
    let attach = |w: NonNull<c_void>, left, top, width, height| unsafe {
        gtk_grid_attach(grid.as_ptr(), w.as_ptr(), left, top, width, height);
    };
    if let Some(t) = axes.y_title.as_deref().and_then(|t| small(t, ALIGN_START, ALIGN_END)) {
        attach(t, 0, 0, 2, 1);
    }
    attach(image, 1, 1, 1, 2);
    let (top, bottom) = match &axes.y {
        Some((t, b)) => (small(t, ALIGN_END, ALIGN_START), small(b, ALIGN_END, ALIGN_END)),
        None => (None, None),
    };
    if let (Some(t), Some(b)) = (top, bottom) {
        attach(t, 0, 1, 1, 1);
        attach(b, 0, 2, 1, 1);
    }
    let (mut left, mut right) = (None, None);
    if axes.x.is_some() || axes.x_title.is_some() {
        let under = NonNull::new(unsafe { gtk_box_new(0, 4) })?;
        if let Some((l, r)) = &axes.x {
            left = small(l, ALIGN_START, ALIGN_START);
            right = small(r, ALIGN_END, ALIGN_START);
            if let (Some(l), Some(r)) = (left, right) {
                unsafe {
                    gtk_box_pack_start(under.as_ptr(), l.as_ptr(), 0, 0, 0);
                    gtk_box_pack_end(under.as_ptr(), r.as_ptr(), 0, 0, 0);
                }
            }
        }
        if let Some(t) = axes.x_title.as_deref().and_then(|t| small(t, ALIGN_START, ALIGN_START)) {
            unsafe { gtk_box_set_center_widget(under.as_ptr(), t.as_ptr()) };
        }
        attach(under, 1, 3, 1, 1);
    }
    // the item's text in the menu's own color, not dimmed: it is information
    let text = row.text.as_deref().and_then(|t| NonNull::new(unsafe { gtk_label_new(cstr(t).as_ptr()) }));
    let mut parts = vec![grid];
    if let Some(text) = text {
        unsafe { gtk_label_set_xalign(text.as_ptr(), 0.0) };
        if row.below { parts.push(text) } else { parts.insert(0, text) }
    }
    for part in parts {
        unsafe { gtk_container_add(column.as_ptr(), part.as_ptr()) };
    }
    unsafe { gtk_container_add(item.as_ptr(), column.as_ptr()) };
    Some(ChartParts { image, text, scale: [top, bottom, left, right] })
}

/// Sets an axis label's text: small, and fainter than the menu's text.
fn set_small(label: NonNull<c_void>, text: &str) {
    let escaped: String = text
        .chars()
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '\'' => "&apos;".to_owned(),
            '"' => "&quot;".to_owned(),
            c => c.to_string(),
        })
        .collect();
    let markup = cstr(&format!("<span size=\"small\" fgalpha=\"65%\">{escaped}</span>"));
    // SAFETY: `label` is a live label; the markup is copied.
    unsafe { gtk_label_set_markup(label.as_ptr(), markup.as_ptr()) };
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// Connects `handler` to `signal` on `instance`. `data` is passed back as the last argument and is
/// never dereferenced by this module.
///
/// # Safety
/// `instance` must be a live `GObject`, and `F` must be an `extern "C"` function pointer whose
/// signature matches the signal's handler signature.
unsafe fn connect<F: Copy>(instance: NonNull<c_void>, signal: &CString, handler: F, data: Gpointer) {
    const { assert!(size_of::<F>() == size_of::<unsafe extern "C" fn()>()) };
    // SAFETY: F is a function pointer (same size asserted above); GObject calls it back with the
    // signal's own signature, which the caller guarantees F has.
    let handler = unsafe { std::mem::transmute_copy::<F, unsafe extern "C" fn()>(&handler) };
    // SAFETY: the caller guarantees `instance` is live; `signal` is NUL-terminated and copied by
    // GLib; no destroy notify is passed.
    unsafe { g_signal_connect_data(instance.as_ptr(), signal.as_ptr(), Some(handler), data, ptr::null_mut(), 0) };
}

/// Initialises GTK on X11 only (`XEmbed` exists only there), or, for the popup, on Wayland or X11.
/// Returns `false` when there is no usable display.
pub fn init(x11_only: bool) -> bool {
    let backends = cstr(if x11_only { "x11" } else { "wayland,x11" });
    // SAFETY: called once, before any other GTK call, with a NUL-terminated string.
    unsafe { gdk_set_allowed_backends(backends.as_ptr()) };
    // SAFETY: GTK accepts NULL argc/argv; this is the first GTK call on the main thread.
    0 != unsafe { gtk_init_check(ptr::null_mut(), ptr::null_mut()) }
}

/// Runs the GTK main loop until [`quit`].
pub fn run() {
    // SAFETY: GTK was initialised by `init` on this thread.
    unsafe { gtk_main() };
}

/// Stops the GTK main loop.
pub fn quit() {
    // SAFETY: only called from handlers that run inside `gtk_main` on the main thread.
    unsafe { gtk_main_quit() };
}

/// `true` when GTK runs on X11, where a menu can open at any point of the screen.
pub fn is_x11() -> bool {
    // SAFETY: GTK is initialised; the default display is live for the life of the process, and
    // the type name is a static string or NULL.
    unsafe {
        let display = gdk_display_get_default();
        if display.is_null() {
            return false;
        }
        let name = g_type_name_from_instance(display);
        !name.is_null() && std::ffi::CStr::from_ptr(name).to_bytes() == b"GdkX11Display"
    }
}

/// The geometry of the monitor at `x`, `y` (the nearest one when the point is outside them all),
/// and its work area: the part that panels leave free (X11; on Wayland the whole monitor).
pub fn monitor_at(x: i32, y: i32) -> Option<(Rect, Rect)> {
    // SAFETY: GTK is initialised; the display and monitor are owned by GDK and live while it
    // runs; the rectangles are written into ours.
    unsafe {
        let display = NonNull::new(gdk_display_get_default())?;
        let monitor = NonNull::new(gdk_display_get_monitor_at_point(display.as_ptr(), x, y))?;
        let (mut geometry, mut work) = (Rect::default(), Rect::default());
        gdk_monitor_get_geometry(monitor.as_ptr(), &raw mut geometry);
        gdk_monitor_get_workarea(monitor.as_ptr(), &raw mut work);
        Some((geometry, work))
    }
}

/// Opens a shared library and finds `name` in it.
///
/// # Safety
/// `F` must be the function-pointer type of the symbol's real C signature.
unsafe fn symbol<F: Copy>(lib: NonNull<c_void>, name: &str) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<Gpointer>()) };
    let n = cstr(name);
    // SAFETY: `lib` came from dlopen and is never closed; `n` is NUL-terminated.
    let p = NonNull::new(unsafe { dlsym(lib.as_ptr(), n.as_ptr()) })?;
    // SAFETY: a non-NULL symbol of a function, of the type the caller guarantees.
    Some(unsafe { std::mem::transmute_copy::<NonNull<c_void>, F>(&p) })
}

type WinFn = unsafe extern "C" fn(Gpointer);
type WinIntFn = unsafe extern "C" fn(Gpointer, c_int);
type WinEdgeFn = unsafe extern "C" fn(Gpointer, c_int, c_int);

/// `gtk-layer-shell`, found at run time: Wayland surfaces that panels and docks use, which can sit
/// at an edge of the screen. The popup's menu opens from one of them.
#[derive(Clone, Copy)]
pub struct Layer {
    init_for_window: WinFn,
    set_level: WinIntFn,
    set_anchor: WinEdgeFn,
    set_margin: WinEdgeFn,
    set_keyboard_mode: Option<WinIntFn>,
}

/// `GtkLayerShellKeyboardMode`: the surface gets no keyboard.
const KEYBOARD_NONE: c_int = 0;
/// `GtkLayerShellKeyboardMode`: the surface gets the keyboard as soon as it is mapped, and keeps
/// it while it is on screen.
const KEYBOARD_EXCLUSIVE: c_int = 1;

/// An edge of the screen, in `gtk-layer-shell`'s numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

impl Layer {
    /// Loads `libgtk-layer-shell.so.0`. `None` when it is not installed or the compositor does not
    /// support the protocol (GNOME's), or GTK runs on X11.
    pub fn load() -> Option<Self> {
        let name = cstr("libgtk-layer-shell.so.0");
        // SAFETY: dlopen with a NUL-terminated name; the library stays loaded for the process.
        let lib = NonNull::new(unsafe { dlopen(name.as_ptr(), RTLD_NOW) })?;
        // SAFETY: each type below is the symbol's C signature in gtk-layer-shell 0.6 and later:
        // gboolean (void); void (GtkWindow*); void (GtkWindow*, GtkLayerShellLayer);
        // void (GtkWindow*, GtkLayerShellEdge, gboolean); void (GtkWindow*, GtkLayerShellEdge, int);
        // void (GtkWindow*, GtkLayerShellKeyboardMode) (0.6 and later; absent before).
        unsafe {
            let supported: unsafe extern "C" fn() -> Gboolean = symbol(lib, "gtk_layer_is_supported")?;
            if 0 == supported() {
                return None;
            }
            Some(Self {
                init_for_window: symbol(lib, "gtk_layer_init_for_window")?,
                set_level: symbol(lib, "gtk_layer_set_layer")?,
                set_anchor: symbol(lib, "gtk_layer_set_anchor")?,
                set_margin: symbol(lib, "gtk_layer_set_margin")?,
                set_keyboard_mode: symbol(lib, "gtk_layer_set_keyboard_mode"),
            })
        }
    }

    /// Sets the keyboard mode of `window`, a live layer surface (nothing before gtk-layer-shell 0.6).
    fn keyboard(self, window: NonNull<c_void>, mode: c_int) {
        if let Some(f) = self.set_keyboard_mode {
            // SAFETY: `window` is a live window that `init_for_window` made a layer surface; the
            // mode is one of the enum's values.
            unsafe { f(window.as_ptr(), mode) };
        }
    }
}

/// Where the popup's menu opens from.
pub enum Anchor {
    /// X11: any point of the screen, relative to the root window.
    Root,
    /// Wayland: a transparent 1×1 layer surface, moved to the clicked point.
    Surface { layer: Layer, window: NonNull<c_void> },
}

extern "C" fn on_anchor_idle(_data: Gpointer) -> Gboolean {
    crate::app::on_anchor_mapped();
    // G_SOURCE_REMOVE
    0
}

extern "C" fn on_anchor_mapped(_w: Gpointer, _event: Gpointer, _data: Gpointer) -> Gboolean {
    // open the menu after this event, so that GTK does not take the map event for the click
    // that opened it
    // SAFETY: the callback has the GSourceFunc signature and uses no data.
    unsafe { g_idle_add(on_anchor_idle, ptr::null_mut()) };
    0
}

impl Anchor {
    /// The anchor for this display: the root window on X11, a layer surface on Wayland. `None` when
    /// neither works (Wayland without `gtk-layer-shell`).
    pub fn new() -> Option<Self> {
        if is_x11() {
            return Some(Self::Root);
        }
        let layer = Layer::load()?;
        // SAFETY: GTK is initialised; the new toplevel (kind 0) is ours (GTK keeps toplevels in
        // its own list, so it is not floating); the layer calls take a window not yet shown, as
        // gtk-layer-shell requires for init; OVERLAY is 3; the handler matches map-event (widget,
        // event, data) -> gboolean.
        unsafe {
            let window = NonNull::new(gtk_window_new(0))?;
            (layer.init_for_window)(window.as_ptr());
            (layer.set_level)(window.as_ptr(), 3);
            layer.keyboard(window, KEYBOARD_NONE);
            gtk_widget_set_size_request(window.as_ptr(), 1, 1);
            gtk_widget_set_opacity(window.as_ptr(), 0.0);
            connect(window, &cstr("map-event"), on_anchor_mapped as extern "C" fn(_, _, _) -> _, ptr::null_mut());
            Some(Self::Surface { layer, window })
        }
    }

    /// Wayland: puts the surface at `margin` pixels from the left of the monitor, against the top or
    /// bottom edge (below or above a panel there), and shows it; [`crate::app::on_anchor_mapped`]
    /// runs once it is on screen. X11 has nothing to do.
    ///
    /// While it shows, the surface has the keyboard, and its menu gets the keys: the click that
    /// opens the menu was in the panel, so the compositor gives the menu no keyboard of its own.
    /// [`Anchor::hide`] gives the keyboard back.
    pub fn place(&self, vertical: Edge, left: i32) {
        let Self::Surface { layer, window } = self else { return };
        let w = window.as_ptr();
        // SAFETY: `window` is live (we own it); hiding first makes the next show map it again, so
        // map-event fires with the new place.
        unsafe {
            gtk_widget_hide(w);
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                let on = edge == Edge::Left || edge == vertical;
                (layer.set_anchor)(w, edge as c_int, Gboolean::from(on));
                (layer.set_margin)(w, edge as c_int, if edge == Edge::Left { left.max(0) } else { 0 });
            }
        }
        layer.keyboard(*window, KEYBOARD_EXCLUSIVE);
        // SAFETY: as above.
        unsafe { gtk_widget_show(w) };
    }

    /// Hides the Wayland surface when its menu closes, and gives the keyboard back.
    pub fn hide(&self) {
        if let Self::Surface { layer, window } = self {
            // SAFETY: `window` is live.
            unsafe { gtk_widget_hide(window.as_ptr()) };
            layer.keyboard(*window, KEYBOARD_NONE);
        }
    }

    /// `true` for the Wayland surface, whose menu waits until it is mapped.
    pub fn waits_for_map(&self) -> bool {
        matches!(self, Self::Surface { .. })
    }
}

impl Drop for Anchor {
    fn drop(&mut self) {
        if let Self::Surface { window, .. } = self {
            // SAFETY: we own the toplevel; destroy removes GTK's reference too.
            unsafe { gtk_widget_destroy(window.as_ptr()) };
        }
    }
}

fn current_event_time() -> u32 {
    // SAFETY: no arguments; returns GDK_CURRENT_TIME when there is no current event.
    unsafe { gtk_get_current_event_time() }
}

extern "C" fn on_stdin(_fd: c_int, cond: c_uint, _data: Gpointer) -> Gboolean {
    Gboolean::from(crate::app::on_stdin(0 != cond & (G_IO_IN | G_IO_HUP | G_IO_ERR)))
}

/// Calls [`crate::app::on_stdin`] from the main loop whenever fd 0 is readable or closed.
pub fn watch_stdin() {
    // SAFETY: fd 0 stays open for the life of the process; the callback has the exact
    // GUnixFDSourceFunc signature and uses no data.
    unsafe { g_unix_fd_add(0, G_IO_IN | G_IO_HUP | G_IO_ERR, on_stdin, ptr::null_mut()) };
}

/// An owned `GdkPixbuf`.
pub struct Pixbuf(NonNull<c_void>);

impl Pixbuf {
    /// Loads `path` scaled to fit `size`×`size` (aspect kept). `None` if it cannot be read.
    pub fn load(path: &str, size: i32) -> Option<Self> {
        let p = cstr(path);
        // SAFETY: `p` is NUL-terminated; a NULL error pointer is allowed; the result is a new
        // reference or NULL.
        NonNull::new(unsafe { gdk_pixbuf_new_from_file_at_size(p.as_ptr(), size, size, ptr::null_mut()) }).map(Self)
    }

    /// A pixbuf of `width`×`height` RGBA pixels (alpha not premultiplied, rows from the top), as
    /// [`gensystray_core::Image`] holds them. `None` if the sizes do not match the data.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        let (w, h) = (c_int::try_from(width).ok()?, c_int::try_from(height).ok()?);
        let stride = w.checked_mul(4)?;
        if w == 0 || h == 0 || rgba.len() != usize::try_from(stride).ok()? * usize::try_from(h).ok()? {
            return None;
        }
        // SAFETY: `g_bytes_new` copies `rgba.len()` bytes from a valid slice; the pixbuf takes its
        // own reference to the bytes (colorspace 0 = RGB, 8 bits, with alpha, rows of `stride`
        // bytes, which `rgba.len()` was checked against), so ours is released right after.
        unsafe {
            let bytes = g_bytes_new(rgba.as_ptr().cast(), rgba.len());
            let pixbuf = gdk_pixbuf_new_from_bytes(bytes, 0, 1, 8, w, h, stride);
            g_bytes_unref(bytes);
            NonNull::new(pixbuf).map(Self)
        }
    }

    /// A chart for the menu: tinted when it is a template, at half its pixel size (its pixels
    /// are for a screen of twice the density).
    pub fn chart(img: &gensystray_core::Image) -> Option<Self> {
        let full = Self::from_rgba(img.width, img.height, &img.tinted(gensystray_core::Image::TEMPLATE_TINT))?;
        let half = |n: u32| c_int::try_from(n / 2).unwrap_or(1).max(1);
        // SAFETY: `full` is live; 2 is GDK_INTERP_BILINEAR; the result is a new reference or NULL.
        NonNull::new(unsafe { gdk_pixbuf_scale_simple(full.0.as_ptr(), half(img.width), half(img.height), 2) })
            .map(Self)
    }
}

impl Drop for Pixbuf {
    fn drop(&mut self) {
        // SAFETY: we own the reference returned by the constructor.
        unsafe { g_object_unref(self.0.as_ptr()) };
    }
}

extern "C" fn on_icon_activate(_icon: Gpointer, _data: Gpointer) {
    crate::app::on_popup(1, current_event_time());
}

extern "C" fn on_icon_popup(_icon: Gpointer, button: c_uint, time: c_uint, _data: Gpointer) {
    crate::app::on_popup(button, time);
}

extern "C" fn on_icon_size(_icon: Gpointer, size: c_int, _data: Gpointer) -> Gboolean {
    Gboolean::from(crate::app::on_size_changed(size))
}

/// The owned `GtkStatusIcon`.
pub struct StatusIcon(NonNull<c_void>);

impl StatusIcon {
    /// Creates the icon and connects `activate`, `popup-menu` and `size-changed`.
    pub fn new() -> Option<Self> {
        // SAFETY: GTK is initialised; the result is a new reference or NULL.
        let icon = NonNull::new(unsafe { gtk_status_icon_new() })?;
        // SAFETY: `icon` is live, and each handler matches its signal's signature:
        // activate (icon, data), popup-menu (icon, guint, guint, data), size-changed (icon, gint, data) -> gboolean.
        unsafe {
            connect(icon, &cstr("activate"), on_icon_activate as extern "C" fn(_, _), ptr::null_mut());
            connect(icon, &cstr("popup-menu"), on_icon_popup as extern "C" fn(_, _, _, _), ptr::null_mut());
            connect(icon, &cstr("size-changed"), on_icon_size as extern "C" fn(_, _, _) -> _, ptr::null_mut());
        }
        Some(Self(icon))
    }

    pub fn set_file(&self, path: &str) {
        let p = cstr(path);
        // SAFETY: `self.0` is live; `p` is NUL-terminated and copied by GTK.
        unsafe { gtk_status_icon_set_from_file(self.0.as_ptr(), p.as_ptr()) };
    }

    pub fn set_icon_name(&self, name: &str) {
        let n = cstr(name);
        // SAFETY: as in `set_file`.
        unsafe { gtk_status_icon_set_from_icon_name(self.0.as_ptr(), n.as_ptr()) };
    }

    pub fn set_pixbuf(&self, pixbuf: &Pixbuf) {
        // SAFETY: both objects are live; GTK takes its own reference to the pixbuf.
        unsafe { gtk_status_icon_set_from_pixbuf(self.0.as_ptr(), pixbuf.0.as_ptr()) };
    }

    pub fn set_title(&self, title: &str) {
        let t = cstr(title);
        // SAFETY: as in `set_file`.
        unsafe { gtk_status_icon_set_title(self.0.as_ptr(), t.as_ptr()) };
    }

    pub fn set_tooltip(&self, text: Option<&str>) {
        match text {
            Some(t) => {
                let t = cstr(t);
                // SAFETY: as in `set_file`.
                unsafe { gtk_status_icon_set_tooltip_text(self.0.as_ptr(), t.as_ptr()) };
            }
            // SAFETY: `self.0` is live.
            None => unsafe { gtk_status_icon_set_has_tooltip(self.0.as_ptr(), 0) },
        }
    }

    /// The size the tray gives the icon; 0 before it is embedded.
    pub fn size(&self) -> i32 {
        // SAFETY: `self.0` is live.
        unsafe { gtk_status_icon_get_size(self.0.as_ptr()) }
    }
}

impl Drop for StatusIcon {
    fn drop(&mut self) {
        // SAFETY: we own the reference from `gtk_status_icon_new`; the handlers use no data.
        unsafe { g_object_unref(self.0.as_ptr()) };
    }
}

extern "C" fn on_item_activate(_item: Gpointer, data: Gpointer) {
    crate::app::on_item(data.addr());
}

extern "C" fn on_menu_deactivate(_menu: Gpointer, _data: Gpointer) {
    crate::app::on_menu_closed();
}

/// Control, Alt, Super, Hyper and Meta: with any of them held, a key is not an item's key.
const COMMAND_MODIFIERS: c_uint = (1 << 2) | (1 << 3) | (1 << 26) | (1 << 27) | (1 << 28);

extern "C" fn on_menu_key(shell: Gpointer, event: Gpointer, _data: Gpointer) -> Gboolean {
    let (mut keyval, mut state) = (0, 0);
    // SAFETY: GTK passes a live key event for the duration of the handler; both getters only
    // write into our integers.
    let ok =
        unsafe { gdk_event_get_keyval(event, &raw mut keyval) != 0 && gdk_event_get_state(event, &raw mut state) != 0 };
    if !ok || 0 != state & COMMAND_MODIFIERS {
        return 0;
    }
    // SAFETY: a pure conversion; 0 means no character.
    let Some(key) = char::from_u32(unsafe { gdk_keyval_to_unicode(keyval) }).filter(char::is_ascii_alphanumeric) else {
        return 0;
    };
    let Some(target) = crate::app::menu_key(shell.addr(), key.to_ascii_lowercase()) else { return 0 };
    target.activate();
    1
}

/// The entry that a key runs, in the menu (or submenu) where it was pressed.
#[derive(Debug, Clone, Copy)]
pub struct KeyTarget {
    shell: NonNull<c_void>,
    item: NonNull<c_void>,
}

impl KeyTarget {
    /// Runs the entry (its `activate` handler reports the click) and closes the menu.
    pub fn activate(self) {
        // SAFETY: both belong to the menu tree of a live [`Menu`] (the caller found them in it on
        // this turn of the main loop); force_deactivate closes the whole menu as a click would.
        unsafe { gtk_menu_shell_activate_item(self.shell.as_ptr(), self.item.as_ptr(), 1) };
    }
}

/// An owned `GtkMenu` tree.
///
/// `labelled` holds every Action, Label and Submenu item in pre-order (a submenu before its
/// children). The items belong to `root`, which this type keeps alive, so they stay valid until drop.
pub struct Menu {
    root: NonNull<c_void>,
    labelled: Vec<NonNull<c_void>>,
    /// The widgets of every chart, in pre-order; they belong to `root` too.
    charts: Vec<ChartParts>,
    /// The items' keys: in which menu (root or submenu) a key runs which item.
    keys: Vec<KeyEntry>,
}

#[derive(Debug, Clone, Copy)]
struct KeyEntry {
    key: char,
    target: KeyTarget,
}

impl Menu {
    /// Builds a menu. Action items report their pre-order action index to [`crate::app::on_item`].
    pub fn build(nodes: &[MenuNode]) -> Option<Self> {
        // SAFETY: GTK is initialised; the new menu is floating and `g_object_ref_sink` makes the
        // reference ours.
        let root = NonNull::new(unsafe { g_object_ref_sink(gtk_menu_new()) })?;
        let mut menu = Self { root, labelled: Vec::new(), charts: Vec::new(), keys: Vec::new() };
        let mut next_action = 0;
        menu.fill(root, nodes, &mut next_action);
        // SAFETY: `root` is live; GtkMenuShell::deactivate is (shell, data).
        unsafe {
            gtk_widget_show_all(root.as_ptr());
            connect(root, &cstr("deactivate"), on_menu_deactivate as extern "C" fn(_, _), ptr::null_mut());
        }
        Some(menu)
    }

    fn fill(&mut self, shell: NonNull<c_void>, nodes: &[MenuNode], next_action: &mut usize) {
        let activate = cstr("activate");
        // SAFETY: `shell` is a live menu of this tree; the handler matches key-press-event
        // (widget, GdkEventKey*, data) -> gboolean and uses no data.
        unsafe {
            connect(shell, &cstr("key-press-event"), on_menu_key as extern "C" fn(_, _, _) -> _, ptr::null_mut());
        }
        for n in nodes {
            let item = match n {
                // SAFETY: GTK is initialised; the label is copied.
                MenuNode::Action { label, .. } | MenuNode::Label(label) | MenuNode::Submenu { label, .. } => unsafe {
                    gtk_menu_item_new_with_label(cstr(label).as_ptr())
                },
                // SAFETY: GTK is initialised.
                MenuNode::Separator => unsafe { gtk_separator_menu_item_new() },
                // SAFETY: GTK is initialised.
                MenuNode::Chart(_) => unsafe { gtk_menu_item_new() },
            };
            let Some(item) = NonNull::new(item) else { continue };
            // SAFETY: `shell` is a live menu owned by `self.root`; it sinks the floating item.
            unsafe { gtk_menu_shell_append(shell.as_ptr(), item.as_ptr()) };
            match n {
                MenuNode::Action { key, .. } => {
                    self.labelled.push(item);
                    self.add_key(shell, item, *key, true);
                    let data = ptr::without_provenance_mut::<c_void>(*next_action);
                    *next_action += 1;
                    // SAFETY: `item` is live; GtkMenuItem::activate is (item, data). `data` is an
                    // index, never dereferenced.
                    unsafe { connect(item, &activate, on_item_activate as extern "C" fn(_, _), data) };
                }
                MenuNode::Label(_) => {
                    self.labelled.push(item);
                    // SAFETY: `item` is live.
                    unsafe { gtk_widget_set_sensitive(item.as_ptr(), 0) };
                }
                MenuNode::Submenu { children, .. } => {
                    self.labelled.push(item);
                    // SAFETY: GTK is initialised; the item sinks and owns the floating submenu.
                    let Some(sub) = NonNull::new(unsafe { gtk_menu_new() }) else { continue };
                    // SAFETY: both are live.
                    unsafe { gtk_menu_item_set_submenu(item.as_ptr(), sub.as_ptr()) };
                    self.fill(sub, children, next_action);
                }
                MenuNode::Chart(row) => {
                    if let Some(parts) = chart_row(item, row) {
                        self.charts.push(parts);
                    }
                    if row.action.is_some() {
                        self.add_key(shell, item, row.key, false);
                        // a click on the chart runs its item; in the same order as `app::actions`
                        let data = ptr::without_provenance_mut::<c_void>(*next_action);
                        *next_action += 1;
                        // SAFETY: as for an Action item above.
                        unsafe { connect(item, &activate, on_item_activate as extern "C" fn(_, _), data) };
                    }
                }
                MenuNode::Separator => {}
            }
        }
    }

    /// Records that `key` runs `item` in `shell`, the first item with it winning; `shown` puts the
    /// key at the right of the entry's label.
    fn add_key(&mut self, shell: NonNull<c_void>, item: NonNull<c_void>, key: Option<char>, shown: bool) {
        let Some(key) = key else { return };
        if self.keys.iter().any(|k| k.key == key && k.target.shell == shell) {
            return;
        }
        self.keys.push(KeyEntry { key, target: KeyTarget { shell, item } });
        if shown {
            // SAFETY: an entry made with gtk_menu_item_new_with_label holds a GtkAccelLabel; the
            // call only sets the text it shows (no accelerator is installed); no modifiers.
            unsafe {
                let label = gtk_bin_get_child(item.as_ptr());
                if !label.is_null() {
                    gtk_accel_label_set_accel(label, gdk_unicode_to_keyval(u32::from(key.to_ascii_uppercase())), 0);
                }
            }
        }
    }

    /// The item that `key` runs in the menu `shell` (given as its address), if any.
    pub fn key_target(&self, shell: usize, key: char) -> Option<KeyTarget> {
        self.keys.iter().find(|k| k.key == key && k.target.shell.as_ptr().addr() == shell).map(|k| k.target)
    }

    /// Shows `row` in the `i`-th chart (pre-order), which has the same text or none. Out of range
    /// is ignored.
    pub fn set_chart(&self, i: usize, row: &gensystray_core::ChartRow) {
        let Some(parts) = self.charts.get(i) else { return };
        if let Some(pixbuf) = Pixbuf::chart(&row.image) {
            // SAFETY: the image belongs to `self.root`, which is alive while `self` is; it takes
            // its own reference to the pixbuf.
            unsafe { gtk_image_set_from_pixbuf(parts.image.as_ptr(), pixbuf.0.as_ptr()) };
        }
        if let (Some(text), Some(t)) = (parts.text, &row.text) {
            // SAFETY: the label belongs to `self.root`; the text is copied.
            unsafe { gtk_label_set_text(text.as_ptr(), cstr(t).as_ptr()) };
        }
        let axes = row.axes.clone().unwrap_or_default();
        let (y, x) = (axes.y.unwrap_or_default(), axes.x.unwrap_or_default());
        for (label, t) in parts.scale.iter().zip([&y.0, &y.1, &x.0, &x.1]) {
            if let Some(label) = label {
                set_small(*label, t);
            }
        }
    }

    /// Changes the label of the `i`-th labelled item (pre-order). Out of range is ignored.
    pub fn set_label(&self, i: usize, label: &str) {
        if let Some(item) = self.labelled.get(i) {
            let l = cstr(label);
            // SAFETY: the item belongs to `self.root`, which is alive while `self` is.
            unsafe { gtk_menu_item_set_label(item.as_ptr(), l.as_ptr()) };
        }
    }

    /// `true` while the menu is popped up.
    pub fn is_open(&self) -> bool {
        // SAFETY: `self.root` is live.
        0 != unsafe { gtk_widget_get_visible(self.root.as_ptr()) }
    }

    /// Pops the menu up below (or above) the status icon.
    pub fn popup(&self, icon: &StatusIcon, button: u32, time: u32) {
        let pos: GtkMenuPositionFunc = gtk_status_icon_position_menu;
        // SAFETY: menu and icon are live; the position function receives the icon as data, as
        // GTK documents for gtk_status_icon_position_menu.
        unsafe {
            gtk_menu_popup(
                self.root.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                Some(pos),
                icon.0.as_ptr(),
                button,
                time,
            );
        }
    }
}

impl Menu {
    /// Pops the menu up at `x`, `y` (X11: a point of the screen; Wayland: below or above the
    /// anchor surface, which [`Anchor::place`] put there). The menu opens away from the `vertical`
    /// edge, and GTK flips or slides it to keep it on screen.
    pub fn popup_at(&self, anchor: &Anchor, x: i32, y: i32, vertical: Edge) {
        let (from, to) = match vertical {
            Edge::Bottom => (GRAVITY_NORTH_WEST, GRAVITY_SOUTH_WEST),
            _ => (GRAVITY_SOUTH_WEST, GRAVITY_NORTH_WEST),
        };
        match anchor {
            Anchor::Root => {
                let rect = Rect { x, y, width: 1, height: 1 };
                // SAFETY: the menu and the root window are live; GTK copies the rectangle; no
                // trigger event (the click came over D-Bus), so GTK grabs the pointer itself.
                unsafe {
                    gtk_menu_popup_at_rect(
                        self.root.as_ptr(),
                        gdk_get_default_root_window(),
                        &raw const rect,
                        from,
                        to,
                        ptr::null_mut(),
                    );
                }
            }
            // SAFETY: the menu and the anchor window are live; no trigger event, as above.
            Anchor::Surface { window, .. } => unsafe {
                gtk_menu_popup_at_widget(self.root.as_ptr(), window.as_ptr(), from, to, ptr::null_mut());
            },
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: we own one reference to `root`; destroy pops it down and frees its children,
        // then the unref drops our reference.
        unsafe {
            gtk_widget_destroy(self.root.as_ptr());
            g_object_unref(self.root.as_ptr());
        }
    }
}

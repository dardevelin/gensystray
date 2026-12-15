// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Line protocol between the daemon and a tray helper program (`gensystray-xembed`).
//!
//! Daemon → helper (stdin), one snapshot per `commit`:
//! ```text
//! title <text>
//! tooltip <text>              (absent = no tooltip)
//! bar <text>                  (absent = no bar text; the helper shows it as the first tooltip line)
//! icon default | icon file <path> | icon theme <name> | icon error [<path>]
//! icon image <width> <height> <template 0|1> <RGBA bytes in hex>
//! item <generation> <idx> <label>
//! label <text>
//! sep
//! sub <label>
//! end
//! key <c>                     (the key of the item or chart line just before)
//! commit
//! ```
//! and, to a helper started with `--popup`, a request to show the menu at a point on the screen
//! (where the tray was clicked; `0 0` when the tray did not say):
//! ```text
//! popup <x> <y>
//! ```
//! Helper → daemon (stdout), one message per line ([`decode_helper`]):
//! ```text
//! activate <generation> <idx>   a menu entry was clicked
//! opened                        the menu is being shown
//! ```
//!
//! Fields are escaped: `\\` → `\\\\`, newline → `\\n`, tab → `\\t`, CR → `\\r`, so every record is one line.
//!
//! The helper exits with [`EXIT_NO_DISPLAY`] when it cannot open the display: the session is over
//! (or never started), and the daemon exits as well instead of restarting the helper forever.

use std::fmt::Write as _;

/// The helper's exit code when it cannot open the display.
pub const EXIT_NO_DISPLAY: u8 = 3;

/// The exit code of `gensystray-xembed --popup-probe` when it cannot place a menu of its own on
/// this desktop (a Wayland compositor without the layer-shell protocol, such as GNOME's).
pub const EXIT_NO_POPUP: u8 = 4;

use std::sync::Arc;

use crate::ActionId;
use crate::menu::{Axes, ChartRow, Icon, Image, MenuNode, TrayModel};

/// Largest image the decoder accepts, in pixels on a side.
const MAX_IMAGE_SIDE: u32 = 512;

/// A line longer than this is a protocol error: it is dropped, up to its end.
pub const MAX_LINE: usize = 1 << 20;

/// Cuts a byte stream into protocol lines. A line longer than [`MAX_LINE`] is dropped whole: the
/// bytes up to its newline are skipped, never read as a line of their own.
#[derive(Debug, Default)]
pub struct Lines {
    partial: Vec<u8>,
    /// The start of the current line was dropped: skip to its newline.
    skipping: bool,
}

impl Lines {
    /// The complete lines in `bytes` (invalid UTF-8 replaced), and whether a line was dropped.
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<String>, bool) {
        let mut out = Vec::new();
        let mut dropped = false;
        for chunk in bytes.split_inclusive(|&b| b'\n' == b) {
            let (body, ends) = match chunk.split_last() {
                Some((b'\n', body)) => (body, true),
                _ => (chunk, false),
            };
            if !self.skipping {
                self.partial.extend_from_slice(body);
                if self.partial.len() > MAX_LINE {
                    self.partial.clear();
                    self.skipping = true;
                    dropped = true;
                }
            }
            if ends {
                if !self.skipping {
                    out.push(String::from_utf8_lossy(&self.partial).into_owned());
                }
                self.partial.clear();
                self.skipping = false;
            }
        }
        (out, dropped)
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// `<width> <height> <template> <hex>` of an `icon image` line; `None` when malformed.
fn decode_image(arg: &str) -> Option<Image> {
    let mut p = arg.split(' ');
    let (width, height): (u32, u32) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?);
    let template = match p.next()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return None;
    }
    let rgba = unhex(p.next()?)?;
    (rgba.len() == (width * height * 4) as usize).then_some(Image { width, height, rgba, template })
}

/// `<width> <height> <0|1 template> <hex RGBA>`, as [`decode_image`] reads it.
fn image_arg(img: &Image) -> String {
    format!("{} {} {} {}", img.width, img.height, u8::from(img.template), hex(&img.rgba))
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

fn unesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('n') => o.push('\n'),
            Some('t') => o.push('\t'),
            Some('r') => o.push('\r'),
            Some(other) => o.push(other),
            None => o.push('\\'),
        }
    }
    o
}

/// `key <c>` after an entry or a chart that has one. A key is a letter or digit, so it needs no
/// escaping; anything else is left out.
fn key_line(out: &mut String, key: Option<char>) {
    if let Some(k) = key.filter(char::is_ascii_alphanumeric) {
        let _ = writeln!(out, "key {k}");
    }
}

/// Encodes a full snapshot, ending with `commit\n`.
pub fn encode(m: &TrayModel) -> String {
    fn nodes(out: &mut String, ns: &[MenuNode]) {
        for n in ns {
            match n {
                MenuNode::Action { label, action, key } => {
                    let _ = writeln!(out, "item {} {} {}", action.generation, action.idx, esc(label));
                    key_line(out, *key);
                }
                MenuNode::Label(l) => {
                    let _ = writeln!(out, "label {}", esc(l));
                }
                MenuNode::Separator => out.push_str("sep\n"),
                MenuNode::Submenu { label, children } => {
                    let _ = writeln!(out, "sub {}", esc(label));
                    nodes(out, children);
                    out.push_str("end\n");
                }
                MenuNode::Chart(row) => {
                    // `chart <-|above|below> <image> [text]`
                    let place = match (&row.text, row.below) {
                        (None, _) => "-",
                        (Some(_), false) => "above",
                        (Some(_), true) => "below",
                    };
                    let text = row.text.as_deref().map(esc).unwrap_or_default();
                    // `-` when a click does nothing, else `generation:idx`
                    let action = row.action.map_or("-".to_owned(), |a| format!("{}:{}", a.generation, a.idx));
                    let _ = writeln!(out, "chart {place} {action} {} {text}", image_arg(&row.image));
                    key_line(out, row.key);
                    // `axes top bottom left right x_title y_title`, tab-separated; empty is none
                    if let Some(a) = &row.axes {
                        let pair = |p: &Option<(String, String)>| p.clone().unwrap_or_default();
                        let ((top, bottom), (left, right)) = (pair(&a.y), pair(&a.x));
                        let title = |t: &Option<String>| t.clone().unwrap_or_default();
                        let fields = [top, bottom, left, right, title(&a.x_title), title(&a.y_title)];
                        let fields: Vec<String> = fields.iter().map(|f| esc(f)).collect();
                        let _ = writeln!(out, "axes {}", fields.join("\t"));
                    }
                }
            }
        }
    }
    let mut out = format!("title {}\n", esc(&m.title));
    if let Some(t) = &m.tooltip {
        let _ = writeln!(out, "tooltip {}", esc(t));
    }
    if let Some(b) = &m.bar_text {
        let _ = writeln!(out, "bar {}", esc(b));
    }
    let _ = match &m.icon {
        Icon::Default => writeln!(out, "icon default"),
        Icon::File(p) => writeln!(out, "icon file {}", esc(p)),
        Icon::Theme(n) => writeln!(out, "icon theme {}", esc(n)),
        Icon::Error(None) => writeln!(out, "icon error"),
        Icon::Error(Some(p)) => writeln!(out, "icon error {}", esc(p)),
        Icon::Image(img) => writeln!(out, "icon image {}", image_arg(img)),
    };
    nodes(&mut out, &m.menu);
    out.push_str("commit\n");
    out
}

/// Incremental decoder: feed lines; returns a model on each `commit`.
#[derive(Debug, Default)]
pub struct Decoder {
    title: String,
    tooltip: Option<String>,
    bar_text: Option<String>,
    icon: Option<Icon>,
    stack: Vec<(String, Vec<MenuNode>)>,
    root: Vec<MenuNode>,
}

impl Decoder {
    fn level(&mut self) -> &mut Vec<MenuNode> {
        match self.stack.last_mut() {
            Some((_, v)) => v,
            None => &mut self.root,
        }
    }

    /// Feeds one line (without the newline). Unknown or malformed lines are ignored.
    pub fn line(&mut self, line: &str) -> Option<TrayModel> {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        match cmd {
            "title" => self.title = unesc(rest),
            "tooltip" => self.tooltip = Some(unesc(rest)),
            "bar" => self.bar_text = Some(unesc(rest)),
            "icon" => {
                let (kind, arg) = rest.split_once(' ').unwrap_or((rest, ""));
                self.icon = Some(match kind {
                    "file" => Icon::File(unesc(arg)),
                    "theme" => Icon::Theme(unesc(arg)),
                    "error" if arg.is_empty() => Icon::Error(None),
                    "error" => Icon::Error(Some(unesc(arg))),
                    "image" => decode_image(arg).map_or(Icon::Default, |i| Icon::Image(Arc::new(i))),
                    _ => Icon::Default,
                });
            }
            "item" => {
                let mut p = rest.splitn(3, ' ');
                let (Some(g), Some(i), label) = (p.next(), p.next(), p.next().unwrap_or("")) else { return None };
                let (Ok(generation), Ok(idx)) = (g.parse(), i.parse()) else { return None };
                let node = MenuNode::Action { label: unesc(label), action: ActionId { generation, idx }, key: None };
                self.level().push(node);
            }
            "label" => {
                let node = MenuNode::Label(unesc(rest));
                self.level().push(node);
            }
            "sep" => self.level().push(MenuNode::Separator),
            "chart" => {
                let p: Vec<&str> = rest.splitn(7, ' ').collect();
                if let [place, action, w, h, t, hex, text @ ..] = p.as_slice()
                    && let Some(img) = decode_image(&format!("{w} {h} {t} {hex}"))
                {
                    let action = action
                        .split_once(':')
                        .and_then(|(g, i)| Some(ActionId { generation: g.parse().ok()?, idx: i.parse().ok()? }));
                    let text = text.first().map(|t| unesc(t));
                    let (text, below) = match *place {
                        "above" => (text, false),
                        "below" => (text, true),
                        _ => (None, false),
                    };
                    let row = ChartRow { image: Arc::new(img), text, below, axes: None, action, key: None };
                    self.level().push(MenuNode::Chart(row));
                }
            }
            "axes" => {
                let f: Vec<String> = rest.split('\t').map(unesc).collect();
                if let [top, bottom, left, right, x_title, y_title] = f.as_slice()
                    && let Some(MenuNode::Chart(row)) = self.level().last_mut()
                {
                    let pair =
                        |a: &String, b: &String| (!a.is_empty() || !b.is_empty()).then(|| (a.clone(), b.clone()));
                    let title = |t: &String| (!t.is_empty()).then(|| t.clone());
                    row.axes = Some(Axes {
                        y: pair(top, bottom),
                        x: pair(left, right),
                        x_title: title(x_title),
                        y_title: title(y_title),
                    });
                }
            }
            "key" => {
                let mut c = rest.chars();
                if let (Some(k), None) = (c.next(), c.next())
                    && k.is_ascii_alphanumeric()
                {
                    match self.level().last_mut() {
                        Some(MenuNode::Action { key, .. }) => *key = Some(k),
                        Some(MenuNode::Chart(row)) => row.key = Some(k),
                        _ => {}
                    }
                }
            }
            "sub" => self.stack.push((unesc(rest), Vec::new())),
            "end" => {
                if let Some((label, children)) = self.stack.pop() {
                    self.level().push(MenuNode::Submenu { label, children });
                }
            }
            "commit" => {
                while let Some((label, children)) = self.stack.pop() {
                    self.level().push(MenuNode::Submenu { label, children });
                }
                let m = TrayModel {
                    id: String::new(),
                    title: std::mem::take(&mut self.title),
                    icon: self.icon.take().unwrap_or(Icon::Default),
                    tooltip: self.tooltip.take(),
                    bar_text: self.bar_text.take(),
                    menu: std::mem::take(&mut self.root),
                };
                return Some(m);
            }
            _ => {}
        }
        None
    }
}

/// Encodes a click report from the helper.
pub fn encode_activate(a: ActionId) -> String {
    format!("activate {} {}\n", a.generation, a.idx)
}

/// Parses a click report.
pub fn decode_activate(line: &str) -> Option<ActionId> {
    let mut p = line.strip_prefix("activate ")?.split(' ');
    Some(ActionId { generation: p.next()?.trim().parse().ok()?, idx: p.next()?.trim().parse().ok()? })
}

/// Asks a `--popup` helper to show its menu at `x`, `y` (screen coordinates).
pub fn encode_popup(x: i32, y: i32) -> String {
    format!("popup {x} {y}\n")
}

/// Parses a popup request.
pub fn decode_popup(line: &str) -> Option<(i32, i32)> {
    let (x, y) = line.strip_prefix("popup ")?.trim_end().split_once(' ')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

/// The helper's report that its menu is being shown.
pub fn encode_opened() -> &'static str {
    "opened\n"
}

/// One message from the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperMsg {
    /// A menu entry was clicked.
    Activate(ActionId),
    /// The menu is being shown.
    Opened,
}

/// Parses one line of helper output (without the newline). Unknown or malformed lines give `None`.
pub fn decode_helper(line: &str) -> Option<HelperMsg> {
    if "opened" == line.trim_end() {
        return Some(HelperMsg::Opened);
    }
    decode_activate(line).map(HelperMsg::Activate)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 2026-12-15 review: the helper dropped a line longer than its limit, and read the rest of
    /// that line, after the next read, as a line of its own: text inside a label became a record.
    #[test]
    fn an_overlong_line_is_dropped_up_to_its_newline() {
        let mut lines = Lines::default();
        let mut long = b"item 1 7 ".to_vec();
        long.extend(std::iter::repeat_n(b'A', MAX_LINE + 10));
        assert_eq!(lines.feed(&long), (vec![], true));
        assert_eq!(lines.feed(b"AAAA item 1 99 forged"), (vec![], false));
        assert_eq!(lines.feed(b"\nsep\nite"), (vec!["sep".to_owned()], false));
        assert_eq!(lines.feed(b"m 1 2 x\r\n\n"), (vec!["item 1 2 x\r".to_owned(), String::new()], false));
        // a line of exactly the limit is kept
        let mut edge = vec![b'x'; MAX_LINE];
        edge.push(b'\n');
        assert_eq!(lines.feed(&edge).0.len(), 1);
    }

    #[test]
    fn popup_requests_round_trip() {
        assert_eq!(decode_popup(&encode_popup(1200, -4)), Some((1200, -4)));
        assert_eq!(decode_popup("popup 1 x"), None);
        assert_eq!(decode_popup("title popup 1 2"), None);
    }

    #[test]
    fn round_trips_a_model() {
        let m = TrayModel {
            id: String::new(),
            title: "T".into(),
            icon: Icon::File("/a b/i.png".into()),
            tooltip: Some("multi\nline\ttab\\".into()),
            bar_text: Some("42%\nnext".into()),
            menu: vec![
                MenuNode::Action { label: "A".into(), action: ActionId { generation: 3, idx: 0 }, key: Some('a') },
                MenuNode::Separator,
                MenuNode::Submenu {
                    label: "S".into(),
                    children: vec![
                        MenuNode::Label("h".into()),
                        MenuNode::Action { label: "x y".into(), action: ActionId { generation: 3, idx: 1 }, key: None },
                    ],
                },
            ],
        };
        let mut d = Decoder::default();
        let mut got = None;
        for l in encode(&m).lines() {
            if let Some(x) = d.line(l) {
                got = Some(x);
            }
        }
        assert_eq!(got.unwrap(), m);
        assert!(encode(&m).contains("bar 42%\\nnext\n"));
    }

    #[test]
    fn an_image_icon_round_trips_and_a_bad_one_is_refused() {
        let img = Image { width: 2, height: 1, rgba: vec![0, 1, 2, 3, 250, 251, 252, 253], template: true };
        let m = TrayModel {
            id: String::new(),
            title: "T".into(),
            icon: Icon::Image(Arc::new(img.clone())),
            tooltip: None,
            bar_text: None,
            menu: vec![
                MenuNode::Label("CPU".into()),
                MenuNode::Chart(ChartRow {
                    image: Arc::new(img.clone()),
                    text: None,
                    below: false,
                    axes: None,
                    action: Some(ActionId { generation: 3, idx: 4 }),
                    key: Some('c'),
                }),
                MenuNode::Chart(ChartRow {
                    image: Arc::new(img.clone()),
                    text: Some("GPU 5%\tx".into()),
                    below: true,
                    axes: Some(Axes {
                        y: Some(("100".into(), "0".into())),
                        x: Some(("-1m".into(), "now".into())),
                        x_title: None,
                        y_title: Some("°C\tx".into()),
                    }),
                    action: None,
                    key: None,
                }),
            ],
        };
        let text = encode(&m);
        assert!(text.contains("icon image 2 1 1 00010203fafbfcfd\n"), "{text}");
        assert!(text.contains("chart - 3:4 2 1 1 00010203fafbfcfd \n"), "{text}");
        assert!(text.contains("chart below - 2 1 1 00010203fafbfcfd GPU 5%\\tx\n"), "{text}");
        let mut d = Decoder::default();
        let got = text.lines().find_map(|l| d.line(l)).unwrap();
        assert_eq!(got.icon, Icon::Image(Arc::new(img)));
        assert_eq!(got.menu, m.menu, "a menu chart round-trips too");
        for bad in ["2 1 1 0001", "2 1 2 00010203fafbfcfd", "0 0 1 ", "9999 1 0 00", "2 1 1 zz010203fafbfcfd"] {
            assert_eq!(decode_image(bad), None, "{bad}");
        }
    }

    #[test]
    fn bar_text_does_not_leak_into_the_next_snapshot() {
        let mut d = Decoder::default();
        for l in ["bar x", "commit"] {
            d.line(l);
        }
        assert_eq!(d.line("commit").unwrap().bar_text, None);
    }

    #[test]
    fn activate_round_trip() {
        let a = ActionId { generation: 7, idx: 42 };
        assert_eq!(decode_activate(encode_activate(a).trim_end()), Some(a));
        assert_eq!(decode_activate("garbage"), None);
    }

    #[test]
    fn helper_messages_decode() {
        let a = ActionId { generation: 1, idx: 2 };
        assert_eq!(decode_helper(encode_activate(a).trim_end()), Some(HelperMsg::Activate(a)));
        assert_eq!(decode_helper(encode_opened().trim_end()), Some(HelperMsg::Opened));
        assert_eq!(decode_helper("opened extra"), None);
        assert_eq!(decode_helper(""), None);
    }
}

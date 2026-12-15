// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! State → menu model. A pure function: it reads an instance and returns the model together with
//! the actions behind its entries.
//!
//! Action ids are derived from the action itself (a hash of what the entry does), so the same menu
//! always gets the same ids, and clicks map back through the table of the last render. The id also
//! carries the config generation, so a click from before a reload is dropped.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use gensystray_config::model::{ChartLabel, ItemKind, Rest, SeparatorStyle};
use gensystray_config::template::Vars;

use super::{Action, Inst};
use crate::glob;
use crate::menu::{ChartRow, Icon, MenuNode, TrayModel};
use crate::{ActionId, Env};

/// Most config messages listed in the menu.
const MAX_MESSAGES: usize = 8;

pub(super) struct Ctx<'a> {
    pub generation: u32,
    pub error: Option<&'a str>,
    pub warnings: &'a [String],
    pub undo: bool,
    pub env: &'a Env,
    pub update: Option<&'a crate::update::Update>,
}

struct Builder {
    generation: u32,
    actions: HashMap<u64, Action>,
}

impl Builder {
    /// The id of `a`: the 64-bit hash of the action itself, so it is the same in every menu that
    /// shows `a`, whatever else the menu holds. Two different actions with one hash (never seen;
    /// 2^64 tries to search for) leave the later one without an id: it shows but runs nothing,
    /// rather than one of them running the other.
    fn id(&mut self, a: Action) -> Option<ActionId> {
        let mut h = DefaultHasher::new();
        a.hash(&mut h);
        let idx = h.finish();
        match self.actions.get(&idx) {
            Some(existing) if *existing != a => return None,
            Some(_) => {}
            None => {
                self.actions.insert(idx, a);
            }
        }
        Some(ActionId { generation: self.generation, idx })
    }

    fn entry(&mut self, label: String, a: Action) -> MenuNode {
        self.keyed(label, a, None)
    }

    /// An entry with the item's `key`.
    fn keyed(&mut self, label: String, a: Action, key: Option<char>) -> MenuNode {
        match self.id(a) {
            Some(action) => MenuNode::Action { label, action, key },
            None => MenuNode::Label(label),
        }
    }
}

/// `path:12:5: message` → `line 12: message`.
fn short_location(s: &str) -> String {
    let b = s.as_bytes();
    for (i, _) in s.match_indices(':') {
        let rest = &s[i + 1..];
        let line_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if line_len == 0 || b.get(i + 1 + line_len) != Some(&b':') {
            continue;
        }
        let after = &rest[line_len + 1..];
        let col_len = after.bytes().take_while(u8::is_ascii_digit).count();
        if let Some(msg) = after[col_len..].strip_prefix(": ") {
            return format!("line {}: {msg}", &rest[..line_len]);
        }
    }
    s.to_owned()
}

/// The messages of rendered diagnostics (`error: …` / `--> file:12:5`) as `line 12: …`.
pub(super) fn summarize(diags: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    for line in diags.lines() {
        let t = line.trim();
        if let Some(msg) = t.strip_prefix("error: ").or_else(|| t.strip_prefix("warning: ")) {
            if let Some(p) = pending.take() {
                out.push(p);
            }
            pending = Some(msg.to_owned());
        } else if let (Some(loc), Some(msg)) = (t.strip_prefix("--> "), pending.as_ref()) {
            let line_no = loc.rsplit(':').nth(1).filter(|n| n.bytes().all(|b| b.is_ascii_digit()));
            out.push(line_no.map_or_else(|| msg.clone(), |n| format!("line {n}: {msg}")));
            pending = None;
        }
    }
    out.extend(pending);
    if out.is_empty() {
        out.extend(diags.lines().map(str::trim).filter(|l| !l.is_empty()).map(short_location));
    }
    out
}

/// Long lists: the first `limit` entries, then one "More…" submenu with all the rest, or (with
/// `more` off) nothing more.
fn limited(mut nodes: Vec<MenuNode>, show: Option<usize>, rest: Rest) -> Vec<MenuNode> {
    let Some(show) = show.filter(|s| nodes.len() > *s) else { return nodes };
    let hidden = nodes.split_off(show.max(1));
    if rest == Rest::More {
        nodes.push(MenuNode::Submenu { label: "More…".into(), children: hidden });
    }
    nodes
}

pub(super) fn render(inst: &Inst, ctx: &Ctx<'_>) -> (TrayModel, HashMap<u64, Action>) {
    let mut b = Builder { generation: ctx.generation, actions: HashMap::new() };
    let mut menu = Vec::new();
    config_messages(inst, ctx, &mut b, &mut menu);
    for si in 0..inst.cfg.sections.len() {
        let body = section_body(inst, si, &mut b);
        let sec = &inst.cfg.sections[si];
        match &sec.label {
            None => menu.extend(body),
            Some(label) if !sec.expanded => menu.push(MenuNode::Submenu { label: label.clone(), children: body }),
            Some(label) => {
                if sec.lines.top() {
                    menu.push(MenuNode::Separator);
                }
                if sec.show_label {
                    menu.push(MenuNode::Label(label.clone()));
                }
                menu.extend(body);
                if sec.lines.bottom() {
                    menu.push(MenuNode::Separator);
                }
            }
        }
    }
    let tray = &inst.cfg.tray;
    if let Some(u) = ctx.update.filter(|_| tray.update_check) {
        let mut children: Vec<MenuNode> = u.how.iter().map(|h| MenuNode::Label(h.clone())).collect();
        children.push(b.entry("Release notes".into(), Action::OpenUpdate));
        menu.push(MenuNode::Submenu { label: format!("Update available: {}", u.version), children });
    }
    if let Some(label) = &tray.open_config
        && ctx.env.config_file.is_some()
    {
        menu.push(b.entry(label.clone(), Action::OpenConfig));
    }
    if ctx.undo {
        menu.push(b.entry("Undo last config change".into(), Action::Undo));
    }
    menu.push(b.entry(tray.exit_label.clone().unwrap_or_else(|| "Exit".into()), Action::Exit));

    let (icon, tooltip) = if let Some(e) = ctx.error {
        let first = summarize(e).into_iter().next().unwrap_or_default();
        (Icon::Error(tray.error_icon.clone()), Some(format!("config error: {first}")))
    } else {
        let resolve = |s: &str| Icon::resolve(s, ctx.env.home.as_deref(), ctx.env.config_dir.as_deref());
        // an `on` block's icon (an alert) wins over the chart, the chart over the other icons
        let chart = inst
            .lives
            .iter()
            .filter(|l| {
                super::live::live_of(&inst.cfg, l.sec, l.item).and_then(|v| v.chart.as_ref()).is_some_and(|c| c.in_tray)
            })
            .find_map(|l| l.image.clone());
        let icon = match (inst.icon_override.as_deref(), chart) {
            (Some(s), _) => resolve(s),
            (None, Some(img)) => Icon::Image(img),
            (None, None) => inst.icon_current.as_deref().or(tray.icon.as_deref()).map_or(Icon::Default, resolve),
        };
        (icon, inst.tooltip_current.clone().or_else(|| tray.tooltip.clone()))
    };
    let bar: Vec<&str> = inst
        .lives
        .iter()
        .filter(|l| super::live::live_of(&inst.cfg, l.sec, l.item).is_some_and(|v| v.show_in_bar))
        .filter_map(|l| l.label.as_deref())
        .collect();
    let bar_text = (!bar.is_empty()).then(|| bar.join("  "));
    let id = inst.cfg.name.as_ref().map_or_else(|| "gensystray".to_owned(), |n| format!("gensystray-{n}"));
    let title = inst.cfg.name.clone().unwrap_or_else(|| "GenSysTray".into());
    // text from command output, files and file names is shown as it is, never as controls
    (TrayModel { id, title, icon, tooltip, bar_text, menu }.cleaned(), b.actions)
}

/// Config errors and warnings at the top of the menu, with a way to open the file.
fn config_messages(inst: &Inst, ctx: &Ctx<'_>, b: &mut Builder, menu: &mut Vec<MenuNode>) {
    let open = ctx.env.config_file.is_some();
    if let Some(e) = ctx.error {
        let head = if inst.fallback { "⚠ Config error" } else { "⚠ Config error (showing the last good config)" };
        menu.push(MenuNode::Label(head.into()));
        menu.extend(summarize(e).into_iter().take(MAX_MESSAGES).map(|m| MenuNode::Label(format!("    {m}"))));
        if open {
            menu.push(b.entry("Open config file".into(), Action::OpenConfig));
        }
        menu.push(MenuNode::Separator);
    } else if !ctx.warnings.is_empty() {
        let n = ctx.warnings.len();
        let mut children: Vec<MenuNode> =
            ctx.warnings.iter().take(MAX_MESSAGES).map(|w| MenuNode::Label(short_location(w))).collect();
        if open {
            children.push(MenuNode::Separator);
            children.push(b.entry("Open config file".into(), Action::OpenConfig));
        }
        let label = format!("⚠ {n} config warning{}", if n == 1 { "" } else { "s" });
        menu.push(MenuNode::Submenu { label, children });
        menu.push(MenuNode::Separator);
    }
}

fn section_body(inst: &Inst, si: usize, b: &mut Builder) -> Vec<MenuNode> {
    let mut out = Vec::new();
    let sec = &inst.cfg.sections[si];
    for (ii, item) in sec.items.iter().enumerate() {
        match &item.kind {
            ItemKind::Separator { style, show_label } => {
                let label = MenuNode::Label(item.name.clone());
                match (style, show_label) {
                    (SeparatorStyle::Plain, true) => out.push(label),
                    (SeparatorStyle::Top, true) => out.extend([MenuNode::Separator, label]),
                    (SeparatorStyle::Bottom, true) => out.extend([label, MenuNode::Separator]),
                    (SeparatorStyle::Both, true) => out.extend([MenuNode::Separator, label, MenuNode::Separator]),
                    (SeparatorStyle::Both, false) => out.extend([MenuNode::Separator, MenuNode::Separator]),
                    (_, false) => out.push(MenuNode::Separator),
                }
            }
            ItemKind::Broken { label } => out.push(MenuNode::Label(label.clone())),
            ItemKind::Action { commands, emit, notify, key, .. } => {
                let key = *key;
                // a click does something: the chart runs it too
                let clicks = !commands.is_empty() || emit.is_some() || notify.is_some();
                let click = || Action::Item { sec: si, item: ii, name: item.name.clone() };
                let live = inst.lives.iter().find(|l| l.sec == si && l.item == ii);
                let label = live.and_then(|l| l.label.clone()).unwrap_or_else(|| item.name.clone());
                let image = live.and_then(|l| l.menu_image.clone());
                // the label as text by the chart, in place of a clickable entry
                let beside = super::live::live_of(&inst.cfg, si, ii)
                    .and_then(|v| v.chart.as_ref())
                    .filter(|c| c.in_menu && c.label != ChartLabel::Entry)
                    .map(|c| c.label == ChartLabel::Below);
                match (beside, image) {
                    (Some(below), Some(image)) => {
                        let axes = live.and_then(|l| l.menu_axes.clone());
                        let action = clicks.then(|| b.id(click())).flatten();
                        // the row stands for the item: it carries the key
                        let key = key.filter(|_| action.is_some());
                        out.push(MenuNode::Chart(ChartRow { image, text: Some(label), below, axes, action, key }));
                    }
                    // no sample yet: the text alone
                    (Some(_), None) if clicks => out.push(b.keyed(label, click(), key)),
                    (Some(_), None) => out.push(MenuNode::Label(label)),
                    (None, image) => {
                        out.push(b.keyed(label, click(), key));
                        if let Some(image) = image {
                            let axes = live.and_then(|l| l.menu_axes.clone());
                            let action = clicks.then(|| b.id(click())).flatten();
                            let row = ChartRow { image, text: None, below: false, axes, action, key: None };
                            out.push(MenuNode::Chart(row));
                        }
                    }
                }
            }
        }
    }
    for (pi, p) in inst.pops.iter().enumerate().filter(|(_, p)| p.sec == si) {
        let pop = &sec.populates[p.pop];
        let show = pop.show.map(|l| l.get() as usize);
        if let Some(e) = &p.error
            && p.nodes.is_empty()
            && p.lines.is_empty()
        {
            out.push(MenuNode::Label(format!("[!] {e}")));
            continue;
        }
        let entries = if p.glob.is_some() {
            glob_nodes(pi, &p.nodes, &pop.label, sec.hierarchy_expanded, b)
        } else {
            p.lines
                .iter()
                .map(|(label, value)| {
                    let text =
                        pop.label.render_plain(&Vars { label: Some(label), value: Some(value), ..Vars::default() });
                    if pop.command.is_some() {
                        b.entry(text, Action::Line { pop: pi, label: label.clone(), value: value.clone() })
                    } else {
                        MenuNode::Label(text)
                    }
                })
                .collect()
        };
        out.extend(limited(entries, show, pop.rest));
    }
    out
}

fn glob_nodes(
    pi: usize,
    nodes: &[glob::Node],
    label: &gensystray_config::template::Template,
    flat_dirs: bool,
    b: &mut Builder,
) -> Vec<MenuNode> {
    let mut out = Vec::new();
    for n in nodes {
        match n {
            glob::Node::Leaf { path, is_dir, .. } => {
                let text = label.render_plain(&Vars::file(path));
                out.push(b.entry(text, Action::File { pop: pi, path: path.clone(), is_dir: *is_dir }));
            }
            glob::Node::Dir { name, children } => {
                let kids = glob_nodes(pi, children, label, flat_dirs, b);
                if flat_dirs {
                    out.push(MenuNode::Label(name.clone()));
                    out.extend(kids);
                } else {
                    out.push(MenuNode::Submenu { label: name.clone(), children: kids });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two different file actions whose ids agree in their low 32 bits (found by trying names).
    fn low_collision() -> (Action, Action) {
        let file = |i: u32| Action::File { pop: 0, path: format!("/d/f{i}"), is_dir: false };
        let mut seen = HashMap::new();
        for i in 0.. {
            let mut h = DefaultHasher::new();
            file(i).hash(&mut h);
            #[expect(clippy::cast_possible_truncation, reason = "the low 32 bits, as the old ids")]
            if let Some(j) = seen.insert(h.finish() as u32, i) {
                return (file(j), file(i));
            }
        }
        unreachable!()
    }

    /// The 2026-12-15 review: ids were 32-bit hashes, and a collision moved the later action to
    /// the next id. With the first action gone from the next menu, the later one took its id, so a
    /// click on the first in a menu that was still open ran the other. Anyone who can name a file
    /// in a populated folder can search such a name offline.
    #[test]
    fn an_action_keeps_its_id_whatever_else_is_in_the_menu() {
        let (first, other) = low_collision();
        let mut both = Builder { generation: 1, actions: HashMap::new() };
        let first_id = both.id(first).unwrap();
        let other_id = both.id(other.clone()).unwrap();
        let mut alone = Builder { generation: 1, actions: HashMap::new() };
        let other_alone = alone.id(other).unwrap();
        assert_eq!(other_id, other_alone, "an action's id does not depend on the rest of the menu");
        assert_ne!(first_id, other_alone, "a click on a stale entry cannot run another action");
    }

    #[test]
    fn summarizes_rendered_diagnostics() {
        let d = "error: unclosed `{`\n --> /c/g.cfg:3:12\n  |\n3 | item {\n\nwarning: unknown key\n --> /c/g.cfg:9:1\n";
        assert_eq!(summarize(d), ["line 3: unclosed `{`", "line 9: unknown key"]);
        assert_eq!(summarize("plain message"), ["plain message"]);
        assert_eq!(
            summarize("/c/g.cfg:3:12: unclosed `{`\n/c/g.cfg:9:1: bad\n"),
            ["line 3: unclosed `{`", "line 9: bad"]
        );
    }

    #[test]
    fn shortens_locations() {
        assert_eq!(short_location("/a/b.cfg:12:5: unknown key `x`"), "line 12: unknown key `x`");
        assert_eq!(short_location("no location"), "no location");
    }

    #[test]
    fn a_long_list_gets_one_more_submenu_with_all_the_rest() {
        let nodes: Vec<MenuNode> = (0..10_000).map(|i| MenuNode::Label(i.to_string())).collect();
        let l = limited(nodes.clone(), Some(2), Rest::More);
        assert_eq!(l.len(), 3);
        let MenuNode::Submenu { children, .. } = &l[2] else { panic!("{l:?}") };
        assert_eq!(children.len(), 9_998);
        assert!(children.iter().all(|c| matches!(c, MenuNode::Label(_))), "no nested More…");
        assert_eq!(limited(nodes.clone(), Some(2), Rest::Hide), nodes[..2], "rest = hide shows the first two only");
        assert_eq!(
            limited(nodes[..2].to_vec(), Some(2), Rest::More),
            nodes[..2],
            "a list within its count is unchanged"
        );
        assert_eq!(limited(nodes[..3].to_vec(), None, Rest::More), nodes[..3]);
    }
}

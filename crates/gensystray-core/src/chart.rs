// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Charts of a live item's numbers: reading the numbers of a label, and drawing the samples into a
//! small image for the tray icon. Pure: no toolkit draws them, so every tray backend can show the
//! image as it shows any icon.
//!
//! Every shape is tested at [`SUB`]×[`SUB`] points in each pixel, so lines, curves, rings and
//! slices have smooth edges at any angle.

use std::collections::VecDeque;
use std::f32::consts::TAU;

use gensystray_config::model::{Chart, ChartStyle, ColorScheme};

use crate::menu::{Axes, Image};

/// Width and height of a tray chart, in pixels: 22 points at twice the pixel density, which every
/// tray scales down cleanly.
pub const SIZE: u32 = 44;
/// Most series one chart draws; more numbers on a line are ignored.
pub const MAX_SERIES: usize = 8;
/// Width and height of a chart in the menu, in pixels (at twice the pixel density): a wide strip,
/// or a square for the round styles.
pub const MENU_WIDTH: u32 = 300;
pub const MENU_HEIGHT: u32 = 72;
/// Points tested along each side of a pixel.
const SUB: usize = 4;
/// Points tested in a pixel.
const SUB_POINTS: f32 = 16.0;
/// Line width, in pixels.
const LINE: f32 = 3.0;
/// Radius of the dot on the newest value of a line.
const DOT: f32 = 3.0;
/// Opacity of each series in a template image (the platform colors it), in turn.
const TEMPLATE_ALPHA: [f32; 3] = [1.0, 0.55, 0.3];
/// Opacity of the empty part of a meter, ring or pie, and of the middle line of a mirror.
const TRACK: f32 = 0.22;
/// Space between bars, cells, rings and slices.
const GAP: f32 = 1.5;
/// The least width of a bar's place and of a heatmap cell in a tray icon: wide enough to stay
/// sharp when a tray halves the image. Larger frames scale them.
const BAR_PLACE: f32 = 5.0;
const CELL_PLACE: f32 = 4.0;
/// Most rings of a ring chart.
const MAX_RINGS: usize = 3;
/// The range of a meter or ring without `min` and `max`: a percentage.
const PERCENT: (f64, f64) = (0.0, 100.0);
/// The size of an image to draw, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frame {
    width: usize,
    height: usize,
}

impl Frame {
    const TRAY: Self = Self { width: SIZE as usize, height: SIZE as usize };

    /// The frame of `chart` in the menu: a strip, or a square for ring, pie and donut.
    fn menu(chart: &Chart) -> Self {
        let height = MENU_HEIGHT as usize;
        let round = matches!(chart.style, ChartStyle::Ring | ChartStyle::Pie | ChartStyle::Donut);
        Self { width: if round { height } else { MENU_WIDTH as usize }, height }
    }

    #[expect(clippy::cast_precision_loss, reason = "at most a few hundred pixels")]
    fn size(self) -> (f32, f32) {
        (self.width as f32, self.height as f32)
    }

    /// The drawing area: two pixels in from each edge.
    fn plot(self) -> Rect {
        let (w, h) = self.size();
        Rect { left: 2.0, top: 2.0, right: w - 2.0, bottom: h - 2.0 }
    }

    /// Where the points of a line go: room for its width and for the dot on the newest value.
    fn span(self) -> Rect {
        let (w, h) = self.size();
        Rect { left: 3.5, top: 4.0, right: w - 4.0, bottom: h - 4.0 }
    }

    fn centre(self) -> (f32, f32) {
        let (w, h) = self.size();
        (w / 2.0, h / 2.0)
    }

    /// How much larger than a tray icon this frame is, by height.
    fn scale(self) -> f32 {
        (self.size().1 / Self::TRAY.size().1).max(1.0)
    }

    /// How many places of at least `place` (scaled) fit across the drawing area.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a small positive count")]
    fn fit(self, place: f32) -> usize {
        ((self.plot().width() / (place * self.scale())).floor() as usize).max(1)
    }
}

/// One sample: one value per series; `None` where the line had no number for that series.
pub type Sample = Vec<Option<f64>>;

/// The numbers of a label, in order: each word that starts with a number, such as `37`, `-2.5`,
/// `37%` or `12.5MB/s` (a unit after the number is allowed). Words with a letter before the
/// number (`core0`) are not numbers. Words are separated by spaces, tabs and commas.
pub fn numbers(line: &str) -> Sample {
    line.split(|c: char| c.is_whitespace() || c == ',')
        .filter_map(|word| {
            let digits = word
                .char_indices()
                .take_while(|&(i, c)| c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+')))
                .map(|(i, c)| i + c.len_utf8())
                .last()?;
            word[..digits].parse::<f64>().ok().filter(|v| v.is_finite())
        })
        .take(MAX_SERIES)
        .map(Some)
        .collect()
}

/// Adds `sample` and keeps the last `points` samples.
pub fn push(samples: &mut VecDeque<Sample>, sample: Sample, points: u16) {
    if sample.is_empty() {
        return;
    }
    samples.push_back(sample);
    while samples.len() > usize::from(points) {
        samples.pop_front();
    }
}

/// The bottom and top of the scale: the chart's `min` and `max`, else 0 (or the lowest sample,
/// when one is negative) and the highest sample.
fn scale(samples: &VecDeque<Sample>, chart: &Chart) -> (f64, f64) {
    range(chart, samples.iter().flatten().flatten().copied())
}

/// The chart's `min` and `max`, else 0 (or the lowest value, when one is negative) and the highest.
fn range(chart: &Chart, values: impl Iterator<Item = f64> + Clone) -> (f64, f64) {
    let lo = chart.min.unwrap_or_else(|| values.clone().fold(0.0, f64::min));
    let hi = chart.max.unwrap_or_else(|| values.fold(f64::NEG_INFINITY, f64::max));
    if hi > lo { (lo, hi) } else { (lo, lo + 1.0) }
}

/// The range of a meter or ring: the chart's `min` and `max`, else a percentage.
fn percent(chart: &Chart) -> (f64, f64) {
    let (lo, hi) = (chart.min.unwrap_or(PERCENT.0), chart.max.unwrap_or(PERCENT.1));
    if hi > lo { (lo, hi) } else { (lo, lo + 1.0) }
}

/// Where `v` is between the bottom and the top of `range`, from 0 to 1.
#[expect(clippy::cast_possible_truncation, reason = "a value between 0 and 1")]
fn level(v: f64, (lo, hi): (f64, f64)) -> f32 {
    ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32
}

/// Series `s` of a sample, if the line had that number.
fn value(sample: &Sample, s: usize) -> Option<f64> {
    sample.get(s).copied().flatten()
}

/// Draws the samples as `chart.style` says. Without colors the image is a template: black with
/// opacity, which the platform colors (on macOS, the menu bar's own color).
pub fn render(samples: &VecDeque<Sample>, chart: &Chart) -> Image {
    draw(samples, chart, Frame::TRAY)
}

/// [`render`] for the menu: a wider strip ([`MENU_WIDTH`]×[`MENU_HEIGHT`]), or a square of
/// [`MENU_HEIGHT`] for ring, pie and donut.
pub fn render_menu(samples: &VecDeque<Sample>, chart: &Chart) -> Image {
    draw(samples, chart, Frame::menu(chart))
}

fn draw(samples: &VecDeque<Sample>, chart: &Chart, frame: Frame) -> Image {
    let chart = &Chart { colors: colors(chart, frame != Frame::TRAY), ..chart.clone() };
    let mut canvas = Canvas::new(frame);
    let series = samples.iter().map(Vec::len).max().unwrap_or(0);
    if series > 0 {
        match chart.style {
            ChartStyle::Line | ChartStyle::Step | ChartStyle::Area | ChartStyle::Dots => {
                lines(&mut canvas, samples, chart, series);
            }
            ChartStyle::StackedArea => stacked_area(&mut canvas, samples, chart, series),
            ChartStyle::Bars => bars(&mut canvas, samples, chart, series, false),
            ChartStyle::StackedBars => bars(&mut canvas, samples, chart, series, true),
            ChartStyle::Mirror => mirror(&mut canvas, samples, chart, series),
            ChartStyle::Heatmap => heatmap(&mut canvas, samples, chart, series),
            ChartStyle::Meter => meter(&mut canvas, samples, chart, series),
            ChartStyle::Ring => ring(&mut canvas, samples, chart, series),
            ChartStyle::Pie => pie(&mut canvas, samples, chart, series, false),
            ChartStyle::Donut => pie(&mut canvas, samples, chart, series, true),
        }
    }
    canvas.image(chart.colors.is_empty())
}

/// The text of the menu chart's axes: the scale it is drawn with, and its window, which is
/// `step_ms` apart per sample when the samples came over time (else counted in samples). `None`
/// when the chart says nothing about its axes or its style has none (ring, pie, donut).
pub fn axes(samples: &VecDeque<Sample>, chart: &Chart, step_ms: Option<u64>) -> Option<Axes> {
    let frame = Frame::menu(chart);
    let sums = || range(chart, samples.iter().map(|smp| smp.iter().flatten().map(|v| v.max(0.0)).sum::<f64>()));
    let bars = usize::from(chart.points).min(frame.fit(BAR_PLACE));
    // the scale, and how many samples fit across
    let (y, across) = match chart.style {
        ChartStyle::Line | ChartStyle::Step | ChartStyle::Area | ChartStyle::Dots => {
            (Some(scale(samples, chart)), Some(usize::from(chart.points)))
        }
        ChartStyle::StackedArea => (Some(sums()), Some(usize::from(chart.points))),
        ChartStyle::Bars => (Some(scale(samples, chart)), Some(bars)),
        ChartStyle::StackedBars => (Some(sums()), Some(bars)),
        ChartStyle::Mirror => {
            let (_, hi) = range(chart, samples.iter().flat_map(|smp| smp.iter().take(2).flatten().copied()));
            (Some((hi, hi)), Some(usize::from(chart.points)))
        }
        ChartStyle::Heatmap => (None, Some(usize::from(chart.points).min(frame.fit(CELL_PLACE)))),
        ChartStyle::Meter | ChartStyle::Ring | ChartStyle::Pie | ChartStyle::Donut => (None, None),
    };
    let mut axes = Axes { x_title: chart.x_label.clone(), y_title: chart.y_label.clone(), ..Axes::default() };
    if chart.axes {
        // a mirror's bottom is its second series' top
        axes.y = y
            .filter(|_| !samples.is_empty())
            .map(|(lo, hi)| (short(hi), if chart.style == ChartStyle::Mirror { short(hi) } else { short(lo) }));
        axes.x = match (chart.style, across) {
            // a meter in the menu lies across: its scale runs left to right
            (ChartStyle::Meter, _) => {
                let (lo, hi) = percent(chart);
                Some((short(lo), short(hi)))
            }
            (_, Some(n)) => Some((
                match step_ms {
                    Some(ms) => format!("-{}", duration(ms.saturating_mul(n as u64))),
                    None => format!("-{n}"),
                },
                "now".to_owned(),
            )),
            (_, None) => None,
        };
    }
    (axes != Axes::default()).then_some(axes)
}

/// A number in a few characters: `37`, `2.5`, `0.25`, `12k`, `1.5M`, `2T`, and from 10^15 with an
/// exponent (`1.5e15`, `1e300`), so that no value from a data line makes a long label.
fn short(v: f64) -> String {
    let a = v.abs();
    if a >= 1e15 {
        let s = format!("{v:.1e}");
        return s.replace(".0e", "e");
    }
    let (n, unit) = match a {
        _ if a >= 1e12 => (v / 1e12, "T"),
        _ if a >= 1e9 => (v / 1e9, "G"),
        _ if a >= 1e6 => (v / 1e6, "M"),
        _ if a >= 1e4 => (v / 1e3, "k"),
        _ => (v, ""),
    };
    let digits = if n.abs() >= 100.0 || n.fract() == 0.0 {
        0
    } else if n.abs() >= 10.0 {
        1
    } else {
        2
    };
    let s = format!("{n:.digits$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
    let s = if s == "-0" { "0" } else { s };
    format!("{s}{unit}")
}

/// A time span in one unit, the biggest that says it well: `45s`, `90s`, `1m`, `5m`, `2h`, `3d`.
fn duration(ms: u64) -> String {
    let s = (ms + 500) / 1000;
    // a unit is used from one of it when it is exact, else from two
    let fits = |unit: u64| s >= 2 * unit || (s >= unit && s.is_multiple_of(unit));
    if fits(86_400) {
        format!("{}d", (s + 43_200) / 86_400)
    } else if fits(3600) {
        format!("{}h", (s + 1800) / 3600)
    } else if fits(60) {
        format!("{}m", (s + 30) / 60)
    } else {
        format!("{s}s")
    }
}

/// The built-in palette: the macOS system colors, which read on light and dark menus.
pub const PALETTE: [[u8; 3]; 8] = [
    [0x0a, 0x84, 0xff],
    [0xff, 0x9f, 0x0a],
    [0x30, 0xd1, 0x58],
    [0xff, 0x37, 0x5f],
    [0xbf, 0x5a, 0xf2],
    [0x64, 0xd2, 0xff],
    [0xff, 0xd6, 0x0a],
    [0xff, 0x45, 0x3a],
];

/// The colors to draw with, in the menu or in the tray; none means a template image.
fn colors(chart: &Chart, menu: bool) -> Vec<[u8; 3]> {
    match chart.scheme {
        _ if !chart.colors.is_empty() => chart.colors.clone(),
        ColorScheme::Palette => PALETTE.to_vec(),
        ColorScheme::Auto if menu => PALETTE.to_vec(),
        ColorScheme::Auto | ColorScheme::Native => Vec::new(),
    }
}

/// Line, step, area and dots: each series over time, the newest at the right.
fn lines(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize) {
    let f = canvas.frame;
    let (plot, span) = (f.plot(), f.span());
    let range = scale(samples, chart);
    let x_of = slots(span, chart.points, samples.len());
    let y_of = |v: f64| span.bottom - level(v, range) * span.height();
    let step = span.width() / (f32::from(chart.points.max(2)) - 1.0);
    // the first series is drawn last, on top
    for s in (0..series).rev() {
        let ink = ink(chart, s);
        let points: Vec<Option<(f32, f32)>> =
            samples.iter().enumerate().map(|(i, smp)| value(smp, s).map(|v| (x_of(i), y_of(v)))).collect();
        if chart.style == ChartStyle::Area {
            let floor: Vec<_> = points.iter().map(|p| p.map(|(x, _)| (x, plot.bottom))).collect();
            let mut fill = Mask::new(f);
            band(&mut fill, &points, &floor);
            canvas.paint_shaded(&fill, ink, |y| fade((plot.bottom - y) / plot.height()));
        }
        let mut mask = Mask::new(f);
        if chart.style == ChartStyle::Dots {
            let radius = (step * 0.45).clamp(1.75, 3.0);
            for &p in points.iter().flatten() {
                disc(&mut mask, p, radius);
            }
        } else {
            trace(&mut mask, &points, chart.style == ChartStyle::Step);
        }
        canvas.paint(&mask, ink);
    }
}

/// The line through `points` (held flat until the next point when `stepped`), broken where one is
/// missing, with a dot on the newest.
fn trace(mask: &mut Mask, points: &[Option<(f32, f32)>], stepped: bool) {
    for run in points.split(Option::is_none) {
        let run: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
        if stepped {
            let mut held = Vec::with_capacity(run.len() * 2);
            for (i, &p) in run.iter().enumerate() {
                if i > 0 {
                    held.push((p.0, run[i - 1].1));
                }
                held.push(p);
            }
            stroke(mask, &held, LINE);
        } else {
            stroke(mask, &run, LINE);
        }
    }
    if let Some(Some(newest)) = points.last() {
        disc(mask, *newest, DOT);
    }
}

/// Opacity of a fill at `height` (0 at the bottom or the middle line, 1 at the far edge): a
/// gradient that is strongest at the far edge.
fn fade(height: f32) -> f32 {
    0.1 + 0.42 * height.clamp(0.0, 1.0)
}

/// The series filled on top of each other, the first at the bottom; the top is their sum.
fn stacked_area(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize) {
    let f = canvas.frame;
    let plot = f.plot();
    let sums = samples.iter().map(|smp| smp.iter().flatten().map(|v| v.max(0.0)).sum::<f64>());
    let range = range(chart, sums);
    let x_of = slots(plot, chart.points, samples.len());
    let mut totals = vec![0.0f64; samples.len()];
    let mut lower: Vec<Option<(f32, f32)>> = (0..samples.len()).map(|i| Some((x_of(i), plot.bottom))).collect();
    for s in 0..series {
        for (total, smp) in totals.iter_mut().zip(samples) {
            *total += value(smp, s).unwrap_or(0.0).max(0.0);
        }
        let upper: Vec<Option<(f32, f32)>> = totals
            .iter()
            .enumerate()
            .map(|(i, &t)| Some((x_of(i), plot.bottom - level(t, range) * plot.height())))
            .collect();
        let mut mask = Mask::new(f);
        band(&mut mask, &upper, &lower);
        canvas.paint(&mask, ink(chart, s));
        lower = upper;
    }
}

/// The newest samples as bars, the newest at the right: the series side by side, or `stacked`.
fn bars(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize, stacked: bool) {
    let f = canvas.frame;
    let plot = f.plot();
    let count = usize::from(chart.points).min(f.fit(BAR_PLACE));
    let shown = samples.iter().skip(samples.len().saturating_sub(count));
    let range = if stacked {
        range(chart, samples.iter().map(|smp| smp.iter().flatten().map(|v| v.max(0.0)).sum::<f64>()))
    } else {
        scale(samples, chart)
    };
    let y_of = |v: f64| plot.bottom - level(v, range) * plot.height();
    let x_of = cells(plot.left, plot.width(), count);
    let first = count - samples.len().min(count);
    let mut masks = vec![Mask::new(f); series];
    for (i, smp) in shown.enumerate() {
        let (left, width) = x_of(first + i);
        if stacked {
            let mut total = 0.0;
            for (s, mask) in masks.iter_mut().enumerate() {
                let Some(v) = value(smp, s).map(|v| v.max(0.0)) else { continue };
                let (top, bottom) = (y_of(total + v), y_of(total));
                total += v;
                if bottom - top > 0.25 {
                    rounded(mask, Rect { left, top, right: left + width, bottom }, 1.0);
                }
            }
        } else {
            #[expect(clippy::cast_precision_loss, reason = "at most 8 series")]
            let part = width / series as f32;
            for (s, mask) in masks.iter_mut().enumerate() {
                let Some(v) = value(smp, s) else { continue };
                // a value at the bottom of the scale still shows as a short bar
                let top = y_of(v).min(plot.bottom - GAP);
                #[expect(clippy::cast_precision_loss, reason = "at most 8 series")]
                let from = left + part * s as f32;
                rounded(mask, Rect { left: from, top, right: from + part, bottom: plot.bottom }, (part / 2.0).min(1.5));
            }
        }
    }
    for (s, mask) in masks.iter().enumerate().rev() {
        canvas.paint(mask, ink(chart, s));
    }
}

/// Two series around a middle line: the first above it, the second below.
fn mirror(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize) {
    let f = canvas.frame;
    let (plot, span, centre) = (f.plot(), f.span(), f.centre());
    let shown = series.min(2);
    let range = range(chart, samples.iter().flat_map(|smp| smp.iter().take(shown).flatten().copied()));
    let x_of = slots(span, chart.points, samples.len());
    let middle = centre.1;
    let half = middle - span.top;
    let mut axis = Mask::new(f);
    rounded(&mut axis, Rect { left: plot.left, top: middle - 0.5, right: plot.right, bottom: middle + 0.5 }, 0.0);
    canvas.paint(&axis, solid(chart, 0).faded(TRACK));
    for s in 0..shown {
        let ink = solid(chart, s);
        let sign = if s == 0 { -1.0 } else { 1.0 };
        let points: Vec<Option<(f32, f32)>> = samples
            .iter()
            .enumerate()
            .map(|(i, smp)| value(smp, s).map(|v| (x_of(i), middle + sign * level(v, range) * half)))
            .collect();
        let axis_points: Vec<_> = points.iter().map(|p| p.map(|(x, _)| (x, middle))).collect();
        let mut fill = Mask::new(f);
        if s == 0 {
            band(&mut fill, &points, &axis_points);
        } else {
            band(&mut fill, &axis_points, &points);
        }
        canvas.paint_shaded(&fill, ink, |y| fade((y - middle).abs() / half));
        let mut mask = Mask::new(f);
        trace(&mut mask, &points, false);
        canvas.paint(&mask, ink);
    }
}

/// One row per series and one cell per sample (the newest at the right); the higher the value,
/// the stronger the cell.
fn heatmap(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize) {
    let f = canvas.frame;
    let plot = f.plot();
    let range = scale(samples, chart);
    let count = usize::from(chart.points).min(f.fit(CELL_PLACE));
    let first = count - samples.len().min(count);
    let x_of = cells(plot.left, plot.width(), count);
    let y_of = cells(plot.top, plot.height(), series);
    for (i, smp) in samples.iter().skip(samples.len().saturating_sub(count)).enumerate() {
        let (left, width) = x_of(first + i);
        for s in 0..series {
            let Some(v) = value(smp, s) else { continue };
            let (top, height) = y_of(s);
            let mut mask = Mask::new(f);
            rounded(&mut mask, Rect { left, top, right: left + width, bottom: top + height }, 1.0);
            canvas.paint(&mask, solid(chart, s).faded(0.15 + 0.85 * level(v, range)));
        }
    }
}

/// The newest value of each series as a level in its own track, side by side; in a wide frame
/// (the menu) the tracks lie across and fill from the left.
fn meter(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize) {
    let f = canvas.frame;
    let (plot, centre) = (f.plot(), f.centre());
    let Some(newest) = samples.back() else { return };
    let range = percent(chart);
    let wide = f.width > f.height * 2;
    let gap = if series > 4 { 2.0 } else { 3.0 };
    #[expect(clippy::cast_precision_loss, reason = "at most 8 series")]
    let count = series as f32;
    // the tracks share the breadth, around its middle
    let (breadth, middle) = if wide { (plot.height(), centre.1) } else { (plot.width(), centre.0) };
    let thickness = ((breadth - gap * (count - 1.0)) / count).min(14.0);
    let start = middle - f32::midpoint(thickness * count, gap * (count - 1.0));
    for s in 0..series {
        #[expect(clippy::cast_precision_loss, reason = "at most 8 series")]
        let from = start + s as f32 * (thickness + gap);
        let part = |share: f32| {
            if wide {
                Rect { left: plot.left, top: from, right: plot.left + share * plot.width(), bottom: from + thickness }
            } else {
                Rect {
                    left: from,
                    top: plot.bottom - share * plot.height(),
                    right: from + thickness,
                    bottom: plot.bottom,
                }
            }
        };
        let radius = (thickness / 2.0).min(3.0);
        let ink = solid(chart, s);
        let mut track = Mask::new(f);
        rounded(&mut track, part(1.0), radius);
        canvas.paint(&track, ink.faded(TRACK));
        let full = value(newest, s).map_or(0.0, |v| level(v, range));
        if full > 0.0 {
            let mut fill = Mask::new(f);
            rounded(&mut fill, part(full), radius);
            canvas.paint(&fill, ink);
        }
    }
}

/// The newest value of each series as a ring that fills clockwise from the top, the first
/// outermost.
fn ring(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize) {
    let f = canvas.frame;
    let (plot, centre) = (f.plot(), f.centre());
    let Some(newest) = samples.back() else { return };
    let range = percent(chart);
    let rings = series.min(MAX_RINGS);
    let outermost = (centre.0 - plot.left).min(centre.1 - plot.top);
    #[expect(clippy::cast_precision_loss, reason = "at most 3 rings")]
    let thickness = ((outermost - 4.0) / rings as f32 - GAP).min(6.0);
    for s in 0..rings {
        #[expect(clippy::cast_precision_loss, reason = "at most 3 rings")]
        let outer = outermost - s as f32 * (thickness + GAP);
        let inner = outer - thickness;
        let ink = ink(chart, s);
        let mut track = Mask::new(f);
        arc(centre, &mut track, inner, outer, 0.0, TAU, 0.0);
        canvas.paint(&track, ink.faded(TRACK));
        let full = value(newest, s).map_or(0.0, |v| level(v, range));
        if full > 0.0 {
            let mut fill = Mask::new(f);
            if full >= 1.0 {
                arc(centre, &mut fill, inner, outer, 0.0, TAU, 0.0);
            } else {
                // round ends
                let to = full * TAU;
                arc(centre, &mut fill, inner, outer, 0.0, to, 0.0);
                let (middle, end) = (f32::midpoint(inner, outer), thickness / 2.0);
                disc(&mut fill, on_circle(centre, middle, 0.0), end);
                disc(&mut fill, on_circle(centre, middle, to), end);
            }
            canvas.paint(&fill, ink);
        }
    }
}

/// The newest values as shares of their sum, clockwise from the top; with a `hole`, a donut.
fn pie(canvas: &mut Canvas, samples: &VecDeque<Sample>, chart: &Chart, series: usize, hole: bool) {
    let f = canvas.frame;
    let (plot, centre) = (f.plot(), f.centre());
    let Some(newest) = samples.back() else { return };
    let outer = (centre.0 - plot.left).min(centre.1 - plot.top);
    let inner = if hole { outer * 0.52 } else { 0.0 };
    let values: Vec<f64> = (0..series).map(|s| value(newest, s).unwrap_or(0.0).max(0.0)).collect();
    let total: f64 = values.iter().sum();
    if total <= 0.0 {
        let mut track = Mask::new(f);
        arc(centre, &mut track, inner, outer, 0.0, TAU, 0.0);
        canvas.paint(&track, ink(chart, 0).faded(TRACK));
        return;
    }
    let gap = if values.iter().filter(|&&v| v > 0.0).count() > 1 { GAP } else { 0.0 };
    let mut from = 0.0;
    for (s, v) in values.iter().enumerate() {
        if *v <= 0.0 {
            continue;
        }
        #[expect(clippy::cast_possible_truncation, reason = "a share between 0 and 1")]
        let to = from + TAU * (v / total) as f32;
        let mut mask = Mask::new(f);
        arc(centre, &mut mask, inner, outer, from, to, gap);
        canvas.paint(&mask, ink(chart, s));
        from = to;
    }
}

/// The x of sample `i` of `len`, with `points` places across `area`, the newest at the right.
fn slots(area: Rect, points: u16, len: usize) -> impl Fn(usize) -> f32 {
    let step = area.width() / (f32::from(points.max(2)) - 1.0);
    let offset = usize::from(points).saturating_sub(len);
    #[expect(clippy::cast_precision_loss, reason = "at most 1000 samples")]
    move |i| area.left + (offset + i) as f32 * step
}

/// The start and size of cell `i` of `count` equal cells across `length` from `start`, with
/// [`GAP`] between them.
fn cells(start: f32, length: f32, count: usize) -> impl Fn(usize) -> (f32, f32) {
    #[expect(clippy::cast_precision_loss, reason = "at most 1000 cells")]
    let count = count.max(1) as f32;
    let size = (length + GAP) / count - GAP;
    #[expect(clippy::cast_precision_loss, reason = "at most 1000 cells")]
    move |i| (start + i as f32 * (size + GAP), size.max(0.5))
}

/// The point at `radius` from the centre, at `angle` (clockwise from the top).
fn on_circle(centre: (f32, f32), radius: f32, angle: f32) -> (f32, f32) {
    (centre.0 + radius * angle.sin(), centre.1 - radius * angle.cos())
}

/// The colour and opacity of series `s`.
fn ink(chart: &Chart, s: usize) -> Ink {
    match chart.colors.as_slice() {
        [] => Ink { rgb: [0.0; 3], alpha: TEMPLATE_ALPHA[s % TEMPLATE_ALPHA.len()] },
        colors => Ink { rgb: colors[s % colors.len()].map(|c| f32::from(c) / 255.0), alpha: 1.0 },
    }
}

/// [`ink`] at full opacity: for charts whose series are apart (meters, mirror, heatmap rows), a
/// template draws them all alike.
fn solid(chart: &Chart, s: usize) -> Ink {
    Ink { alpha: 1.0, ..ink(chart, s) }
}

#[derive(Debug, Clone, Copy)]
struct Ink {
    rgb: [f32; 3],
    alpha: f32,
}

impl Ink {
    fn faded(self, by: f32) -> Self {
        Self { alpha: self.alpha * by, ..self }
    }
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn width(self) -> f32 {
        self.right - self.left
    }

    fn height(self) -> f32 {
        self.bottom - self.top
    }

    fn around(centre: (f32, f32), radius: f32) -> Self {
        Self { left: centre.0 - radius, top: centre.1 - radius, right: centre.0 + radius, bottom: centre.1 + radius }
    }
}

/// A shape: which of the [`SUB`]×[`SUB`] points of each pixel are inside it.
#[derive(Clone)]
struct Mask {
    /// Test points across a row: the frame's width times [`SUB`].
    across: usize,
    /// The last test point down and across.
    last: (usize, usize),
    inside: Vec<bool>,
    /// The pixels the shape touches: left, top, right, bottom (inclusive).
    used: Option<(usize, usize, usize, usize)>,
}

impl Mask {
    fn new(frame: Frame) -> Self {
        let (across, down) = (frame.width * SUB, frame.height * SUB);
        Self { across, last: (across - 1, down - 1), inside: vec![false; across * down], used: None }
    }

    /// Adds the points in `bounds` (pixel coordinates) where `test(x, y)` holds.
    fn add(&mut self, bounds: Rect, test: impl Fn(f32, f32) -> bool) {
        let (x0, x1) = (fine(bounds.left, self.last.0), fine(bounds.right, self.last.0));
        let (y0, y1) = (fine(bounds.top, self.last.1), fine(bounds.bottom, self.last.1));
        let mut hit = false;
        for fy in y0..=y1 {
            let y = centre_of(fy);
            for fx in x0..=x1 {
                if test(centre_of(fx), y) {
                    self.inside[fy * self.across + fx] = true;
                    hit = true;
                }
            }
        }
        if hit {
            let (a, b, c, d) = (x0 / SUB, y0 / SUB, x1 / SUB, y1 / SUB);
            self.used =
                Some(self.used.map_or((a, b, c, d), |(l, t, r, btm)| (l.min(a), t.min(b), r.max(c), btm.max(d))));
        }
    }

    /// The share of pixel (`px`, `py`) inside the shape.
    fn coverage(&self, px: usize, py: usize) -> f32 {
        let mut count = 0u8;
        for fy in py * SUB..(py + 1) * SUB {
            for fx in px * SUB..(px + 1) * SUB {
                count += u8::from(self.inside[fy * self.across + fx]);
            }
        }
        f32::from(count) / SUB_POINTS
    }
}

/// The index of the test point at pixel coordinate `v`, kept at most `last`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "clamped to the image first; NaN becomes 0"
)]
fn fine(v: f32, last: usize) -> usize {
    (v * SUB as f32).floor().clamp(0.0, last as f32) as usize
}

/// The pixel coordinate of test point `i`.
#[expect(clippy::cast_precision_loss, reason = "indices of a few thousand")]
fn centre_of(i: usize) -> f32 {
    (i as f32 + 0.5) / SUB as f32
}

/// A line `width` wide through `points`, with round ends and joins; one point is a dot.
fn stroke(mask: &mut Mask, points: &[(f32, f32)], width: f32) {
    let radius = width / 2.0;
    match points {
        [] => {}
        [p] => disc(mask, *p, radius),
        _ => {
            for pair in points.windows(2) {
                segment(mask, pair[0], pair[1], radius);
            }
        }
    }
}

/// The points within `radius` of the segment `a`–`b`.
fn segment(mask: &mut Mask, a: (f32, f32), b: (f32, f32), radius: f32) {
    let bounds = Rect {
        left: a.0.min(b.0) - radius,
        top: a.1.min(b.1) - radius,
        right: a.0.max(b.0) + radius,
        bottom: a.1.max(b.1) + radius,
    };
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length2 = dx * dx + dy * dy;
    mask.add(bounds, |x, y| {
        let along = if length2 > 0.0 { (((x - a.0) * dx + (y - a.1) * dy) / length2).clamp(0.0, 1.0) } else { 0.0 };
        let (ex, ey) = (a.0 + along * dx - x, a.1 + along * dy - y);
        ex * ex + ey * ey <= radius * radius
    });
}

fn disc(mask: &mut Mask, centre: (f32, f32), radius: f32) {
    mask.add(Rect::around(centre, radius), |x, y| (x - centre.0).powi(2) + (y - centre.1).powi(2) <= radius * radius);
}

/// `rect` with corners rounded by `radius` (at most half its width or height).
fn rounded(mask: &mut Mask, rect: Rect, radius: f32) {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
    mask.add(rect, |x, y| {
        let inside = x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom;
        let (cx, cy) =
            (x.clamp(rect.left + radius, rect.right - radius), y.clamp(rect.top + radius, rect.bottom - radius));
        inside && (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius
    });
}

/// The space between two lines over the same x positions, `upper` above `lower`; a missing point
/// on either breaks it.
fn band(mask: &mut Mask, upper: &[Option<(f32, f32)>], lower: &[Option<(f32, f32)>]) {
    for (u, l) in upper.windows(2).zip(lower.windows(2)) {
        let (Some(u0), Some(u1), Some(l0), Some(l1)) = (u[0], u[1], l[0], l[1]) else { continue };
        if u1.0 <= u0.0 {
            continue;
        }
        let bounds = Rect { left: u0.0, top: u0.1.min(u1.1), right: u1.0, bottom: l0.1.max(l1.1) };
        mask.add(bounds, |x, y| {
            if x < u0.0 || x >= u1.0 {
                return false;
            }
            let t = (x - u0.0) / (u1.0 - u0.0);
            y >= u0.1 + t * (u1.1 - u0.1) && y < l0.1 + t * (l1.1 - l0.1)
        });
    }
}

/// The part of the ring from radius `inner` to `outer` between the angles `from` and `to`
/// (clockwise from the top), less `gap` along both of its straight edges.
fn arc(centre: (f32, f32), mask: &mut Mask, inner: f32, outer: f32, from: f32, to: f32, gap: f32) {
    // the distance from a point to the edge at `angle`: the ray from the centre
    let edge = |angle: f32, dx: f32, dy: f32| {
        let (sx, sy) = (angle.sin(), -angle.cos());
        if dx * sx + dy * sy > 0.0 { (dx * sy - dy * sx).abs() } else { dx.hypot(dy) }
    };
    mask.add(Rect::around(centre, outer), |x, y| {
        let (dx, dy) = (x - centre.0, y - centre.1);
        let d2 = dx * dx + dy * dy;
        if d2 < inner * inner || d2 > outer * outer {
            return false;
        }
        let mut angle = dx.atan2(-dy);
        if angle < 0.0 {
            angle += TAU;
        }
        angle >= from
            && angle <= to
            && (gap <= 0.0 || (edge(from, dx, dy) >= gap / 2.0 && edge(to, dx, dy) >= gap / 2.0))
    });
}

/// Premultiplied RGBA, 0 to 1, one entry per pixel of `frame`.
struct Canvas {
    frame: Frame,
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(frame: Frame) -> Self {
        Self { frame, pixels: vec![[0.0; 4]; frame.width * frame.height] }
    }

    fn paint(&mut self, mask: &Mask, ink: Ink) {
        self.paint_shaded(mask, ink, |_| 1.0);
    }

    /// Paints `mask` over what is there, with its opacity times `shade` of the pixel row's middle.
    fn paint_shaded(&mut self, mask: &Mask, ink: Ink, shade: impl Fn(f32) -> f32) {
        let Some((left, top, right, bottom)) = mask.used else { return };
        for py in top..=bottom {
            #[expect(clippy::cast_precision_loss, reason = "rows below a few hundred")]
            let shade = shade(py as f32 + 0.5);
            for px in left..=right {
                let a = mask.coverage(px, py) * ink.alpha * shade;
                if a <= 0.0 {
                    continue;
                }
                let p = &mut self.pixels[py * self.frame.width + px];
                for k in 0..3 {
                    p[k] = ink.rgb[k] * a + p[k] * (1.0 - a);
                }
                p[3] = a + p[3] * (1.0 - a);
            }
        }
    }

    fn image(self, template: bool) -> Image {
        let mut rgba = Vec::with_capacity(self.pixels.len() * 4);
        for [red, green, blue, alpha] in self.pixels {
            let straight = |c: f32| if alpha > 0.0 { to_byte(c / alpha) } else { 0 };
            rgba.extend([straight(red), straight(green), straight(blue), to_byte(alpha)]);
        }
        let size = |n: usize| u32::try_from(n).unwrap_or(SIZE);
        Image { width: size(self.frame.width), height: size(self.frame.height), rgba, template }
    }
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=255 first")]
fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use gensystray_config::model::Pos;

    fn chart(style: ChartStyle, colors: Vec<[u8; 3]>) -> Chart {
        Chart {
            points: 10,
            sample: None,
            style,
            min: Some(0.0),
            max: Some(100.0),
            in_tray: true,
            in_menu: true,
            label: gensystray_config::model::ChartLabel::Entry,
            axes: true,
            x_label: None,
            y_label: None,
            colors,
            scheme: ColorScheme::Auto,
            span: Pos::default(),
        }
    }

    fn alpha(img: &Image, x: u32, y: u32) -> u8 {
        img.rgba[((y * img.width + x) * 4 + 3) as usize]
    }

    #[test]
    fn numbers_are_the_words_that_start_with_one() {
        assert_eq!(numbers("37"), [Some(37.0)]);
        assert_eq!(numbers("CPU 37%"), [Some(37.0)]);
        assert_eq!(numbers("down 12.5MB/s, up 3MB/s"), [Some(12.5), Some(3.0)]);
        assert_eq!(numbers("-2.5 +4"), [Some(-2.5), Some(4.0)]);
        assert_eq!(numbers("core0 load"), Vec::<Option<f64>>::new(), "a letter before the digit");
        assert_eq!(numbers("no numbers here"), Vec::<Option<f64>>::new());
        assert_eq!(numbers("1 2 3 4 5 6 7 8 9 10").len(), MAX_SERIES);
        assert_eq!(numbers("inf NaN . - +"), Vec::<Option<f64>>::new(), "words without digits");
    }

    #[test]
    fn only_the_last_points_are_kept() {
        let mut s = VecDeque::new();
        for i in 0..15 {
            push(&mut s, vec![Some(f64::from(i))], 10);
        }
        push(&mut s, Vec::new(), 10);
        assert_eq!(s.len(), 10);
        assert_eq!(s.front(), Some(&vec![Some(5.0)]));
    }

    #[test]
    fn the_scale_follows_the_samples_unless_fixed() {
        let s: VecDeque<Sample> = [vec![Some(20.0)], vec![Some(50.0)]].into();
        let auto = Chart { min: None, max: None, ..chart(ChartStyle::Line, vec![]) };
        assert_eq!(scale(&s, &auto), (0.0, 50.0));
        assert_eq!(scale(&s, &chart(ChartStyle::Line, vec![])), (0.0, 100.0));
        let neg: VecDeque<Sample> = [vec![Some(-5.0)], vec![Some(5.0)]].into();
        assert_eq!(scale(&neg, &auto), (-5.0, 5.0));
        let flat: VecDeque<Sample> = [vec![Some(0.0)]].into();
        assert_eq!(scale(&flat, &auto), (0.0, 1.0), "a flat line still has a scale");
    }

    #[test]
    fn a_line_is_drawn_where_its_values_are_with_a_dot_on_the_newest() {
        // 0 at the left end, 100 at the right end: the line rises from bottom left to top right
        let s: VecDeque<Sample> = (0..10).map(|i| vec![Some(f64::from(i) * 100.0 / 9.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Line, vec![]));
        assert_eq!((img.width, img.height, img.rgba.len()), (SIZE, SIZE, (SIZE * SIZE * 4) as usize));
        assert!(img.template);
        assert!(alpha(&img, 3, 39) > 200, "bottom left is on the line");
        assert!(alpha(&img, 39, 4) > 200, "top right is on the line");
        assert_eq!(alpha(&img, 39, 39), 0, "bottom right is empty");
        assert_eq!(alpha(&img, 4, 4), 0, "top left is empty");
        // a template is black; the platform colors it
        assert!(img.rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]));
        let flat: VecDeque<Sample> = (0..10).map(|_| vec![Some(50.0)]).collect();
        let img = render(&flat, &chart(ChartStyle::Line, vec![]));
        assert!(alpha(&img, 40, 24) > 100, "the dot on the newest value is wider than the line");
        assert_eq!(alpha(&img, 30, 24), 0);
    }

    #[test]
    fn fewer_samples_than_points_start_at_the_right() {
        let s: VecDeque<Sample> = [vec![Some(50.0)], vec![Some(50.0)]].into();
        let img = render(&s, &chart(ChartStyle::Line, vec![]));
        assert!(alpha(&img, 39, 22) > 200, "the newest sample is at the right edge");
        assert_eq!(alpha(&img, 5, 22), 0, "the left part waits for samples");
    }

    #[test]
    fn a_step_line_holds_each_value_until_the_next() {
        let s: VecDeque<Sample> = (0..10).map(|i| vec![Some(if i < 5 { 0.0 } else { 100.0 })]).collect();
        let img = render(&s, &chart(ChartStyle::Step, vec![]));
        // between sample 4 (x ≈ 19.7) and 5 (x ≈ 23.7) a step line stays at the bottom
        assert!(alpha(&img, 22, 40) > 200, "held at the old value");
        let line = render(&s, &chart(ChartStyle::Line, vec![]));
        assert!(alpha(&line, 22, 40) < 100, "a plain line climbs there");
    }

    #[test]
    fn an_area_fades_towards_the_bottom_and_leaves_the_top_empty() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(80.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Area, vec![]));
        let (high, low) = (alpha(&img, 22, 15), alpha(&img, 22, 40));
        assert!(high > low && low > 0, "a gradient: {high} over {low}");
        assert_eq!(alpha(&img, 22, 6), 0, "nothing above the line");
    }

    #[test]
    fn stacked_series_reach_their_sum() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(30.0), Some(70.0)]).collect();
        let img = render(&s, &chart(ChartStyle::StackedArea, vec![[255, 0, 0], [0, 0, 255]]));
        let px = |x: u32, y: u32| &img.rgba[((y * SIZE + x) * 4) as usize..][..4];
        assert_eq!(px(22, 38)[..3], [255, 0, 0], "the first series at the bottom");
        assert_eq!(px(22, 10)[..3], [0, 0, 255], "the second on top of it");
        assert_eq!(px(22, 3)[3], 255, "together they fill to the top");
        let bars = render(&s, &chart(ChartStyle::StackedBars, vec![[255, 0, 0], [0, 0, 255]]));
        assert_eq!(bars.rgba[((3 * SIZE + 40) * 4 + 3) as usize], 255, "the newest bar reaches the top");
    }

    #[test]
    fn bars_are_few_and_apart_and_the_newest_is_at_the_right() {
        let s: VecDeque<Sample> = (0..20).map(|_| vec![Some(100.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Bars, vec![]));
        let row: Vec<bool> = (0..SIZE).map(|x| alpha(&img, x, 30) > 128).collect();
        let starts = row.windows(2).filter(|w| !w[0] && w[1]).count() + usize::from(row[0]);
        assert_eq!(starts, 8, "{row:?}");
        let one: VecDeque<Sample> = [vec![Some(0.0)]].into();
        let img = render(&one, &chart(ChartStyle::Bars, vec![]));
        assert!(alpha(&img, 40, 41) > 0, "a zero still shows, at the right");
        assert_eq!(alpha(&img, 4, 41), 0);
    }

    #[test]
    fn a_mirror_puts_the_first_series_above_the_middle_and_the_second_below() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(100.0), Some(50.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Mirror, vec![]));
        assert!(alpha(&img, 22, 4) > 200, "the first series at the top");
        assert!(alpha(&img, 22, 31) > 200, "the second halfway down");
        assert!(alpha(&img, 22, 38) == 0, "and not further");
    }

    #[test]
    fn a_heatmap_cell_is_stronger_for_a_higher_value() {
        let s: VecDeque<Sample> = (0..10).map(|i| vec![Some(f64::from(i) * 10.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Heatmap, vec![]));
        assert!(alpha(&img, 40, 22) > alpha(&img, 4, 22) + 100);
    }

    #[test]
    fn a_meter_shows_the_newest_values_over_a_faint_track() {
        let s: VecDeque<Sample> = [vec![Some(0.0), Some(0.0)], vec![Some(100.0), Some(0.0)]].into();
        let img = render(&s, &chart(ChartStyle::Meter, vec![]));
        let full = alpha(&img, 15, 10);
        let track = alpha(&img, 28, 10);
        assert_eq!(full, 255, "the first meter is full");
        assert!(track > 20 && track < 90, "the second shows only its track: {track}");
    }

    #[test]
    fn a_ring_fills_clockwise_from_the_top() {
        let s: VecDeque<Sample> = [vec![Some(25.0)]].into();
        let img = render(&s, &chart(ChartStyle::Ring, vec![]));
        assert_eq!(alpha(&img, 39, 22), 255, "a quarter reaches the right side");
        let left = alpha(&img, 4, 22);
        assert!(left > 20 && left < 90, "the left side is track only: {left}");
        assert_eq!(alpha(&img, 22, 22), 0, "the middle is empty");
    }

    #[test]
    fn pie_slices_are_shares_of_the_sum_with_gaps() {
        let s: VecDeque<Sample> = [vec![Some(1.0), Some(1.0)]].into();
        let img = render(&s, &chart(ChartStyle::Pie, vec![[255, 0, 0], [0, 0, 255]]));
        let px = |x: u32, y: u32| &img.rgba[((y * SIZE + x) * 4) as usize..][..4];
        assert_eq!(px(32, 22)[..3], [255, 0, 0], "the first half is on the right");
        assert_eq!(px(12, 22)[..3], [0, 0, 255], "the second on the left");
        assert!(px(22, 8)[3] < 128, "a gap between them at the top");
        assert!(px(22, 22)[3] < 128, "the gaps meet in the middle");
        let donut = render(&s, &chart(ChartStyle::Donut, vec![]));
        assert_eq!(alpha(&donut, 16, 22), 0, "a donut has a hole");
        assert_eq!(alpha(&donut, 38, 22), 255, "the first slice is solid; the second, at the left, lighter");
    }

    #[test]
    fn series_get_their_colors_in_turn() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(20.0), Some(80.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Line, vec![[255, 0, 0], [0, 0, 255]]));
        assert!(!img.template);
        let px = |x: u32, y: u32| &img.rgba[((y * SIZE + x) * 4) as usize..][..4];
        assert_eq!(px(22, 33)[..3], [255, 0, 0], "the first series is red");
        assert_eq!(px(22, 11)[..3], [0, 0, 255], "the second is blue");
    }

    #[test]
    fn a_missing_number_breaks_the_line_and_nothing_draws_nothing() {
        let s: VecDeque<Sample> = (0..10).map(|i| if i == 5 { vec![None] } else { vec![Some(50.0)] }).collect();
        let img = render(&s, &chart(ChartStyle::Line, vec![]));
        assert!(alpha(&img, 23, 22) < 255, "the line has a gap where the number was missing");
        for (_, style) in ChartStyle::NAMES {
            let empty = render(&VecDeque::new(), &chart(style, vec![]));
            assert!(empty.rgba.chunks(4).all(|p| p[3] == 0), "{style:?}");
        }
    }

    #[test]
    fn every_style_draws_odd_samples_without_failing() {
        let odd: VecDeque<Sample> = [
            vec![Some(-5.0)],
            vec![None, Some(1e300)],
            vec![Some(0.0); MAX_SERIES],
            vec![Some(-1e300), None, Some(3.0)],
            vec![Some(50.0)],
        ]
        .into();
        for (name, style) in ChartStyle::NAMES {
            for points in [2, 3, 1000] {
                for colors in [vec![], vec![[1, 2, 3]]] {
                    let c = Chart { points, min: None, max: None, ..chart(style, colors) };
                    let img = render(&odd, &c);
                    assert_eq!(img.rgba.len(), (SIZE * SIZE * 4) as usize, "{name}");
                    let one: VecDeque<Sample> = [vec![Some(1.0)]].into();
                    render(&one, &c);
                }
            }
        }
    }

    #[test]
    fn axes_name_the_scale_drawn_and_the_window() {
        let samples: VecDeque<Sample> = [vec![Some(20.0)], vec![Some(37.5)]].into();
        let line = Chart { points: 60, ..chart(ChartStyle::Line, vec![]) };
        let a = axes(&samples, &line, Some(1000)).unwrap();
        assert_eq!(a.y, Some(("100".into(), "0".into())), "the chart's own min and max");
        assert_eq!(a.x, Some(("-1m".into(), "now".into())));
        // from a file: counted in lines; the scale follows the samples
        let auto = Chart { min: None, max: None, ..line.clone() };
        let a = axes(&samples, &auto, None).unwrap();
        assert_eq!((a.y, a.x), (Some(("37.5".into(), "0".into())), Some(("-60".into(), "now".into()))));
        // stacked styles reach the sum
        let stacked: VecDeque<Sample> = [vec![Some(3000.0), Some(9000.0)]].into();
        let a = axes(&stacked, &Chart { min: None, max: None, ..chart(ChartStyle::StackedBars, vec![]) }, None);
        assert_eq!(a.unwrap().y, Some(("12k".into(), "0".into())));
        // round styles have no axes; titles alone stay
        assert_eq!(axes(&samples, &chart(ChartStyle::Ring, vec![]), Some(1000)), None);
        let titled = Chart { axes: false, x_label: Some("time".into()), ..line };
        let a = axes(&samples, &titled, Some(1000)).unwrap();
        assert_eq!((a.y, a.x, a.x_title.as_deref()), (None, None, Some("time")));
    }

    /// The 2026-12-15 review: a data line with a 300-digit number made a 300-digit scale label,
    /// as wide as the menu allows.
    #[test]
    fn a_huge_or_tiny_value_still_makes_a_short_label() {
        for v in [1e300, -1e300, f64::MAX, f64::MIN, 3.5e15, 1e-300, -2.5e12, 9.99e14] {
            let s = short(v);
            assert!(s.len() <= 8, "{v}: {s}");
        }
        assert_eq!([2.5e12, 1.5e15, 1e300, -4e20].map(short), ["2.5T", "1.5e15", "1e300", "-4e20"]);
    }

    #[test]
    fn short_numbers_and_spans_fit_by_a_chart() {
        let n: Vec<String> = [0.0, -0.001, 2.5, 0.25, 37.0, 12.34, 123.4, 12_500.0, 1_500_000.0].map(short).into();
        assert_eq!(n, ["0", "0", "2.5", "0.25", "37", "12.3", "123", "12.5k", "1.5M"]);
        let d: Vec<String> = [45_000, 60_000, 90_000, 300_000, 5_400_000, 7_200_000, 86_400_000].map(duration).into();
        assert_eq!(d, ["45s", "1m", "90s", "5m", "90m", "2h", "1d"]);
    }

    #[test]
    fn the_menu_chart_is_a_wide_strip_with_more_bars_and_a_square_for_round_styles() {
        let s: VecDeque<Sample> = (0..60).map(|_| vec![Some(100.0)]).collect();
        let strip = render_menu(&s, &chart(ChartStyle::Bars, vec![]));
        assert_eq!((strip.width, strip.height), (MENU_WIDTH, MENU_HEIGHT));
        let w = strip.width;
        let row: Vec<bool> = (0..w).map(|x| strip.rgba[((50 * w + x) * 4 + 3) as usize] > 128).collect();
        let bars = row.windows(2).filter(|p| !p[0] && p[1]).count() + usize::from(row[0]);
        assert!(bars > 8, "the menu shows more bars than the tray: {bars}");
        let round = render_menu(&s, &chart(ChartStyle::Ring, vec![]));
        assert_eq!((round.width, round.height), (MENU_HEIGHT, MENU_HEIGHT));
        // a wide meter lies across: a full first series reaches the right end
        let meter = render_menu(&[vec![Some(100.0), Some(0.0)]].into(), &chart(ChartStyle::Meter, vec![]));
        let alpha_at = |x: u32, y: u32| meter.rgba[((y * meter.width + x) * 4 + 3) as usize];
        let first_row = (0..meter.height).find(|&y| alpha_at(150, y) == 255).expect("a full track");
        assert_eq!(alpha_at(MENU_WIDTH - 4, first_row + 2), 255);
    }

    #[test]
    fn the_tray_is_native_and_the_menu_in_color_unless_the_chart_says_otherwise() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(50.0), Some(20.0)]).collect();
        let auto = chart(ChartStyle::Line, vec![]);
        assert!(render(&s, &auto).template, "the tray keeps the native look");
        let menu = render_menu(&s, &auto);
        assert!(!menu.template, "the menu is in color");
        let first = |img: &Image| img.rgba.chunks(4).find(|p| p[3] == 255).map(|p| [p[0], p[1], p[2]]);
        assert!(PALETTE.contains(&first(&menu).unwrap()));
        let native = Chart { scheme: ColorScheme::Native, ..auto.clone() };
        assert!(render_menu(&s, &native).template);
        let palette = Chart { scheme: ColorScheme::Palette, ..auto.clone() };
        assert!(!render(&s, &palette).template, "the palette in the tray too");
        let own = chart(ChartStyle::Line, vec![[1, 2, 3]]);
        assert_eq!(first(&render_menu(&s, &own)), Some([1, 2, 3]), "own colors win everywhere");
    }
}

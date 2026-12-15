// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Charts of a live item's numbers: reading the numbers of a label, and drawing the last samples
//! into a small image for the tray icon. Pure: no toolkit draws them, so every tray backend can
//! show the image as it shows any icon.

use std::collections::VecDeque;

use gensystray_config::model::{Chart, ChartStyle};

use crate::menu::Image;

/// Width and height of a tray chart, in pixels: 22 points at twice the pixel density, which every
/// tray scales down cleanly.
pub const SIZE: u32 = 44;
/// Most series one chart draws; more numbers on a line are ignored.
pub const MAX_SERIES: usize = 8;
/// [`SIZE`] for pixel arithmetic.
const SIDE: f32 = 44.0;
/// [`SIZE`] for indexing.
const PIXELS: usize = 44;
/// Line width, in pixels.
const LINE: f32 = 3.0;
/// Opacity of each series in a template image (the platform colors it), in turn.
const TEMPLATE_ALPHA: [f32; 3] = [1.0, 0.6, 0.4];
/// Opacity of the filled space under an area chart.
const AREA_FILL: f32 = 0.45;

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
    let values = || samples.iter().flatten().flatten().copied();
    let lo = chart.min.unwrap_or_else(|| values().fold(0.0, f64::min));
    let hi = chart.max.unwrap_or_else(|| values().fold(f64::NEG_INFINITY, f64::max));
    if hi > lo { (lo, hi) } else { (lo, lo + 1.0) }
}

/// Draws the last samples, newest at the right. Without colors the image is a template: black
/// with opacity, which the platform colors (on macOS, the menu bar's own color).
pub fn render(samples: &VecDeque<Sample>, chart: &Chart) -> Image {
    let template = chart.colors.is_empty();
    // premultiplied RGBA, 0..1
    let mut canvas = vec![[0.0f32; 4]; PIXELS * PIXELS];
    let (lo, hi) = scale(samples, chart);
    // the plot area keeps one pixel free at the sides and two at the top and bottom
    let (left, right, top, bottom) = (1.0f32, SIDE - 1.0, 2.0f32, SIDE - 2.0);
    let slots = f32::from(chart.points.max(2));
    let step = (right - left) / (slots - 1.0);
    let offset = usize::from(chart.points).saturating_sub(samples.len());
    #[expect(clippy::cast_possible_truncation, reason = "a value between 0 and 1 scaled to the image height")]
    let y_of = |v: f64| bottom - (((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32) * (bottom - top);
    #[expect(clippy::cast_precision_loss, reason = "at most 1000 samples")]
    let x_of = |i: usize| left + (offset + i) as f32 * step;
    let series = samples.iter().map(Vec::len).max().unwrap_or(0);
    for s in 0..series {
        let (rgb, alpha) = if template {
            ([0.0; 3], TEMPLATE_ALPHA[s.min(TEMPLATE_ALPHA.len() - 1)])
        } else {
            (chart.colors[s % chart.colors.len()].map(|c| f32::from(c) / 255.0), 1.0)
        };
        let points: Vec<Option<(f32, f32)>> = samples
            .iter()
            .enumerate()
            .map(|(i, smp)| smp.get(s).copied().flatten().map(|v| (x_of(i), y_of(v))))
            .collect();
        let mut cover = vec![0.0f32; PIXELS * PIXELS];
        match chart.style {
            ChartStyle::Line => line(&mut cover, &points),
            ChartStyle::Area => {
                fill_under(&mut cover, &points, bottom, AREA_FILL);
                line(&mut cover, &points);
            }
            ChartStyle::Bars => bars(&mut cover, &points, step, bottom),
        }
        for (px, c) in canvas.iter_mut().zip(&cover) {
            let a = c * alpha;
            // `a` over what is there
            for k in 0..3 {
                px[k] = rgb[k] * a + px[k] * (1.0 - a);
            }
            px[3] = a + px[3] * (1.0 - a);
        }
    }
    let mut rgba = Vec::with_capacity(PIXELS * PIXELS * 4);
    for [red, green, blue, alpha] in canvas {
        let straight = |c: f32| if alpha > 0.0 { to_byte(c / alpha) } else { 0 };
        rgba.extend([straight(red), straight(green), straight(blue), to_byte(alpha)]);
    }
    Image { width: SIZE, height: SIZE, rgba, template }
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=255 first")]
fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Coverage of a line `LINE` pixels wide through the points; a missing point breaks it.
fn line(cover: &mut [f32], points: &[Option<(f32, f32)>]) {
    let mut prev: Option<(f32, f32)> = None;
    for p in points {
        match (prev, *p) {
            (Some(a), Some(b)) => segment(cover, a, b),
            // a point alone (the first sample, or after a gap) is a dot
            (None, Some(b)) => segment(cover, b, b),
            _ => {}
        }
        prev = *p;
    }
}

/// Adds the coverage of the segment `a`–`b`, `LINE` wide with round ends, smoothed over one pixel.
fn segment(cover: &mut [f32], from: (f32, f32), to: (f32, f32)) {
    let radius = LINE / 2.0;
    let (x0, x1) = ((from.0.min(to.0) - radius - 1.0).max(0.0), (from.0.max(to.0) + radius + 1.0).min(SIDE - 1.0));
    let (y0, y1) = ((from.1.min(to.1) - radius - 1.0).max(0.0), (from.1.max(to.1) + radius + 1.0).min(SIDE - 1.0));
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len2 = dx * dx + dy * dy;
    for row in pixels(y0, y1) {
        for col in pixels(x0, x1) {
            #[expect(clippy::cast_precision_loss, reason = "pixel indices below 44")]
            let (px, py) = (col as f32 + 0.5, row as f32 + 0.5);
            // the nearest point of the segment, as a fraction of its length
            let along =
                if len2 > 0.0 { (((px - from.0) * dx + (py - from.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let (cx, cy) = (from.0 + along * dx - px, from.1 + along * dy - py);
            let c = (radius + 0.5 - (cx * cx + cy * cy).sqrt()).clamp(0.0, 1.0);
            let i = row * PIXELS + col;
            cover[i] = cover[i].max(c);
        }
    }
}

/// The pixel indices from `from` to `to` (both in the image).
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "callers clamp to the image")]
fn pixels(from: f32, to: f32) -> std::ops::RangeInclusive<usize> {
    (from.floor() as usize)..=(to.floor() as usize)
}

/// Fills the space between the line and `bottom` with opacity `amount`.
fn fill_under(cover: &mut [f32], points: &[Option<(f32, f32)>], bottom: f32, amount: f32) {
    for pair in points.windows(2) {
        let (Some(a), Some(b)) = (pair[0], pair[1]) else { continue };
        for x in pixels(a.0.max(0.0), (b.0 - 0.001).max(a.0).min(SIDE - 1.0)) {
            #[expect(clippy::cast_precision_loss, reason = "pixel indices below 44")]
            let px = x as f32 + 0.5;
            let t = if b.0 > a.0 { ((px - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 0.0 };
            let top = a.1 + t * (b.1 - a.1);
            column(cover, x, top, bottom, amount);
        }
    }
}

/// Fills column `x` from `top` down to `bottom`, the top pixel in part.
fn column(cover: &mut [f32], x: usize, top: f32, bottom: f32, amount: f32) {
    for y in pixels(top.max(0.0), (bottom - 0.001).min(SIDE - 1.0)) {
        #[expect(clippy::cast_precision_loss, reason = "pixel indices below 44")]
        let part = ((y as f32 + 1.0) - top).clamp(0.0, 1.0);
        let i = y * PIXELS + x;
        cover[i] = cover[i].max(part * amount);
    }
}

/// One bar per sample, `step` wide (less a gap when there is room), from `bottom` up to its value.
fn bars(cover: &mut [f32], points: &[Option<(f32, f32)>], step: f32, bottom: f32) {
    let width = if step >= 3.0 { step - 1.0 } else { step.max(1.0) };
    for &(x, y) in points.iter().flatten() {
        let (from, to) = ((x - width / 2.0).max(0.0), (x + width / 2.0 - 0.001).min(SIDE - 1.0));
        // a value at the bottom of the scale still shows as a one-pixel bar
        let top = y.min(bottom - 1.0);
        for px in pixels(from, to.max(from)) {
            column(cover, px, top, bottom, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gensystray_config::model::Pos;

    fn chart(style: ChartStyle, colors: Vec<[u8; 3]>) -> Chart {
        Chart { points: 10, style, min: Some(0.0), max: Some(100.0), in_tray: true, colors, span: Pos::default() }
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
    fn a_line_is_drawn_where_its_values_are() {
        // 0 at the left end, 100 at the right end: the line rises from bottom left to top right
        let s: VecDeque<Sample> = (0..10).map(|i| vec![Some(f64::from(i) * 100.0 / 9.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Line, vec![]));
        assert_eq!((img.width, img.height, img.rgba.len()), (SIZE, SIZE, (SIZE * SIZE * 4) as usize));
        assert!(img.template);
        assert!(alpha(&img, 2, 41) > 200, "bottom left is on the line");
        assert!(alpha(&img, 41, 3) > 200, "top right is on the line");
        assert_eq!(alpha(&img, 41, 41), 0, "bottom right is empty");
        assert_eq!(alpha(&img, 2, 3), 0, "top left is empty");
        // a template is black; the platform colors it
        assert!(img.rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]));
    }

    #[test]
    fn fewer_samples_than_points_start_at_the_right() {
        let s: VecDeque<Sample> = [vec![Some(50.0)], vec![Some(50.0)]].into();
        let img = render(&s, &chart(ChartStyle::Line, vec![]));
        assert!(alpha(&img, 42, 22) > 200, "the newest sample is at the right edge");
        assert_eq!(alpha(&img, 5, 22), 0, "the left part waits for samples");
    }

    #[test]
    fn area_and_bars_fill_down_to_the_bottom() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(50.0)]).collect();
        let area = render(&s, &chart(ChartStyle::Area, vec![]));
        let below = alpha(&area, 22, 35);
        assert!(below > 90 && below < 140, "the area is filled lightly: {below}");
        assert_eq!(alpha(&area, 22, 10), 0, "nothing above the line");
        let bars = render(&s, &chart(ChartStyle::Bars, vec![]));
        assert_eq!(alpha(&bars, 1, 35), 255, "a bar is solid");
        assert_eq!(alpha(&bars, 1, 10), 0);
    }

    #[test]
    fn series_get_their_colors_in_turn() {
        let s: VecDeque<Sample> = (0..10).map(|_| vec![Some(20.0), Some(80.0)]).collect();
        let img = render(&s, &chart(ChartStyle::Line, vec![[255, 0, 0], [0, 0, 255]]));
        assert!(!img.template);
        let px = |x: u32, y: u32| &img.rgba[((y * SIZE + x) * 4) as usize..][..4];
        let (low, high) = (px(22, 33), px(22, 10));
        assert_eq!(low[..3], [255, 0, 0], "the first series is red");
        assert_eq!(high[..3], [0, 0, 255], "the second is blue");
    }

    #[test]
    fn a_missing_number_breaks_the_line_and_nothing_draws_nothing() {
        let s: VecDeque<Sample> = (0..10).map(|i| if i == 5 { vec![None] } else { vec![Some(50.0)] }).collect();
        let img = render(&s, &chart(ChartStyle::Line, vec![]));
        let gap_x = 1 + (5 * 42 / 9);
        assert!(alpha(&img, gap_x, 22) < 255, "the line has a gap where the number was missing");
        let empty = render(&VecDeque::new(), &chart(ChartStyle::Line, vec![]));
        assert!(empty.rgba.chunks(4).all(|p| p[3] == 0));
    }
}

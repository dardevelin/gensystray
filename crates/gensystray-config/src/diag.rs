// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Source spans and diagnostics with line:column rendering.

use std::fmt::{self, Write as _};

/// A byte range in the source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "config files are capped far below 4 GiB")]
        Self { start: start as u32, end: end as u32 }
    }

    /// Smallest span covering both.
    #[must_use]
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start.min(other.start), end: self.end.max(other.end) }
    }
}

/// How serious a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

/// One message about the config, anchored at a span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub span: Span,
    pub message: String,
    pub help: Option<String>,
}

impl Diagnostic {
    pub fn error(span: Span, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, span, message: message.into(), help: None }
    }

    pub fn warning(span: Span, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, span, message: message.into(), help: None }
    }

    #[must_use]
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Renders the diagnostic with a source excerpt and a caret, like a compiler.
    pub fn render(&self, file: &str, src: &str) -> String {
        let (line, col, line_text) = locate(src, self.span.start as usize);
        let kind = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let width = (self.span.end.saturating_sub(self.span.start) as usize)
            .clamp(1, line_text.len().saturating_sub(col - 1).max(1));
        let gutter = line.to_string().len();
        let mut out = format!("{kind}: {}\n", self.message);
        let _ = writeln!(out, "{:gutter$}--> {file}:{line}:{col}", "");
        let _ = writeln!(out, "{:gutter$} |", "");
        let _ = writeln!(out, "{line} | {line_text}");
        let _ = writeln!(out, "{:gutter$} | {:pad$}{}", "", "", "^".repeat(width), pad = col - 1);
        if let Some(help) = &self.help {
            let _ = writeln!(out, "{:gutter$} = help: {help}", "");
        }
        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Returns 1-based line, 1-based column (in chars) and the text of the line holding `offset`.
pub fn locate(src: &str, offset: usize) -> (usize, usize, &str) {
    let offset = offset.min(src.len());
    let line_start = src[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line_end = src[offset..].find('\n').map_or(src.len(), |i| offset + i);
    let line = src[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
    let col = src[line_start..offset].chars().count() + 1;
    (line, col, src[line_start..line_end].trim_end_matches('\r'))
}

/// A list of diagnostics, with helpers to ask whether any is fatal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics(pub Vec<Diagnostic>);

/// The most messages one load keeps. Each is located and drawn with its line, which reads the file
/// from the start: thousands of them (a pasted file of unknown keys) took seconds on every save.
pub const MAX_DIAGNOSTICS: usize = 100;

impl Diagnostics {
    /// Keeps `d`, up to [`MAX_DIAGNOSTICS`] messages; past that, only the first error, so that a
    /// broken config is still refused, and one note says the rest were left out.
    pub fn push(&mut self, d: Diagnostic) {
        let n = self.0.len();
        if n < MAX_DIAGNOSTICS || (d.severity == Severity::Error && !self.has_errors()) {
            self.0.push(d);
        } else if n == MAX_DIAGNOSTICS {
            let more =
                Diagnostic::warning(d.span, format!("more than {MAX_DIAGNOSTICS} messages; the rest are not shown"));
            self.0.push(more);
        }
    }

    pub fn has_errors(&self) -> bool {
        self.0.iter().any(|d| d.severity == Severity::Error)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Diagnostic> {
        self.0.iter()
    }

    /// Renders every diagnostic, sorted by position.
    pub fn render(&self, file: &str, src: &str) -> String {
        let mut sorted: Vec<&Diagnostic> = self.0.iter().collect();
        sorted.sort_by_key(|d| (d.span.start, std::cmp::Reverse(d.severity)));
        sorted.iter().map(|d| d.render(file, src)).collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    /// The 2026-12-15 review: 100 000 unknown keys made a load and its report take 6 s, on the
    /// thread that runs the tray, at every save of the file.
    #[test]
    fn a_load_keeps_a_bounded_number_of_messages_and_still_sees_the_error() {
        let mut d = Diagnostics::default();
        let at = Span { start: 0, end: 1 };
        for _ in 0..10_000 {
            d.push(Diagnostic::warning(at, "unknown key"));
        }
        d.push(Diagnostic::error(at, "unclosed `{`"));
        d.push(Diagnostic::error(at, "second error"));
        assert!(d.has_errors(), "the error past the limit is kept");
        assert_eq!(d.0.len(), MAX_DIAGNOSTICS + 2, "the limit, the note and the first error");
        assert!(d.0.iter().any(|x| x.message.starts_with("more than")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_reports_line_and_column() {
        let src = "a = 1\nbb = \"é x\"\n";
        let off = src.find('x').unwrap();
        let (line, col, text) = locate(src, off);
        assert_eq!((line, col, text), (2, 9, "bb = \"é x\""));
    }

    #[test]
    fn render_points_caret_at_span() {
        let src = "tray {\n  icno = \"x\"\n}\n";
        let start = src.find("icno").unwrap();
        let d = Diagnostic::error(Span::new(start, start + 4), "unknown key `icno`").with_help("did you mean `icon`?");
        let r = d.render("t.cfg", src);
        assert!(r.contains("--> t.cfg:2:3"), "{r}");
        assert!(r.contains("  |   ^^^^"), "{r}");
        assert!(r.contains("help: did you mean `icon`?"), "{r}");
    }
}

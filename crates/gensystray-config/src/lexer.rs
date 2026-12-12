// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Tokenizer for the UCL subset that gensystray configs use.
//!
//! String escapes follow libucl exactly, so v2 configs decode to the same bytes:
//! - `"..."`: `\n \r \t \b \f \\ \" \/ \uXXXX`; any other `\c` becomes `c`.
//! - `'...'`: only `\'` and a backslash-newline continuation are escapes; other backslashes stay.
//! - `<<EOD` heredocs: uppercase terminator, content up to a line that starts with the terminator
//!   followed by newline, `;`, `,` or end of input. The last newline is not part of the value.
//! - `$VAR` is never expanded (v2 registered no UCL variables).

use crate::diag::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Eq,
    Colon,
    Semi,
    Comma,
    /// A quoted string or a heredoc, already unescaped.
    Str(String),
    /// A bare word: identifier, number, boolean or unquoted string.
    Word(String),
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// A newline appeared between the previous token and this one.
    pub newline_before: bool,
    /// The token was a heredoc (kept for the printer).
    pub heredoc: bool,
}

/// Largest accepted config file. Bigger inputs are refused before lexing.
pub const MAX_SOURCE_LEN: usize = 4 * 1024 * 1024;

pub fn lex(src: &str) -> Result<Vec<Token>, Diagnostic> {
    if src.len() > MAX_SOURCE_LEN {
        return Err(Diagnostic::error(Span::new(0, 0), "config file is larger than 4 MiB"));
    }
    let mut lx = Lexer { src, b: src.as_bytes(), pos: 0, out: Vec::new() };
    lx.run()?;
    Ok(lx.out)
}

struct Lexer<'a> {
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    out: Vec<Token>,
}

fn is_word_byte(c: u8) -> bool {
    !matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'[' | b']' | b'=' | b';' | b',' | b'"' | b'\'')
}

impl Lexer<'_> {
    fn peek(&self, off: usize) -> Option<u8> {
        self.b.get(self.pos + off).copied()
    }

    fn push(&mut self, tok: Tok, start: usize, newline_before: bool, heredoc: bool) {
        self.out.push(Token { tok, span: Span::new(start, self.pos), newline_before, heredoc });
    }

    /// Skips whitespace and comments; reports whether a newline was crossed.
    fn skip_trivia(&mut self) -> Result<bool, Diagnostic> {
        let mut newline = false;
        loop {
            match self.peek(0) {
                Some(b'\n') => {
                    newline = true;
                    self.pos += 1;
                }
                Some(b' ' | b'\t' | b'\r') => self.pos += 1,
                Some(b'#') => self.skip_line(),
                Some(b'/') if self.peek(1) == Some(b'/') => self.skip_line(),
                Some(b'/') if self.peek(1) == Some(b'*') => {
                    newline |= self.skip_block_comment()?;
                }
                _ => return Ok(newline),
            }
        }
    }

    fn skip_line(&mut self) {
        while let Some(c) = self.peek(0) {
            if c == b'\n' {
                break;
            }
            self.pos += 1;
        }
    }

    /// Block comments nest, as in libucl.
    fn skip_block_comment(&mut self) -> Result<bool, Diagnostic> {
        let start = self.pos;
        let mut depth = 0usize;
        let mut newline = false;
        while self.pos < self.b.len() {
            if self.peek(0) == Some(b'/') && self.peek(1) == Some(b'*') {
                depth += 1;
                self.pos += 2;
            } else if self.peek(0) == Some(b'*') && self.peek(1) == Some(b'/') {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return Ok(newline);
                }
            } else {
                newline |= self.peek(0) == Some(b'\n');
                self.pos += 1;
            }
        }
        Err(Diagnostic::error(Span::new(start, start + 2), "unterminated block comment")
            .with_help("close it with `*/`"))
    }

    fn run(&mut self) -> Result<(), Diagnostic> {
        loop {
            let nl = self.skip_trivia()?;
            let start = self.pos;
            let Some(c) = self.peek(0) else {
                self.push(Tok::Eof, start, nl, false);
                return Ok(());
            };
            let single = |t| Some(t);
            let punct = match c {
                b'{' => single(Tok::LBrace),
                b'}' => single(Tok::RBrace),
                b'[' => single(Tok::LBracket),
                b']' => single(Tok::RBracket),
                b'=' => single(Tok::Eq),
                b';' => single(Tok::Semi),
                b',' => single(Tok::Comma),
                b':' => single(Tok::Colon),
                _ => None,
            };
            if let Some(t) = punct {
                self.pos += 1;
                self.push(t, start, nl, false);
                continue;
            }
            match c {
                b'"' => {
                    let s = self.double_quoted()?;
                    self.push(Tok::Str(s), start, nl, false);
                }
                b'\'' => {
                    let s = self.single_quoted()?;
                    self.push(Tok::Str(s), start, nl, false);
                }
                b'<' if self.peek(1) == Some(b'<') && self.heredoc_ahead() => {
                    let s = self.heredoc()?;
                    self.push(Tok::Str(s), start, nl, true);
                }
                _ => {
                    self.word();
                    let w = self.src[start..self.pos].to_owned();
                    self.push(Tok::Word(w), start, nl, false);
                }
            }
        }
    }

    fn word(&mut self) {
        while let Some(c) = self.peek(0) {
            if !is_word_byte(c) {
                break;
            }
            // `key: value` — a colon followed by a space or a value start ends the word.
            if c == b':'
                && self.pos > 0
                && matches!(self.peek(1), None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'{' | b'['))
            {
                break;
            }
            self.pos += 1;
        }
    }

    fn double_quoted(&mut self) -> Result<String, Diagnostic> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek(0) else {
                return Err(Diagnostic::error(Span::new(start, start + 1), "unterminated string")
                    .with_help("add the closing `\"`"));
            };
            match c {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                // libucl ends a double-quoted string at the line end ("unexpected newline").
                b'\n' => {
                    return Err(Diagnostic::error(Span::new(start, start + 1), "unterminated string").with_help(
                        "add the closing `\"` on the same line; for several lines use a heredoc: <<EOD ... EOD",
                    ));
                }
                b'\\' => {
                    let esc_start = self.pos;
                    self.pos += 1;
                    let Some(e) = self.peek(0) else { continue };
                    self.pos += 1;
                    match e {
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => out.push(self.unicode_escape(esc_start)?),
                        _ => {
                            // libucl drops the backslash and keeps the character.
                            let ch = self.src[self.pos - 1..].chars().next().unwrap_or('\\');
                            self.pos += ch.len_utf8() - 1;
                            out.push(ch);
                        }
                    }
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next().unwrap_or('\u{fffd}');
                    self.pos += ch.len_utf8();
                    out.push(ch);
                }
            }
        }
    }

    fn unicode_escape(&mut self, esc_start: usize) -> Result<char, Diagnostic> {
        let hex = self.src.get(self.pos..self.pos + 4).unwrap_or("");
        let bad = || {
            Diagnostic::error(Span::new(esc_start, esc_start + 2), "invalid \\u escape")
                .with_help("use four hex digits, for example \\u00e9")
        };
        let v = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
        if hex.len() != 4 {
            return Err(bad());
        }
        self.pos += 4;
        Ok(char::from_u32(v).unwrap_or('\u{fffd}'))
    }

    fn single_quoted(&mut self) -> Result<String, Diagnostic> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek(0) else {
                return Err(Diagnostic::error(Span::new(start, start + 1), "unterminated string")
                    .with_help("add the closing `'`"));
            };
            match c {
                b'\'' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' if self.peek(1) == Some(b'\'') => {
                    out.push('\'');
                    self.pos += 2;
                }
                b'\\' if self.peek(1) == Some(b'\n') => self.pos += 2,
                b'\\' if self.peek(1) == Some(b'\r') && self.peek(2) == Some(b'\n') => self.pos += 3,
                _ => {
                    let ch = self.src[self.pos..].chars().next().unwrap_or('\u{fffd}');
                    self.pos += ch.len_utf8();
                    out.push(ch);
                }
            }
        }
    }

    fn heredoc_ahead(&self) -> bool {
        let rest = &self.b[self.pos + 2..];
        let n = rest.iter().take_while(|c| c.is_ascii_uppercase()).count();
        n > 0 && rest.get(n) == Some(&b'\n')
    }

    fn heredoc(&mut self) -> Result<String, Diagnostic> {
        let start = self.pos;
        self.pos += 2;
        let term_start = self.pos;
        while self.peek(0).is_some_and(|c| c.is_ascii_uppercase()) {
            self.pos += 1;
        }
        let term = &self.src[term_start..self.pos];
        self.pos += 1; // the newline after the terminator name
        let body_start = self.pos;
        let mut line_start = self.pos;
        loop {
            let rest = &self.src[line_start..];
            if let Some(after) = rest.strip_prefix(term)
                && matches!(after.as_bytes().first(), None | Some(b'\n' | b';' | b',' | b'\r'))
            {
                // The value excludes the newline that precedes the terminator.
                let body_end = line_start.saturating_sub(1).max(body_start);
                let body = self.src[body_start..body_end].to_owned();
                self.pos = line_start + term.len();
                return Ok(body);
            }
            match rest.find('\n') {
                Some(i) => line_start += i + 1,
                None => {
                    return Err(Diagnostic::error(Span::new(start, term_start + term.len()), "unterminated heredoc")
                        .with_help(format!("end it with a line that starts with `{term}`")));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        lex(src).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn lexes_block_with_labels() {
        assert_eq!(
            toks(r#"on exit 0 { label = "OK" }"#),
            vec![
                Tok::Word("on".into()),
                Tok::Word("exit".into()),
                Tok::Word("0".into()),
                Tok::LBrace,
                Tok::Word("label".into()),
                Tok::Eq,
                Tok::Str("OK".into()),
                Tok::RBrace,
                Tok::Eof
            ]
        );
    }

    #[test]
    fn double_quote_escapes_match_libucl() {
        assert_eq!(toks(r#""a\nb\"c\$dé""#)[0], Tok::Str("a\nb\"c$dé".into()));
    }

    #[test]
    fn single_quotes_keep_backslashes() {
        assert_eq!(toks(r"'a\nb\'c'")[0], Tok::Str("a\\nb'c".into()));
    }

    #[test]
    fn heredoc_excludes_last_newline() {
        let t = toks("command = <<EOD\n#!/bin/sh\necho hi\nEOD\nx = 1");
        assert_eq!(t[2], Tok::Str("#!/bin/sh\necho hi".into()));
        assert_eq!(t[3], Tok::Word("x".into()));
    }

    #[test]
    fn heredoc_terminator_must_start_line_and_end_cleanly() {
        let t = toks("a = <<EOD\nEODX\nEOD;");
        assert_eq!(t[2], Tok::Str("EODX".into()));
    }

    #[test]
    fn comments_are_skipped_and_nest() {
        assert_eq!(toks("# a\n// b\n/* c /* d */ e */ x"), vec![Tok::Word("x".into()), Tok::Eof]);
    }

    #[test]
    fn path_words_keep_slash_star() {
        assert_eq!(toks("~/notes/*.md")[0], Tok::Word("~/notes/*.md".into()));
    }

    #[test]
    fn colon_separates_key_value() {
        assert_eq!(toks("a: 1")[..3], [Tok::Word("a".into()), Tok::Colon, Tok::Word("1".into())]);
    }

    #[test]
    fn reports_unterminated_string_position() {
        let e = lex("a = \"oops").unwrap_err();
        assert_eq!(e.span.start, 4);
    }

    #[test]
    fn utf8_passes_through_untouched() {
        assert_eq!(toks("\"café ☕\"")[0], Tok::Str("café ☕".into()));
    }
}

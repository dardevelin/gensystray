// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Syntax tree for the UCL subset, and its parser.
//!
//! The tree keeps every entry in source order, repeated keys included. This is what lets
//! `on exit 0 {}` / `on exit 1 {}` live side by side without the v2 pre-parser.

use crate::diag::{Diagnostic, Span};
use crate::lexer::{Tok, Token, lex};

/// `key label label ... = value` or `key label ... { block }`.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub key: Scalar,
    pub labels: Vec<Scalar>,
    pub value: Value,
    pub span: Span,
}

/// A string-like token: bare word, quoted string or heredoc.
#[derive(Debug, Clone, PartialEq)]
pub struct Scalar {
    pub text: String,
    pub span: Span,
    pub quoted: bool,
    pub heredoc: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Scalar(Scalar),
    Array(Vec<Value>, Span),
    Block(Vec<Node>, Span),
}

impl Value {
    pub fn span(&self) -> Span {
        match self {
            Value::Scalar(s) => s.span,
            Value::Array(_, sp) | Value::Block(_, sp) => *sp,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Value::Scalar(s) if s.quoted => "string",
            Value::Scalar(_) => "bare word",
            Value::Array(..) => "array",
            Value::Block(..) => "block",
        }
    }
}

/// Deepest nesting of blocks and arrays. Deeper input is refused instead of risking the stack.
pub const MAX_DEPTH: usize = 64;

/// Parses a whole file into its top-level entries.
pub fn parse(src: &str) -> Result<Vec<Node>, Diagnostic> {
    let toks = lex(src)?;
    let mut p = Parser { toks, pos: 0, src, suspect: None };
    let nodes = p.entries(0, None)?;
    match &p.cur().tok {
        Tok::Eof => Ok(nodes),
        _ => Err(Diagnostic::error(p.cur().span, "unexpected `}`").with_help("remove it, or open a block before it")),
    }
}

struct Parser<'a> {
    toks: Vec<Token>,
    pos: usize,
    src: &'a str,
    /// The first block whose body had an entry at the block's own indentation: when a `{` turns out
    /// unclosed, this is most likely the one missing its `}`. (open brace, the entry's key)
    suspect: Option<(Span, Span)>,
}

/// Indentation (in bytes) of the line holding byte `at`.
fn indent(src: &str, at: u32) -> usize {
    let at = (at as usize).min(src.len());
    let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
    src[line_start..].bytes().take_while(|b| *b == b' ' || *b == b'\t').count()
}

impl Parser<'_> {
    fn cur(&self) -> &Token {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let t = self.cur().clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn scalar(t: &Token) -> Option<Scalar> {
        match &t.tok {
            Tok::Str(s) => Some(Scalar { text: s.clone(), span: t.span, quoted: true, heredoc: t.heredoc }),
            Tok::Word(w) => Some(Scalar { text: w.clone(), span: t.span, quoted: false, heredoc: false }),
            _ => None,
        }
    }

    /// Entries until `}` or end of input (neither is consumed). `open`: the `{` of the enclosing block.
    fn entries(&mut self, depth: usize, open: Option<Span>) -> Result<Vec<Node>, Diagnostic> {
        let mut out = Vec::new();
        let block_indent = open.map(|o| indent(self.src, o.start));
        loop {
            while matches!(self.cur().tok, Tok::Semi | Tok::Comma) {
                self.bump();
            }
            if matches!(self.cur().tok, Tok::RBrace | Tok::Eof) {
                return Ok(out);
            }
            if let (Some(bi), Some(o), None) = (block_indent, open, self.suspect)
                && self.cur().newline_before
                && indent(self.src, self.cur().span.start) <= bi
            {
                self.suspect = Some((o, self.cur().span));
            }
            out.push(self.entry(depth)?);
        }
    }

    /// The error for an unclosed `{` at `open`: blames the likelier block when one was seen.
    fn unclosed(&self, open: Span) -> Diagnostic {
        match self.suspect {
            Some((o, next)) if o != open => {
                let line = self.src[..next.start as usize].matches('\n').count() + 1;
                Diagnostic::error(o, "this `{` is not closed")
                    .with_help(format!("line {line} starts a new entry at the same indentation; add `}}` before it"))
            }
            _ => Diagnostic::error(open, "unclosed `{`").with_help("add the matching `}`"),
        }
    }

    fn entry(&mut self, depth: usize) -> Result<Node, Diagnostic> {
        let kt = self.bump();
        let Some(key) = Self::scalar(&kt) else {
            return Err(Diagnostic::error(kt.span, format!("expected a key, found {}", describe(&kt.tok))));
        };
        let mut labels = Vec::new();
        while let Some(s) = Self::scalar(self.cur()) {
            if self.cur().newline_before {
                break;
            }
            labels.push(s);
            self.bump();
        }
        let value = match self.cur().tok {
            Tok::Eq | Tok::Colon => {
                self.bump();
                self.value(depth)?
            }
            Tok::LBrace | Tok::LBracket => self.value(depth)?,
            _ => {
                // UCL `key value` form: the single label is the value.
                if labels.len() == 1 {
                    Value::Scalar(labels.pop().expect("one label present"))
                } else {
                    let at = labels.last().map_or(key.span, |l| l.span);
                    return Err(Diagnostic::error(at, format!("`{}` has no value", key.text))
                        .with_help(format!("write `{} = <value>` or `{} {{ ... }}`", key.text, key.text)));
                }
            }
        };
        let span = key.span.to(value.span());
        Ok(Node { key, labels, value, span })
    }

    fn value(&mut self, depth: usize) -> Result<Value, Diagnostic> {
        if depth >= MAX_DEPTH {
            return Err(Diagnostic::error(self.cur().span, "nesting is too deep (limit 64)"));
        }
        let t = self.bump();
        match t.tok {
            Tok::LBrace => {
                let nodes = self.entries(depth + 1, Some(t.span))?;
                let close = self.bump();
                if close.tok != Tok::RBrace {
                    return Err(self.unclosed(t.span));
                }
                Ok(Value::Block(nodes, t.span.to(close.span)))
            }
            Tok::LBracket => {
                let mut items = Vec::new();
                loop {
                    while self.cur().tok == Tok::Comma {
                        self.bump();
                    }
                    if self.cur().tok == Tok::RBracket {
                        let close = self.bump();
                        return Ok(Value::Array(items, t.span.to(close.span)));
                    }
                    if self.cur().tok == Tok::Eof {
                        return Err(Diagnostic::error(t.span, "unclosed `[`").with_help("add the matching `]`"));
                    }
                    items.push(self.value(depth + 1)?);
                }
            }
            Tok::Str(_) | Tok::Word(_) => Ok(Value::Scalar(Self::scalar(&t).expect("scalar token"))),
            ref other => Err(Diagnostic::error(t.span, format!("expected a value, found {}", describe(other)))),
        }
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::LBrace => "`{`".into(),
        Tok::RBrace => "`}`".into(),
        Tok::LBracket => "`[`".into(),
        Tok::RBracket => "`]`".into(),
        Tok::Eq => "`=`".into(),
        Tok::Colon => "`:`".into(),
        Tok::Semi => "`;`".into(),
        Tok::Comma => "`,`".into(),
        Tok::Str(_) => "a string".into(),
        Tok::Word(w) => format!("`{w}`"),
        Tok::Eof => "end of file".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(nodes: &[Node]) -> Vec<String> {
        nodes.iter().map(|n| n.key.text.clone()).collect()
    }

    #[test]
    fn keeps_repeated_on_blocks_in_order() {
        let src = r#"live { on exit 0 { label = "OK" } on exit 1 { label = "FAIL" } on output "x" {} }"#;
        let top = parse(src).unwrap();
        let Value::Block(inner, _) = &top[0].value else { panic!() };
        assert_eq!(keys(inner), ["on", "on", "on"]);
        let labels: Vec<Vec<&str>> = inner.iter().map(|n| n.labels.iter().map(|l| l.text.as_str()).collect()).collect();
        assert_eq!(labels, [vec!["exit", "0"], vec!["exit", "1"], vec!["output", "x"]]);
    }

    #[test]
    fn semicolons_and_one_line_blocks() {
        let top = parse(r#"item { label = "{filename}"; command = "xdg-open {filepath}" }"#).unwrap();
        let Value::Block(inner, _) = &top[0].value else { panic!() };
        assert_eq!(keys(inner), ["label", "command"]);
    }

    #[test]
    fn entries_without_separators_on_one_line() {
        let top = parse(r#"tray { icon = "a" tooltip = "b" }"#).unwrap();
        let Value::Block(inner, _) = &top[0].value else { panic!() };
        assert_eq!(keys(inner), ["icon", "tooltip"]);
    }

    #[test]
    fn implicit_value_form() {
        let top = parse("refresh 2s;\norder 3").unwrap();
        assert!(matches!(&top[0].value, Value::Scalar(s) if s.text == "2s"));
        assert!(matches!(&top[1].value, Value::Scalar(s) if s.text == "3"));
    }

    #[test]
    fn nested_arrays() {
        let top = parse(r#"command = [["a", "b"], ["c"]]"#).unwrap();
        let Value::Array(outer, _) = &top[0].value else { panic!() };
        assert_eq!(outer.len(), 2);
    }

    #[test]
    fn rejects_stray_close_brace() {
        assert!(parse("a = 1 }").is_err());
    }

    #[test]
    fn rejects_unclosed_block_with_span_at_open() {
        let e = parse("item \"x\" {\n  command = \"y\"\n").unwrap_err();
        assert_eq!(e.span.start, 9);
    }

    #[test]
    fn refuses_deep_nesting() {
        let src = "a = ".to_owned() + &"[".repeat(200) + &"]".repeat(200);
        assert!(parse(&src).is_err());
    }
}

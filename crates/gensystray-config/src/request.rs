// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! The pure rules of `request { }`: which URLs it may ask, `${NAME}` in its texts, the paths of
//! `select`, and its label.
//!
//! The config checks them at load. The fetch endpoint checks the URL again when it sends it, after
//! `${NAME}` is filled in, and on every redirect.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::model::Method;

/// Hosts that a request may ask over plain `http://`: this machine only.
pub const LOCAL_HOSTS: &[&str] = &["localhost", "127.0.0.1", "[::1]"];

/// Headers that gensystray sets itself; a config may not set them.
pub const RESERVED_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Https,
    Http,
}

/// Where a URL goes: scheme, host (lowercase; an IPv6 address keeps its brackets) and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub scheme: Scheme,
    pub host: String,
    pub port: Option<u16>,
}

impl Origin {
    /// The port, with the scheme's default when the URL names none.
    pub fn port_or_default(&self) -> u16 {
        self.port.unwrap_or(match self.scheme {
            Scheme::Https => 443,
            Scheme::Http => 80,
        })
    }

    /// Same scheme, host and port: headers and body may follow a redirect only within one origin.
    pub fn same(&self, other: &Self) -> bool {
        self.scheme == other.scheme && self.host == other.host && self.port_or_default() == other.port_or_default()
    }
}

/// Checks a URL a request may ask, and returns where it goes.
///
/// Refused: a scheme other than `https://` (or `http://` to [`LOCAL_HOSTS`]); a user name or
/// password (`user@host`: it would hide the real host, and a secret belongs in a header); a space,
/// a control character or a backslash anywhere; a host that is not letters, digits, `-` and `.`
/// (or an IPv6 address in brackets); a port that is not 1 to 65535.
pub fn check_url(url: &str) -> Result<Origin, String> {
    // no message repeats a part of the URL: once `${NAME}` is filled in, it may hold a secret
    if url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\') {
        return Err("the URL has a space, a control character or a backslash".into());
    }
    let (scheme, rest) = url.split_once("://").ok_or("the URL must start with https://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "https" => Scheme::Https,
        "http" => Scheme::Http,
        _ => return Err("only https:// is allowed (http:// only to this machine)".into()),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err("the URL has a user name or password (`user@host`); send it in a header".into());
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (addr, after) = v6.split_once(']').ok_or("the URL has an IPv6 address without its `]`")?;
        let parsed: Ipv6Addr = addr.parse().map_err(|_| "the IPv6 address is not valid")?;
        // one spelling for each address, so that comparing names compares addresses
        if parsed.to_string() != addr.to_ascii_lowercase() {
            return Err(format!("write the IPv6 address in its short form, such as [{parsed}]"));
        }
        let port = match after {
            "" => None,
            p => Some(p.strip_prefix(':').ok_or("the URL has text after its IPv6 address")?),
        };
        (format!("[{parsed}]"), port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if host.is_empty() {
            return Err("the URL has no host".into());
        }
        if !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
            return Err("the host name has a character other than a letter, a digit, `-` or `.`".into());
        }
        let host = host.to_ascii_lowercase();
        if host.ends_with('.') {
            return Err("the host name ends with a dot".into());
        }
        if host.ends_with(".localhost") {
            return Err("a name under .localhost is this machine: write localhost".into());
        }
        // a name whose last part is a number is an IPv4 address (as browsers read it): only the
        // four-number form, so `127.1`, `2130706433` and `0x7f000001` are refused
        let last = host.rsplit('.').next().unwrap_or_default();
        let numeric = last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x");
        if numeric && host.parse::<Ipv4Addr>().is_err() {
            return Err("write an IPv4 address as four numbers from 0 to 255, such as 127.0.0.1".into());
        }
        (host, port)
    };
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.bytes().all(|b| b.is_ascii_digit()) => Some(n),
            _ => return Err("the port is not a number from 1 to 65535".into()),
        },
    };
    if scheme == Scheme::Http && !LOCAL_HOSTS.contains(&host.as_str()) {
        return Err(format!("http:// is only for this machine ({}); use https://", LOCAL_HOSTS.join(", ")));
    }
    Ok(Origin { scheme, host, port })
}

/// An address that is this machine: loopback (`127.0.0.0/8`, `::1`), unspecified (`0.0.0.0`,
/// `::`), the rest of `0.0.0.0/8`, and IPv4 addresses written as IPv6 (`::ffff:127.0.0.1`).
/// A request to a host other than [`LOCAL_HOSTS`] may never connect to one, whatever its name
/// resolves to; a request to `localhost` connects only to one.
pub fn is_this_machine(ip: IpAddr) -> bool {
    let v4 = |a: Ipv4Addr| a.is_loopback() || a.octets()[0] == 0;
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => a.is_loopback() || a.is_unspecified() || a.to_ipv4().is_some_and(v4),
    }
}

/// An address on a local network, not on the internet: private IPv4 (`10.0.0.0/8`,
/// `172.16.0.0/12`, `192.168.0.0/16`), shared (`100.64.0.0/10`), link-local (`169.254.0.0/16`,
/// `fe80::/10`, which holds cloud metadata services), unique-local IPv6 (`fc00::/7`), and those
/// IPv4 addresses written as IPv6. A redirect from a public address may never connect to one; a URL
/// in the config may name one.
pub fn is_local_network(ip: IpAddr) -> bool {
    let v4 = |a: Ipv4Addr| {
        let [a0, a1, ..] = a.octets();
        a.is_private() || a.is_link_local() || (a0 == 100 && (64..128).contains(&a1))
    };
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => a.is_unique_local() || a.is_unicast_link_local() || a.to_ipv4_mapped().is_some_and(v4),
    }
}

/// The URL as messages show it: no query, no fragment, and the `${NAME}` of the config, never their
/// values.
pub fn url_for_messages(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// A piece of a text with `${NAME}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    Text(&'a str),
    /// The name of an environment variable.
    Env(&'a str),
}

/// Splits a text at its `${NAME}`. A `$` without `{` stays as written; `${` must be followed by a
/// name (letters, digits and `_`, not starting with a digit) and `}`.
pub fn env_parts(s: &str) -> Result<Vec<Part<'_>>, String> {
    let mut parts = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        if i > 0 {
            parts.push(Part::Text(&rest[..i]));
        }
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or("`${` without its `}`")?;
        let name = &after[..end];
        if !is_name(name) {
            return Err(format!("`${{{name}}}` is not an environment variable name"));
        }
        parts.push(Part::Env(name));
        rest = &after[end + 1..];
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest));
    }
    Ok(parts)
}

/// Fills in every `${NAME}` of `s` from `lookup`. The error names a variable that is not set,
/// never a value.
pub fn expand_env(s: &str, lookup: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    for part in env_parts(s)? {
        match part {
            Part::Text(t) => out.push_str(t),
            Part::Env(name) => {
                out.push_str(&lookup(name).ok_or_else(|| format!("the environment variable `{name}` is not set"))?);
            }
        }
    }
    Ok(out)
}

/// A name of `select`, of `${NAME}` and of a label's `{name}`: letters, digits and `_`, not
/// starting with a digit.
pub fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One step of a `select` path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Key(String),
    /// An element of a list; `-1` is the last. On an object it is the key with this text.
    Index(i64),
}

/// Least time between two starts of one `request` or `lua` item, in milliseconds: the config's
/// `refresh` is raised to it, and the core holds a menu open, a wake or a reload to it too.
pub const MIN_INTERVAL_MS: u64 = 1_000;
/// Most steps in a `select` path.
pub const MAX_PATH_STEPS: usize = 64;

/// Parses a `select` path: `owner.login`, `items.0.name`, `items[0].name`, `items[-1]`,
/// `["key.with.dots"]`; `.` alone is the whole answer.
pub fn parse_path(path: &str) -> Result<Vec<Step>, String> {
    if path == "." {
        return Ok(Vec::new());
    }
    if path.is_empty() {
        return Err("an empty path; write `.` for the whole answer".into());
    }
    let bad = || format!("`{path}` is not a path (write `a.b`, `a.0.b`, `a[0]` or `[\"a.b\"]`)");
    let mut steps = Vec::new();
    let mut rest = path;
    let mut first = true;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("[\"") {
            let end = r.find("\"]").ok_or_else(bad)?;
            steps.push(Step::Key(r[..end].to_owned()));
            rest = &r[end + 2..];
        } else if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']').ok_or_else(bad)?;
            steps.push(Step::Index(r[..end].parse().map_err(|_| bad())?));
            rest = &r[end + 1..];
        } else {
            let r = if first { rest } else { rest.strip_prefix('.').ok_or_else(bad)? };
            let end = r.find(['.', '[']).unwrap_or(r.len());
            let seg = &r[..end];
            if seg.is_empty() || seg.contains(']') || seg.contains('"') {
                return Err(bad());
            }
            steps.push(match seg.parse::<i64>() {
                Ok(i) => Step::Index(i),
                Err(_) => Step::Key(seg.to_owned()),
            });
            rest = &r[end..];
        }
        first = false;
        if steps.len() > MAX_PATH_STEPS {
            return Err(format!("`{path}` has more than {MAX_PATH_STEPS} steps"));
        }
    }
    Ok(steps)
}

/// The `{name}` placeholders of a label, in order. Other `{...}` text is not a placeholder.
pub fn label_names(label: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = label;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(end) if is_name(&after[..end]) => {
                names.push(&after[..end]);
                rest = &after[end + 1..];
            }
            _ => rest = after,
        }
    }
    names
}

/// The label with each `{name}` replaced by its value; a `{name}` without a value stays as written.
/// The result stops at `max` bytes (on a character boundary): a short label with many large values
/// never grows past it.
pub fn fill_label<'a>(label: &str, value: impl Fn(&str) -> Option<&'a str>, max: usize) -> String {
    let mut out = String::with_capacity(label.len().min(max));
    let mut rest = label;
    while let Some(i) = rest.find('{') {
        if !push_within(&mut out, &rest[..i], max) {
            return out;
        }
        let after = &rest[i + 1..];
        match after.find('}').map(|end| (end, &after[..end])) {
            Some((end, name)) if is_name(name) && value(name).is_some() => {
                if !push_within(&mut out, value(name).unwrap_or_default(), max) {
                    return out;
                }
                rest = &after[end + 1..];
            }
            _ => {
                if !push_within(&mut out, "{", max) {
                    return out;
                }
                rest = after;
            }
        }
    }
    push_within(&mut out, rest, max);
    out
}

/// Appends as much of `s` as fits in `max` bytes; false when it did not all fit.
pub fn push_within(out: &mut String, s: &str, max: usize) -> bool {
    let room = max.saturating_sub(out.len());
    if s.len() <= room {
        out.push_str(s);
        return true;
    }
    let mut end = room;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&s[..end]);
    false
}

/// A header name: the characters RFC 9110 allows in a token.
pub fn is_header_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// A header name that a request may set: a token, and not one that gensystray sets itself.
pub fn check_header_name(name: &str) -> Result<(), String> {
    if !is_header_name(name) {
        return Err(format!("`{name}` is not a header name"));
    }
    if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!("gensystray sets `{name}` itself"));
    }
    Ok(())
}

/// Only `POST`, `PUT` and `PATCH` send a body.
pub fn check_body(method: Method, has_body: bool) -> Result<(), String> {
    if has_body && !method.has_body() {
        return Err(format!("a {} request sends no body", method.name()));
    }
    Ok(())
}

/// A header value may not break the request: no line break and no NUL.
pub fn check_header_value(v: &str) -> Result<(), String> {
    if v.contains(['\r', '\n', '\0']) {
        return Err("a header value has a line break or a NUL".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_is_https_or_http_to_this_machine() {
        let o = check_url("https://API.github.com/repos/x?y=1").unwrap();
        assert_eq!((o.scheme, o.host.as_str(), o.port), (Scheme::Https, "api.github.com", None));
        assert_eq!(check_url("http://localhost:8080/x").unwrap().port, Some(8080));
        assert_eq!(check_url("http://127.0.0.1/").unwrap().host, "127.0.0.1");
        assert_eq!(check_url("http://[::1]:9/").unwrap().host, "[::1]");
        assert_eq!(check_url("https://[2001:DB8::1]/").unwrap().host, "[2001:db8::1]");
        for bad in [
            "http://example.com/",
            "ftp://example.com/",
            "file:///etc/passwd",
            "example.com",
            "https://",
            "https://:443/",
            // the real host hides behind a user name
            "http://localhost@evil.example/",
            "https://user:pw@example.com/",
            // parsers disagree on these
            "http://evil.example\\@localhost/",
            "http://localhost .evil.example/",
            "http://local%68ost/",
            "http://localhost./",
            "http://localhost.evil.example/",
            "http://127.0.0.1.evil.example/",
            "http://[::1/",
            "http://[::1]x/",
            "https://example.com:0/",
            "https://example.com:99999/",
            "https://example.com:+80/",
            "https://example.com:8a/",
            "https://exa_mple.com/",
            "https://a.example\n.evil/",
            // other spellings of this machine (security review F1)
            "https://127.1/",
            "https://2130706433/",
            "https://0x7f000001/",
            "https://0177.0.0.1/",
            "https://127.0.0.01/",
            "https://example.com./",
            "https://localhost./",
            "https://foo.localhost/",
            "https://[0:0:0:0:0:0:0:1]/",
            "https://[::0:1]/",
            "https://[::FFFF:7f00:1]/",
            "https://[::1%25lo0]/",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        // a canonical address that is this machine passes here; the address rule refuses it later
        assert_eq!(check_url("https://127.0.0.2/").unwrap().host, "127.0.0.2");
        assert_eq!(check_url("https://[::ffff:127.0.0.1]/").unwrap().host, "[::ffff:127.0.0.1]");
        // a host name may end in digits only when it is not all digits
        assert!(check_url("https://web3.example/").is_ok() && check_url("https://123.example/").is_ok());
    }

    /// No message repeats the host or the port: once `${NAME}` is filled in, they may be a secret.
    #[test]
    fn a_url_message_never_repeats_the_url() {
        for bad in [
            "http://SECRET.example/",
            "https://SECRET_1.example/",
            "https://x.example:SECRET/",
            "https://[SECRET]/",
            "SECRET://x.example/",
            "https://SECRET.1/",
        ] {
            let e = check_url(bad).unwrap_err();
            assert!(!e.contains("SECRET"), "{bad}: {e}");
        }
    }

    #[test]
    fn this_machine_is_found_by_its_address() {
        for ip in [
            "127.0.0.1",
            "127.255.0.9",
            "0.0.0.0",
            "0.1.2.3",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "::ffff:0.0.0.0",
            "::127.0.0.1",
        ] {
            assert!(is_this_machine(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "192.168.1.1", "10.0.0.1", "2001:db8::1", "::ffff:8.8.8.8", "fe80::1"] {
            assert!(!is_this_machine(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_local_network_is_found_by_its_address() {
        for ip in [
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.169.254",
            "fe80::1",
            "fd00::1",
            "fc00::1",
            "::ffff:192.168.1.1",
        ] {
            assert!(is_local_network(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "100.63.255.255",
            "2001:db8::1",
            "::ffff:8.8.8.8",
            "127.0.0.1",
            "::1",
        ] {
            assert!(!is_local_network(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn origins_compare_with_their_default_ports() {
        let a = check_url("https://example.com/a").unwrap();
        assert!(a.same(&check_url("https://EXAMPLE.com:443/b").unwrap()));
        assert!(!a.same(&check_url("https://example.com:8443/").unwrap()));
        assert!(!a.same(&check_url("https://api.example.com/").unwrap()));
        assert!(!check_url("http://localhost/").unwrap().same(&check_url("https://localhost/").unwrap()));
    }

    #[test]
    fn messages_show_the_url_without_its_query() {
        assert_eq!(url_for_messages("https://x.example/a?key=secret#f"), "https://x.example/a");
        assert_eq!(url_for_messages("https://x.example/${KEY}/a"), "https://x.example/${KEY}/a");
    }

    #[test]
    fn env_names_are_filled_in_and_a_missing_one_is_named() {
        let env = |n: &str| (n == "TOKEN").then(|| "s3cret".to_owned());
        assert_eq!(expand_env("Bearer ${TOKEN}", env).unwrap(), "Bearer s3cret");
        assert_eq!(expand_env("$5 and $HOME and ${TOKEN}$", env).unwrap(), "$5 and $HOME and s3cret$");
        let e = expand_env("${NOPE}", env).unwrap_err();
        assert!(e.contains("NOPE") && !e.contains("s3cret"), "{e}");
        for bad in ["${", "${}", "${1A}", "${A-B}", "x${A"] {
            assert!(env_parts(bad).is_err(), "{bad}");
        }
        // a value is never read again for `${...}`
        let nested = |n: &str| (n == "A").then(|| "${B}".to_owned());
        assert_eq!(expand_env("${A}", nested).unwrap(), "${B}");
    }

    #[test]
    fn select_paths_name_keys_and_list_elements() {
        use Step::{Index, Key};
        assert_eq!(parse_path(".").unwrap(), []);
        assert_eq!(parse_path("owner.login").unwrap(), [Key("owner".into()), Key("login".into())]);
        assert_eq!(parse_path("items.0.name").unwrap(), [Key("items".into()), Index(0), Key("name".into())]);
        assert_eq!(parse_path("items[-1].name").unwrap(), [Key("items".into()), Index(-1), Key("name".into())]);
        assert_eq!(parse_path("[\"a.b\"][2]").unwrap(), [Key("a.b".into()), Index(2)]);
        for bad in ["", "a..b", ".a", "a.", "a[", "a[x]", "a]b", "[\"a", "a\"b"] {
            assert!(parse_path(bad).is_err(), "{bad}");
        }
        assert!(parse_path(&vec!["a"; MAX_PATH_STEPS + 1].join(".")).is_err());
    }

    #[test]
    fn a_label_fills_its_names_and_keeps_other_braces() {
        assert_eq!(label_names("★ {stars} {not a name} {_x1} {}"), ["stars", "_x1"]);
        let v = |n: &str| match n {
            "stars" => Some("42"),
            "v" => Some("{stars}"),
            _ => None,
        };
        assert_eq!(fill_label("★ {stars} {other} {a b} {", v, 100), "★ 42 {other} {a b} {");
        // a value is never filled in again
        assert_eq!(fill_label("{v}", v, 100), "{stars}");
    }

    #[test]
    fn a_label_never_grows_past_its_limit() {
        let big = "é".repeat(1000);
        let v = |_: &str| Some(big.as_str());
        let l = fill_label(&"{x}".repeat(10_000), v, 101);
        assert!(l.len() <= 101 && l.chars().all(|c| c == 'é'), "{}", l.len());
        assert_eq!(fill_label("abcdef", v, 3), "abc");
        assert_eq!(fill_label("ab{", v, 2), "ab");
    }

    #[test]
    fn header_names_are_tokens_and_values_have_no_line_breaks() {
        assert!(is_header_name("X-Api-Key") && is_header_name("Accept"));
        assert!(!is_header_name("") && !is_header_name("Bad Name") && !is_header_name("a:b"));
        assert!(check_header_value("Bearer x").is_ok());
        assert!(check_header_value("x\r\nEvil: 1").is_err() && check_header_value("a\0").is_err());
    }
}

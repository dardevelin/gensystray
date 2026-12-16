// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! One HTTP exchange, with gensystray's rules (see [`gensystray_config::request`]):
//! - `https://` with the platform's certificates, or `http://` to this machine only;
//! - redirects are followed here, at most [`MAX_REDIRECTS`]: never from `https://` to `http://`,
//!   never from another machine to this one, and the configured headers and body go only to the
//!   origin they were written for;
//! - "this machine" is decided by address, not by name ([`Guarded`]): a host other than
//!   `localhost`, `127.0.0.1` or `[::1]` never connects to this machine, whatever its name resolves
//!   to, and `localhost` connects only to this machine;
//! - a redirect from a public address never connects to a local-network address
//!   ([`is_local_network`]): a server on the internet cannot send a request to the router or to
//!   another machine of the network. A URL in the config may name one, and its redirects may stay
//!   there;
//! - no proxy: the proxy variables of gensystray's environment are not read, so a request, and
//!   its headers, go only where the URL says;
//! - the answer is read up to [`MAX_REPLY`] bytes, and the whole exchange ends at the deadline;
//! - messages name the URL as the config wrote it, without its query; never a value of `${NAME}`,
//!   a header or a URL that a server sent.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gensystray_config::model::Method;
use gensystray_config::request::{
    LOCAL_HOSTS, Origin, Scheme, check_body, check_header_name, check_header_value, check_url, is_local_network,
    is_this_machine,
};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// Largest answer read, in bytes.
pub const MAX_REPLY: u64 = 1 << 20;
/// Most redirects followed for one request.
pub const MAX_REDIRECTS: usize = 5;

/// What to send. `url`, the header values and `body` already have `${NAME}` filled in.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// An answer: its status, its headers (names in lowercase) and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Why an exchange gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    TimedOut,
    Cancelled,
    /// A reason to show, without secrets.
    Other(String),
}

impl Failure {
    fn other(s: impl Into<String>) -> Self {
        Self::Other(s.into())
    }
}

/// Sends `out` and returns the final answer, after redirects. Stops at `deadline`, or when `cancel`
/// is set, at the latest between two steps.
pub fn exchange(out: &Outgoing, deadline: Instant, cancel: &AtomicBool) -> Result<Reply, Failure> {
    check(out)?;
    let mut origin = checked_origin(&out.url)?;
    let mut url = out.url.clone();
    let mut method = out.method;
    let mut body = out.body.clone();
    // the configured headers go only where the config sent them
    let first = origin.clone();
    // redirects may reach the local network only from this machine or from the local network
    let mut lan_allowed = is_local(&first);
    for hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        let headers: &[(String, String)] = if origin.same(&first) { &out.headers } else { &[] };
        let side = Side { local: is_local(&origin), no_lan: hop > 0 && !lan_allowed };
        let (reply, lan) = once(method, &url, &origin, side, headers, body.as_deref(), deadline)?;
        if hop == 0 {
            lan_allowed |= lan;
        }
        if !matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(reply);
        }
        if hop == MAX_REDIRECTS {
            return Err(Failure::other(format!("more than {MAX_REDIRECTS} redirects")));
        }
        let location = reply.headers.iter().find(|(k, _)| k == "location").map(|(_, v)| v.as_str());
        let hop = redirect(
            &Here { url: &url, origin: &origin, first: &first, method, body: body.is_some() },
            reply.status,
            location,
        )?;
        if hop.drop_body {
            body = None;
        }
        method = hop.method;
        url = hop.url;
        origin = hop.origin;
    }
    unreachable!("the loop returns by its last turn")
}

/// Which addresses one step of a request may connect to.
#[derive(Debug, Clone, Copy)]
struct Side {
    /// `localhost`: only this machine; any other host: never this machine.
    local: bool,
    /// A redirect from a public address: no local-network address either.
    no_lan: bool,
}

/// Why an address is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// This machine for a remote host, or another machine for `localhost`.
    WrongSide,
    /// A local-network address after a redirect from a public one.
    LocalNetwork,
}

/// Whether `side` may connect to `ip`.
fn refusal(side: Side, ip: std::net::IpAddr) -> Option<Refusal> {
    if is_this_machine(ip) != side.local {
        Some(Refusal::WrongSide)
    } else if side.no_lan && is_local_network(ip) {
        Some(Refusal::LocalNetwork)
    } else {
        None
    }
}

/// What the resolver saw, read after the request.
#[derive(Debug, Default)]
struct Seen {
    /// No address was left; the reason of the last one taken out.
    refused: std::sync::Mutex<Option<Refusal>>,
    /// An address kept is on a local network.
    lan: AtomicBool,
}

/// The system's resolver, with the addresses that [`refusal`] refuses taken out. With none left,
/// the connection is not made and `seen.refused` says why.
#[derive(Debug)]
struct Guarded {
    side: Side,
    seen: Arc<Seen>,
}

impl Resolver for Guarded {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let all = DefaultResolver::default().resolve(uri, config, timeout)?;
        let mut kept = self.empty();
        let mut last = None;
        for a in &all {
            match refusal(self.side, a.ip()) {
                None => kept.push(*a),
                why => last = why,
            }
        }
        if kept.is_empty() {
            *self.seen.refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = last;
            return Err(ureq::Error::HostNotFound);
        }
        if kept.iter().any(|a| is_local_network(a.ip())) {
            self.seen.lan.store(true, Ordering::Relaxed);
        }
        Ok(kept)
    }
}

/// The rules every request meets before it is sent, whoever made it (`request { }` after `${NAME}`
/// was filled in, or a script): the same checks as at load. The URL is checked by
/// [`checked_origin`].
fn check(out: &Outgoing) -> Result<(), Failure> {
    for (name, value) in &out.headers {
        check_header_name(name).map_err(Failure::Other)?;
        check_header_value(value).map_err(|e| Failure::other(format!("the header `{name}`: {e}")))?;
    }
    check_body(out.method, out.body.is_some()).map_err(Failure::Other)
}

/// Where a request is when a redirect comes.
struct Here<'a> {
    url: &'a str,
    origin: &'a Origin,
    /// The origin the config wrote: its headers and body go only there.
    first: &'a Origin,
    method: Method,
    body: bool,
}

/// The next request of a redirect.
#[derive(Debug, PartialEq, Eq)]
struct Hop {
    url: String,
    origin: Origin,
    method: Method,
    drop_body: bool,
}

/// Follows one redirect, or refuses it: never from `https://` to `http://`, never from another
/// machine to this one, and a body only to the origin the config wrote.
fn redirect(here: &Here<'_>, status: u16, location: Option<&str>) -> Result<Hop, Failure> {
    let location = location.ok_or_else(|| Failure::other(format!("a redirect ({status}) without a location")))?;
    let url = join(here.url, here.origin, location)
        .ok_or_else(|| Failure::other("a redirect to a location that is not a URL"))?;
    let origin = checked_origin(&url).map_err(|_| Failure::other("a redirect to a URL that is not allowed"))?;
    if here.origin.scheme == Scheme::Https && origin.scheme == Scheme::Http {
        return Err(Failure::other("a redirect from https:// to http:// (refused)"));
    }
    if !is_local(here.origin) && is_local(&origin) {
        return Err(Failure::other("a redirect from another machine to this one (refused)"));
    }
    let (method, drop_body) = match status {
        // the next request is a GET without the body
        301..=303 if here.method != Method::Get => (Method::Get, true),
        // 307 and 308 send the same request again: its body only to the same origin
        307 | 308 if here.body && !origin.same(here.first) => {
            return Err(Failure::other("a redirect that would send the body to another site (refused)"));
        }
        _ => (here.method, false),
    };
    Ok(Hop { url, origin, method, drop_body })
}

/// The origin of a URL that both gensystray's rules and the HTTP library read the same way.
fn checked_origin(url: &str) -> Result<Origin, Failure> {
    let origin = check_url(url).map_err(Failure::Other)?;
    let uri: Uri = url.parse().map_err(|_| Failure::other("the URL is not valid"))?;
    let host = uri.host().map(str::to_ascii_lowercase);
    let scheme_ok = match origin.scheme {
        Scheme::Https => uri.scheme_str() == Some("https"),
        Scheme::Http => uri.scheme_str() == Some("http"),
    };
    // `Uri::host` keeps the brackets of an IPv6 address, as `Origin` does
    if !scheme_ok || host.as_deref() != Some(origin.host.as_str()) || uri.port_u16() != origin.port {
        return Err(Failure::other("the URL reads differently to the HTTP library (refused)"));
    }
    Ok(origin)
}

fn is_local(o: &Origin) -> bool {
    LOCAL_HOSTS.contains(&o.host.as_str())
}

/// The URL that `location` names, seen from `base`.
fn join(base: &str, origin: &Origin, location: &str) -> Option<String> {
    // any `scheme:` makes it absolute, as a browser reads it; the rules then refuse what is not
    // https:// (or http:// on this machine)
    let scheme_end = location.find(':').filter(|&i| {
        let (name, before) = (&location[..i], location[..i].bytes().next());
        before.is_some_and(|b| b.is_ascii_alphabetic())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    });
    if scheme_end.is_some() {
        return Some(location.to_owned());
    }
    let scheme = match origin.scheme {
        Scheme::Https => "https",
        Scheme::Http => "http",
    };
    if let Some(rest) = location.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    let authority = match origin.port {
        Some(p) => format!("{}:{p}", origin.host),
        None => origin.host.clone(),
    };
    if location.starts_with('/') {
        return Some(format!("{scheme}://{authority}{location}"));
    }
    if location.is_empty() || location.starts_with(['?', '#']) {
        return None;
    }
    // relative to the folder of the base's path
    let after_scheme = base.split_once("://")?.1;
    let path = after_scheme.find('/').map_or("/", |i| &after_scheme[i..]);
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let dir = &path[..=path.rfind('/').unwrap_or(0)];
    Some(format!("{scheme}://{authority}{dir}{location}"))
}

/// One request, without redirects. Also says whether the host resolved to a local-network address.
fn once(
    method: Method,
    url: &str,
    origin: &Origin,
    side: Side,
    headers: &[(String, String)],
    body: Option<&str>,
    deadline: Instant,
) -> Result<(Reply, bool), Failure> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Failure::TimedOut);
    }
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    let config = Config::builder()
        .tls_config(tls)
        .https_only(origin.scheme == Scheme::Https)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(left.max(Duration::from_millis(1))))
        .user_agent(concat!("gensystray/", env!("CARGO_PKG_VERSION")))
        .proxy(None)
        .build();
    let seen = Arc::new(Seen::default());
    let resolver = Guarded { side, seen: Arc::clone(&seen) };
    let agent = ureq::Agent::with_parts(config, DefaultConnector::new(), resolver);
    let result = match (method, body) {
        (Method::Get, _) => with_headers(agent.get(url), headers).call(),
        (Method::Delete, _) => with_headers(agent.delete(url), headers).call(),
        (Method::Post, b) => with_headers(agent.post(url), headers).send(b.unwrap_or_default()),
        (Method::Put, b) => with_headers(agent.put(url), headers).send(b.unwrap_or_default()),
        (Method::Patch, b) => with_headers(agent.patch(url), headers).send(b.unwrap_or_default()),
    };
    let refused = *seen.refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match refused {
        Some(Refusal::WrongSide) if side.local => {
            return Err(Failure::other("`localhost` does not resolve to this machine (refused)"));
        }
        Some(Refusal::WrongSide) => {
            return Err(Failure::other(
                "the host resolves to this machine; use http://localhost or http://127.0.0.1 (refused)",
            ));
        }
        Some(Refusal::LocalNetwork) => {
            return Err(Failure::other("a redirect from a public address to a local-network address (refused)"));
        }
        None => {}
    }
    let mut response = result.map_err(|e| failure(&e))?;
    let status = response.status().as_u16();
    let reply_headers = response
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_owned())))
        .collect();
    let bytes = response.body_mut().with_config().limit(MAX_REPLY).read_to_vec().map_err(|e| match e {
        ureq::Error::BodyExceedsLimit(_) => {
            Failure::other(format!("the answer is larger than {} KiB", MAX_REPLY / 1024))
        }
        other => failure(&other),
    })?;
    let reply = Reply { status, headers: reply_headers, body: String::from_utf8_lossy(&bytes).into_owned() };
    Ok((reply, seen.lan.load(Ordering::Relaxed)))
}

fn with_headers<B>(mut req: ureq::RequestBuilder<B>, headers: &[(String, String)]) -> ureq::RequestBuilder<B> {
    for (name, value) in headers {
        req = req.header(name, value);
    }
    req
}

/// A message for a failed exchange: never a text of the library's, which may hold the URL.
fn failure(e: &ureq::Error) -> Failure {
    use ureq::Error as E;
    match e {
        E::Timeout(_) => Failure::TimedOut,
        E::HostNotFound => Failure::other("the host is not found"),
        E::ConnectionFailed => Failure::other("cannot connect"),
        E::Io(io) => Failure::other(format!("network error ({})", io.kind())),
        E::Tls(_) | E::Rustls(_) => {
            Failure::other("the secure connection failed (TLS: the certificate or the protocol)")
        }
        E::Protocol(_) => Failure::other("the server's answer is not valid HTTP"),
        E::Http(_) => Failure::other("a header is not valid"),
        E::RequireHttpsOnly(_) | E::BadUri(_) => Failure::other("the URL is not allowed"),
        E::BodyExceedsLimit(_) => Failure::other(format!("the answer is larger than {} KiB", MAX_REPLY / 1024)),
        _ => Failure::other("the request failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(u: &str) -> Origin {
        check_url(u).unwrap()
    }

    #[test]
    fn a_location_is_joined_to_the_url_it_came_from() {
        let base = "https://api.example.com/v1/repos/x?a=1";
        let o = origin(base);
        assert_eq!(join(base, &o, "https://other.example/y").as_deref(), Some("https://other.example/y"));
        assert_eq!(join(base, &o, "//cdn.example/z").as_deref(), Some("https://cdn.example/z"));
        assert_eq!(join(base, &o, "/v2/r").as_deref(), Some("https://api.example.com/v2/r"));
        assert_eq!(join(base, &o, "y?b=2").as_deref(), Some("https://api.example.com/v1/repos/y?b=2"));
        let local = "http://localhost:8080/a/b";
        assert_eq!(join(local, &origin(local), "/c").as_deref(), Some("http://localhost:8080/c"));
        assert_eq!(join(base, &o, "?q"), None);
        // a scheme makes it absolute, whatever the scheme
        assert_eq!(join(base, &o, "ftp://evil.example/").as_deref(), Some("ftp://evil.example/"));
        assert_eq!(join(base, &o, "HTTP://evil.example/").as_deref(), Some("HTTP://evil.example/"));
        assert_eq!(join(base, &o, "a:b").as_deref(), Some("a:b"));
    }

    #[test]
    fn a_redirect_never_downgrades_never_comes_home_and_keeps_the_body_on_its_site() {
        let (api, local) = (origin("https://api.example.com/a"), origin("http://localhost:8080/a"));
        let here = |o: &'static str, origin: &Origin, method, body| {
            let first = origin.clone();
            (o, origin.clone(), first, method, body)
        };
        let go = |(url, origin, first, method, body): (&str, Origin, Origin, Method, bool), status, to: &str| {
            redirect(&Here { url, origin: &origin, first: &first, method, body }, status, Some(to))
        };
        // allowed: elsewhere on https, and on this machine
        let hop =
            go(here("https://api.example.com/a", &api, Method::Get, false), 301, "https://cdn.example/b").unwrap();
        assert_eq!((hop.url.as_str(), hop.method, hop.drop_body), ("https://cdn.example/b", Method::Get, false));
        assert!(go(here("http://localhost:8080/a", &local, Method::Get, false), 302, "/b").is_ok());
        // refused
        for (from, o, to, says) in [
            ("https://api.example.com/a", &api, "http://localhost/x", "https:// to http://"),
            ("https://api.example.com/a", &api, "https://localhost/x", "another machine to this one"),
            ("https://api.example.com/a", &api, "https://127.0.0.1:631/admin", "another machine to this one"),
            ("https://api.example.com/a", &api, "http://evil.example/", "not allowed"),
            ("https://api.example.com/a", &api, "ftp://evil.example/", "not allowed"),
            ("https://api.example.com/a", &api, "https://user@evil.example/", "not allowed"),
        ] {
            let e = go(here(from, o, Method::Get, false), 302, to).unwrap_err();
            assert!(matches!(&e, Failure::Other(m) if m.contains(says)), "{to}: {e:?}");
        }
        assert!(
            redirect(
                &Here { url: "https://api.example.com/a", origin: &api, first: &api, method: Method::Get, body: false },
                302,
                None
            )
            .is_err()
        );
        // a POST that is redirected with 303 becomes a GET without its body
        let hop = go(here("https://api.example.com/a", &api, Method::Post, true), 303, "/done").unwrap();
        assert_eq!((hop.method, hop.drop_body), (Method::Get, true));
        // 307 resends the body: on its own site only
        assert!(go(here("https://api.example.com/a", &api, Method::Post, true), 307, "/again").is_ok());
        let e =
            go(here("https://api.example.com/a", &api, Method::Post, true), 307, "https://other.example/").unwrap_err();
        assert!(matches!(&e, Failure::Other(m) if m.contains("body to another site")), "{e:?}");
    }

    /// Security review F1 and S2: whatever a name resolves to, a remote host never connects to this
    /// machine, and `localhost` connects only to it.
    #[test]
    fn this_machine_is_decided_by_address() {
        let resolve = |local: bool, url: &str| {
            let seen = Arc::new(Seen::default());
            let g = Guarded { side: Side { local, no_lan: false }, seen: Arc::clone(&seen) };
            let uri: Uri = url.parse().unwrap();
            let timeout = NextTimeout {
                after: Duration::from_secs(5).into(),
                reason: ureq::Timeout::Global,
                per_read: None,
                per_write: None,
            };
            let r = g.resolve(&uri, &Config::default(), timeout);
            let refused = seen.refused.lock().unwrap().is_some();
            (r.map(|a| a.iter().map(std::net::SocketAddr::ip).collect::<Vec<_>>()), refused)
        };
        // remote by name, this machine by address: refused, nothing connects
        for url in [
            "https://127.0.0.2/",
            "https://0.0.0.0/",
            "https://[::ffff:127.0.0.1]/",
            "https://[::]/",
            "https://localhost.localdomain/",
        ] {
            let (r, refused) = resolve(false, url);
            if url.contains("localdomain") && r.is_err() && !refused {
                continue; // not in this machine's hosts file
            }
            assert!(r.is_err() && refused, "{url}: {r:?}");
        }
        // `localhost` keeps only this machine's addresses
        let (r, refused) = resolve(true, "http://localhost:1/");
        assert!(!refused && r.as_ref().unwrap().iter().all(|ip| is_this_machine(*ip)), "{r:?}");
        let (r, refused) = resolve(true, "http://127.0.0.1:1/");
        assert_eq!((r.unwrap(), refused), (vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()], false));
    }

    /// Decision 2A: after a redirect from a public address, a local-network address is refused; the
    /// first request, and redirects from a local-network address, may use one.
    #[test]
    fn a_redirect_from_a_public_address_never_reaches_the_local_network() {
        let remote = Side { local: false, no_lan: false };
        let redirected = Side { local: false, no_lan: true };
        for ip in ["192.168.1.1", "10.0.0.1", "169.254.169.254", "fd00::1", "::ffff:10.0.0.1"] {
            let ip = ip.parse().unwrap();
            assert_eq!(refusal(remote, ip), None, "{ip}");
            assert_eq!(refusal(redirected, ip), Some(Refusal::LocalNetwork), "{ip}");
        }
        assert_eq!(refusal(redirected, "1.1.1.1".parse().unwrap()), None);
        assert_eq!(refusal(redirected, "127.0.0.1".parse().unwrap()), Some(Refusal::WrongSide));
        // through the resolver: nothing is left, and the reason is kept
        let seen = Arc::new(Seen::default());
        let g = Guarded { side: redirected, seen: Arc::clone(&seen) };
        let uri: Uri = "https://192.168.1.1/".parse().unwrap();
        let timeout = NextTimeout {
            after: Duration::from_secs(5).into(),
            reason: ureq::Timeout::Global,
            per_read: None,
            per_write: None,
        };
        assert!(g.resolve(&uri, &Config::default(), timeout).is_err());
        assert_eq!(*seen.refused.lock().unwrap(), Some(Refusal::LocalNetwork));
        // the first request to a local-network address is allowed, and is seen as one
        let seen = Arc::new(Seen::default());
        let g = Guarded { side: remote, seen: Arc::clone(&seen) };
        assert!(g.resolve(&uri, &Config::default(), timeout).is_ok());
        assert!(seen.lan.load(Ordering::Relaxed));
    }

    #[test]
    fn the_library_must_read_the_url_as_the_rules_do() {
        assert!(checked_origin("https://api.example.com/x").is_ok());
        assert!(checked_origin("http://[::1]:8080/x").is_ok());
        assert!(checked_origin("http://localhost:8080/x").is_ok());
        assert!(checked_origin("http://localhost@evil.example/").is_err());
    }
}

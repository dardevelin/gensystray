// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Requests against a real HTTP server on this machine (`http://127.0.0.1` is allowed): what is
//! sent, what is read, and what is refused.
#![expect(clippy::unwrap_used, reason = "a failed setup step should fail the test loudly")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use gensystray_config::model::{Method, Request};
use gensystray_fetch::{Outcome, lua, request};

/// A server that answers each connection, in turn, with the next of `answers` (after `delay`), and
/// reports each request it got (head and body).
fn serve(answers: Vec<String>, delay: Duration) -> (u16, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for answer in answers {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let _ = tx.send(format!("{head}\n{}", String::from_utf8_lossy(&body)));
            std::thread::sleep(delay);
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (port, rx)
}

fn answer(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len())
}

fn req(url: String) -> Request {
    Request { url, method: Method::Get, headers: Vec::new(), body: None, select: Vec::new(), label: None }
}

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: BTreeMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |k| map.get(k).cloned()
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn a_json_answer_becomes_the_label_and_the_token_comes_from_the_environment() {
    let (port, got) =
        serve(vec![answer("200 OK", "Content-Type: application/json\r\n", r#"{"a":{"b":[7,42]}}"#)], Duration::ZERO);
    let mut r = req(format!("http://127.0.0.1:{port}/v1?x=1"));
    r.headers.push(("Authorization".into(), "Bearer ${TOKEN}".into()));
    r.select.push(("n".into(), "a.b[-1]".into()));
    r.label = Some("n={n}".into());
    let out = request(&r, &env(&[("TOKEN", "s3cret")]), soon(), &AtomicBool::new(false));
    assert_eq!(out, Outcome::Done("n=42".into()));
    let sent = got.recv().unwrap();
    assert!(sent.starts_with("GET /v1?x=1 HTTP/1.1"), "{sent}");
    assert!(sent.contains("authorization: Bearer s3cret") || sent.contains("Authorization: Bearer s3cret"), "{sent}");
    assert!(sent.to_ascii_lowercase().contains("user-agent: gensystray/"), "{sent}");
}

#[test]
fn a_status_other_than_2xx_is_reported_with_its_body() {
    let (port, _got) = serve(vec![answer("404 Not Found", "", "no such repo")], Duration::ZERO);
    let out =
        request(&req(format!("http://127.0.0.1:{port}/r?key=hidden")), &env(&[]), soon(), &AtomicBool::new(false));
    // the message has no query (it may hold a key)
    assert_eq!(
        out,
        Outcome::Status {
            code: 404,
            body: "no such repo".into(),
            message: format!("http://127.0.0.1:{port}/r: HTTP 404")
        }
    );
}

#[test]
fn an_answer_over_one_mib_is_refused() {
    let big = "x".repeat((1 << 20) + 1);
    let (port, _got) = serve(vec![answer("200 OK", "", &big)], Duration::ZERO);
    let out = request(&req(format!("http://127.0.0.1:{port}/")), &env(&[]), soon(), &AtomicBool::new(false));
    assert!(matches!(&out, Outcome::Failed(m) if m.contains("larger than 1024 KiB")), "{out:?}");
}

#[test]
fn a_slow_server_ends_at_the_deadline() {
    let (port, _got) = serve(vec![answer("200 OK", "", "late")], Duration::from_secs(5));
    let started = Instant::now();
    let deadline = Instant::now() + Duration::from_millis(400);
    let out = request(&req(format!("http://127.0.0.1:{port}/")), &env(&[]), deadline, &AtomicBool::new(false));
    assert_eq!(out, Outcome::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn headers_and_body_go_only_to_the_origin_the_config_wrote() {
    let (port2, got2) = serve(vec![answer("200 OK", "", "second")], Duration::ZERO);
    let to_other = format!("Location: http://127.0.0.1:{port2}/there\r\n");
    let (port1, got1) = serve(vec![answer("302 Found", &to_other, "")], Duration::ZERO);
    let mut r = req(format!("http://127.0.0.1:{port1}/here"));
    r.headers.push(("X-Api-Key".into(), "${KEY}".into()));
    let out = request(&r, &env(&[("KEY", "k-123")]), soon(), &AtomicBool::new(false));
    assert_eq!(out, Outcome::Done("second".into()));
    assert!(got1.recv().unwrap().contains("k-123"));
    let second = got2.recv().unwrap();
    assert!(second.starts_with("GET /there") && !second.contains("k-123"), "{second}");
}

#[test]
fn a_redirect_on_the_same_origin_keeps_the_headers() {
    // two answers on one server: the redirect, then the page
    let (port, got) =
        serve(vec![answer("301 Moved", "Location: /new\r\n", ""), answer("200 OK", "", "ok")], Duration::ZERO);
    let mut r = req(format!("http://127.0.0.1:{port}/old"));
    r.headers.push(("X-Api-Key".into(), "key-same-origin".into()));
    assert_eq!(request(&r, &env(&[]), soon(), &AtomicBool::new(false)), Outcome::Done("ok".into()));
    assert!(got.recv().unwrap().contains("key-same-origin"));
    let second = got.recv().unwrap();
    assert!(second.starts_with("GET /new") && second.contains("key-same-origin"), "{second}");
}

#[test]
fn a_redirect_loop_ends() {
    let answers = (0..7).map(|_| answer("302 Found", "Location: /again\r\n", "")).collect();
    let (port, _got) = serve(answers, Duration::ZERO);
    let out = request(&req(format!("http://127.0.0.1:{port}/")), &env(&[]), soon(), &AtomicBool::new(false));
    assert!(matches!(&out, Outcome::Failed(m) if m.contains("more than 5 redirects")), "{out:?}");
}

#[test]
fn a_variable_with_a_line_break_cannot_add_a_header() {
    let (port, got) = serve(vec![answer("200 OK", "", "x")], Duration::ZERO);
    let mut r = req(format!("http://127.0.0.1:{port}/"));
    r.headers.push(("X-Api-Key".into(), "${KEY}".into()));
    let out = request(&r, &env(&[("KEY", "a\r\nX-Evil: 1")]), soon(), &AtomicBool::new(false));
    assert!(matches!(&out, Outcome::Failed(m) if m.contains("line break")), "{out:?}");
    assert!(got.recv_timeout(Duration::from_millis(300)).is_err(), "nothing was sent");
}

#[test]
fn a_variable_cannot_send_plain_http_to_another_machine() {
    let mut r = req("https://${HOST}/".into());
    r.url = "${URL}".into();
    let out = request(&r, &env(&[("URL", "http://example.com/")]), soon(), &AtomicBool::new(false));
    assert!(matches!(&out, Outcome::Failed(m) if m.contains("only for this machine")), "{out:?}");
}

#[test]
fn a_post_sends_its_body() {
    let (port, got) = serve(vec![answer("201 Created", "", "made")], Duration::ZERO);
    let mut r = req(format!("http://127.0.0.1:{port}/items"));
    r.method = Method::Post;
    r.body = Some(r#"{"name":"${NAME}"}"#.into());
    assert_eq!(request(&r, &env(&[("NAME", "x")]), soon(), &AtomicBool::new(false)), Outcome::Done("made".into()));
    let sent = got.recv().unwrap();
    assert!(sent.starts_with("POST /items") && sent.ends_with(r#"{"name":"x"}"#), "{sent}");
}

#[test]
fn a_cancelled_request_sends_nothing() {
    let (port, got) = serve(vec![answer("200 OK", "", "x")], Duration::ZERO);
    let out = request(&req(format!("http://127.0.0.1:{port}/")), &env(&[]), soon(), &AtomicBool::new(true));
    assert_eq!(out, Outcome::Cancelled);
    assert!(got.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn a_script_asks_the_server_and_reads_json() {
    let (port, got) = serve(vec![answer("200 OK", "X-Rate: 59\r\n", r#"{"temp": 21.5}"#)], Duration::ZERO);
    let script = format!(
        "local r = request{{ url = 'http://127.0.0.1:{port}/t', headers = {{ ['X-Key'] = env('KEY') }} }}
         local t = json.decode(r.body)
         return {{ label = r.status .. ' ' .. t.temp .. ' ' .. r.headers['x-rate'] }}"
    );
    let env = BTreeMap::from([("KEY".to_owned(), "k9".to_owned())]);
    assert_eq!(lua::run(&script, env, soon()), Outcome::Done("200 21.5 59".into()));
    assert!(got.recv().unwrap().contains("k9"));
}

#[test]
fn a_script_sends_at_most_ten_requests() {
    let answers = (0..10).map(|_| answer("200 OK", "", "x")).collect();
    let (port, _got) = serve(answers, Duration::ZERO);
    let script = format!("for i = 1, 11 do request{{ url = 'http://127.0.0.1:{port}/' }} end return 'no'");
    let out = lua::run(&script, BTreeMap::new(), soon());
    assert!(matches!(&out, Outcome::Failed(m) if m.contains("at most 10 requests")), "{out:?}");
}

/// Security review F1: another spelling of this machine is refused before anything connects.
#[test]
fn another_name_for_this_machine_connects_nowhere() {
    let (port, got) = serve(vec![answer("200 OK", "", "x")], Duration::ZERO);
    for url in [
        format!("https://[::ffff:127.0.0.1]:{port}/"),
        format!("https://127.1:{port}/"),
        format!("https://0x7f000001:{port}/"),
        format!("https://foo.localhost:{port}/"),
        format!("https://localhost.:{port}/"),
    ] {
        let out = request(&req(url.clone()), &env(&[]), soon(), &AtomicBool::new(false));
        assert!(
            matches!(&out, Outcome::Failed(m) if m.contains("refused") || m.contains("four numbers") || m.contains("localhost") || m.contains("dot")),
            "{url}: {out:?}"
        );
    }
    assert!(got.recv_timeout(Duration::from_millis(300)).is_err(), "something connected");
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2016 - 2026  Darcy Bras da Silva
//! Security review F2: the proxy variables of gensystray's environment are never read. A file of its
//! own: the test sets them for the whole process, and this binary has no other test.
#![expect(clippy::unwrap_used, reason = "a failed setup step should fail the test loudly")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gensystray_config::model::{Method, Request};
use gensystray_fetch::{Outcome, request};

/// A server that answers one request with `ok` and reports its head.
fn serve() -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut s, _)) = listener.accept() else { return };
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let _ = tx.send(head);
    });
    (port, rx)
}

#[test]
#[expect(unsafe_code, reason = "the proxy variables must be set in this process's own environment")]
fn the_proxy_variables_are_never_read() {
    let (proxy, proxy_saw) = serve();
    let (port, server_saw) = serve();
    let proxy_url = format!("http://127.0.0.1:{proxy}");
    for k in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY", "all_proxy", "https_proxy", "http_proxy"] {
        // SAFETY: this test binary has one test and sets the variables before any request thread
        // starts; nothing else reads the environment at the same time.
        unsafe { std::env::set_var(k, &proxy_url) };
    }
    let r = Request {
        url: format!("http://localhost:{port}/private"),
        method: Method::Get,
        headers: vec![("Authorization".into(), "Bearer ${TOKEN}".into())],
        body: None,
        select: Vec::new(),
        label: None,
    };
    let env = |k: &str| (k == "TOKEN").then(|| "s3cret".to_owned());
    let out = request(&r, &env, Instant::now() + Duration::from_secs(5), &AtomicBool::new(false));
    assert_eq!(out, Outcome::Done("ok".into()));
    assert!(server_saw.recv_timeout(Duration::from_secs(2)).unwrap().contains("s3cret"));
    assert!(proxy_saw.recv_timeout(Duration::from_millis(300)).is_err(), "the proxy got the request");
}

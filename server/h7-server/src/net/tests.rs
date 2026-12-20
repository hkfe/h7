//! Requests against small servers on 127.0.0.1; nothing leaves the
//! computer.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use super::*;

/// One request a test server saw: its head, lowercase.
struct Seen {
    head: String,
}

/// A server that answers each connection with the next of `answers`
/// (whole HTTP responses), and reports each request's head.
fn serve(answers: Vec<Vec<u8>>) -> (u16, Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for answer in answers {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&stream);
            let _ = tx.send(Seen { head });
            let mut stream = stream;
            let _ = stream.write_all(&answer);
            let _ = stream.flush();
        }
    });
    (port, rx)
}

/// A server that accepts and never answers.
fn silent() -> (u16, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (port, listener)
}

/// The request line and headers, lowercase; the body is skipped.
fn read_head(stream: &TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(n) = lower.strip_prefix("content-length:") {
            length = n.trim().parse().unwrap_or(0);
        }
        head.push_str(&lower);
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    head
}

fn answer(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\nconnection: close\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!("content-length: {}\r\n\r\n", body.len()));
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

fn get(url: String) -> Request {
    Request {
        method: "GET".into(),
        url,
        headers: Vec::new(),
        body: None,
        timeout: Duration::from_secs(10),
        max_bytes: 8 << 20,
    }
}

fn origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Whether anyone connected to `listener` (it is left non-blocking).
fn connected(listener: &TcpListener) -> bool {
    listener.set_nonblocking(true).unwrap();
    listener.accept().is_ok()
}

#[test]
fn a_declared_origin_answers_and_a_404_is_a_response() {
    let (port, seen) = serve(vec![
        answer("200 OK", &[("x-a", "1")], b"hello"),
        answer("404 Not Found", &[], b"nope"),
    ]);
    let hosts = vec![origin(port)];
    let ok = fetch("demo", &hosts, get(format!("{}/a?q=1", origin(port)))).unwrap();
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body, b"hello");
    assert_eq!(ok.headers.get("x-a").map(String::as_str), Some("1"));
    let head = seen.recv().unwrap().head;
    assert!(head.starts_with("get /a?q=1 http/1.1"), "{head}");
    let missing = fetch("demo", &hosts, get(format!("{}/b", origin(port)))).unwrap();
    assert_eq!(missing.status, 404);
    assert_eq!(missing.body, b"nope");
}

#[test]
fn an_undeclared_host_is_refused_before_connecting() {
    let (port, listener) = silent();
    let error = fetch("demo", &[], get(format!("{}/", origin(port)))).unwrap_err();
    assert_eq!(error.code, "h7/net_host_denied");
    assert!(!connected(&listener));
    // Another port of a declared host is another origin.
    let error = fetch(
        "demo",
        &[origin(port.wrapping_add(1).max(1))],
        get(format!("{}/", origin(port))),
    )
    .unwrap_err();
    assert_eq!(error.code, "h7/net_host_denied");
    assert!(!connected(&listener));
}

#[test]
fn only_http_and_https_are_allowed() {
    let error = fetch("demo", &[], get("ftp://example.com/x".into())).unwrap_err();
    assert_eq!(error.code, "h7/net_scheme_denied");
}

#[test]
fn a_bare_host_never_reaches_a_loopback_address() {
    // `localhost` as a bare entry (https, port 443) passes the host check,
    // then resolves to loopback, which only a full origin may reach.
    let hosts = vec!["localhost".to_string()];
    let error = fetch("demo", &hosts, get("https://localhost/".into())).unwrap_err();
    assert_eq!(error.code, "h7/net_private_address", "{error:?}");
}

#[test]
fn a_bare_host_does_not_cover_an_ip_literal() {
    let target = Target::of(&Url::parse("https://127.0.0.1/").unwrap()).unwrap();
    assert_eq!(covers("127.0.0.1", &target), None);
    assert_eq!(covers("https://127.0.0.1", &target), Some(true));
}

#[test]
fn hosts_match_as_the_contract_says() {
    let t = |url: &str| Target::of(&Url::parse(url).unwrap()).unwrap();
    assert_eq!(
        covers("api.github.com", &t("https://API.github.com./x")),
        Some(false)
    );
    assert_eq!(covers("api.github.com", &t("http://api.github.com/")), None);
    assert_eq!(
        covers("api.github.com", &t("https://api.github.com:8443/")),
        None
    );
    assert_eq!(
        covers("*.example.com", &t("https://a.b.example.com/")),
        Some(false)
    );
    assert_eq!(covers("*.example.com", &t("https://example.com/")), None);
    assert_eq!(covers("*.example.com", &t("https://badexample.com/")), None);
    assert_eq!(
        covers("http://localhost:8080", &t("http://localhost:8080/")),
        Some(true)
    );
    assert_eq!(
        covers("http://localhost:8080", &t("http://localhost:8081/")),
        None
    );
    assert_eq!(
        covers("http://localhost", &t("http://localhost:80/")),
        Some(true)
    );
    assert_eq!(
        covers("https://[::1]:9000", &t("https://[::1]:9000/")),
        Some(true)
    );
    // IDNA: a name is compared in its ASCII form.
    assert_eq!(
        covers("xn--bcher-kva.example", &t("https://bücher.example/")),
        Some(false)
    );
}

#[test]
fn private_and_special_addresses_are_not_public() {
    for ip in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "255.255.255.255",
        "224.0.0.1",
        "::1",
        "::",
        "fc00::1",
        "fd12::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::a00:1",
        "ff02::1",
    ] {
        assert!(!public(ip.parse::<IpAddr>().unwrap()), "{ip}");
    }
    for ip in [
        "1.1.1.1",
        "140.82.112.3",
        "2606:4700::1111",
        "::ffff:1.1.1.1",
    ] {
        assert!(public(ip.parse::<IpAddr>().unwrap()), "{ip}");
    }
}

#[test]
fn a_redirect_to_an_undeclared_host_is_refused() {
    let (other, listener) = silent();
    let to = format!("{}/x", origin(other));
    let (port, _seen) = serve(vec![answer("302 Found", &[("location", &to)], b"")]);
    let error = fetch("demo", &[origin(port)], get(format!("{}/", origin(port)))).unwrap_err();
    assert_eq!(error.code, "h7/net_host_denied");
    let host = error.details.unwrap()["host"].as_str().unwrap().to_string();
    assert_eq!(host, origin(other));
    assert!(!connected(&listener));
}

#[test]
fn a_redirect_to_another_origin_drops_credentials_and_secrets() {
    let (second, seen_second) = serve(vec![answer("200 OK", &[], b"there")]);
    let to = format!("{}/b", origin(second));
    let (first, seen_first) = serve(vec![answer(
        "307 Temporary Redirect",
        &[("location", &to)],
        b"",
    )]);
    let mut request = get(format!("{}/a", origin(first)));
    request.headers = vec![
        Header::plain("Authorization", "Bearer plain"),
        Header::plain("Cookie", "a=1"),
        Header::plain("X-Keep", "yes"),
        Header {
            name: "X-Token".into(),
            value: "s3cret".into(),
            secret: Some(vec![origin(first)]),
        },
    ];
    let hosts = vec![origin(first), origin(second)];
    let response = fetch("demo", &hosts, request).unwrap();
    assert_eq!(response.body, b"there");
    assert_eq!(response.url, format!("{}/b", origin(second)));
    let head = seen_first.recv().unwrap().head;
    assert!(head.contains("authorization: bearer plain"), "{head}");
    assert!(head.contains("x-token: s3cret"), "{head}");
    let head = seen_second.recv().unwrap().head;
    assert!(!head.contains("authorization"), "{head}");
    assert!(!head.contains("cookie"), "{head}");
    assert!(!head.contains("s3cret"), "{head}");
    assert!(head.contains("x-keep: yes"), "{head}");
}

#[test]
fn a_redirect_within_the_origin_keeps_credentials() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, seen) = mpsc::channel();
    thread::spawn(move || {
        for answer_with in [
            answer("302 Found", &[("location", "/next")], b""),
            answer("200 OK", &[], b"done"),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            tx.send(read_head(&stream)).unwrap();
            stream.write_all(&answer_with).unwrap();
        }
    });
    let mut request = get(format!("{}/start", origin(port)));
    request.headers = vec![Header::plain("Authorization", "Bearer kept")];
    let response = fetch("demo", &[origin(port)], request).unwrap();
    assert_eq!(response.body, b"done");
    seen.recv().unwrap();
    let head = seen.recv().unwrap();
    assert!(head.starts_with("get /next"), "{head}");
    assert!(head.contains("authorization: bearer kept"), "{head}");
}

#[test]
fn a_secret_goes_only_to_its_hosts() {
    let (port, listener) = silent();
    let mut request = get(format!("{}/", origin(port)));
    request.headers = vec![Header {
        name: "Authorization".into(),
        value: "Bearer s3cret".into(),
        secret: Some(vec!["api.github.com".into()]),
    }];
    let error = fetch("demo", &[origin(port)], request).unwrap_err();
    assert_eq!(error.code, "h7/perm_denied");
    assert!(!error.message.contains("s3cret"));
    assert!(!connected(&listener));
}

#[test]
fn the_body_is_cut_after_decoding() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(&vec![b'a'; 100_000]).unwrap();
    let small = gz.finish().unwrap();
    assert!(small.len() < 1_000);
    let (port, _seen) = serve(vec![
        answer("200 OK", &[("content-encoding", "gzip")], &small),
        answer("200 OK", &[], &[b'b'; 2_000]),
    ]);
    let hosts = vec![origin(port)];
    let mut request = get(format!("{}/", origin(port)));
    request.max_bytes = 1_000;
    let error = fetch("demo", &hosts, request.clone()).unwrap_err();
    assert_eq!(error.code, "h7/net_too_large");
    let error = fetch("demo", &hosts, request).unwrap_err();
    assert_eq!(error.code, "h7/net_too_large");
}

#[test]
fn a_slow_host_times_out() {
    let (port, listener) = silent();
    let _keep = thread::spawn(move || {
        let held = listener.accept();
        thread::sleep(Duration::from_secs(5));
        drop(held);
    });
    let mut request = get(format!("{}/", origin(port)));
    request.timeout = Duration::from_millis(300);
    let started = Instant::now();
    let error = fetch("demo", &[origin(port)], request).unwrap_err();
    assert_eq!(error.code, "h7/net_timeout", "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn h7_owns_some_headers_and_names_itself() {
    let mut request = get("http://127.0.0.1:9/".into());
    request.headers = vec![Header::plain("Host", "evil.example")];
    assert_eq!(
        fetch("demo", &[], request).unwrap_err().code,
        "h7/bad_argument"
    );
    let mut request = get("http://127.0.0.1:9/".into());
    request.headers = vec![Header::plain("Proxy-Authorization", "x")];
    assert_eq!(
        fetch("demo", &[], request).unwrap_err().code,
        "h7/bad_argument"
    );
    let mut request = get("http://127.0.0.1:9/".into());
    request.headers = vec![Header::plain("X-A", "line\r\nX-B: injected")];
    assert_eq!(
        fetch("demo", &[], request).unwrap_err().code,
        "h7/bad_argument"
    );
    let request = get("http://user:pw@127.0.0.1:9/".into());
    assert_eq!(
        fetch("demo", &[origin(9)], request).unwrap_err().code,
        "h7/bad_argument"
    );
    let mut request = get("http://127.0.0.1:9/".into());
    request.method = "TRACE".into();
    assert_eq!(
        fetch("demo", &[], request).unwrap_err().code,
        "h7/bad_argument"
    );

    let (port, seen) = serve(vec![answer("200 OK", &[], b"")]);
    let mut request = get(format!("{}/", origin(port)));
    request.headers = vec![Header::plain("User-Agent", "mine/1")];
    fetch("demo", &[origin(port)], request).unwrap();
    let head = seen.recv().unwrap().head;
    let line = head.lines().find(|l| l.starts_with("user-agent:")).unwrap();
    assert_eq!(
        line.trim(),
        format!(
            "user-agent: h7/{} plugin/demo mine/1",
            env!("CARGO_PKG_VERSION")
        )
    );
}

#[test]
fn a_post_sends_its_body_and_a_303_becomes_a_get() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, seen) = mpsc::channel();
    thread::spawn(move || {
        for answer_with in [
            answer("303 See Other", &[("location", "/result")], b""),
            answer("200 OK", &[], b"ok"),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut text = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap_or(0);
                }
                text.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            text.push_str(&String::from_utf8_lossy(&body));
            tx.send(text).unwrap();
            stream.write_all(&answer_with).unwrap();
        }
    });
    let mut request = get(format!("{}/form", origin(port)));
    request.method = "POST".into();
    request.body = Some(b"{\"a\":1}".to_vec());
    request.headers = vec![Header::plain("Content-Type", "application/json")];
    let response = fetch("demo", &[origin(port)], request).unwrap();
    assert_eq!(response.body, b"ok");
    let first = seen.recv().unwrap();
    assert!(first.starts_with("POST /form"), "{first}");
    assert!(first.ends_with("{\"a\":1}"), "{first}");
    let second = seen.recv().unwrap();
    assert!(second.starts_with("GET /result"), "{second}");
    assert!(
        !second.to_ascii_lowercase().contains("content-type"),
        "{second}"
    );
}

#[test]
fn too_many_redirects_stop() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for _ in 0..=MAX_HOPS {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            read_head(&stream);
            let _ = stream.write_all(&answer("302 Found", &[("location", "/again")], b""));
        }
    });
    let error = fetch("demo", &[origin(port)], get(format!("{}/", origin(port)))).unwrap_err();
    assert_eq!(error.code, "h7/net_connect");
    assert!(error.message.contains("redirects"), "{error:?}");
}

#[test]
fn a_plugin_has_caps_in_flight_and_per_minute() {
    let limits = Limits {
        workers: 1,
        queue: 8,
        in_flight: 2,
        per_minute: 3,
    };
    let now = Instant::now();
    let mut usage = Usage::default();
    usage.admit(now, &limits).unwrap();
    usage.admit(now, &limits).unwrap();
    let error = usage.admit(now, &limits).unwrap_err();
    assert_eq!(error.code, "h7/net_too_many");
    assert_eq!(error.retry, Some(true));
    usage.in_flight = 0;
    usage.admit(now, &limits).unwrap();
    usage.in_flight = 0;
    let error = usage.admit(now, &limits).unwrap_err();
    assert!(error.message.contains("minute"), "{error:?}");
    // A minute later the window has moved on.
    usage.admit(now + Duration::from_secs(61), &limits).unwrap();
}

#[test]
fn a_full_queue_refuses_and_frees_the_plugins_slot() {
    // No workers: what is queued stays queued.
    let net = Net::with_limits(Limits {
        workers: 0,
        queue: 1,
        in_flight: 8,
        per_minute: 64,
    });
    let request = get("http://127.0.0.1:9/".into());
    net.submit("p", "p", Vec::new(), request.clone(), Box::new(|_| {}))
        .unwrap();
    let error = net
        .submit("p", "p", Vec::new(), request, Box::new(|_| {}))
        .unwrap_err();
    assert_eq!(error.code, "h7/net_too_many");
    let usage = net.usage.lock().unwrap();
    assert_eq!(usage["p"].in_flight, 1);
    // A refused request does not count against the minute either.
    assert_eq!(usage["p"].started.len(), 1);
}

#[test]
fn time_spent_queued_counts_against_the_deadline() {
    let (port, listener) = silent();
    let error = fetch_by(
        "demo",
        &[origin(port)],
        get(format!("{}/", origin(port))),
        Instant::now(),
    )
    .unwrap_err();
    assert_eq!(error.code, "h7/net_timeout");
    assert!(!connected(&listener));
}

#[test]
fn an_unknown_name_is_a_dns_error() {
    let hosts = vec!["nothing-here.invalid".to_string()];
    let error = fetch("demo", &hosts, get("https://nothing-here.invalid/".into())).unwrap_err();
    assert_eq!(error.code, "h7/net_dns", "{error:?}");
}

#[test]
fn a_bodyless_status_is_not_decoded() {
    let (port, _seen) = serve(vec![
        b"HTTP/1.1 304 Not Modified\r\nconnection: close\r\ncontent-encoding: gzip\r\n\r\n"
            .to_vec(),
    ]);
    let response = fetch("demo", &[origin(port)], get(format!("{}/", origin(port)))).unwrap();
    assert_eq!(response.status, 304);
    assert!(response.body.is_empty());
}

#[test]
fn a_failed_handshake_is_a_tls_error() {
    // A plain HTTP server where TLS was expected: it answers at once.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(&answer("400 Bad Request", &[], b"no tls"));
            thread::sleep(Duration::from_millis(500));
        }
    });
    let url = format!("https://127.0.0.1:{port}/");
    let error = fetch("demo", &[format!("https://127.0.0.1:{port}")], get(url)).unwrap_err();
    assert_eq!(error.code, "h7/net_tls", "{error:?}");
}

#[test]
fn a_panicking_callback_keeps_its_worker() {
    let (port, _seen) = serve(vec![
        answer("200 OK", &[], b"one"),
        answer("200 OK", &[], b"two"),
    ]);
    let net = Net::with_limits(Limits {
        workers: 1,
        ..Limits::default()
    });
    let url = format!("{}/", origin(port));
    net.submit(
        "p",
        "p",
        vec![origin(port)],
        get(url.clone()),
        Box::new(|_| panic!("a callback that panics")),
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    net.submit(
        "p",
        "p",
        vec![origin(port)],
        get(url),
        Box::new(move |result| tx.send(result).unwrap()),
    )
    .unwrap();
    let response = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert_eq!(response.body, b"two");
}

#[test]
fn workers_call_back_with_the_result() {
    let (port, _seen) = serve(vec![answer("200 OK", &[], b"hi")]);
    let net = Net::start();
    let (tx, rx) = mpsc::channel();
    net.submit(
        "p",
        "p",
        vec![origin(port)],
        get(format!("{}/", origin(port))),
        Box::new(move |result| tx.send(result).unwrap()),
    )
    .unwrap();
    let response = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert_eq!(response.body, b"hi");
    // Its slot is free again.
    let deadline = Instant::now() + Duration::from_secs(5);
    while net.usage.lock().unwrap()["p"].in_flight != 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

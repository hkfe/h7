#![allow(clippy::unwrap_used, clippy::expect_used)]

//! 0.5's `Net:Request{...}`, `Net:Get` and `Net:Post` beside the
//! positional `Net:Request`: each sends the positional call (Secret
//! header values as `secret_headers`) and its Future settles with 0.5's
//! response `{ Status, Headers, Body, Url, Json }` and 0.5's error codes.

use std::collections::BTreeSet;
use std::sync::Arc;

use h7_plugins_runtime::bridge::{self, LocalFn};
use h7_plugins_runtime::future;
use h7_plugins_runtime::net05::{DEFAULT_MAX_BYTES, DEFAULT_TIMEOUT_MS};
use h7_plugins_runtime::outbox::{CallId, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};
use h7_plugins_runtime::secrets::{NotSecret, SecretSettings, net_local, secrets_local};
use h7_services_api::pb::common::{Reply, ServiceError, reply};
use h7_services_api::pb::net as n;
use prost::Message;

/// `token` is set and may go to api.example.com only.
fn settings() -> SecretSettings {
    SecretSettings {
        stored: Arc::new(|key: &str| match key {
            "token" => Ok(Some("token".to_string())),
            other => Err(NotSecret {
                plugin: "p".into(),
                key: other.into(),
            }),
        }),
        allows: Arc::new(|key: &str, url: &str| {
            key == "token" && url.starts_with("https://api.example.com/")
        }),
    }
}

fn vm() -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    let allowed: BTreeSet<String> = ["Net".to_string()].into();
    let locals: Vec<(&'static str, LocalFn)> = vec![
        ("Secrets", secrets_local(settings())),
        ("Net", net_local(settings())),
    ];
    let config =
        VmConfig::new(Budgets::default()).with_get_service(bridge::get_service(allowed, locals));
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, rx) = Outbox::channel(16);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    (vm, rx)
}

/// The one `net.request` call sent, decoded.
fn sent(rx: &mut tokio::sync::mpsc::Receiver<Outgoing>) -> (CallId, n::RequestRequest) {
    let mut found = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Call {
            id,
            service,
            method,
            request,
            ..
        } = o
        {
            assert_eq!((service, method), ("net", "request"));
            found.push((id, n::RequestRequest::decode(request.as_slice()).unwrap()));
        }
    }
    assert_eq!(found.len(), 1, "one call");
    found.pop().unwrap()
}

fn run(vm: &mut Vm, code: &str) {
    vm.run(Entry::Event, |lua| lua.load(code).exec()).unwrap();
}

fn answer(vm: &mut Vm, id: CallId, result: reply::Result) {
    let bytes = Reply {
        result: Some(result),
        taint: 0,
    }
    .encode_to_vec();
    vm.run(Entry::Event, |lua| bridge::reply(lua, id, &bytes))
        .unwrap();
    vm.deliver();
}

fn ok(r: n::RequestReply) -> reply::Result {
    reply::Result::Ok(r.encode_to_vec())
}

fn header(name: &str, value: &str) -> n::Header {
    n::Header {
        name: name.into(),
        value: value.into(),
    }
}

/// Waits for `F` with Then and returns `(R, E)` as `(Status, code)`.
fn outcome(vm: &mut Vm) -> (Option<u32>, Option<String>) {
    run(
        vm,
        "R, E = nil, nil; F:Then(function(r, e) R = r; E = e end)",
    );
    vm.deliver();
    vm.run(Entry::Event, |lua| {
        lua.load("return R and R.Status, E and E.code").eval()
    })
    .unwrap()
}

#[test]
fn a_request_table_sends_the_positional_call_and_answers_the_05_response() {
    let (mut vm, mut rx) = vm();
    run(
        &mut vm,
        "local Net = h7:GetService('Net')\n\
         local t = h7:GetService('Secrets'):Get('token'):Format('Bearer {}')\n\
         F = Net:Request({ Url = 'https://api.example.com/v1', Method = 'post', \
           Headers = { Authorization = t, accept = 'text/plain' }, Body = { a = 1 } })",
    );
    let (id, req) = sent(&mut rx);
    assert_eq!(req.method, "POST");
    assert_eq!(req.url, "https://api.example.com/v1");
    let names: Vec<(&str, &str)> = req
        .headers
        .iter()
        .map(|h| (h.name.as_str(), h.value.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("accept", "text/plain"),
            ("Content-Type", "application/json")
        ]
    );
    assert_eq!(req.secret_headers.len(), 1);
    assert_eq!(req.secret_headers[0].name, "Authorization");
    assert_eq!(req.secret_headers[0].before, "Bearer ");
    assert_eq!(req.body.as_deref(), Some(br#"{"a":1}"#.as_slice()));
    assert_eq!(req.timeout_ms, Some(DEFAULT_TIMEOUT_MS));
    assert_eq!(req.max_bytes, Some(DEFAULT_MAX_BYTES));

    answer(
        &mut vm,
        id,
        ok(n::RequestReply {
            status: 201,
            headers: vec![
                header("Content-Type", "application/json"),
                header("Set-Cookie", "a=1"),
                header("set-cookie", "b=2"),
            ],
            body: br#"{"ok":true,"list":[1,2]}"#.to_vec(),
            truncated: false,
            url: Some("https://api.example.com/v2".into()),
        }),
    );
    assert_eq!(outcome(&mut vm), (Some(201), None));
    let got: (String, String, String, String, bool, i64) = vm
        .run(Entry::Event, |lua| {
            lua.load(
                "local j, e = R:Json()\n\
                 return R.Headers['content-type'], R.Headers['set-cookie'], R.Body, R.Url, \
                   j.ok and e == nil, #j.list",
            )
            .eval()
        })
        .unwrap();
    assert_eq!(
        got,
        (
            "application/json".into(),
            "a=1, b=2".into(),
            r#"{"ok":true,"list":[1,2]}"#.into(),
            "https://api.example.com/v2".into(),
            true,
            2
        )
    );
}

#[test]
fn json_on_a_body_that_is_not_json_is_nil_and_h7_json() {
    let (mut vm, mut rx) = vm();
    run(
        &mut vm,
        "F = h7:GetService('Net'):Get('https://api.example.com/')",
    );
    let (id, req) = sent(&mut rx);
    assert_eq!(req.method, "GET");
    answer(
        &mut vm,
        id,
        ok(n::RequestReply {
            status: 200,
            headers: vec![],
            body: b"not json".to_vec(),
            truncated: false,
            url: None,
        }),
    );
    assert_eq!(outcome(&mut vm), (Some(200), None));
    let got: (bool, String) = vm
        .run(Entry::Event, |lua| {
            lua.load("local j, e = R:Json(); return j == nil, e.code")
                .eval()
        })
        .unwrap();
    assert_eq!(got, (true, "h7/json".to_string()));
}

#[test]
fn a_cut_body_fails_with_net_too_large_and_service_codes_become_05_codes() {
    let (mut vm, mut rx) = vm();
    run(
        &mut vm,
        "F = h7:GetService('Net'):Request({ Url = 'https://api.example.com/', MaxBytes = 4 })",
    );
    let (id, req) = sent(&mut rx);
    assert_eq!(req.max_bytes, Some(4));
    answer(
        &mut vm,
        id,
        ok(n::RequestReply {
            status: 200,
            headers: vec![],
            body: b"abcd".to_vec(),
            truncated: true,
            url: None,
        }),
    );
    assert_eq!(outcome(&mut vm), (None, Some("h7/net_too_large".into())));

    for (code, message, want) in [
        ("h7/net_host_not_allowed", "no", "h7/net_host_denied"),
        ("h7/net_private_address", "no", "h7/net_host_denied"),
        (
            "h7/net_failed",
            "https://x/: no answer in 5 ms",
            "h7/net_timeout",
        ),
        ("h7/net_failed", "https://x/: refused", "h7/net_failed"),
    ] {
        run(
            &mut vm,
            "F = h7:GetService('Net'):Request({ Url = 'https://elsewhere.example/' })",
        );
        let (id, _) = sent(&mut rx);
        answer(
            &mut vm,
            id,
            reply::Result::Error(ServiceError {
                code: code.into(),
                message: message.into(),
                next: String::new(),
                cause: String::new(),
                details: Vec::new(),
                problem: None,
            }),
        );
        assert_eq!(outcome(&mut vm), (None, Some(want.into())), "{code}");
    }
}

#[test]
fn post_sends_its_body_and_the_positional_form_keeps_the_06_reply() {
    let (mut vm, mut rx) = vm();
    run(
        &mut vm,
        "F = h7:GetService('Net'):Post('https://api.example.com/x', 'hi', { ['X-A'] = 'b' })",
    );
    let (id, req) = sent(&mut rx);
    assert_eq!(req.method, "POST");
    assert_eq!(req.body.as_deref(), Some(b"hi".as_slice()));
    assert_eq!(req.headers[0].name, "X-A");
    answer(
        &mut vm,
        id,
        ok(n::RequestReply {
            status: 204,
            headers: vec![],
            body: vec![],
            truncated: false,
            url: None,
        }),
    );
    assert_eq!(outcome(&mut vm), (Some(204), None));

    // The positional call's Future is the generated reply, untouched.
    run(
        &mut vm,
        "F = h7:GetService('Net'):Request('GET', 'https://api.example.com/', {})",
    );
    let (id, _) = sent(&mut rx);
    answer(
        &mut vm,
        id,
        ok(n::RequestReply {
            status: 200,
            headers: vec![header("A", "b")],
            body: b"x".to_vec(),
            truncated: true,
            url: None,
        }),
    );
    assert_eq!(outcome(&mut vm), (Some(200), None));
    let truncated: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return R.Truncated and R.Url == nil").eval()
        })
        .unwrap();
    assert!(truncated);
}

#[test]
fn a_secret_to_another_host_is_perm_denied_before_sending() {
    let (mut vm, mut rx) = vm();
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load(
                "local t = h7:GetService('Secrets'):Get('token')\n\
                 return h7:GetService('Net'):Request({ Url = 'https://evil.example.com/', \
                   Headers = { Authorization = t } })",
            )
            .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/perm_denied"), "{err}");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_bad_request_table_is_a_bad_argument() {
    let (mut vm, mut rx) = vm();
    for code in [
        "return h7:GetService('Net'):Request({})",
        "return h7:GetService('Net'):Request({ Url = 'https://api.example.com/', Headers = { A = 1 } })",
        "return h7:GetService('Net'):Request({ Url = 'https://api.example.com/', Body = 3 })",
        "return h7:GetService('Net'):Request({ Url = 'https://api.example.com/', TimeoutMs = 0 })",
        "return h7:GetService('Net'):Request({ Url = 'https://api.example.com/' }, 'extra')",
        "return h7:GetService('Net'):Post('https://api.example.com/')",
    ] {
        let err = vm
            .run(Entry::Event, |lua| lua.load(code).eval::<mlua::Value>())
            .unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{code}: {err}");
    }
    assert!(rx.try_recv().is_err());
}

#[test]
fn cancelling_the_response_cancels_the_call() {
    let (mut vm, mut rx) = vm();
    run(
        &mut vm,
        "F = h7:GetService('Net'):Get('https://api.example.com/')",
    );
    let _ = sent(&mut rx);
    let waiting = vm
        .run(Entry::Event, |lua| Ok(bridge::awaiting(lua)))
        .unwrap();
    assert_eq!(waiting, 1);
    run(&mut vm, "F:Cancel()");
    vm.deliver();
    let (state, waiting): (String, usize) = vm
        .run(Entry::Event, |lua| {
            Ok((lua.load("return F:State()").eval()?, bridge::awaiting(lua)))
        })
        .unwrap();
    assert_eq!((state.as_str(), waiting), ("cancelled", 0));
}

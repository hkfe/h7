#![allow(clippy::expect_used, clippy::unwrap_used)]

use bytes::Bytes;
use h7_errors::Coded;
use h7_kernel::{Address, Envelope, Grant, Kind};
use h7_server::args::{Command, parse};
use h7_server::wiredump::{CALLS_KEPT, DumpOptions, Dumper, dump, dump_error, hidden_token};
use h7_services_api::pb::commands::{RunReply, RunRequest};
use h7_services_api::pb::common::{
    Call, Event, Reply, ServiceError, call::Target, event::Name, reply::Result as ReplyResult,
};
use h7_services_api::pb::gateway::{
    AttachInfo, Delta, Failure, GrantReply, PropDelta, ServerEvent, TreeBatch,
};
use h7_services_api::pb::intents::Intent;
use h7_services_api::pb::tree::Value as TreeValue;
use h7_services_api::registry;
use prost::Message;

const TOKEN: &[u8] = b"secret-biscuit-bytes";

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn call(method: &str, to: &str, args: Vec<u8>) -> Envelope {
    let body = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    Envelope::new(
        Kind::Call,
        a("h7://o/n/client/tui-1"),
        a(to),
        Bytes::from(body.encode_to_vec()),
    )
    .with_grant(Grant::Token(Bytes::from_static(TOKEN)))
}

fn frames(envs: &[Envelope]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in envs {
        h7_wire::frame::write_frame(&mut out, &h7_wire::codec::encode(e)).unwrap();
    }
    out
}

#[test]
fn calls_and_replies_are_typed_and_tokens_hidden() {
    let run = call(
        "run",
        "h7://o/n/svc/commands",
        RunRequest {
            line: "/version".into(),
            thread: None,
            client: None,
            caller: None,
        }
        .encode_to_vec(),
    );
    let ok = RunReply {
        text: "H7 0.6.0".into(),
        action: 1,
        reply: None,
    };
    let reply = Envelope::new(
        Kind::Reply,
        a("h7://o/n/svc/commands"),
        a("h7://o/n/client/tui-1"),
        Bytes::from(
            Reply {
                result: Some(ReplyResult::Ok(ok.encode_to_vec())),
                taint: 0,
            }
            .encode_to_vec(),
        ),
    )
    .caused_by(run.id);
    let mut out = Vec::new();
    let n = dump(
        frames(&[run, reply]).as_slice(),
        &mut out,
        DumpOptions::default(),
    )
    .unwrap();
    assert_eq!(n, 2);
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(
        !text.contains(&hex::encode(TOKEN)),
        "a token printed: {text}"
    );
    assert!(
        lines[0].contains(&format!("\"token_hidden\":\"{}\"", hidden_token(TOKEN))),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains("\"payload\":{\"frame\":\"h7.svc.common.Call\",\"target\":\"run\",\"body\":{\"line\":\"/version\""), "{}", lines[0]);
    assert!(
        lines[1].contains("\"frame\":\"h7.svc.common.Reply\""),
        "{}",
        lines[1]
    );
    assert!(lines[1].contains("\"text\":\"H7 0.6.0\""), "{}", lines[1]);
    for l in &lines {
        serde_json::from_str::<serde_json::Value>(l).unwrap();
    }
}

#[test]
fn show_grants_and_raw() {
    let run = call("list", "h7://o/n/svc/commands", Vec::new());
    let opts = DumpOptions {
        show_grants: true,
        typed: false,
        ..DumpOptions::default()
    };
    let line = Dumper::new(opts).line(&run);
    assert!(line.contains(&hex::encode(TOKEN)));
    assert!(!line.contains("\"payload\":"));
    assert_eq!(line, run.to_canonical_json());
}

#[test]
fn a_vault_calls_args_never_print() {
    // A synthetic vault call, so the rule is tested whether or not the schema has one yet.
    let secret = b"sk-do-not-print".to_vec();
    let env = call("set", "h7://o/n/svc/secrets", secret.clone());
    for show_grants in [false, true] {
        let line = Dumper::new(DumpOptions {
            show_grants,
            ..DumpOptions::default()
        })
        .with_vault(|svc, method| svc == "secrets" && method == "set")
        .line(&env);
        assert!(!line.contains(&hex::encode(&secret)), "{line}");
        assert!(line.contains("hidden: vault call"), "{line}");
    }
    // And the registry's own vault calls, once a schema declares one (Plan 7's secrets.set).
    if let Some(m) = registry::METHODS.iter().find(|m| m.vault) {
        let env = call(
            m.method,
            &format!("h7://o/n/svc/{}", m.service),
            secret.clone(),
        );
        let line = Dumper::new(DumpOptions::default()).line(&env);
        assert!(
            !line.contains(&hex::encode(&secret)) && line.contains("hidden: vault call"),
            "{line}"
        );
    }
}

#[test]
fn unknown_payloads_and_control_are_null() {
    let mut env = Envelope::new(
        Kind::Ack,
        a("h7://o/n"),
        a("h7://o/m"),
        Bytes::from_static(b"\x01"),
    );
    env.grant = Grant::None;
    let line = Dumper::new(DumpOptions::default()).line(&env);
    assert!(line.ends_with(",\"payload\":null}"), "{line}");
}

#[test]
fn the_command_line_parses() {
    let p = |v: &[&str]| parse(v.iter().map(|s| s.to_string())).unwrap();
    assert_eq!(
        p(&["wire", "dump"]),
        Command::WireDump {
            opts: DumpOptions::default(),
            input: None
        }
    );
    let Command::WireDump { opts, input } = p(&[
        "wire",
        "dump",
        "--show-grants",
        "--raw",
        "--max-frame",
        "1024",
        "cap.bin",
    ]) else {
        panic!("not a dump")
    };
    assert!(opts.show_grants && !opts.typed);
    assert_eq!(opts.max_frame, 1024);
    assert_eq!(input, Some("cap.bin".into()));
    assert!(parse(["wire".to_string(), "frob".to_string()]).is_err());
}

fn plain(kind: Kind, from: &str, to: &str, payload: Vec<u8>) -> Envelope {
    Envelope::new(kind, a(from), a(to), Bytes::from(payload))
}

fn ok_reply(bytes: Vec<u8>) -> Vec<u8> {
    Reply {
        result: Some(ReplyResult::Ok(bytes)),
        taint: 0,
    }
    .encode_to_vec()
}

fn method_call(method: &str) -> Vec<u8> {
    Call {
        target: Some(Target::Method(method.into())),
        args: Vec::new(),
    }
    .encode_to_vec()
}

const CLIENT: &str = "h7://o/n/client/tui-1";
const GATEWAY: &str = "h7://o/n/gateway/main";

#[test]
fn grant_tokens_in_gateway_answers_are_hidden() {
    // The attach stream's first item and the grant call's reply hand the
    // client its token (Plan 8 decision 9).
    let attach = plain(Kind::StreamOpen, CLIENT, GATEWAY, method_call("attach"));
    let info =
        plain(Kind::StreamChunk, GATEWAY, CLIENT, ok_reply(TOKEN.to_vec())).caused_by(attach.id);
    let event = Event {
        name: Some(Name::Remote("files.touch".into())),
        body: b"x".to_vec(),
    };
    let mine =
        plain(Kind::StreamChunk, CLIENT, GATEWAY, event.encode_to_vec()).caused_by(attach.id);
    let renew = plain(Kind::Call, CLIENT, GATEWAY, method_call("grant"));
    let renewed = plain(Kind::Reply, GATEWAY, CLIENT, ok_reply(TOKEN.to_vec())).caused_by(renew.id);
    let envs = [attach, info, mine, renew, renewed];

    let mut out = Vec::new();
    dump(frames(&envs).as_slice(), &mut out, DumpOptions::default()).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5);
    assert!(
        !text.contains(&hex::encode(TOKEN)),
        "a token printed: {text}"
    );
    assert!(
        !text.contains("secret-biscuit-bytes"),
        "a token printed: {text}"
    );
    let hidden = format!(
        "\"payload_hex\":\"hidden: grant, {} bytes\"",
        ok_reply(TOKEN.to_vec()).len()
    );
    for i in [1, 4] {
        assert!(lines[i].contains(&hidden), "{}", lines[i]);
        // Not an AttachInfo or GrantReply: nothing typed to show.
        let v: serde_json::Value = serde_json::from_str(lines[i]).unwrap();
        assert!(v["payload"]["body"].is_null(), "{}", lines[i]);
    }
    // The client's own chunk on its attach stream is an event, not hidden.
    assert!(
        lines[2].contains(&hex::encode(event.encode_to_vec())),
        "{}",
        lines[2]
    );
    assert!(
        lines[2]
            .contains("\"payload\":{\"frame\":\"h7.svc.common.Event\",\"target\":\"files.touch\""),
        "{}",
        lines[2]
    );
    for l in &lines {
        serde_json::from_str::<serde_json::Value>(l).unwrap();
    }

    // --show-grants prints them.
    let mut out = Vec::new();
    let opts = DumpOptions {
        show_grants: true,
        ..DumpOptions::default()
    };
    dump(frames(&envs).as_slice(), &mut out, opts).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.matches(&hex::encode(TOKEN)).count(), 2, "{text}");
    assert!(!text.contains("hidden: grant"), "{text}");
}

fn server_event(event: &ServerEvent) -> Vec<u8> {
    ok_reply(event.encode_to_vec())
}

#[test]
fn a_gateway_item_is_typed_without_its_open() {
    // The dump started after the client opened its tree stream.
    let batch = ServerEvent {
        tree: Some(TreeBatch {
            live: true,
            deltas: vec![Delta {
                set: Some(PropDelta {
                    node: "h7://o/n/thread/3".into(),
                    node_type: "Thread".into(),
                    prop: 2,
                    value: Some(TreeValue {
                        text: Some("running".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                removed: None,
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let missed = plain(Kind::StreamOpen, CLIENT, GATEWAY, method_call("tree"));
    let chunk =
        plain(Kind::StreamChunk, GATEWAY, CLIENT, server_event(&batch)).caused_by(missed.id);
    let line = Dumper::new(DumpOptions::default()).line(&chunk);
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    let delta = &v["payload"]["body"]["tree"]["deltas"][0]["set"];
    assert_eq!(delta["node"], "h7://o/n/thread/3", "{line}");
    assert_eq!(delta["value"]["text"], "running", "{line}");
    // With its open seen, the same: the item is a ServerEvent, not TreeReply.
    let mut dumper = Dumper::new(DumpOptions::default());
    dumper.line(&missed);
    let line = dumper.line(&chunk);
    assert!(line.contains("\"running\""), "{line}");
}

/// The attach stream prints whole but for its grant (contract spec 8.5):
/// its info with the token shown as `[secret]`, its failures and intents.
#[test]
fn an_attach_stream_prints_all_but_its_grant() {
    let attach = plain(Kind::StreamOpen, CLIENT, GATEWAY, method_call("attach"));
    let info = ServerEvent {
        attach: Some(AttachInfo {
            grant: TOKEN.to_vec(),
            server_version: "0.6.0-dev".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let intent = ServerEvent {
        intent: Some(Intent {
            id: "intent-7".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let failure = ServerEvent {
        failure: Some(Failure {
            code: "h7/gateway_not_granted".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let info = plain(Kind::StreamChunk, GATEWAY, CLIENT, server_event(&info)).caused_by(attach.id);
    let failure =
        plain(Kind::StreamChunk, GATEWAY, CLIENT, server_event(&failure)).caused_by(attach.id);
    let intent_bytes = server_event(&intent);
    let intent =
        plain(Kind::StreamChunk, GATEWAY, CLIENT, intent_bytes.clone()).caused_by(attach.id);
    for seen_open in [true, false] {
        let mut dumper = Dumper::new(DumpOptions::default());
        if seen_open {
            dumper.line(&attach);
        }
        let first = dumper.line(&info);
        assert!(!first.contains(&hex::encode(TOKEN)), "{first}");
        assert!(first.contains("hidden: grant"), "{first}");
        let v: serde_json::Value = serde_json::from_str(&first).unwrap();
        let shown = &v["payload"]["body"]["attach"];
        assert_eq!(shown["grant"], "[secret]", "{first}");
        assert_eq!(shown["server_version"], "0.6.0-dev", "{first}");
        let then = dumper.line(&failure);
        assert!(then.contains("h7/gateway_not_granted"), "{then}");
        let wish = dumper.line(&intent);
        assert!(wish.contains("intent-7"), "{wish}");
        assert!(wish.contains(&hex::encode(&intent_bytes)), "{wish}");
    }
    // The renewal's reply: its token hidden, the rest shown.
    let renew = plain(Kind::Call, CLIENT, GATEWAY, method_call("grant"));
    let fresh = GrantReply {
        grant: TOKEN.to_vec(),
        expires_ms: 5,
    };
    let renewed = plain(
        Kind::Reply,
        GATEWAY,
        CLIENT,
        ok_reply(fresh.encode_to_vec()),
    )
    .caused_by(renew.id);
    let mut dumper = Dumper::new(DumpOptions::default());
    dumper.line(&renew);
    let line = dumper.line(&renewed);
    assert!(!line.contains(&hex::encode(TOKEN)), "{line}");
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["payload"]["body"]["grant"], "[secret]", "{line}");
    assert_eq!(v["payload"]["body"]["expires_ms"], "5", "{line}");
    // --show-grants shows the token in the typed body too.
    let opts = DumpOptions {
        show_grants: true,
        ..DumpOptions::default()
    };
    let mut dumper = Dumper::new(opts);
    dumper.line(&renew);
    let line = dumper.line(&renewed);
    assert!(
        line.contains(&format!("\"grant\":\"{}\"", hex::encode(TOKEN))),
        "{line}"
    );
    // A gateway reply whose call the dump missed may be the grant renewal.
    let renewed = plain(Kind::Reply, GATEWAY, CLIENT, ok_reply(TOKEN.to_vec()));
    let line = Dumper::new(DumpOptions::default()).line(&renewed);
    assert!(!line.contains(&hex::encode(TOKEN)), "{line}");
    // An error reply holds no grant, so it prints even with no call seen.
    let bad = Reply {
        result: Some(ReplyResult::Error(ServiceError {
            code: "h7/gateway_bad_request".into(),
            message: "the gateway has no call nope".into(),
            ..Default::default()
        })),
        taint: 0,
    };
    let bad = plain(Kind::Reply, GATEWAY, CLIENT, bad.encode_to_vec());
    let line = Dumper::new(DumpOptions::default()).line(&bad);
    assert!(line.contains("h7/gateway_bad_request"), "{line}");
    assert!(!line.contains("hidden: grant"), "{line}");
}

#[test]
fn a_hidden_token_matches_the_kernels_fingerprint() {
    let debug = format!("{:?}", Grant::Token(Bytes::from_static(TOKEN)));
    assert_eq!(debug, format!("Token({})", hidden_token(TOKEN)));
    assert!(hidden_token(TOKEN).starts_with(&format!("{} bytes, blake3 ", TOKEN.len())));
}

#[test]
fn events_and_remote_calls_are_framed() {
    let ev = Event {
        name: Some(Name::Event("changed".into())),
        body: Vec::new(),
    };
    let env = plain(
        Kind::Event,
        "h7://o/n/svc/files",
        CLIENT,
        ev.encode_to_vec(),
    );
    let line = Dumper::new(DumpOptions::default()).line(&env);
    assert!(
        line.contains("\"payload\":{\"frame\":\"h7.svc.common.Event\",\"target\":\"changed\""),
        "{line}"
    );
    let remote = Call {
        target: Some(Target::Remote("files.read".into())),
        args: Vec::new(),
    };
    let env = plain(Kind::Call, CLIENT, GATEWAY, remote.encode_to_vec());
    let line = Dumper::new(DumpOptions::default()).line(&env);
    assert!(
        line.contains("\"payload\":{\"frame\":\"h7.svc.common.Call\",\"target\":\"files.read\""),
        "{line}"
    );
}

#[test]
fn the_oldest_call_is_forgotten_past_calls_kept() {
    let run_args = RunRequest {
        line: "/version".into(),
        thread: None,
        client: None,
        caller: None,
    }
    .encode_to_vec();
    let ok = RunReply {
        text: "H7 0.6.0".into(),
        action: 1,
        reply: None,
    }
    .encode_to_vec();
    let mut dumper = Dumper::new(DumpOptions::default());
    let calls: Vec<Envelope> = (0..=CALLS_KEPT)
        .map(|_| call("run", "h7://o/n/svc/commands", run_args.clone()))
        .collect();
    for c in &calls {
        dumper.line(c);
    }
    let reply = |cause: &Envelope| {
        plain(
            Kind::Reply,
            "h7://o/n/svc/commands",
            CLIENT,
            ok_reply(ok.clone()),
        )
        .caused_by(cause.id)
    };
    let first = dumper.line(&reply(&calls[0]));
    assert!(first.contains("\"body\":null"), "{first}");
    let last = dumper.line(&reply(&calls[CALLS_KEPT]));
    assert!(last.contains("\"text\":\"H7 0.6.0\""), "{last}");
    // A reply forgets its call: a second reply to it is untyped.
    let again = dumper.line(&reply(&calls[CALLS_KEPT]));
    assert!(again.contains("\"body\":null"), "{again}");
}

#[test]
fn wire_failures_keep_the_wires_code() {
    let run = call("list", "h7://o/n/svc/commands", Vec::new());
    let opts = DumpOptions {
        max_frame: 4,
        ..DumpOptions::default()
    };
    let e = dump(frames(&[run]).as_slice(), Vec::new(), opts).unwrap_err();
    let e = dump_error(e);
    assert_eq!(e.code(), "h7/wire_frame_too_large");
    assert!(
        e.next_step().unwrap().contains("blob"),
        "{:?}",
        e.next_step()
    );
}

#[test]
fn an_unreadable_capture_is_an_io_error_not_usage() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.bin");
    let e = h7_server::run(Command::WireDump {
        opts: DumpOptions::default(),
        input: Some(missing),
    })
    .unwrap_err();
    assert_eq!(e.code(), "h7/wire_io");
    assert!(e.to_string().contains("missing.bin"), "{e}");
}

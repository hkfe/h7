#![allow(clippy::expect_used, clippy::unwrap_used)]

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant, Kind};
use h7_server_06::args::{Command, parse};
use h7_server_06::wiredump::{DumpOptions, Dumper, dump, hidden_token};
use h7_services_api::pb::commands::{RunReply, RunRequest};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply::Result as ReplyResult};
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
        }
        .encode_to_vec(),
    );
    let ok = RunReply {
        text: "H7 0.6.0".into(),
        action: 1,
    };
    let reply = Envelope::new(
        Kind::Reply,
        a("h7://o/n/svc/commands"),
        a("h7://o/n/client/tui-1"),
        Bytes::from(
            Reply {
                result: Some(ReplyResult::Ok(ok.encode_to_vec())),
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

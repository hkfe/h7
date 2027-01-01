#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Contract spec 5.3: the caller table and the stamping of a window's
//! `commands.run`, `plugin.command`, `plugin.key`, `plugin.ui_event`,
//! `plugin.ask_page` and `plugin.complete`.

use std::collections::HashSet;

use h7_gateway::callers::{CAP, Callers, Owner, stamp};
use h7_gateway::codec::{encode, pb};
use h7_kernel::{Address, Envelope, Kind};
use prost::Message;

use pb::common as c;
use pb::intents::{Caller, CallerKind};

const CLIENT: &str = "h7://you/laptop/client/tui-1";
const COMMANDS: &str = "h7://you/laptop/svc/commands";
const PLUGIN: &str = "h7://you/laptop/plugin/manager";
const T1: &str = "h7://you/laptop/thread/1";

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

/// What a client would put in `caller` to pass as another window.
fn forged() -> Option<Caller> {
    Some(Caller {
        kind: CallerKind::Server as i32,
        client: Some("h7://you/laptop/client/other".into()),
        thread: Some("h7://you/laptop/thread/9".into()),
        token: "guessed".into(),
    })
}

fn call_env(from: &str, to: &str, method: &str, args: Vec<u8>) -> Envelope {
    let call = c::Call {
        target: Some(c::call::Target::Method(method.into())),
        args,
    };
    Envelope::new(Kind::Call, a(from), a(to), encode(&call))
}

fn args_of(env: &Envelope) -> Vec<u8> {
    c::Call::decode(env.payload.as_ref()).unwrap().args
}

/// Reads the caller back from a call's args.
type Read = fn(&[u8]) -> Option<Caller>;

/// The stamped calls, each with a forged caller and the thread T1:
/// (to, method, args, how to read the caller back, its kind).
fn stamped() -> Vec<(&'static str, &'static str, Vec<u8>, Read, CallerKind)> {
    vec![
        (
            COMMANDS,
            "run",
            pb::commands::RunRequest {
                line: "/manager".into(),
                thread: Some(T1.into()),
                caller: forged(),
                ..Default::default()
            }
            .encode_to_vec(),
            (|b: &[u8]| pb::commands::RunRequest::decode(b).unwrap().caller) as Read,
            CallerKind::Window,
        ),
        (
            PLUGIN,
            "command",
            pb::plugin::CommandRequest {
                name: "manager".into(),
                thread: Some(T1.into()),
                caller: forged(),
                ..Default::default()
            }
            .encode_to_vec(),
            (|b: &[u8]| pb::plugin::CommandRequest::decode(b).unwrap().caller) as Read,
            CallerKind::Window,
        ),
        (
            PLUGIN,
            "key",
            pb::plugin::KeyRequest {
                action: "open".into(),
                thread: Some(T1.into()),
                caller: forged(),
                ..Default::default()
            }
            .encode_to_vec(),
            (|b: &[u8]| pb::plugin::KeyRequest::decode(b).unwrap().caller) as Read,
            CallerKind::Key,
        ),
        (
            PLUGIN,
            "ui_event",
            pb::plugin::UiEventRequest {
                mount: "panel.main".into(),
                path: "ok".into(),
                kind: "press".into(),
                thread: Some(T1.into()),
                caller: forged(),
                ..Default::default()
            }
            .encode_to_vec(),
            (|b: &[u8]| pb::plugin::UiEventRequest::decode(b).unwrap().caller) as Read,
            CallerKind::Window,
        ),
        (
            PLUGIN,
            "ask_page",
            pb::plugin::AskPageRequest {
                prompt: format!("{PLUGIN}/prompt/ask-1"),
                query: "fix".into(),
                page: 1,
                thread: Some(T1.into()),
                caller: forged(),
            }
            .encode_to_vec(),
            (|b: &[u8]| pb::plugin::AskPageRequest::decode(b).unwrap().caller) as Read,
            CallerKind::Window,
        ),
        (
            PLUGIN,
            "complete",
            pb::plugin::CompleteRequest {
                name: "review".into(),
                arg: "target".into(),
                partial: "ma".into(),
                thread: Some(T1.into()),
                caller: forged(),
            }
            .encode_to_vec(),
            (|b: &[u8]| pb::plugin::CompleteRequest::decode(b).unwrap().caller) as Read,
            CallerKind::Window,
        ),
    ]
}

#[test]
fn a_token_is_128_random_bits_in_base64url() {
    let t = Callers::new();
    let mut seen = HashSet::new();
    for _ in 0..100 {
        let tok = t.mint(1, &a(CLIENT)).unwrap();
        assert_eq!(tok.len(), 22, "{tok}");
        assert!(
            tok.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "{tok}"
        );
        assert!(seen.insert(tok), "tokens are unique");
    }
}

#[test]
fn a_token_maps_to_exactly_one_session() {
    let t = Callers::new();
    let other = a("h7://you/laptop/client/desk-1");
    let one = t.mint(1, &a(CLIENT)).unwrap();
    let two = t.mint(2, &other).unwrap();
    assert_ne!(one, two);
    assert_eq!(
        t.resolve(&one),
        Some(Owner {
            session: 1,
            client: a(CLIENT)
        })
    );
    assert_eq!(
        t.resolve(&two),
        Some(Owner {
            session: 2,
            client: other
        })
    );
    assert_eq!(t.resolve("guessed"), None);
}

#[test]
fn tokens_die_with_their_session() {
    let t = Callers::new();
    let one = t.mint(1, &a(CLIENT)).unwrap();
    let two = t.mint(2, &a(CLIENT)).unwrap();
    t.end(1);
    assert_eq!(t.resolve(&one), None);
    assert_eq!(t.live(1), 0);
    assert_eq!(
        t.resolve(&two).map(|o| o.session),
        Some(2),
        "a newer session of the same window keeps its own"
    );
}

#[test]
fn the_cap_drops_the_oldest() {
    let t = Callers::new();
    let first = t.mint(1, &a(CLIENT)).unwrap();
    let second = t.mint(1, &a(CLIENT)).unwrap();
    let mut last = String::new();
    for _ in 0..CAP - 1 {
        last = t.mint(1, &a(CLIENT)).unwrap();
    }
    assert_eq!(t.live(1), CAP);
    assert_eq!(t.resolve(&first), None, "the oldest went");
    assert!(t.resolve(&second).is_some());
    assert!(t.resolve(&last).is_some());
}

#[test]
fn a_client_sent_caller_is_replaced_on_each_stamped_call() {
    let t = Callers::new();
    for (to, method, args, read, kind) in stamped() {
        let env = stamp(&t, Some(7), call_env(CLIENT, to, method, args));
        let caller = read(&args_of(&env)).expect(method);
        assert_eq!(caller.kind, kind as i32, "{method}");
        assert_eq!(caller.client.as_deref(), Some(CLIENT), "{method}");
        assert_eq!(caller.thread.as_deref(), Some(T1), "{method}");
        assert_ne!(caller.token, "guessed", "{method}");
        assert_eq!(
            t.resolve(&caller.token),
            Some(Owner {
                session: 7,
                client: a(CLIENT)
            }),
            "{method}"
        );
    }
    assert_eq!(t.live(7), stamped().len(), "one token per call");
}

#[test]
fn with_no_session_the_caller_is_cleared() {
    let t = Callers::new();
    for (to, method, args, read, _) in stamped() {
        let env = stamp(&t, None, call_env(CLIENT, to, method, args));
        assert_eq!(read(&args_of(&env)), None, "{method}");
    }
}

#[test]
fn a_sender_that_is_not_a_client_gets_no_caller() {
    let t = Callers::new();
    for (to, method, args, read, _) in stamped() {
        let env = stamp(
            &t,
            Some(7),
            call_env("h7://you/laptop/plugin/other", to, method, args),
        );
        assert_eq!(read(&args_of(&env)), None, "{method}");
    }
    assert_eq!(t.live(7), 0);
}

#[test]
fn a_thread_that_is_not_an_address_is_left_out() {
    let t = Callers::new();
    let args = pb::commands::RunRequest {
        line: "/help".into(),
        thread: Some("not an address".into()),
        ..Default::default()
    }
    .encode_to_vec();
    let env = stamp(&t, Some(1), call_env(CLIENT, COMMANDS, "run", args));
    let r = pb::commands::RunRequest::decode(args_of(&env).as_slice()).unwrap();
    let caller = r.caller.unwrap();
    assert_eq!(caller.thread, None);
    assert_eq!(
        r.thread.as_deref(),
        Some("not an address"),
        "the arg itself stays"
    );
}

#[test]
fn other_calls_go_on_as_they_came() {
    let t = Callers::new();
    let body = pb::plugin::CommandRequest {
        name: "x".into(),
        caller: forged(),
        ..Default::default()
    }
    .encode_to_vec();
    for (to, method) in [
        // Another method of the plugin service.
        (PLUGIN, "invoke"),
        // `run` at an address that is not the commands service.
        ("h7://you/laptop/svc/threads", "run"),
        ("h7://you/laptop/thread/1", "command"),
    ] {
        let env = call_env(CLIENT, to, method, body.clone());
        let before = env.payload.clone();
        assert_eq!(stamp(&t, Some(1), env).payload, before, "{to} {method}");
    }
    let open = Envelope::new(
        Kind::StreamOpen,
        a(CLIENT),
        a(COMMANDS),
        call_env(CLIENT, COMMANDS, "run", body).payload,
    );
    let before = open.payload.clone();
    assert_eq!(stamp(&t, Some(1), open).payload, before, "only calls");
    assert_eq!(t.live(1), 0);
}

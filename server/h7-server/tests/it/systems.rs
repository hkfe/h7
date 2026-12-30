#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use h7_errors::codes;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::{Address, Body, Envelope, Kind, Letter};
use h7_server::systems::commands::COMMANDS_CLASSIFY;
use h7_server::systems::{
    ChainClassify, Route, SchemaClassify, Tee, UNKNOWN_TOOL, UNREADABLE_TOOL, is_unknown, unknown,
};
use h7_services_api::pb::common::{Call, call::Target};
use h7_warden::{Action, Classify, Paths};
use prost::Message;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn letter(kind: Kind, to: &str, target: Target) -> Letter {
    let body = Call {
        target: Some(target),
        args: Vec::new(),
    };
    Envelope::new(
        kind,
        a("h7://o/n/client/t"),
        a(to),
        Body::wire(Bytes::from(body.encode_to_vec())),
    )
}

fn call(to: &str, method: &str) -> Letter {
    letter(Kind::Call, to, Target::Method(method.into()))
}

fn is_refused(action: &Action) -> bool {
    matches!(action, Action::Tool { name, paths: Paths::Unknown, .. } if name == UNREADABLE_TOOL)
}

struct Fixed(Action);
impl Classify<Body> for Fixed {
    fn action(&self, _env: &Letter) -> Action {
        self.0.clone()
    }
}

#[test]
fn commands_calls_need_their_schema_tool() {
    let c = COMMANDS_CLASSIFY;
    let Action::Tool { name, paths, web } = c.action(&call("h7://o/n/svc/commands", "run")) else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:run");
    assert!(matches!(paths, Paths::None) && !web);
    // Its own address with an unknown method: refused, not passed on.
    assert!(is_refused(
        &c.action(&call("h7://o/n/svc/commands", "explode"))
    ));
    // Not its address: the fall-through sentinel.
    assert!(is_unknown(&c.action(&call("h7://o/n/svc/files", "read"))));
}

#[test]
fn a_subscription_to_a_schema_service_needs_its_subscribe_tool() {
    use h7_server::systems::plugins::PLUGINS_CLASSIFY;
    let open = letter(
        Kind::StreamOpen,
        "h7://o/n/svc/plugins",
        Target::Method("subscribe".into()),
    );
    let Action::Tool { name, paths, web } = PLUGINS_CLASSIFY.action(&open) else {
        panic!("not a tool")
    };
    assert_eq!(name, "plugins:subscribe");
    assert!(matches!(paths, Paths::None) && !web);
    // Only as a stream open: a plain call to subscribe is no method.
    assert!(is_refused(
        &PLUGINS_CLASSIFY.action(&call("h7://o/n/svc/plugins", "subscribe"))
    ));
}

#[test]
fn schema_routes_by_kind_and_never_judges_a_call_with_paths() {
    static ROUTES: &[Route] = &[Route::Kind("client", "commands")];
    let by_kind = SchemaClassify::new(ROUTES);
    let Action::Tool { name, .. } = by_kind.action(&call("h7://o/n/client/tui", "list")) else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:list");
    // files.read asks for workspace access: only a classifier that computes paths may judge it.
    // With the files schema merged it is its tool with unlistable paths, without it refused;
    // either way never "no paths", and never passed on down a chain.
    static FILES: &[Route] = &[Route::Svc("files")];
    let read = SchemaClassify::new(FILES).action(&call("h7://o/n/svc/files", "read"));
    assert!(!is_unknown(&read), "{read:?}");
    assert!(
        matches!(
            read,
            Action::Tool {
                paths: Paths::Unknown,
                ..
            }
        ),
        "{read:?}"
    );
}

#[test]
fn a_kind_route_reads_the_first_pair_not_the_last() {
    static ROUTES: &[Route] = &[Route::Kind("client", "commands")];
    let by_kind = SchemaClassify::new(ROUTES);
    let Action::Tool { name, .. } = by_kind.action(&call("h7://o/n/client/tui/view/main", "list"))
    else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:list");
    // svc/commands nested under another pair, or with pairs below it, is not the commands
    // service, but it is the commands classifier's to refuse.
    for to in [
        "h7://o/n/thread/1/svc/commands",
        "h7://o/n/svc/commands/x/y",
    ] {
        assert!(
            is_refused(&COMMANDS_CLASSIFY.action(&call(to, "list"))),
            "{to}"
        );
    }
}

#[test]
fn the_chain_takes_the_first_that_knows() {
    let chain = ChainClassify::new(vec![
        Arc::new(Fixed(unknown())),
        Arc::new(COMMANDS_CLASSIFY),
        Arc::new(Fixed(Action::Call)),
    ]);
    let Action::Tool { name, .. } = chain.action(&call("h7://o/n/svc/commands", "list")) else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:list");
    assert!(matches!(
        chain.action(&call("h7://o/n/svc/files", "read")),
        Action::Call
    ));
    let none = ChainClassify::new(vec![Arc::new(Fixed(unknown()))]);
    let Action::Tool { name, .. } = none.action(&call("h7://o/n/svc/x", "y")) else {
        panic!("not a tool")
    };
    assert_eq!(name, UNKNOWN_TOOL);
}

#[test]
fn the_chain_stops_at_the_classifier_that_owns_the_address() {
    // A later classifier that would admit anything must never see what commands owns.
    let chain = ChainClassify::new(vec![
        Arc::new(COMMANDS_CLASSIFY),
        Arc::new(Fixed(Action::Call)),
    ]);
    let owned = [
        call("h7://o/n/svc/commands", "explode"),
        call("h7://o/n/thread/1/svc/commands", "list"),
        call("h7://o/n/svc/commands/x/y", "list"),
        letter(
            Kind::Call,
            "h7://o/n/svc/commands",
            Target::Remote("list".into()),
        ),
        letter(
            Kind::Reply,
            "h7://o/n/svc/commands",
            Target::Method("run".into()),
        ),
        letter(
            Kind::Event,
            "h7://o/n/svc/commands",
            Target::Method("run".into()),
        ),
        Envelope::new(
            Kind::Call,
            a("h7://o/n/client/t"),
            a("h7://o/n/svc/commands"),
            Body::wire(Bytes::from_static(&[0xff, 0xff, 0xff])),
        ),
    ];
    for env in &owned {
        let got = chain.action(env);
        assert!(is_refused(&got), "{:?} {:?}: {got:?}", env.kind, env.to);
    }
    // A stream open is classified like a call.
    let Action::Tool { name, .. } = chain.action(&letter(
        Kind::StreamOpen,
        "h7://o/n/svc/commands",
        Target::Method("list".into()),
    )) else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:list");
    // What it does not own still reaches the next one.
    assert!(matches!(
        chain.action(&call("h7://o/n/svc/files", "read")),
        Action::Call
    ));
}

#[derive(Default)]
struct Count(Mutex<usize>);
impl NoticeSink for Count {
    fn notice(&self, _n: Notice) {
        *self.0.lock().unwrap() += 1;
    }
}

#[test]
fn a_tee_tells_both() {
    let (x, y) = (Arc::new(Count::default()), Arc::new(Count::default()));
    let tee = Tee(x.clone(), y.clone());
    tee.notice(Notice::kernel(
        codes::ACTOR_FAILED,
        a("h7://o/n/svc/x"),
        "detail",
    ));
    assert_eq!((*x.0.lock().unwrap(), *y.0.lock().unwrap()), (1, 1));
}

#[test]
fn every_build_wires_the_commands_system_first() {
    let home = tempfile::tempdir().unwrap();
    let booted = h7_server::boot::boot(home.path(), false).unwrap();
    let names: Vec<&str> = h7_server::systems::all(&booted)
        .iter()
        .map(|s| s.name())
        .collect();
    assert_eq!(names.first(), Some(&"commands"));
    assert!(
        !home.path().join("node.toml").exists(),
        "all() must not write into the home"
    );
}

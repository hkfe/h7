#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use h7_kernel::notice::{Notice, NoticeSink, codes};
use h7_kernel::{Address, Body, Envelope, Kind, Letter};
use h7_server_06::systems::commands::COMMANDS_CLASSIFY;
use h7_server_06::systems::{
    ChainClassify, Route, SchemaClassify, Tee, UNKNOWN_TOOL, is_unknown, unknown,
};
use h7_services_api::pb::common::{Call, call::Target};
use h7_warden::{Action, Classify, Paths};
use prost::Message;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn call(to: &str, method: &str) -> Letter {
    let body = Call {
        target: Some(Target::Method(method.into())),
        args: Vec::new(),
    };
    Envelope::new(
        Kind::Call,
        a("h7://o/n/client/t"),
        a(to),
        Body::wire(Bytes::from(body.encode_to_vec())),
    )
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
    assert!(is_unknown(
        &c.action(&call("h7://o/n/svc/commands", "explode"))
    ));
    assert!(is_unknown(&c.action(&call("h7://o/n/svc/files", "read"))));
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
    static FILES: &[Route] = &[Route::Svc("files")];
    assert!(is_unknown(
        &SchemaClassify::new(FILES).action(&call("h7://o/n/svc/files", "read"))
    ));
}

#[test]
fn a_kind_route_reads_the_first_pair_not_the_last() {
    static ROUTES: &[Route] = &[Route::Kind("client", "commands")];
    let by_kind = SchemaClassify::new(ROUTES);
    let Action::Tool { name, .. } =
        by_kind.action(&call("h7://o/n/client/tui/view/main", "list"))
    else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:list");
    // svc/commands nested under another pair is not the commands service.
    assert!(is_unknown(
        &COMMANDS_CLASSIFY.action(&call("h7://o/n/thread/1/svc/commands", "list"))
    ));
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
    let booted = h7_server_06::boot::boot(home.path(), false).unwrap();
    let names: Vec<&str> = h7_server_06::systems::all(&booted)
        .iter()
        .map(|s| s.name())
        .collect();
    assert_eq!(names.first(), Some(&"commands"));
    assert!(
        !home.path().join("node.toml").exists(),
        "all() must not write into the home"
    );
}

#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_kernel::{Address, Body, Envelope, Kind};
use h7_services_api::{pb, rt};
use h7_services_host::{CallCtx, HostClassify, Hosted, UNKNOWN_TOOL};
use h7_warden::{Action, Classify, PathAccess, Paths};
use prost::Message;

struct PathsOfFiles;
impl Hosted for PathsOfFiles {
    fn key(&self) -> &'static str {
        "files"
    }
    fn dispatch<'a>(
        &'a self,
        _: &'a CallCtx,
        m: &str,
        _: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        Err(rt::ServiceError::unknown_method("files", m))
    }
    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        match method {
            "read" => pb::files::ReadRequest::decode(args)
                .map(|r| Paths::Listed(vec![PathAccess::read(r.path)]))
                .unwrap_or(Paths::Unknown),
            _ => Paths::Unknown,
        }
    }
}

fn call(to: &str, method: &str, args: Vec<u8>) -> Envelope<Body> {
    let c = pb::common::Call {
        target: Some(pb::common::call::Target::Method(method.into())),
        args,
    };
    Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/c1".parse().unwrap(),
        to.parse().unwrap(),
        Body::wire(c.encode_to_vec()),
    )
}

#[test]
fn a_file_call_lists_its_paths() {
    let c = HostClassify::new().with(Arc::new(PathsOfFiles));
    let args = pb::files::ReadRequest {
        path: "src/a.rs".into(),
        max_bytes: None,
    }
    .encode_to_vec();
    match c.action(&call("h7://you/laptop/svc/files", "read", args)) {
        Action::Tool {
            name,
            paths: Paths::Listed(list),
            web,
        } => {
            assert_eq!(name, "files:read");
            assert_eq!(list.len(), 1);
            assert!(!list[0].write);
            assert!(!web);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_local_call_value_is_read_too() {
    let c = HostClassify::new();
    let value = pb::common::Call {
        target: Some(pb::common::call::Target::Method("list".into())),
        args: vec![],
    };
    let env = Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/c1".parse().unwrap(),
        "h7://you/laptop/svc/threads".parse().unwrap(),
        Body::local(value),
    );
    assert!(
        matches!(c.action(&env), Action::Tool { ref name, paths: Paths::None, .. } if name == "threads:read")
    );
}

#[test]
fn threads_are_classified_by_kind_and_spawns_are_spawns() {
    let c = HostClassify::new();
    assert!(
        matches!(c.action(&call("h7://you/laptop/thread/42", "send", vec![])), Action::Tool { ref name, .. } if name == "thread:send")
    );
    assert!(
        matches!(c.action(&call("h7://you/laptop/thread/42/agent/7", "interrupt", vec![])), Action::Tool { ref name, .. } if name == "thread:control")
    );
    assert!(matches!(
        c.action(&call("h7://you/laptop/thread/42", "spawn_agent", vec![])),
        Action::Spawn
    ));
    let addr: Address = "h7://you/laptop/svc/storage/store/notes".parse().unwrap();
    assert_eq!(c.service_key(&addr).as_deref(), Some("storage"));
}

#[test]
fn what_cannot_be_read_is_the_most_restrictive_action() {
    let c = HostClassify::new();
    let garbage = Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/c1".parse().unwrap(),
        "h7://you/laptop/svc/files".parse().unwrap(),
        Body::wire(vec![0xff, 0xff, 0xff]),
    );
    assert!(
        matches!(c.action(&garbage), Action::Tool { ref name, paths: Paths::Unknown, .. } if name == UNKNOWN_TOOL)
    );
    assert!(
        matches!(c.action(&call("h7://you/laptop/mystery/1", "x", vec![])), Action::Tool { ref name, paths: Paths::Unknown, .. } if name == UNKNOWN_TOOL)
    );
    assert!(
        matches!(c.action(&call("h7://you/laptop/svc/files", "nope", vec![])), Action::Tool { ref name, paths: Paths::None, .. } if name == "files:nope")
    );
}

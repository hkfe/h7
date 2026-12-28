#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;

use bytes::Bytes;
use h7_identity::{KeyKind, Keyring};
use h7_kernel::notice::TracingNotices;
use h7_kernel::{AddrPattern, Address, Body, Envelope, Kind, Letter, SendError};
use h7_server_06::boot::boot;
use h7_server_06::error::ServerError;
use h7_server_06::node::{Core, NAME_FILE, NodeName, Parts, PartsCtx};
use h7_warden::{Action, Classify};

fn no_parts(_: &PartsCtx<'_>, _: &mut Parts) -> Result<(), ServerError> {
    Ok(())
}

struct AllCalls;
impl Classify<Body> for AllCalls {
    fn action(&self, _env: &Letter) -> Action {
        Action::Call
    }
}

#[test]
fn names_are_sanitized() {
    assert_eq!(
        NodeName::from_env(Some("Ada Lovelace"), Some("DESKTOP-01")),
        NodeName {
            owner: "ada-lovelace".into(),
            node: "desktop-01".into()
        }
    );
    assert_eq!(
        NodeName::from_env(None, Some("")),
        NodeName {
            owner: "me".into(),
            node: "this".into()
        }
    );
    assert_eq!(
        NodeName::from_env(Some("ünï"), Some("a/b")),
        NodeName {
            owner: "n".into(),
            node: "a-b".into()
        }
    );
    // Names are key file names too: no dots, at most 64 bytes, no devices.
    let long = "x".repeat(70);
    let name = NodeName::from_env(Some("CON"), Some(&format!("box.local.{long}")));
    assert_eq!(name.owner, "con-me");
    assert_eq!(name.node.len(), 64);
    assert!(name.node.starts_with("box-local-x"), "{}", name.node);
}

#[test]
fn the_name_is_fixed_at_first_start() {
    let home = tempfile::tempdir().unwrap();
    let first = NodeName::load_or_create(home.path()).unwrap();
    std::fs::write(
        home.path().join(NAME_FILE),
        "owner = \"kept\"\nnode = \"box\"\n",
    )
    .unwrap();
    assert_eq!(
        NodeName::load_or_create(home.path()).unwrap(),
        NodeName {
            owner: "kept".into(),
            node: "box".into()
        }
    );
    assert!(first.address().is_ok());
    // A hand-edited name the sanitizer would not make fails on node.toml.
    std::fs::write(
        home.path().join(NAME_FILE),
        "owner = \"Kept Owner\"\nnode = \"box\"\n",
    )
    .unwrap();
    let err = NodeName::load_or_create(home.path()).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_start");
    assert!(err.to_string().contains("node.toml"), "{err}");
}

#[tokio::test]
async fn the_core_opens_once_per_home() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let core = Core::open(&booted, no_parts).unwrap();
    assert_eq!(core.node, core.name.address().unwrap());
    assert!(home.path().join("identity").is_dir());
    let again = Core::open(&booted, no_parts);
    let err = again.err().expect("a second core in one home must fail");
    assert!(
        h7_errors::Coded::code(&err)
            .as_str()
            .starts_with("h7/store"),
        "{err}"
    );
    drop(core);
}

#[tokio::test]
async fn the_lock_comes_before_any_file_and_parts_see_the_open_store() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    // parts runs with the store open and node.toml written; its error fails
    // open and frees the lock.
    let failed = Core::open(&booted, |at, _| {
        assert!(at.home.join(NAME_FILE).is_file());
        Err(ServerError::start(
            "a test part",
            std::io::Error::other("no"),
        ))
    });
    assert!(failed.is_err());
    let core = Core::open(&booted, no_parts).unwrap();
    // A second server in the same home fails on the lock before it writes
    // anything.
    let other = tempfile::tempdir().unwrap();
    let mut second = boot(other.path(), false).unwrap();
    second.home = home.path().to_path_buf();
    std::fs::remove_file(home.path().join(NAME_FILE)).unwrap();
    assert!(Core::open(&second, no_parts).is_err());
    assert!(
        !home.path().join(NAME_FILE).exists(),
        "node.toml was written without the lock"
    );
    drop(core);
}

#[tokio::test]
async fn a_replaced_node_key_replaces_its_keyring_entry() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let core = Core::open(&booted, no_parts).unwrap();
    let old = core.key.public();
    let key_dir = home.path().join("identity").join("node");
    drop(core);
    for entry in std::fs::read_dir(&key_dir).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    let core = Core::open(&booted, no_parts).unwrap();
    assert_ne!(core.key.public(), old);
    let ring = Keyring::open(home.path()).unwrap();
    let nodes: Vec<_> = ring.of_kind(KeyKind::Node).collect();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].key, core.key.public());
}

#[tokio::test]
async fn the_kernels_gate_is_the_warden() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let core = Core::open(&booted, no_parts).unwrap();
    let cfg = core.kernel_config(Arc::new(AllCalls), Arc::new(TracingNotices), 64);
    let kernel = h7_kernel::Kernel::start(cfg).unwrap();
    let to = core.node.child("svc", "x").unwrap();
    kernel.register(
        AddrPattern::exact(&to),
        Arc::new(|_: &Address| -> Box<dyn h7_kernel::Behaviour> {
            unreachable!("refused letters never start an actor")
        }),
    );
    let letter = Envelope::new(
        Kind::Call,
        core.node.child("client", "c").unwrap(),
        to,
        Body::wire(Bytes::new()),
    );
    match kernel.router().send(letter) {
        Err(SendError::Refused { code, .. }) => assert!(code.starts_with("h7/grant"), "{code}"),
        other => panic!("a call without a grant passed: {other:?}"),
    }
}

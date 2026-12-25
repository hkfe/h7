#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{Address, AddressError};

#[test]
fn round_trips() {
    for s in [
        "h7://you/laptop",
        "h7://you/laptop/thread/42",
        "h7://you/laptop/thread/42/agent/7",
        "h7://you/laptop/plugin/manager",
        "h7://you/laptop/svc/files",
        "h7://you/laptop/client/tui-1",
    ] {
        assert_eq!(s.parse::<Address>().unwrap().to_string(), s);
    }
}

#[test]
fn rejects_bad() {
    let cases = [
        ("http://you/laptop/thread/1", AddressError::Scheme),
        ("h7://you", AddressError::MissingNode),
        ("h7://you/laptop/thread", AddressError::OddPath),
        ("h7://you//thread/1", AddressError::Segment(String::new())),
        ("h7://you/laptop/", AddressError::Segment(String::new())),
        (
            "h7:///laptop/thread/1",
            AddressError::Segment(String::new()),
        ),
        (
            "h7://you/laptop/thread/1/",
            AddressError::Segment(String::new()),
        ),
        (
            "h7://you/laptop/thread/*",
            AddressError::Segment("*".into()),
        ),
        (
            "h7://you/lap top/thread/1",
            AddressError::Segment("lap top".into()),
        ),
        (
            "h7://you/laptop/thread/a@b",
            AddressError::Segment("a@b".into()),
        ),
        ("h7://you/laptop/node/1", AddressError::NodeKind),
        ("h7://you/../thread/1", AddressError::Segment("..".into())),
        ("h7://./laptop/thread/1", AddressError::Segment(".".into())),
        (
            "h7://you/laptop/thread/.",
            AddressError::Segment(".".into()),
        ),
        ("h7://you/laptop/../1", AddressError::Segment("..".into())),
        ("h7://you/laptop/thread/1/node/2", AddressError::NodeKind),
    ];
    for (s, err) in cases {
        assert_eq!(s.parse::<Address>(), Err(err), "{s}");
    }
    let long = format!("h7://you/{}", "n".repeat(129));
    assert!(matches!(
        long.parse::<Address>(),
        Err(AddressError::Segment(_))
    ));
    let max = format!("h7://you/{}", "n".repeat(128));
    assert!(max.parse::<Address>().is_ok());
}

#[test]
fn child_and_parent() {
    let thread = Address::new("you", "laptop")
        .unwrap()
        .child("thread", "42")
        .unwrap();
    let agent = thread.child("agent", "7").unwrap();
    assert_eq!(agent.to_string(), "h7://you/laptop/thread/42/agent/7");
    assert_eq!(agent.parent(), Some(thread.clone()));
    assert_eq!(
        thread.parent(),
        Some(Address::new("you", "laptop").unwrap())
    );
    assert_eq!(Address::new("you", "laptop").unwrap().parent(), None);
    assert_eq!(
        thread.child("agent", "a/b"),
        Err(AddressError::Segment("a/b".into()))
    );
    assert_eq!(
        Address::new("", "laptop"),
        Err(AddressError::Segment(String::new()))
    );
    assert_eq!(thread.child("node", "x"), Err(AddressError::NodeKind));
    assert!(
        thread.child("agent", "node").is_ok(),
        "only the kind is reserved"
    );
}

#[test]
fn accessors() {
    let a: Address = "h7://you/laptop/thread/42/agent/7".parse().unwrap();
    assert_eq!(a.owner(), "you");
    assert_eq!(a.node(), "laptop");
    assert_eq!(a.kind(), Some("agent"));
    assert_eq!(a.id(), Some("7"));
    assert_eq!(a.depth(), 2);
    assert_eq!(
        a.pairs().collect::<Vec<_>>(),
        [("thread", "42"), ("agent", "7")]
    );
    assert_eq!(
        a.segments().collect::<Vec<_>>(),
        ["thread", "42", "agent", "7"]
    );
    assert!(!a.is_node());
    assert_eq!(a.node_address().to_string(), "h7://you/laptop");
    let n = a.node_address();
    assert!(n.is_node());
    assert_eq!(n.kind(), None);
    assert_eq!(n.id(), None);
}

#[test]
fn is_within() {
    let thread: Address = "h7://you/laptop/thread/42".parse().unwrap();
    let agent: Address = "h7://you/laptop/thread/42/agent/7".parse().unwrap();
    let other: Address = "h7://you/laptop/thread/43".parse().unwrap();
    let elsewhere: Address = "h7://you/desktop/thread/42/agent/7".parse().unwrap();
    assert!(agent.is_within(&thread));
    assert!(thread.is_within(&thread));
    assert!(agent.is_within(&thread.node_address()));
    assert!(!thread.is_within(&agent));
    assert!(!agent.is_within(&other));
    assert!(!elsewhere.is_within(&thread));
}

#[test]
fn serde_is_the_address_string() {
    let a: Address = "h7://you/laptop/thread/42".parse().unwrap();
    let json = serde_json::to_string(&a).unwrap();
    assert_eq!(json, r#""h7://you/laptop/thread/42""#);
    assert_eq!(serde_json::from_str::<Address>(&json).unwrap(), a);
    assert!(serde_json::from_str::<Address>(r#""h7://you""#).is_err());
}

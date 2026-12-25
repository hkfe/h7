#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{WorkspaceError, WorkspaceRef};

#[test]
fn round_trips() {
    for s in [
        "ws://you/laptop/h7@42",
        "ws://you/laptop/h7",
        "ws://you/laptop/h7@4a5c0c68f",
    ] {
        assert_eq!(s.parse::<WorkspaceRef>().unwrap().to_string(), s);
    }
}

#[test]
fn parts() {
    let w: WorkspaceRef = "ws://you/laptop/h7@42".parse().unwrap();
    assert_eq!(
        (w.owner(), w.node(), w.name(), w.rev()),
        ("you", "laptop", "h7", Some("42"))
    );
    assert_eq!(w.latest().to_string(), "ws://you/laptop/h7");
    assert_eq!(w.latest().rev(), None);
    assert_eq!(w.at_rev("43").unwrap().to_string(), "ws://you/laptop/h7@43");
    assert_eq!(
        WorkspaceRef::new("you", "laptop", "h7", Some("42")).unwrap(),
        w
    );
}

#[test]
fn rejects_bad() {
    let cases = [
        ("h7://you/laptop/h7", WorkspaceError::Scheme),
        ("ws://you/laptop", WorkspaceError::Shape),
        ("ws://you/laptop/h7/x", WorkspaceError::Shape),
        (
            "ws://you/laptop/h7@",
            WorkspaceError::Segment(String::new()),
        ),
        ("ws://you/laptop/@1", WorkspaceError::Segment(String::new())),
        (
            "ws://you/laptop/h7@1@2",
            WorkspaceError::Segment("1@2".into()),
        ),
        ("ws://you//h7", WorkspaceError::Segment(String::new())),
        ("ws://you/laptop/..", WorkspaceError::Segment("..".into())),
        ("ws://you/laptop/.", WorkspaceError::Segment(".".into())),
        (
            "ws://you/laptop/h7@..",
            WorkspaceError::Segment("..".into()),
        ),
        ("ws://../laptop/h7", WorkspaceError::Segment("..".into())),
    ];
    for (s, err) in cases {
        assert_eq!(s.parse::<WorkspaceRef>(), Err(err), "{s}");
    }
    assert_eq!(
        WorkspaceRef::new("you", "laptop", "h7", Some("a b")),
        Err(WorkspaceError::Segment("a b".into()))
    );
}

#[test]
fn serde_is_the_handle_string() {
    let w: WorkspaceRef = "ws://you/laptop/h7@42".parse().unwrap();
    let json = serde_json::to_string(&w).unwrap();
    assert_eq!(json, r#""ws://you/laptop/h7@42""#);
    assert_eq!(serde_json::from_str::<WorkspaceRef>(&json).unwrap(), w);
}

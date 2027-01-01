#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::Address;
use h7_placement::{Adverts, NodeAdvert, PlaceRequest, Placement, PlacementError, codes, place};

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn home() -> Address {
    Address::new("you", "laptop").unwrap()
}

fn advert(node: &str, at_ms: u64, backends: &[&str]) -> NodeAdvert {
    NodeAdvert {
        node: Address::new("you", node).unwrap(),
        backends: backends.iter().map(|b| b.to_string()).collect(),
        hot: 1,
        warm: 2,
        hot_mb: 300,
        budget_mb: 4000,
        at_ms,
    }
}

fn req(node: Option<&str>, backend: &str) -> PlaceRequest {
    PlaceRequest {
        node: node.map(str::to_owned),
        backend: backend.into(),
    }
}

#[test]
fn no_node_or_the_home_node_places_at_home() {
    let ads = Adverts::new(home(), Adverts::DEFAULT_STALE_MS);
    assert_eq!(
        place(&ads, &req(None, "claude"), 0).unwrap(),
        Placement::Home(home())
    );
    assert_eq!(
        place(&ads, &req(Some("laptop"), "anything"), 0).unwrap(),
        Placement::Home(home())
    );
}

#[test]
fn a_named_node_needs_a_fresh_advert_with_the_backend() {
    let mut ads = Adverts::new(home(), 1_000);
    assert_eq!(
        place(&ads, &req(Some("box"), "claude"), 0),
        Err(PlacementError::UnknownNode { node: "box".into() })
    );
    ads.advertise(advert("box", 10_000, &["codex"])).unwrap();
    assert_eq!(
        place(&ads, &req(Some("box"), "claude"), 10_500),
        Err(PlacementError::NoBackend {
            node: "box".into(),
            backend: "claude".into()
        })
    );
    assert_eq!(
        place(&ads, &req(Some("box"), "codex"), 12_000),
        Err(PlacementError::Stale {
            node: "box".into(),
            age_ms: 2_000
        })
    );
    // Exactly stale_after_ms old still counts as fresh; one ms more is stale.
    assert!(
        place(&ads, &req(Some("box"), "codex"), 11_000).is_ok(),
        "age == stale_after_ms is fresh"
    );
    assert_eq!(
        place(&ads, &req(Some("box"), "codex"), 11_001),
        Err(PlacementError::Stale {
            node: "box".into(),
            age_ms: 1_001
        })
    );
    let got = place(&ads, &req(Some("box"), "codex"), 10_500).unwrap();
    assert_eq!(got, Placement::Remote(Address::new("you", "box").unwrap()));
    assert_eq!(
        got.clone().local(),
        Err(PlacementError::Remote { node: "box".into() }),
        "0.6.0 runs nothing remotely"
    );
    assert_eq!(Placement::Home(home()).local().unwrap(), home());
}

#[test]
fn adverts_keep_the_newest_and_refuse_other_owners() {
    let mut ads = Adverts::new(home(), Adverts::DEFAULT_STALE_MS);
    ads.advertise(advert("box", 20, &["a"])).unwrap();
    ads.advertise(advert("box", 10, &["b"])).unwrap();
    assert_eq!(
        ads.get("box").unwrap().backends,
        vec!["a".to_string()],
        "an older advert is ignored"
    );
    let other = NodeAdvert {
        node: Address::new("them", "box").unwrap(),
        ..advert("box", 30, &[])
    };
    assert_eq!(
        ads.advertise(other),
        Err(PlacementError::Owner {
            want: "you".into(),
            got: "them".into()
        })
    );
    assert_eq!(ads.list().len(), 1);
    let _ = a("h7://you/laptop/thread/1");
}

#[test]
fn adverts_are_capped_and_the_oldest_node_goes_first() {
    let mut ads = Adverts::new(home(), Adverts::DEFAULT_STALE_MS);
    for i in 0..Adverts::MAX_NODES {
        ads.advertise(advert(&format!("n{i}"), 100 + i as u64, &["a"]))
            .unwrap();
    }
    assert_eq!(ads.list().len(), Adverts::MAX_NODES);
    // A new node with an older advert than every known one is dropped.
    ads.advertise(advert("late", 1, &["a"])).unwrap();
    assert!(ads.get("late").is_none());
    assert_eq!(ads.list().len(), Adverts::MAX_NODES);
    // A fresher new node pushes out the oldest (n0).
    ads.advertise(advert("fresh", 10_000, &["a"])).unwrap();
    assert_eq!(ads.list().len(), Adverts::MAX_NODES);
    assert!(ads.get("fresh").is_some());
    assert!(ads.get("n0").is_none(), "the oldest advert was evicted");
    // A known node still updates in place at the cap.
    ads.advertise(advert("n5", 20_000, &["b"])).unwrap();
    assert_eq!(ads.get("n5").unwrap().backends, vec!["b".to_string()]);
    assert_eq!(ads.list().len(), Adverts::MAX_NODES);
}

#[test]
fn codes_are_stable() {
    assert_eq!(
        PlacementError::Remote { node: "x".into() }.code(),
        codes::REMOTE
    );
    assert_eq!(codes::ALL.len(), 6);
    for c in codes::ALL {
        assert!(c.starts_with("h7/placement_"), "{c}");
        assert!(h7_errors::Code::parse(c).is_ok(), "{c} is a valid Code");
    }
    let e = PlacementError::Remote { node: "x".into() };
    assert_eq!(h7_errors::Coded::code(&e), codes::REMOTE);
    let h: h7_errors::H7Error = e.into();
    assert_eq!(
        h.next_step(),
        Some("leave the node out: 0.6.0 runs threads on the home node")
    );
}

#[test]
fn an_account_runs_only_on_the_computer_that_holds_its_login() {
    let mut ads = Adverts::new(home(), 1_000);
    ads.advertise(advert("box", 0, &["claude"])).unwrap();
    let work = "claude.k7fm2q9x";
    for node in [None, Some("laptop")] {
        let got = place(&ads, &req(node, work), 0).unwrap();
        assert_eq!(got, Placement::Home(home()));
    }
    // Not on another computer, although the provider's program is there.
    assert_eq!(
        place(&ads, &req(Some("box"), work), 0),
        Err(PlacementError::NoBackend {
            node: "box".into(),
            backend: work.into()
        })
    );
}

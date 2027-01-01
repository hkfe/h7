#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_config::{Isolation, Level};
use h7_identity::{KeyKind, Keypair, Limits, Tools, TrustedIssuers};
use h7_kernel::Address;
use h7_threads::codes;
use h7_threads::grants::{NodeGrants, check_create, child_limits, mirrored_limits, root_limits};
use h7_threads::msg::ChildAsk;

const NOW: u64 = 1_900_000_000;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn iso() -> Isolation {
    Isolation {
        default: Level::I0,
        swarm_workers: Level::I2,
        max: Level::I3,
    }
}

fn grants() -> NodeGrants {
    let key = Keypair::from_seed(KeyKind::Node, &[7; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(key.public());
    NodeGrants::new(key, issuers).with_clock(|| NOW)
}

fn root() -> Limits {
    Limits {
        token_budget: Some(10_000),
        concurrency: Some(3),
        ..root_limits("you", None, &iso(), NOW).unwrap()
    }
}

#[test]
fn a_root_grant_is_wide_and_lives_thirty_days() {
    let r = root_limits("you", None, &iso(), NOW).unwrap();
    assert_eq!(r.tools, Tools::All);
    assert_eq!(r.isolation, Level::I0);
    assert_eq!(r.expires_at, NOW + 30 * 86_400);
}

#[test]
fn a_child_only_narrows() {
    let parent = root();
    let ask = ChildAsk {
        tools: Some(Tools::only(["Read", "Grep"])),
        token_budget: Some(50_000),
        concurrency: Some(1),
        isolation: Some(Level::I1),
        ..ChildAsk::default()
    };
    let child = child_limits(&parent, &ask, &iso()).unwrap();
    assert_eq!(child.tools, Tools::only(["Read", "Grep"]));
    assert_eq!(
        child.token_budget,
        Some(10_000),
        "never above the parent's budget"
    );
    assert_eq!(child.concurrency, Some(1));
    assert_eq!(child.isolation, Level::I1);
    assert!(child.is_within(&parent));
    let none = child_limits(&parent, &ChildAsk::default(), &iso()).unwrap();
    assert_eq!(none, parent, "no ask: the parent's limits");
}

#[test]
fn a_looser_isolation_is_refused_with_its_code() {
    let parent = Limits {
        isolation: Level::I1,
        ..root()
    };
    let ask = ChildAsk {
        isolation: Some(Level::I0),
        ..ChildAsk::default()
    };
    let err = child_limits(&parent, &ask, &iso()).unwrap_err();
    assert_eq!(err.code(), "h7/isolation_looser");
}

#[test]
fn mirrored_children_spawn_nothing() {
    let m = mirrored_limits(&root());
    assert_eq!(m.concurrency, Some(0));
    assert!(m.is_within(&root()));
}

#[test]
fn a_child_attenuates_its_parents_live_token() {
    let g = grants();
    let parent = g
        .grant_for(&a("h7://you/laptop/thread/1"), &[root()])
        .unwrap();
    assert_eq!(parent.verified.chain.len(), 1);
    let child_l = child_limits(
        &root(),
        &ChildAsk {
            token_budget: Some(100),
            ..ChildAsk::default()
        },
        &iso(),
    )
    .unwrap();
    let child = g
        .grant_for(&a("h7://you/laptop/thread/1/agent/2"), &[root(), child_l])
        .unwrap();
    assert_eq!(child.verified.chain.len(), 2);
    assert_eq!(
        child.verified.chain[0].id, parent.verified.chain[0].id,
        "the tree shares the parent's budget level"
    );
    assert_eq!(child.verified.effective.token_budget, Some(100));
    assert_eq!(
        g.cached(&a("h7://you/laptop/thread/1/agent/2"))
            .unwrap()
            .verified,
        child.verified
    );
    g.forget(&a("h7://you/laptop/thread/1/agent/2"));
    assert!(g.cached(&a("h7://you/laptop/thread/1/agent/2")).is_none());
}

#[test]
fn an_old_chain_is_renewed_at_re_mint() {
    let g = grants();
    let stale = Limits {
        expires_at: 10,
        ..root()
    };
    let got = g
        .grant_for(&a("h7://you/laptop/thread/9"), &[stale])
        .unwrap();
    assert!(got.verified.effective.expires_at > NOW, "renewed past now");
}

#[test]
fn a_chain_that_does_not_fit_the_address_is_refused() {
    let g = grants();
    let err = g
        .grant_for(&a("h7://you/laptop/thread/1/agent/2"), &[root()])
        .unwrap_err();
    assert_eq!(err.code(), codes::THREAD_GRANT_FAILED);
}

#[test]
fn a_swarm_worker_asks_for_the_swarm_level() {
    let worker = child_limits(
        &root(),
        &ChildAsk {
            swarm_worker: true,
            ..ChildAsk::default()
        },
        &iso(),
    )
    .unwrap();
    assert_eq!(
        worker.isolation,
        Level::I2,
        "[isolation] swarm_workers (runs as I1 in 0.6.0)"
    );
    let lax = Isolation {
        swarm_workers: Level::I1,
        ..iso()
    };
    let own = child_limits(
        &root(),
        &ChildAsk {
            swarm_worker: true,
            isolation: Some(Level::I2),
            ..ChildAsk::default()
        },
        &lax,
    )
    .unwrap();
    assert_eq!(
        own.isolation,
        Level::I2,
        "an explicit ask wins when it is stricter"
    );
    let err = child_limits(
        &root(),
        &ChildAsk {
            swarm_worker: true,
            isolation: Some(Level::I3),
            ..ChildAsk::default()
        },
        &iso(),
    )
    .unwrap_err();
    assert_eq!(
        err.code(),
        "h7/isolation_unavailable",
        "I3 is refused in 0.6.0, never weakened"
    );
    assert_eq!(
        child_limits(&root(), &ChildAsk::default(), &iso())
            .unwrap()
            .isolation,
        Level::I0,
        "a plain child keeps its parent's level"
    );
}

fn sender(g: &NodeGrants, who: &str, chain: &[Limits]) -> (Address, h7_identity::VerifiedGrant) {
    let addr = a(who);
    let issued = if chain.len() == 1 && !who.contains("/thread/") {
        g.issue(&addr, &chain[0]).unwrap()
    } else {
        g.grant_for(&addr, chain).unwrap()
    };
    let letter = h7_kernel::Grant::Token(bytes::Bytes::from(issued.token.as_bytes().to_vec()));
    (
        addr,
        g.verify_letter(&letter)
            .expect("the node's own token verifies"),
    )
}

#[test]
fn a_root_create_is_checked_against_the_senders_grant() {
    let g = grants();
    let t = a("h7://you/laptop/thread/1");
    let caller = root();
    let (from, v) = sender(
        &g,
        "h7://you/laptop/system/threads",
        std::slice::from_ref(&caller),
    );
    assert!(check_create(&t, std::slice::from_ref(&caller), false, &from, Some(&v)).is_ok());
    let wider = Limits {
        token_budget: Some(10_000_000),
        ..caller.clone()
    };
    let err = check_create(&t, &[wider], false, &from, Some(&v)).unwrap_err();
    assert_eq!(
        err.code(),
        codes::GRANT_WIDER,
        "a root may not be wider than its sender"
    );
    let err = check_create(&t, &[caller], false, &from, None).unwrap_err();
    assert_eq!(
        err.code(),
        codes::GRANT_WIDER,
        "no verified grant, no thread"
    );
    assert!(g.verify_letter(&h7_kernel::Grant::None).is_none());
}

#[test]
fn a_child_create_must_extend_its_parents_logged_chain() {
    let g = grants();
    let parent = a("h7://you/laptop/thread/1");
    let child = a("h7://you/laptop/thread/1/agent/2");
    let (_, v) = sender(&g, "h7://you/laptop/thread/1", &[root()]);
    let narrow = child_limits(
        &root(),
        &ChildAsk {
            token_budget: Some(100),
            ..ChildAsk::default()
        },
        &iso(),
    )
    .unwrap();
    assert!(check_create(&child, &[root(), narrow.clone()], false, &parent, Some(&v)).is_ok());
    let widening = Limits {
        token_budget: Some(20_000),
        ..root()
    };
    let err = check_create(&child, &[root(), widening], false, &parent, Some(&v)).unwrap_err();
    assert_eq!(
        err.code(),
        codes::GRANT_WIDER,
        "a child level looser than its parent's"
    );
    let forged = Limits {
        token_budget: None,
        concurrency: None,
        ..root()
    };
    let err =
        check_create(&child, &[forged.clone(), forged], false, &parent, Some(&v)).unwrap_err();
    assert_eq!(
        err.code(),
        codes::GRANT_WIDER,
        "a parent chain that is not the parent's grant"
    );
    let stranger = a("h7://you/laptop/thread/9");
    let (_, sv) = sender(&g, "h7://you/laptop/thread/9", &[root()]);
    let err = check_create(&child, &[root(), narrow], false, &stranger, Some(&sv)).unwrap_err();
    assert_eq!(
        err.code(),
        codes::GRANT_WIDER,
        "only the parent creates its child"
    );
}

#[test]
fn a_mirrored_grandchild_may_be_created_by_the_hot_ancestor() {
    let g = grants();
    let top = a("h7://you/laptop/thread/1");
    let deep = a("h7://you/laptop/thread/1/agent/2/agent/3");
    let (_, v) = sender(&g, "h7://you/laptop/thread/1", &[root()]);
    let m = mirrored_limits(&root());
    assert!(
        check_create(
            &deep,
            &[root(), m.clone(), mirrored_limits(&m)],
            true,
            &top,
            Some(&v)
        )
        .is_ok()
    );
    let err = check_create(
        &deep,
        &[root(), m.clone(), mirrored_limits(&m)],
        false,
        &top,
        Some(&v),
    )
    .unwrap_err();
    assert_eq!(
        err.code(),
        codes::GRANT_WIDER,
        "a spawned (not mirrored) child comes from its parent"
    );
}

#[test]
fn a_re_minted_parent_re_mints_its_children() {
    let g = grants();
    let p = a("h7://you/laptop/thread/1");
    let c = a("h7://you/laptop/thread/1/agent/2");
    let child_l = child_limits(
        &root(),
        &ChildAsk {
            token_budget: Some(100),
            ..ChildAsk::default()
        },
        &iso(),
    )
    .unwrap();
    g.grant_for(&c, &[root(), child_l.clone()]).unwrap();
    g.forget(&p);
    let again = g.grant_for(&c, &[root(), child_l]).unwrap();
    assert_eq!(
        again.verified.chain[0].id,
        g.cached(&p).unwrap().verified.chain[0].id,
        "the child descends from the live parent"
    );
}

#[test]
fn a_chain_shorter_than_the_address_is_refused_at_create() {
    let g = grants();
    let parent = a("h7://you/laptop/thread/1");
    let deep = a("h7://you/laptop/thread/1/agent/2/agent/3");
    let (_, v) = sender(&g, "h7://you/laptop/thread/1", &[root()]);
    let err = check_create(&deep, &[root()], true, &parent, Some(&v)).unwrap_err();
    assert_eq!(err.code(), codes::GRANT_WIDER, "one level per address pair");
}

/// Choosing accounts is never a thread's: not a root's, not a child's, and
/// not when the window that starts it may.
#[test]
fn no_thread_holds_the_right_to_choose_accounts() {
    let g = grants();
    let t = a("h7://you/laptop/thread/1");
    let owner = Limits {
        tools: Tools::from_list(["*", "accounts:use"]),
        ..root()
    };
    let (from, v) = sender(
        &g,
        "h7://you/laptop/client/tui",
        std::slice::from_ref(&owner),
    );
    let err = check_create(&t, std::slice::from_ref(&owner), false, &from, Some(&v)).unwrap_err();
    assert_eq!(err.code(), codes::GRANT_WIDER);
    assert!(check_create(&t, &[root()], false, &from, Some(&v)).is_ok());
    assert!(!root().tools.allows("accounts:use"));
    // A child cannot ask for it either.
    let ask = ChildAsk {
        tools: Some(Tools::from_list(["*", "accounts:use"])),
        ..ChildAsk::default()
    };
    let child = child_limits(&root(), &ask, &iso()).unwrap();
    assert!(!child.tools.allows("accounts:use"));
    assert!(!mirrored_limits(&root()).tools.allows("accounts:use"));
}

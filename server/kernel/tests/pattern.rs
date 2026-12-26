#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{AddrPattern, Address, PatternError};

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

/// The subscriber the short forms resolve against.
fn base() -> Address {
    a("h7://you/laptop/client/tui-1")
}

fn rel(s: &str) -> AddrPattern {
    AddrPattern::parse(s, &base()).unwrap()
}

fn abs(s: &str) -> AddrPattern {
    s.parse().unwrap()
}

#[test]
fn relative_patterns_mean_this_owner_and_node() {
    let agent = a("h7://you/laptop/thread/42/agent/7");
    let thread = a("h7://you/laptop/thread/42");
    assert_eq!(
        rel("thread/42/**").to_string(),
        "h7://you/laptop/thread/42/**"
    );
    assert!(rel("thread/42/**").matches(&agent));
    assert!(
        rel("thread/42/**").matches(&thread),
        "** matches zero segments"
    );
    assert!(!rel("thread/43/**").matches(&agent));
    assert!(
        !rel("thread/42/**").matches(&a("h7://you/desktop/thread/42")),
        "thread ids are per node"
    );
    assert!(!rel("thread/42/**").matches(&a("h7://other/laptop/thread/42")));
    assert!(rel("thread/*/agent/7").matches(&agent));
    assert!(rel("thread/*").matches(&thread));
    assert!(!rel("thread/*").matches(&agent), "* is exactly one segment");
    assert!(rel("**").matches(&agent));
    assert!(rel("**").matches(&agent.node_address()));
    assert!(rel("**/agent/*").matches(&agent));
    assert!(rel("**/workflow/*").matches(&a("h7://you/laptop/thread/42/workflow/9")));
    assert!(!rel("**/workflow/*").matches(&agent));
}

#[test]
fn node_scope() {
    let agent = a("h7://you/laptop/thread/42/agent/7");
    assert_eq!(rel("node/laptop/**").to_string(), "h7://you/laptop/**");
    assert!(rel("node/laptop/**").matches(&agent));
    assert!(rel("node/desktop/**").matches(&a("h7://you/desktop/thread/1")));
    assert!(!rel("node/desktop/**").matches(&agent));
    assert!(rel("node/*/thread/42/**").matches(&a("h7://you/desktop/thread/42")));
    assert!(rel("node/*/thread/42/**").matches(&agent));
    assert!(!rel("node/*/thread/42/**").matches(&a("h7://other/desktop/thread/42")));
    assert!(rel("node/laptop").matches(&agent.node_address()));
    assert!(!rel("node/laptop").matches(&agent));
}

#[test]
fn absolute_patterns() {
    let agent = a("h7://you/laptop/thread/42/agent/7");
    assert!(abs("h7://*/laptop/**").matches(&agent));
    assert!(!abs("h7://*/desktop/**").matches(&agent));
    assert!(abs("h7://you/*/thread/42/**").matches(&agent));
    assert!(!abs("h7://me/*/thread/42/**").matches(&agent));
    assert!(abs("h7://*/*/thread/42/**").matches(&a("h7://other/desktop/thread/42")));
    assert!(abs("h7://you/laptop").matches(&agent.node_address()));
    assert!(!abs("h7://you/laptop").matches(&agent));
    assert_eq!(
        AddrPattern::parse("h7://*/laptop/**", &base()).unwrap(),
        abs("h7://*/laptop/**"),
        "absolute ignores the base"
    );
}

#[test]
fn exact_and_subtree() {
    let thread = a("h7://you/laptop/thread/42");
    let agent = thread.child("agent", "7").unwrap();
    assert_eq!(
        AddrPattern::exact(&thread).to_string(),
        "h7://you/laptop/thread/42"
    );
    assert_eq!(
        AddrPattern::subtree(&thread).to_string(),
        "h7://you/laptop/thread/42/**"
    );
    assert!(AddrPattern::exact(&thread).matches(&thread));
    assert!(!AddrPattern::exact(&thread).matches(&agent));
    assert!(AddrPattern::subtree(&thread).matches(&agent));
    assert!(!AddrPattern::subtree(&agent).matches(&thread));
}

#[test]
fn node_literal_with_many_still_parses() {
    // With `**` the kind positions are not fixed, so `node` can be an id.
    let p = abs("h7://you/laptop/**/node");
    assert!(p.matches(&a("h7://you/laptop/host/node")));
    assert!(!p.matches(&a("h7://you/laptop/host/x")));
    assert!(rel("thread/node").matches(&a("h7://you/laptop/thread/node")));
    assert!(rel("**/node/**").matches(&a("h7://you/laptop/host/node/x/1")));
    assert!(rel("thread/*/**/node").matches(&a("h7://you/laptop/thread/1/host/node")));
    // Same parity in one run: both land on ids.
    let both = a("h7://you/laptop/x/node/y/node");
    assert!(abs("h7://*/*/**/node/*/node/**").matches(&both));
    // A `**` between them lets each pick its own parity.
    assert!(abs("h7://*/*/**/node/**/node/**").matches(&both));
}

#[test]
fn display_round_trips() {
    for s in [
        "h7://*/laptop/**",
        "h7://you/laptop",
        "h7://you/*/a/b",
        "h7://*/*/thread/42/**",
        "h7://you/laptop/**/x/*",
    ] {
        assert_eq!(abs(s).to_string(), s);
    }
}

#[test]
fn deep_globs_do_not_backtrack() {
    // Exponential backtracking would hang here; the matcher is O(pattern x depth).
    let pattern = abs(&format!("h7://*/*/{}x/y", "**/a/".repeat(20)));
    let deep = (0..40).fold(a("h7://you/laptop"), |x, i| {
        x.child("a", &i.to_string()).unwrap()
    });
    assert!(!pattern.matches(&deep));
}

#[test]
fn serde_is_the_absolute_string() {
    let p = rel("thread/42/**");
    let json = serde_json::to_string(&p).unwrap();
    assert_eq!(json, r#""h7://you/laptop/thread/42/**""#);
    assert_eq!(serde_json::from_str::<AddrPattern>(&json).unwrap(), p);
}

#[test]
fn rejects_bad() {
    let absolute = [
        ("", PatternError::Empty),
        ("thread/42/**", PatternError::Relative),
        ("h7://you", PatternError::MissingNode),
        ("h7://**/laptop/**", PatternError::ManyInHead),
        ("h7://you/**", PatternError::ManyInHead),
        ("h7://you/laptop/", PatternError::Segment(String::new())),
        ("h7://you/laptop/thread", PatternError::OddPath),
        (
            "h7://you/laptop/thread/4*",
            PatternError::Segment("4*".into()),
        ),
        ("h7://you/laptop/***", PatternError::Segment("***".into())),
        ("h7://you/laptop/..", PatternError::Segment("..".into())),
        ("h7://you/../**", PatternError::Segment("..".into())),
        ("h7://you/laptop/node/x", PatternError::NodeKind),
        ("h7://*/*/thread/*/node/*", PatternError::NodeKind),
        ("h7://*/*/**/node/x", PatternError::NodeKind),
        ("h7://*/*/node/x/**/y/*", PatternError::NodeKind),
        // Between two `**` a run of segments shifts by one as a whole, so
        // `node` at both an even and an odd offset in one run always puts
        // one of them on a kind position.
        ("h7://a/a/**/node/node/**", PatternError::NodeKind),
        ("h7://*/*/**/node/*/*/node/**", PatternError::NodeKind),
        ("h7://*/*/x/**/node/node/**/y/z", PatternError::NodeKind),
        ("h7://*/*/**/a/**/node/node/**/b/**", PatternError::NodeKind),
    ];
    for (s, err) in absolute {
        assert_eq!(s.parse::<AddrPattern>(), Err(err), "{s:?}");
    }
    let short = [
        ("", PatternError::Empty),
        ("thread//x", PatternError::Segment(String::new())),
        ("thread/4*", PatternError::Segment("4*".into())),
        ("***", PatternError::Segment("***".into())),
        ("*/workflow/*", PatternError::OddPath),
        ("thread", PatternError::OddPath),
        ("node", PatternError::MissingNode),
        ("node/**/x", PatternError::ManyInHead),
        ("../x", PatternError::Segment("..".into())),
        ("node/..", PatternError::Segment("..".into())),
        ("node/laptop/node/x/**", PatternError::NodeKind),
        ("thread/1/node/x", PatternError::NodeKind),
    ];
    for (s, err) in short {
        assert_eq!(AddrPattern::parse(s, &base()), Err(err), "{s:?}");
    }
}

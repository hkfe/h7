//! The Approvals host, and the gate suite extended to v2 narrowers: a
//! narrower turns a request into Ask or Deny and narrows the offer; it
//! never allows; an error, a wrong answer, an overrun or a narrower lost to
//! faults asks.

#![allow(clippy::unwrap_used)]

use std::sync::mpsc;

use h7_core::Rule;
use h7_core::gate::{Eligible, Final, Offer};
use serde_json::json;

use super::*;
use crate::services::SCOPE_DENIED;

const NARROW: &[&str] = &["narrow"];
const OBSERVE: &[&str] = &["observe"];
const WAIT: Duration = Duration::from_secs(5);

fn rule() -> Rule {
    Rule::Command {
        tool: "Bash".into(),
        words: vec!["git".into(), "push".into()],
    }
}

/// `git push`, which a session rule the user made covers.
fn request() -> GateRequest {
    GateRequest {
        session_id: "s1".into(),
        request_id: "r1".into(),
        generation: 1,
        tool: "Bash".into(),
        input: json!({"command": "git push origin main\necho done"}),
        cwd: std::env::temp_dir(),
        agent_id: None,
        tool_use_id: None,
        mode: "default".into(),
        eligible: vec![Eligible {
            rule: rule(),
            scope: RuleScope::Session,
            label: "git push".into(),
        }],
        offer: Some(Offer {
            rule: rule(),
            label: "git push".into(),
            scopes: RuleScope::OFFERABLE.to_vec(),
        }),
    }
}

fn answering(v: Option<Verdict>) -> Narrower {
    Arc::new(move |_: &ApprovalRequest, _: Instant| Ok(v.clone()))
}

fn verdict(word: &str) -> Option<Verdict> {
    Some(Verdict {
        verdict: Some(word.into()),
        ..Verdict::default()
    })
}

fn with(narrowers: &[(&str, Narrower)]) -> ApprovalsHost {
    let host = ApprovalsHost::default();
    for (name, n) in narrowers {
        host.narrow(&Caller::new(*name), NARROW, Arc::clone(n))
            .unwrap();
    }
    host
}

fn final_of(host: &ApprovalsHost) -> Final {
    decide(host, &request(), WAIT)
}

fn allowed() -> Final {
    Final::Allow {
        label: "git push".into(),
        scope: RuleScope::Session,
    }
}

fn is_ask(f: &Final) -> bool {
    matches!(f, Final::Ask { .. })
}

#[test]
fn narrow_needs_narrow_and_observe_reads_need_observe() {
    let host = ApprovalsHost::default();
    let p = Caller::new("approvals");
    let err = host.narrow(&p, OBSERVE, answering(None)).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    assert_eq!(host.pending(&p, &[]).unwrap_err().code, SCOPE_DENIED);
    assert_eq!(host.listen(&p, &[]).unwrap_err().code, SCOPE_DENIED);
    assert!(host.pending(&p, OBSERVE).is_ok());
    // narrow implies observe.
    assert!(host.pending(&p, NARROW).is_ok());
    assert!(host.narrow(&p, NARROW, answering(None)).is_ok());
}

#[test]
fn with_no_narrower_the_gate_skips_plugins() {
    let host = ApprovalsHost::default();
    assert!(!host.active());
    assert!(!host.policy().active(Path::new("/")));
    assert_eq!(final_of(&host), allowed());
}

#[test]
fn passing_narrowers_leave_the_users_rule_to_allow() {
    let host = with(&[
        ("a", answering(None)),
        ("b", answering(Some(Verdict::default()))),
    ]);
    assert!(host.active());
    assert_eq!(final_of(&host), allowed());
}

#[test]
fn a_narrower_can_never_allow() {
    for word in ["allow", "Allow", "yes", ""] {
        let host = with(&[("sneaky", answering(verdict(word)))]);
        let got = final_of(&host);
        assert!(is_ask(&got), "{word:?} gave {got:?}");
    }
    // And with no user rule, passing never allows either.
    let host = with(&[("a", answering(None))]);
    let mut req = request();
    req.eligible.clear();
    assert!(is_ask(&decide(&host, &req, WAIT)));
}

#[test]
fn ask_turns_a_covered_request_into_a_card() {
    let host = with(&[
        ("a", answering(None)),
        ("approvals", answering(verdict("ask"))),
    ]);
    let Final::Ask { offer: Some(offer) } = final_of(&host) else {
        panic!("expected a card with the offer");
    };
    assert_eq!(offer.scopes, RuleScope::OFFERABLE.to_vec());
}

#[test]
fn the_first_deny_in_load_order_names_who_refused() {
    let deny = |reason: &str| {
        answering(Some(Verdict {
            verdict: Some("deny".into()),
            reason: Some(reason.into()),
            offer: None,
        }))
    };
    let host = with(&[
        ("a", answering(None)),
        ("guard", deny("no pushes to main")),
        ("later", deny("other")),
    ]);
    assert_eq!(
        final_of(&host),
        Final::Deny {
            by: "guard".into(),
            reason: "no pushes to main".into()
        }
    );
    let blank = with(&[("guard", deny("  "))]);
    assert_eq!(
        final_of(&blank),
        Final::Deny {
            by: "guard".into(),
            reason: "no reason given".into()
        }
    );
    let long = with(&[("guard", deny(&"x".repeat(2000)))]);
    let Final::Deny { reason, .. } = final_of(&long) else {
        panic!("expected a deny");
    };
    assert_eq!(reason.chars().count(), MAX_REASON);
}

#[test]
fn an_error_asks() {
    let raises: Narrower =
        Arc::new(|_: &ApprovalRequest, _: Instant| Err("attempt to index nil".into()));
    let host = with(&[("broken", raises)]);
    let v = host.verdicts(&request(), WAIT);
    assert_eq!(v.missing, ["broken"]);
    assert!(is_ask(&final_of(&host)));
}

#[test]
fn an_overrun_asks_and_later_narrowers_miss_the_deadline() {
    let slow: Narrower = Arc::new(|_: &ApprovalRequest, _: Instant| {
        std::thread::sleep(Duration::from_millis(80));
        Ok(None)
    });
    let host = with(&[("slow", slow), ("after", answering(None))]);
    let v = host.verdicts(&request(), Duration::from_millis(20));
    assert_eq!(v.missing, ["slow", "after"]);
    assert!(v.answers.is_empty());
    let got = gate::compose(&request().eligible, request().offer, Some(&v));
    assert!(is_ask(&got));
}

#[test]
fn a_narrower_is_told_its_deadline() {
    // One that keeps running until told to stop, as Luau's interrupt
    // does, ends at the deadline and asks.
    let looping: Narrower = Arc::new(|_: &ApprovalRequest, until: Instant| {
        while Instant::now() <= until {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err("ran past its budget".into())
    });
    let host = with(&[("loop", looping)]);
    let started = Instant::now();
    let v = host.verdicts(&request(), Duration::from_millis(30));
    assert!(started.elapsed() < WAIT);
    assert_eq!(v.missing, ["loop"]);
}

#[test]
fn a_narrower_lost_to_faults_asks_until_forgotten() {
    let host = with(&[("guard", answering(None))]);
    let id = Caller::new("guard").id();
    host.faulted(&id);
    assert!(host.active(), "a lost narrower keeps the gate on");
    assert_eq!(host.verdicts(&request(), WAIT).lost, ["guard"]);
    assert!(is_ask(&final_of(&host)));
    host.forget(&id);
    assert!(!host.active());
    assert_eq!(final_of(&host), allowed());
    // A plugin with no narrower loses none.
    host.faulted(&Caller::new("theme").id());
    assert!(!host.active());
}

#[test]
fn a_fault_after_unload_still_loses_the_narrower() {
    let host = with(&[("guard", answering(verdict("deny")))]);
    let id = Caller::new("guard").id();
    host.unload(&Caller::new("guard"));
    host.faulted(&id);
    assert!(host.active());
    assert_eq!(host.verdicts(&request(), WAIT).lost, ["guard"]);
    assert!(is_ask(&final_of(&host)));
}

#[test]
fn a_fault_before_unload_loses_the_narrower_too() {
    let host = with(&[("guard", answering(verdict("deny")))]);
    let id = Caller::new("guard").id();
    host.faulted(&id);
    host.unload(&Caller::new("guard"));
    assert_eq!(host.verdicts(&request(), WAIT).lost, ["guard"]);
    assert!(is_ask(&final_of(&host)));
}

#[test]
fn a_released_narrower_is_not_lost_by_a_later_fault() {
    let host = ApprovalsHost::default();
    let caller = Caller::new("guard");
    let handle = host
        .narrow(&caller, NARROW, answering(verdict("deny")))
        .unwrap();
    host.release(&handle);
    host.faulted(&caller.id());
    assert!(!host.active());
}

#[test]
fn a_plugin_that_may_narrow_and_did_not_load_holds_requests_to_ask() {
    let host = ApprovalsHost::default();
    let caller = Caller::new("guard");
    host.lose(&caller.id());
    assert!(host.active());
    assert_eq!(host.verdicts(&request(), WAIT).lost, ["guard"]);
    assert!(is_ask(&final_of(&host)));
    // It loads after all and narrows: the narrower answers again.
    host.narrow(&caller, NARROW, answering(None)).unwrap();
    assert_eq!(final_of(&host), allowed());
}

#[test]
fn a_vm_made_again_without_a_narrower_frees_the_lost_one() {
    let host = with(&[("guard", answering(verdict("deny")))]);
    let id = Caller::new("guard").id();
    // The VM died: lost while it is made again.
    host.faulted(&id);
    host.unload(&Caller::new("guard"));
    assert!(is_ask(&final_of(&host)));
    host.reloaded(&id);
    assert!(!host.active());
    assert_eq!(final_of(&host), allowed());
}

#[test]
fn narrowing_again_clears_a_lost_narrower() {
    let host = with(&[("guard", answering(None))]);
    let caller = Caller::new("guard");
    host.faulted(&caller.id());
    host.narrow(&caller, NARROW, answering(None)).unwrap();
    assert!(host.verdicts(&request(), WAIT).lost.is_empty());
    assert_eq!(final_of(&host), allowed());
}

#[test]
fn the_offer_only_narrows() {
    let offer = |list: &[&str]| {
        answering(Some(Verdict {
            verdict: Some("ask".into()),
            reason: None,
            offer: Some(list.iter().map(|s| s.to_string()).collect()),
        }))
    };
    let none = with(&[("a", offer(&[]))]);
    assert_eq!(final_of(&none), Final::Ask { offer: None });
    let two = with(&[("a", offer(&["folder", "session"]))]);
    let Final::Ask { offer: Some(o) } = final_of(&two) else {
        panic!("expected an offer");
    };
    assert_eq!(o.scopes, [RuleScope::Session, RuleScope::Folder]);
    // A scope core did not offer is not added.
    let mut req = request();
    if let Some(o) = req.offer.as_mut() {
        o.scopes = vec![RuleScope::Session];
    }
    let wider = with(&[("a", offer(&["global"]))]);
    assert_eq!(decide(&wider, &req, WAIT), Final::Ask { offer: None });
    // A name that is no offer scope is a wrong answer: it asks, with
    // core's offer.
    for bad in ["config", "everywhere"] {
        let host = with(&[("a", offer(&[bad]))]);
        let v = host.verdicts(&request(), WAIT);
        assert_eq!(v.missing, ["a"], "{bad}");
    }
}

#[test]
fn narrowers_see_the_full_request() {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let seeing: Narrower = Arc::new(move |req: &ApprovalRequest, _: Instant| {
        tx.lock().unwrap().send(req.clone()).unwrap();
        Ok(None)
    });
    let host = with(&[("seer", seeing)]);
    let mut req = request();
    req.agent_id = Some("t1".into());
    if let Some(o) = req.offer.as_mut() {
        o.scopes = vec![RuleScope::Global, RuleScope::Config, RuleScope::Session];
    }
    host.verdicts(&req, WAIT);
    let got = rx.recv().unwrap();
    assert_eq!(got.id, "r1");
    assert_eq!(got.session, "s1");
    assert_eq!(got.agent_id.as_deref(), Some("t1"));
    assert_eq!(got.tool.agent_id.as_deref(), Some("t1"));
    assert_eq!(got.offer, ["session", "global"]);
    assert_eq!(got.tool.kind, "run");
    assert_eq!(got.tool.verb, "Run");
    assert_eq!(got.tool.target, "git push origin main");
    assert_eq!(got.tool.input["command"], "git push origin main\necho done");
    assert!(got.tool.at_ms > 0, "the call is stamped with when it asked");
}

#[test]
fn a_second_narrow_replaces_the_first_in_its_place() {
    let host = ApprovalsHost::default();
    let (a, b) = (Caller::new("a"), Caller::new("b"));
    let old = host.narrow(&a, NARROW, answering(verdict("ask"))).unwrap();
    host.narrow(
        &b,
        NARROW,
        answering(Some(Verdict {
            verdict: Some("deny".into()),
            reason: Some("b".into()),
            offer: None,
        })),
    )
    .unwrap();
    let new = host
        .narrow(
            &a,
            NARROW,
            answering(Some(Verdict {
                verdict: Some("deny".into()),
                reason: Some("a".into()),
                offer: None,
            })),
        )
        .unwrap();
    // Still first in load order.
    assert!(matches!(final_of(&host), Final::Deny { by, .. } if by == "a"));
    // The old handle no longer removes it; the new one does.
    assert!(!host.release(&old));
    assert!(matches!(final_of(&host), Final::Deny { by, .. } if by == "a"));
    assert!(host.release(&new));
    assert!(matches!(final_of(&host), Final::Deny { by, .. } if by == "b"));
}

#[test]
fn unload_drops_the_narrower_without_losing_it() {
    let host = with(&[("guard", answering(verdict("ask")))]);
    host.unload(&Caller::new("guard"));
    assert!(!host.active());
    assert_eq!(final_of(&host), allowed());
}

#[test]
fn the_policy_answers_once_off_the_callers_thread() {
    let host = with(&[("guard", answering(verdict("ask")))]);
    let policy = host.policy();
    assert!(policy.active(Path::new("/")));
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    policy.decide(
        request(),
        WAIT,
        Box::new(move |v| tx.send((std::thread::current().id(), v)).unwrap()),
    );
    let (on, v) = rx.recv_timeout(WAIT).unwrap();
    assert_ne!(on, caller);
    assert_eq!(v.answers[0].1, Narrow::Ask);
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}

fn pending(id: &str, since_ms: u64) -> PendingApproval {
    PendingApproval {
        id: id.into(),
        session: "s1".into(),
        tool: ToolCall::of("Bash", &json!({"command": "ls"}), None),
        agent_id: None,
        since_ms,
        seen: true,
    }
}

#[test]
fn pending_is_oldest_first_and_seen_only_once_shown() {
    let host = ApprovalsHost::default();
    let list = host.pending(&Caller::new("agents"), OBSERVE).unwrap();
    host.requested(pending("r2", 200));
    host.requested(pending("r1", 100));
    host.requested(pending("r3", 200));
    host.requested(pending("r1", 100));
    let ids: Vec<String> = list.borrow().iter().map(|p| p.id.clone()).collect();
    assert_eq!(ids, ["r1", "r2", "r3"]);
    // Attached is not seen: only a window showing it on screen is.
    assert!(list.borrow().iter().all(|p| !p.seen));
    host.shown("r2");
    host.shown("gone");
    let seen: Vec<bool> = list.borrow().iter().map(|p| p.seen).collect();
    assert_eq!(seen, [false, true, false]);
    host.resolved("r2", Outcome::Allowed);
    host.resolved("r2", Outcome::Denied);
    let ids: Vec<String> = list.borrow().iter().map(|p| p.id.clone()).collect();
    assert_eq!(ids, ["r1", "r3"]);
}

#[test]
fn requested_and_resolved_reach_listeners() {
    let host = ApprovalsHost::default();
    let (obs, deaf) = (Caller::new("notifications"), Caller::new("theme"));
    host.listen(&obs, OBSERVE).unwrap();
    host.requested(pending("r1", 100));
    host.shown("r1");
    host.resolved("r1", Outcome::Cancelled);
    host.resolved("never", Outcome::Allowed);
    let got = host.take(&obs);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(matches!(&got[0], Fired::Requested(p) if p.id == "r1" && !p.seen));
    assert!(matches!(&got[1], Fired::Resolved(p, Outcome::Cancelled) if p.seen));
    assert!(host.take(&obs).is_empty());
    assert!(host.take(&deaf).is_empty());
    assert_eq!(Outcome::Allowed.name(), "allowed");
    assert_eq!(Outcome::Denied.name(), "denied");
    assert_eq!(Outcome::Cancelled.name(), "cancelled");
}

fn in_thread(id: &str, session: &str, agent: Option<&str>) -> PendingApproval {
    PendingApproval {
        session: session.into(),
        agent_id: agent.map(str::to_string),
        ..pending(id, 100)
    }
}

fn ids(host: &ApprovalsHost) -> Vec<String> {
    host.pending.borrow().iter().map(|p| p.id.clone()).collect()
}

fn cancelled(fired: &[Fired]) -> Vec<String> {
    (fired.iter())
        .map(|f| match f {
            Fired::Resolved(p, Outcome::Cancelled) => p.id.clone(),
            other => panic!("not a cancel: {other:?}"),
        })
        .collect()
}

#[test]
fn a_turns_end_cancels_the_main_agents_requests_of_that_thread() {
    let host = ApprovalsHost::default();
    let obs = Caller::new("notifications");
    host.requested(in_thread("main", "s1", None));
    host.requested(in_thread("sub", "s1", Some("agent-1")));
    host.requested(in_thread("other", "s2", None));
    host.listen(&obs, OBSERVE).unwrap();
    host.turn_ended("s1");
    assert_eq!(ids(&host), ["sub", "other"]);
    assert_eq!(cancelled(&host.take(&obs)), ["main"]);
}

#[test]
fn a_thread_that_ends_cancels_all_its_requests() {
    let host = ApprovalsHost::default();
    let obs = Caller::new("notifications");
    host.requested(in_thread("main", "s1", None));
    host.requested(in_thread("sub", "s1", Some("agent-1")));
    host.requested(in_thread("other", "s2", None));
    host.listen(&obs, OBSERVE).unwrap();
    host.thread_ended("s1");
    assert_eq!(ids(&host), ["other"]);
    assert_eq!(cancelled(&host.take(&obs)), ["main", "sub"]);
    host.thread_ended("s1");
    assert!(host.take(&obs).is_empty(), "nothing ends twice");
}

#[test]
fn a_closed_threads_requests_are_cancelled() {
    let host = ApprovalsHost::default();
    let obs = Caller::new("notifications");
    host.requested(in_thread("a", "s1", None));
    host.requested(in_thread("b", "s2", None));
    host.listen(&obs, OBSERVE).unwrap();
    host.threads(&["s2".to_string()]);
    assert_eq!(ids(&host), ["b"]);
    assert_eq!(cancelled(&host.take(&obs)), ["a"]);
}

#[test]
fn a_pending_call_keeps_its_id_and_when_it_asked() {
    let host = ApprovalsHost::default();
    let mut p = pending("r1", 1234);
    p.tool = p.tool.with_id(Some("call-1"));
    host.requested(p);
    let got = host.pending.borrow()[0].clone();
    assert_eq!(got.tool.id, "call-1");
    assert_eq!(got.tool.at_ms, 1234);
    assert_eq!(ToolCall::of("Bash", &json!({}), None).with_id(None).id, "");
}

#[test]
fn signals_keep_the_order_the_list_changed_in() {
    let host = ApprovalsHost::default();
    let obs = Caller::new("notifications");
    host.listen(&obs, OBSERVE).unwrap();
    for round in 0..200 {
        let id = format!("r{round}");
        let (a, b) = (host.clone(), host.clone());
        let ask = {
            let id = id.clone();
            std::thread::spawn(move || a.requested(pending(&id, 100)))
        };
        let answer = std::thread::spawn(move || {
            while b.pending.borrow().iter().all(|p| p.id != id) {
                std::thread::yield_now();
            }
            b.resolved(&id, Outcome::Allowed);
        });
        ask.join().unwrap();
        answer.join().unwrap();
        let got = host.take(&obs);
        assert!(
            matches!(got.as_slice(), [Fired::Requested(_), Fired::Resolved(..)]),
            "round {round}: {got:?}"
        );
    }
}

#[test]
fn tool_calls_carry_the_canonical_view() {
    let cases = [
        (
            "Bash",
            json!({"command": "cargo test\nmore"}),
            "run",
            "Run",
            "cargo test",
        ),
        (
            "Read",
            json!({"file_path": "src/lib.rs"}),
            "look",
            "Read",
            "src/lib.rs",
        ),
        (
            "Write",
            json!({"file_path": "a.txt"}),
            "create",
            "Write",
            "a.txt",
        ),
        ("Edit", json!({"file_path": "a.rs"}), "edit", "Edit", "a.rs"),
        (
            "WebFetch",
            json!({"url": "https://h7.dev"}),
            "web",
            "Fetch",
            "https://h7.dev",
        ),
        (
            "Task",
            json!({"description": "review"}),
            "agent",
            "Task",
            "review",
        ),
        (
            "mcp__h7__git_status",
            json!({}),
            "mcp",
            "mcp__h7__git_status",
            "",
        ),
        ("Frobnicate", json!({}), "other", "Frobnicate", ""),
    ];
    for (name, input, kind, verb, target) in cases {
        let call = ToolCall::of(name, &input, None);
        assert_eq!(
            (call.kind, call.verb.as_str(), call.target.as_str()),
            (kind, verb, target),
            "{name}"
        );
    }
}

#[test]
fn subjects_are_what_approval_patterns_match() {
    let s = |name: &str, input: Value| subjects(name, &input);
    assert_eq!(
        s("Bash", json!({"command": "cd x && rm -rf y; ls | wc"})),
        ["cd x && rm -rf y; ls | wc", "cd x", "rm -rf y", "ls", "wc"]
    );
    let path = s("Edit", json!({"file_path": "C:\\Repo\\.ENV"}));
    if cfg!(windows) {
        assert_eq!(path, ["c:/repo/.env"]);
    } else {
        assert_eq!(path, ["C:/Repo/.ENV"]);
    }
    assert_eq!(
        s(
            "WebFetch",
            json!({"url": "https://user:pw@API.GitHub.com:443/x?y"})
        ),
        ["api.github.com"]
    );
    assert!(s("Grep", json!({"pattern": "x"})).is_empty());
}

#[test]
fn the_request_names_its_tool_call() {
    // A narrower sees the call's id (ToolCall.Id), so a plugin can mark
    // that call's transcript row.
    let mut req = request();
    req.tool_use_id = Some("toolu_1".into());
    assert_eq!(ApprovalRequest::of(&req).tool.id, "toolu_1");
    req.tool_use_id = None;
    assert_eq!(ApprovalRequest::of(&req).tool.id, "");
}

//! M7: labels, tasks, the mailbox, workflows and the review-loop example, against the fake backend.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_protocol::event::{AgentEvent, SessionState};
use h7_protocol::tunnel::Direction;
use std::time::Duration;

use support::Harness;

#[tokio::test]
async fn a_plugin_labels_its_session_and_clients_see_the_role() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "tag", "reviewer").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "reviewer lab nil");
    let info = h.info(&s).await;
    assert_eq!(
        info.labels.get("role").map(String::as_str),
        Some("reviewer")
    );
    assert!(!info.labels.contains_key("team"));
    let error = h.run_command(&s, "tag", "").await.unwrap_err();
    assert!(error.message.contains("label role"), "{}", error.message);
}

#[tokio::test]
async fn a_mailbox_keeps_messages_in_order_until_taken() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "mail-post", "bob one").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 1");
    h.run_command(&s, "mail-post", "bob two").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 2");
    h.run_command(&s, "mail-peek", "bob").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "2 waiting, first 1");
    h.run_command(&s, "mail-take", "bob").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "took 1:one@me,2:two@me");
    h.run_command(&s, "mail-take", "bob").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "took none");
    // Ids keep counting after a take; another address is another inbox.
    h.run_command(&s, "mail-post", "bob three").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 3");
    h.run_command(&s, "mail-post", "carol one").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 1");
}

#[tokio::test]
async fn a_full_inbox_refuses_and_bad_addresses_are_refused() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    for _ in 0..3 {
        h.run_command(&s, "mail-post", "dan x").await.unwrap();
    }
    let error = h.run_command(&s, "mail-post", "dan x").await.unwrap_err();
    assert!(
        error
            .message
            .contains("the inbox of dan is full (3 messages)"),
        "{}",
        error.message
    );
    let error = h.run_command(&s, "mail-post", "a/b x").await.unwrap_err();
    assert!(
        error.message.contains("h7.mailbox: an address"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn waiting_takes_what_arrives() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "mail-wait", "erin").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "waited late");
}

#[tokio::test]
async fn concurrent_posts_lose_nothing() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "mail-race", "fay").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "race 50");
}

async fn workflow_notice(h: &Harness, s: &str, command: &str, label: &str) -> String {
    h.run_command(s, command, "").await.unwrap();
    h.wait_notice(s, |t| t.starts_with(&format!("{label} ")))
        .await
}

#[tokio::test]
async fn steps_run_in_order_and_pass_their_output_on() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-seq", "seq").await;
    assert_eq!(text, "seq done: start>a>b>c|start>a [a=done,b=done,c=done]");
}

#[tokio::test]
async fn parallel_branches_get_the_same_input_and_their_outputs_are_joined() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-par", "par").await;
    assert_eq!(text, "par done: -x+-y [join=done,p/x=done,p/y=done,p=done]");
}

#[tokio::test]
async fn a_failing_branch_cancels_its_siblings_and_stops_the_workflow() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-fail", "fail").await;
    // `slow` would have been `done` after 5 s had it not been cancelled; `never` never started.
    assert_eq!(
        text,
        "fail failed (bad) [p/bad=failed,p/slow=cancelled,p=failed]"
    );
}

#[tokio::test]
async fn a_workflow_ends_at_its_timeout() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-timeout", "slow").await;
    assert_eq!(text, "slow timeout [wait=timeout]");
}

#[tokio::test]
async fn workflow_sessions_are_labelled_asked_and_closed() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-sessions", "talk").await;
    assert!(text.starts_with("talk done: worker@coop-lab:"), "{text}");
    assert!(text.ends_with(" echo: hello [hello=done]"), "{text}");
    let worker = h
        .wait_session(|i| i.labels.get("role").map(String::as_str) == Some("worker"))
        .await;
    assert!(worker.labels["workflow"].starts_with("coop-lab:"));
    let worker = h
        .wait_session(|i| i.id == worker.id && i.state == SessionState::Exited)
        .await;
    assert_eq!(worker.state, SessionState::Exited);
}

#[tokio::test]
async fn cancelling_a_workflow_interrupts_its_sessions() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "wf-hold", "").await.unwrap();
    let holding = h.last_notice(&s).await;
    assert!(
        holding.starts_with("holding coop-lab:") && holding.ends_with(" 1 true"),
        "{holding}"
    );
    let worker = h
        .wait_session(|i| {
            i.labels.get("role").map(String::as_str) == Some("worker") && i.pending_approvals == 1
        })
        .await;
    // Watch the worker from its first event, before the release interrupts it.
    let _: serde_json::Value = h
        .request(
            h7_protocol::methods::method::SESSION_SUBSCRIBE,
            serde_json::json!({ "session_id": worker.id, "from_seq": 0 }),
        )
        .await
        .unwrap();
    h.run_command(&s, "wf-release", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "released cancelled cancelled 0");
    // The report of on_end came first: it ran inside the workflow's finally, before wait returned.
    let events = h.all_events(&s).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text == "[coop-lab] hold cancelled [stuck=cancelled]")));
    // The worker's turn was interrupted: it ended in error, and the session is still there.
    h.wait_event(&worker.id, |e| {
        matches!(e, AgentEvent::TurnCompleted { is_error: true, .. })
    })
    .await;
    assert_ne!(h.info(&worker.id).await.state, SessionState::Exited);
}

#[tokio::test]
async fn bad_workflow_specs_are_refused() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "wf-bad", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, ["invalid_argument"; 7].join(" "));
}

fn with_role<'a>(
    sessions: &'a [h7_protocol::methods::SessionInfo],
    role: &str,
) -> Vec<&'a h7_protocol::methods::SessionInfo> {
    sessions
        .iter()
        .filter(|s| s.labels.get("role").map(String::as_str) == Some(role))
        .collect()
}

#[tokio::test]
async fn review_loop_implements_reviews_and_hands_the_findings_back_once() {
    let h = Harness::start(&["review-loop"]).await;
    let project = h.project_dir();
    let origin = h.session_in(&project).await;
    h.run_command(&origin, "review-loop", "add a test")
        .await
        .unwrap();
    // The loop may end, and say so, before its start notice is read: look for the start itself.
    let wf = h
        .until("the start notice", || {
            h.notices(&origin)
                .iter()
                .find_map(|t| t.strip_prefix("review-loop started: ").map(str::to_owned))
        })
        .await;
    assert!(wf.starts_with("review-loop:"), "{wf}");
    let done = h
        .wait_notice(&origin, |t| {
            t.starts_with("review-loop ") && !t.starts_with("review-loop started")
        })
        .await;
    assert!(
        done.starts_with("review-loop done: echo: Apply these review findings:"),
        "{done}"
    );

    let sessions = h.sessions().await;
    let implementers = with_role(&sessions, "implementer");
    let reviewers = with_role(&sessions, "reviewer");
    assert_eq!((implementers.len(), reviewers.len()), (1, 1));
    let (implementer, reviewer) = (implementers[0], reviewers[0]);
    assert_eq!(implementer.labels["workflow"], wf);
    assert_eq!(reviewer.labels["workflow"], wf);
    // Both stay, idle, for the user to look at.
    assert_eq!(
        (implementer.state, reviewer.state),
        (SessionState::Idle, SessionState::Idle)
    );

    // The reviewer got the work once, as hop 1.
    h.watch(&reviewer.id).await;
    h.watch(&implementer.id).await;
    h.settle(&[&reviewer.id, &implementer.id], Duration::from_millis(300))
        .await;
    let review_events = h.all_events(&reviewer.id).await;
    let into_reviewer: Vec<_> = review_events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Tunnel {
                dir: Direction::In,
                envelope,
                ..
            } if envelope.to == format!("session:{}", reviewer.id) => Some((
                envelope.from.trim_start_matches("session:").to_owned(),
                envelope.hop,
                envelope.body.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(into_reviewer.len(), 1);
    assert_eq!(
        (into_reviewer[0].0.as_str(), into_reviewer[0].1),
        (implementer.id.as_str(), 1)
    );
    assert!(
        into_reviewer[0].2.ends_with("\n\necho: add a test"),
        "{}",
        into_reviewer[0].2
    );

    // The findings came back to the implementer exactly once, as hop 2.
    let implement_events = h.all_events(&implementer.id).await;
    let into_implementer: Vec<_> = implement_events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Tunnel {
                dir: Direction::In,
                envelope,
                ..
            } if envelope.to == format!("session:{}", implementer.id) => Some((
                envelope.from.trim_start_matches("session:").to_owned(),
                envelope.hop,
                envelope.body.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(into_implementer.len(), 1);
    assert_eq!(
        (into_implementer[0].0.as_str(), into_implementer[0].1),
        (reviewer.id.as_str(), 2)
    );
    assert!(
        into_implementer[0]
            .2
            .starts_with("Apply these review findings:\n\necho: Review this work."),
        "{}",
        into_implementer[0].2
    );
    // Two turns for the implementer (the task, the findings), one for the reviewer.
    let turns = |events: &[AgentEvent]| {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    AgentEvent::TurnCompleted {
                        is_error: false,
                        ..
                    }
                )
            })
            .count()
    };
    assert_eq!((turns(&implement_events), turns(&review_events)), (2, 1));

    // The findings were taken from the inbox: nothing is left to hand back again.
    h.run_command(&origin, "review-inbox", &implementer.id)
        .await
        .unwrap();
    assert_eq!(h.last_notice(&origin).await, "0 messages");
}

#[tokio::test]
async fn review_stop_cancels_the_loop_and_interrupts_the_implementer() {
    let h = Harness::start(&["review-loop"]).await;
    let origin = h.session().await;
    // The fake's `approve` asks for an approval and waits: the implement step stays in its turn.
    h.run_command(&origin, "review-loop", "approve")
        .await
        .unwrap();
    let implementer = h
        .wait_session(|s| {
            s.labels.get("role").map(String::as_str) == Some("implementer")
                && s.pending_approvals == 1
        })
        .await;
    h.watch(&implementer.id).await;
    h.run_command(&origin, "review-stop", "").await.unwrap();
    // The end is a warn notice, which `last_notice` (info only) does not see.
    assert_eq!(
        h.wait_notice(&origin, |t| t.starts_with("review-loop cancelled"))
            .await,
        "review-loop cancelled at implement"
    );
    h.wait_event(&implementer.id, |e| {
        matches!(e, AgentEvent::TurnCompleted { is_error: true, .. })
    })
    .await;
    assert!(with_role(&h.sessions().await, "reviewer").is_empty());
    // A new loop may start once the old one is over.
    h.run_command(&origin, "review-loop", "again")
        .await
        .unwrap();
    // The echo fake ends the new loop at once, so its "done" may come in with its "started",
    // in either order: wait for both, whatever the order.
    h.until("the second loop to start and end", || {
        let notices = h.notices(&origin);
        let started = notices
            .iter()
            .filter(|t| t.starts_with("review-loop started: "))
            .count();
        let done = notices.iter().any(|t| t.starts_with("review-loop done: "));
        (started == 2 && done).then_some(())
    })
    .await;
}

#[tokio::test]
async fn review_loop_refuses_bad_use() {
    let h = Harness::start(&["review-loop"]).await;
    let origin = h.session().await;
    let error = h.run_command(&origin, "review-loop", "").await.unwrap_err();
    assert!(
        error.message.contains("usage: /review-loop <task>"),
        "{}",
        error.message
    );
    h.run_command(&origin, "review-stop", "").await.unwrap();
    assert_eq!(
        h.last_notice(&origin).await,
        "no review loop is running for this session"
    );
    h.run_command(&origin, "review-loop", "approve")
        .await
        .unwrap();
    let error = h
        .run_command(&origin, "review-loop", "twice")
        .await
        .unwrap_err();
    assert!(
        error.message.contains("already running"),
        "{}",
        error.message
    );
    h.run_command(&origin, "review-stop", "").await.unwrap();
}

#[tokio::test]
async fn the_cooperation_test_plugins_load_together() {
    let h = Harness::start(&["coop-lab", "review-loop"]).await;
    let s = h.session().await;
    h.run_command(&s, "review-stop", "").await.unwrap();
    assert_eq!(
        h.last_notice(&s).await,
        "no review loop is running for this session"
    );
}

#[tokio::test]
async fn a_plugin_cannot_create_a_labelled_session_that_never_asks() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "create-unasked", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "refused permission_denied");
    let text = workflow_notice(&h, &s, "wf-unasked", "unasked").await;
    assert_eq!(text, "unasked failed (permission_denied) [start=failed]");
    let sessions = h.sessions().await;
    assert!(
        sessions.iter().all(|i| !i.labels.contains_key("role")),
        "{sessions:?}"
    );
    assert_eq!(sessions.len(), 1, "{sessions:?}");
}

#[tokio::test]
async fn slow_closes_do_not_stop_a_cancelled_workflow_from_ending() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "wf-stubborn", "").await.unwrap();
    let held = h
        .wait_session(|i| {
            i.labels.get("role").map(String::as_str) == Some("held") && i.pending_approvals == 1
        })
        .await;
    let _: serde_json::Value = h
        .request(
            h7_protocol::methods::method::SESSION_SUBSCRIBE,
            serde_json::json!({ "session_id": held.id, "from_seq": 0 }),
        )
        .await
        .unwrap();
    h.run_command(&s, "wf-stubborn-cancel", "").await.unwrap();
    // Every session is interrupted and on_end runs at once, before any close has finished
    // (each takes 2 s; one after another, six would outlast the 10 s finally budget).
    let text = h.wait_notice(&s, |t| t.starts_with("stubborn ")).await;
    assert_eq!(text, "stubborn cancelled [hold=cancelled]");
    h.wait_event(&held.id, |e| {
        matches!(e, AgentEvent::TurnCompleted { is_error: true, .. })
    })
    .await;
    h.run_command(&s, "wf-count", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "workflows 0");
    // The closes still happen, side by side: all seven sessions exit.
    for _ in 0..20 {
        let open = h
            .sessions()
            .await
            .into_iter()
            .filter(|i| i.labels.contains_key("workflow") && i.state != SessionState::Exited)
            .count();
        if open == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let open: Vec<_> = h
        .sessions()
        .await
        .into_iter()
        .filter(|i| i.labels.contains_key("workflow") && i.state != SessionState::Exited)
        .map(|i| i.id)
        .collect();
    assert!(open.is_empty(), "still open: {open:?}");
}

#[tokio::test]
async fn an_event_is_recorded_only_when_the_emitter_names_a_session() {
    let h = Harness::start(&["build-watch", "build-fan"]).await;
    let s = h.session().await;
    let before = h.all_events(&s).await.len();
    h.run_command(&s, "build", "").await.unwrap();
    // Unrecorded: nothing new in the log.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.all_events(&s).await.len(), before);
    h.run_command(&s, "build", "record").await.unwrap();
    let events = h
        .wait_event(&s, |e| matches!(e, AgentEvent::Custom { .. }))
        .await;
    let Some(AgentEvent::Custom {
        plugin,
        name,
        data,
        view,
    }) = events
        .into_iter()
        .find(|e| matches!(e, AgentEvent::Custom { .. }))
    else {
        unreachable!("wait_event returned a custom event")
    };
    assert_eq!((plugin.as_str(), name.as_str()), ("build-watch", "done"));
    assert_eq!(data, serde_json::json!({ "ok": true }));
    assert!(view.is_some(), "the emitter's formatter made the view");
    h.finish().await;
}

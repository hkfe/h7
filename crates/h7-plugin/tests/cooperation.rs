//! M7: labels, tasks, the mailbox, workflows and the review-loop example, against the fake backend.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_protocol::event::{AgentEvent, SessionState};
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
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text == "hold cancelled [stuck=cancelled]")));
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

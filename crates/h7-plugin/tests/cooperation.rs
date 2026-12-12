//! M7: labels, tasks, the mailbox, workflows and the review-loop example, against the fake backend.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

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

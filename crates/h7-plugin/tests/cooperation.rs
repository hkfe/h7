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

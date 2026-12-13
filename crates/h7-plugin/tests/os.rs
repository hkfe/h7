//! `h7.os` through the plugin manager and a real in-process server with the fake backend.
//! The harness's server has no OS fallback and its client does not offer `os`: every action is
//! `no_window`, and nothing reaches the desktop.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use support::Harness;

#[tokio::test(flavor = "multi_thread")]
async fn the_notifier_fixture_is_approved_and_answers_no_window() {
    let h = Harness::start(&["notifier"]).await;
    let session = h.session().await;
    h.run_command(&session, "notify", "build done")
        .await
        .unwrap();
    assert_eq!(h.last_notice(&session).await, "notify: no_window");
    h.run_command(&session, "copy", "text").await.unwrap();
    assert_eq!(h.last_notice(&session).await, "copy: no_window");
    // clipboard = "write" does not allow reading.
    h.run_command(&session, "paste", "").await.unwrap();
    assert_eq!(h.last_notice(&session).await, "paste: permission_denied");
    h.finish().await;
}

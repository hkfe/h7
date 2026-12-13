//! AgentTunnel for plugins (`h7.tunnel.*`) against the fake backend.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use support::Harness;

#[tokio::test]
async fn a_plugin_answers_its_own_asks_through_its_handler_one_hop_further() {
    let h = Harness::start(&["tunnel-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "listen", "").await.unwrap();
    h.run_command(&s, "ping-self", "x").await.unwrap();
    let text = h.wait_notice(&s, |t| t.starts_with("pong:")).await;
    assert_eq!(text, "pong:x kind=reply hop=1 frozen=true");
    h.finish().await;
}

#[tokio::test]
async fn messages_that_arrive_before_the_handler_wait_for_it_in_order() {
    let h = Harness::start(&["tunnel-lab"]).await;
    let s = h.session().await;
    for text in ["a", "b"] {
        h.run_command(&s, "send-self", text).await.unwrap();
    }
    h.run_command(&s, "inbox", "").await.unwrap();
    assert_eq!(h.wait_notice(&s, |t| t.starts_with("2 ")).await, "2 a,b");
    h.run_command(&s, "listen", "").await.unwrap();
    let text = h.poll_notice(&s, "heard", |t| t == "heard a,b").await;
    assert_eq!(text, "heard a,b");
    h.finish().await;
}

#[tokio::test]
async fn recv_waits_for_a_message_and_times_out_without_one() {
    let h = Harness::start(&["tunnel-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "recv-self", "").await.unwrap();
    assert_eq!(
        h.wait_notice(&s, |t| t.starts_with("got ")).await,
        "got late hop=0"
    );
    h.run_command(&s, "recv-none", "").await.unwrap();
    assert_eq!(
        h.wait_notice(&s, |t| t.starts_with("false")).await,
        "false timeout"
    );
    h.finish().await;
}

#[tokio::test]
async fn an_ask_to_an_agent_gets_its_turns_text_as_the_reply() {
    let h = Harness::start(&["tunnel-lab"]).await;
    let s = h.session().await;
    let agent = h.session().await;
    h.run_command(&s, "ask-agent", &agent).await.unwrap();
    let text = h.wait_notice(&s, |t| t.starts_with("auto=")).await;
    assert!(text.starts_with("auto=true echo: [h7 message"), "{text}");
    assert!(text.contains("2+2?"), "{text}");
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_tightens_a_policy_but_never_loosens_it() {
    let h = Harness::start(&["tunnel-lab"]).await;
    let s = h.session().await;
    let other = h.session().await;
    h.run_command(&s, "tighten", &other).await.unwrap();
    assert_eq!(
        h.wait_notice(&s, |t| t.starts_with("closed")).await,
        "closed false permission_denied closed"
    );
    h.run_command(&s, "refused", &other).await.unwrap();
    assert_eq!(
        h.wait_notice(&s, |t| t.starts_with("false")).await,
        "false refused"
    );
    h.finish().await;
}

#[tokio::test]
async fn the_mailbox_moves_its_old_memory_inbox_into_the_tunnel() {
    let h = Harness::start(&["tunnel-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "old-mail", "").await.unwrap();
    assert_eq!(
        h.wait_notice(&s, |t| t.starts_with("1:")).await,
        "1:one@a,2:two@b next=3 gone=true"
    );
    h.finish().await;
}

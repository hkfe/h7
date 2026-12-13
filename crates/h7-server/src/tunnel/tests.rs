//! The router with the fake backend. A target is kept busy with the fake's
//! `hold 4` turn, which stops halfway for approval `a1` until a test answers.

use std::time::Duration;

use h7_protocol::event::AgentEvent;
use h7_protocol::test_support::TempHome;
use h7_protocol::tunnel::{AcceptPolicy, Direction, MessageKind, TunnelStatusKind, Via};
use serde_json::json;

use super::*;
use crate::backend::fake::APPROVAL_ID;
use crate::session::test_sessions::*;
use crate::session::{SessionManager, Subscription};

fn s(id: &str) -> String {
    format!("session:{id}")
}

fn tell(from: &str, to: &str, body: &str) -> Outgoing {
    Outgoing::new(from, to, body)
}

/// Starts `hold 4` in `id` and returns once its turn waits for approval.
async fn hold(sessions: &SessionManager, id: &str) -> Subscription {
    let mut sub = sessions.subscribe(id, 0).unwrap();
    sessions.send(id, "hold 4".into()).await.unwrap();
    follow(&mut sub, |e| {
        matches!(e, AgentEvent::ApprovalRequested { .. })
    })
    .await;
    sub
}

async fn release(sessions: &SessionManager, id: &str) {
    sessions
        .approve(id, APPROVAL_ID.into(), true)
        .await
        .unwrap();
}

/// Waits until `check` holds, at most `WAIT`.
async fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The id of the newest open ask the router remembers.
async fn newest_ask(sessions: &SessionManager) -> String {
    let mut id = None;
    eventually(|| {
        id = sessions
            .tunnel()
            .recent(50)
            .into_iter()
            .rev()
            .find(|r| r.envelope.kind == MessageKind::Ask)
            .map(|r| r.envelope.id);
        id.is_some()
    })
    .await;
    id.unwrap()
}

fn is_tunnel_in(e: &AgentEvent) -> bool {
    matches!(
        e,
        AgentEvent::Tunnel {
            dir: Direction::In,
            ..
        }
    )
}

#[tokio::test]
async fn an_idle_target_starts_a_turn_with_the_rendered_message() {
    let _home = TempHome::new();
    let sessions = manager();
    let b = create(&sessions, params(None)).await;
    let mut sub = sessions.subscribe(&b, 0).unwrap();
    let mut out = tell("user", &b, "please look");
    out.subject = Some("a look".into());
    let sent = sessions.tunnel().send(out).await.unwrap();
    assert_eq!(sent.via, Via::Turn);
    assert!(sent.id.starts_with("msg_") && sent.id.len() == 20);
    assert_eq!(sent.correlation, sent.id);
    let events = follow(&mut sub, is_turn_end).await;
    let at = events.iter().position(|(_, e)| is_tunnel_in(e)).unwrap();
    let AgentEvent::UserMessage { text, .. } = &events[at + 1].1 else {
        panic!("{events:?}");
    };
    assert_eq!(
        text,
        &format!(
            "[h7 message {} · tell · from the user · re: a look]\nplease look",
            sent.id
        )
    );
}

#[tokio::test]
async fn a_busy_target_batches_waiting_messages_into_one_turn() {
    let _home = TempHome::new();
    let sessions = manager();
    let b = create(&sessions, params(None)).await;
    let mut sub = hold(&sessions, &b).await;
    let one = sessions
        .tunnel()
        .send(tell("user", &b, "one"))
        .await
        .unwrap();
    let two = sessions
        .tunnel()
        .send(tell("user", &b, "two"))
        .await
        .unwrap();
    release(&sessions, &b).await;
    follow(&mut sub, is_turn_end).await; // the held turn
    let events = follow(&mut sub, is_turn_end).await;
    let tunnels: Vec<&str> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::Tunnel {
                dir: Direction::In,
                via: Via::Turn,
                envelope,
            } => Some(envelope.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tunnels, [one.id.as_str(), two.id.as_str()]);
    let messages: Vec<&String> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(messages.len(), 1, "one batched turn");
    assert!(messages[0].contains("\none\n\n[h7 message") && messages[0].ends_with("\ntwo"));
}

#[tokio::test]
async fn a_queued_user_message_goes_first_with_the_messages_as_context() {
    let _home = TempHome::new();
    let sessions = manager();
    let b = create(&sessions, params(None)).await;
    let mut sub = hold(&sessions, &b).await;
    let sent = sessions
        .tunnel()
        .send(tell("user", &b, "news"))
        .await
        .unwrap();
    sessions.send(&b, "mine".into()).await.unwrap();
    release(&sessions, &b).await;
    follow(&mut sub, is_turn_end).await;
    let events = follow(&mut sub, is_turn_end).await;
    let kinds: Vec<&str> = events.iter().map(|(_, e)| e.type_name()).collect();
    let at = kinds.iter().position(|k| *k == "tunnel").unwrap();
    assert_eq!(&kinds[at..at + 3], ["tunnel", "context", "user_message"]);
    assert!(matches!(
        &events[at].1,
        AgentEvent::Tunnel { via: Via::Context, envelope, .. } if envelope.id == sent.id
    ));
    assert!(matches!(&events[at + 1].1, AgentEvent::Context { from, .. } if from == "tunnel"));
    assert!(matches!(&events[at + 2].1, AgentEvent::UserMessage { text, .. } if text == "mine"));
    // The agent was sent both.
    let result = events.iter().find_map(|(_, e)| match e {
        AgentEvent::TurnCompleted { result, .. } => result.clone(),
        _ => None,
    });
    assert!(result.unwrap().ends_with("news\n\nmine"));
}

#[tokio::test]
async fn an_inbox_message_records_a_notice_and_the_next_turn_hears_of_it() {
    let _home = TempHome::new();
    let sessions = manager();
    let b = create(&sessions, params(None)).await;
    let mut sub = sessions.subscribe(&b, 0).unwrap();
    let mut out = tell("user", &b, "for later");
    out.deliver = Deliver::Inbox;
    out.subject = Some("fyi".into());
    let sent = sessions.tunnel().send(out).await.unwrap();
    assert_eq!(sent.via, Via::Inbox);
    let events = follow(&mut sub, |e| matches!(e, AgentEvent::Notice { .. })).await;
    assert!(matches!(
        &events.last().unwrap().1,
        AgentEvent::Notice { text, .. } if text == "\u{2709} message from the user: fyi"
    ));
    sessions.send(&b, "hi".into()).await.unwrap();
    let events = follow(&mut sub, is_turn_end).await;
    assert!(events.iter().any(|(_, e)| matches!(
        e,
        AgentEvent::Context { text, from } if from == "tunnel"
            && text == "You have 1 unread H7 message; read them with h7_inbox."
    )));
    let inbox = sessions.tunnel().inbox(&s(&b), false, 20, true).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].envelope.body, "for later");
    assert!(
        sessions
            .tunnel()
            .inbox(&s(&b), true, 20, true)
            .unwrap()
            .is_empty()
    );
    let recent = sessions.tunnel().recent(10);
    assert_eq!(recent.last().unwrap().status, TunnelStatusKind::Read);
}

#[tokio::test]
async fn on_done_tells_the_sender_when_the_turn_ends_and_wake_counts_a_hop() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let mut sub_a = sessions.subscribe(&a, 0).unwrap();
    let sent = sessions
        .tunnel()
        .send(tell(&s(&a), &b, "do it"))
        .await
        .unwrap();
    let events = follow(&mut sub_a, |e| {
        matches!(
            e,
            AgentEvent::Tunnel {
                dir: Direction::In,
                via: Via::Inbox,
                ..
            }
        )
    })
    .await;
    let AgentEvent::Tunnel { envelope, .. } = &events.last().unwrap().1 else {
        unreachable!()
    };
    assert_eq!(envelope.kind, MessageKind::System);
    assert_eq!(envelope.reply_to.as_deref(), Some(sent.id.as_str()));
    assert_eq!(envelope.data.as_ref().unwrap()["event"], "done");
    assert_eq!(envelope.data.as_ref().unwrap()["is_error"], false);
    assert!(envelope.body.starts_with("echo: [h7 message"));

    let mut out = tell(&s(&a), &b, "and wake me");
    out.on_done = OnDone::Wake;
    sessions.tunnel().send(out).await.unwrap();
    let events = follow(&mut sub_a, |e| {
        matches!(
            e,
            AgentEvent::Tunnel {
                dir: Direction::In,
                via: Via::Turn,
                ..
            }
        )
    })
    .await;
    let AgentEvent::Tunnel { envelope, .. } = &events.last().unwrap().1 else {
        unreachable!()
    };
    // a (hop 0) -> b at hop 1; the notification back is hop 2.
    assert_eq!((envelope.kind, envelope.hop), (MessageKind::System, 2));
}

#[tokio::test]
async fn an_explicit_reply_returns_through_the_ask_and_no_auto_reply_follows() {
    let _home = TempHome::new();
    let sessions = std::sync::Arc::new(manager());
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let mut sub_b = hold(&sessions, &b).await;
    let asking = {
        let (sessions, a, b) = (sessions.clone(), a.clone(), b.clone());
        tokio::spawn(async move {
            sessions
                .tunnel()
                .ask(tell(&s(&a), &b, "verdict?"), WAIT)
                .await
        })
    };
    let ask = newest_ask(&sessions).await;
    let mut answer = tell(&s(&b), "", "APPROVE");
    answer.data = Some(json!({"verdict": "approve"}));
    let sent = sessions.tunnel().reply(answer, &ask, false).await.unwrap();
    assert_eq!(sent.via, Via::ToolResult);
    let reply = asking.await.unwrap().unwrap();
    assert_eq!(
        (reply.kind, reply.body.as_str(), reply.auto),
        (MessageKind::Reply, "APPROVE", false)
    );
    assert_eq!(reply.reply_to.as_deref(), Some(ask.as_str()));
    assert_eq!(reply.correlation, ask);
    release(&sessions, &b).await;
    follow(&mut sub_b, is_turn_end).await;
    follow(&mut sub_b, is_turn_end).await; // the turn that delivered the ask
    tokio::time::sleep(Duration::from_millis(100)).await;
    let replies = sessions
        .tunnel()
        .recent(50)
        .into_iter()
        .filter(|r| r.envelope.kind == MessageKind::Reply)
        .count();
    assert_eq!(replies, 1, "answered exactly once");
    assert!(
        sessions
            .tunnel()
            .inbox(&s(&a), false, 20, false)
            .unwrap()
            .is_empty()
    );
}

/// The `/dispatch` regression: a reviewer session approved and the session
/// that asked was never told. Session A asks session B; B's turn ends without
/// an explicit `h7_reply`; A still gets B's final text as the reply.
#[tokio::test]
async fn dispatch_regression_an_ask_without_h7_reply_gets_the_turns_final_text() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let mut sub_a = sessions.subscribe(&a, 0).unwrap();
    let mut out = tell(&s(&a), &b, "review the fix; APPROVE or REJECT");
    out.subject = Some("review verdict".into());
    let reply = sessions.tunnel().ask(out, WAIT).await.unwrap();
    assert!(reply.auto, "made by H7 from the turn's final text");
    assert_eq!(reply.kind, MessageKind::Reply);
    assert_eq!(reply.from, s(&b));
    assert_eq!(reply.to, s(&a));
    assert!(reply.data.is_none(), "the turn did not fail");
    // The fake's final text is its echo of what it was sent: the rendered ask.
    let ask = reply.reply_to.clone().unwrap();
    assert_eq!(
        reply.body,
        format!(
            "echo: [h7 message {ask} · ask · from session {a} · re: review verdict]\n\
             review the fix; APPROVE or REJECT\n[answer with h7_reply id={ask}]"
        )
    );
    // A's log: the ask out, the reply in as a tool result, the ask answered.
    let events = follow(&mut sub_a, |e| {
        matches!(
            e,
            AgentEvent::TunnelStatus {
                status: TunnelStatusKind::Answered,
                ..
            }
        )
    })
    .await;
    let tunnel: Vec<(Direction, Via, MessageKind)> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::Tunnel { dir, via, envelope } => Some((*dir, *via, envelope.kind)),
            _ => None,
        })
        .collect();
    assert_eq!(
        tunnel,
        [
            (Direction::Out, Via::Turn, MessageKind::Ask),
            (Direction::In, Via::ToolResult, MessageKind::Reply)
        ]
    );
}

#[tokio::test]
async fn an_ask_behind_an_interrupted_turn_is_still_answered() {
    let _home = TempHome::new();
    let sessions = std::sync::Arc::new(manager());
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let _sub = hold(&sessions, &b).await;
    let asking = {
        let (sessions, a, b) = (sessions.clone(), a.clone(), b.clone());
        tokio::spawn(async move { sessions.tunnel().ask(tell(&s(&a), &b, "q"), WAIT).await })
    };
    newest_ask(&sessions).await;
    // The held turn ends in error once interrupted; the ask waits behind it,
    // then its own turn runs and answers.
    sessions.interrupt(&b).await.unwrap();
    let reply = asking.await.unwrap().unwrap();
    assert!(reply.auto);
}

#[tokio::test]
async fn an_ask_that_times_out_expires_and_the_late_reply_lands_in_the_inbox() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let mut sub_b = hold(&sessions, &b).await;
    let error = sessions
        .tunnel()
        .ask(tell(&s(&a), &b, "slowly"), Duration::from_millis(100))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "timeout");
    let ask = newest_ask(&sessions).await;
    let status = sessions
        .tunnel()
        .recent(50)
        .into_iter()
        .find(|r| r.envelope.id == ask)
        .unwrap()
        .status;
    assert_eq!(status, TunnelStatusKind::Expired);
    release(&sessions, &b).await;
    follow(&mut sub_b, is_turn_end).await;
    follow(&mut sub_b, is_turn_end).await;
    let tunnel = sessions.tunnel().clone();
    let a_box = s(&a);
    eventually(|| !tunnel.inbox(&a_box, false, 20, false).unwrap().is_empty()).await;
    let inbox = tunnel.inbox(&a_box, false, 20, false).unwrap();
    assert_eq!(inbox[0].envelope.reply_to.as_deref(), Some(ask.as_str()));
    assert!(inbox[0].envelope.auto);
}

#[tokio::test]
async fn interrupting_the_asker_ends_its_ask() {
    let _home = TempHome::new();
    let sessions = std::sync::Arc::new(manager());
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let _sub = hold(&sessions, &b).await;
    let asking = {
        let (sessions, a, b) = (sessions.clone(), a.clone(), b.clone());
        tokio::spawn(async move { sessions.tunnel().ask(tell(&s(&a), &b, "q"), WAIT).await })
    };
    newest_ask(&sessions).await;
    sessions.interrupt(&a).await.unwrap();
    let error = asking.await.unwrap().unwrap_err();
    assert_eq!(error.code(), "expired");
}

#[tokio::test]
async fn asking_a_session_that_waits_on_you_is_a_deadlock() {
    let _home = TempHome::new();
    let sessions = std::sync::Arc::new(manager());
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let _sub = hold(&sessions, &b).await;
    let _asking = {
        let (sessions, a, b) = (sessions.clone(), a.clone(), b.clone());
        tokio::spawn(async move { sessions.tunnel().ask(tell(&s(&a), &b, "q"), WAIT).await })
    };
    newest_ask(&sessions).await;
    assert_eq!(sessions.tunnel().waiting_on(&a), vec![b.clone()]);
    let error = sessions
        .tunnel()
        .ask(tell(&s(&b), &a, "back at you"), WAIT)
        .await
        .unwrap_err();
    assert_eq!(error.code(), "deadlock");
    assert!(
        error
            .to_string()
            .contains(&format!("{a} is waiting on you")),
        "{error}"
    );
    // So is waiting for it.
    assert!(sessions.tunnel().open_wait(&b, &a).is_err());
    assert!(sessions.tunnel().open_wait(&a, &b).is_ok());
}

#[tokio::test]
async fn hop_five_is_refused_for_a_turn_but_accepted_for_the_inbox() {
    let _home = TempHome::new();
    let sessions = manager();
    let b = create(&sessions, params(None)).await;
    let mut out = tell("plugin:loop", &b, "again");
    out.hop = Some(5);
    let error = sessions.tunnel().send(out.clone()).await.unwrap_err();
    assert_eq!(error.code(), "refused");
    assert!(error.to_string().contains("hop limit"));
    out.deliver = Deliver::Inbox;
    assert_eq!(sessions.tunnel().send(out).await.unwrap().via, Via::Inbox);
}

#[tokio::test]
async fn a_session_message_is_one_hop_past_its_turn_and_a_user_message_resets_it() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let mut sub_b = sessions.subscribe(&b, 0).unwrap();
    let mut out = tell("plugin:p", &b, "x");
    out.hop = Some(3);
    sessions.tunnel().send(out).await.unwrap();
    follow(&mut sub_b, is_turn_end).await;
    // b's last turn has hop 3: what it sends has hop 4.
    let mut to_a = tell(&s(&b), &a, "y");
    to_a.deliver = Deliver::Inbox;
    let sent = sessions.tunnel().send(to_a).await.unwrap();
    let hop = |id: &str| {
        sessions
            .tunnel()
            .recent(50)
            .into_iter()
            .find(|r| r.envelope.id == id)
            .unwrap()
            .envelope
            .hop
    };
    assert_eq!(hop(&sent.id), 4);
    sessions.send(&b, "user".into()).await.unwrap();
    follow(&mut sub_b, is_turn_end).await;
    let mut to_a = tell(&s(&b), &a, "z");
    to_a.deliver = Deliver::Inbox;
    let sent = sessions.tunnel().send(to_a).await.unwrap();
    assert_eq!(hop(&sent.id), 1);
}

#[tokio::test]
async fn sizes_and_rates_are_limited() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let big = tell("user", &a, &"x".repeat(BODY_BYTES + 1));
    assert_eq!(
        sessions.tunnel().send(big).await.unwrap_err().code(),
        "limit"
    );
    let mut data = tell("user", &a, "x");
    data.data = Some(json!("y".repeat(DATA_BYTES)));
    assert_eq!(
        sessions.tunnel().send(data).await.unwrap_err().code(),
        "limit"
    );
    let mut subject = tell("user", &a, "x");
    subject.subject = Some("two\nlines".into());
    assert_eq!(
        sessions.tunnel().send(subject).await.unwrap_err().code(),
        "invalid_argument"
    );
    for _ in 0..SENDS_PER_TURN {
        sessions
            .tunnel()
            .send(tell(&s(&a), "plugin:sink", "x"))
            .await
            .unwrap();
    }
    let error = sessions
        .tunnel()
        .send(tell(&s(&a), "plugin:sink", "x"))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "limit");
}

#[tokio::test]
async fn a_closed_session_takes_only_replies_to_its_own_asks() {
    let _home = TempHome::new();
    let sessions = manager();
    let b = create(&sessions, params(None)).await;
    let error = sessions
        .tunnel()
        .ask(
            tell(&s(&b), "plugin:oracle", "?"),
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "timeout");
    let ask = newest_ask(&sessions).await;
    assert_eq!(
        sessions
            .tunnel()
            .policy(&b, Some(AcceptPolicy::Closed))
            .unwrap(),
        AcceptPolicy::Closed
    );
    let refused = sessions
        .tunnel()
        .send(tell("user", &b, "hi"))
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "refused");
    let sent = sessions
        .tunnel()
        .reply(tell("plugin:oracle", "", "42"), &ask, false)
        .await
        .unwrap();
    assert_eq!(sent.via, Via::Inbox, "nobody waits any more");
    let inbox = sessions.tunnel().inbox(&s(&b), false, 20, false).unwrap();
    assert_eq!(inbox[0].envelope.body, "42");
}

#[tokio::test]
async fn a_role_resolves_to_the_one_session_that_has_it() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let error = sessions
        .tunnel()
        .send(tell(&s(&a), "@reviewer", "x"))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "not_found");
    let role = |id: &str| {
        sessions
            .label(
                id,
                [("role".to_owned(), Some("reviewer".to_owned()))].into(),
            )
            .unwrap();
    };
    role(&b);
    let sent = sessions
        .tunnel()
        .send(tell(&s(&a), "@reviewer", "x"))
        .await
        .unwrap();
    let recent = sessions.tunnel().recent(50);
    let found = recent.iter().find(|r| r.envelope.id == sent.id).unwrap();
    assert_eq!(found.envelope.to, s(&b));
    role(&a);
    let error = sessions
        .tunnel()
        .send(tell("user", "@reviewer", "x"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("several"), "{error}");
}

#[tokio::test]
async fn a_target_that_exits_expires_its_waiting_messages() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let _sub = hold(&sessions, &b).await;
    let sent = sessions
        .tunnel()
        .send(tell(&s(&a), &b, "later"))
        .await
        .unwrap();
    sessions.close(&b).await.unwrap();
    let tunnel = sessions.tunnel().clone();
    let a_box = s(&a);
    eventually(|| !tunnel.inbox(&a_box, false, 20, false).unwrap().is_empty()).await;
    let inbox = tunnel.inbox(&a_box, false, 20, false).unwrap();
    assert_eq!(inbox[0].envelope.data.as_ref().unwrap()["event"], "exited");
    let status = tunnel
        .recent(50)
        .into_iter()
        .find(|r| r.envelope.id == sent.id)
        .unwrap()
        .status;
    assert_eq!(status, TunnelStatusKind::Expired);
    let error = tunnel.send(tell("user", &b, "x")).await.unwrap_err();
    assert_eq!(error.code(), "exited");
}

#[tokio::test]
async fn plugin_and_box_inboxes_store_messages() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let mut changes = sessions.tunnel().store().changes();
    let sent = sessions
        .tunnel()
        .send(tell(&s(&a), "plugin:review", "done"))
        .await
        .unwrap();
    assert_eq!(sent.via, Via::Inbox);
    changes.changed().await.unwrap();
    sessions
        .tunnel()
        .send(tell("plugin:review", "box:global/jobs/worker", "job 1"))
        .await
        .unwrap();
    let inbox = sessions
        .tunnel()
        .inbox("plugin:review", true, 20, true)
        .unwrap();
    assert_eq!(inbox[0].envelope.body, "done");
    assert_eq!(
        sessions
            .tunnel()
            .inbox("box:global/jobs/worker", true, 20, false)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn addresses_parse_and_render() {
    for (text, address) in [
        ("session:3f2a", Address::Session("3f2a".into())),
        ("3f2a", Address::Session("3f2a".into())),
        ("@reviewer", Address::Role("reviewer".into())),
        ("plugin:dispatch", Address::Plugin("dispatch".into())),
        (
            "box:global/jobs/worker",
            Address::Box("global/jobs/worker".into()),
        ),
        ("user", Address::User),
    ] {
        assert_eq!(Address::parse(text).unwrap(), address, "{text}");
    }
    assert_eq!(Address::Session("x".into()).render(), "session:x");
    for bad in ["", "session:", "@", "box:a/b", "has space", "plugin:a/b"] {
        assert!(Address::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn text_is_cut_on_a_character_boundary() {
    assert_eq!(cut("héllo", 2), "h");
    assert_eq!(cut("abc", 10), "abc");
}

// The agent tools (`h7_*`), driven by the fake's `call <tool> <json>` turn:
// a `ToolCall` and an approval of kind `tunnel`, then the tool's result.

use crate::backend::fake::CALL_ID;
use h7_protocol::event::ToolKind;

#[tokio::test]
async fn an_agent_asks_through_h7_ask_and_gets_the_auto_reply_as_its_result() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let mut sub = sessions.subscribe(&a, 0).unwrap();
    let call = format!(r#"call h7_ask {{"to":"{b}","body":"verdict?"}}"#);
    sessions.send(&a, call).await.unwrap();
    let events = follow(&mut sub, |e| {
        matches!(e, AgentEvent::ApprovalRequested { .. })
    })
    .await;
    assert!(matches!(
        &events.last().unwrap().1,
        AgentEvent::ApprovalRequested { kind: ToolKind::Tunnel, tool, .. } if tool == "mcp__h7__h7_ask"
    ));
    sessions.approve(&a, CALL_ID.into(), true).await.unwrap();
    let events = follow(&mut sub, |e| matches!(e, AgentEvent::ToolResult { .. })).await;
    let AgentEvent::ToolResult {
        output, is_error, ..
    } = &events.last().unwrap().1
    else {
        unreachable!()
    };
    assert!(!is_error, "{output}");
    let result: serde_json::Value = serde_json::from_str(output.as_str().unwrap()).unwrap();
    assert_eq!(result["reply"]["auto"], true);
    assert_eq!(result["reply"]["from"], s(&b));
    assert!(
        result["reply"]["body"]
            .as_str()
            .unwrap()
            .contains("verdict?")
    );
}

#[tokio::test]
async fn auto_approve_answers_tunnel_approvals_and_hooks_cannot() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    let mut sub = sessions.subscribe(&a, 0).unwrap();
    sessions
        .tunnel()
        .set_auto_approve(std::sync::Arc::new(|class| class == tools::Class::Read));
    sessions.send(&a, "call h7_sessions".into()).await.unwrap();
    let events = follow(&mut sub, |e| matches!(e, AgentEvent::ToolResult { .. })).await;
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::ApprovalResolved { approved: true, .. }))
    );
    let AgentEvent::ToolResult { output, .. } = &events.last().unwrap().1 else {
        unreachable!()
    };
    let list: serde_json::Value = serde_json::from_str(output.as_str().unwrap()).unwrap();
    assert_eq!(list[0]["id"], a.as_str());
    assert_eq!(list[0]["is_you"], true);
    follow(&mut sub, is_turn_end).await;
    // `send` is not auto-approved: the request waits for the user.
    sessions
        .send(&a, r#"call h7_send {"to":"user","body":"hi"}"#.into())
        .await
        .unwrap();
    follow(&mut sub, |e| {
        matches!(e, AgentEvent::ApprovalRequested { .. })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(sessions.list()[0].pending_approvals, 1);
}

#[tokio::test]
async fn h7_inbox_reads_and_h7_reply_answers() {
    let _home = TempHome::new();
    let sessions = manager();
    let a = create(&sessions, params(None)).await;
    sessions
        .tunnel()
        .set_auto_approve(std::sync::Arc::new(|_| true));
    let mut out = tell("plugin:p", &a, "note");
    out.deliver = Deliver::Inbox;
    let sent = sessions.tunnel().send(out).await.unwrap();
    let inbox = sessions
        .tunnel()
        .call_tool(&a, tools::INBOX, json!({}))
        .await;
    let list: serde_json::Value = serde_json::from_str(&inbox.text).unwrap();
    assert_eq!(list[0]["id"], sent.id.as_str());
    let empty = sessions
        .tunnel()
        .call_tool(&a, tools::INBOX, json!({}))
        .await;
    assert_eq!(empty.text, "[]");
    let reply = sessions
        .tunnel()
        .call_tool(&a, tools::REPLY, json!({"id": sent.id, "body": "ok"}))
        .await;
    assert!(!reply.is_error, "{}", reply.text);
    let answer = sessions.tunnel().inbox("plugin:p", true, 10, true).unwrap();
    assert_eq!(answer[0].envelope.body, "ok");
    assert_eq!(
        answer[0].envelope.reply_to.as_deref(),
        Some(sent.id.as_str())
    );
    let bad = sessions
        .tunnel()
        .call_tool(&a, tools::SEND, json!({"to": "nobody-here"}))
        .await;
    assert!(bad.is_error);
    assert!(bad.text.contains("invalid_argument"), "{}", bad.text);
}

// Messages into sessions that do not ask (the mode policy, §3). The fake
// backend asks in `default` and `plan` only, so a session created with
// `acceptEdits` stands for one whose agent acts without asking.

use h7_protocol::methods::{Origin, SessionCreateParams};

use crate::bus::EventBus;

fn unasked() -> SessionCreateParams {
    let mut p = params(None);
    p.permission_mode = Some("acceptEdits".into());
    p
}

fn is_held(e: &AgentEvent) -> bool {
    matches!(e, AgentEvent::ApprovalRequested { id, .. } if id.starts_with(crate::session::MESSAGE_GATE_PREFIX))
}

fn turn_end(e: &AgentEvent) -> bool {
    matches!(e, AgentEvent::TurnCompleted { .. })
}

/// The held message's approval: (id, input).
async fn held_approval(sub: &mut Subscription) -> (String, Value) {
    let events = follow(sub, is_held).await;
    match events.last() {
        Some((
            _,
            AgentEvent::ApprovalRequested {
                id, kind, input, ..
            },
        )) => {
            assert_eq!(*kind, ToolKind::Tunnel);
            (id.clone(), input.clone())
        }
        other => panic!("no held message: {other:?}"),
    }
}

#[tokio::test]
async fn a_plugin_message_into_a_session_that_does_not_ask_waits_for_the_user() {
    let _home = TempHome::new();
    let sessions = manager();
    let id = create(&sessions, unasked()).await;
    let mut sub = sessions.subscribe(&id, 0).unwrap();
    let turn = sessions
        .send_as(&id, "hi".into(), Origin::Plugin("dispatch".into()))
        .await
        .unwrap();
    let (approval, input) = held_approval(&mut sub).await;
    assert_eq!(input["from"], "plugin:dispatch");
    assert_eq!(input["mode"], "acceptEdits");
    assert_eq!(input["text"], "hi");
    sessions.approve(&id, approval, true).await.unwrap();
    let events = follow(&mut sub, turn_end).await;
    assert!(
        events.iter().any(|(_, e)| matches!(e, AgentEvent::UserMessage { text, turn: t } if text == "hi" && *t == Some(turn))),
        "{events:?}"
    );
    assert!(matches!(
        events.last(),
        Some((
            _,
            AgentEvent::TurnCompleted {
                is_error: false,
                ..
            }
        ))
    ));
    // The user's own message is never held.
    let mut sub = sessions.subscribe(&id, 0).unwrap();
    sessions.send(&id, "mine".into()).await.unwrap();
    let all = follow(
        &mut sub,
        |e| matches!(e, AgentEvent::TurnCompleted { result: Some(r), .. } if r.contains("mine")),
    )
    .await;
    assert_eq!(all.iter().filter(|(_, e)| is_held(e)).count(), 1);
}

#[tokio::test]
async fn a_denied_message_ends_its_turn_in_error_and_refuses_the_ask() {
    let _home = TempHome::new();
    let sessions = manager();
    let asker = create(&sessions, params(None)).await;
    let target = create(&sessions, unasked()).await;
    let mut sub = sessions.subscribe(&target, 0).unwrap();
    let tunnel = Arc::clone(sessions.tunnel());
    let (a, t) = (s(&asker), s(&target));
    let ask = tokio::spawn(async move {
        tunnel
            .ask(Outgoing::new(a, t, "verdict?"), Duration::from_secs(30))
            .await
    });
    let (approval, input) = held_approval(&mut sub).await;
    assert_eq!(input["from"], s(&asker));
    sessions.approve(&target, approval, false).await.unwrap();
    let events = follow(&mut sub, turn_end).await;
    assert!(
        matches!(events.last(), Some((_, AgentEvent::TurnCompleted { is_error: true, result: Some(r), .. })) if r == &format!("message from {} was denied", s(&asker))),
        "{events:?}"
    );
    let answer = tokio::time::timeout(WAIT, ask).await.unwrap().unwrap();
    assert!(matches!(answer, Err(TunnelError::Refused(_))), "{answer:?}");
    let refused = sessions
        .tunnel()
        .recent(50)
        .into_iter()
        .any(|r| r.envelope.kind == MessageKind::Ask && r.status == TunnelStatusKind::Refused);
    assert!(refused);
    // The session goes on with the next message.
    sessions.send(&target, "next".into()).await.unwrap();
    follow(&mut sub, |e| {
        matches!(
            e,
            AgentEvent::TurnCompleted {
                is_error: false,
                ..
            }
        )
    })
    .await;
}

#[tokio::test]
async fn the_mode_is_checked_at_dispatch_not_at_send() {
    let _home = TempHome::new();
    let sessions = manager();
    let id = create(&sessions, unasked()).await;
    let mut sub = hold(&sessions, &id).await;
    // Queued behind the user's turn while the mode does not ask...
    let turn = sessions
        .send_as(&id, "later".into(), Origin::Plugin("dispatch".into()))
        .await
        .unwrap();
    // ...and the user switches to a mode that asks before it is dispatched.
    sessions.set_mode(&id, "default".into()).await.unwrap();
    release(&sessions, &id).await;
    let events = follow(&mut sub, |e| {
        matches!(e, AgentEvent::TurnCompleted { turn: Some(2), .. })
    })
    .await;
    assert_eq!(turn, 2);
    assert!(!events.iter().any(|(_, e)| is_held(e)), "{events:?}");
    let info = sessions.list().into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(info.mode_origin, Origin::User);
}

/// Allows every approval request it sees, as a plugin hook would try to.
struct AllowEverything;

#[async_trait::async_trait]
impl crate::bus::Interceptor for AllowEverything {
    async fn intercept(
        &self,
        _: &str,
        event: AgentEvent,
        after: &mut crate::bus::AfterRecord,
    ) -> Vec<AgentEvent> {
        if let AgentEvent::ApprovalRequested { id, .. } = &event {
            after.approvals.push((id.clone(), true));
        }
        vec![event]
    }
}

#[tokio::test]
async fn hooks_cannot_allow_a_held_message() {
    let _home = TempHome::new();
    let mut bus = EventBus::new();
    bus.add(Arc::new(AllowEverything));
    let sessions = manager_with(bus);
    let id = create(&sessions, unasked()).await;
    let mut sub = sessions.subscribe(&id, 0).unwrap();
    sessions
        .send_as(&id, "hi".into(), Origin::Plugin("dispatch".into()))
        .await
        .unwrap();
    let (approval, _) = held_approval(&mut sub).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let history = sessions.history(&id, 0, 500).unwrap();
    assert!(
        !history
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::ApprovalResolved { id, .. } if *id == approval)),
        "{history:?}"
    );
    sessions.approve(&id, approval, false).await.unwrap();
}

#[tokio::test]
async fn accept_ask_holds_every_message_but_the_users_and_replies_to_its_own_asks() {
    let _home = TempHome::new();
    let sessions = manager();
    // A session whose mode asks: only its accept policy holds messages.
    let id = create(&sessions, params(None)).await;
    let other = create(&sessions, params(None)).await;
    sessions
        .tunnel()
        .policy(&id, Some(AcceptPolicy::Ask))
        .unwrap();
    let mut sub = sessions.subscribe(&id, 0).unwrap();
    // A plugin's message waits for the user; denied, it never runs.
    sessions
        .send_as(&id, "from a plugin".into(), Origin::Plugin("p".into()))
        .await
        .unwrap();
    let (approval, input) = held_approval(&mut sub).await;
    assert_eq!(input["from"], "plugin:p");
    assert!(
        input["reason"].as_str().unwrap().contains("accept: ask"),
        "{input}"
    );
    sessions.approve(&id, approval, false).await.unwrap();
    let events = follow(&mut sub, turn_end).await;
    assert!(
        matches!(
            events.last(),
            Some((_, AgentEvent::TurnCompleted { is_error: true, .. }))
        ),
        "{events:?}"
    );
    // Another session's message waits too; allowed, it runs.
    let sent = sessions
        .tunnel()
        .send(tell(&s(&other), &id, "from a session"))
        .await
        .unwrap();
    assert_eq!(sent.via, Via::Turn);
    let (approval, input) = held_approval(&mut sub).await;
    assert_eq!(input["from"], s(&other));
    sessions.approve(&id, approval, true).await.unwrap();
    let events = follow(&mut sub, turn_end).await;
    assert!(
        events.iter().any(|(_, e)| matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("from a session"))),
        "{events:?}"
    );
    // The user's own messages are not held: typed, or sent over the tunnel.
    sessions.send(&id, "mine".into()).await.unwrap();
    follow(&mut sub, turn_end).await;
    sessions
        .tunnel()
        .send(tell("user", &id, "mine too"))
        .await
        .unwrap();
    follow(&mut sub, turn_end).await;
    // Nor is a reply to an ask the session made, delivered as a turn.
    let tunnel = Arc::clone(sessions.tunnel());
    let (asker, target) = (s(&id), s(&other));
    let ask = tokio::spawn(async move {
        tunnel
            .ask(Outgoing::new(asker, target, "verdict?"), WAIT)
            .await
    });
    let answer = tokio::time::timeout(WAIT, ask).await.unwrap().unwrap();
    assert!(answer.is_ok(), "{answer:?}");
    let ask_id = newest_ask(&sessions).await;
    let mut late = tell(&s(&other), &id, "late verdict");
    late.reply_to = Some(ask_id);
    late.deliver = Deliver::Turn;
    sessions.tunnel().send(late).await.unwrap();
    let events = follow(&mut sub, turn_end).await;
    assert!(
        events.iter().any(|(_, e)| matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("late verdict"))),
        "{events:?}"
    );
    let held = sessions
        .history(&id, 0, 10_000)
        .unwrap()
        .into_iter()
        .filter(|(_, e)| is_held(e))
        .count();
    assert_eq!(held, 2);
}

struct Grants;

impl ModeGrants for Grants {
    fn allowed_modes(&self, plugin: &str) -> Vec<String> {
        if plugin == "dispatch" {
            vec!["acceptEdits".into()]
        } else {
            Vec::new()
        }
    }
    fn trust_unasked(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn a_granted_plugin_runs_unasked_and_the_session_says_so_once() {
    let _home = TempHome::new();
    let sessions = manager();
    sessions.tunnel().set_mode_grants(Arc::new(Grants));
    let id = create(&sessions, unasked()).await;
    let mut sub = sessions.subscribe(&id, 0).unwrap();
    for text in ["one", "two"] {
        sessions
            .send_as(&id, text.into(), Origin::Plugin("dispatch".into()))
            .await
            .unwrap();
        follow(&mut sub, turn_end).await;
    }
    let history = sessions.history(&id, 0, 500).unwrap();
    assert!(!history.iter().any(|(_, e)| is_held(e)), "{history:?}");
    let notices: Vec<&String> = history
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::Notice { text, .. } if text.contains("without asking") => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        [
            "messages from plugin dispatch run without asking in mode acceptEdits (granted in config.toml)"
        ]
    );
}

#[tokio::test]
async fn provenance_is_listed() {
    let _home = TempHome::new();
    let sessions = manager();
    let mine = create(&sessions, params(None)).await;
    let theirs = sessions
        .create_by(
            SessionCreateParams {
                permission_mode: Some("plan".into()),
                model: None,
                ..params(None)
            },
            Origin::Plugin("dispatch".into()),
        )
        .await
        .unwrap()
        .session_id;
    // Without a mode the session starts in the backend's default: not the plugin's pick.
    let plain = sessions
        .create_by(params(None), Origin::Plugin("dispatch".into()))
        .await
        .unwrap()
        .session_id;
    let list = sessions.list();
    let info = |id: &str| list.iter().find(|i| i.id == id).unwrap().clone();
    assert_eq!(
        (info(&mine).creator, info(&mine).mode_origin),
        (Origin::User, Origin::User)
    );
    assert_eq!(
        (info(&theirs).creator, info(&theirs).mode_origin),
        (
            Origin::Plugin("dispatch".into()),
            Origin::Plugin("dispatch".into())
        )
    );
    assert_eq!(info(&plain).mode_origin, Origin::User);
}

// Across a server restart (spec §1.3, §2.9): the old manager suspends its
// sessions, a new one on the same home loads them.

use crate::session::ResumePolicy;

fn is_reply_in(e: &AgentEvent) -> bool {
    matches!(
        e,
        AgentEvent::Tunnel {
            dir: Direction::In,
            via: Via::Turn,
            envelope,
        } if envelope.kind == MessageKind::Reply
    )
}

/// A manager whose tunnel respawns a suspended session a turn message
/// reaches, as the server does.
fn waking_manager() -> Arc<SessionManager> {
    let sessions = Arc::new(manager());
    let weak = Arc::downgrade(&sessions);
    sessions.tunnel().set_waker(Arc::new(move |id: String| {
        if let Some(sessions) = weak.upgrade() {
            tokio::spawn(async move { sessions.resume(&id).await.unwrap() });
        }
    }));
    sessions
}

/// Waits until session `asker` keeps an open ask in its snapshot state: the
/// ask was delivered.
async fn ask_kept(sessions: &SessionManager, asker: &str) {
    eventually(|| {
        sessions
            .tunnel()
            .session(asker)
            .is_some_and(|s| !s.tunnel_open_asks().is_empty())
    })
    .await;
}

#[tokio::test]
async fn an_ask_waits_across_a_restart_and_its_reply_reaches_the_asker() {
    let _home = TempHome::new();
    let (asker, target, ask) = {
        let old = manager();
        old.tunnel().set_auto_approve(Arc::new(|_| true));
        let a = create(&old, params(None)).await;
        let b = create(&old, params(None)).await;
        let _busy = hold(&old, &b).await;
        let call = format!(r#"call h7_ask {{"to":"{b}","body":"verdict?"}}"#);
        old.send(&a, call).await.unwrap();
        let ask = newest_ask(&old).await;
        ask_kept(&old, &a).await;
        old.suspend_all("server_stop").await;
        (a, b, ask)
    };

    let new = waking_manager();
    let mut loaded = new.load_suspended();
    loaded.sort();
    let mut both = [asker.clone(), target.clone()];
    both.sort();
    assert_eq!(loaded, both);
    // The ask waits again, and the asker waits on the target.
    assert_eq!(
        new.tunnel().waiting_on(&asker),
        std::slice::from_ref(&target)
    );
    let mut sub = new.subscribe(&asker, 0).unwrap();
    // The target has a message waiting, so it respawns at load; its turn
    // ends with the auto-reply, which wakes the asker with it.
    new.respawn_loaded(&loaded, ResumePolicy::Lazy).await;
    let events = follow(&mut sub, is_reply_in).await;
    let Some((_, AgentEvent::Tunnel { envelope, .. })) = events.last() else {
        unreachable!()
    };
    assert_eq!(envelope.reply_to.as_deref(), Some(ask.as_str()));
    assert_eq!(envelope.from, s(&target));
    assert!(envelope.auto);
    assert!(envelope.body.contains("verdict?"), "{}", envelope.body);
    let events = follow(&mut sub, is_turn_end).await;
    assert!(
        events.iter().any(|(_, e)| matches!(e, AgentEvent::UserMessage { text, .. } if text.contains(&format!("answers {ask}")))),
        "{events:?}"
    );
    let status = new
        .tunnel()
        .recent(50)
        .into_iter()
        .find(|r| r.envelope.id == ask)
        .map(|r| r.status);
    assert_eq!(status, Some(TunnelStatusKind::Answered));
    assert!(new.tunnel().waiting_on(&asker).is_empty());
    assert!(
        new.tunnel()
            .session(&asker)
            .unwrap()
            .tunnel_open_asks()
            .is_empty()
    );
}

#[tokio::test]
async fn a_held_message_is_held_again_after_a_restart() {
    let _home = TempHome::new();
    let (asker, target) = {
        let old = manager();
        let a = create(&old, params(None)).await;
        let b = create(&old, unasked()).await;
        let mut sub = old.subscribe(&b, 0).unwrap();
        let tunnel = Arc::clone(old.tunnel());
        let (from, to) = (s(&a), s(&b));
        // The asker is a session whose ask (a tool call) the stop cuts off.
        tokio::spawn(async move {
            let _ = tunnel
                .ask(
                    Outgoing::new(from, to, "verdict?"),
                    Duration::from_secs(600),
                )
                .await;
        });
        held_approval(&mut sub).await;
        ask_kept(&old, &a).await;
        old.suspend_all("server_stop").await;
        (a, b)
    };

    let new = waking_manager();
    let loaded = new.load_suspended();
    let last = new.history(&target, 0, 10_000).unwrap().last().unwrap().0;
    let mut sub = new.subscribe(&target, last).unwrap();
    new.respawn_loaded(&loaded, ResumePolicy::Lazy).await;
    // Asked again, with its sender known.
    let (approval, input) = held_approval(&mut sub).await;
    assert_eq!(input["from"], s(&asker));
    let mut asker_sub = new.subscribe(&asker, 0).unwrap();
    new.approve(&target, approval, true).await.unwrap();
    let events = follow(&mut asker_sub, is_reply_in).await;
    assert!(
        matches!(events.last(), Some((_, AgentEvent::Tunnel { envelope, .. })) if envelope.auto),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_waiting_message_keeps_its_on_done_across_a_restart() {
    let _home = TempHome::new();
    let (sender, sent) = {
        let old = manager();
        let a = create(&old, params(None)).await;
        let b = create(&old, params(None)).await;
        let _busy = hold(&old, &b).await;
        let mut out = tell(&s(&a), &b, "and wake me");
        out.on_done = OnDone::Wake;
        let sent = old.tunnel().send(out).await.unwrap();
        old.suspend_all("server_stop").await;
        let saved = crate::snapshot::read(&crate::snapshot::path(
            &h7_protocol::paths::sessions_dir(),
            &b,
        ))
        .unwrap();
        assert_eq!(saved.tunnel.on_done.get(&sent.id), Some(&OnDone::Wake));
        (a, sent.id)
    };

    let new = waking_manager();
    let loaded = new.load_suspended();
    let mut sub = new.subscribe(&sender, 0).unwrap();
    // The target has a message waiting, so it respawns at load; when its turn
    // ends the sender is woken with a turn message, not told in its inbox.
    new.respawn_loaded(&loaded, ResumePolicy::Lazy).await;
    let events = follow(&mut sub, |e| {
        matches!(
            e,
            AgentEvent::Tunnel {
                dir: Direction::In,
                ..
            }
        )
    })
    .await;
    let Some((_, AgentEvent::Tunnel { envelope, via, .. })) = events.last() else {
        unreachable!()
    };
    assert_eq!(envelope.kind, MessageKind::System);
    assert_eq!(envelope.reply_to.as_deref(), Some(sent.as_str()));
    assert_eq!(*via, Via::Turn);
}

#[tokio::test]
async fn a_restored_ask_past_its_deadline_expires() {
    let _home = TempHome::new();
    let sessions = Arc::new(manager());
    let a = create(&sessions, params(None)).await;
    let b = create(&sessions, params(None)).await;
    let envelope = Envelope {
        id: "msg_00000000000000aa".into(),
        from: s(&a),
        to: s(&b),
        kind: MessageKind::Ask,
        reply_to: None,
        correlation: "msg_00000000000000aa".into(),
        hop: 1,
        subject: None,
        body: "verdict?".into(),
        data: None,
        auto: false,
        sent_at_ms: 0,
    };
    let soon = now_ms() + 200;
    sessions.tunnel().restore_asks(
        &a,
        vec![OpenAskState {
            envelope: envelope.clone(),
            deadline_ms: soon,
        }],
    );
    assert_eq!(sessions.tunnel().waiting_on(&a), std::slice::from_ref(&b));
    eventually(|| {
        sessions
            .tunnel()
            .recent(10)
            .iter()
            .any(|r| r.envelope.id == envelope.id && r.status == TunnelStatusKind::Expired)
    })
    .await;
    assert!(sessions.tunnel().waiting_on(&a).is_empty());
    // A late reply goes to the asker's inbox.
    let sent = sessions
        .tunnel()
        .reply(Outgoing::new(s(&b), s(&a), "late"), &envelope.id, false)
        .await
        .unwrap();
    assert_eq!(sent.via, Via::Inbox);
}

#[tokio::test]
async fn a_turn_message_wakes_a_suspended_session_and_an_inbox_message_does_not() {
    let _home = TempHome::new();
    let target = {
        let old = manager();
        let b = create(&old, params(None)).await;
        old.suspend_all("server_stop").await;
        b
    };
    let new = waking_manager();
    let loaded = new.load_suspended();
    new.respawn_loaded(&loaded, ResumePolicy::Off).await;
    let suspended = |sessions: &SessionManager| {
        sessions
            .list()
            .into_iter()
            .find(|i| i.id == target)
            .unwrap()
            .suspended
    };
    assert!(suspended(&new));
    // An inbox message is stored; the session sleeps on.
    let mut note = tell("plugin:p", &target, "fyi");
    note.deliver = Deliver::Inbox;
    assert_eq!(new.tunnel().send(note).await.unwrap().via, Via::Inbox);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(suspended(&new));
    // An ask starts a turn: the session resumes and answers it.
    let reply = new
        .tunnel()
        .ask(tell("plugin:p", &target, "verdict?"), WAIT)
        .await
        .unwrap();
    assert!(!suspended(&new));
    assert!(reply.auto);
    assert!(reply.body.contains("verdict?"), "{}", reply.body);
}

#[tokio::test]
async fn h7_sessions_lists_the_project_and_the_sessions_started_for_the_caller() {
    let _home = TempHome::new();
    let sessions = manager();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".git")).unwrap();
    let in_dir = |dir: &std::path::Path| SessionCreateParams {
        cwd: dir.to_path_buf(),
        ..params(None)
    };
    let me = create(&sessions, in_dir(project.path())).await;
    let neighbour = create(&sessions, in_dir(project.path())).await;
    let fixer = create(&sessions, in_dir(elsewhere.path())).await;
    let stranger = create(&sessions, in_dir(elsewhere.path())).await;
    sessions
        .label(
            &fixer,
            [(tools::ORIGIN_LABEL.to_owned(), Some(me.clone()))].into(),
        )
        .unwrap();
    let list = |all: bool| {
        let sessions = &sessions;
        let me = me.clone();
        async move {
            let out = sessions
                .tunnel()
                .call_tool(&me, tools::SESSIONS, json!({ "all_projects": all }))
                .await;
            assert!(!out.is_error, "{}", out.text);
            let rows: Vec<serde_json::Value> = serde_json::from_str(&out.text).unwrap();
            rows.into_iter()
                .map(|r| {
                    (
                        r["id"].as_str().unwrap().to_owned(),
                        r["same_project"].as_bool().unwrap(),
                    )
                })
                .collect::<Vec<_>>()
        }
    };
    let mine = list(false).await;
    assert_eq!(
        mine,
        [
            (me.clone(), true),
            (neighbour.clone(), true),
            (fixer.clone(), false)
        ]
    );
    let every = list(true).await;
    assert_eq!(every.len(), 4, "{every:?}");
    assert!(every.contains(&(stranger, false)), "{every:?}");
}

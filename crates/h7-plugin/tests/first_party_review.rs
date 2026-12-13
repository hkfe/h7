//! The first-party `review` plugin (`h7-plugins/plugins-source/review/`), installed whole into a
//! temporary home and approved, against the fake backend and real git repositories. H7 ships
//! none of it: it is an optional install. The fake agent echoes what it is sent, so a reviewer's
//! reply is its prompt; the user's focus note comes last in the prompt, which lets a test choose
//! the findings and the verdict.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

use h7_protocol::event::AgentEvent;
use h7_protocol::methods::SessionInfo;
use h7_protocol::tunnel::{Direction, Envelope, MessageKind, Via};
use support::Harness;

/// Every `UserMessage` text of the session, oldest first.
async fn messages(h: &Harness, session: &str) -> Vec<String> {
    h.all_events(session)
        .await
        .into_iter()
        .filter_map(|e| match e {
            AgentEvent::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// The newest notice of the session (any level) that contains `needle`.
async fn notice(h: &Harness, session: &str, needle: &str) -> String {
    h.until(&format!("a notice with {needle:?}"), || {
        h.events
            .lock()
            .unwrap()
            .get(session)
            .into_iter()
            .flatten()
            .rev()
            .find_map(|e| match e {
                AgentEvent::Notice { text, .. } if text.contains(needle) => {
                    Some(support::unnamed(text))
                }
                _ => None,
            })
    })
    .await
}

/// The first tunnel envelope from the plugin that reached `session` with `needle` in its body.
async fn told(h: &Harness, session: &str, needle: &str) -> (Via, Envelope) {
    let found = |e: &AgentEvent| match e {
        AgentEvent::Tunnel {
            dir: Direction::In,
            via,
            envelope,
        } if envelope.from == "plugin:review" && envelope.body.contains(needle) => {
            Some((*via, (**envelope).clone()))
        }
        _ => None,
    };
    let events = h.wait_event(session, |e| found(e).is_some()).await;
    events.iter().find_map(found).unwrap()
}

async fn reviewer_of(h: &Harness, author: &str) -> SessionInfo {
    let reviewer = h
        .wait_session(|s| {
            s.labels.get("role").map(String::as_str) == Some("reviewer")
                && s.labels.get("review-of").map(String::as_str) == Some(author)
        })
        .await;
    h.watch(&reviewer.id).await;
    h.wait_event(&reviewer.id, |e| {
        matches!(e, AgentEvent::UserMessage { .. })
    })
    .await;
    reviewer
}

fn edit(dir: &Path, text: &str) {
    std::fs::write(dir.join("f.txt"), text).unwrap();
}

#[tokio::test]
async fn a_review_of_uncommitted_work_without_a_verdict() {
    let h = Harness::start_first_party(&["review"]).await;
    let repo = h.git_repo("main");
    edit(&repo, "changed line\n");
    std::fs::write(repo.join("new.rs"), "fn x() {}\n").unwrap();
    let s = h.session_in(&repo).await;

    h.run_command(&s, "review", "").await.unwrap();
    assert!(
        notice(&h, &s, "is reviewing")
            .await
            .starts_with("review: session ")
    );
    let reviewer = reviewer_of(&h, &s).await;
    assert_eq!(reviewer.backend, "fake");
    // Plugins never pick a mode: the backend's default, asking one.
    assert_eq!(reviewer.mode, None);
    let said = notice(&h, &s, "no verdict").await;
    assert!(said.contains("(round 1)"), "{said}");
    // The author hears the outcome too, in its inbox: no turn is spent on it.
    let (via, outcome) = told(&h, &s, "gave no clear verdict").await;
    assert_eq!((via, outcome.kind), (Via::Inbox, MessageKind::Tell));

    // The prompt is an AgentTunnel ask from the plugin.
    let asked = messages(&h, &reviewer.id).await;
    let prompt = asked.last().unwrap();
    assert!(prompt.starts_with("[h7 message msg_"), "{prompt}");
    assert!(prompt.contains("· ask · from plugin"), "{prompt}");
    assert!(prompt.contains("Review this change."), "{prompt}");
    assert!(prompt.contains("the uncommitted changes"), "{prompt}");
    assert!(prompt.contains("+changed line"), "{prompt}");
    assert!(
        prompt.contains("New files not shown in the diff (read them): new.rs"),
        "{prompt}"
    );
    h.wait_status(&s, |segs| segs.iter().any(|seg| seg.text == "review ?"))
        .await;

    // A second review reuses the reviewer; reset closes it.
    h.run_command(&s, "review", "").await.unwrap();
    h.until("the second prompt", || {
        h.events
            .lock()
            .unwrap()
            .get(&reviewer.id)
            .map(|events| {
                events
                    .iter()
                    .filter(|e| matches!(e, AgentEvent::UserMessage { .. }))
                    .count()
            })
            .filter(|n| *n >= 2)
    })
    .await;
    notice(&h, &s, "no verdict").await;
    h.wait_session(|i| i.id == reviewer.id && i.state != h7_protocol::event::SessionState::Running)
        .await;
    // The review's workflow ends just after the notice (it tells the author first): until then
    // reset refuses, so ask again until it is over.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match h.run_command(&s, "review", "reset").await {
            Ok(()) => break,
            Err(e) if e.message.contains("a review is running") => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the review never ended"
                );
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!(h.last_notice(&s).await, "closed 1 reviewer session");
    h.finish().await;
}

#[tokio::test]
async fn findings_go_back_with_loop_and_an_unchanged_change_stops_it() {
    let h = Harness::start_first_party(&["review"]).await;
    let repo = h.git_repo("main");
    h.git(&repo, &["checkout", "-q", "-b", "feature"]);
    edit(&repo, "on a branch\n");
    h.git(&repo, &["add", "f.txt"]);
    h.git(
        &repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "feature",
        ],
    );
    let s = h.session_in(&repo).await;

    h.run_command(
        &s,
        "review",
        "--loop 3 check the edge cases\n- src/lib.rs:3: off by one at the end\nVERDICT: CHANGES",
    )
    .await
    .unwrap();
    let said = notice(&h, &s, "changes requested").await;
    assert_eq!(
        said,
        "review: changes requested, 1 finding (round 1)\n  src/lib.rs:3: off by one at the end"
    );
    let reviewer = reviewer_of(&h, &s).await;
    let prompt = messages(&h, &reviewer.id).await.last().unwrap().clone();
    assert!(prompt.contains("since this branch left main"), "{prompt}");
    assert!(prompt.contains("+on a branch"), "{prompt}");

    // The findings reach the author as an ask over the tunnel; its turn's end answers it.
    let (via, asked) = told(&h, &s, "the reviewer asks for changes").await;
    assert_eq!((via, asked.kind), (Via::Turn, MessageKind::Ask));
    let events = h
        .wait_event(&s, |e| {
            matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("the reviewer asks for changes"))
        })
        .await;
    let handback = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::UserMessage { text, .. } if text.contains("asks for changes") => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(
        handback.contains("- src/lib.rs:3: off by one at the end"),
        "{handback}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::Tunnel {
                dir: Direction::In,
                ..
            }
        )),
        "{events:?}"
    );
    // The fake author changes nothing, so the loop ends instead of reviewing the same diff.
    let stopped = notice(&h, &s, "changed nothing").await;
    assert!(stopped.contains("stopped after round 1"), "{stopped}");
    let (via, _) = told(&h, &s, "nothing changed since the findings").await;
    assert_eq!(via, Via::Inbox);
    h.wait_status(&s, |segs| segs.iter().any(|seg| seg.text == "review ✗ 1"))
        .await;
    h.finish().await;
}

#[tokio::test]
async fn an_approval_ends_the_review_and_send_forwards_findings() {
    let h = Harness::start_first_party(&["review"]).await;
    let repo = h.git_repo("main");
    let s = h.session_in(&repo).await;
    let error = h.run_command(&s, "review", "").await.unwrap_err();
    assert!(error.message.contains("nothing to review"), "{error:?}");

    edit(&repo, "fixed\n");
    h.run_command(&s, "review", "--loop all good?\nVERDICT: APPROVE")
        .await
        .unwrap();
    assert_eq!(
        notice(&h, &s, "approved").await,
        "review: approved (round 1)"
    );
    // The regression the tunnel fixes: the session under review is told of the approval.
    let (via, approved) = told(&h, &s, "approved the change").await;
    assert_eq!(via, Via::Inbox);
    assert_eq!(
        approved.data.as_ref().and_then(|d| d["verdict"].as_str()),
        Some("approve")
    );
    h.wait_status(&s, |segs| segs.iter().any(|seg| seg.text == "review ✓"))
        .await;

    // Without --loop the findings stay with the user until /review send.
    h.run_command(&s, "review", "look\nx.rs:9: unused\nVERDICT: CHANGES")
        .await
        .unwrap();
    notice(&h, &s, "changes requested").await;
    let sent = loop {
        match h.run_command(&s, "review", "send").await {
            Ok(()) => break h.last_notice(&s).await,
            Err(error) if error.message.contains("a review is running") => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(error) => panic!("{error:?}"),
        }
    };
    assert_eq!(sent, "sent 1 finding to the agent");
    let events = h
        .wait_event(&s, |e| {
            matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("- x.rs:9: unused"))
        })
        .await;
    assert!(
        !events.iter().any(
            |e| matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("reviewed again"))
        ),
        "a sent handback promises no further round"
    );
    h.finish().await;
}

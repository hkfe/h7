//! The first-party `fanout` plugin (`h7-plugins/plugins-source/fanout/`), installed whole with
//! the `worktree` library it depends on, approved, against the fake backend and real git
//! repositories. H7 ships neither: they are optional installs. (`h7 plugin test` installs one
//! plugin alone, so fanout, which needs `worktree`, is tested here only.)

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_protocol::event::AgentEvent;
use support::Harness;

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

async fn no_error_notice(h: &Harness, session: &str) {
    let events = h.all_events(session).await;
    for e in events {
        if let AgentEvent::Notice { text, .. } = e {
            assert!(!text.contains("failed"), "{text}");
        }
    }
}

#[tokio::test]
async fn attempts_run_in_their_worktrees_and_one_is_kept() {
    let h = Harness::start_first_party(&["worktree", "fanout"]).await;
    let repo = h.git_repo("main");
    h.git(&repo, &["config", "user.name", "test"]);
    h.git(&repo, &["config", "user.email", "test@example.invalid"]);
    let s = h.session_in(&repo).await;

    h.run_command(&s, "fanout", "2 add a greeting")
        .await
        .unwrap();
    let started = notice(&h, &s, "attempts started").await;
    let id = started
        .strip_prefix("fanout ")
        .and_then(|rest| rest.split(':').next())
        .unwrap()
        .to_owned();
    let report = notice(&h, &s, "attempts finished").await;
    no_error_notice(&h, &s).await;
    assert!(report.contains("\n1. fake · no changes · "), "{report}");
    assert!(report.contains("\n2. fake · no changes · "), "{report}");
    // The fake agent echoes its prompt: the summary is the prompt's last paragraph.
    assert!(report.contains("Task: add a greeting"), "{report}");

    let attempts: Vec<_> = h
        .sessions()
        .await
        .into_iter()
        .filter(|i| i.labels.get("fanout") == Some(&id))
        .collect();
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    for a in &attempts {
        // Plugins never pick a mode: the backend's default, asking one.
        assert_eq!(a.mode, None);
        let n = a.labels.get("attempt").unwrap();
        assert_eq!(
            a.labels.get("worktree").unwrap(),
            &format!("fanout-{id}-{n}")
        );
    }
    let second = attempts
        .iter()
        .find(|a| a.labels.get("attempt").map(String::as_str) == Some("2"))
        .unwrap();
    h.watch(&second.id).await;
    let events = h
        .wait_event(&second.id, |e| matches!(e, AgentEvent::UserMessage { .. }))
        .await;
    let prompt = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    // The task is an AgentTunnel ask from the plugin.
    assert!(prompt.starts_with("[h7 message msg_"), "{prompt}");
    assert!(prompt.contains("· ask · from plugin fanout"), "{prompt}");
    assert!(prompt.contains("Attempt 2 of 2."), "{prompt}");
    assert!(
        prompt.contains("Your angle: Prefer the smallest change"),
        "{prompt}"
    );

    // Attempt 2 wrote something (uncommitted): keeping it commits and merges it.
    let tree = repo.join(format!(".h7/worktrees/fanout-{id}-2"));
    std::fs::write(tree.join("hello.txt"), "hello\n").unwrap();
    h.run_command(&s, "fanout", "keep 2").await.unwrap();
    let kept = notice(&h, &s, "merged").await;
    assert!(
        kept.starts_with(&format!(
            "merged fanout-{id}-2 into main (1 commit); removed fanout-{id}-2"
        )),
        "{kept}"
    );
    assert!(
        kept.ends_with("/fanout drop removes the other 1 attempt"),
        "{kept}"
    );
    assert!(repo.join("hello.txt").is_file());
    assert!(!tree.exists());

    h.run_command(&s, "fanout", "drop").await.unwrap();
    let dropped = notice(&h, &s, "removed attempt").await;
    assert_eq!(dropped, format!("fanout {id}: removed attempt 1"));
    assert!(!repo.join(format!(".h7/worktrees/fanout-{id}-1")).exists());
    h.finish().await;
}

#[tokio::test]
async fn bad_requests_are_refused_before_anything_is_made() {
    let h = Harness::start_first_party(&["worktree", "fanout"]).await;
    let plain = h.session().await;
    let repo = h.git_repo("main");
    let s = h.session_in(&repo).await;
    for (session, args, needle) in [
        (&s, "1 do it", "N is a whole number from 2 to 6"),
        (&s, "7 do it", "N is a whole number from 2 to 6"),
        (&s, "two do it", "N is a whole number from 2 to 6"),
        (&s, "3", "what should the attempts do?"),
        (&s, "3 --wild x", "unknown option --wild"),
        (&s, "3 --backends", "--backends needs a list"),
        (&s, "keep", "usage: /fanout keep <n>"),
        (&s, "keep 1", "no fanout run here"),
        (&plain, "2 do it", "not a git repository"),
    ] {
        let error = h.run_command(session, "fanout", args).await.unwrap_err();
        assert!(error.message.contains(needle), "/fanout {args}: {error:?}");
    }
    h.run_command(&s, "fanout", "stop").await.unwrap();
    assert_eq!(
        h.last_notice(&s).await,
        "no fanout is running for this session"
    );
    h.run_command(&s, "fanout", "2 --from nowhere try")
        .await
        .unwrap();
    let failed = notice(&h, &s, "failed").await;
    assert!(failed.contains("no commit named nowhere"), "{failed}");
    assert_eq!(
        std::fs::read_dir(repo.join(".h7/worktrees"))
            .map(|d| d.count())
            .unwrap_or(0),
        0
    );
    h.finish().await;
}

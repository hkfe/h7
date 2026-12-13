//! The first-party `worktree` plugin (`h7-plugins/plugins-source/worktree/`), installed whole into
//! a temporary home and approved, against the fake backend and real git repositories. H7 ships
//! none of it: it is an optional install. Its checks that need no repository are in its own
//! `tests/*.luau` (`h7 plugin test`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

use h7_protocol::event::AgentEvent;
use support::Harness;

const GIT_ID: [&str; 4] = [
    "-c",
    "user.name=test",
    "-c",
    "user.email=test@example.invalid",
];

/// Commits a new file `name` in `dir`.
fn commit(h: &Harness, dir: &Path, name: &str) {
    std::fs::write(dir.join(name), name).unwrap();
    h.git(dir, &["add", name]);
    let mut args = GIT_ID.to_vec();
    args.extend(["commit", "-q", "-m", name]);
    h.git(dir, &args);
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Runs `/wt <args>` and returns the notice it ends with (the work runs in the background).
async fn wt(h: &Harness, s: &str, args: &str, done: &str) -> String {
    let before = h.all_events(s).await.len();
    h.run_command(s, "wt", args).await.unwrap();
    h.until(&format!("/wt {args} to say {done:?}"), || {
        let events = h.events.lock().unwrap().get(s).cloned().unwrap_or_default();
        events[before.min(events.len())..]
            .iter()
            .find_map(|e| match e {
                AgentEvent::Notice { text, .. } => {
                    let text = support::unnamed(text);
                    assert!(
                        text.contains(done) || !text.contains("failed"),
                        "/wt {args}: {text}"
                    );
                    text.contains(done).then_some(text)
                }
                _ => None,
            })
    })
    .await
}

fn session_id(notice: &str) -> String {
    notice.rsplit("session ").next().unwrap().trim().to_owned()
}

#[tokio::test]
async fn new_list_merge_and_remove_a_worktree() {
    let h = Harness::start_first_party(&["worktree"]).await;
    let repo = h.git_repo("main");
    let s = h.session_in(&repo).await;

    let made = wt(&h, &s, "new feat", "worktree feat").await;
    assert!(made.contains("on branch feat from main"), "{made}");
    let tree = repo.join(".h7/worktrees/feat");
    assert!(tree.join("f.txt").is_file(), "{made}");
    // The worktree folder is ignored: the main worktree stays clean.
    assert_eq!(git_out(&repo, &["status", "--porcelain"]), "");
    let session = session_id(&made);
    let info = h.info(&session).await;
    assert_eq!(
        info.labels.get("worktree").map(String::as_str),
        Some("feat")
    );
    assert_eq!(info.backend, "fake");
    // Plugins never pick a mode: the backend's default, asking one.
    assert_eq!(info.mode, None);

    h.run_command(&s, "wt", "list").await.unwrap();
    let listed = h.last_notice(&s).await;
    assert!(
        listed.starts_with("feat · ⎇ feat · clean · ↑0 ↓0 main · session "),
        "{listed}"
    );

    commit(&h, &tree, "g.txt");
    let error = h.run_command(&s, "wt", "rm feat").await.unwrap_err();
    assert!(
        error.message.contains("it has 1 commit not in main"),
        "{error:?}"
    );

    let merged = wt(&h, &s, "merge feat", "merged feat").await;
    assert_eq!(merged, "merged feat into main (1 commit)");
    assert!(repo.join("g.txt").is_file());

    let removed = wt(&h, &s, "rm feat", "removed feat").await;
    assert_eq!(removed, "removed feat and closed 1 session");
    assert!(!tree.exists());
    assert_eq!(git_out(&repo, &["branch", "--list", "feat"]), "");
    h.finish().await;
}

#[tokio::test]
async fn a_task_starts_the_session_and_a_base_is_checked() {
    let h = Harness::start_first_party(&["worktree"]).await;
    let repo = h.git_repo("main");
    h.git(&repo, &["branch", "side"]);
    let s = h.session_in(&repo).await;

    let made = wt(&h, &s, "new two --from side fix the parser", "worktree two").await;
    assert!(made.contains("from side"), "{made}");
    let session = session_id(&made);
    h.watch(&session).await;
    h.wait_event(
        &session,
        |e| matches!(e, AgentEvent::UserMessage { text, .. } if text == "fix the parser"),
    )
    .await;
    assert_eq!(
        git_out(&repo, &["config", "--get", "branch.two.h7-base"]),
        "side"
    );

    for (args, needle) in [
        ("new two", "a branch named two already exists"),
        ("new side", "a branch named side already exists"),
        ("new three --from nowhere", "no commit named nowhere"),
        ("merge nothing", "no worktree named nothing"),
    ] {
        let error = h.run_command(&s, "wt", args).await.unwrap_err();
        assert!(error.message.contains(needle), "/wt {args}: {error:?}");
    }
    // The main worktree is on main, not on two's base.
    commit(&h, &repo.join(".h7/worktrees/two"), "x.txt");
    let error = h.run_command(&s, "wt", "merge two").await;
    let text = match error {
        Err(error) => error.message,
        Ok(()) => h.wait_notice(&s, |n| n.contains("failed")).await,
    };
    assert!(
        text.contains("the main worktree is on main, not on side"),
        "{text}"
    );
    h.finish().await;
}

#[tokio::test]
async fn clean_removes_only_what_is_merged_and_idle() {
    let h = Harness::start_first_party(&["worktree"]).await;
    let repo = h.git_repo("main");
    let s = h.session_in(&repo).await;
    wt(&h, &s, "new done", "worktree done").await;
    wt(&h, &s, "new busy", "worktree busy").await;
    commit(&h, &repo.join(".h7/worktrees/busy"), "w.txt");
    std::fs::write(repo.join(".h7/worktrees/done/scratch.txt"), "x").unwrap();
    wt(&h, &s, "new empty", "worktree empty").await;

    let report = wt(&h, &s, "clean", "removed").await;
    assert!(report.starts_with("removed empty\n"), "{report}");
    assert!(
        report.contains("busy (it has 1 commit not in main)"),
        "{report}"
    );
    assert!(
        report.contains("done (it has uncommitted changes)"),
        "{report}"
    );
    assert!(!repo.join(".h7/worktrees/empty").exists());

    let removed = wt(&h, &s, "rm busy --force", "removed busy").await;
    assert!(removed.starts_with("removed busy"), "{removed}");
    assert_eq!(git_out(&repo, &["branch", "--list", "busy"]), "");
    h.finish().await;
}

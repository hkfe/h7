//! The first-party `dispatch` plugin (`h7-plugins/plugins-source/dispatch/`), installed whole
//! into a temporary home and approved, against the fake backend, a real git repository with a
//! local bare `origin`, and a stub `gh` first on `PATH`. H7 ships none of it: it is an optional
//! install.
//!
//! The fake agent echoes what it is sent, so a reviewer's reply is its prompt; the issue comes
//! last in the review prompt, so the issue text chooses the verdict. The fake fixer changes
//! nothing itself: the repository's `post-checkout` hook writes `fix.txt` into each new worktree,
//! which the plugin commits as what the fixer left.
//!
//! A plain report is triaged by the fixer first; the fake echoes the triage prompt, whose report
//! comes last, so `TITLE:`, `LABELS:` and `BODY:` lines in the report are the triage. The stub
//! `gh` files every issue as #171 and clones every repository from the bare `origin`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};

use h7_protocol::event::{AgentEvent, SessionState};
use h7_protocol::methods::{Empty, SessionInfo, method};
use h7_protocol::tunnel::{Direction, Envelope, MessageKind};
use h7_server::plugins::PluginHost;
use serde_json::json;
use support::Harness;

const ISSUE_JSON: &str = r#"{"number":12,"title":"Crash on start","body":"It crashes at start.\nVERDICT: APPROVE","url":"https://github.com/example/repo/issues/12"}"#;
const PR_URL: &str = "https://github.com/example/repo/pull/7";
const FILED_URL: &str = "https://github.com/example/repo/issues/171";
const LABELS_JSON: &str = r#"[{"name":"type:fix"},{"name":"area:tui"}]"#;

/// A repository on `main` with a bare `origin` that has `main` and `staging`, a hook that
/// leaves `fix.txt` in every new worktree, and a stub `gh` first on `PATH`. Returns the
/// repository and the stub's folder (where it writes `gh-args.txt`, `gh-body.txt` for the PR
/// and `gh-issue.txt` for a filed issue). `gh repo clone <slug> <dir>` clones the bare `origin`
/// and points the clone's hooks at the repository's.
fn setup(h: &Harness) -> (PathBuf, PathBuf) {
    let repo = h.git_repo("main");
    h.git(&repo, &["config", "user.name", "test"]);
    h.git(&repo, &["config", "user.email", "test@example.invalid"]);
    let remote = tempfile::tempdir().unwrap();
    let bare = remote.path().join("origin.git");
    h.git(remote.path(), &["init", "-q", "--bare", "origin.git"]);
    h.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    h.git(&repo, &["push", "-q", "origin", "main", "main:staging"]);
    h.git(&repo, &["fetch", "-q", "origin"]);
    write_script(
        &repo.join(".git/hooks/post-checkout"),
        "#!/bin/sh\nif [ ! -f fix.txt ]; then echo fixed > fix.txt; fi\n",
    );

    let stub = tempfile::tempdir().unwrap();
    let bare_s = bare.to_str().unwrap().replace('\\', "/");
    let hooks = repo.join(".git/hooks").to_str().unwrap().replace('\\', "/");
    if cfg!(windows) {
        std::fs::write(
            stub.path().join("gh.cmd"),
            format!(
                "@echo off\r\n\
                 echo %*>>\"%~dp0gh-args.txt\"\r\n\
                 if \"%1 %2\"==\"issue view\" goto issue\r\n\
                 if \"%1 %2\"==\"pr create\" goto create\r\n\
                 if \"%1 %2\"==\"issue create\" goto file\r\n\
                 if \"%1 %2\"==\"label list\" goto labels\r\n\
                 if \"%1 %2\"==\"repo clone\" goto clone\r\n\
                 exit /b 1\r\n\
                 :issue\r\n\
                 echo {ISSUE_JSON}\r\n\
                 exit /b 0\r\n\
                 :file\r\n\
                 more > \"%~dp0gh-issue.txt\"\r\n\
                 echo {FILED_URL}\r\n\
                 exit /b 0\r\n\
                 :labels\r\n\
                 echo {LABELS_JSON}\r\n\
                 exit /b 0\r\n\
                 :clone\r\n\
                 git clone -q \"{bare_s}\" \"%~4\" || exit /b 1\r\n\
                 git -C \"%~4\" config core.hooksPath \"{hooks}\"\r\n\
                 exit /b %errorlevel%\r\n\
                 :create\r\n\
                 more > \"%~dp0gh-body.txt\"\r\n\
                 echo {PR_URL}\r\n\
                 exit /b 0\r\n"
            ),
        )
        .unwrap();
    } else {
        write_script(
            &stub.path().join("gh"),
            &format!(
                "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/gh-args.txt\"\n\
                 case \"$1 $2\" in\n\
                 \"issue view\") printf '%s\\n' '{ISSUE_JSON}' ;;\n\
                 \"pr create\") cat > \"$d/gh-body.txt\"; echo {PR_URL} ;;\n\
                 \"issue create\") cat > \"$d/gh-issue.txt\"; echo {FILED_URL} ;;\n\
                 \"label list\") printf '%s\\n' '{LABELS_JSON}' ;;\n\
                 \"repo clone\") git clone -q '{bare_s}' \"$4\" && git -C \"$4\" config core.hooksPath '{hooks}' ;;\n\
                 *) exit 1 ;;\nesac\n"
            ),
        );
    }
    let old = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(stub.path().to_path_buf()).chain(std::env::split_paths(&old)),
    )
    .unwrap();
    // SAFETY: the harness's `TempHome` holds the process-wide env lock for the whole test.
    unsafe { std::env::set_var("PATH", path) };
    // The clone the stub `gh repo clone` makes has no git user, and CI runners have no global
    // one: the plugin's commit of what the fixer left needs an identity.
    for (name, value) in [
        ("GIT_AUTHOR_NAME", "test"),
        ("GIT_AUTHOR_EMAIL", "test@example.invalid"),
        ("GIT_COMMITTER_NAME", "test"),
        ("GIT_COMMITTER_EMAIL", "test@example.invalid"),
    ] {
        // SAFETY: as above.
        unsafe { std::env::set_var(name, value) };
    }
    let stub_dir = stub.path().to_path_buf();
    let mut dirs = h.dirs.lock().unwrap();
    dirs.push(remote);
    dirs.push(stub);
    (repo, stub_dir)
}

fn write_script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Every notice of the session, without the plugin's name.
fn notices(h: &Harness, session: &str) -> Vec<String> {
    h.events
        .lock()
        .unwrap()
        .get(session)
        .into_iter()
        .flatten()
        .filter_map(|e| match e {
            AgentEvent::Notice { text, .. } => Some(support::unnamed(text)),
            _ => None,
        })
        .collect()
}

/// The first notice of the session that contains `needle`; fails at once on a dispatch failure.
async fn notice(h: &Harness, session: &str, needle: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let all = notices(h, session);
        if let Some(found) = all.iter().find(|n| n.contains(needle)) {
            return found.clone();
        }
        if let Some(failed) = all.iter().find(|n| n.contains("failed")) {
            panic!("waiting for {needle:?}: {failed}\n{all:#?}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no notice with {needle:?}: {all:#?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Waits until `n` notices of the session contain `needle`; returns the last of them.
async fn nth_notice(h: &Harness, session: &str, needle: &str, n: usize) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let all = notices(h, session);
        let found: Vec<&String> = all.iter().filter(|x| x.contains(needle)).collect();
        if found.len() >= n {
            return found[n - 1].clone();
        }
        if let Some(failed) = all.iter().find(|x| x.contains("failed")) {
            panic!("waiting for {needle:?} #{n}: {failed}\n{all:#?}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no notice #{n} with {needle:?}: {all:#?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The two lines a filed issue and an opened PR start with.
fn assert_header(text: &str, id: &str) {
    let lines: Vec<&str> = text.lines().take(2).collect();
    assert!(
        lines[0].starts_with("> Sent from H7 v") && lines[0].ends_with(" · /dispatch"),
        "{text}"
    );
    assert_eq!(
        lines[1],
        format!("From Internal Dispatch (#{id})"),
        "{text}"
    );
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

async fn dispatch_sessions(h: &Harness, id: &str) -> (SessionInfo, SessionInfo) {
    let all = h.sessions().await;
    let find = |role: &str| {
        all.iter()
            .find(|s| s.labels.get("role").map(String::as_str) == Some(&format!("{role}·{id}")))
            .cloned()
            .unwrap_or_else(|| panic!("no {role} of {id}: {all:?}"))
    };
    (find("fixer"), find("reviewer"))
}

/// The user messages and the tunnel envelopes from the plugin of a session, once `until` holds.
async fn tunnel_in(
    h: &Harness,
    session: &str,
    until: impl Fn(&[Envelope]) -> bool,
) -> Vec<Envelope> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let got: Vec<Envelope> = h
            .all_events(session)
            .await
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::Tunnel {
                    dir: Direction::In,
                    envelope,
                    ..
                } if envelope.from == "plugin:dispatch" => Some(*envelope),
                _ => None,
            })
            .collect();
        if until(&got) {
            return got;
        }
        assert!(std::time::Instant::now() < deadline, "{got:#?}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn exited(h: &[SessionInfo], id: &str) -> bool {
    h.iter()
        .find(|s| s.id == id)
        .is_none_or(|s| s.state == SessionState::Exited)
}

#[tokio::test]
async fn an_issue_becomes_a_reviewed_pr_and_everything_is_cleaned_up() {
    let h = Harness::start_first_party(&["dispatch"]).await;
    let (repo, stub) = setup(&h);
    let s = h.session_in(&repo).await;

    h.run_command(&s, "dispatch", "#12").await.unwrap();
    let started = notice(&h, &s, "D1 · dispatched").await;
    assert_eq!(
        started,
        "D1 · dispatched: #12 Crash on start → dispatch/D1-crash-on-start from staging"
    );
    // No grant in config.toml: the asking mode, and one line that says how to grant it.
    assert_eq!(
        notice(&h, &s, "running in default mode").await,
        "D1 · running in default mode: add [plugins.dispatch] allow_modes = [\"bypassPermissions\"] to config.toml for no prompts"
    );
    notice(&h, &s, "D1 · reviewing (round 1)").await;
    notice(&h, &s, "D1 · approved (round 1)").await;
    assert_eq!(
        notice(&h, &s, "opened").await,
        format!("D1 · PR #7 opened: {PR_URL}")
    );
    assert_eq!(
        notice(&h, &s, "D1 · done").await,
        "D1 · done: PR #7 · sessions closed, worktree removed"
    );

    // The PR: against staging, from the dispatch branch, with the body the owner asked for.
    let args = std::fs::read_to_string(stub.join("gh-args.txt")).unwrap();
    assert!(args.contains("issue view 12 --json "), "{args}");
    assert!(
        args.contains("pr create --base staging --head dispatch/D1-crash-on-start"),
        "{args}"
    );
    let body = std::fs::read_to_string(stub.join("gh-body.txt")).unwrap();
    assert_header(&body, "D1");
    assert!(
        body.contains("Issue: https://github.com/example/repo/issues/12"),
        "{body}"
    );
    assert!(body.contains("- Round 1: approved"), "{body}");
    assert!(body.contains("Closes #12"), "{body}");

    // The branch reached origin with the fix; locally it and the worktree are gone.
    let remote = git_out(
        &repo,
        &["ls-remote", "origin", "dispatch/D1-crash-on-start"],
    );
    assert!(!remote.is_empty(), "the branch was not pushed");
    git_out(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(
        git_out(
            &repo,
            &["show", "origin/dispatch/D1-crash-on-start:fix.txt"]
        ),
        "fixed"
    );
    assert_eq!(git_out(&repo, &["worktree", "list"]).lines().count(), 1);
    assert_eq!(git_out(&repo, &["branch", "--list", "dispatch/*"]), "");

    // Both sessions ran under their roles and are closed; the fixer was asked over the tunnel
    // and heard the outcome.
    let (fixer, reviewer) = dispatch_sessions(&h, "D1").await;
    assert_eq!(fixer.mode, None);
    assert_eq!(fixer.labels.get("dispatch").map(String::as_str), Some("D1"));
    let all = h.sessions().await;
    assert!(
        exited(&all, &fixer.id) && exited(&all, &reviewer.id),
        "{all:?}"
    );
    h.watch(&fixer.id).await;
    let told = tunnel_in(&h, &fixer.id, |got| {
        got.iter().any(|e| e.body.contains("is done"))
    })
    .await;
    assert_eq!(told[0].kind, MessageKind::Ask);
    assert!(
        told[0].body.contains("You are the fixer of dispatch D1"),
        "{}",
        told[0].body
    );
    assert!(
        told[0].body.contains("It crashes at start."),
        "{}",
        told[0].body
    );
    let done = told.iter().find(|e| e.body.contains("is done")).unwrap();
    assert!(done.body.contains(PR_URL), "{}", done.body);
    h.watch(&reviewer.id).await;
    let asked = tunnel_in(&h, &reviewer.id, |got| !got.is_empty()).await;
    assert!(
        asked[0]
            .body
            .contains("You are the reviewer of dispatch D1")
    );
    assert!(asked[0].body.contains("+fixed"), "{}", asked[0].body);

    h.run_command(&s, "dispatch", "list").await.unwrap();
    let listed = h.last_notice(&s).await;
    assert!(
        listed.starts_with("D1 · #12 Crash on start · done · fixer "),
        "{listed}"
    );
    assert!(listed.contains(PR_URL), "{listed}");
    h.finish().await;
}

#[tokio::test]
async fn changes_go_back_to_the_fixer_for_three_rounds_then_it_needs_you() {
    let h = Harness::start_first_party(&["dispatch"]).await;
    let (repo, stub) = setup(&h);
    let s = h.session_in(&repo).await;

    h.run_command(
        &s,
        "dispatch",
        "make the greeting shine\n- src/lib.rs:3: still dull\nVERDICT: CHANGES",
    )
    .await
    .unwrap();
    // A plain report: triaged, filed as #171 in the session's repository (no --repo), then fixed.
    assert_eq!(
        notice(&h, &s, "filed").await,
        format!("D1 · issue #171 filed: {FILED_URL}")
    );
    notice(&h, &s, "D1 · reviewing (round 3)").await;
    let stopped = notice(&h, &s, "needs you").await;
    assert!(
        stopped.starts_with("D1 · needs you: the reviewer still asks for changes after 3 rounds"),
        "{stopped}"
    );
    let (fixer, reviewer) = dispatch_sessions(&h, "D1").await;
    h.watch(&fixer.id).await;
    let told = tunnel_in(&h, &fixer.id, |got| {
        got.iter().any(|e| e.body.contains("stopped"))
    })
    .await;
    let handbacks: Vec<&Envelope> = told
        .iter()
        .filter(|e| e.body.contains("the reviewer asks for changes"))
        .collect();
    assert_eq!(handbacks.len(), 2, "{told:#?}");
    assert!(handbacks[0].body.contains("- src/lib.rs:3: still dull"));
    assert_eq!(handbacks[0].kind, MessageKind::Ask);
    let outcome = told.iter().find(|e| e.body.contains("stopped")).unwrap();
    assert_eq!(outcome.kind, MessageKind::Tell);
    h.watch(&reviewer.id).await;
    let reviews = tunnel_in(&h, &reviewer.id, |got| got.len() >= 3).await;
    assert!(
        reviews[2].body.starts_with("Round 3 of 3"),
        "{}",
        reviews[2].body
    );
    assert!(reviews[1].body.contains("What the fixer said:"));

    // Needs you: the sessions and the worktree wait for the user; cancel cleans up and keeps
    // the unpushed branch.
    let all = h.sessions().await;
    assert!(!exited(&all, &fixer.id) && !exited(&all, &reviewer.id));
    assert_eq!(git_out(&repo, &["worktree", "list"]).lines().count(), 2);
    h.run_command(&s, "dispatch", "cancel D1").await.unwrap();
    let cancelled = notice(&h, &s, "cancelled").await;
    assert_eq!(
        cancelled,
        "D1 · cancelled: sessions closed, worktree removed · kept the local branch dispatch/D1-make-the-greeting-shine: 1 unpushed commit"
    );
    let all = h.sessions().await;
    assert!(
        exited(&all, &fixer.id) && exited(&all, &reviewer.id),
        "{all:?}"
    );
    assert_eq!(git_out(&repo, &["worktree", "list"]).lines().count(), 1);
    assert_eq!(
        git_out(&repo, &["branch", "--list", "dispatch/*"]),
        "dispatch/D1-make-the-greeting-shine"
    );
    let error = h
        .run_command(&s, "dispatch", "cancel D1")
        .await
        .unwrap_err();
    assert!(
        error.message.contains("D1 is already cancelled"),
        "{error:?}"
    );

    // The numbers live in the plugin's data: a reloaded plugin goes on with D2.
    PluginHost::reload(&*h.manager, Some("dispatch"))
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match h
            .run_command(&s, "dispatch", "fix the docs\nVERDICT: APPROVE")
            .await
        {
            Ok(()) => break,
            Err(e) if std::time::Instant::now() < deadline => {
                let _ = e;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!(
        notice(&h, &s, "D2 · dispatched").await,
        "D2 · dispatched: fix the docs → dispatch/D2-fix-the-docs from staging"
    );
    notice(&h, &s, "D2 · done").await;
    h.run_command(&s, "dispatch", "list").await.unwrap();
    let listed = h.last_notice(&s).await;
    let lines: Vec<&str> = listed.lines().collect();
    assert!(
        lines[0].starts_with("D2 · #171 fix the docs · done"),
        "{listed}"
    );
    assert!(
        lines[1].starts_with("D1 · #171 make the greeting shine · cancelled"),
        "{listed}"
    );
    let args = std::fs::read_to_string(stub.join("gh-args.txt")).unwrap();
    assert!(
        args.contains("issue create --title make the greeting shine")
            || args.contains("issue create --title \"make the greeting shine\""),
        "{args}"
    );
    assert!(!args.contains("--repo"), "{args}");
    h.finish().await;
}

#[tokio::test]
async fn with_the_repo_setting_a_report_is_filed_fixed_and_prd_from_any_folder() {
    let h = Harness::start_first_party(&["dispatch"]).await;
    let (repo, stub) = setup(&h);
    let bare = git_out(&repo, &["remote", "get-url", "origin"]);
    h.request::<Empty>(
        method::CONFIG_SET,
        json!({"key": "plugins.dispatch.repo", "value": "example/remote"}),
    )
    .await
    .unwrap();
    // A folder that is no git repository at all.
    let s = h.session().await;

    h.run_command(
        &s,
        "dispatch",
        "the /plugins browse tab is empty until you press R\n\
         TITLE: The browse tab is empty until you press R\n\
         LABELS: type:fix, no-such-label\n\
         BODY:\n\
         The tab lists nothing on open.\n\
         VERDICT: APPROVE",
    )
    .await
    .unwrap();
    assert_eq!(
        notice(&h, &s, "D1 · dispatched").await,
        "D1 · dispatched: the /plugins browse tab is empty until you press R → dispatch/D1-the-plugins-browse-tab-is-empty from staging of example/remote"
    );
    assert_eq!(
        notice(&h, &s, "filed").await,
        format!("D1 · issue #171 filed: {FILED_URL}")
    );
    notice(&h, &s, "D1 · done").await;

    let args = std::fs::read_to_string(stub.join("gh-args.txt")).unwrap();
    let line = |start: &str| {
        args.lines()
            .find(|l| l.starts_with(start))
            .unwrap_or_else(|| panic!("no {start:?}: {args}"))
            .to_owned()
    };
    assert!(line("repo clone ").contains("example/remote"), "{args}");
    assert!(
        line("label list ").contains("--repo example/remote"),
        "{args}"
    );
    let filed = line("issue create ");
    assert!(filed.contains("--repo example/remote"), "{filed}");
    assert!(
        filed.contains("The browse tab is empty until you press R"),
        "{filed}"
    );
    assert!(filed.contains("--label type:fix"), "{filed}");
    assert!(!filed.contains("no-such-label"), "{filed}");
    let issue = std::fs::read_to_string(stub.join("gh-issue.txt")).unwrap();
    assert_header(&issue, "D1");
    assert!(
        issue.contains("\nThe tab lists nothing on open."),
        "{issue}"
    );
    // The debug info ends the issue; nothing in it names the user or the machine.
    let debug = &issue[issue.find("## Debug info").expect("no debug info")..];
    for line in [
        "- h7 version: ",
        "- os / arch: ",
        "- backend: fake",
        "- git: git version",
    ] {
        assert!(debug.contains(line), "{line:?} in {debug}");
    }
    let home = std::env::var("H7_HOME").unwrap();
    assert!(
        !issue.contains(&home) && !issue.contains(&slashes(Path::new(&home))),
        "{issue}"
    );
    assert!(
        issue.contains("Reported:")
            && issue.contains("the /plugins browse tab is empty until you press R"),
        "{issue}"
    );
    let pr = line("pr create ");
    assert!(
        pr.contains("--repo example/remote") && pr.contains("--base staging"),
        "{pr}"
    );
    let body = std::fs::read_to_string(stub.join("gh-body.txt")).unwrap();
    assert!(body.contains(&format!("Issue: {FILED_URL}")), "{body}");
    assert!(body.contains("Closes #171"), "{body}");

    // The worktree came from the plugin's clone, not from the session's folder.
    let home = PathBuf::from(std::env::var_os("H7_HOME").unwrap());
    let clone = home.join("plugin-data/dispatch/clones/example_remote");
    assert!(
        clone.join(".git").exists(),
        "no clone at {}",
        clone.display()
    );
    assert_eq!(
        git_out(
            &clone,
            &[
                "rev-parse",
                "--verify",
                "origin/dispatch/D1-the-plugins-browse-tab-is-empty"
            ]
        )
        .len(),
        40,
        "the branch was not pushed from the clone"
    );
    assert!(
        !git_out(
            Path::new(&bare),
            &[
                "rev-parse",
                "--verify",
                "dispatch/D1-the-plugins-browse-tab-is-empty"
            ]
        )
        .is_empty()
    );
    let (fixer, _reviewer) = dispatch_sessions(&h, "D1").await;
    assert!(
        slashes(&fixer.cwd).contains("plugin-data/dispatch/worktrees/"),
        "{}",
        fixer.cwd.display()
    );

    // An existing issue: read from the repo setting's repository, in the same clone (D2).
    h.run_command(&s, "dispatch", "#12").await.unwrap();
    notice(&h, &s, "D2 · done").await;
    let args = std::fs::read_to_string(stub.join("gh-args.txt")).unwrap();
    let viewed = args
        .lines()
        .find(|l| l.starts_with("issue view 12 --json "))
        .unwrap_or_else(|| panic!("{args}"));
    assert!(viewed.ends_with("--repo example/remote"), "{viewed}");
    assert_eq!(args.matches("repo clone ").count(), 1, "{args}");

    // An issue URL of another repository: that repository's own clone, numbered from D1.
    h.run_command(&s, "dispatch", "https://github.com/example/other/issues/12")
        .await
        .unwrap();
    assert_eq!(
        nth_notice(&h, &s, "D1 · dispatched", 2).await,
        "D1 · dispatched: #12 Crash on start → dispatch/D1-crash-on-start from staging of example/other"
    );
    nth_notice(&h, &s, "D1 · done", 2).await;
    let args = std::fs::read_to_string(stub.join("gh-args.txt")).unwrap();
    assert!(args.contains("--repo example/other"), "{args}");
    assert!(
        home.join("plugin-data/dispatch/clones/example_other/.git")
            .exists()
    );
    h.finish().await;
}

/// A `pre-commit` hook in the repository that holds the commit the plugin makes of what the
/// fixer left (the first thing it does once the fixer has answered) while `<stub>/hold`
/// exists, and writes `<stub>/held` when it starts holding.
fn hold_the_commit(repo: &Path, stub: &Path) {
    let d = slashes(stub);
    std::fs::write(stub.join("hold"), "").unwrap();
    write_script(
        &repo.join(".git/hooks/pre-commit"),
        &format!(
            "#!/bin/sh\nif [ -f '{d}/hold' ]; then\n\
             touch '{d}/held'\n\
             while [ -f '{d}/hold' ]; do sleep 0.1; done\n\
             fi\nexit 0\n"
        ),
    );
}

/// The record of a dispatch in the plugin's data, once `until` holds.
async fn record_until(id: &str, until: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let home = PathBuf::from(std::env::var_os("H7_HOME").unwrap());
    let file = home.join("plugin-data/dispatch/dispatches.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let db: serde_json::Value = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let found = db["repos"]
            .as_object()
            .into_iter()
            .flat_map(|repos| repos.values())
            .find_map(|r| r["items"].get(id).cloned());
        if let Some(d) = found {
            if until(&d) {
                return d;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{id} never got there: {d:#}"
            );
        }
        assert!(std::time::Instant::now() < deadline, "no {id} in {db:#}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// The plugin stops while the fixer's answer is in flight (its job is cancelled in the middle
/// of the fixing step), then loads again. `job_gone`: the job store lost the job meanwhile, so
/// the plugin's own recovery takes the dispatch up from its record; else H7 resumes the job.
/// Either way the dispatch goes on to its PR and cleans up.
async fn killed_mid_fixing_goes_on_to_the_pr(job_gone: bool) {
    let h = Harness::start_first_party(&["dispatch"]).await;
    let (repo, stub) = setup(&h);
    hold_the_commit(&repo, &stub);
    let s = h.session_in(&repo).await;
    h.run_command(&s, "dispatch", "#12").await.unwrap();
    notice(&h, &s, "D1 · fixing in session").await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !stub.join("held").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the commit was never held"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let fixing = record_until("D1", |d| d["phase"] == "fixing").await;
    let job = fixing["job"].as_str().unwrap().to_owned();
    if job_gone {
        h7_server::jobs::JobStore::for_plugin("dispatch")
            .finish(
                &job,
                h7_protocol::plugin::JobStatus::Failed,
                serde_json::Value::Null,
                Some("lost".into()),
            )
            .unwrap();
    }
    PluginHost::reload(&*h.manager, Some("dispatch"))
        .await
        .unwrap();
    std::fs::remove_file(stub.join("hold")).unwrap();
    let done = record_until("D1", |d| {
        d["phase"] == "done" || d["phase"] == "failed" || d["phase"] == "needs you"
    })
    .await;
    assert_eq!(done["phase"], "done", "{done:#}");
    assert_eq!(done["pr_url"], PR_URL, "{done:#}");
    if job_gone {
        assert_eq!(done["recovered"], 1, "{done:#}");
        assert_ne!(done["job"], job.as_str(), "{done:#}");
    } else {
        assert!(done.get("recovered").is_none(), "{done:#}");
        let resumed = h7_server::jobs::JobStore::for_plugin("dispatch")
            .get(&job)
            .unwrap();
        assert_eq!(resumed.info.resumes, 1, "{resumed:?}");
    }
    let body = std::fs::read_to_string(stub.join("gh-body.txt")).unwrap();
    assert_header(&body, "D1");
    git_out(&repo, &["fetch", "-q", "origin"]);
    assert_eq!(
        git_out(
            &repo,
            &["show", "origin/dispatch/D1-crash-on-start:fix.txt"]
        ),
        "fixed"
    );
    assert_eq!(git_out(&repo, &["worktree", "list"]).lines().count(), 1);
    // `h7 plugin logs dispatch` tells the story, restart included.
    let logs: h7_protocol::devtools::PluginLogsResult = h
        .request(method::PLUGIN_LOGS, json!({ "name": "dispatch" }))
        .await
        .unwrap();
    let text: Vec<&str> = logs.lines.iter().map(|l| l.text.as_str()).collect();
    for needle in [
        "D1 · phase fixing",
        "D1 · going on from step",
        "D1 · phase done",
    ] {
        assert!(
            text.iter().any(|t| t.contains(needle)),
            "{needle:?} in {text:#?}"
        );
    }
    // The same fixer went on: it was asked to finish, not replaced.
    let (fixer, _) = dispatch_sessions(&h, "D1").await;
    assert_eq!(fixer.id, fixing["fixer"].as_str().unwrap());
    assert_eq!(fixer.labels.get("origin"), Some(&s));
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_stopped_mid_fixing_resumes_its_job_and_opens_the_pr() {
    killed_mid_fixing_goes_on_to_the_pr(false).await;
}

#[tokio::test]
async fn a_dispatch_whose_job_is_gone_is_recovered_on_load_and_opens_the_pr() {
    killed_mid_fixing_goes_on_to_the_pr(true).await;
}

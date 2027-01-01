#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Attempts to break `h7 account`: logins that stop half-way, copied homes,
//! a list that is damaged meanwhile.

use std::fs;
use std::path::Path;
use std::time::Duration;

use h7_accounts::{Accounts, AccountsFile};
use h7_identity::{KeyKind, Keypair};
use h7_server::node::NodeName;
use h7_services_api::pb::threads as th;
use prost::Message;

use crate::accounts::{answered, types};
use crate::providers::{LOGIN, Machine};
use crate::support::{Client, endpoint};
use crate::thread_calls::transcript;

fn accounts(m: &Machine) -> Accounts {
    AccountsFile::new(&m.home()).read().unwrap()
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// "Its chats and what you agreed to belong to the other account." Also when
/// the window was closed at the question.
#[test]
fn what_was_agreed_does_not_pass_to_another_person() {
    let m = Machine::new();
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let id = accounts(&m).all()[0].id.to_string();
    AccountsFile::new(&m.home())
        .update(|a| a.agree("claude", &id))
        .unwrap();
    // Somebody else signed in: the user says so, H7 says what that means.
    m.run(&["login", "work"], "n\n").fails();
    // The other one stays: not the confirmed one, but the one to use.
    let ran = m.run(&["login", "work"], "n\ny\n").ok();
    ran.never_says("same account as before?")
        .says("Is this the account you confirmed?");
    let now = accounts(&m);
    assert!(now.all()[0].ready);
    assert!(
        !now.has_agreed("claude", &id),
        "text of Main goes to the new person without a question"
    );
    assert_eq!(now.person(&id), 1, "the chats are not theirs");

    // The same account as before keeps it.
    let agree = || AccountsFile::new(&m.home()).update(|a| a.agree("claude", &id));
    agree().unwrap();
    m.run(&["login", "work"], "y\n").ok();
    assert!(accounts(&m).has_agreed("claude", &id));
    assert_eq!(accounts(&m).person(&id), 1);
    // Nobody answered, then the confirmed account came back: it keeps its
    // chats and agreements.
    m.run(&["login", "work"], "").fails();
    m.run(&["login", "work"], "n\nn\n").fails();
    let ran = m.run(&["login", "work"], "y\n").ok();
    ran.never_says("asks again");
    assert!(accounts(&m).has_agreed("claude", &id));
    assert_eq!(accounts(&m).person(&id), 1);
    m.run(&["login", "work"], "n\n").fails();
    m.run(&["login", "work"], "n\ny\n").ok().says("asks again");
    assert!(!accounts(&m).has_agreed("claude", &id));
}

/// Nobody signed in, or only the folder moved: the chats and agreements are
/// still the person's, who is asked for by "the same as before".
#[test]
fn a_login_that_came_to_nothing_changes_nobody() {
    let m = Machine::new();
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let account = accounts(&m).all()[0].clone();
    let id = account.id.to_string();
    AccountsFile::new(&m.home())
        .update(|a| a.agree("claude", &id))
        .unwrap();
    fs::remove_file(account.folder.join(".credentials.json")).unwrap();
    m.mode("claude", "login-fails");
    m.run(&["login", "work"], "").fails();
    assert!(!accounts(&m).all()[0].ready);
    m.mode("claude", "");
    let same = "Is this the same account as before?";
    m.run(&["login", "work"], "y\n").ok().says(same);
    let moved = m.user().join("moved");
    fs::rename(&account.folder, &moved).unwrap();
    m.run(&["folder", "work", moved.to_str().unwrap()], "\ny\n")
        .ok()
        .says(same);
    let now = accounts(&m);
    assert!(now.all()[0].ready && now.has_agreed("claude", &id));
    assert_eq!(now.person(&id), 0);
}

/// People switch logins by making `~/.claude` a link.
#[cfg(unix)]
#[test]
fn main_is_not_signed_in_through_a_link_to_an_account() {
    let m = Machine::new();
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let work = accounts(&m).all()[0].folder.clone();
    std::os::unix::fs::symlink(work, m.user().join(".claude")).unwrap();
    m.forget_calls("claude");
    for args in [&["login", "claude", "main"][..], &["main", "claude"]] {
        m.run(args, "")
            .fails()
            .says("Main points at the login folder of Work");
    }
    assert!(m.calls("claude").is_empty());
}

/// The window is closed, the machine loses power.
#[cfg(unix)]
#[test]
fn a_login_that_is_killed_leaves_the_account_not_ready() {
    for signal in ["-HUP", "-KILL"] {
        let m = Machine::new();
        m.run(&["add", "claude", "Work"], "n\ny\n").ok();
        m.mode("claude", "login-waits");
        let mut running = m.start(&["login", "work"]);
        running.wait_for("waiting for the browser");
        running.signal(signal);
        running.answer("").fails();
        assert!(!accounts(&m).all()[0].ready, "{signal}");
        m.run(&["default", "work"], "").fails();
        m.mode("claude", "");
        m.run(&["login", "work"], "y\n").ok();
        assert!(accounts(&m).all()[0].ready, "{signal}");
    }
}

/// The list breaks while the browser is open, and is put right after.
#[test]
fn a_list_damaged_during_the_login_makes_nothing_ready() {
    let m = Machine::new();
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let list = m.home().join("accounts.toml");
    let mut running = m.start(&["login", "work"]);
    running.wait_for("Is this the same account as before?");
    let good = fs::read_to_string(&list).unwrap();
    fs::write(&list, "version = 1\n[[acc").unwrap();
    running
        .answer("y\n")
        .fails()
        .says("cannot read accounts.toml");
    assert_eq!(fs::read_to_string(&list).unwrap(), "version = 1\n[[acc");
    fs::write(&list, good).unwrap();
    assert!(!accounts(&m).all()[0].ready);
}

/// Removed from another terminal while the browser is open.
#[test]
fn an_account_removed_during_its_login_stays_removed() {
    let m = Machine::new();
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let mut running = m.start(&["login", "work"]);
    running.wait_for("Is this the same account as before?");
    m.run(&["remove", "work"], "\n").ok();
    running.answer("y\n").fails().says("was removed");
    let a = accounts(&m).all()[0].clone();
    assert!(a.removed && !a.ready);
}

/// The folder goes away while the browser is open.
#[test]
fn a_folder_gone_during_the_login_is_not_ready_to_use() {
    let m = Machine::new();
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let a = accounts(&m).all()[0].clone();
    let mut running = m.start(&["login", "work"]);
    running.wait_for("Is this the same account as before?");
    fs::remove_dir_all(&a.folder).unwrap();
    let _ = running.answer("y\n");
    assert!(accounts(&m).usable(a.id.as_str()).is_err());
    m.run(&["login", "work"], "y\n")
        .fails()
        .says("folder is missing");
    m.run(&["list"], "").ok().says("folder missing");
    m.run(&["remove", "work"], "y\n").ok();
}

/// Nothing typed in a copy reaches the original's logins.
#[test]
fn a_copied_home_signs_nobody_of_the_original_out() {
    let m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let outside = m.user().join("claude-lab");
    fs::create_dir(&outside).unwrap();
    let chosen = outside.to_str().unwrap();
    m.run(&["add", "claude", "Lab", "--folder", chosen], "n\ny\n")
        .ok();
    let there = m.user().join("copy");
    copy(&m.home(), &there);
    let home = there.to_str().unwrap();
    let work = accounts(&m).all()[0].folder.join(".credentials.json");
    let lab = outside.join(".credentials.json");
    m.run(&["login", "work", "--home", home], "y\n").fails();
    m.run(&["status", "--home", home], "")
        .ok()
        .says("folder missing");
    m.run(&["remove", "work", "--home", home], "y\ny\n").ok();
    // Windows ends the line in its own way.
    assert_eq!(fs::read_to_string(&work).unwrap().trim_end(), LOGIN);
    // The folder the user chose for Lab is the original's too.
    let ran = m.run(&["folder", "lab", chosen, "--home", home], "n\n");
    let taken = AccountsFile::new(&there).read().unwrap();
    let taken =
        taken.all()[1].folder == outside && taken.with_folder(taken.all()[1].id.as_str()).is_ok();
    if taken {
        m.run(&["remove", "lab", "--home", home], "y\n").ok();
    }
    assert!(
        lab.exists(),
        "the copy signed the original's Lab out (folder taken: {taken})"
    );
    ran.fails();
}

/// What a paired window sees when Work's login was revoked on the website:
/// the program still says it has one.
const REVOKED: &str = r#"{"type":"system","subtype":"init","session_id":"s","model":"opus","cwd":".","tools":[]}
{"type":"assistant","session_id":"s","error":"authentication_failed","message":{"id":"m1","role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"Please run /login · API Error: 401 OAuth token has been revoked."}]}}
{"type":"result","subtype":"success","is_error":true,"session_id":"s","result":"Please run /login · API Error: 401 OAuth token has been revoked.","usage":{"input_tokens":0,"output_tokens":0}}
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_login_says_how_to_sign_in() {
    let m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    m.claude_talks();
    let project = m.user().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("fake-claude.jsonl"), REVOKED).unwrap();
    let key = || Keypair::from_seed(KeyKind::Client, &[42; 32]);
    let hex = key().public().to_hex();
    m.pair(&[
        "tui-1",
        &hex,
        "--tools",
        "*,logs:read,server:stop,accounts:use",
        "--isolation",
        "I0",
    ]);
    let pipe = endpoint(&m.home());
    let _serving = m.serve(&pipe);
    let node = NodeName::load_or_create(&m.home()).unwrap();
    let node = node.address().unwrap();
    let me = node.child("client", "tui-1").unwrap();
    let client = Client::connect(&pipe, me, key()).await.unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;
    let threads = node.child("svc", "threads").unwrap();
    let create = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: project.display().to_string(),
    };
    let args = create.encode_to_vec();
    let made: th::CreateReply = answered(&client, &threads, "create", args).await;
    let at: h7_kernel::Address = made.thread.parse().unwrap();
    let _ = types(&client, &at, "/account work").await;
    let send = h7_services_api::pb::thread::SendRequest {
        text: "hello".into(),
        images: vec![],
    };
    let _: h7_services_api::pb::thread::SendReply =
        answered(&client, &at, "send", send.encode_to_vec()).await;
    let mut said = String::new();
    for _ in 0..300 {
        let log = transcript(&client, &threads, &at).await;
        said = format!("{log:?}");
        if log.iter().any(|(_, k, _)| k == "thread.turn_ended") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let log = transcript(&client, &threads, &at).await;
    if !log.is_empty() {
        said = format!("{log:?}");
    }
    assert!(said.contains("revoked"), "{said}");
    assert!(said.contains("h7 account login"), "{said}");
}

/// "One folder's session is never opened under another folder." The user
/// accepted another login folder as Main and started H7 again.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_main_does_not_open_the_chat_of_the_old_one() {
    const OK: &str = r#"{"type":"system","subtype":"init","session_id":"s","model":"opus","cwd":".","tools":[]}
{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"an answer","usage":{"input_tokens":1,"output_tokens":1}}
"#;
    let mut m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    m.claude_talks();
    let project = m.user().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("fake-claude.jsonl"), OK).unwrap();
    fs::write(
        project.join("fake-claude.control.json"),
        r#"{"chat_ids":true}"#,
    )
    .unwrap();
    fs::write(project.join("fake-claude.log-env"), "CLAUDE_CONFIG_DIR\n").unwrap();
    let key = || Keypair::from_seed(KeyKind::Client, &[43; 32]);
    let hex = key().public().to_hex();
    m.pair(&[
        "tui-1",
        &hex,
        "--tools",
        "*,logs:read,server:stop,accounts:use",
        "--isolation",
        "I0",
    ]);
    let pipe = endpoint(&m.home());
    let mut at: Option<h7_kernel::Address> = None;
    for turn in 1..=2 {
        if turn == 2 {
            let other = m.user().join("other-login");
            fs::create_dir(&other).unwrap();
            m.set("CLAUDE_CONFIG_DIR", other.to_str().unwrap());
            m.run(&["main", "claude"], "y\n").ok().says("Restart H7");
        }
        let _serving = m.serve(&pipe);
        let node = NodeName::load_or_create(&m.home()).unwrap();
        let node = node.address().unwrap();
        let me = node.child("client", "tui-1").unwrap();
        let client = Client::connect(&pipe, me, key()).await.unwrap();
        client.attach(&node.child("gateway", "main").unwrap()).await;
        let threads = node.child("svc", "threads").unwrap();
        if at.is_none() {
            let create = th::CreateRequest {
                title: None,
                backend: "claude".into(),
                model: None,
                cwd: project.display().to_string(),
            };
            let args = create.encode_to_vec();
            let made: th::CreateReply = answered(&client, &threads, "create", args).await;
            at = Some(made.thread.parse().unwrap());
        }
        let at = at.clone().unwrap();
        let send = h7_services_api::pb::thread::SendRequest {
            text: format!("hello {turn}"),
            images: vec![],
        };
        let _: h7_services_api::pb::thread::SendReply =
            answered(&client, &at, "send", send.encode_to_vec()).await;
        for _ in 0..300 {
            let log = transcript(&client, &threads, &at).await;
            let ended = log.iter().filter(|(_, k, _)| k == "thread.turn_ended");
            if ended.count() >= turn {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let log = fs::read_to_string(project.join("fake-claude.log")).unwrap();
    println!("{log}");
    let starts: Vec<&str> = log.lines().filter(|l| l.starts_with('[')).collect();
    assert_eq!(starts.len(), 2, "{log}");
    assert!(log.contains("other-login"), "{log}");
    assert!(!starts[1].contains("--resume"), "{}", starts[1]);
}

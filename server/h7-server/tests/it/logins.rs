#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The accounts service in the server: who may call what, the providers'
//! programs asked (always fakes), and which folders are known as logins.

use crate::support;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use h7_accounts::{AccountsFile, Around, NewAccount};
use h7_backend_contract::EnvChanges;
use h7_server::serve::Server;
use h7_server::systems::logins::{StatusCommand, providers};
use h7_server::systems::services::backend_manifests;
use h7_services_api::pb::accounts as a;
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_svc_accounts::{Answer, AskLogin, Billing, State};
use prost::Message;
use support::{Client, paired_server_with};

async fn call(
    client: &Client,
    server: &Server,
    method: &str,
    args: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let accounts = server.node.child("svc", "accounts").unwrap();
    let answer = client.call(&accounts, method, args).await;
    match Reply::decode(answer.payload.clone()).unwrap().result {
        Some(ReplyResult::Ok(bytes)) => Ok(bytes),
        Some(ReplyResult::Error(e)) => Err(e.code),
        None => panic!("{answer:?}"),
    }
}

/// A paired device lists accounts and chooses none unless the pairing names
/// the tool. `check` is only tried where it is refused: it would run the
/// providers' own programs.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_pairing_that_names_it_chooses_accounts() {
    let set = || {
        let account = "claude".to_owned();
        a::SetDefaultRequest { account }.encode_to_vec()
    };
    let agree = || {
        let req = a::AgreeRequest {
            from: "claude".into(),
            to: "codex".into(),
            on: false,
        };
        req.encode_to_vec()
    };
    for (seed, tools, chooses) in [
        (61, None, false),
        (62, Some("*,logs:read"), false),
        (63, Some("gateway:attach,accounts:read"), false),
        (64, Some("*,accounts:use"), true),
    ] {
        let (_home, server, client) = paired_server_with(seed, tools).await;
        let list = a::ListRequest::default().encode_to_vec();
        let list = call(&client, &server, "list", list).await.unwrap();
        let list = a::ListReply::decode(list.as_slice()).unwrap().accounts;
        let ids: Vec<&str> = list.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["claude", "codex"]);
        let refused = (!chooses).then(|| "h7/tool_not_granted".to_owned());
        assert_eq!(
            call(&client, &server, "set_default", set()).await.err(),
            refused,
            "{tools:?}"
        );
        assert_eq!(
            call(&client, &server, "agree", agree()).await.err(),
            refused,
            "{tools:?}"
        );
        if !chooses {
            assert_eq!(
                call(&client, &server, "check", vec![]).await.err(),
                refused,
                "{tools:?}"
            );
        }
        server.stop().await;
    }
}

/// Puts a program called `name` that runs `unix` or `windows` into `dir`.
fn program(dir: &Path, name: &str, unix: &str, windows: &str) {
    if cfg!(windows) {
        std::fs::write(
            dir.join(format!("{name}.cmd")),
            format!("@echo off\r\n{windows}\r\n"),
        )
        .unwrap();
        return;
    }
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{unix}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Asks with only `dir` on the PATH, so that no real program can be found.
fn asker(home: &Path, dir: &Path) -> StatusCommand {
    let path = dir.to_str().unwrap().to_owned();
    let env = EnvChanges::from([("PATH".to_owned(), Some(path))]);
    StatusCommand::new(home, backend_manifests().unwrap()).with_env(env)
}

#[tokio::test]
async fn the_provider_s_own_status_is_asked_in_the_account_s_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let (bin, folder) = (tmp.path().join("bin"), tmp.path().join("work"));
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&folder).unwrap();
    // It writes down how it was started and prints more than H7 should keep.
    program(
        &bin,
        "claude",
        r#"echo "$*|$CLAUDE_CONFIG_DIR|$ANTHROPIC_CONFIG_DIR" >> "$0.seen"
echo '{"loggedIn":true,"authMethod":"claude.ai","email":"MARKER@example.com"}'"#,
        r#"echo %*^|%CLAUDE_CONFIG_DIR%^|%ANTHROPIC_CONFIG_DIR%>> "%~f0.seen"
echo {"loggedIn":true,"authMethod":"claude.ai","email":"MARKER@example.com"}"#,
    );
    program(
        &bin,
        "codex",
        "echo 'Not logged in' >&2\nexit 1",
        "echo Not logged in>&2\r\nexit /b 1",
    );
    let ask = asker(tmp.path(), &bin);
    assert_eq!(ask.backends(), ["claude", "codex"]);
    let got = ask.ask("claude", Some(folder.clone())).await;
    let plan = Answer {
        state: State::LoginSaved,
        billing: Billing::Plan,
    };
    assert_eq!(got, plan);
    assert!(!format!("{got:?}").contains("MARKER"));
    let seen = if cfg!(windows) {
        "claude.cmd.seen"
    } else {
        "claude.seen"
    };
    let seen = std::fs::read_to_string(bin.join(seen)).unwrap();
    let own = folder.join("anthropic");
    let (folder, own) = (folder.to_str().unwrap(), own.to_str().unwrap());
    let seen = seen.trim().replace('\\', "/");
    let want = format!("auth status|{folder}|{own}").replace('\\', "/");
    assert_eq!(seen, want);
    let out = ask.ask("codex", None).await;
    assert_eq!(out.state, State::SignedOut);
    // No such program, and no such backend.
    std::fs::remove_dir_all(&bin).unwrap();
    assert_eq!(ask.ask("claude", None).await, Answer::default());
    assert_eq!(ask.ask("acp", None).await, Answer::default());
}

/// A Main that is another login than the user's gets no state, and its
/// program is not run.
#[tokio::test]
async fn a_main_login_that_changed_is_not_asked() {
    let tmp = tempfile::tempdir().unwrap();
    let (bin, home) = (tmp.path().join("bin"), tmp.path().join("home"));
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&home).unwrap();
    program(
        &bin,
        "codex",
        "echo x >> \"$0.seen\"\necho 'Logged in using ChatGPT'",
        "echo x>> \"%~f0.seen\"\r\necho Logged in using ChatGPT",
    );
    let ask = asker(&home, &bin);
    assert_eq!(ask.ask("codex", None).await.state, State::LoginSaved);
    // Main was another folder than this process has when Work was added.
    let file = AccountsFile::new(&home);
    let elsewhere = tmp.path().join("elsewhere").into_os_string();
    file.add(&NewAccount {
        backend: "codex",
        name: "Work",
        folder: None,
        main: Some(&elsewhere),
        around: Around::default(),
    })
    .unwrap();
    assert_eq!(ask.ask("codex", None).await, Answer::default());
    let runs = std::fs::read_dir(&bin).unwrap().flatten();
    let seen = runs
        .map(|f| f.path())
        .find(|p| p.extension() == Some("seen".as_ref()));
    let seen = std::fs::read_to_string(seen.unwrap()).unwrap();
    assert_eq!(seen.lines().count(), 1);
}

/// Giving up on a program ends it and what it started.
#[cfg(unix)]
#[tokio::test]
async fn a_status_command_nobody_waits_for_is_ended() {
    let tmp = tempfile::tempdir().unwrap();
    program(
        tmp.path(),
        "claude",
        "/bin/sleep 60 &\necho $! > \"$0.tmp\"\n/bin/mv \"$0.tmp\" \"$0.pid\"\nwait",
        "",
    );
    let ask = asker(tmp.path(), tmp.path());
    let waiting = tokio::spawn(ask.ask("claude", None));
    let file = tmp.path().join("claude.pid");
    while !file.exists() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let pid = std::fs::read_to_string(file).unwrap().trim().to_owned();
    waiting.abort();
    let alive = || {
        let ps = std::process::Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", &pid])
            .output();
        let stat = String::from_utf8(ps.unwrap().stdout).unwrap();
        !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    };
    for _ in 0..1000 {
        if !alive() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the child of the status command still runs");
}

#[test]
fn the_logins_of_each_backend_are_where_the_manifest_and_the_environment_say() {
    let manifests = backend_manifests().unwrap();
    let here = std::env::temp_dir();
    let env = |name: &str| -> Option<OsString> {
        match name {
            "CLAUDE_CONFIG_DIR" => Some(here.join("mine").into()),
            // Nothing to protect can be told from that.
            "CODEX_HOME" => Some("relative".into()),
            _ => None,
        }
    };
    let got = providers(&manifests, env);
    let user = std::env::home_dir().unwrap();
    let main: Vec<Vec<PathBuf>> = got.iter().map(|p| p.main.clone()).collect();
    assert_eq!(
        main,
        [
            vec![user.join(".claude"), here.join("mine")],
            vec![user.join(".codex")]
        ]
    );
    assert_eq!(got[0].login_files, [".credentials.json"]);
    assert_eq!(got[0].login_folders, ["anthropic"]);
    assert_eq!(got[1].login_files, ["auth.json"]);
}

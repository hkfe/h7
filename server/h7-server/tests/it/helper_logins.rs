//! Helper calls and logins (`systems::helper_logins`), through the
//! `backends` service: the text of a thread on an added account never
//! starts a process with Main's environment.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_accounts::{AccountsFile, Around, NewAccount};
use h7_backend_runtime::SecretEnv;
use h7_backend_runtime::launch::{LaunchSpec, command};
use h7_server::systems::helper_logins::HelperLogins;
use h7_server::systems::helpers::{QueuedHelper, helper_askers};
use h7_server::systems::services::backend_manifests;
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::{backends as b, thread as t};
use h7_services_api::rt;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_svc_backends::{Backends, Helper, Login, Logins};
use h7_threads::budgets::LogBudgets;
use h7_threads::limits::HelperQueue;
use h7_threads::logins::Logins as Accounts;
use h7_warden::Vault;
use prost::Message;

/// What a launch changes in the environment it inherits; `None` removes.
type Env = BTreeMap<String, Option<String>>;

/// A helper, as far as its launch: it makes the command, and
/// keeps its environment instead of starting it.
struct Launches {
    logins: Arc<HelperLogins>,
    made: Mutex<Vec<Env>>,
    /// What happens while the next call waits for its slot.
    meanwhile: Mutex<Option<rt::BoxFuture<'static, ()>>>,
}

impl Helper for Launches {
    fn default_backend(&self) -> &str {
        "claude"
    }
    fn answers(&self, backend: &str) -> bool {
        backend == "claude"
    }
    fn complete<'a>(
        &'a self,
        _by: &'a CallCtx,
        login: &'a Login,
        _req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            let meanwhile = self.meanwhile.lock().unwrap().take();
            if let Some(meanwhile) = meanwhile {
                meanwhile.await;
            }
            let program = std::env::current_exe().unwrap();
            let mut spec = LaunchSpec::new(program, std::env::temp_dir());
            spec.env
                .insert("MAX_THINKING_TOKENS".into(), Some("0".into()));
            spec.secrets = vec![SecretEnv {
                env: "ANTHROPIC_API_KEY".into(),
                secret: "claude-key".into(),
            }];
            let placed = self.logins.place(login, spec).await;
            let mut placed = placed.map_err(BackendsError::Other)?;
            // Main keeps the secret; the vault of this test is empty.
            if login.is_main() {
                assert_eq!(placed.secrets.len(), 1);
                placed.secrets.clear();
            }
            let command = command(&placed, &Vault::new()).unwrap();
            let text = |s: &std::ffi::OsStr| s.to_str().unwrap().to_owned();
            let env = command.as_std().get_envs();
            let env = env.map(|(k, v)| (text(k), v.map(text))).collect();
            self.made.lock().unwrap().push(env);
            Ok(b::CompleteReply::default())
        })
    }
}

struct Setup {
    env: TestEnv,
    store: Arc<Store>,
    file: AccountsFile,
    launches: Arc<Launches>,
    svc: Backends,
}

impl Setup {
    /// A server whose own environment has `vars`.
    fn new(vars: &[(&str, &str)]) -> Setup {
        let env = TestEnv::new();
        let store = env.store();
        let vars = vars.iter().map(|(k, v)| (k.into(), v.into()));
        let logins = Arc::new(HelperLogins::new(
            store.clone(),
            Accounts::open(&env.home(), vars.collect::<Vec<(OsString, OsString)>>()),
            backend_manifests().unwrap(),
        ));
        let launches = Arc::new(Launches {
            logins: logins.clone(),
            made: Mutex::default(),
            meanwhile: Mutex::default(),
        });
        let catalog = h7_backend_services::catalog(&backend_manifests().unwrap());
        let helper = launches.clone() as Arc<dyn Helper>;
        Setup {
            file: AccountsFile::new(&env.home()),
            svc: Backends::new(Arc::new(catalog), Some((helper, logins))),
            env,
            store,
            launches,
        }
    }

    /// Adds an account of Claude Code that is signed in.
    fn account(&self, name: &str) -> (String, PathBuf) {
        let new = NewAccount {
            backend: "claude",
            name,
            folder: None,
            main: None,
            around: Around::default(),
        };
        let added = self.file.add(&new).unwrap();
        let id = added.id.to_string();
        self.file
            .update(|list| {
                let count = list.begin_login(&id)?;
                list.end_login(&id, count)
            })
            .unwrap();
        (id, added.folder)
    }

    async fn log(&self, thread: &str, kind: &str, payload: Vec<u8>) {
        let thread = self.env.addr(thread);
        let entry = NewEntry::new(thread.clone(), kind, payload);
        self.store.logs().append(&thread, entry).await.unwrap();
    }

    async fn created(&self, thread: &str, backend: &str) {
        let ev = t::CreatedEvent {
            backend: backend.into(),
            cwd: "/p".into(),
            ..Default::default()
        };
        self.log(thread, "thread.created", ev.encode_to_vec()).await;
    }

    async fn moved(&self, thread: &str, from: &str, to: &str) {
        let ev = t::BackendSwappedEvent {
            from: from.into(),
            backend: to.into(),
            ..Default::default()
        };
        self.log(thread, "thread.backend_swapped", ev.encode_to_vec())
            .await;
    }

    /// A plugin's call for `thread`.
    async fn complete(&self, thread: Option<&str>) -> Result<b::CompleteReply, rt::ServiceError> {
        let limits = self
            .env
            .limits(h7_identity::Level::I1, &["backends:complete"], false);
        let ctx = self.env.ctx("plugin/notes", limits);
        let req = b::CompleteRequest {
            prompt: "a title for this".into(),
            thread: thread.map(|t| self.env.addr(t).to_string()),
            ..Default::default()
        };
        let done = unary(self.svc.dispatch(&ctx, "complete", &req.encode_to_vec())).await?;
        Ok(b::CompleteReply::decode(done.as_slice()).unwrap())
    }

    /// The environment a plugin's call for `thread` starts its process
    /// with, or why none was started.
    async fn call(&self, thread: Option<&str>) -> Result<Env, rt::ServiceError> {
        let done = self.complete(thread).await;
        let made = std::mem::take(&mut *self.launches.made.lock().unwrap());
        assert_eq!(made.len(), usize::from(done.is_ok()));
        done.map(|_| made.into_iter().next().unwrap())
    }

    async fn refused(&self, thread: Option<&str>) -> String {
        self.call(thread).await.unwrap_err().code
    }
}

fn folder_of(env: &Env) -> Option<PathBuf> {
    env.get("CLAUDE_CONFIG_DIR")
        .cloned()
        .flatten()
        .map(Into::into)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_for_a_thread_on_an_account_gets_that_accounts_environment() {
    let at = Setup::new(&[
        ("ANTHROPIC_API_KEY", "main-key"),
        ("ANTHROPIC_NEW_THING", "x"),
        ("PATH", "/bin"),
    ]);
    let (work, folder) = at.account("Work");
    at.created("thread/work", &work).await;
    at.created("thread/main", "claude").await;

    let env = at.call(Some("thread/work")).await.unwrap();
    assert_eq!(folder_of(&env), Some(folder));
    // Removed, and the vault's key is not put in after it.
    assert_eq!(env["ANTHROPIC_API_KEY"], None);
    assert_eq!(env["ANTHROPIC_NEW_THING"], None);
    assert!(!env.contains_key("PATH"));
    assert_eq!(env["MAX_THINKING_TOKENS"].as_deref(), Some("0"));
    // A model the account lacks is an error, as in a session.
    let fallback = "CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK";
    assert_eq!(env[fallback].as_deref(), Some("1"));

    let env = at.call(Some("thread/main")).await.unwrap();
    assert_eq!(folder_of(&env), None);
    assert!(!env.contains_key("ANTHROPIC_API_KEY"), "Main keeps its own");

    assert_eq!(at.refused(None).await, "h7/backends_no_helper");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_follows_its_thread_from_account_to_account() {
    let at = Setup::new(&[]);
    // More entries than one read of the log takes.
    at.created("thread/1", "claude").await;
    for _ in 0..600 {
        at.log("thread/1", "thread.notice", Vec::new()).await;
    }
    assert_eq!(folder_of(&at.call(Some("thread/1")).await.unwrap()), None);
    let (work, work_folder) = at.account("Work");
    let (lab, lab_folder) = at.account("Lab");
    for (from, to, folder) in [
        ("claude", work.as_str(), Some(&work_folder)),
        (&work, &lab, Some(&lab_folder)),
        (&lab, "claude", None),
    ] {
        at.moved("thread/1", from, to).await;
        let env = at.call(Some("thread/1")).await.unwrap();
        assert_eq!(folder_of(&env).as_ref(), folder);
    }
    // A move H7 cannot read: not the login before it.
    at.log("thread/1", "thread.backend_swapped", vec![0xff])
        .await;
    assert_eq!(at.refused(Some("thread/1")).await, "h7/bad_argument");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_cannot_be_used_starts_nothing() {
    let at = Setup::new(&[]);
    let (work, folder) = at.account("Work");
    at.created("thread/work", &work).await;
    let thread = Some("thread/work");

    // An empty mount point: the folder is there, its marker is not.
    let marker = folder.join(h7_accounts::MARKER);
    let mark = std::fs::read(&marker).unwrap();
    std::fs::remove_file(&marker).unwrap();
    let e = at.call(thread).await.unwrap_err();
    assert_eq!(e.code, "h7/account_missing");
    assert!(!e.message.contains(&*folder.to_string_lossy()), "{e:?}");
    std::fs::write(&marker, mark).unwrap();
    assert!(at.call(thread).await.is_ok());

    at.file.update(|l| l.begin_login(&work).map(drop)).unwrap();
    assert_eq!(at.refused(thread).await, "h7/account_not_ready");

    at.file.update(|l| l.remove(&work)).unwrap();
    assert_eq!(at.refused(thread).await, "h7/account_missing");
    // The only account is gone, but not the threads that hold its text.
    assert_eq!(at.refused(None).await, "h7/backends_no_helper");

    std::fs::write(at.file.path(), "version = 99").unwrap();
    assert_eq!(at.refused(thread).await, "h7/account_list_unreadable");
    assert_eq!(at.refused(None).await, "h7/account_list_unreadable");
    at.created("thread/main", "claude").await;
    assert!(at.call(Some("thread/main")).await.is_ok());

    std::fs::remove_file(at.file.path()).unwrap();
    assert_eq!(at.refused(thread).await, "h7/account_unknown");
}

/// A call can wait for its slot while the user takes an agreement back,
/// signs in as somebody else, or moves the thread.
#[tokio::test(flavor = "multi_thread")]
async fn what_changed_while_a_call_waited_counts() {
    let at = Setup::new(&[]);
    let (work, _) = at.account("Work");
    let (lab, _) = at.account("Lab");
    let thread = Some("thread/1");
    at.created("thread/1", "claude").await;
    let said = t::UserMessageEvent {
        text: "secret of Main".into(),
        ..Default::default()
    };
    at.log("thread/1", "thread.user_message", said.encode_to_vec())
        .await;
    at.moved("thread/1", "claude", &work).await;
    at.file.update(|l| l.agree("claude", &work)).unwrap();
    assert!(at.call(thread).await.is_ok());

    let (file, id) = (at.file.clone(), work.clone());
    *at.launches.meanwhile.lock().unwrap() = Some(Box::pin(async move {
        let new_person = |l: &mut h7_accounts::Accounts| {
            let count = l.begin_login(&id)?;
            l.end_login(&id, count)?;
            Ok(l.forget_agreed(&id))
        };
        file.update(new_person).unwrap();
    }));
    assert_eq!(at.refused(thread).await, "h7/thread_account_needs_ok");

    at.created("thread/2", &lab).await;
    let (store, to) = (at.store.clone(), at.env.addr("thread/2"));
    let ev = t::BackendSwappedEvent {
        from: lab.clone(),
        backend: "claude".into(),
        ..Default::default()
    };
    *at.launches.meanwhile.lock().unwrap() = Some(Box::pin(async move {
        let entry = NewEntry::new(to.clone(), "thread.backend_swapped", ev.encode_to_vec());
        store.logs().append(&to, entry).await.unwrap();
    }));
    let moved = at.refused(Some("thread/2")).await;
    assert_eq!(moved, "h7/backends_no_helper");
    assert!(at.call(Some("thread/2")).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_main_login_that_changed_starts_nothing() {
    let other = std::env::temp_dir().join("h7-another-login");
    let at = Setup::new(&[("CLAUDE_CONFIG_DIR", other.to_str().unwrap())]);
    at.created("thread/main", "claude").await;
    assert!(at.call(Some("thread/main")).await.is_ok(), "one login");
    // Added by an H7 whose environment did not have the variable.
    at.account("Work");
    let code = at.refused(Some("thread/main")).await;
    assert_eq!(code, "h7/account_main_changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_without_a_log_has_no_login() {
    let at = Setup::new(&[]);
    let none = at.env.addr("thread/none");
    let login = at.launches.logins.login_of(&none).await;
    assert_eq!(login.unwrap(), None);
}

/// A `claude` that writes its folder down and answers a helper call.
fn claude(dir: &Path) -> PathBuf {
    let answer = r#"{"type":"result","subtype":"success","result":"a title","usage":{}}"#;
    let (name, text) = match cfg!(windows) {
        true => (
            "claude.cmd",
            format!("@echo off\r\n>>\"%~dp0ran\" echo in %CLAUDE_CONFIG_DIR%\r\necho {answer}\r\n"),
        ),
        false => (
            "claude",
            format!(
                "#!/bin/sh\necho \"in $CLAUDE_CONFIG_DIR\" >> \"$(dirname \"$0\")/ran\"\necho '{answer}'\n"
            ),
        ),
    };
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// The server's own helper, down to the process.
#[tokio::test(flavor = "multi_thread")]
async fn the_servers_helper_runs_on_the_account_of_the_thread_or_not_at_all() {
    let mut at = Setup::new(&[]);
    let home = at.env.home();
    let program = claude(&home);
    let config = format!("[backends.claude]\nprogram = '{}'\n", program.display());
    std::fs::write(home.join("config.toml"), config).unwrap();
    let logins = at.launches.logins.clone();
    let helper = QueuedHelper::new(
        Arc::new(HelperQueue::new(1, 1, Duration::from_secs(30))),
        helper_askers(logins.clone(), Arc::new(Vault::new()), home.clone()).unwrap(),
        Arc::new(LogBudgets::new()),
    );
    let catalog = h7_backend_services::catalog(&backend_manifests().unwrap());
    at.svc = Backends::new(Arc::new(catalog), Some((Arc::new(helper), logins)));
    let (work, folder) = at.account("Work");
    at.created("thread/work", &work).await;

    let reply = at.complete(Some("thread/work")).await.unwrap();
    assert_eq!(reply.text, "a title");
    let ran = || std::fs::read_to_string(home.join("ran")).unwrap();
    let on_work = format!("in {}", folder.display());
    assert_eq!(ran().lines().collect::<Vec<_>>(), [&on_work]);

    at.file.update(|l| l.remove(&work)).unwrap();
    let e = at.complete(Some("thread/work")).await.unwrap_err();
    assert_eq!(e.code, "h7/account_missing");
    let e = at.complete(None).await.unwrap_err();
    assert_eq!(e.code, "h7/backends_no_helper", "it names no thread");
    assert_eq!(ran().lines().count(), 1, "nothing else ran");
}

/// `backends.complete` for a thread on Work, whose own settings let a key
/// pay. A message of that thread is held back until the user accepted it.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_call_asks_about_a_key_in_the_accounts_settings() {
    let at = Setup::new(&[]);
    let (work, folder) = at.account("Work");
    at.created("thread/work", &work).await;
    let settings = r#"{"apiKeyHelper": "print-a-key"}"#;
    std::fs::write(folder.join("settings.json"), settings).unwrap();
    let ran = at.call(Some("thread/work")).await;
    assert!(ran.is_err(), "it ran, and the key pays: {ran:?}");
    assert_eq!(ran.unwrap_err().code, "h7/thread_account_needs_ok");
}

/// Work was never agreed to (or no longer is), and has nothing of the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_call_sends_no_text_the_user_did_not_agree_to() {
    let at = Setup::new(&[]);
    let (work, _) = at.account("Work");
    at.created("thread/1", "claude").await;
    let said = t::UserMessageEvent {
        text: "secret of Main".into(),
        ..Default::default()
    };
    at.log("thread/1", "thread.user_message", said.encode_to_vec())
        .await;
    at.moved("thread/1", "claude", &work).await;
    let ran = at.call(Some("thread/1")).await;
    assert!(ran.is_err(), "text of Main went to Work: {ran:?}");
    assert_eq!(ran.unwrap_err().code, "h7/thread_account_needs_ok");
    at.file.update(|l| l.agree("claude", &work)).unwrap();
    assert!(at.call(Some("thread/1")).await.is_ok());
}

/// In any case of letters.
#[test]
fn no_documented_credential_variable_reaches_an_account() {
    let manifests = backend_manifests().unwrap();
    let claude = manifests.iter().find(|m| m.backend.id == "claude").unwrap();
    let names = [
        "ANTHROPIC_API_KEY",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_AUTH_TOKEN",
        "anthropic_api_key",
    ];
    let folder = std::env::temp_dir();
    let made = claude
        .account_env(&folder, names, &BTreeMap::new())
        .unwrap();
    let kept: Vec<_> = names
        .iter()
        .filter(|n| !matches!(made.env.get(**n), Some(None)))
        .collect();
    assert!(kept.is_empty(), "inherited: {kept:?}");
}

/// `h7 account main claude`: Main is another folder now, and what was agreed
/// about the Main before is forgotten. A message of this thread is held back
/// (`ThreadActor::leave_old_login`, then `may_send`).
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_call_sends_no_old_text_to_mains_new_login() {
    let other = std::env::temp_dir().join("h7-another-login");
    let at = Setup::new(&[("CLAUDE_CONFIG_DIR", other.to_str().unwrap())]);
    let (work, _) = at.account("Work");
    at.file.update(|l| l.agree(&work, "claude")).unwrap();
    // On Main, with text of Work, and all of it said in Main's old folder.
    let ev = t::CreatedEvent {
        backend: "claude".into(),
        cwd: "/p".into(),
        seen: vec!["claude".into(), work.clone()],
        ..Default::default()
    };
    at.log("thread/1", "thread.created", ev.encode_to_vec())
        .await;
    let forgot = at.file.update(|l| {
        l.accept_main("claude", Some(other.as_os_str()), None)?;
        Ok(l.agreed().is_empty())
    });
    assert!(forgot.unwrap(), "H7 says that it asks again");
    let ran = at.call(Some("thread/1")).await;
    assert!(
        ran.is_err(),
        "text of Work went to Main's new login: {ran:?}"
    );
    assert_eq!(ran.unwrap_err().code, "h7/thread_account_needs_ok");
}

/// The same after somebody else signed in to Work.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_call_sends_no_old_text_to_works_new_login() {
    let at = Setup::new(&[]);
    let (work, _) = at.account("Work");
    at.file.update(|l| l.agree("claude", &work)).unwrap();
    let ev = t::CreatedEvent {
        backend: work.clone(),
        cwd: "/p".into(),
        seen: vec!["claude".into(), work.clone()],
        ..Default::default()
    };
    at.log("thread/1", "thread.created", ev.encode_to_vec())
        .await;
    at.file.update(|l| l.begin_login(&work).map(drop)).unwrap();
    at.file
        .update(|l| {
            let count = l.begin_login(&work)?;
            l.end_login(&work, count)?;
            assert!(l.forget_agreed(&work));
            Ok(())
        })
        .unwrap();
    let ran = at.call(Some("thread/1")).await;
    assert!(
        ran.is_err(),
        "text of Main went to Work's new login: {ran:?}"
    );
}

/// As the first one, with a thread that a turn settled on Main.
#[tokio::test(flavor = "multi_thread")]
async fn a_settled_thread_sends_nothing_to_a_new_main_without_a_yes() {
    let other = std::env::temp_dir().join("h7-another-login");
    let at = Setup::new(&[("CLAUDE_CONFIG_DIR", other.to_str().unwrap())]);
    let (work, _) = at.account("Work");
    at.file.update(|l| l.agree(&work, "claude")).unwrap();
    let said = t::UserMessageEvent {
        text: "secret of Work".into(),
        ..Default::default()
    };
    at.created("thread/1", &work).await;
    at.log("thread/1", "thread.user_message", said.encode_to_vec())
        .await;
    // On Main, in its first folder, a turn brought the text there.
    at.moved("thread/1", &work, "claude").await;
    let hot = t::TierEvent {
        tier: "hot".into(),
        ..Default::default()
    };
    at.log("thread/1", "thread.tier", hot.encode_to_vec()).await;
    let started = t::SessionStartedEvent {
        session_id: "s1".into(),
        ..Default::default()
    };
    at.log(
        "thread/1",
        "thread.session_started",
        started.encode_to_vec(),
    )
    .await;
    at.log("thread/1", "thread.user_message", said.encode_to_vec())
        .await;
    at.log("thread/1", "thread.turn_started", vec![]).await;
    let ended = t::TurnEndedEvent {
        status: t::TurnStatus::Completed as i32,
        ..Default::default()
    };
    at.log("thread/1", "thread.turn_ended", ended.encode_to_vec())
        .await;
    // `h7 account main claude`: another folder, maybe somebody else's.
    at.file
        .update(|l| l.accept_main("claude", Some(other.as_os_str()), None))
        .unwrap();
    assert!(!at.file.read().unwrap().has_agreed(&work, "claude"));
    let ran = at.call(Some("thread/1")).await;
    assert!(ran.is_err(), "text of Work went to the new Main: {ran:?}");
}

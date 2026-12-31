#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Threads on added accounts: a process starts only in the folder of the
//! account its thread names, whatever happens to that account, and no other
//! login ever stands in.

use crate::support;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_accounts::{Account, AccountsError, AccountsFile, Around, MARKER, NewAccount};
use h7_backend_contract::{BackendEvent, BackendManifest, EventBody, TurnStatus};
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::{
    BoxFuture, Engine, EngineError, Input, NoTaint, RunEnd, SessionEvent, SessionStart, TaintPolicy,
};
use h7_identity::Tools;
use h7_kernel::store::{ActorStore, NewEntry};
use h7_kernel::{Address, Body, Grant};
use h7_services_api::pb;
use h7_services_api::pb::thread as t;
use h7_store::catchup::CatchUp;
use h7_threads::facts::SchemaFacts;
use h7_threads::grants::root_limits;
use h7_threads::host::{BackendHost, EngineFactory};
use h7_threads::logins::{Login, Logins};
use h7_threads::msg::{
    ChildAsk, CreateThread, ForkOf, SpawnChild, ThreadKind, ThreadMsg, ThreadReply,
};
use h7_threads::pool::{PoolConfig, PoolKey, Prestarted, ProcessPool};
use h7_threads::session::SessionHost;
use h7_threads::signals::TierEvent;
use h7_threads::state::{ThreadState, encode_created, encode_fork};
use h7_threads::{ThreadError, codes};
use proptest::prelude::*;
use prost::Message as _;
use support::{Rig, SwapCodec, a, create, iso, now_secs, rig_with};
use tokio::sync::mpsc;

/// What the fake programs saw and keep on their disks.
#[derive(Default)]
struct Seen {
    /// Runs while the next program starts.
    starting: Option<Box<dyn FnOnce() + Send>>,
    starts: Vec<SessionStart>,
    /// The folder each session was made in; `None` is the main login's.
    sessions: BTreeMap<String, Option<String>>,
    /// Sessions that were opened in another folder than their own.
    strayed: Vec<String>,
    /// Every message, with the folder of the process that got it.
    got: Vec<(Option<String>, String)>,
    stops: usize,
    /// No program starts in a folder it cannot write in.
    strict: bool,
}

/// A program with accounts. It answers every message; `hang` runs until it
/// is interrupted, `deaf` until the process ends, and the turn of `fail`
/// fails.
struct Program {
    manifest: BackendManifest,
    seen: Arc<Mutex<Seen>>,
}

struct Running {
    id: String,
    folder: Option<String>,
    seen: Arc<Mutex<Seen>>,
    events: mpsc::Sender<SessionEvent>,
    deaf: AtomicBool,
}

fn turn_ended(status: TurnStatus) -> EventBody {
    EventBody::TurnEnded {
        status,
        usage: Default::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 1,
    }
}

impl Engine for Running {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let bodies = match input {
                Input::User { text, .. } => {
                    let ends = match text.as_str() {
                        "hang" => None,
                        "deaf" => {
                            self.deaf.store(true, Ordering::SeqCst);
                            None
                        }
                        "fail" => Some(TurnStatus::Failed),
                        _ => Some(TurnStatus::Completed),
                    };
                    let got = (self.folder.clone(), text);
                    self.seen.lock().unwrap().got.push(got);
                    let mut bodies = vec![
                        EventBody::Started {
                            resumed: None,
                            session_id: self.id.clone(),
                            model: String::new(),
                            cwd: String::new(),
                            mode: String::new(),
                            tools: vec![],
                            mcp_servers: vec![],
                            slash_commands: vec![],
                        },
                        EventBody::TurnStarted,
                    ];
                    if self.seen.lock().unwrap().got.last().unwrap().1 == "eacces" {
                        // What `runtime/src/process.rs` says with the last
                        // line of a program's stderr.
                        let folder = self.folder.as_deref().unwrap_or("main");
                        let text =
                            format!("claude exited (code 1): EACCES, open '{folder}/x.json'");
                        bodies.push(EventBody::error("h7/backend_exited", text));
                    }
                    bodies.extend(ends.map(turn_ended));
                    bodies
                }
                Input::Interrupt if self.deaf.load(Ordering::SeqCst) => vec![],
                Input::Interrupt => vec![turn_ended(TurnStatus::Interrupted)],
                _ => vec![],
            };
            for body in bodies {
                let e = SessionEvent::Backend(BackendEvent::main(body));
                self.events.send(e).await.unwrap();
            }
            Ok(())
        })
    }

    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        let mut seen = self.seen.lock().unwrap();
        seen.stops += 1;
        let session_id = Some(self.id.clone());
        Box::pin(async move {
            RunEnd {
                session_id,
                ..RunEnd::default()
            }
        })
    }
}

impl EngineFactory for Program {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }

    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let folder = start.env.get("AGENT_HOME").cloned().flatten();
        let starting = self.seen.lock().unwrap().starting.take();
        if let Some(starting) = starting {
            starting();
        }
        let mut seen = self.seen.lock().unwrap();
        seen.starts.push(start.clone());
        let id = match &start.resume {
            Some(id) => {
                if seen.sessions.get(id) != Some(&folder) {
                    seen.strayed.push(id.clone());
                }
                id.clone()
            }
            None => format!("s{}", seen.sessions.len()),
        };
        seen.sessions.insert(id.clone(), folder.clone());
        let (events_tx, events) = mpsc::channel(16);
        let engine = Box::new(Running {
            id,
            folder: folder.clone(),
            seen: self.seen.clone(),
            events: events_tx,
            deaf: AtomicBool::new(false),
        });
        let read_only = |f: &String| std::fs::metadata(f).unwrap().permissions().readonly();
        let refused = seen.strict && folder.as_ref().is_some_and(read_only);
        Box::pin(async move {
            if refused {
                return Err(ThreadError::Session {
                    addr: a("h7://h7/host"),
                    code: "h7/backend_spawn_failed",
                    source: ThreadError::source_of(std::io::Error::other("no")),
                });
            }
            Ok(Prestarted {
                engine,
                events,
                pid: None,
                paid_by: Vec::new(),
            })
        })
    }
}

/// `agent` and `other`; both keep their login where `AGENT_HOME` says.
/// `cli` is only asked who is signed in.
fn program(id: &str, cli: &str, seen: &Arc<Mutex<Seen>>) -> Arc<Program> {
    let modes = ["default", "plan", "auto"]
        .map(|mode| format!("[[modes]]\nid = \"{mode}\"\nname = \"{mode}\"\n\n"))
        .concat();
    let manifest = BackendManifest::parse(&format!(
        "[backend]\nid = \"{id}\"\nname = \"The {id}\"\nkind = \"cli\"\nprotocol = \"p\"\n\n\
         [capabilities]\nresume = true\nfork = true\n\n{modes}[install]\nprogram = '{cli}'\n\n\
         [accounts]\nfolder_env = \"AGENT_HOME\"\nlogin = [\"in\"]\nlogout = [\"out\"]\n\
         status = [\"status\"]\nlogin_files = [\"auth.json\"]\nclear_env = [\"VENDOR_*\"]\n\
         model_env = {{ AGENT_ONLY_MODEL = \"1\" }}\n\n\
         [accounts.settings]\nproject = [\".agent/settings.json\"]\nfolder = [\"own.toml\"]\n\
         keys = [\"keyHelper\"]\nenv = \"env\"\nharmless_env = [\"VENDOR_MODEL\"]\n"
    ));
    Arc::new(Program {
        manifest: manifest.unwrap(),
        seen: seen.clone(),
    })
}

/// An H7 home with its accounts, and the programs.
struct Home {
    dir: tempfile::TempDir,
    file: AccountsFile,
    seen: Arc<Mutex<Seen>>,
    /// The environment of the server.
    env: Vec<(OsString, OsString)>,
    /// The program of both.
    cli: String,
    /// The folder of the threads.
    project: PathBuf,
}

fn home() -> Home {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    Home {
        cli: "h7-no-such-program".into(),
        project,
        file: AccountsFile::new(dir.path()),
        dir,
        seen: Arc::default(),
        env: vec![
            ("PATH".into(), "/bin".into()),
            ("VENDOR_NEW_THING".into(), "key-of-main".into()),
        ],
    }
}

impl Home {
    /// Adds an account and signs it in.
    fn add(&self, backend: &str, name: &str) -> Account {
        let new = NewAccount {
            backend,
            name,
            folder: None,
            main: None,
            around: Around::default(),
        };
        let id = self.file.add(&new).unwrap().id.to_string();
        self.sign_in(&id);
        self.file.read().unwrap().get(&id).unwrap().clone()
    }

    fn sign_in(&self, id: &str) {
        let count = self.file.update(|a| a.begin_login(id)).unwrap();
        self.file.update(|a| a.end_login(id, count)).unwrap();
    }

    fn logins(&self) -> Arc<Logins> {
        Logins::open(self.dir.path(), self.env.clone())
    }

    fn host_over(&self, host: BackendHost, logins: Arc<Logins>) -> BackendHost {
        host.with_logins(logins)
            .with_backend(program("agent", &self.cli, &self.seen))
            .with_backend(program("other", &self.cli, &self.seen))
    }

    fn host(&self) -> BackendHost {
        let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec));
        self.host_over(host, self.logins())
    }

    fn starts(&self) -> usize {
        self.seen.lock().unwrap().starts.len()
    }

    fn stops(&self) -> usize {
        self.seen.lock().unwrap().stops
    }

    fn last_start(&self) -> SessionStart {
        self.seen.lock().unwrap().starts.last().unwrap().clone()
    }

    /// The folder of the process that got the last message.
    fn last_folder(&self) -> Option<PathBuf> {
        let seen = self.seen.lock().unwrap();
        seen.got.last().unwrap().0.clone().map(PathBuf::from)
    }
}

impl Home {
    fn agree(&self, from: &str, to: &str) {
        self.file.update(|a| a.agree(from, to)).unwrap();
    }

    /// Both programs say that nobody is signed in.
    fn signed_out(&mut self) {
        let name = if cfg!(windows) { "out.cmd" } else { "out" };
        let path = self.dir.path().join(name);
        let text = r#"{"loggedIn":false}"#;
        let text = match cfg!(windows) {
            true => format!("@echo {text}\r\n@exit /b 1\r\n"),
            false => format!("#!/bin/sh\necho '{text}'\nexit 1\n"),
        };
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&path, mode).unwrap();
        }
        self.cli = path.to_str().unwrap().to_owned();
    }

    fn write(&self, path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// A server on a [`Home`] with one thread.
struct Shop {
    rig: Rig,
    at: Address,
    turns: usize,
    /// The server's.
    logins: Arc<Logins>,
    home: PathBuf,
}

async fn shop(home: &Home, backend: &str) -> Shop {
    shop_in(home, backend, None).await
}

async fn shop_in(home: &Home, backend: &str, mode: Option<&str>) -> Shop {
    let logins = home.logins();
    let theirs = logins.clone();
    let mut rig = rig_with(|mut d| {
        let store: Arc<dyn ActorStore> = Arc::new(d.store.logs().clone());
        let host = BackendHost::new(store, Arc::new(SwapCodec));
        d.host = Arc::new(home.host_over(host, theirs));
        let provider = h7_accounts::Provider {
            backend: "agent".into(),
            login_files: vec!["auth.json".into()],
            login_folders: vec![],
            main: vec![],
        };
        let shield = h7_accounts::Shield::new(home.dir.path(), vec![provider]);
        d.with_shield(Arc::new(shield))
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    let ThreadMsg::Create(c) = create("shop") else {
        panic!("a create")
    };
    let c = CreateThread {
        backend: backend.into(),
        cwd: home.project.clone(),
        mode: mode.map(str::to_owned),
        ..c
    };
    rig.call(&at, ThreadMsg::Create(c)).await;
    Shop {
        rig,
        at,
        turns: 0,
        logins,
        home: home.dir.path().to_owned(),
    }
}

impl Shop {
    async fn ask_as(
        &mut self,
        grant: Grant,
        method: &str,
        args: impl prost::Message,
    ) -> Result<Vec<u8>, pb::common::ServiceError> {
        let call = pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args: args.encode_to_vec(),
        };
        let body = Body::wire(call.encode_to_vec());
        let body = self.rig.call_body_as(&self.at.clone(), body, grant).await;
        let reply = pb::common::Reply::decode(body.as_wire().unwrap().as_ref()).unwrap();
        match reply.result.unwrap() {
            pb::common::reply::Result::Ok(bytes) => Ok(bytes),
            pb::common::reply::Result::Error(e) => Err(e),
        }
    }

    async fn send(&mut self, text: &str) -> Result<(), pb::common::ServiceError> {
        let args = t::SendRequest {
            text: text.into(),
            images: vec![],
        };
        let grant = self.rig.grant.clone();
        self.ask_as(grant, "send", args).await.map(drop)
    }

    /// Sends `text` and waits for the end of its turn in the log.
    async fn say(&mut self, text: &str) -> Result<(), pb::common::ServiceError> {
        self.send(text).await?;
        self.turn_ends().await;
        Ok(())
    }

    /// Waits until the thread has read the end of one more turn: until then
    /// its next message waits in the queue.
    async fn turn_ends(&mut self) {
        self.turns += 1;
        let (at, tiers) = (self.at.clone(), self.rig.tiers.clone());
        let ended =
            |e: &&TierEvent| matches!(e, TierEvent::Busy { thread, busy: false } if *thread == at);
        let all = || tiers.0.lock().unwrap().iter().filter(ended).count() >= self.turns;
        self.rig.until("the end of the turn", all).await;
    }

    /// Sends `text` to the running turn, which does not take it.
    async fn steer_refused(&mut self, text: &str) -> pb::common::ServiceError {
        let args = t::SteerRequest { text: text.into() };
        let grant = self.rig.grant.clone();
        let sent = self.ask_as(grant, "steer", args).await;
        sent.expect_err("a refusal")
    }

    async fn refused(&mut self, text: &str) -> pb::common::ServiceError {
        self.send(text).await.expect_err("a refusal")
    }

    /// Stops the process, and the actor: its next message rebuilds it.
    async fn restart(&mut self) {
        let at = self.at.clone();
        self.rig.call(&at, ThreadMsg::Cool).await;
        self.rig.kernel.park(&at).await.unwrap();
    }

    /// A thread on `backend` that was made before the list broke: with it
    /// broken no new one starts.
    async fn made(&mut self, backend: &str) {
        let ThreadMsg::Create(mut c) = create("shop") else {
            panic!("a create")
        };
        c.backend = backend.into();
        let made = encode_created(&c, &self.at, None).unwrap();
        self.log("thread.created", made).await;
        self.rig.kernel.park(&self.at).await.unwrap();
    }

    async fn log(&self, kind: &str, payload: Vec<u8>) {
        let e = NewEntry::new(self.at.clone(), kind, Bytes::from(payload));
        let store: Arc<dyn ActorStore> = Arc::new(self.rig.store.logs().clone());
        store.append(&self.at, &e).await.unwrap();
    }

    /// Moves the thread as its log would say it, with the user's word.
    async fn move_to(&mut self, from: &str, to: &str) {
        self.restart().await;
        let user = AccountsFile::new(&self.home);
        user.update(|a| a.agree(from, to)).unwrap();
        let ev = t::BackendSwappedEvent {
            from: from.into(),
            backend: to.into(),
            ..Default::default()
        };
        self.log("thread.backend_swapped", ev.encode_to_vec()).await;
    }

    async fn notices(&self) -> Vec<String> {
        let genesis = h7_kernel::genesis_hash(&self.at);
        let logs = self.rig.store.logs();
        let CatchUp::Entries { entries, .. } =
            logs.catch_up(&self.at, 0, genesis, 10_000).await.unwrap()
        else {
            panic!("entries")
        };
        entries
            .iter()
            .filter(|e| e.entry.kind == "thread.notice")
            .map(|e| {
                t::NoticeEvent::decode(e.entry.payload.as_ref())
                    .unwrap()
                    .text
            })
            .collect()
    }

    async fn kinds(&self) -> Vec<String> {
        self.rig.kinds(&self.at).await
    }
}

#[tokio::test]
async fn an_account_runs_in_its_folder_and_the_thread_keeps_nothing_of_it() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("one").await.unwrap();
    assert_eq!(home.last_folder(), Some(work.folder.clone()));
    let start = home.last_start();
    assert_eq!(start.backend, work.id.as_str());
    assert_eq!(start.env["VENDOR_NEW_THING"], None);

    // Warm, and after a restart: its session, in its folder.
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Cool).await;
    s.say("two").await.unwrap();
    s.restart().await;
    s.say("three").await.unwrap();
    assert_eq!(home.last_start().resume.as_deref(), Some("s0"));
    assert_eq!(home.last_folder(), Some(work.folder.clone()));

    s.restart().await;
    let kept = s.rig.store.latest_snapshot(&at).unwrap().unwrap().state;
    let kept = String::from_utf8_lossy(&kept);
    assert!(kept.contains(work.id.as_str()));
    assert!(!kept.contains("AGENT_HOME") && !kept.contains("VENDOR_NEW_THING"));
}

#[tokio::test]
async fn main_keeps_the_servers_environment() {
    let home = home();
    home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    assert_eq!(home.last_start().env, BTreeMap::new());
    assert_eq!(home.last_folder(), None);
}

/// What can happen to an account, its code, whether it stops the process,
/// and how it is put right.
type Trouble = (&'static str, bool, fn(&Home, &Account), fn(&Home, &Account));

fn away(work: &Account) -> PathBuf {
    let name = work.folder.file_name().unwrap().to_str().unwrap();
    work.folder.with_file_name(format!("{name}-away"))
}

const TROUBLES: [Trouble; 5] = [
    (
        "h7/account_missing",
        true,
        |_, work| std::fs::rename(&work.folder, away(work)).unwrap(),
        |_, work| std::fs::rename(away(work), &work.folder).unwrap(),
    ),
    // Its disk is not mounted: the empty mount point is there.
    (
        "h7/account_missing",
        true,
        |_, work| {
            std::fs::rename(&work.folder, away(work)).unwrap();
            std::fs::create_dir(&work.folder).unwrap();
        },
        |_, work| {
            assert_eq!(std::fs::read_dir(&work.folder).unwrap().count(), 0);
            std::fs::remove_dir(&work.folder).unwrap();
            std::fs::rename(away(work), &work.folder).unwrap();
        },
    ),
    (
        "h7/account_missing",
        true,
        |_, work| std::fs::write(work.folder.join(MARKER), "agent.aaaaaaaa").unwrap(),
        |_, work| std::fs::write(work.folder.join(MARKER), work.id.as_str()).unwrap(),
    ),
    (
        "h7/account_not_ready",
        true,
        |home, work| {
            let id = work.id.as_str();
            home.file.update(|a| a.begin_login(id)).unwrap();
        },
        |home, work| home.sign_in(work.id.as_str()),
    ),
    (
        "h7/account_list_unreadable",
        false,
        |home, _| {
            std::fs::rename(home.file.path(), home.dir.path().join("kept")).unwrap();
            std::fs::write(home.file.path(), "version = 2").unwrap();
        },
        |home, _| std::fs::rename(home.dir.path().join("kept"), home.file.path()).unwrap(),
    ),
];

#[tokio::test]
async fn an_account_that_cannot_be_used_starts_nothing_and_then_goes_on() {
    for (n, (code, _, breaks, mends)) in TROUBLES.into_iter().enumerate() {
        let home = home();
        let work = home.add("agent", "Work");
        let mut s = shop(&home, work.id.as_str()).await;
        s.say("one").await.unwrap();
        s.restart().await;
        let before = s.kinds().await;
        breaks(&home, &work);
        for _ in 0..3 {
            let e = s.refused("two").await;
            assert_eq!(e.code, code, "{n}");
            assert!(!e.next.is_empty(), "{n}");
        }
        assert_eq!(home.starts(), 1, "{n}");
        assert_eq!(s.kinds().await, before, "{n}: nothing is in the log");
        mends(&home, &work);
        s.say("three").await.unwrap();
        assert_eq!(home.last_start().resume.as_deref(), Some("s0"), "{n}");
        assert_eq!(home.last_folder(), Some(work.folder.clone()), "{n}");
    }
}

#[tokio::test]
async fn a_running_process_gets_no_message_once_its_account_cannot_be_used() {
    for (n, (code, stops, breaks, mends)) in TROUBLES.into_iter().enumerate() {
        let home = home();
        let work = home.add("agent", "Work");
        let mut s = shop(&home, work.id.as_str()).await;
        s.say("one").await.unwrap();
        breaks(&home, &work);
        assert_eq!(s.refused("two").await.code, code, "{n}");
        assert_eq!(home.stops(), usize::from(stops), "{n}");
        mends(&home, &work);
        s.say("three").await.unwrap();
        assert_eq!(home.starts(), 1 + usize::from(stops), "{n}");
        let got = home.seen.lock().unwrap().got.clone();
        let texts: Vec<&str> = got.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["one", "three"], "{n}");
        assert!(home.seen.lock().unwrap().strayed.is_empty(), "{n}");
    }
}

#[tokio::test]
async fn a_removed_account_stops_its_idle_process_and_nothing_stands_in() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.logins.watch();
    s.say("one").await.unwrap();
    home.file.update(|a| a.remove(work.id.as_str())).unwrap();
    // Nobody asks the thread for it.
    s.rig.until("the stop", || home.stops() == 1).await;
    let e = s.refused("two").await;
    assert_eq!(e.code, "h7/account_missing");
    assert_eq!(e.message, "Work was removed. Nothing was sent.");
    assert_eq!(e.next, "type /account agent main to carry on");
    assert_eq!(home.starts(), 1);
    // The way out: the thread goes on elsewhere.
    s.move_to(work.id.as_str(), "agent").await;
    s.say("three").await.unwrap();
    assert_eq!(home.last_folder(), None);
    assert_eq!(home.last_start().resume, None);
}

#[tokio::test]
async fn a_removed_account_stops_a_running_turn_and_the_thread_can_go_on() {
    // One turn ends when it is interrupted, the other must be cut off.
    for turn in ["hang", "deaf"] {
        a_turn_on_a_removed_account(turn).await;
    }
}

async fn a_turn_on_a_removed_account(turn: &str) {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.logins.watch();
    s.send(turn).await.unwrap();
    home.file.update(|a| a.remove(work.id.as_str())).unwrap();
    s.rig.until("the stop", || home.stops() == 1).await;
    let e = s.refused("two").await;
    assert_eq!(e.message, "Work was removed. Nothing was sent.");
    assert_eq!(
        s.notices().await,
        ["The agent (Work) was removed, so what still ran on it was stopped."]
    );
    s.turns = usize::from(turn == "hang");
    let ended = s.kinds().await;
    let ended = ended.iter().filter(|k| *k == "thread.turn_ended").count();
    assert_eq!(ended, s.turns);
    s.move_to(work.id.as_str(), "agent").await;
    s.say("three").await.unwrap();
    assert_eq!(home.last_folder(), None);
}

#[tokio::test]
async fn a_turn_ends_on_the_login_it_began_on_and_the_next_message_gets_the_new_one() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.send("hang").await.unwrap();
    home.sign_in(work.id.as_str());
    let e = s.steer_refused("two").await;
    assert_eq!(e.code, codes::THREAD_NOT_STOPPED);
    assert!(e.message.contains("signed in again"), "{}", e.message);
    assert_eq!(home.stops(), 0, "the turn goes on");

    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Interrupt).await;
    s.turn_ends().await;
    s.rig.until("the stop", || home.stops() == 1).await;
    s.say("three").await.unwrap();
    assert_eq!(home.starts(), 2);
    assert_eq!(home.last_start().resume.as_deref(), Some("s0"));
}

#[tokio::test]
async fn main_never_runs_on_another_login_than_before() {
    // What the server's variable is, once Main was recorded as "not set",
    // and whether the list can be read.
    type Case = (&'static str, fn(&Account) -> PathBuf, bool);
    let cases: [Case; 4] = [
        ("another folder", |_| "/some/where".into(), true),
        ("an account's folder", |work| work.folder.clone(), true),
        ("an account's folder", |work| work.folder.clone(), false),
        (
            "another folder, nobody knows",
            |_| "/some/where".into(),
            false,
        ),
    ];
    for (what, value, readable) in cases {
        let mut home = home();
        let work = home.add("agent", "Work");
        let value = value(&work);
        home.env.push(("AGENT_HOME".into(), value.into()));
        if !readable {
            std::fs::write(home.file.path(), "?").unwrap();
        }
        let mut s = shop(&home, "agent").await;
        if !readable {
            assert!(s.kinds().await.is_empty(), "{what}: a new thread started");
            s.made("agent").await;
        }
        if what.ends_with("nobody knows") {
            s.say("one").await.unwrap();
            continue;
        }
        let e = s.refused("one").await;
        assert_eq!(e.code, "h7/account_main_changed", "{what}, {readable}");
        assert_eq!(home.starts(), 0, "{what}, {readable}");
        // Nor does a probe, which belongs to no thread.
        let probe = home.logins().guard(program("agent", &home.cli, &home.seen));
        let start = SessionStart::new("agent", std::env::temp_dir());
        let Err(e) = probe.start(&start).await else {
            panic!("{what}: the probe ran")
        };
        assert_eq!(e.code(), "h7/account_main_changed");
        assert_eq!(home.starts(), 0, "{what}, {readable}");
    }
}

#[tokio::test]
async fn with_one_login_any_folder_is_mains() {
    let mut home = home();
    home.env.push(("AGENT_HOME".into(), "/some/where".into()));
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    // An account of another backend changes nothing for this one.
    home.add("other", "Work");
    s.say("two").await.unwrap();
    // The first of its own does: Main was recorded as "not set".
    home.add("agent", "Work");
    assert_eq!(s.refused("three").await.code, "h7/account_main_changed");
    assert_eq!(home.stops(), 1);
}

#[tokio::test]
async fn a_copied_home_uses_no_account_of_the_first() {
    let first = home();
    let work = first.add("agent", "Work");
    let second = home();
    std::fs::copy(first.file.path(), second.file.path()).unwrap();
    let mut s = shop(&second, work.id.as_str()).await;
    assert_eq!(s.refused("one").await.code, "h7/account_missing");
    assert_eq!(second.starts(), 0);
}

#[tokio::test]
async fn only_who_may_use_accounts_sees_where_a_folder_is() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    std::fs::remove_dir_all(&work.folder).unwrap();
    let folder = work.folder.to_str().unwrap();
    for (tools, sees) in [
        (vec!["thread:send"], false),
        (vec!["thread:send", "accounts:use"], true),
    ] {
        let mut limits = root_limits("you", None, &iso(), now_secs()).unwrap();
        limits.tools = Tools::only(tools);
        let grant = s.rig.deps.grants.issue(&Rig::client(), &limits).unwrap();
        let grant = Grant::Token(Bytes::from(grant.token.as_bytes().to_vec()));
        let send = t::SendRequest {
            text: "one".into(),
            images: vec![],
        };
        let e = s.ask_as(grant, "send", send).await.unwrap_err();
        assert!(e.message.starts_with("Work's folder is missing"));
        assert_eq!(e.message.contains(folder), sees, "{}", e.message);
    }
    let at = s.at.clone();
    let say = ThreadMsg::Say(h7_threads::msg::Say {
        text: "one".into(),
        images: vec![],
    });
    let ThreadReply::Failed { message, .. } = s.rig.call(&at, say).await else {
        panic!("a refusal")
    };
    assert!(!message.contains(folder), "{message}");
}

#[test]
fn a_child_of_a_removed_account_is_told_to_start_again() {
    let next = |addr: &str| {
        let why = AccountsError::Removed {
            backend: "agent".into(),
            name: "Work".into(),
        };
        let e = ThreadError::Login {
            addr: a(addr),
            why: Box::new(why),
        };
        e.next_step().into_owned()
    };
    assert_eq!(
        next("h7://you/laptop/thread/1"),
        "type /account agent main to carry on"
    );
    assert_eq!(
        next("h7://you/laptop/thread/1/agent/x"),
        "start this agent again from its parent thread"
    );
}

#[tokio::test]
async fn neither_a_swap_nor_a_child_can_name_an_account() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let swap = t::SwapBackendRequest {
        backend: work.id.to_string(),
        model: None,
    };
    let grant = s.rig.grant.clone();
    let e = s.ask_as(grant, "swap_backend", swap).await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert_eq!(s.on().await, "agent");
    let spawn = ThreadMsg::Spawn(SpawnChild {
        kind: ThreadKind::Agent,
        id: "x".into(),
        title: "x".into(),
        backend: work.id.to_string(),
        model: None,
        prompt: "hi".into(),
        ask: ChildAsk::default(),
    });
    let at = s.at.clone();
    let reply = s.rig.call(&at, spawn).await;
    assert!(matches!(reply, ThreadReply::Failed { .. }), "{reply:?}");
    assert_eq!(home.starts(), 0);
}

#[test]
fn a_login_is_named_once_there_are_two_and_the_backends_stay_two() {
    let home = home();
    let name = |id: &str| home.host().manifest(id).map(|m| m.backend.name);
    assert_eq!(name("agent").unwrap(), "The agent");
    let work = home.add("agent", "Work");
    assert_eq!(name("agent").unwrap(), "The agent (Main)");
    assert_eq!(name(work.id.as_str()).unwrap(), "The agent (Work)");
    assert_eq!(name("other").unwrap(), "The other");
    assert_eq!(name("nobody.aaaaaaaa"), None);
    assert_eq!(home.host().backends(), ["agent", "other"]);
}

#[tokio::test]
async fn every_start_of_an_account_gets_the_same_environment() {
    let home = home();
    let work = home.add("agent", "Work");
    let host = home.host();
    let resolver = host.resolver();
    let at = a("h7://you/laptop/thread/1");
    let resolved = resolver.resolve(&at, work.id.as_str()).await.unwrap();
    let manifest = resolved.factory.manifest();
    assert_eq!(manifest.backend.id, work.id.as_str());
    assert_eq!(resolved.login, Login::of(&work));
    let new = SessionStart::new(work.id.as_str(), std::env::temp_dir());
    let mut resumed = new.clone();
    resumed.resume = Some("s0".into());
    let mut forked = resumed.clone();
    forked.fork = true;
    // Somebody's own variable cannot name another login either.
    let mut bent = new.clone();
    bent.env = BTreeMap::from([
        ("AGENT_HOME".into(), Some("/else/where".into())),
        ("VENDOR_KEY".into(), Some("k".into())),
        ("COLOR".into(), Some("no".into())),
    ]);
    for (start, own) in [
        (new, None),
        (resumed, None),
        (forked, None),
        (bent, Some("no")),
    ] {
        resolved.factory.start(&start).await.unwrap();
        let env = home.last_start().env;
        assert_eq!(env["AGENT_HOME"].as_deref(), work.folder.to_str());
        assert!(!matches!(env.get("VENDOR_KEY"), Some(Some(_))));
        assert_eq!(env["VENDOR_NEW_THING"], None);
        assert_eq!(env.get("COLOR").cloned().flatten().as_deref(), own);
    }
    let unknown = resolver.resolve(&at, "agent.aaaaaaaa").await.err().unwrap();
    assert_eq!(unknown.code(), "h7/account_unknown");
}

#[tokio::test]
async fn the_pool_starts_each_account_under_its_own_id_and_drops_an_old_login() {
    let home = home();
    let work = home.add("agent", "Work");
    let logins = home.logins();
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec));
    let host = home.host_over(host, logins.clone());
    let pool = ProcessPool::new(PoolConfig::default(), host.prestarter());
    let key = |id: &str, login: Login| PoolKey {
        backend: id.into(),
        cwd: std::env::temp_dir(),
        login,
    };
    let id = work.id.as_str();
    pool.want(&key("agent", Login::default()));
    pool.want(&key(id, Login::of(&work)));
    assert!(pool.refill().await.is_empty());
    let started: Vec<Option<String>> = {
        let seen = home.seen.lock().unwrap();
        let folder = |s: &SessionStart| s.env.get("AGENT_HOME").cloned().flatten();
        seen.starts.iter().map(folder).collect()
    };
    assert_eq!(started.len(), 2);
    assert!(started.contains(&None));
    assert!(started.contains(&work.folder.to_str().map(str::to_owned)));

    home.sign_in(id);
    // Any check reads the file.
    let at = a("h7://you/laptop/thread/1");
    let now = host.login(&at, id).await.unwrap();
    assert!(pool.take(&key(id, now)).is_none(), "an old login");
    pool.refill().await;
    assert_eq!(home.stops(), 1, "the old one, though nobody took it");
    assert_eq!(pool.stats().ready, 1);
    assert!(pool.take(&key("agent", Login::default())).is_some());
}

// Windows has no read-only folders.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_written_is_named_as_the_cause() {
    use std::os::unix::fs::PermissionsExt;
    let home = home();
    let work = home.add("agent", "Work");
    let mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&work.folder, mode).unwrap();
    };
    mode(0o500);
    if work.check_writable().is_ok() {
        // The superuser writes everywhere.
        return mode(0o700);
    }
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("fail").await.unwrap();
    let said = "H7 cannot write in Work's folder: ";
    for _ in 0..500 {
        if s.notices().await.iter().any(|text| text.starts_with(said)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let notices = s.notices().await;
    assert!(notices.last().unwrap().starts_with(said), "{notices:?}");

    s.restart().await;
    home.seen.lock().unwrap().strict = true;
    let e = s.refused("two").await;
    assert_eq!(e.code, "h7/account_not_writable");
    assert!(e.message.starts_with(said), "{}", e.message);
    mode(0o700);
    // Another cause keeps its own error, and Main has no folder to check.
    s.say("fail").await.unwrap();
    assert_eq!(s.notices().await.len(), notices.len());
}

type Answer<T> = Result<T, pb::common::ServiceError>;

impl Shop {
    fn grant(&self, tools: &[&str]) -> Grant {
        let mut limits = root_limits("you", None, &iso(), now_secs()).unwrap();
        limits.tools = Tools::from_list(tools.iter().copied());
        let grant = self.rig.deps.grants.issue(&Rig::client(), &limits).unwrap();
        Grant::Token(Bytes::from(grant.token.as_bytes().to_vec()))
    }

    async fn use_as(
        &mut self,
        tools: &[&str],
        req: t::UseAccountRequest,
    ) -> Answer<(bool, Vec<String>)> {
        let grant = self.grant(tools);
        let bytes = self.ask_as(grant, "use_account", req).await?;
        let reply = t::UseAccountReply::decode(bytes.as_slice()).unwrap();
        Ok((reply.moved, reply.needs_ok))
    }

    /// The user moves the thread to `account`, and says yes to `accepted`.
    async fn use_account(
        &mut self,
        account: &str,
        accepted: &[&str],
    ) -> Answer<(bool, Vec<String>)> {
        let req = t::UseAccountRequest {
            account: account.into(),
            accepted: accepted.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        };
        self.use_as(&["*", "accounts:use"], req).await
    }

    /// As `/backend` typed in the person's own window.
    async fn swap(&mut self, backend: &str) -> Answer<bool> {
        let grant = self.grant(&["thread:control", "accounts:use"]);
        self.swap_as(grant, backend).await
    }

    async fn swap_as(&mut self, grant: Grant, backend: &str) -> Answer<bool> {
        let req = t::SwapBackendRequest {
            backend: backend.into(),
            model: None,
        };
        let bytes = self.ask_as(grant, "swap_backend", req).await?;
        Ok(t::SwapBackendReply::decode(bytes.as_slice())
            .unwrap()
            .swapped)
    }

    async fn state(&self, at: &Address) -> ThreadState {
        let mut state = ThreadState::new(at);
        let genesis = h7_kernel::genesis_hash(at);
        let logs = self.rig.store.logs();
        let CatchUp::Entries { entries, .. } = logs.catch_up(at, 0, genesis, 10_000).await.unwrap()
        else {
            panic!("entries")
        };
        for e in entries {
            state.apply(at, &e.entry, e.hash, &SchemaFacts);
        }
        state
    }

    /// A move that waited was made.
    async fn moved_to(&mut self, login: &str) {
        let at = self.at.clone();
        for _ in 0..500 {
            // It looks again with each letter.
            self.rig.call(&at, ThreadMsg::Status).await;
            if self.on().await == login {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("still on {}", self.on().await);
    }

    async fn on(&self) -> String {
        self.state(&self.at).await.login().to_owned()
    }

    async fn fork(&mut self) -> Answer<Address> {
        let grant = self.rig.grant.clone();
        let bytes = self
            .ask_as(grant, "fork", t::ForkRequest::default())
            .await?;
        let reply = t::ForkReply::decode(bytes.as_slice()).unwrap();
        Ok(reply.thread.parse().unwrap())
    }

    async fn spawn(&mut self, id: &str, backend: &str) -> ThreadReply {
        let at = self.at.clone();
        let spawn = ThreadMsg::Spawn(SpawnChild {
            kind: ThreadKind::Agent,
            id: id.into(),
            title: "tests".into(),
            backend: backend.into(),
            model: None,
            prompt: String::new(),
            ask: ChildAsk::default(),
        });
        self.rig.call(&at, spawn).await
    }
}

fn yes(moved: bool) -> (bool, Vec<String>) {
    (moved, vec![])
}

#[tokio::test]
async fn text_goes_to_an_account_only_once_the_user_agreed_to_the_direction() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    let before = s.kinds().await;
    let asked = s.use_account(work, &[]).await.unwrap();
    assert_eq!(asked, (false, vec!["agent".to_owned()]));
    // Yes to something else is no yes.
    assert_eq!(s.use_account(work, &[work]).await.unwrap(), asked);
    assert_eq!(s.kinds().await, before);

    assert_eq!(s.use_account(work, &["agent"]).await.unwrap(), yes(true));
    assert_eq!(
        s.notices().await,
        [
            "This thread is on The agent (Work) now. Your next message also sends the \
          conversation so far to that account."
        ]
    );
    assert_eq!(s.use_account(work, &[]).await.unwrap(), yes(false));
    s.say("two").await.unwrap();
    assert!(home.last_folder().is_some());
    let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
    assert!(got.contains("one") && got.ends_with("two"), "{got}");

    // The way back is another direction.
    let asked = s.use_account("agent", &[]).await.unwrap();
    assert_eq!(asked, (false, vec![work.to_owned()]));
    assert_eq!(s.use_account("agent", &[work]).await.unwrap(), yes(true));
    assert_eq!(
        s.notices().await.last().unwrap(),
        "This thread is on The agent (Main) now. It goes on in its earlier chat, and your next \
         message also sends what it missed since then to that account."
    );
    // Nothing was said since: it was never away from there.
    assert_eq!(s.use_account(work, &[]).await.unwrap(), yes(true));
    assert_eq!(
        s.notices().await.last().unwrap(),
        "This thread is on The agent (Work) now. It goes on in its earlier chat and missed \
         nothing since."
    );
}

#[tokio::test]
async fn before_anything_was_said_nothing_is_asked() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    assert_eq!(
        s.use_account(work.id.as_str(), &[]).await.unwrap(),
        yes(true)
    );
    assert_eq!(
        s.notices().await,
        ["This thread is on The agent (Work) now."]
    );
    assert_eq!(home.starts(), 0);
}

#[tokio::test]
async fn text_does_not_reach_an_account_by_way_of_another_one() {
    let home = home();
    let (work, uni) = (home.add("agent", "Work"), home.add("agent", "Uni"));
    let (work, uni) = (work.id.as_str(), uni.id.as_str());
    home.agree("agent", work);
    home.agree(work, uni);
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    // Work gets no message in between, so it is no source.
    s.use_account(work, &[]).await.unwrap();
    let asked = (false, vec!["agent".to_owned()]);
    assert_eq!(s.use_account(uni, &[]).await.unwrap(), asked);
    s.say("two").await.unwrap();
    assert_eq!(s.use_account(uni, &[]).await.unwrap(), asked);
    s.use_account(uni, &["agent"]).await.unwrap();
    assert_eq!(s.on().await, uni);
}

#[tokio::test]
async fn an_agreement_taken_back_before_the_message_holds_it_back() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    home.file
        .update(|a| {
            a.disagree("agent", work);
            Ok(())
        })
        .unwrap();
    let starts = home.starts();
    let e = s.refused("two").await;
    assert_eq!(e.code, "h7/thread_account_needs_ok");
    assert_eq!(
        e.message,
        "This would send the conversation to Work, and you have not agreed to that."
    );
    assert_eq!(e.next, "type /account agent Work");
    assert_eq!(home.starts(), starts);
    // The thread is there already: only the word is missing.
    let asked = s.use_account(work, &[]).await.unwrap();
    assert_eq!(asked, (false, vec!["agent".to_owned()]));
    assert_eq!(s.use_account(work, &["agent"]).await.unwrap(), yes(false));
    s.say("two").await.unwrap();
}

#[tokio::test]
async fn only_a_caller_with_the_right_chooses_an_account() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let req = || t::UseAccountRequest {
        account: work.id.to_string(),
        ..Default::default()
    };
    for tools in [
        vec!["*"],
        vec!["*", "logs:read"],
        vec!["thread:control", "accounts:read"],
    ] {
        let e = s.use_as(&tools, req()).await.unwrap_err();
        assert_eq!(e.code, "h7/tool_not_granted", "{tools:?}");
        assert_eq!(e.message, "This device may not change accounts.");
    }
    assert_eq!(s.on().await, "agent");
    s.use_as(&["accounts:use"], req()).await.unwrap();
    assert_eq!(s.on().await, work.id.as_str());
}

#[tokio::test]
async fn a_thread_says_which_account_it_is_on_and_which_have_its_text() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    s.restart().await;
    let grant = s.grant(&["accounts:read"]);
    let bytes = s.ask_as(grant, "account", t::AccountRequest {}).await;
    let reply = t::AccountReply::decode(bytes.unwrap().as_slice()).unwrap();
    assert_eq!(reply.account, work);
    assert_eq!(reply.told, ["agent", work]);
}

#[tokio::test]
async fn a_signed_out_account_is_refused_and_a_signed_out_main_is_told() {
    let mut home = home();
    home.signed_out();
    let (work, lab) = (home.add("agent", "Work"), home.add("agent", "Lab 2"));
    let mut s = shop(&home, work.id.as_str()).await;
    let e = s.use_account(lab.id.as_str(), &[]).await.unwrap_err();
    assert_eq!(e.code, "h7/thread_account_signed_out");
    assert_eq!(e.message, "Lab 2 is signed out. Nothing was sent.");
    assert!(
        e.next
            .starts_with("on the computer H7 runs on: h7 account login agent ")
    );
    assert_eq!(s.on().await, work.id.as_str());
    // Main can be paid in ways H7 does not see.
    assert_eq!(s.use_account("agent", &[]).await.unwrap(), yes(true));
    assert_eq!(
        s.notices().await,
        [
            "This thread is on The agent (Main) now. Its program says that nobody is signed in \
          there."
        ]
    );
}

#[tokio::test]
async fn a_thread_leaves_a_removed_account_and_none_goes_to_one() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, work).await;
    s.say("one").await.unwrap();
    home.file.update(|a| a.remove(work)).unwrap();
    assert_eq!(s.refused("two").await.code, "h7/account_missing");
    let asked = s.use_account("agent", &[]).await.unwrap();
    assert_eq!(asked, (false, vec![work.to_owned()]));
    assert_eq!(s.use_account("agent", &[work]).await.unwrap(), yes(true));
    s.say("two").await.unwrap();
    for (to, code) in [
        (work, "h7/account_missing"),
        ("agent.aaaaaaaa", "h7/account_unknown"),
        ("nobody", "h7/thread_session_failed"),
    ] {
        assert_eq!(s.use_account(to, &[]).await.unwrap_err().code, code, "{to}");
    }
    assert_eq!(s.on().await, "agent");
}

#[tokio::test]
async fn a_swap_goes_back_to_the_last_account_and_chooses_none() {
    let home = home();
    let (work, club) = (home.add("agent", "Work"), home.add("other", "Club"));
    let (work, club) = (work.id.as_str(), club.id.as_str());
    let mut s = shop(&home, work).await;
    s.say("one").await.unwrap();
    assert!(!s.swap("agent").await.unwrap());
    // Never there, and it has two logins: whatever was agreed.
    home.agree(work, "other");
    home.agree(work, club);
    let e = s.swap("other").await.unwrap_err();
    assert_eq!(e.code, "h7/thread_account_needs_ok");
    assert_eq!(
        e.message,
        "This thread was never on The other, which has more than one account."
    );
    s.use_account(club, &[]).await.unwrap();
    s.say("two").await.unwrap();
    // Back on Work, not Main, and only with the user's word. A plugin that
    // may change backends does not get there.
    let plugin = s.grant(&["thread:control"]);
    let e = s.swap_as(plugin, "agent").await.unwrap_err();
    assert_eq!(e.code, "h7/thread_route_account");
    let e = s.swap("agent").await.unwrap_err();
    assert_eq!(e.code, "h7/thread_account_needs_ok");
    assert_eq!(e.next, "type /account agent Work");
    home.agree(club, work);
    assert!(s.swap("agent").await.unwrap());
    assert_eq!(s.on().await, work);
    assert!(s.swap("other").await.unwrap());
    assert_eq!(s.on().await, club);
    // Nothing stands in for a removed one.
    home.file.update(|a| a.remove(work)).unwrap();
    let e = s.swap("agent").await.unwrap_err();
    assert_eq!(e.code, "h7/account_missing");
    assert_eq!(e.next, "type /account agent main to carry on");
    assert_eq!(s.on().await, club);
}

#[tokio::test]
async fn without_added_accounts_a_swap_asks_nothing() {
    let mut home = home();
    home.signed_out();
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    assert!(s.swap("other").await.unwrap());
    // The route in the log says it; only accounts add words.
    assert!(s.notices().await.is_empty());
    assert_eq!(s.on().await, "other");
}

#[tokio::test]
async fn a_new_thread_starts_on_the_default_and_stays_there() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    home.file.update(|a| a.set_default(work)).unwrap();
    let mut s = shop(&home, "agent").await;
    assert_eq!(s.on().await, work);
    home.file.update(|a| a.set_default("agent")).unwrap();
    s.restart().await;
    s.say("one").await.unwrap();
    assert!(home.last_folder().is_some());

    // Which login is the default cannot be read: none is guessed.
    std::fs::write(home.file.path(), "version = 2").unwrap();
    let s = shop(&home, "agent").await;
    assert_eq!(s.kinds().await, Vec::<String>::new());
}

impl Shop {
    /// `set_route` to `backend` as `catalog.select` asks for it.
    async fn route_as(
        &mut self,
        tools: &[&str],
        backend: &str,
        account: Option<&str>,
        keep_account: bool,
    ) -> Answer<t::SetRouteReply> {
        let grant = self.grant(tools);
        let req = t::SetRouteRequest {
            route: Some(t::Route {
                backend: backend.into(),
                model: None,
                account: account.map(Into::into),
            }),
            keep_account: keep_account.then_some(true),
            ..Default::default()
        };
        let bytes = self.ask_as(grant, "set_route", req).await?;
        Ok(t::SetRouteReply::decode(bytes.as_slice()).unwrap())
    }

    /// Lets the agent `child` end, which keeps a move waiting.
    async fn child_ends(&mut self, child: &Address) {
        let say = ThreadMsg::Say(h7_threads::msg::Say {
            text: "hi".into(),
            images: vec![],
        });
        self.rig.call(child, say).await;
        for _ in 0..500 {
            if self.kinds().await.iter().any(|k| k == "thread.child_done") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the agent never ended");
    }
}

/// What the person's own window holds.
const WINDOW: [&str; 2] = ["thread:control", "accounts:use"];

/// A model, a mode or an effort picked in a new thread names no account.
#[tokio::test]
async fn a_route_that_names_no_account_keeps_the_threads_own() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    home.file.update(|a| a.set_default(work)).unwrap();
    let mut s = shop(&home, "agent").await;
    let got = s.route_as(&WINDOW, "agent", None, false).await.unwrap();
    assert!(!got.changed);
    assert_eq!(s.on().await, work);
    // Only its name, an empty one, chooses the main login.
    s.route_as(&WINDOW, "agent", Some(""), false).await.unwrap();
    assert_eq!(s.on().await, "agent");
}

/// The thread fills in the login last used on a backend, so it is the one
/// that checks it.
#[tokio::test]
async fn nobody_without_the_right_gets_an_account_by_naming_its_backend() {
    let home = home();
    let club = home.add("other", "Club");
    let club = club.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.use_account(club, &[]).await.unwrap();
    s.use_account("agent", &[]).await.unwrap();
    // The catalog asks with its own grant for a caller without the right.
    let refused = [(&WINDOW[..], true), (&["thread:control"][..], false)];
    for (tools, keep) in refused {
        let e = s.route_as(tools, "other", None, keep).await.unwrap_err();
        assert_eq!(e.code, "h7/thread_route_account", "{tools:?}");
        assert_eq!(s.on().await, "agent");
    }
    s.route_as(&WINDOW, "other", None, false).await.unwrap();
    assert_eq!(s.on().await, club);
}

#[tokio::test]
async fn nobody_else_takes_back_or_turns_a_move_that_waits() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, work).await;
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    // The person goes to the other backend's main login.
    let got = s.route_as(&WINDOW, "other", Some(""), false).await;
    assert!(got.unwrap().pending);
    for (backend, account) in [
        ("agent", None),
        ("agent", Some("")),
        ("agent", Some(work.split_once('.').unwrap().1)),
    ] {
        let got = s.route_as(&["thread:control"], backend, account, false);
        assert_eq!(
            got.await.unwrap_err().code,
            "h7/thread_route_account",
            "{account:?}"
        );
    }
    // The person names no account: the one the thread is on, not Main.
    s.route_as(&WINDOW, "agent", None, false).await.unwrap();
    s.child_ends(&child).await;
    s.moved_to(work).await;
    assert!(s.state(&s.at).await.pending_route.is_none());
}

/// A pick made for the login the thread was on before, which comes late.
#[tokio::test]
async fn a_pick_that_keeps_the_login_never_moves_the_thread_back() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    let keep = |backend: &str| t::SetRouteRequest {
        route: Some(t::Route {
            backend: backend.into(),
            model: None,
            account: None,
        }),
        keep_login: Some(true),
        ..Default::default()
    };
    let window = s.grant(&WINDOW);
    s.ask_as(window.clone(), "set_route", keep("agent"))
        .await
        .unwrap();
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    let got = s.route_as(&WINDOW, "other", Some(""), false).await;
    assert!(got.unwrap().pending);
    // The move that waits is not taken back, nor is one that was made.
    let got = s.ask_as(window.clone(), "set_route", keep("agent")).await;
    assert_eq!(got.unwrap_err().code, "h7/thread_route_changed");
    s.child_ends(&child).await;
    s.moved_to("other").await;
    let got = s.ask_as(window.clone(), "set_route", keep("agent")).await;
    assert_eq!(got.unwrap_err().code, "h7/thread_route_changed");
    s.ask_as(window, "set_route", keep("other")).await.unwrap();
    assert_eq!(s.on().await, "other");
}

#[tokio::test]
async fn who_chose_an_account_stays_when_another_picks_the_model() {
    let home = home();
    let work = home.add("agent", "Work");
    let id = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    let ThreadReply::Spawned { .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    assert_eq!(s.use_account(id, &[]).await.unwrap(), yes(false));
    let person = s.state(&s.at).await.pending_route.unwrap().by;
    assert!(person.is_some());
    let plugin = s.grant(&["thread:control"]);
    let pick = t::SetModelRequest {
        model: "big".into(),
    };
    s.ask_as(plugin, "set_model", pick).await.unwrap();
    let waits = s.state(&s.at).await.pending_route.unwrap();
    assert_eq!(waits.by, person);
    assert_eq!(waits.route.login(), id);
}

#[tokio::test]
async fn what_was_written_for_an_account_stays_when_the_move_fails() {
    let home = home();
    let work = home.add("agent", "Work");
    let id = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    assert_eq!(s.use_account(id, &[]).await.unwrap(), yes(false));
    // The agent it is on, asked for again, is no word on the account.
    assert_eq!(s.swap("agent").await, Ok(false));
    let waits = s.state(&s.at).await.pending_route.unwrap();
    assert_eq!(waits.route.login(), id);
    s.send("for work").await.unwrap();
    // No turn runs that it could go into.
    let steer = t::SteerRequest {
        text: "also for work".into(),
    };
    let grant = s.rig.grant.clone();
    s.ask_as(grant.clone(), "steer", steer).await.unwrap();
    let queue = s.state(&s.at).await.queue.clone();
    let item = queue.to_event().items.last().unwrap().clone();
    let now = t::QueueSendNowRequest {
        id: item.id,
        rev: item.rev,
    };
    s.ask_as(grant, "queue_send_now", now).await.unwrap();
    home.file.update(|a| a.remove(id)).unwrap();
    s.child_ends(&child).await;
    let at = s.at.clone();
    for _ in 0..500 {
        s.rig.call(&at, ThreadMsg::Status).await;
        if s.state(&at).await.pending_route.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    s.rig.call(&at, ThreadMsg::Status).await;
    let state = s.state(&at).await;
    assert_eq!(state.login(), "agent");
    assert!(state.queue.is_paused());
    assert_eq!(state.queue.to_event().items.len(), 2);
    let notices = s.notices().await;
    let last = notices.last().unwrap();
    assert!(last.contains("did not happen"), "{last}");
    assert!(
        last.ends_with("The messages that wait were not sent."),
        "{last}"
    );
    // Only the person sends one from the account it is on.
    let item = state.queue.to_event().items[0].clone();
    let now = t::QueueSendNowRequest {
        id: item.id,
        rev: item.rev,
    };
    let plugin = s.grant(&["thread:send"]);
    let got = s.ask_as(plugin, "queue_send_now", now).await;
    assert_eq!(got.unwrap_err().code, "h7/thread_queue_held");
    // Nor do they go with what is written next, for the account it is on.
    let _ = s.send("for the first").await;
    s.rig.call(&at, ThreadMsg::Status).await;
    let went = || home.seen.lock().unwrap().got.clone();
    for _ in 0..500 {
        if went().iter().any(|m| m.1.contains("for the first")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    s.rig.call(&at, ThreadMsg::Status).await;
    let got = went();
    assert!(got.iter().any(|m| m.1.contains("for the first")), "{got:?}");
    assert!(got.iter().all(|m| !m.1.contains("for work")), "{got:?}");
    let left = s.state(&at).await.queue.to_event();
    assert_eq!(left.items.len(), 2);
    assert!(left.items.iter().all(|i| i.held == Some(true)));
}

#[tokio::test]
async fn a_fork_is_on_the_threads_account_with_its_sources() {
    let home = home();
    let (work, uni) = (home.add("agent", "Work"), home.add("agent", "Uni"));
    let (work, uni) = (work.id.as_str(), uni.id.as_str());
    let mut s = shop(&home, "agent").await;
    // Chosen before the first message: its session has everything.
    s.use_account(work, &[]).await.unwrap();
    s.say("one").await.unwrap();
    // The fake session's id is in what a stop leaves.
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Cool).await;
    let fork = s.fork().await.unwrap();
    let parent = std::mem::replace(&mut s.at, fork);
    assert_eq!(s.on().await, work);
    // It starts with text that Work has.
    let asked = s.use_account(uni, &[]).await.unwrap();
    assert_eq!(asked, (false, vec![work.to_owned()]));
    s.use_account(uni, &[work]).await.unwrap();
    s.turns = 0;
    s.say("two").await.unwrap();
    let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
    assert!(got.contains("one"), "{got}");
    // A move after something was said splits the conversation.
    s.at = parent;
    s.use_account(uni, &[]).await.unwrap();
    assert_eq!(s.fork().await.unwrap_err().code, "h7/thread_cannot_fork");
}

#[tokio::test]
async fn a_child_is_on_its_parents_account_or_where_the_text_may_go() {
    let home = home();
    let (work, club) = (home.add("agent", "Work"), home.add("other", "Club"));
    let (work, club) = (work.id.as_str(), club.id.as_str());
    home.file.update(|a| a.set_default(club)).unwrap();
    let mut s = shop(&home, work).await;
    let ThreadReply::Spawned { child, .. } = s.spawn("same", "agent").await else {
        panic!("a child")
    };
    let ThreadReply::Failed { code, message } = s.spawn("x", "other").await else {
        panic!("a refusal")
    };
    assert_eq!(code, "h7/thread_account_needs_ok");
    assert_eq!(
        message,
        "This would send text of this conversation to Club, and you have not agreed to that."
    );
    home.agree(work, club);
    let ThreadReply::Spawned { child: other, .. } = s.spawn("x", "other").await else {
        panic!("a child")
    };
    // Both have their `Create` before this answer.
    for at in [&child, &other] {
        s.rig.call(at, ThreadMsg::Status).await;
    }
    let (same, other) = (s.state(&child).await, s.state(&other).await);
    assert_eq!((&*same.login(), &*other.login()), (work, club));
    // A child of the child would send this thread's text on.
    assert!(other.seen.contains(work));
}

#[tokio::test]
async fn a_move_says_what_it_reset_and_who_stays() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop_in(&home, "agent", Some("auto")).await;
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    // It waits for the agent, which would stay on the account it leaves.
    let got = s.use_account(work.id.as_str(), &[]).await.unwrap();
    assert_eq!((got, s.on().await), (yes(false), "agent".to_owned()));
    let say = ThreadMsg::Say(h7_threads::msg::Say {
        text: "hi".into(),
        images: vec![],
    });
    s.rig.call(&child, say).await;
    for _ in 0..500 {
        if s.kinds().await.iter().any(|k| k == "thread.child_done") {
            break;
        }
        // The child reads the end of its turn when it is asked something.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    s.moved_to(work.id.as_str()).await;
    assert_eq!(
        s.notices().await,
        [
            "This thread is on The agent (Work) now. It asks before each action again. 1 agent \
          of this thread stays on Main."
        ]
    );
}

#[tokio::test]
async fn a_move_drops_what_was_approved_for_the_thread_and_says_so() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let rule = t::RuleAddedEvent {
        rule: "Bash(cargo test)".into(),
        ..Default::default()
    };
    s.log("thread.rule_added", rule.encode_to_vec()).await;
    s.use_account(work.id.as_str(), &[]).await.unwrap();
    assert_eq!(
        s.notices().await,
        [
            "This thread is on The agent (Work) now. Approvals given only for this thread were \
          cleared. Your folder and global rules still apply."
        ]
    );
    let at = s.at.clone();
    assert!(s.state(&at).await.session_rules.is_empty());
}

#[tokio::test]
async fn a_fork_whose_parent_is_gone_cannot_move() {
    let home = home();
    let work = home.add("agent", "Work");
    home.agree("agent", work.id.as_str());
    let mut s = shop(&home, "agent").await;
    s.at = a("h7://you/laptop/thread/2");
    let ThreadMsg::Create(mut c) = create("fork") else {
        panic!("a create")
    };
    c.backend = "agent".into();
    let of = ForkOf {
        thread: a("h7://you/laptop/thread/gone"),
        seq: 3,
        session: "s9".into(),
        behind: false,
        person: 0,
    };
    let made = encode_fork(&c, &s.at, &of).unwrap();
    s.log("thread.created", made).await;
    let e = s
        .use_account(work.id.as_str(), &["agent"])
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert_eq!(
        e.message,
        "the thread this one was forked from cannot be read, so its conversation cannot move"
    );
    assert_eq!(e.next, "start a new thread on that backend");
    assert_eq!(s.on().await, "agent");
}

#[tokio::test]
async fn a_chosen_model_stays_with_its_provider() {
    let home = home();
    let work = home.add("agent", "Work");
    home.agree("agent", work.id.as_str());
    let mut s = shop(&home, "agent").await;
    let model = t::SetModelRequest {
        model: "big".into(),
    };
    let grant = s.rig.grant.clone();
    s.ask_as(grant, "set_model", model).await.unwrap();
    s.say("one").await.unwrap();
    assert!(!home.last_start().env.contains_key("AGENT_ONLY_MODEL"));
    s.use_account(work.id.as_str(), &[]).await.unwrap();
    s.say("two").await.unwrap();
    let start = home.last_start();
    assert_eq!(start.model.as_deref(), Some("big"));
    // A plan without it must say so, not answer with another model.
    assert_eq!(start.env["AGENT_ONLY_MODEL"].as_deref(), Some("1"));
    s.use_account("other", &["agent", work.id.as_str()])
        .await
        .unwrap();
    s.say("three").await.unwrap();
    assert_eq!(home.last_start().model, None);
}

#[tokio::test]
async fn a_new_session_on_an_account_gets_everything() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("one").await.unwrap();
    let req = t::UseAccountRequest {
        account: work.id.to_string(),
        fresh: true,
        ..Default::default()
    };
    assert_eq!(s.use_as(&["accounts:use"], req).await.unwrap(), yes(true));
    assert_eq!(
        s.notices().await,
        [
            "This thread starts a new chat on The agent (Work). Your next message also sends the \
          conversation so far."
        ]
    );
    s.say("two").await.unwrap();
    assert_eq!(home.last_start().resume, None);
    let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
    assert!(got.contains("one"), "{got}");
}

#[tokio::test]
async fn a_setting_that_lets_a_key_pay_is_asked_about_once() {
    let home = home();
    let work = home.add("agent", "Work");
    let id = work.id.as_str();
    let settings = home.project.join(".agent").join("settings.json");
    home.write(settings.clone(), r#"{"keyHelper": "print-a-key"}"#);
    let mut s = shop(&home, "agent").await;
    // Main is set up by the user, with whatever is in these files.
    s.use_account("agent", &[]).await.unwrap();
    let key = "This project's .agent/settings.json sets keyHelper. Requests may be paid by that \
               key, not by Work.";
    let asked = (false, vec![key.to_owned()]);
    assert_eq!(s.use_account(id, &[]).await.unwrap(), asked);
    assert_eq!(s.use_account(id, &[key]).await.unwrap(), yes(true));
    s.say("one").await.unwrap();
    let kept = std::fs::read_to_string(home.file.path()).unwrap();
    assert!(kept.contains("keyHelper") && !kept.contains("print-a-key"));

    // Another one appears while its process runs.
    home.write(
        settings,
        r#"{"keyHelper": "x", "env": {"VENDOR_KEY": "y", "VENDOR_MODEL": "z", "PATH": "/"}}"#,
    );
    let got = home.seen.lock().unwrap().got.len();
    let e = s.refused("two").await;
    assert_eq!(e.code, "h7/thread_account_needs_ok");
    assert_eq!(e.message, key.replace("keyHelper", "VENDOR_KEY"));
    assert_eq!(home.seen.lock().unwrap().got.len(), got);
    let asked = s.use_account(id, &[]).await.unwrap().1;
    // The accepted one is not asked again.
    assert_eq!(asked, [&*e.message]);
    s.use_account(id, &[&e.message]).await.unwrap();
    s.say("two").await.unwrap();
}

#[tokio::test]
async fn a_settings_file_is_found_where_the_program_reads_it() {
    let ask = |file: &'static str, repo: Option<&'static str>, text: &'static str| async move {
        let mut home = home();
        let work = home.add("agent", "Work");
        let root = home.project.clone();
        if let Some(at) = repo {
            std::fs::create_dir_all(root.join(at).join(".git")).unwrap();
        }
        let path = match file.strip_prefix("own:") {
            Some(name) => work.folder.join(name),
            None => root.join(file),
        };
        home.write(path, text);
        home.project = root.join("a").join("b");
        std::fs::create_dir_all(&home.project).unwrap();
        let mut s = shop(&home, "agent").await;
        s.use_account(work.id.as_str(), &[]).await.unwrap().1
    };
    let key = r#"{"keyHelper": "x"}"#;
    let pays = "Requests may be paid by that key, not by Work.";
    for (file, repo, text, want) in [
        (
            "a/b/.agent/settings.json",
            None,
            key,
            Some("This project's .agent/settings.json sets keyHelper. "),
        ),
        (
            "a/.agent/settings.json",
            Some("."),
            key,
            Some("This project's ../.agent/settings.json sets keyHelper. "),
        ),
        // Above the repository, or without one: not this project's.
        (".agent/settings.json", Some("a"), key, None),
        ("a/.agent/settings.json", None, key, None),
        (
            "own:own.toml",
            None,
            "[profiles.x]\nkeyHelper = \"x\"\n",
            Some("Work's own own.toml sets keyHelper. "),
        ),
        (
            "a/b/.agent/settings.json",
            None,
            r#"{"keyHelper": "", "env": {"VENDOR_MODEL": "m"}}"#,
            None,
        ),
        ("a/b/.agent/settings.json", None, "", None),
    ] {
        let want: Vec<String> = want.map(|w| format!("{w}{pays}")).into_iter().collect();
        assert_eq!(ask(file, repo, text).await, want, "{file} {repo:?} {text}");
    }
    let broken = ask("a/b/.agent/settings.json", None, "{").await;
    assert_eq!(
        broken,
        [
            "This project's .agent/settings.json cannot be read. If it sets a key, requests may be \
          paid by that key, not by Work."
        ]
    );
}

#[tokio::test]
async fn a_busy_thread_moves_when_its_turn_ends() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    s.send("hang").await.unwrap();
    for _ in 0..500 {
        if s.kinds().await.iter().any(|k| k == "thread.turn_started") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let work = work.id.as_str();
    let asked = s.use_account(work, &[]).await.unwrap();
    assert_eq!(asked, (false, vec!["agent".to_owned()]));
    assert_eq!(s.use_account(work, &["agent"]).await.unwrap(), yes(false));
    assert_eq!(s.on().await, "agent");
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Interrupt).await;
    s.moved_to(work).await;
}

#[derive(Clone, Debug)]
enum Step {
    Say,
    /// To one of the logins.
    Move(usize),
    /// An account's folder goes, or comes back.
    Unplug(usize),
    SignIn(usize),
    Restart,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => Just(Step::Say),
        3 => (0..6usize).prop_map(Step::Move),
        2 => (0..4usize).prop_map(Step::Unplug),
        1 => (0..4usize).prop_map(Step::SignIn),
        1 => Just(Step::Restart),
    ]
}

/// Two providers with a main login and two accounts each. Whatever happens,
/// a message reaches only the login its thread is on, and a session is
/// opened only in the folder that made it.
async fn walk(steps: Vec<Step>) {
    let home = home();
    let mut accounts = Vec::new();
    for backend in ["agent", "other"] {
        for name in ["Work", "Lab"] {
            accounts.push(home.add(backend, name));
        }
    }
    let mut ids: Vec<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
    ids.extend(["agent", "other"]);
    for from in &ids {
        for to in &ids {
            home.agree(from, to);
        }
    }
    let mut on = 4;
    let mut s = shop(&home, ids[on]).await;
    for (n, step) in steps.iter().enumerate() {
        match step {
            Step::Say => {
                let gone = accounts.get(on).is_some_and(|a| !a.folder.exists());
                let sent = home.seen.lock().unwrap().got.len();
                if gone {
                    let e = s.refused("lost").await;
                    assert_eq!(e.code, "h7/account_missing", "step {n}");
                    assert_eq!(home.seen.lock().unwrap().got.len(), sent, "step {n}");
                } else {
                    s.say("hi").await.unwrap();
                    let folder = accounts.get(on).map(|a| a.folder.clone());
                    assert_eq!(home.last_folder(), folder, "step {n}");
                }
            }
            Step::Move(to) if *to != on => {
                s.move_to(ids[on], ids[*to]).await;
                on = *to;
            }
            Step::Move(_) => {}
            Step::Unplug(i) => {
                let account = &accounts[*i];
                match account.folder.exists() {
                    true => std::fs::rename(&account.folder, away(account)).unwrap(),
                    false => std::fs::rename(away(account), &account.folder).unwrap(),
                }
            }
            Step::SignIn(i) => home.sign_in(ids[*i]),
            Step::Restart => s.restart().await,
        }
    }
    let strayed = home.seen.lock().unwrap().strayed.clone();
    assert!(strayed.is_empty(), "{strayed:?}");
}

proptest! {
    #![proptest_config(h7_test_support::prop::config(24))]
    #[test]
    fn a_thread_never_leaves_its_login(steps in prop::collection::vec(step(), 1..12)) {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(walk(steps));
    }
}

#[tokio::test]
async fn an_error_of_the_program_does_not_name_the_login_folder() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("eacces").await.unwrap();
    let notices = s.notices().await;
    assert!(notices.iter().any(|n| n.contains("EACCES")), "{notices:?}");
    let folder = work.folder.display().to_string();
    assert!(!notices.iter().any(|n| n.contains(&folder)), "{notices:?}");
}

/// The thread moved to an account that is removed before the next message.
#[tokio::test]
async fn a_removed_account_says_so_also_before_its_first_message() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    home.file.update(|a| a.remove(work)).unwrap();
    let e = s.refused("two").await;
    assert_eq!(e.code, "h7/account_missing", "{} / {}", e.message, e.next);
}

// Attempts to break it: folders and lists that go wrong.

#[cfg(unix)]
/// The manifest of `agent`, whose usual folder is `~/.agent`.
fn with_usual_folder(home: &Home) -> BackendManifest {
    let mut manifest = program("agent", &home.cli, &home.seen).manifest.clone();
    manifest.accounts.as_mut().unwrap().default_folder = Some(".agent".into());
    manifest
}

/// People switch accounts by pointing `~/.claude` somewhere else.
#[cfg(unix)]
#[tokio::test]
async fn mains_usual_folder_is_never_a_link_to_an_account() {
    let mut home = home();
    let user = home.dir.path().join("user");
    std::fs::create_dir_all(&user).unwrap();
    let work = home.add("agent", "Work");
    home.env.push(("HOME".into(), user.clone().into()));
    std::os::unix::fs::symlink(&work.folder, user.join(".agent")).unwrap();
    let found = home
        .logins()
        .check(&with_usual_folder(&home), "agent")
        .await;
    assert!(found.is_err(), "Main runs in Work's folder");
}

/// H7 started inside a thread on Work, with a list that does not have Work:
/// the list was deleted, or this is another H7 home.
#[tokio::test]
async fn main_never_runs_in_an_accounts_folder_that_the_list_does_not_name() {
    let first = home();
    let work = first.add("agent", "Work");
    for deleted in [false, true] {
        let mut home = home();
        if deleted {
            home.add("agent", "Work");
            std::fs::remove_file(home.file.path()).unwrap();
        }
        home.env
            .push(("AGENT_HOME".into(), work.folder.clone().into()));
        let mut s = shop(&home, "agent").await;
        let sent = s.say("one").await;
        assert!(sent.is_err(), "deleted {deleted}: Main ran on Work's login");
    }
}

/// Opening a pipe that nobody writes to blocks, as a dead disk does.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn main_goes_on_while_the_disk_of_an_account_does_not_answer() {
    let mut home = home();
    let mine = home.dir.path().join("mine");
    std::fs::create_dir(&mine).unwrap();
    let new = NewAccount {
        backend: "agent",
        name: "Work",
        folder: None,
        main: Some(mine.as_os_str()),
        around: Around::default(),
    };
    let work = home.file.add(&new).unwrap();
    home.sign_in(work.id.as_str());
    home.env.push(("AGENT_HOME".into(), mine.clone().into()));
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    std::fs::remove_dir_all(&work.folder).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&work.folder)
        .status();
    assert!(made.unwrap().success());
    let sent = s.send("two").await;
    // Let the check that hangs end, or the runtime waits for it.
    let pipe = work.folder.clone();
    let free = std::thread::spawn(move || {
        for _ in 0..200 {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(4)
                .open(&pipe);
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    free.join().unwrap();
    assert!(sent.is_ok(), "Main is refused: {sent:?}");
}

/// The user corrects the folder in the file by hand.
#[tokio::test]
async fn a_process_stops_when_the_file_names_another_folder() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("one").await.unwrap();
    let new = home.dir.path().join("moved");
    std::fs::create_dir(&new).unwrap();
    std::fs::copy(work.folder.join(MARKER), new.join(MARKER)).unwrap();
    let text = std::fs::read_to_string(home.file.path()).unwrap();
    let text = text.replace(work.folder.to_str().unwrap(), new.to_str().unwrap());
    std::fs::write(home.file.path(), text).unwrap();
    s.say("two").await.unwrap();
    assert_eq!(home.last_folder(), Some(new));
}

/// Every way an account can be unusable, for a move to it.
#[tokio::test]
async fn breaks_no_move_to_an_account_that_cannot_be_used() {
    for (n, (code, _, breaks, mends)) in TROUBLES.into_iter().enumerate() {
        let home = home();
        let work = home.add("agent", "Work");
        let id = work.id.as_str();
        let mut s = shop(&home, "agent").await;
        s.say("one").await.unwrap();
        breaks(&home, &work);
        let e = s.use_account(id, &["agent"]).await.unwrap_err();
        assert_eq!(e.code, code, "{n}");
        assert_eq!(s.on().await, "agent", "{n}");
        assert_eq!(home.stops(), 0, "{n}: Main's process goes on");
        // A list that cannot be read does not hold Main up.
        s.say("two").await.unwrap();
        assert_eq!(home.last_folder(), None, "{n}");
        mends(&home, &work);
        assert_eq!(s.use_account(id, &["agent"]).await.unwrap(), yes(true));
        // It breaks after the move, before the message.
        breaks(&home, &work);
        assert_eq!(s.refused("three").await.code, code, "{n}");
        assert_eq!(home.starts(), 1, "{n}");
        mends(&home, &work);
        s.say("three").await.unwrap();
        assert_eq!(home.last_folder(), Some(work.folder.clone()), "{n}");
        let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
        assert!(got.contains("one") && got.contains("three"), "{n}: {got}");
        // It breaks with the thread there: Main is the way out, except
        // while nobody can read what was agreed.
        breaks(&home, &work);
        let left = s.use_account("agent", &[id]).await;
        if code == "h7/account_list_unreadable" {
            assert_eq!(left.unwrap_err().code, code);
        } else {
            assert_eq!(left.unwrap(), yes(true), "{n}");
        }
    }
}

/// The list is gone, and with it what the accounts are.
#[tokio::test]
async fn breaks_a_thread_whose_list_was_deleted() {
    let home = home();
    let work = home.add("agent", "Work");
    let id = work.id.as_str();
    let mut s = shop(&home, id).await;
    s.logins.watch();
    s.say("one").await.unwrap();
    std::fs::remove_file(home.file.path()).unwrap();
    s.rig.until("the stop", || home.stops() == 1).await;
    assert_eq!(s.refused("two").await.code, "h7/account_unknown");
    let asked = s.use_account("agent", &[]).await.unwrap();
    assert_eq!(asked, (false, vec![id.to_owned()]));
    assert_eq!(s.use_account("agent", &[id]).await.unwrap(), yes(true));
    s.say("two").await.unwrap();
    assert_eq!(home.last_folder(), None);
}

/// "A login that ends during a turn": what the user is told to do.
#[tokio::test]
async fn a_turn_that_fails_because_nobody_is_signed_in_says_how_to() {
    let mut home = home();
    home.signed_out();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("fail").await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let notices = s.notices().await;
    assert!(
        notices.iter().any(|n| n.contains("h7 account login")),
        "{notices:?}"
    );
}

/// A message and a login at the same moment, many times.
#[tokio::test(flavor = "multi_thread")]
async fn breaks_messages_while_somebody_signs_in_again_and_again() {
    messages(true).await;
}

/// The same without anybody signing in: the test's own control.
#[tokio::test(flavor = "multi_thread")]
async fn breaks_messages_control() {
    messages(false).await;
}

async fn messages(signing: bool) {
    let home = home();
    let work = home.add("agent", "Work");
    let id = work.id.to_string();
    let mut s = shop(&home, &id).await;
    s.logins.watch();
    let file = home.file.clone();
    let busy = tokio::task::spawn_blocking({
        let id = id.clone();
        move || {
            for _ in 0..if signing { 40 } else { 0 } {
                let count = file.update(|a| a.begin_login(&id)).unwrap();
                std::thread::sleep(Duration::from_millis(5));
                file.update(|a| a.end_login(&id, count)).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    let mut sent = Vec::new();
    for n in 0..40 {
        let text = format!("m{n}");
        match s.send(&text).await {
            Ok(()) => sent.push(text),
            Err(e) => assert!(
                [codes::THREAD_NOT_STOPPED, "h7/account_not_ready"].contains(&e.code.as_str()),
                "{e:?}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    busy.await.unwrap();
    // A message that found no login waits in the paused queue; the next one
    // sends it.
    for n in 0..3 {
        let text = format!("last{n}");
        s.send(&text).await.unwrap();
        sent.push(text);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // One queued message goes with each look at the session.
    for _ in 0..1000 {
        if home.seen.lock().unwrap().got.len() >= sent.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let state = s.state(&s.at).await;
    println!(
        "turn_open {} paused {} queue {} stops {} starts {} spoiled {}",
        state.turn_open,
        state.queue.is_paused(),
        state.queue.len(),
        home.stops(),
        home.starts(),
        home.seen.lock().unwrap().strayed.len()
    );
    let kinds = s.kinds().await;
    println!("{:?}", &kinds[kinds.len().saturating_sub(40)..]);
    let got = home.seen.lock().unwrap().got.clone();
    let got: Vec<String> = got.into_iter().map(|(_, text)| text).collect();
    assert_eq!(got, sent, "each once and in order: {:?}", s.notices().await);
    let seen = home.seen.lock().unwrap();
    assert!(seen.strayed.is_empty());
    assert!(
        seen.got
            .iter()
            .all(|(f, _)| f.as_deref() == work.folder.to_str())
    );
}

// ---- Attempts to make a message run or be paid elsewhere ----

/// A [`Shop`] whose server has a process pool, and whose `agent` changes its
/// model live, as Claude Code does.
async fn pooled_shop(home: &Home, backend: &str) -> (Shop, Arc<ProcessPool>) {
    let logins = home.logins();
    let theirs = logins.clone();
    let mut made = None;
    let mut rig = rig_with(|mut d| {
        let store: Arc<dyn ActorStore> = Arc::new(d.store.logs().clone());
        let host = home.host_over(BackendHost::new(store, Arc::new(SwapCodec)), theirs);
        let mut live = program("agent", &home.cli, &home.seen);
        let caps = &mut Arc::get_mut(&mut live).unwrap().manifest.capabilities;
        caps.model_live = true;
        caps.mode_live = true;
        let host = host.with_backend(live);
        let pool = Arc::new(ProcessPool::new(PoolConfig::default(), host.prestarter()));
        made = Some(pool.clone());
        d.host = Arc::new(host.with_pool(pool));
        d
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    let ThreadMsg::Create(c) = create("shop") else {
        panic!("a create")
    };
    let c = CreateThread {
        backend: backend.into(),
        cwd: home.project.clone(),
        ..c
    };
    rig.call(&at, ThreadMsg::Create(c)).await;
    let shop = Shop {
        rig,
        at,
        turns: 0,
        logins,
        home: home.dir.path().to_owned(),
    };
    (shop, made.unwrap())
}

#[tokio::test]
async fn a_pooled_process_from_before_a_key_was_taken_out_gets_no_message() {
    let home = home();
    let work = home.add("agent", "Work");
    let settings = home.project.join(".agent").join("settings.json");
    home.write(settings.clone(), r#"{"env": {"VENDOR_KEY": "k"}}"#);
    let (mut s, pool) = pooled_shop(&home, work.id.as_str()).await;
    // As an earlier thread of this project left it.
    pool.want(&PoolKey {
        backend: work.id.to_string(),
        cwd: home.project.clone(),
        login: Login::of(&work),
    });
    assert!(pool.refill().await.is_empty());
    let with_key = home.starts();
    // The user is told of the key, and takes it out instead of accepting it.
    assert_eq!(s.refused("one").await.code, "h7/thread_account_needs_ok");
    std::fs::remove_file(settings).unwrap();
    s.say("one").await.unwrap();
    assert!(
        home.starts() > with_key,
        "the message went to the process that started while the key was there"
    );
}

async fn choose(s: &mut Shop, model: &str) {
    let model = t::SetModelRequest {
        model: model.into(),
    };
    let grant = s.rig.grant.clone();
    s.ask_as(grant, "set_model", model).await.unwrap();
}

#[tokio::test]
async fn a_model_chosen_while_the_process_runs_never_falls_back() {
    let home = home();
    let work = home.add("agent", "Work");
    let (mut s, _pool) = pooled_shop(&home, work.id.as_str()).await;
    s.say("one").await.unwrap();
    choose(&mut s, "big").await;
    s.say("two").await.unwrap();
    let start = home.last_start();
    let only = start.env.get("AGENT_ONLY_MODEL").cloned().flatten();
    assert_eq!(only.as_deref(), Some("1"), "the process may fall back");
}

#[tokio::test]
async fn a_chosen_model_on_a_pooled_process_never_falls_back() {
    let home = home();
    let work = home.add("agent", "Work");
    let (mut s, pool) = pooled_shop(&home, work.id.as_str()).await;
    choose(&mut s, "big").await;
    pool.want(&PoolKey {
        backend: work.id.to_string(),
        cwd: home.project.clone(),
        login: Login::of(&work),
    });
    pool.refill().await;
    s.say("one").await.unwrap();
    let start = home.last_start();
    let only = start.env.get("AGENT_ONLY_MODEL").cloned().flatten();
    assert_eq!(only.as_deref(), Some("1"), "the process may fall back");
}

/// The user accepts another folder as Main and restarts H7 there: the thread
/// of `s` on the new server.
async fn main_moved(home: &mut Home, s: &mut Shop) -> Shop {
    s.restart().await;
    let other = home.dir.path().join("other-login");
    home.file
        .update(|a| a.accept_main("agent", Some(other.as_os_str()), None))
        .unwrap();
    home.env.push(("AGENT_HOME".into(), other.into()));
    let genesis = h7_kernel::genesis_hash(&s.at);
    let logs = s.rig.store.logs();
    let CatchUp::Entries { entries, .. } = logs.catch_up(&s.at, 0, genesis, 999).await.unwrap()
    else {
        panic!("entries")
    };
    // The same log in the new server.
    let mut again = shop(home, "nobody").await;
    again.at = a("h7://you/laptop/thread/2");
    for e in entries {
        again
            .log(&e.entry.kind, e.entry.payload.as_ref().to_vec())
            .await;
    }
    again
}

#[tokio::test]
async fn mains_chat_is_not_opened_in_another_folder_of_main() {
    // The thread is on Main, or comes back to it.
    for away in [false, true] {
        let mut home = home();
        let work = home.add("agent", "Work");
        let work = work.id.as_str();
        let mut s = shop(&home, "agent").await;
        s.say("one").await.unwrap();
        if away {
            s.use_account(work, &["agent"]).await.unwrap();
            s.say("elsewhere").await.unwrap();
        }
        let mut s = main_moved(&mut home, &mut s).await;
        if away {
            let moved = s.use_account("agent", &[work]).await.unwrap();
            assert_eq!(moved, yes(true));
        }
        s.say("two").await.unwrap();
        assert_eq!(
            home.last_start().resume,
            None,
            "the chat of the old folder was opened in the new one"
        );
        let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
        assert!(got.contains("User: one\n"), "{got}");
        let notices = s.notices().await.concat();
        assert!(notices.contains("a new chat"), "{notices}");
        // Its new chat is in the new folder.
        s.restart().await;
        s.say("three").await.unwrap();
        assert!(home.last_start().resume.is_some());
    }
}

#[tokio::test]
async fn main_never_runs_in_an_accounts_folder_of_another_home() {
    let first = home();
    let work = first.add("agent", "Work");
    // `h7 dev` or a test home, started by an agent of a thread on Work.
    let mut second = home();
    let folder = work.folder.clone().into_os_string();
    second.env.push(("AGENT_HOME".into(), folder));
    let mut s = shop(&second, "agent").await;
    let sent = s.say("one").await;
    assert!(sent.is_err(), "Main ran in the folder of Work");
}

#[tokio::test]
async fn main_never_runs_in_an_accounts_folder_after_the_list_was_deleted() {
    let mut home = home();
    let work = home.add("agent", "Work");
    std::fs::remove_file(home.file.path()).unwrap();
    let folder = work.folder.clone().into_os_string();
    home.env.push(("AGENT_HOME".into(), folder));
    let mut s = shop(&home, "agent").await;
    let sent = s.say("one").await;
    assert!(sent.is_err(), "Main ran in the folder of Work");
}

#[cfg(unix)]
#[tokio::test]
async fn mains_usual_folder_is_the_one_of_the_servers_user() {
    const CHILD: &str = "H7_TEST_LINKED_HOME";
    let Some(user) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let user = tempfile::tempdir().unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "logins::mains_usual_folder_is_the_one_of_the_servers_user",
            ])
            .env(CHILD, user.path())
            .env("HOME", user.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
        return;
    };
    let home = home();
    let work = home.add("agent", "Work");
    std::os::unix::fs::symlink(&work.folder, user.join(".agent")).unwrap();
    let mut manifest = program("agent", "x", &home.seen).manifest.clone();
    manifest.accounts.as_mut().unwrap().default_folder = Some(".agent".into());
    let main = home.logins().check(&manifest, "agent").await;
    assert!(main.is_err(), "Main's usual folder is Work's");
}

/// Moves, sign-ins, restarts and the pool in any order: each message runs in
/// the folder of the account the thread's log names.
#[tokio::test]
async fn held_every_message_runs_on_the_account_the_log_names_with_a_pool() {
    let home = home();
    let work = home.add("agent", "Work");
    let lab = home.add("agent", "Lab");
    let ids = ["agent".to_owned(), work.id.to_string(), lab.id.to_string()];
    for from in &ids {
        for to in ids.iter().filter(|to| *to != from) {
            home.agree(from, to);
        }
    }
    let (mut s, pool) = pooled_shop(&home, "agent").await;
    let mut n = 7u32;
    for step in 0..150 {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let pick = (n >> 16) as usize;
        match pick % 6 {
            0 | 1 => {
                s.use_account(&ids[pick / 6 % 3], &[]).await.unwrap();
            }
            2 => home.sign_in(&ids[1 + pick / 6 % 2]),
            3 => s.restart().await,
            4 => {
                let req = t::UseAccountRequest {
                    account: ids[pick / 6 % 3].clone(),
                    fresh: true,
                    ..Default::default()
                };
                s.use_as(&["accounts:use"], req).await.unwrap();
            }
            _ => {}
        }
        pool.refill().await;
        s.say(&format!("m{step}")).await.unwrap();
        let on = s.on().await;
        let list = home.file.read().unwrap();
        let want = list.get(&on).map(|a| a.folder.clone());
        assert_eq!(home.last_folder(), want, "step {step} on {on}");
    }
    assert!(pool.stats().taken > 0, "the pool was used");
    assert!(home.seen.lock().unwrap().strayed.is_empty());
}

/// A fork made before the accounts does not say in its log whose text it
/// holds. Its first move must ask as the move of any other fork does.
#[tokio::test]
async fn a_fork_from_before_the_accounts_asks_before_its_text_goes_elsewhere() {
    for old in [false, true] {
        let home = home();
        let work = home.add("agent", "Work");
        let mut s = shop(&home, "agent").await;
        s.say("secret of main").await.unwrap();
        s.restart().await;
        if old {
            let parent = s.at.clone();
            let state = s.state(&parent).await;
            let ThreadMsg::Create(mut c) = create("fork") else {
                panic!("a create")
            };
            c.backend = "agent".into();
            c.cwd = home.project.clone();
            c.seen = Vec::new();
            let of = ForkOf {
                thread: parent.clone(),
                seq: s.kinds().await.len() as u64,
                session: state.session_id().unwrap().to_owned(),
                behind: false,
                person: 0,
            };
            s.at = a("h7://you/laptop/thread/2");
            let made = encode_fork(&c, &s.at, &of).unwrap();
            s.log("thread.created", made).await;
        } else {
            s.at = s.fork().await.unwrap();
        }
        let moved = s.use_account(work.id.as_str(), &[]).await.unwrap();
        if moved.0 {
            s.send("two").await.unwrap();
        }
        let got = home.seen.lock().unwrap().got.clone();
        let leaked = got
            .iter()
            .any(|(folder, text)| folder.is_some() && text.contains("secret of main"));
        assert_eq!(
            (moved, leaked),
            ((false, vec!["agent".to_owned()]), false),
            "old: {old}"
        );
    }
}

/// The same for a fork of a thread that had changed its provider.
#[tokio::test]
async fn an_older_fork_names_every_provider_its_text_came_from() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "other").await;
    s.say("said to other").await.unwrap();
    s.use_account("agent", &["other"]).await.unwrap();
    s.say("said to agent").await.unwrap();
    s.restart().await;
    let parent = s.at.clone();
    let state = s.state(&parent).await;
    let ThreadMsg::Create(mut c) = create("fork") else {
        panic!("a create")
    };
    c.backend = "agent".into();
    c.cwd = home.project.clone();
    c.seen = Vec::new();
    let of = ForkOf {
        thread: parent.clone(),
        seq: s.kinds().await.len() as u64,
        session: state.session_id().unwrap().to_owned(),
        behind: false,
        person: 0,
    };
    s.at = a("h7://you/laptop/thread/2");
    let made = encode_fork(&c, &s.at, &of).unwrap();
    s.log("thread.created", made).await;
    s.send("in the fork").await.unwrap();
    s.rig
        .until("the message", || home.seen.lock().unwrap().got.len() == 3)
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (moved, mut asks) = s.use_account(work.id.as_str(), &[]).await.unwrap();
    asks.sort();
    assert_eq!((moved, asks), (false, vec!["agent".into(), "other".into()]));
}

/// The logs as a killed server leaves them: the child began a turn, and
/// neither thread has a process.
#[tokio::test]
async fn a_child_cut_by_a_dead_server_does_not_block_a_move() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    s.rig.call(&child, ThreadMsg::Status).await;
    s.rig.kernel.park(&child).await.unwrap();
    let parent = std::mem::replace(&mut s.at, child.clone());
    let said = t::UserMessageEvent {
        text: "test it".into(),
        ..Default::default()
    };
    let hot = t::TierEvent {
        tier: "hot".into(),
        ..Default::default()
    };
    s.log("thread.tier", hot.encode_to_vec()).await;
    s.log("thread.user_message", said.encode_to_vec()).await;
    s.log("thread.turn_started", Vec::new()).await;
    s.at = parent;
    s.restart().await;
    // Both start again.
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Status).await;
    s.rig.call(&child, ThreadMsg::Status).await;
    for _ in 0..200 {
        if s.kinds().await.iter().any(|k| k == "thread.child_done") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(home.starts(), 0);
    let moved = s.use_account(work.id.as_str(), &[]).await;
    assert_eq!(moved.unwrap(), yes(true));
}

/// The same after a clean stop of the server.
#[tokio::test]
async fn a_child_stopped_cleanly_does_not_block_a_move() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    let say = ThreadMsg::Say(h7_threads::msg::Say {
        text: "hang".into(),
        images: vec![],
    });
    s.rig.call(&child, say).await;
    s.rig.call(&child, ThreadMsg::Cool).await;
    s.rig.kernel.park(&child).await.unwrap();
    s.restart().await;
    for _ in 0..200 {
        s.rig.call(&child, ThreadMsg::Status).await;
        if s.kinds().await.iter().any(|k| k == "thread.child_done") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let moved = s.use_account(work.id.as_str(), &[]).await;
    assert_eq!(moved.unwrap(), yes(true));
}

/// The way out of the cases above, if the user finds it.
#[tokio::test]
async fn a_message_to_the_cut_child_lets_the_thread_move() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let ThreadReply::Spawned { child, .. } = s.spawn("x", "agent").await else {
        panic!("a child")
    };
    s.rig.call(&child, ThreadMsg::Status).await;
    s.rig.kernel.park(&child).await.unwrap();
    s.restart().await;
    let say = ThreadMsg::Say(h7_threads::msg::Say {
        text: "go on".into(),
        images: vec![],
    });
    s.rig.call(&child, say).await;
    for _ in 0..200 {
        if s.kinds().await.iter().any(|k| k == "thread.child_done") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let moved = s.use_account(work.id.as_str(), &[]).await;
    assert_eq!(moved.unwrap(), yes(true));
}

#[tokio::test]
async fn a_turn_cut_on_a_removed_account_does_not_block_the_way_back() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("one").await.unwrap();
    s.restart().await;
    s.log("thread.turn_started", Vec::new()).await;
    home.file.update(|a| a.remove(work.id.as_str())).unwrap();
    let moved = s.use_account("agent", &[work.id.as_str()]).await;
    assert_eq!(moved.unwrap(), yes(true));
    s.say("two").await.unwrap();
    assert_eq!(home.last_folder(), None);
    let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
    assert!(got.contains("one"), "{got}");
}

#[tokio::test]
async fn an_unstarted_fork_on_a_removed_account_moves_with_the_parents_text() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, work.id.as_str()).await;
    s.say("one").await.unwrap();
    s.at = s.fork().await.unwrap();
    home.file.update(|a| a.remove(work.id.as_str())).unwrap();
    assert_eq!(s.refused("two").await.code, "h7/account_missing");
    let moved = s.use_account("agent", &[work.id.as_str()]).await;
    assert_eq!(moved.unwrap(), yes(true));
    s.send("three").await.unwrap();
    for _ in 0..500 {
        if home.last_folder().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let got = home.seen.lock().unwrap().got.last().unwrap().clone();
    assert!(got.0.is_none() && got.1.contains("one"), "{got:?}");
}

#[path = "logins_moments.rs"]
mod logins_moments;

/// `h7 account login work`, as `App::sign_in` changes the list: somebody
/// else signed in, so the first answer is no, and the second login is taken
/// as another one, with every agreement about Work forgotten.
fn somebody_else_signs_in(home: &Home, id: &str) {
    home.file.update(|a| a.begin_login(id)).unwrap();
    let count = home.file.update(|a| a.begin_login(id)).unwrap();
    let forgot = home.file.update(|a| {
        a.end_login(id, count)?;
        Ok(a.forget_agreed(id))
    });
    assert!(forgot.unwrap(), "H7 says that it asks again");
}

#[tokio::test]
async fn a_thread_on_a_login_that_became_somebody_elses_asks_again() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("secret of Main").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    s.say("two").await.unwrap();
    s.restart().await;

    somebody_else_signs_in(&home, work);
    let sent = s.say("three").await;
    let resumed = home.last_start().resume;
    assert!(
        sent.is_err(),
        "the chat {resumed:?} with the text of Main went on under the other person's login, \
         and nobody was asked"
    );
    assert_eq!(sent.unwrap_err().code, "h7/thread_account_needs_ok");
    let asked = s.use_account(work, &[]).await.unwrap();
    assert_eq!(asked, (false, vec!["agent".to_owned()]));
    assert_eq!(home.starts(), 2, "nothing started meanwhile");
    // With a yes, all of it goes to a chat of that person's own.
    s.use_account(work, &["agent"]).await.unwrap();
    s.say("four").await.unwrap();
    assert_eq!(home.last_start().resume, None);
    let got = home.seen.lock().unwrap().got.last().unwrap().1.clone();
    assert!(got.contains("User: secret of Main\n"), "{got}");
}

/// The login changes hands between the checks of a message and the end of
/// the program's start.
#[tokio::test]
async fn a_login_that_changes_hands_under_a_message_gets_nothing() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("secret of Main").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    s.say("two").await.unwrap();
    s.restart().await;

    let (file, id) = (home.file.clone(), work.to_owned());
    let another = move || {
        let count = file.update(|a| a.begin_login(&id)).unwrap();
        let end = |a: &mut h7_accounts::Accounts| {
            a.end_login(&id, count)?;
            Ok(a.forget_agreed(&id))
        };
        assert!(file.update(end).unwrap());
    };
    home.seen.lock().unwrap().starting = Some(Box::new(another));
    let got = home.seen.lock().unwrap().got.len();
    let e = s.say("three").await.unwrap_err();
    assert_eq!(e.code, "h7/thread_account_needs_ok", "{e:?}");
    // Nor on the next try: that person was never agreed to.
    assert!(s.say("three").await.is_err());
    assert_eq!(home.seen.lock().unwrap().got.len(), got, "nothing was sent");
    s.use_account(work, &["agent"]).await.unwrap();
    s.say("four").await.unwrap();
    assert_eq!(home.last_start().resume, None, "a chat of their own");
}

/// The command `/account work` before any message there.
#[tokio::test]
async fn staying_on_a_login_that_became_somebody_elses_asks_again() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("secret of Main").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    s.say("two").await.unwrap();
    // Its process still runs, on the login before.
    somebody_else_signs_in(&home, work);
    let asked = s.use_account(work, &[]).await.unwrap();
    assert_eq!(asked, (false, vec!["agent".to_owned()]));
}

/// `h7 account login claude main`, answered with "not the same as before".
#[tokio::test]
async fn a_main_that_became_somebody_elses_gets_a_new_chat() {
    let home = home();
    home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    s.say("one").await.unwrap();
    home.file.update(|a| Ok(a.forget_agreed("agent"))).unwrap();
    s.say("two").await.unwrap();
    assert_eq!(home.starts(), 2, "the old login's process went on");
    assert_eq!(home.last_start().resume, None);
    let notices = s.notices().await.concat();
    assert!(notices.contains("a new chat"), "{notices}");
}

#[tokio::test]
async fn going_back_to_a_login_that_became_somebody_elses_asks_again() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    let mut s = shop(&home, "agent").await;
    s.say("secret of Main").await.unwrap();
    s.use_account(work, &["agent"]).await.unwrap();
    s.say("two").await.unwrap();
    s.use_account("agent", &[work]).await.unwrap();

    somebody_else_signs_in(&home, work);
    let asked = s.use_account(work, &[]).await.unwrap();
    assert_eq!(
        asked,
        (false, vec!["agent".to_owned()]),
        "the thread moved and its next message opens the chat with the text of Main"
    );
}

#[tokio::test]
async fn a_waiting_child_starts_on_the_login_it_was_asked_for_on() {
    let home = home();
    let work = home.add("agent", "Work");
    let work = work.id.as_str();
    home.agree("other", work);
    home.file.update(|a| a.set_default(work)).unwrap();
    let mut s = shop(&home, "nobody").await;
    s.at = a("h7://you/laptop/thread/3");
    s.made("agent").await;
    for id in ["a", "b", "c"] {
        let spawned = s.spawn(id, "agent").await;
        let ThreadReply::Spawned { queued, .. } = spawned else {
            panic!("a child: {spawned:?}")
        };
        assert_eq!(queued, id == "c", "{id}");
    }
    let child = |s: &Shop, id: &str| s.at.child("agent", id).unwrap();
    assert!(s.swap("other").await.unwrap());
    let say = ThreadMsg::Say(h7_threads::msg::Say {
        text: "hi".into(),
        images: vec![],
    });
    let (first, last) = (child(&s, "a"), child(&s, "c"));
    s.rig.call(&first, say).await;
    for _ in 0..500 {
        if s.state(&last).await.created.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(s.state(&first).await.login(), "agent");
    assert_eq!(
        s.state(&last).await.login(),
        "agent",
        "asked for while the thread was on Main"
    );
}

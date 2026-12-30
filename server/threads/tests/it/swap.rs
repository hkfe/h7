#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Changing a thread's backend in place (`thread.swap_backend`): two
//! backends whose sessions remember exactly what they were sent. The rule
//! under test: a backend that completes a turn knows the whole
//! conversation, whatever went wrong before. The last test does the same
//! with two providers and several accounts of each (`thread.use_account`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_accounts::{AccountsFile, Around, NewAccount, is_main};
use h7_backend_contract::codes::SESSION_NOT_FOUND;
use h7_backend_contract::{BackendEvent, BackendManifest, EventBody, TurnStatus};
use h7_backend_runtime::handoff::{CLOSE, OPEN, without_frame};
use h7_backend_runtime::mirror::MirrorState;
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{
    BoxFuture, Engine, EngineError, Input, Life, NoTaint, RunEnd, SessionEvent, SessionStart,
    TaintPolicy,
};
use h7_identity::Tools;
use h7_kernel::store::{ActorStore, NewEntry, Since, StoreFault};
use h7_kernel::{Address, Body, ChainHead, Grant, MsgId};
use h7_services_api::pb;
use h7_services_api::pb::thread as t;
use h7_store::catchup::CatchUp;
use h7_threads::ThreadError;
use h7_threads::facts::SchemaFacts;
use h7_threads::grants::root_limits;
use h7_threads::handoff::MAX_CHARS;
use h7_threads::host::{BackendHost, EngineFactory};
use h7_threads::logins::{Login, Logins};
use h7_threads::msg::{CreateThread, ThreadMsg, ThreadReply};
use h7_threads::payers::Payer;
use h7_threads::pool::Prestarted;
use h7_threads::session::{BackendState, HeatRequest, HotSession, SessionHost};
use h7_threads::state::ThreadState;
use proptest::prelude::*;
use prost::Message as _;
use tokio::sync::{mpsc, watch};

use crate::support::{self, Rig, SwapCodec, a, create, iso, now_secs, rig_over, rig_with};

/// What the backends' own chat files hold, by session id.
#[derive(Default)]
struct Chats {
    texts: BTreeMap<String, String>,
    /// Whose login made each session ([`h7_accounts::Accounts::person`]).
    whose: BTreeMap<String, u32>,
    /// Sessions that no longer open.
    gone: BTreeSet<String>,
    /// How a gone session fails: the process ends (`true`, Claude), or the
    /// backend starts a new session by itself (Codex).
    gone_exits: bool,
    /// A process names its session when it starts (Codex), not when it
    /// gets its first message (Claude).
    early: bool,
    next: u32,
    starts: Vec<SessionStart>,
    /// Every message that reached a backend, in order.
    sent: Vec<Sent>,
    /// The process that runs.
    live: Option<Arc<Process>>,
    /// Processes outlive their stop while this is set.
    stuck: bool,
    /// Those that do, to end them.
    undead: Vec<watch::Sender<bool>>,
    /// Every process so far, by its thread.
    lives: Vec<(Address, Life)>,
    /// What `refuse:` did not take once; then it does.
    refused: BTreeSet<String>,
    /// Why the next stop cannot save the end of the conversation.
    unsaved: Option<String>,
    /// What broke a rule of the accounts, if anything.
    broke: Vec<String>,
}

/// The store of the thread actors, which can refuse every write.
struct Disk {
    store: Arc<dyn ActorStore>,
    full: Arc<AtomicBool>,
}

impl ActorStore for Disk {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        if self.full.load(Ordering::SeqCst) {
            let e = std::io::Error::other("the disk is full");
            return Box::pin(async { Err(StoreFault::failed("h7/internal", e)) });
        }
        self.store.append(addr, entry)
    }
    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        self.store.head(addr)
    }
    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        self.store.since(addr, have, max)
    }
    fn flush<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        self.store.flush(addr)
    }
    fn evict(&self, addr: &Address) -> bool {
        self.store.evict(addr)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Sent {
    text: String,
    /// A handoff came before it.
    led: bool,
    /// The session it went to.
    session: String,
    /// The login its process was started on.
    on: String,
    /// Its turn completed.
    completed: bool,
}

/// Two backends, `claude` (with slash commands) and `codex`. A message is a
/// script: `fail:`, `stop:` end the turn that way, `crash:` ends the
/// process before it opened its chat (a failed login), `late:` after,
/// `hang:` and `/hold` run until [`Process::finish`], `ask:` opens an
/// approval, `refuse:` makes the first write fail. Any other is answered. A
/// message that comes while a turn runs waits for it.
#[derive(Clone)]
struct Agents {
    store: Arc<dyn ActorStore>,
    chats: Arc<Mutex<Chats>>,
    /// The accounts of both, if there are any: the real host answers every
    /// question about them, over a real accounts file.
    accounts: Option<(Arc<BackendHost>, AccountsFile)>,
}

impl SessionHost for Agents {
    fn can_fork(&self, _backend: &str) -> bool {
        true
    }

    fn manifest(&self, backend: &str) -> Option<BackendManifest> {
        if let Some((host, _)) = &self.accounts {
            return host.manifest(backend);
        }
        let mode = |mode| format!("[[modes]]\nid = \"{mode}\"\nname = \"{mode}\"\n\n");
        let modes: String = ["default", "acceptEdits", "plan"].map(mode).concat();
        let text = format!(
            "[backend]\nid = \"{backend}\"\nname = \"{backend}\"\nkind = \"cli\"\n\
             protocol = \"fake-json\"\n\n[capabilities]\nresume = true\nfork = true\n\
             mode_live = true\nmodel_live = true\ncommands = {}\n\n{modes}",
            backend == "claude"
        );
        Some(BackendManifest::parse(&text).unwrap())
    }

    fn backend_state(&self, backend: &str) -> BackendState {
        match backend {
            "claude" | "codex" => BackendState::On,
            _ => BackendState::Missing,
        }
    }

    fn login(
        &self,
        thread: &Address,
        backend: &str,
    ) -> BoxFuture<'static, Result<Login, ThreadError>> {
        match &self.accounts {
            Some((host, _)) => host.login(thread, backend),
            None => Box::pin(async { Ok(Login::default()) }),
        }
    }

    fn not_writable(
        &self,
        thread: &Address,
        backend: &str,
    ) -> BoxFuture<'static, Option<ThreadError>> {
        match &self.accounts {
            Some((host, _)) => host.not_writable(thread, backend),
            None => Box::pin(async { None }),
        }
    }

    fn holds(&self, backend: &str, login: Login) -> bool {
        let host = self.accounts.as_ref().map(|(host, _)| host);
        host.is_none_or(|h| h.holds(backend, login))
    }

    fn logins(&self) -> Option<Arc<Logins>> {
        self.accounts.as_ref()?.0.logins()
    }

    fn has_accounts(&self, backend: &str) -> bool {
        let host = self.accounts.as_ref().map(|(host, _)| host);
        host.is_some_and(|h| h.has_accounts(backend))
    }

    fn payers(
        &self,
        thread: &Address,
        backend: &str,
        cwd: &Path,
    ) -> BoxFuture<'static, Result<Option<Vec<Payer>>, ThreadError>> {
        match &self.accounts {
            Some((host, _)) => host.payers(thread, backend, cwd),
            None => Box::pin(async { Ok(Some(Vec::new())) }),
        }
    }

    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>> {
        let me = self.clone();
        let login = self.login(&req.thread, &req.start.backend);
        Box::pin(async move {
            let session = me.start(req, login.await?);
            let early = me.chats.lock().unwrap().early;
            if early && !session.0.dead.load(Ordering::SeqCst) {
                session.0.opened().await;
            }
            Ok(Box::new(session) as Box<dyn HotSession>)
        })
    }
}

impl Agents {
    fn person(&self, login: &str) -> u32 {
        let accounts = self.accounts.as_ref();
        accounts.map_or(0, |(_, file)| file.read().unwrap().person(login))
    }

    fn start(&self, req: HeatRequest, login: Login) -> Session {
        let mut chats = self.chats.lock().unwrap();
        chats.starts.push(req.start.clone());
        assert!(
            (chats.lives.iter()).all(|(at, life)| *at != req.thread || life.over()),
            "a second process beside one that runs"
        );
        let (over, life) = Life::new();
        chats.lives.push((req.thread.clone(), life.clone()));
        let resumed = req.start.resume.clone();
        if let Some(id) = &resumed {
            let (made_by, _) = id.rsplit_once('-').unwrap();
            assert_eq!(made_by, req.start.backend, "it was asked to resume {id}");
        }
        let whose = self.person(&req.start.backend);
        if let Some(id) = &resumed {
            let made = chats.whose.get(id).copied().unwrap_or(whose);
            if made != whose {
                chats.broke.push(format!("{id} opened for another person"));
            }
        }
        let gone = resumed.as_ref().is_some_and(|id| chats.gone.contains(id));
        let id = match resumed.filter(|_| !gone) {
            Some(id) if !req.start.fork => id,
            from => {
                chats.next += 1;
                let id = format!("{}-{}", req.start.backend, chats.next);
                let text = from.map(|f| chats.texts[&f].clone()).unwrap_or_default();
                chats.texts.insert(id.clone(), text);
                id
            }
        };
        chats.whose.insert(id.clone(), whose);
        let process = Arc::new(Process {
            store: self.store.clone(),
            chats: self.chats.clone(),
            accounts: self.accounts.as_ref().map(|(_, file)| file.clone()),
            login,
            thread: req.thread,
            start: req.start,
            id,
            dead: AtomicBool::new(gone && chats.gone_exits),
            over: Mutex::new(Some(over)),
            life,
            tap: req.tap,
            hanging: Mutex::default(),
            queue: Mutex::default(),
        });
        chats.live = Some(process.clone());
        Session(process)
    }
}

/// A message in a process: where it is in [`Chats::sent`], and its text
/// with what came before it.
type Message = (usize, String, String);

struct Process {
    store: Arc<dyn ActorStore>,
    chats: Arc<Mutex<Chats>>,
    accounts: Option<AccountsFile>,
    login: Login,
    thread: Address,
    start: SessionStart,
    id: String,
    /// Its chat is gone, so it ends at once.
    dead: AtomicBool,
    over: Mutex<Option<watch::Sender<bool>>>,
    life: Life,
    tap: mpsc::Sender<SessionEvent>,
    hanging: Mutex<Option<Message>>,
    queue: Mutex<VecDeque<Message>>,
}

impl Process {
    async fn log(&self, kind: &str, payload: impl prost::Message) {
        let e = NewEntry::new(
            self.thread.clone(),
            kind,
            Bytes::from(payload.encode_to_vec()),
        );
        self.store.append(&self.thread, &e).await.unwrap();
    }

    async fn event(&self, body: EventBody) {
        let e = BackendEvent { agent: None, body };
        let _ = self.tap.send(SessionEvent::Backend(e)).await;
    }

    async fn opened(&self) {
        let ev = t::SessionStartedEvent {
            session_id: self.id.clone(),
            model: format!("{}-model", self.start.backend),
            ..Default::default()
        };
        self.log("thread.session_started", ev).await;
    }

    /// The process is gone.
    fn end_process(&self) {
        if let Some(over) = self.over.lock().unwrap().take() {
            over.send_replace(true);
        }
    }

    async fn exit(&self) {
        if self.dead.swap(true, Ordering::SeqCst) {
            // It says why, as the real drivers do.
            let text = "no such chat";
            let ev = t::NoticeEvent {
                level: t::Level::Error as i32,
                code: Some(SESSION_NOT_FOUND.into()),
                text: text.into(),
                ..Default::default()
            };
            self.log("thread.notice", ev).await;
            self.event(EventBody::error(SESSION_NOT_FOUND, text.into()))
                .await;
        }
        self.end_process();
        let _ = self
            .tap
            .send(SessionEvent::Exited {
                code: Some(1),
                expected: false,
                stderr_tail: "it died".into(),
            })
            .await;
    }

    /// Ends the turn of `m`. The worst case: a backend keeps nothing of a
    /// turn that did not complete.
    async fn end(&self, (at, whole, text): Message, status: TurnStatus) {
        let pb_status = match status {
            TurnStatus::Completed => t::TurnStatus::Completed,
            TurnStatus::Failed => t::TurnStatus::Failed,
            TurnStatus::Interrupted => t::TurnStatus::Interrupted,
        };
        if status == TurnStatus::Completed {
            let answer = format!("re[{text}]");
            {
                let mut chats = self.chats.lock().unwrap();
                chats.sent[at].completed = true;
                let chat = chats.texts.get_mut(&self.id).unwrap();
                chat.push_str(&format!("{whole}\n{answer}"));
            }
            self.log("thread.text", t::TextEvent { text: answer }).await;
        }
        let ev = t::TurnEndedEvent {
            status: pb_status as i32,
            ..Default::default()
        };
        self.log("thread.turn_ended", ev).await;
        self.event(EventBody::TurnEnded {
            status,
            usage: Default::default(),
            context_tokens: 0,
            context_window: 0,
            cost_usd: None,
            duration_ms: 1,
        })
        .await;
    }

    /// Notes every login whose text comes with `lead` though the user did
    /// not agree to that.
    fn agreed(&self, lead: bool) {
        let Some(file) = &self.accounts else {
            return;
        };
        let agreed = file.read().unwrap();
        let (to, mut chats) = (&self.start.backend, self.chats.lock().unwrap());
        if chats.whose[&self.id] != agreed.person(to) {
            chats.broke.push(format!("{to} is another person's now"));
        }
        if !lead {
            return;
        }
        let told: BTreeSet<String> = chats.sent.iter().map(|s| s.on.clone()).collect();
        if is_main(to) && told.iter().all(|from| is_main(from)) {
            return;
        }
        for from in told {
            if from != *to && !agreed.has_agreed(&from, to) {
                chats.broke.push(format!("text of {from} went to {to}"));
            }
        }
    }

    async fn user(&self, whole: String) -> Result<(), EngineError> {
        // As the real session: the log has what the person wrote.
        let text = without_frame(&whole).to_owned();
        self.agreed(whole != text);
        let at = {
            let mut chats = self.chats.lock().unwrap();
            chats.sent.push(Sent {
                text: text.clone(),
                led: whole != text,
                session: self.id.clone(),
                on: self.start.backend.clone(),
                completed: false,
            });
            chats.sent.len() - 1
        };
        let ev = t::UserMessageEvent {
            text: text.clone(),
            images: 0,
        };
        self.log("thread.user_message", ev).await;
        if text.starts_with("refuse:") && self.chats.lock().unwrap().refused.insert(text.clone()) {
            return Err(EngineError::Gone);
        }
        self.queue.lock().unwrap().push_back((at, whole, text));
        self.work().await;
        Ok(())
    }

    /// Runs the messages that wait, until one hangs.
    async fn work(&self) {
        while self.hanging.lock().unwrap().is_none() {
            let Some(m) = self.queue.lock().unwrap().pop_front() else {
                return;
            };
            let script = m.2.split(':').next().unwrap_or_default().to_owned();
            if script == "crash" || self.dead.load(Ordering::SeqCst) {
                return self.exit().await;
            }
            self.opened().await;
            if script == "late" {
                return self.exit().await;
            }
            self.log("thread.turn_started", t::TurnStartedEvent {})
                .await;
            self.event(EventBody::TurnStarted).await;
            match script.as_str() {
                "hang" | "/hold" | "ask" => *self.hanging.lock().unwrap() = Some(m),
                "fail" => self.end(m, TurnStatus::Failed).await,
                "stop" => self.end(m, TurnStatus::Interrupted).await,
                _ => self.end(m, TurnStatus::Completed).await,
            }
            if script == "ask" {
                self.event(EventBody::ApprovalNeeded {
                    request_id: "r1".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({"command": "cargo test"}),
                    tool_use_id: None,
                })
                .await;
            }
        }
    }

    /// The turn that hangs ends, and the messages behind it run.
    async fn finish(&self, status: TurnStatus) {
        let hanging = self.hanging.lock().unwrap().take();
        if let Some(m) = hanging {
            self.end(m, status).await;
            self.work().await;
        }
    }
}

struct Session(Arc<Process>);

/// A dropped engine kills its process.
impl Drop for Session {
    fn drop(&mut self) {
        self.0.end_process();
    }
}

impl HotSession for Session {
    fn pid(&self) -> Option<u32> {
        None
    }

    fn login(&self) -> Login {
        self.0.login
    }

    fn life(&self) -> Option<Life> {
        Some(self.0.life.clone())
    }

    fn send(&self, input: Input, _cause: Option<MsgId>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            match input {
                Input::User { text, .. } => self.0.user(text).await,
                Input::Interrupt => {
                    self.0.finish(TurnStatus::Interrupted).await;
                    Ok(())
                }
                _ => Ok(()),
            }
        })
    }

    fn stop(
        self: Box<Self>,
        _grace: Duration,
    ) -> BoxFuture<'static, Result<WarmState, ThreadError>> {
        let start = self.0.start.clone();
        let mut chats = self.0.chats.lock().unwrap();
        // Not that of a fork: both threads can have a process.
        chats.live.take_if(|live| Arc::ptr_eq(live, &self.0));
        if chats.stuck {
            chats.undead.extend(self.0.over.lock().unwrap().take());
        }
        let unsaved = chats.unsaved.take();
        let started = !chats.texts[&self.0.id].is_empty();
        let end = RunEnd {
            session_id: started
                .then(|| self.0.id.clone())
                .or(start.resume.clone().filter(|_| !start.fork)),
            mode: start.mode.clone(),
            ..RunEnd::default()
        };
        drop(chats);
        let warm = WarmState::new(start, end, MirrorState::default(), 1);
        let addr = self.0.thread.clone();
        Box::pin(async move {
            match unsaved {
                None => Ok(warm),
                Some(why) => Err(ThreadError::Session {
                    addr,
                    code: "h7/backend_record_failed",
                    source: ThreadError::source_of(std::io::Error::other(why)),
                }),
            }
        })
    }
}

/// Calls `method` of the thread `at` over the wire, as a client does.
async fn ask(
    rig: &mut Rig,
    at: &Address,
    method: &str,
    args: impl prost::Message,
) -> Result<Vec<u8>, pb::common::ServiceError> {
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method(method.into())),
        args: args.encode_to_vec(),
    };
    let body = rig.call_body(at, Body::wire(call.encode_to_vec())).await;
    let reply = pb::common::Reply::decode(body.as_wire().unwrap().as_ref()).unwrap();
    match reply.result.unwrap() {
        pb::common::reply::Result::Ok(bytes) => Ok(bytes),
        pb::common::reply::Result::Error(e) => Err(e),
    }
}

/// A thread `at` on `claude`, and the two backends under it.
struct Shop {
    rig: Rig,
    /// The thread's own entries cannot be written while this is set.
    full: Arc<AtomicBool>,
    chats: Arc<Mutex<Chats>>,
    at: Address,
    /// What was said in the threads this one was forked from.
    before: Vec<String>,
    accounts: Option<Accounts>,
}

/// The accounts under a [`Shop`].
struct Accounts {
    file: AccountsFile,
    /// Every login: the mains of both, then their accounts.
    ids: Vec<String>,
    _dir: tempfile::TempDir,
}

/// Two providers with a main login and five accounts each.
fn accounts() -> Accounts {
    accounts_called(&["Work", "Uni", "Lab", "Club", "Spare"].map(str::to_owned))
}

fn accounts_called(names: &[String]) -> Accounts {
    let dir = tempfile::tempdir().unwrap();
    let file = AccountsFile::new(dir.path());
    let mut ids = vec!["claude".to_owned(), "codex".to_owned()];
    for backend in ["claude", "codex"] {
        for name in names {
            let new = NewAccount {
                backend,
                name,
                folder: None,
                main: None,
                around: Around::default(),
            };
            let id = file.add(&new).unwrap().id.to_string();
            let count = file.update(|a| a.begin_login(&id)).unwrap();
            file.update(|a| a.end_login(&id, count)).unwrap();
            ids.push(id);
        }
    }
    Accounts {
        file,
        ids,
        _dir: dir,
    }
}

/// Answers for [`Agents`] what the real host knows of these accounts. It
/// starts nothing, and the programs do not exist.
fn accounts_host(accounts: &Accounts, store: Arc<dyn ActorStore>) -> BackendHost {
    let home = accounts.file.path();
    let logins = Logins::open(home.parent().unwrap(), []);
    let mut host = BackendHost::new(store, Arc::new(SwapCodec)).with_logins(logins);
    for id in ["claude", "codex"] {
        let mode = |mode| format!("[[modes]]\nid = \"{mode}\"\nname = \"{mode}\"\n\n");
        let modes: String = ["default", "acceptEdits", "plan"].map(mode).concat();
        let manifest = BackendManifest::parse(&format!(
            "[backend]\nid = \"{id}\"\nname = \"{id}\"\nkind = \"cli\"\n\
             protocol = \"fake-json\"\n\n[capabilities]\nresume = true\nfork = true\n\
             commands = {}\n\n{modes}[install]\nprogram = \"h7-no-such-program\"\n\n\
             [accounts]\nfolder_env = \"{}_HOME\"\nlogin = [\"in\"]\nlogout = [\"out\"]\n\
             status = [\"status\"]\nlogin_files = [\"auth.json\"]\n",
            id == "claude",
            id.to_uppercase()
        ));
        host = host.with_backend(Arc::new(Answering {
            manifest: manifest.unwrap(),
            got: Arc::default(),
        }));
    }
    host
}

async fn shop_in(mode: Option<&str>) -> Shop {
    shop_with(mode, None).await
}

async fn shop_with(mode: Option<&str>, accounts: Option<Accounts>) -> Shop {
    let chats = Arc::new(Mutex::new(Chats::default()));
    let agents = chats.clone();
    let full = Arc::new(AtomicBool::new(false));
    let disk = full.clone();
    let mut rig = rig_over(
        |store| Arc::new(Disk { store, full: disk }),
        |mut d| {
            let store: Arc<dyn ActorStore> = Arc::new(d.store.logs().clone());
            let accounts = accounts.as_ref().map(|a| {
                let host = accounts_host(a, store.clone());
                (Arc::new(host), a.file.clone())
            });
            d.host = Arc::new(Agents {
                store,
                chats: agents,
                accounts,
            });
            d
        },
    )
    .await;
    if accounts.is_some() {
        // The user's own window.
        let mut limits = root_limits("you", None, &iso(), now_secs()).unwrap();
        limits.tools = Tools::from_list(["*", "accounts:use"]);
        let grant = rig.deps.grants.issue(&Rig::client(), &limits).unwrap();
        rig.grant = Grant::Token(Bytes::from(grant.token.as_bytes().to_vec()));
    }
    let at = a("h7://you/laptop/thread/1");
    let ThreadMsg::Create(c) = create("shop") else {
        panic!("a create")
    };
    let c = CreateThread {
        backend: "claude".into(),
        mode: mode.map(str::to_owned),
        ..c
    };
    rig.call(&at, ThreadMsg::Create(c)).await;
    Shop {
        rig,
        full,
        chats,
        at,
        accounts,
        before: Vec::new(),
    }
}

async fn shop() -> Shop {
    shop_in(None).await
}

impl Shop {
    /// `method` with `args`, as a client calls it.
    async fn ask(
        &mut self,
        method: &str,
        args: impl prost::Message,
    ) -> Result<Vec<u8>, pb::common::ServiceError> {
        let at = self.at.clone();
        ask(&mut self.rig, &at, method, args).await
    }

    /// Sends `text` as a client does: its entry in the log, or its item in
    /// the queue.
    async fn send(&mut self, text: &str) -> Result<t::SendReply, pb::common::ServiceError> {
        let args = t::SendRequest {
            text: text.into(),
            images: vec![],
        };
        let reply = self.ask("send", args).await?;
        Ok(t::SendReply::decode(reply.as_slice()).unwrap())
    }

    /// Sends `text` and has the thread deal with all that came of it.
    async fn say(&mut self, text: &str) {
        // A script can make it fail (`refuse:`).
        let _ = self.send(text).await;
        self.settle().await;
    }

    /// Sends `text` to the running turn: it does not wait in the queue.
    async fn steer(&mut self, text: &str) {
        let args = t::SteerRequest { text: text.into() };
        let _ = self.ask("steer", args).await;
    }

    /// Waits until the thread has read what its session reported. The
    /// backends do everything within a send, so only that is waited for.
    async fn settle(&mut self) {
        let at = self.at.clone();
        loop {
            let live = self.chats.lock().unwrap().live.clone();
            let unread =
                |p: &Arc<Process>| !p.tap.is_closed() && p.tap.capacity() < p.tap.max_capacity();
            while live.as_ref().is_some_and(unread) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            // Answered after the drain that emptied it.
            self.rig.call(&at, ThreadMsg::Status).await;
            let now = self.chats.lock().unwrap().live.clone();
            let same = match (&live, &now) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if same && !now.as_ref().is_some_and(unread) {
                return;
            }
        }
    }

    async fn swap(&mut self, to: &str) -> Result<bool, pb::common::ServiceError> {
        self.swap_with(to, None).await
    }

    async fn swap_with(
        &mut self,
        to: &str,
        model: Option<&str>,
    ) -> Result<bool, pb::common::ServiceError> {
        let args = t::SwapBackendRequest {
            backend: to.into(),
            model: model.map(str::to_owned),
        };
        let reply = self.ask("swap_backend", args).await?;
        Ok(t::SwapBackendReply::decode(reply.as_slice())
            .unwrap()
            .swapped)
    }

    async fn use_account(
        &mut self,
        to: &str,
        accepted: Vec<String>,
        fresh: bool,
    ) -> Result<t::UseAccountReply, pb::common::ServiceError> {
        let args = t::UseAccountRequest {
            account: to.into(),
            model: None,
            accepted,
            fresh,
        };
        let reply = self.ask("use_account", args).await?;
        Ok(t::UseAccountReply::decode(reply.as_slice()).unwrap())
    }

    /// Starts a new session on the backend the thread is on.
    async fn fresh(&mut self) -> Result<(), String> {
        let at = self.at.clone();
        match self.rig.call(&at, ThreadMsg::Fresh).await {
            ThreadReply::Accepted => Ok(()),
            ThreadReply::Failed { code, message } => {
                assert_eq!(code, "h7/thread_cannot_swap");
                Err(message)
            }
            other => panic!("{other:?}"),
        }
    }

    /// The chat `id` no longer opens. The process ends (`exits`), or the
    /// backend starts another chat by itself.
    fn lose(&self, id: &str, exits: bool) {
        let mut chats = self.chats.lock().unwrap();
        chats.gone.insert(id.into());
        chats.gone_exits = exits;
    }

    /// The processes that outlived their stop end now.
    fn bury(&self) {
        let mut chats = self.chats.lock().unwrap();
        chats.stuck = false;
        for over in chats.undead.drain(..) {
            over.send_replace(true);
        }
    }

    /// Why the swap to `to` was refused.
    async fn refused(&mut self, to: &str) -> String {
        self.swap(to).await.expect_err("a refusal").message
    }

    /// Stops the thread's actor: its next message rebuilds it from the log.
    async fn restart(&mut self) {
        self.rig.kernel.park(&self.at).await.unwrap();
        self.chats.lock().unwrap().live = None;
    }

    /// Ends the turn that hangs; the thread has not read it yet.
    async fn finish(&self, status: TurnStatus) {
        let live = self.chats.lock().unwrap().live.clone();
        live.expect("a process").finish(status).await;
    }

    /// Whether a stop may leave something open, or did.
    fn left_open(&self) -> bool {
        let chats = self.chats.lock().unwrap();
        chats.stuck || !chats.undead.is_empty() || chats.unsaved.is_some()
    }

    fn hangs(&self) -> bool {
        let live = self.chats.lock().unwrap().live.clone();
        live.is_some_and(|p| p.hanging.lock().unwrap().is_some())
    }

    /// Forks the thread.
    async fn fork(&mut self) -> Result<Address, pb::common::ServiceError> {
        let bytes = self.ask("fork", t::ForkRequest::default()).await?;
        let reply = t::ForkReply::decode(bytes.as_slice()).unwrap();
        Ok(reply.thread.parse().unwrap())
    }

    async fn log(&self, kind: &str, payload: Vec<u8>) {
        let e = NewEntry::new(self.at.clone(), kind, Bytes::from(payload));
        let store: Arc<dyn ActorStore> = Arc::new(self.rig.store.logs().clone());
        store.append(&self.at, &e).await.unwrap();
    }

    async fn notices(&self) -> Vec<String> {
        let entries = self.entries().await;
        entries
            .iter()
            .filter(|(k, _)| k == "thread.notice")
            .map(|(_, p)| t::NoticeEvent::decode(p.as_slice()).unwrap().text)
            .collect()
    }

    async fn entries(&self) -> Vec<(String, Vec<u8>)> {
        let genesis = h7_kernel::genesis_hash(&self.at);
        let logs = self.rig.store.logs();
        match logs.catch_up(&self.at, 0, genesis, 100_000).await.unwrap() {
            CatchUp::Entries { entries, .. } => entries
                .into_iter()
                .map(|e| (e.entry.kind, e.entry.payload.to_vec()))
                .collect(),
            other => panic!("{other:?}"),
        }
    }

    async fn state(&self) -> ThreadState {
        let mut s = ThreadState::new(&self.at);
        let genesis = h7_kernel::genesis_hash(&self.at);
        let logs = self.rig.store.logs();
        let got = logs.catch_up(&self.at, 0, genesis, 100_000).await.unwrap();
        let CatchUp::Entries { entries, .. } = got else {
            panic!("entries")
        };
        for e in entries {
            s.apply(&self.at, &e.entry, e.hash, &SchemaFacts);
        }
        s
    }

    /// The backend the thread is on, and whether it still lacks the
    /// conversation.
    async fn on(&self) -> (String, bool) {
        let state = self.state().await;
        (state.created.unwrap().backend, state.handoff)
    }

    async fn pending(&self) -> bool {
        self.on().await.1
    }

    fn last_start(&self) -> SessionStart {
        self.chats.lock().unwrap().starts.last().unwrap().clone()
    }

    fn chat(&self, id: &str) -> String {
        self.chats.lock().unwrap().texts[id].clone()
    }

    /// The chat the thread's log names.
    async fn current_chat(&self) -> String {
        self.chat(&self.state().await.session_id.unwrap())
    }

    fn last_sent(&self) -> (String, bool) {
        let chats = self.chats.lock().unwrap();
        let sent = chats.sent.last().unwrap();
        (sent.text.clone(), sent.led)
    }

    /// Everything said, as the log has it.
    async fn spoken(&self) -> Vec<String> {
        let entries = self.entries().await;
        let own = entries.iter().filter_map(|(kind, p)| match kind.as_str() {
            "thread.user_message" => Some(t::UserMessageEvent::decode(p.as_slice()).unwrap().text),
            "thread.text" => Some(t::TextEvent::decode(p.as_slice()).unwrap().text),
            _ => None,
        });
        self.before.iter().cloned().chain(own).collect()
    }

    /// The rule: the session the thread is settled on has all of it.
    async fn knows_all(&self) -> Result<(), String> {
        self.knows_all_but(&BTreeSet::new()).await
    }

    /// Messages the settled `session` need not know, as in a thread that
    /// was never swapped: their turn did not complete, and no handoff
    /// after them reached it. A thread that came back hands them over.
    fn excused(&self, session: &str) -> BTreeSet<String> {
        let chats = self.chats.lock().unwrap();
        let sent = &chats.sent;
        let told = |n: usize| {
            let mut after = sent[n + 1..].iter();
            after.any(|s| s.led && s.completed && s.session == session)
        };
        let lost = (0..sent.len()).filter(|n| !sent[*n].completed && !told(*n));
        lost.map(|n| sent[n].text.clone()).collect()
    }

    async fn knows_all_but(&self, lost: &BTreeSet<String>) -> Result<(), String> {
        let state = self.state().await;
        let id = state.session_id.ok_or("no session")?;
        let chat = self.chat(&id);
        for said in self.spoken().await {
            if !lost.contains(&said) && !chat.contains(&said) {
                return Err(format!("{id} does not know {said:?}; it has:\n{chat}"));
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn the_next_message_brings_the_conversation_to_the_new_backend() {
    let mut s = shop().await;
    s.say("one").await;
    assert!(s.swap("codex").await.unwrap());
    assert!(s.pending().await);
    s.say("two").await;
    let start = s.last_start();
    assert_eq!((start.backend.as_str(), start.resume), ("codex", None));
    let chat = s.chat("codex-2");
    assert!(chat.starts_with(OPEN), "{chat}");
    assert!(chat.contains("User: one\n") && chat.contains("Agent: re[one]\n"));
    assert_eq!(s.on().await, ("codex".into(), false));
    // Settled: the next message goes alone.
    s.say("three").await;
    assert_eq!(s.last_sent(), ("three".into(), false));
    s.knows_all().await.unwrap();
}

/// The conversation as the backend last got it, before the message.
fn led_before<'a>(chat: &'a str, message: &str) -> &'a str {
    let (_, lead) = chat.rsplit_once(OPEN).expect("a handoff");
    let (lead, after) = lead.split_once(CLOSE).expect("its end");
    assert_eq!(after.matches(message).count(), 2, "said and answered once");
    lead
}

#[tokio::test]
async fn a_message_is_not_in_the_handoff_it_brings_and_once_in_the_next() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    let codex = s.chat("codex-2");
    let lead = led_before(&codex, "two");
    assert_eq!(lead.matches("User: one\n").count(), 1, "{lead}");
    assert!(!lead.contains("two"), "{lead}");

    s.swap("claude").await.unwrap();
    // Its turn failed, so the next message brings this one too.
    s.say("fail:three").await;
    s.say("four").await;
    let claude = s.chat("claude-1");
    let lead = led_before(&claude, "four");
    for said in ["User: two\n", "User: fail:three\n"] {
        assert_eq!(lead.matches(said).count(), 1, "{said}: {lead}");
    }
    assert!(!lead.contains("four"), "{lead}");
}

#[tokio::test]
async fn a_model_set_while_a_swap_is_pending_is_the_one_that_starts() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap_with("codex", Some("typo")).await.unwrap();
    s.say("crash:two").await;
    let model = t::SetModelRequest {
        model: "right".into(),
    };
    s.ask("set_model", model).await.unwrap();
    s.say("three").await;
    assert_eq!(s.last_start().model.as_deref(), Some("right"));
    s.knows_all().await.unwrap();
}

/// A CLI backend whose engine answers every message; the session around it
/// is the real one, which logs what goes in and out.
struct Answering {
    manifest: BackendManifest,
    /// Every message an engine got, with what came before it.
    got: Arc<Mutex<Vec<String>>>,
}

struct AnsweringEngine {
    id: String,
    got: Arc<Mutex<Vec<String>>>,
    events: mpsc::Sender<SessionEvent>,
}

impl Engine for AnsweringEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let Input::User { text, .. } = input else {
                return Ok(());
            };
            self.got.lock().unwrap().push(text);
            for body in [
                EventBody::Started {
                    session_id: self.id.clone(),
                    model: String::new(),
                    cwd: String::new(),
                    mode: String::new(),
                    tools: vec![],
                    mcp_servers: vec![],
                    slash_commands: vec![],
                },
                EventBody::TurnStarted,
                EventBody::Text {
                    text: "answer".into(),
                },
                support::fake_turn_ended(),
            ] {
                let e = BackendEvent::main(body);
                self.events.send(SessionEvent::Backend(e)).await.unwrap();
            }
            Ok(())
        })
    }

    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        let session_id = Some(self.id);
        Box::pin(async move {
            RunEnd {
                session_id,
                ..RunEnd::default()
            }
        })
    }
}

impl EngineFactory for Answering {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }

    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let (tx, events) = mpsc::channel(16);
        let engine = AnsweringEngine {
            id: format!("{}-1", start.backend),
            got: self.got.clone(),
            events: tx,
        };
        Box::pin(async move {
            Ok(Prestarted {
                engine: Box::new(engine),
                events,
                pid: None,
                paid_by: Vec::new(),
            })
        })
    }
}

/// The real session logs a message itself, so the thread must not.
#[tokio::test]
async fn the_real_session_has_a_message_in_the_log_and_in_the_handoff_once() {
    let got = Arc::new(Mutex::new(Vec::new()));
    let engines = got.clone();
    let mut rig = rig_with(|mut d| {
        let store: Arc<dyn ActorStore> = Arc::new(d.store.logs().clone());
        let mut host = BackendHost::new(store, Arc::new(SwapCodec));
        for id in ["claude", "codex"] {
            let manifest = BackendManifest::parse(&format!(
                "[backend]\nid = \"{id}\"\nname = \"{id}\"\nkind = \"cli\"\n\
                 protocol = \"fake-json\"\n\n[capabilities]\nresume = true\n"
            ));
            host = host.with_backend(Arc::new(Answering {
                manifest: manifest.unwrap(),
                got: engines.clone(),
            }));
        }
        d.host = Arc::new(host);
        d
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    let ThreadMsg::Create(mut c) = create("real") else {
        panic!("a create")
    };
    c.backend = "claude".into();
    rig.call(&at, ThreadMsg::Create(c)).await;

    let mut seqs = Vec::new();
    for (n, (text, to)) in [
        ("apricot", "codex"),
        ("blueberry", "claude"),
        ("cherry", "codex"),
    ]
    .into_iter()
    .enumerate()
    {
        let send = t::SendRequest {
            text: text.into(),
            images: vec![],
        };
        let reply = ask(&mut rig, &at, "send", send).await.unwrap();
        seqs.push(t::SendReply::decode(reply.as_slice()).unwrap().seq);
        // The session tells the thread of a turn's end before it logs it.
        for _ in 0..500 {
            let kinds = rig.kinds(&at).await;
            if kinds.iter().filter(|k| *k == "thread.turn_ended").count() > n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let swap = t::SwapBackendRequest {
            backend: to.into(),
            model: None,
        };
        ask(&mut rig, &at, "swap_backend", swap).await.unwrap();
    }

    let kinds = rig.kinds(&at).await;
    let logged: Vec<u64> = (1..)
        .zip(&kinds)
        .filter(|(_, k)| *k == "thread.user_message")
        .map(|(seq, _)| seq)
        .collect();
    assert_eq!(logged, seqs, "{kinds:?}");
    let got = got.lock().unwrap().clone();
    assert_eq!(got.len(), 3);
    assert_eq!(got[0], "apricot");
    for (whole, had, text) in [
        (&got[1], "apricot", "blueberry"),
        (&got[2], "blueberry", "cherry"),
    ] {
        let (lead, after) = whole.split_once(CLOSE).expect("a handoff");
        assert!(after.trim_start().starts_with(text), "{whole}");
        assert_eq!(whole.matches(text).count(), 1, "{whole}");
        assert_eq!(
            lead.matches(&format!("User: {had}\n")).count(),
            1,
            "{whole}"
        );
    }
}

#[tokio::test]
async fn a_swap_settles_by_itself() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.send("two").await.unwrap();
    // Nothing more is asked of the thread.
    for _ in 0..1_000 {
        if !s.pending().await {
            return s.knows_all().await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the swap never settled");
}

#[tokio::test]
async fn the_log_never_has_the_handoff() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    for (kind, payload) in s.entries().await {
        let text = String::from_utf8_lossy(&payload);
        assert!(!text.contains(OPEN), "{kind}");
    }
}

#[tokio::test]
async fn back_on_the_first_backend_it_gets_only_what_it_missed() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    s.swap("claude").await.unwrap();
    s.say("three").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    let chat = s.chat("claude-1");
    let (_, back) = chat.split_once(OPEN).unwrap();
    assert!(back.contains("User: two\n") && !back.contains("User: one\n"));
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn there_and_back_with_nothing_said_changes_nothing() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.swap("claude").await.unwrap();
    s.say("two").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    assert_eq!(s.last_sent(), ("two".into(), false));
    assert!(!s.pending().await);
}

#[tokio::test]
async fn a_new_thread_is_just_on_the_other_backend() {
    let mut s = shop().await;
    s.swap("codex").await.unwrap();
    s.say("one").await;
    assert_eq!(s.last_sent(), ("one".into(), false));
    assert_eq!(s.on().await, ("codex".into(), false));
    assert_eq!(s.last_start().backend, "codex");
}

#[tokio::test]
async fn a_turn_that_did_not_complete_sends_the_conversation_again() {
    for bad in [
        "fail:two",
        "stop:two",
        "late:two",
        "crash:two",
        "refuse:two",
    ] {
        let mut s = shop().await;
        s.say("one").await;
        s.swap("codex").await.unwrap();
        s.say(bad).await;
        s.say("three").await;
        assert_eq!(s.last_sent(), ("three".into(), true), "{bad}");
        assert!(!s.pending().await, "{bad}");
        s.knows_all().await.unwrap();
    }
}

#[tokio::test]
async fn a_backend_whose_first_turn_failed_gets_everything_when_it_comes_back() {
    for bad in ["fail:two", "stop:two"] {
        let mut s = shop().await;
        s.say("one").await;
        s.swap("codex").await.unwrap();
        s.say(bad).await;
        s.swap("claude").await.unwrap();
        s.say("three").await;
        s.swap("codex").await.unwrap();
        s.say("four").await;
        assert_eq!(s.last_start().resume, None, "{bad}");
        s.knows_all().await.unwrap();
    }
}

#[tokio::test]
async fn a_restart_keeps_a_pending_swap() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.restart().await;
    s.say("fail:two").await;
    s.restart().await;
    s.say("three").await;
    // Never the session whose first turn failed.
    assert_eq!(s.last_start().resume, None);
    assert_eq!(s.last_start().backend, "codex");
    s.knows_all().await.unwrap();
    s.restart().await;
    s.say("four").await;
    assert_eq!(s.last_sent(), ("four".into(), false));
    assert!(s.last_start().resume.unwrap().starts_with("codex"));
}

#[tokio::test]
async fn an_earlier_session_that_is_gone_is_given_up() {
    for (exits, early) in [(true, false), (false, false), (false, true)] {
        let mut s = shop().await;
        s.chats.lock().unwrap().early = early;
        s.say("one").await;
        s.swap("codex").await.unwrap();
        s.say("two").await;
        s.swap("claude").await.unwrap();
        s.lose("claude-1", exits);
        for n in 0..3 {
            s.say(&format!("again {n}")).await;
        }
        assert!(!s.pending().await, "exits: {exits}, early: {early}");
        if let Err(e) = s.knows_all().await {
            panic!("exits: {exits}, early: {early}: {e}");
        }
    }
}

#[tokio::test]
async fn a_command_goes_alone_and_the_next_message_brings_the_conversation() {
    let mut s = shop().await;
    s.swap("codex").await.unwrap();
    s.say("one").await;
    s.swap("claude").await.unwrap();
    s.say("/status").await;
    assert_eq!(s.last_sent(), ("/status".into(), false));
    let told = "This command was sent without the earlier conversation: \
                your next ordinary message brings it along.";
    assert_eq!(s.notices().await.last().unwrap(), told);
    assert!(s.pending().await);
    s.say("two").await;
    assert_eq!(s.last_sent(), ("two".into(), true));
    assert!(!s.pending().await);
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_busy_thread_is_not_swapped() {
    let mut s = shop().await;
    s.say("hang:one").await;
    assert_eq!(s.refused("codex").await, "the thread is working");
    assert_eq!(s.on().await.0, "claude");
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Interrupt).await;
    assert!(s.swap("codex").await.unwrap());

    let mut s = shop().await;
    s.say("ask:one").await;
    assert_eq!(s.refused("codex").await, "the thread is working");
    assert_eq!(s.on().await.0, "claude");
}

#[tokio::test]
async fn a_message_whose_turn_has_not_started_counts_as_busy() {
    let mut s = shop().await;
    // No wait: the swap comes right behind the message.
    s.send("hang:one").await.unwrap();
    assert_eq!(s.refused("codex").await, "the thread is working");
}

#[tokio::test]
async fn the_same_or_an_unknown_backend_changes_nothing() {
    let mut s = shop().await;
    s.say("one").await;
    assert!(!s.swap("claude").await.unwrap());
    assert!(s.refused("gemini").await.contains("no backend named"));
    let kinds: Vec<String> = s.entries().await.into_iter().map(|e| e.0).collect();
    assert!(!kinds.contains(&"thread.backend_swapped".to_owned()));
    // The process was not stopped for it.
    s.say("two").await;
    assert_eq!(s.chats.lock().unwrap().starts.len(), 1);
}

#[tokio::test]
async fn the_mode_carries_only_where_it_means_the_same() {
    // `None` is the new backend's own default.
    let cases = [
        (Some("plan"), Some("plan")),
        (Some("acceptEdits"), Some("acceptEdits")),
        (Some("default"), Some("default")),
        (Some("auto"), None),
        (Some("bypassPermissions"), None),
        (None, None),
    ];
    for (had, gets) in cases {
        let mut s = shop_in(had).await;
        s.say("one").await;
        s.swap("codex").await.unwrap();
        s.say("two").await;
        assert_eq!(s.last_start().mode.as_deref(), gets, "{had:?}");
    }
}

#[tokio::test]
async fn the_model_of_the_old_backend_does_not_come_along() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    assert_eq!(s.last_start().model, None);
    s.swap_with("claude", Some("opus")).await.unwrap();
    s.say("three").await;
    assert_eq!(s.last_start().model.as_deref(), Some("opus"));
}

#[tokio::test]
async fn a_model_the_backend_reports_is_never_taken_for_a_choice() {
    let mut s = shop().await;
    let at = s.at.clone();
    s.say("one").await;
    assert_eq!(s.state().await.model.as_deref(), Some("claude-model"));
    // After a cool the warm state has the reported model, after a restart
    // the log has it.
    s.rig.call(&at, ThreadMsg::Cool).await;
    s.say("two").await;
    assert_eq!(s.last_start().model, None);
    s.restart().await;
    s.say("three").await;
    assert_eq!(s.last_start().model, None);
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));

    // A choice outlives what the backend reports.
    let model = t::SetModelRequest {
        model: "opus".into(),
    };
    s.ask("set_model", model).await.unwrap();
    for text in ["four", "five"] {
        s.restart().await;
        s.say(text).await;
        assert_eq!(s.last_start().model.as_deref(), Some("opus"), "{text}");
    }
    assert_eq!(s.state().await.model.as_deref(), Some("claude-model"));

    // A fork takes the choice, not the report.
    s.at = s.fork().await.unwrap();
    s.say("six").await;
    assert_eq!(s.last_start().model.as_deref(), Some("opus"));
    assert!(s.last_start().fork);
}

#[tokio::test]
async fn the_thread_says_what_the_swap_did() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    assert_eq!(
        s.notices().await,
        [
            "This thread is on codex now. Your next message also sends the conversation so far to \
             codex's provider."
        ]
    );
}

#[tokio::test]
async fn a_long_conversation_is_handed_over_within_the_limit() {
    let mut s = shop().await;
    for n in 0..12 {
        s.say(&format!("m{n} {}", "x".repeat(9_000))).await;
    }
    s.swap("codex").await.unwrap();
    s.say("last").await;
    let chat = s.current_chat().await;
    let lead = chat.split_once(CLOSE).unwrap().0;
    assert!(lead.chars().count() <= MAX_CHARS);
    assert!(chat.contains("User: m0 ") && chat.contains("User: m11 "));
    assert!(chat.contains(" turns left out]"));
}

#[tokio::test]
async fn a_backend_without_commands_gets_the_conversation_with_every_message() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("/fix it").await;
    assert_eq!(s.last_sent(), ("/fix it".into(), true));
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn the_end_of_another_turn_does_not_settle_the_swap() {
    let mut s = shop().await;
    s.swap("codex").await.unwrap();
    s.say("one").await;
    s.swap("claude").await.unwrap();
    s.say("/hold").await;
    s.steer("crash:two").await;
    s.finish(TurnStatus::Completed).await;
    s.settle().await;
    assert!(s.pending().await);
    s.say("three").await;
    assert!(!s.pending().await);
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_behind_one_with_the_conversation_gets_it_too() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("hang:two").await;
    s.steer("three").await;
    assert_eq!(s.last_sent(), ("three".into(), true));
    s.finish(TurnStatus::Failed).await;
    s.settle().await;
    assert!(!s.pending().await);
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_queued_behind_a_failed_turn_gets_the_conversation() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("hang:two").await;
    s.finish(TurnStatus::Failed).await;
    // The thread has not read that end: this waits, and the failed turn
    // pauses the queue.
    s.say("three").await;
    assert_eq!(s.last_sent().0, "hang:two");
    s.say("four").await;
    assert_eq!(s.chats.lock().unwrap().sent[2].text, "three");
    assert!(s.chats.lock().unwrap().sent[2].led);
    assert_eq!(s.last_sent().0, "four");
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_cool_in_the_turn_with_the_conversation_does_not_settle() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("hang:two").await;
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Cool).await;
    s.say("three").await;
    assert_eq!(s.last_sent(), ("three".into(), true));
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_behind_a_running_turn_counts_as_busy() {
    let mut s = shop().await;
    s.say("hang:one").await;
    s.steer("hang:two").await;
    s.finish(TurnStatus::Completed).await;
    assert_eq!(s.refused("codex").await, "the thread is working");
    s.finish(TurnStatus::Completed).await;
    s.settle().await;
    assert!(s.swap("codex").await.unwrap());
}

#[tokio::test]
async fn a_turn_or_subagent_cut_by_a_dead_server_does_not_block() {
    let mut s = shop().await;
    s.say("one").await;
    s.say("hang:two").await;
    let child = s.at.child("agent", "toolu_1").unwrap();
    let started = t::AgentStartedEvent {
        child: child.to_string(),
        parent: s.at.to_string(),
        ..Default::default()
    };
    s.log("thread.agent_started", started.encode_to_vec()).await;
    s.restart().await;
    let state = s.state().await;
    assert!(state.turn_open);
    assert!(state.children.values().any(|c| c.done.is_none()));
    assert!(s.swap("codex").await.unwrap());
    s.say("three").await;
    let chat = s.current_chat().await;
    assert!(chat.contains("User: one\n") && chat.contains("User: hang:two\n"));
}

#[tokio::test]
async fn a_fork_hands_over_what_was_said_before_it() {
    let mut s = shop().await;
    s.say("one").await;
    // A fork, and a fork of that fork.
    for text in ["two", "three"] {
        s.at = s.fork().await.unwrap();
        s.say(text).await;
    }
    s.swap("codex").await.unwrap();
    s.say("four").await;
    let chat = s.current_chat().await;
    let at = |text: &str| chat.find(text).unwrap_or_else(|| panic!("{text}: {chat}"));
    assert!(at("User: one\n") < at("User: two\n") && at("User: two\n") < at("User: three\n"));
}

#[tokio::test]
async fn a_fork_does_not_hand_over_what_the_other_thread_said_later() {
    let mut s = shop().await;
    s.say("one").await;
    let fork = s.fork().await.unwrap();
    s.say("elsewhere").await;
    s.at = fork;
    s.say("two").await;
    s.swap("codex").await.unwrap();
    s.say("three").await;
    let chat = s.current_chat().await;
    assert!(
        chat.contains("User: one\n") && !chat.contains("elsewhere"),
        "{chat}"
    );
}

#[tokio::test]
async fn a_fork_before_the_conversation_moved_does_not_lose_it() {
    // On a backend it had before, whose chat lacks "two", and on a new one
    // whose first turn failed.
    for (to, first) in [
        ("claude", None),
        ("claude", Some("fail:x")),
        ("codex", Some("fail:x")),
    ] {
        let mut s = shop().await;
        s.say("one").await;
        if to == "claude" {
            s.swap("codex").await.unwrap();
            s.say("two").await;
        }
        s.swap(to).await.unwrap();
        if let Some(text) = first {
            s.say(text).await;
        }
        let e = s.fork().await.expect_err("a refusal");
        assert_eq!(e.code, "h7/thread_cannot_fork");
        s.say("three").await;
        s.before = s.spoken().await;
        s.at = s.fork().await.unwrap();
        s.say("four").await;
        s.knows_all().await.unwrap();
    }
}

#[tokio::test]
async fn a_fork_of_a_chat_that_lacks_a_message_gets_it_on_the_way_back() {
    let mut s = shop().await;
    s.say("one").await;
    s.say("crash:lost").await;
    // And a fork of that fork.
    for _ in 0..2 {
        s.before = s.spoken().await;
        s.at = s.fork().await.unwrap();
        s.say("two").await;
    }
    s.swap("codex").await.unwrap();
    s.say("three").await;
    s.swap("claude").await.unwrap();
    s.say("four").await;
    s.knows_all().await.unwrap();
    // That chat has everything: the next way back goes on in it.
    let chat = s.state().await.session_id;
    s.swap("codex").await.unwrap();
    s.say("five").await;
    s.swap("claude").await.unwrap();
    s.say("six").await;
    assert_eq!(s.last_start().resume, chat);
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_lost_chat_of_a_settled_thread_is_said_and_only_fresh_replaces_it() {
    let mut s = shop().await;
    s.say("one").await;
    s.restart().await;
    s.lose("claude-1", true);
    for text in ["two", "three"] {
        s.say(text).await;
        assert_eq!(
            s.notices().await.last().unwrap(),
            "claude could not reopen this chat. Type /account fresh to go on in a new chat \
             with the conversation from H7's own log."
        );
        assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"), "{text}");
    }
    s.fresh().await.unwrap();
    assert_eq!(
        s.notices().await.last().unwrap(),
        "This thread starts a new chat on claude. Your next message also sends the \
         conversation so far."
    );
    s.restart().await;
    s.say("four").await;
    let state = s.state().await;
    assert!(!state.handoff);
    assert_ne!(state.session_id.as_deref(), Some("claude-1"));
    s.knows_all().await.unwrap();
    // The broken one does not come back.
    s.swap("codex").await.unwrap();
    s.say("five").await;
    s.swap("claude").await.unwrap();
    s.say("six").await;
    assert_eq!(s.last_start().resume, state.session_id);
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn fresh_keeps_the_mode_the_model_and_the_rules_of_the_thread() {
    let mut s = shop_in(Some("bypassPermissions")).await;
    s.say("one").await;
    let rule = t::RuleAddedEvent {
        rule: "Bash(cargo test)".into(),
        ..Default::default()
    };
    s.log("thread.rule_added", rule.encode_to_vec()).await;
    let rules = s.state().await.session_rules;
    assert_eq!(rules.len(), 1);
    // The backend reports `claude-model`: only the choice is kept.
    s.fresh().await.unwrap();
    assert_eq!(s.state().await.model.as_deref(), Some("claude-model"));
    s.say("no choice").await;
    assert_eq!(s.last_start().model, None);
    let model = t::SetModelRequest {
        model: "opus".into(),
    };
    s.ask("set_model", model).await.unwrap();
    s.fresh().await.unwrap();
    s.say("two").await;
    let start = s.last_start();
    assert_eq!(start.mode.as_deref(), Some("bypassPermissions"));
    assert_eq!(start.model.as_deref(), Some("opus"));
    assert_eq!(s.state().await.session_rules, rules);
}

#[tokio::test]
async fn fresh_in_a_new_or_busy_thread() {
    let mut s = shop().await;
    s.fresh().await.unwrap();
    assert_eq!(
        s.notices().await.last().unwrap(),
        "This thread starts a new chat on claude."
    );
    s.say("hang:one").await;
    assert!(!s.last_sent().1, "there was nothing to bring");
    assert!(s.fresh().await.unwrap_err().contains("a turn is running"));
    s.finish(TurnStatus::Completed).await;
    s.fresh().await.unwrap();
}

#[tokio::test]
async fn fresh_while_a_swap_is_pending_gives_up_the_earlier_session_too() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    s.swap("claude").await.unwrap();
    s.fresh().await.unwrap();
    s.say("three").await;
    assert_eq!(s.last_start().resume, None);
    s.knows_all().await.unwrap();
    // Codex is where it was.
    s.swap("codex").await.unwrap();
    s.say("four").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("codex-2"));
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn an_unstarted_fork_moves_and_starts_afresh_with_the_parents_text() {
    for swaps in [true, false] {
        let mut s = shop().await;
        s.say("one").await;
        s.at = s.fork().await.unwrap();
        match swaps {
            true => assert!(s.swap("codex").await.unwrap()),
            false => s.fresh().await.unwrap(),
        }
        s.say("two").await;
        let start = s.last_start();
        assert_eq!((start.resume, start.fork), (None, false));
        let chat = s.current_chat().await;
        assert!(chat.contains("User: one\n"), "{chat}");
    }
}

#[tokio::test]
async fn a_lost_earlier_session_stays_given_up_after_a_restart() {
    for exits in [true, false] {
        let mut s = shop().await;
        s.say("one").await;
        s.swap("codex").await.unwrap();
        s.say("two").await;
        s.swap("claude").await.unwrap();
        s.lose("claude-1", exits);
        for n in 0..3 {
            s.say(&format!("again {n}")).await;
            s.restart().await;
        }
        assert!(!s.pending().await, "exits: {exits}");
        if let Err(e) = s.knows_all().await {
            panic!("exits: {exits}: {e}");
        }
        let told = s.notices().await;
        let given_up = "claude could not open its earlier chat. Your next message sends it the \
                        conversation so far.";
        assert_eq!(told.iter().filter(|n| *n == given_up).count(), 1);
    }
}

#[tokio::test]
async fn an_earlier_session_that_opens_is_kept_whatever_crashes_later() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    s.swap("claude").await.unwrap();
    for n in 0..3 {
        s.say(&format!("late:{n}")).await;
    }
    s.say("three").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_mode_changed_while_the_swap_is_pending_is_kept() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    let mode = t::ModeChangedEvent {
        mode: "plan".into(),
    };
    s.log("thread.mode_changed", mode.encode_to_vec()).await;
    s.say("crash:two").await;
    s.say("three").await;
    assert_eq!(s.last_start().mode.as_deref(), Some("plan"));
}

#[tokio::test]
async fn a_message_answered_within_another_turn_does_not_block_for_ever() {
    let mut s = shop().await;
    s.say("hang:one").await;
    s.steer("two").await;
    let live = s.chats.lock().unwrap().live.clone().unwrap();
    // The backend took both in one turn.
    live.queue.lock().unwrap().clear();
    s.finish(TurnStatus::Completed).await;
    s.settle().await;
    // Nobody can tell yet that no turn of its own comes.
    assert_eq!(s.refused("codex").await, "the thread is working");
    for _ in 0..1_000 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if s.swap("codex").await.is_ok() {
            // It was in a turn that completed, so the chat has it.
            assert!(s.state().await.earlier[0].lacks.is_empty());
            return;
        }
    }
    panic!("it blocks for ever");
}

#[tokio::test]
async fn a_turn_cut_by_a_dead_server_does_not_block_a_later_process_either() {
    let mut s = shop().await;
    s.say("hang:one").await;
    s.restart().await;
    s.say("refuse:two").await;
    assert!(s.swap("codex").await.unwrap());
    s.say("three").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_a_backend_never_got_is_handed_over_when_it_comes_back() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    s.say("crash:three").await;
    s.say("four").await;
    s.swap("claude").await.unwrap();
    s.swap("codex").await.unwrap();
    s.say("five").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_failed_start_never_gives_up_the_earlier_session() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("two").await;
    s.swap("claude").await.unwrap();
    // An expired login, an organisation it may not use, an unreadable
    // folder: the process ends, whichever it is.
    for n in 0..5 {
        s.say(&format!("crash:{n}")).await;
        s.restart().await;
    }
    s.say("three").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    assert!(!s.pending().await);
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_without_a_completed_turn_is_handed_over_on_the_way_back() {
    for bad in ["fail:", "stop:", "late:", "crash:", "refuse:"] {
        let mut s = shop().await;
        s.say("one").await;
        s.say(&format!("{bad}two")).await;
        s.say("three").await;
        s.swap("codex").await.unwrap();
        s.say("four").await;
        s.swap("claude").await.unwrap();
        s.say("five").await;
        let chat = s.chat("claude-1");
        let lead = led_before(&chat, "five");
        assert!(lead.contains(&format!("User: {bad}two\n")), "{bad}: {lead}");
        assert!(!lead.contains("User: one\n"), "{bad}: {lead}");
        s.knows_all().await.unwrap();
    }
}

#[tokio::test]
async fn a_message_refused_during_the_turn_that_settles_is_not_forgotten() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    s.say("hang:two").await;
    s.steer("refuse:three").await;
    s.finish(TurnStatus::Completed).await;
    s.settle().await;
    assert_eq!(s.on().await, ("codex".into(), false));
    s.swap("claude").await.unwrap();
    s.say("four").await;
    s.swap("codex").await.unwrap();
    s.say("five").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_that_failed_before_the_swap_settled_is_not_forgotten() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex").await.unwrap();
    // Both have the conversation. The second fails before the thread has
    // read that the first one settled the swap.
    s.say("hang:two").await;
    s.steer("fail:three").await;
    s.finish(TurnStatus::Completed).await;
    s.settle().await;
    assert!(!s.pending().await);
    s.swap("claude").await.unwrap();
    s.say("four").await;
    s.swap("codex").await.unwrap();
    s.say("five").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_process_that_does_not_end_keeps_the_thread_where_it_is() {
    let mut s = shop().await;
    s.say("one").await;
    s.chats.lock().unwrap().stuck = true;
    let why = "the old claude process has not ended yet; try again, or restart H7";
    for _ in 0..2 {
        assert!(s.refused("codex").await.contains(why));
        assert!(s.fresh().await.unwrap_err().contains(why));
    }
    // No other process beside it, also from an actor built anew.
    for _ in 0..2 {
        let e = s.send("two").await.unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("h7/thread_not_stopped", why)
        );
        s.restart().await;
    }
    let kinds: Vec<String> = s.entries().await.into_iter().map(|e| e.0).collect();
    assert!(!kinds.contains(&"thread.backend_swapped".to_owned()));
    assert_eq!(s.chats.lock().unwrap().starts.len(), 1);
    assert_eq!(s.spoken().await, ["one", "re[one]"], "no refused message");

    s.bury();
    assert!(s.swap("codex").await.unwrap());
    s.say("two").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn an_end_that_was_not_saved_refuses_the_first_move() {
    let mut s = shop().await;
    s.say("one").await;
    s.chats.lock().unwrap().unsaved = Some("no space".into());
    let why = s.refused("codex").await;
    assert!(why.contains("could not be saved"), "{why}");
    assert!(why.contains("no space"), "{why}");
    assert_eq!(s.on().await.0, "claude");
    // The person knows: the next one goes.
    assert!(s.swap("codex").await.unwrap());
    s.say("two").await;
    s.knows_all().await.unwrap();

    // And a message goes on in the same chat.
    let mut s = shop().await;
    s.say("one").await;
    s.chats.lock().unwrap().unsaved = Some("no space".into());
    s.refused("codex").await;
    s.say("two").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    assert!(s.swap("codex").await.unwrap());
}

#[tokio::test]
async fn an_end_that_was_not_saved_refuses_the_move_until_the_log_works() {
    let mut s = shop().await;
    s.say("one").await;
    s.chats.lock().unwrap().unsaved = Some("no space".into());
    s.full.store(true, Ordering::SeqCst);
    let why = "The end of this conversation could not be saved: no space.";
    for _ in 0..2 {
        assert!(s.refused("codex").await.contains("could not be saved"));
        assert_eq!(s.state().await.backend(), "claude");
        assert_eq!(
            s.send("two").await.unwrap_err().code,
            "h7/thread_not_stopped"
        );
    }
    s.full.store(false, Ordering::SeqCst);
    // It works again, and the thread names the gap.
    assert!(s.swap("codex").await.unwrap());
    assert!(
        s.notices()
            .await
            .iter()
            .any(|n| n.starts_with("The end of this conversation"))
    );
    s.say("two").await;
    s.knows_all().await.unwrap();

    // Only the end was lost: the first try says so, the second goes on.
    let mut s = shop().await;
    s.say("one").await;
    s.chats.lock().unwrap().unsaved = Some("no space".into());
    let refused = s.refused("codex").await;
    assert!(refused.contains("could not be saved: no space"));
    assert!(s.swap("codex").await.unwrap());
    assert!(s.notices().await.contains(&why.to_owned()));
}

#[tokio::test]
async fn a_full_disk_leaves_the_thread_where_it_is() {
    let mut s = shop().await;
    s.say("one").await;
    s.full.store(true, Ordering::SeqCst);
    let why = s.refused("codex").await;
    assert!(why.contains("could not be saved"), "{why}");
    s.full.store(false, Ordering::SeqCst);
    assert_eq!(s.on().await.0, "claude");
    s.restart().await;
    s.say("two").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    assert!(s.swap("codex").await.unwrap());
    s.say("three").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_message_goes_on_after_an_end_that_was_not_saved_and_the_gap_is_told() {
    let mut s = shop().await;
    s.say("one").await;
    s.chats.lock().unwrap().unsaved = Some("no space".into());
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Cool).await;
    s.say("two").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    let codes = s.rig.notices.codes();
    assert_eq!(codes, [h7_threads::codes::THREAD_COOL_FAILED]);
    let told = "The end of this conversation could not be saved: no space.";
    assert_eq!(s.notices().await, [told]);
}

/// What the version before `thread.handoff` logged of a message: the
/// session is named after it, and its turn ends with `status`.
async fn old_message(s: &Shop, text: &str, session: &str, status: t::TurnStatus) {
    let said = t::UserMessageEvent {
        text: text.into(),
        images: 0,
    };
    s.log("thread.user_message", said.encode_to_vec()).await;
    let started = t::SessionStartedEvent {
        session_id: session.into(),
        ..Default::default()
    };
    s.log("thread.session_started", started.encode_to_vec())
        .await;
    s.log("thread.turn_started", vec![]).await;
    let ended = t::TurnEndedEvent {
        status: status as i32,
        ..Default::default()
    };
    s.log("thread.turn_ended", ended.encode_to_vec()).await;
    let mut chats = s.chats.lock().unwrap();
    chats.texts.insert(session.into(), format!("one {text}"));
}

#[tokio::test]
async fn a_swap_in_an_older_log_goes_on() {
    use t::TurnStatus::{Completed, Failed};
    // The status of the turn the older version saw after the swap, and
    // whether the next message brings the conversation.
    for (turn, led) in [(None, true), (Some(Completed), false), (Some(Failed), true)] {
        let mut s = shop().await;
        s.say("one").await;
        s.restart().await;
        let swapped = t::BackendSwappedEvent {
            backend: "codex".into(),
            from: "claude".into(),
            ..Default::default()
        };
        s.log("thread.backend_swapped", swapped.encode_to_vec())
            .await;
        if let Some(status) = turn {
            old_message(&s, "two", "codex-99", status).await;
        }
        assert_eq!(s.on().await, ("codex".into(), led), "{turn:?}");
        s.say("three").await;
        assert_eq!(s.last_sent(), ("three".into(), led), "{turn:?}");
        let resume = (!led).then_some("codex-99");
        assert_eq!(s.last_start().resume.as_deref(), resume, "{turn:?}");
        s.swap("claude").await.unwrap();
        s.say("four").await;
        assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
        let chat = s.chat("claude-1");
        let lead = led_before(&chat, "four");
        assert!(lead.contains("User: three\n") && !lead.contains("User: one\n"));
    }
}

#[tokio::test]
async fn a_snapshot_of_an_older_version_loses_nothing() {
    // 1: before the handoff was logged. 2: before the accounts. 3: before
    // each message that a chat lacks was noted.
    for version in 1..=3 {
        old_snapshot(version).await;
    }
}

async fn old_snapshot(version: u8) {
    let mut s = shop().await;
    let model = t::SetModelRequest {
        model: "opus".into(),
    };
    s.ask("set_model", model).await.unwrap();
    s.say("one").await;
    s.say("crash:lost").await;
    s.say("two").await;
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Cool).await;
    s.restart().await;
    let snap = s.rig.store.latest_snapshot(&at).unwrap().unwrap();
    // As the older version wrote it, without the new fields.
    let bytes = snap.state.to_vec();
    let len = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
    let mut json: serde_json::Value = serde_json::from_slice(&bytes[5..5 + len]).unwrap();
    let first = ["carries", "waiting", "answering", "unheard"];
    let first = first.iter().filter(|_| version == 1);
    let second = ["asked_model", "last", "seen"];
    let second = second.iter().filter(|_| version <= 2);
    let third = ["handoff_lacks", "turn_over", "person"];
    for field in first.chain(second).chain(&third) {
        json.as_object_mut().unwrap().remove(*field).unwrap();
    }
    if version > 1 {
        json["unheard"] = 3.into();
    }
    let json = serde_json::to_vec(&json).unwrap();
    let mut frame = vec![version];
    frame.extend(u32::try_from(json.len()).unwrap().to_le_bytes());
    frame.extend(json);
    frame.extend(&bytes[5 + len..]);
    let head = h7_store::log::Appended {
        seq: snap.seq,
        hash: snap.hash,
    };
    s.rig.store.put_snapshot(&at, head, frame).await.unwrap();

    s.say("three").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    assert_eq!(s.last_start().model.as_deref(), Some("opus"), "{version}");
    s.swap("codex").await.unwrap();
    s.say("four").await;
    s.swap("claude").await.unwrap();
    s.say("five").await;
    s.knows_all().await.unwrap();
}

#[tokio::test]
async fn a_fork_whose_parent_cannot_be_read_does_not_move() {
    let mut s = shop().await;
    let (_, created) = s.entries().await.remove(0);
    let created = t::CreatedEvent {
        forked_from: Some("h7://you/laptop/thread/gone".into()),
        from_seq: Some(9),
        fork_session: Some("claude-0".into()),
        ..t::CreatedEvent::decode(created.as_slice()).unwrap()
    };
    s.at = a("h7://you/laptop/thread/2");
    s.log("thread.created", created.encode_to_vec()).await;
    let why = s.refused("codex").await;
    assert!(why.contains("cannot be read"), "{why}");
    assert_eq!(s.on().await.0, "claude");
}

#[derive(Clone, Debug)]
enum Step {
    Say(&'static str),
    /// To the running turn, not behind it.
    Steer(&'static str),
    Finish(TurnStatus),
    Swap(&'static str),
    Fork,
    Restart,
    Cool,
    /// The earlier session of this backend no longer opens.
    Lose(&'static str),
    /// The next stop cannot save the end of the conversation.
    Unsaved,
    Fresh,
    /// From now on processes outlive their stop, or end at last.
    Stick,
    Bury,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => Just(Step::Say("")),
        2 => Just(Step::Say("fail:")),
        2 => Just(Step::Say("stop:")),
        2 => Just(Step::Say("crash:")),
        2 => Just(Step::Say("late:")),
        4 => Just(Step::Say("hang:")),
        2 => Just(Step::Say("/status ")),
        2 => Just(Step::Say("/hold:")),
        1 => Just(Step::Say("refuse:")),
        2 => Just(Step::Steer("")),
        1 => Just(Step::Steer("fail:")),
        1 => Just(Step::Steer("crash:")),
        1 => Just(Step::Steer("refuse:")),
        1 => Just(Step::Steer("/status ")),
        5 => Just(Step::Finish(TurnStatus::Completed)),
        2 => Just(Step::Finish(TurnStatus::Failed)),
        1 => Just(Step::Finish(TurnStatus::Interrupted)),
        5 => Just(Step::Swap("codex")),
        5 => Just(Step::Swap("claude")),
        2 => Just(Step::Fork),
        3 => Just(Step::Restart),
        2 => Just(Step::Cool),
        1 => Just(Step::Lose("claude")),
        1 => Just(Step::Lose("codex")),
        1 => Just(Step::Unsaved),
        2 => Just(Step::Fresh),
        1 => Just(Step::Stick),
        2 => Just(Step::Bury),
    ]
}

/// Whenever the thread is settled, its session must know everything that
/// was said. `false`: it is settled on a session that is gone, as can
/// happen to a thread that was never swapped.
async fn check(s: &Shop) -> Result<bool, String> {
    let state = s.state().await;
    if state.bad_entries != 0 {
        return Err(format!("{} bad entries", state.bad_entries));
    }
    let Some(id) = state.session_id.filter(|_| !state.handoff) else {
        return Ok(true);
    };
    if s.chats.lock().unwrap().gone.contains(&id) {
        return Ok(false);
    }
    s.knows_all_but(&s.excused(&id)).await.map(|()| true)
}

/// Whether a refusal names what a stop left open.
fn still_open(why: &str) -> bool {
    why.contains("has not ended yet") || why.contains("could not be saved: no space")
}

async fn run(steps: Vec<Step>, gone_exits: bool, early: bool) -> Result<(), String> {
    let mut s = shop().await;
    {
        let mut chats = s.chats.lock().unwrap();
        (chats.gone_exits, chats.early) = (gone_exits, early);
    }
    // Every message the thread took.
    let mut taken = Vec::new();
    for (n, step) in steps.iter().enumerate() {
        match step {
            Step::Say(how) => {
                let text = format!("{how}m{n}!");
                if s.send(&text).await.is_ok() {
                    taken.push(text);
                }
                // Half of the time the thread has not read what came of it.
                if n % 2 == 1 {
                    s.settle().await;
                }
            }
            Step::Steer(how) => s.steer(&format!("{how}m{n}!")).await,
            Step::Finish(status) if s.hangs() => s.finish(*status).await,
            Step::Finish(_) => {}
            Step::Swap(to) => {
                s.settle().await;
                let was = s.on().await.0;
                let busy = s.hangs();
                let open = s.left_open();
                match s.swap(to).await {
                    Ok(swapped) if swapped == (was != *to) && !(swapped && busy) => {}
                    Err(e) if busy && e.message == "the thread is working" => {}
                    Err(e) if open && still_open(&e.message) => {}
                    got => return Err(format!("step {n}: {was} to {to}: {got:?}")),
                }
            }
            Step::Fork => {
                s.settle().await;
                if let Ok(fork) = s.fork().await {
                    s.before = s.spoken().await;
                    s.at = fork;
                    taken.clear();
                }
            }
            Step::Fresh => {
                s.settle().await;
                let (busy, open) = (s.hangs(), s.left_open());
                match s.fresh().await {
                    Ok(()) if !busy => {
                        let state = s.state().await;
                        if state.session_id.is_some() {
                            return Err(format!("step {n}: fresh kept its session"));
                        }
                    }
                    Err(e) if busy && e.contains("a turn is running") => {}
                    Err(e) if open && still_open(&e) => {}
                    got => return Err(format!("step {n}: fresh: {got:?}")),
                }
            }
            Step::Stick => s.chats.lock().unwrap().stuck = true,
            Step::Bury => s.bury(),
            Step::Unsaved => s.chats.lock().unwrap().unsaved = Some("no space".into()),
            Step::Restart => s.restart().await,
            Step::Cool => {
                let at = s.at.clone();
                s.rig.call(&at, ThreadMsg::Cool).await;
            }
            Step::Lose(backend) => {
                let state = s.state().await;
                if let Some(e) = state.earlier.iter().find(|e| e.backend == *backend) {
                    let mut chats = s.chats.lock().unwrap();
                    chats.gone.insert(e.session_id.clone());
                }
            }
        }
        if !check(&s).await.map_err(|e| format!("step {n}: {e}"))? {
            return Ok(());
        }
    }
    s.bury();
    // Whatever happened, plain messages settle it, once those that wait in
    // the queue had their turn.
    for n in 0..40 {
        while s.hangs() {
            s.finish(TurnStatus::Completed).await;
            s.settle().await;
        }
        if !check(&s).await? {
            return Ok(());
        }
        let state = s.state().await;
        if n > 0 && !state.handoff && state.queue.is_empty() {
            let spoken = s.spoken().await;
            return match taken.iter().find(|text| !spoken.contains(text)) {
                Some(text) => Err(format!("{text:?} is lost")),
                None => Ok(()),
            };
        }
        s.say(&format!("end{n}!")).await;
    }
    Err("the swap never settled".into())
}

proptest! {
    #![proptest_config(h7_test_support::prop::config(12))]

    #[test]
    fn a_settled_backend_knows_the_whole_conversation(
        steps in prop::collection::vec(step(), 1..18),
        gone_exits in any::<bool>(),
        early in any::<bool>(),
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let got = rt.block_on(run(steps, gone_exits, early));
        prop_assert_eq!(got, Ok(()));
    }
}

/// A step of a user with accounts. A number is one of [`Accounts::ids`].
#[derive(Clone, Debug)]
enum Trip {
    Say(&'static str),
    Finish(TurnStatus),
    /// `yes`: what it asks is accepted.
    Use {
        to: usize,
        fresh: bool,
        yes: bool,
    },
    /// By provider, as a plugin or a phone may.
    Swap(&'static str),
    /// The user takes back all that was agreed for this login.
    Forget(usize),
    /// An account's folder goes, or comes back.
    Unplug(usize),
    /// Somebody signs in again.
    SignIn(usize),
    /// Another person does, on an account or on Main: on the one the thread
    /// is on (`None`), or on this one.
    Another(Option<usize>),
    Fork,
    Restart,
    Cool,
    /// The earlier session of this login no longer opens.
    Lose(usize),
    Stick,
    Bury,
}

/// Mostly the first few logins, so that a thread comes back to them.
fn login() -> impl Strategy<Value = usize> {
    prop_oneof![3 => 0..4usize, 1 => 0..12usize]
}

fn trip() -> impl Strategy<Value = Trip> {
    let to = |fresh| {
        (login(), prop::bool::weighted(0.8)).prop_map(move |(to, yes)| Trip::Use { to, fresh, yes })
    };
    prop_oneof![
        8 => Just(Trip::Say("")),
        2 => Just(Trip::Say("fail:")),
        1 => Just(Trip::Say("crash:")),
        1 => Just(Trip::Say("late:")),
        3 => Just(Trip::Say("hang:")),
        1 => Just(Trip::Say("/status ")),
        1 => Just(Trip::Say("refuse:")),
        4 => Just(Trip::Finish(TurnStatus::Completed)),
        1 => Just(Trip::Finish(TurnStatus::Failed)),
        10 => to(false),
        2 => to(true),
        2 => Just(Trip::Swap("claude")),
        2 => Just(Trip::Swap("codex")),
        2 => login().prop_map(Trip::Forget),
        2 => (2..12usize).prop_map(Trip::Unplug),
        1 => (2..12usize).prop_map(Trip::SignIn),
        2 => prop::option::of(login()).prop_map(Trip::Another),
        2 => Just(Trip::Fork),
        2 => Just(Trip::Restart),
        1 => Just(Trip::Cool),
        1 => login().prop_map(Trip::Lose),
        1 => Just(Trip::Stick),
        2 => Just(Trip::Bury),
    ]
}

impl Accounts {
    /// The folder of an account, and where it is while it is unplugged.
    fn folder(&self, id: &str) -> (PathBuf, PathBuf) {
        let folder = self.file.read().unwrap().get(id).unwrap().folder.clone();
        let name = folder.file_name().unwrap().to_str().unwrap();
        (
            folder.clone(),
            folder.with_file_name(format!("{name}-away")),
        )
    }

    fn unplugged(&self, id: &str) -> bool {
        !is_main(id) && !self.folder(id).0.exists()
    }
}

/// The rules that hold after every step, whatever happened: a settled
/// session knows everything ([`check`]), a message went only to the login
/// that the log names, and no text to a login without the user's word. That
/// a session is opened only by the login that made it, and that a thread has
/// one process, the fakes assert at every start.
async fn check_trip(s: &Shop) -> Result<bool, String> {
    // A message that waited can go between the two reads. One that went
    // elsewhere stays wrong.
    let mut read = went_where_named(s).await;
    for _ in 0..20 {
        if read.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        read = went_where_named(s).await;
    }
    read?;
    check(s).await
}

async fn went_where_named(s: &Shop) -> Result<(), String> {
    let mut on = String::new();
    let mut named = Vec::new();
    for (kind, payload) in s.entries().await {
        let payload = payload.as_slice();
        match kind.as_str() {
            "thread.created" => on = t::CreatedEvent::decode(payload).unwrap().backend,
            "thread.backend_swapped" => {
                on = t::BackendSwappedEvent::decode(payload).unwrap().backend
            }
            "thread.user_message" => named.push(on.clone()),
            _ => {}
        }
    }
    {
        let chats = s.chats.lock().unwrap();
        if !chats.broke.is_empty() {
            return Err(format!("{:?}", chats.broke));
        }
        let sent = chats.sent.iter().map(|m| m.on.clone());
        let sent: Vec<String> = sent.skip(chats.sent.len() - named.len()).collect();
        if sent != named {
            return Err(format!(
                "the log names {named:?}, the messages went to {sent:?}"
            ));
        }
    }
    Ok(())
}

async fn travel(trips: Vec<Trip>, gone_exits: bool, early: bool) -> Result<(), String> {
    let mut s = shop_with(None, Some(accounts())).await;
    {
        let mut chats = s.chats.lock().unwrap();
        (chats.gone_exits, chats.early) = (gone_exits, early);
    }
    let ids = s.accounts.as_ref().unwrap().ids.clone();
    for (n, trip) in trips.iter().enumerate() {
        // What waits in the queue goes on by itself.
        if matches!(trip, Trip::Use { .. } | Trip::Swap(_) | Trip::Fork) {
            s.settle().await;
        }
        let was = s.state().await.backend().to_owned();
        // Why a move may be refused now.
        let (busy, open) = (s.hangs(), s.left_open());
        let stopped = |why: &str| {
            let works = why.contains("A turn is running") || why == "the thread is working";
            open && still_open(why) || busy && works
        };
        match trip {
            Trip::Say(how) if n % 2 == 0 => {
                let _ = s.send(&format!("{how}m{n}!")).await;
            }
            Trip::Say(how) => s.say(&format!("{how}m{n}!")).await,
            Trip::Finish(status) if busy => s.finish(*status).await,
            Trip::Finish(_) => {}
            Trip::Use { to, fresh, yes } => {
                let to = &ids[*to];
                let away = s.accounts.as_ref().unwrap().unplugged(to);
                let mut got = s.use_account(to, vec![], *fresh).await;
                if let Ok(reply) = &got
                    && !reply.needs_ok.is_empty()
                {
                    if reply.moved || s.state().await.backend() != was {
                        return Err(format!("step {n}: it moved and asked: {reply:?}"));
                    }
                    if !yes {
                        continue;
                    }
                    got = s.use_account(to, reply.needs_ok.clone(), *fresh).await;
                }
                let stays = was == *to && !fresh;
                match &got {
                    Ok(reply) if reply.needs_ok.is_empty() && reply.moved != stays && !away => {
                        if s.state().await.backend() != to {
                            return Err(format!("step {n}: it is not on {to}"));
                        }
                    }
                    Err(e) if away && e.code == "h7/account_missing" => {}
                    Err(e) if stopped(&e.message) => {}
                    got => return Err(format!("step {n}: {was} to {to}: {got:?}")),
                }
            }
            Trip::Swap(to) => match s.swap(to).await {
                Ok(_) => {
                    let state = s.state().await;
                    if state.backend().split('.').next() != Some(to) {
                        return Err(format!("step {n}: it is not on {to}"));
                    }
                }
                Err(e) if e.code == "h7/thread_account_needs_ok" => {}
                Err(e) if e.code == "h7/account_missing" => {}
                Err(e) if stopped(&e.message) => {}
                got => return Err(format!("step {n}: {was} to {to}: {got:?}")),
            },
            Trip::Forget(i) => {
                let file = &s.accounts.as_ref().unwrap().file;
                let forget = file.update(|a| {
                    for other in &ids {
                        a.disagree(other, &ids[*i]);
                        a.disagree(&ids[*i], other);
                    }
                    Ok(())
                });
                forget.unwrap();
            }
            Trip::Unplug(i) => {
                let accounts = s.accounts.as_ref().unwrap();
                let (folder, away) = accounts.folder(&ids[*i]);
                match folder.exists() {
                    true => std::fs::rename(folder, away).unwrap(),
                    false => std::fs::rename(away, folder).unwrap(),
                }
            }
            Trip::SignIn(i) => {
                let file = &s.accounts.as_ref().unwrap().file;
                let count = file.update(|a| a.begin_login(&ids[*i])).unwrap();
                file.update(|a| a.end_login(&ids[*i], count)).unwrap();
            }
            Trip::Another(i) => {
                let file = &s.accounts.as_ref().unwrap().file;
                let id = i.map_or(&was, |i| &ids[i]);
                let another = file.update(|a| {
                    if !is_main(id) {
                        let count = a.begin_login(id)?;
                        a.end_login(id, count)?;
                    }
                    a.forget_agreed(id);
                    Ok(())
                });
                another.unwrap();
            }
            Trip::Fork => {
                if let Ok(bytes) = s.ask("fork", t::ForkRequest::default()).await {
                    let reply = t::ForkReply::decode(bytes.as_slice()).unwrap();
                    s.before = s.spoken().await;
                    s.at = reply.thread.parse().unwrap();
                    if s.state().await.backend() != was {
                        return Err(format!("step {n}: the fork is not on {was}"));
                    }
                }
            }
            Trip::Restart => s.restart().await,
            Trip::Cool => {
                let at = s.at.clone();
                s.rig.call(&at, ThreadMsg::Cool).await;
            }
            Trip::Lose(i) => {
                let state = s.state().await;
                if let Some(e) = state.earlier.iter().find(|e| e.backend == ids[*i]) {
                    s.chats.lock().unwrap().gone.insert(e.session_id.clone());
                }
            }
            Trip::Stick => s.chats.lock().unwrap().stuck = true,
            Trip::Bury => s.bury(),
        }
        if !check_trip(&s).await.map_err(|e| format!("step {n}: {e}"))? {
            return Ok(());
        }
    }
    // With every folder back and the user's word, plain messages settle it,
    // once those that wait in the queue had their turn.
    s.bury();
    let accounts = s.accounts.as_ref().unwrap();
    for id in ids.iter().filter(|id| accounts.unplugged(id)) {
        let (folder, away) = accounts.folder(id);
        std::fs::rename(away, folder).unwrap();
    }
    while s.hangs() {
        s.finish(TurnStatus::Completed).await;
        s.settle().await;
    }
    let on = s.state().await.backend().to_owned();
    let asked = s.use_account(&on, vec![], false).await.unwrap().needs_ok;
    let reply = s.use_account(&on, asked, false).await.unwrap();
    if reply.moved || !reply.needs_ok.is_empty() {
        return Err(format!("the word was not taken: {reply:?}"));
    }
    for n in 0..40 {
        while s.hangs() {
            s.finish(TurnStatus::Completed).await;
            s.settle().await;
        }
        let state = s.state().await;
        let done = n > 0 && !state.handoff && state.queue.is_empty();
        if !check_trip(&s).await? || done {
            return Ok(());
        }
        s.say(&format!("end{n}!")).await;
    }
    Err("the move never settled".into())
}

proptest! {
    #![proptest_config(h7_test_support::prop::config(12))]

    #[test]
    fn a_thread_goes_only_where_the_user_said(
        trips in prop::collection::vec(trip(), 1..24),
        gone_exits in any::<bool>(),
        early in any::<bool>(),
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let got = rt.block_on(travel(trips, gone_exits, early));
        prop_assert_eq!(got, Ok(()));
    }
}

/// Another person signs in on the login of a fork that was not used yet.
#[tokio::test]
async fn a_fork_of_a_login_that_became_somebody_elses_settles() {
    let trips = vec![
        Trip::Say(""),
        Trip::Fork,
        Trip::Another(None),
        Trip::Say("hang:"),
    ];
    assert_eq!(travel(trips, false, false).await, Ok(()));
}

/// Back in its earlier chat, which missed nothing: no text goes there, so an
/// agreement that was taken back meanwhile is not asked for.
#[tokio::test]
async fn a_login_that_missed_nothing_goes_on_without_the_old_agreement() {
    let go = |to, yes| Trip::Use {
        to,
        fresh: false,
        yes,
    };
    let trips = vec![
        go(3, false),
        Trip::Say(""),
        go(1, true),
        Trip::Say(""),
        Trip::Forget(1),
        go(0, true),
        Trip::Swap("codex"),
    ];
    assert_eq!(travel(trips, false, false).await, Ok(()));
}

// ---- many accounts ----

/// Moves to `to`, saying yes to whatever is asked. What was asked.
async fn go(s: &mut Shop, to: &str) -> Vec<String> {
    let first = s.use_account(to, vec![], false).await.unwrap();
    if first.needs_ok.is_empty() {
        assert!(first.moved, "to {to}");
        return vec![];
    }
    assert!(!first.moved);
    let again = s
        .use_account(to, first.needs_ok.clone(), false)
        .await
        .unwrap();
    assert!(again.moved && again.needs_ok.is_empty(), "{again:?}");
    first.needs_ok
}

/// The settled chat has each message and each answer once, in order.
async fn exact(s: &Shop, why: &str) {
    let state = s.state().await;
    assert!(!state.handoff, "{why}: not settled");
    let id = state.session_id.unwrap();
    assert!(
        id.starts_with(&format!("{}-", state.created.unwrap().backend)),
        "{why}: {id}"
    );
    let chat = s.chat(&id);
    let mut at = 0;
    for said in s.spoken().await {
        let n = chat.matches(&said).count();
        let want = if said.starts_with("re[") { 1 } else { 2 };
        assert_eq!(n, want, "{why}: {id} has {said:?} {n} times:\n{chat}");
        let found = chat[at..].find(&said);
        at += found.unwrap_or_else(|| panic!("{why}: {said:?} is out of order"));
    }
    assert!(s.chats.lock().unwrap().broke.is_empty());
}

fn orders(all: &[usize]) -> Vec<Vec<usize>> {
    if all.is_empty() {
        return vec![vec![]];
    }
    let mut out = Vec::new();
    for (i, x) in all.iter().enumerate() {
        let mut rest = all.to_vec();
        rest.remove(i);
        for mut o in orders(&rest) {
            o.insert(0, *x);
            out.push(o);
        }
    }
    out
}

fn five() -> (Accounts, Vec<String>) {
    let names = ["Work", "Work 2", "work-2", "Worк"].map(str::to_owned);
    let acc = accounts_called(&names);
    let ids = acc
        .ids
        .iter()
        .filter(|i| i.starts_with("claude"))
        .cloned()
        .collect();
    (acc, ids)
}

/// Main and four accounts, then back through them in each of the orders.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_five_accounts_there_and_back_in_every_order() {
    for some in orders(&[0, 1, 2, 3, 4]).chunks(20) {
        let (acc, ids) = five();
        assert_eq!(ids.len(), 5);
        let mut s = shop_with(None, Some(acc)).await;
        s.say("m000!").await;
        for (i, id) in ids.iter().enumerate().skip(1) {
            let asked = go(&mut s, id).await;
            assert_eq!(asked.len(), i, "each source is asked about: {asked:?}");
            s.say(&format!("m00{i}!")).await;
            exact(&s, id).await;
        }
        let mut n = 100;
        for order in some {
            for &i in order {
                if s.on().await.0 != ids[i] {
                    go(&mut s, &ids[i]).await;
                }
                s.say(&format!("m{n}!")).await;
                n += 1;
                exact(&s, &format!("{order:?} at {i}")).await;
            }
        }
        assert_eq!(s.chats.lock().unwrap().texts.len(), 5, "one chat each");
    }
}

/// As above, with failed turns, moves without a word, restarts and cools.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_five_accounts_with_silent_visits_and_restarts() {
    let mut x: u64 = 7;
    let mut rnd = move |n: u64| {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 33) % n
    };
    for _ in 0..4 {
        let (acc, ids) = five();
        let mut s = shop_with(None, Some(acc)).await;
        for n in 100..160 {
            let to = &ids[rnd(5) as usize];
            if s.on().await.0 != *to {
                go(&mut s, to).await;
            }
            match rnd(6) {
                0 => continue,
                1 => s.restart().await,
                2 => {
                    let at = s.at.clone();
                    s.rig.call(&at, ThreadMsg::Cool).await;
                }
                _ => {}
            }
            s.say(&format!("m{n}!")).await;
            exact(&s, &format!("step {n}")).await;
        }
        assert!(s.chats.lock().unwrap().texts.len() <= 5);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_fifty_accounts() {
    let names: Vec<String> = (0..50).map(|n| format!("Client {n}")).collect();
    let acc = accounts_called(&names);
    let ids: Vec<String> = acc
        .ids
        .iter()
        .filter(|i| i.starts_with("claude"))
        .cloned()
        .collect();
    assert_eq!(ids.len(), 51);
    let mut s = shop_with(None, Some(acc)).await;
    s.say("m100!").await;
    let t0 = std::time::Instant::now();
    for (i, id) in ids.iter().enumerate().skip(1) {
        assert_eq!(go(&mut s, id).await.len(), i);
        s.say(&format!("m{}!", 100 + i)).await;
        exact(&s, id).await;
    }
    eprintln!("50 there: {:?}", t0.elapsed());
    let t0 = std::time::Instant::now();
    for (i, id) in ids.iter().rev().skip(1).enumerate() {
        go(&mut s, id).await;
        s.say(&format!("m{}!", 200 + i)).await;
        exact(&s, id).await;
    }
    eprintln!("50 back: {:?}", t0.elapsed());
    s.restart().await;
    let t0 = std::time::Instant::now();
    go(&mut s, &ids[25]).await;
    s.say("m900!").await;
    exact(&s, "after a restart").await;
    eprintln!("one after a restart: {:?}", t0.elapsed());
    assert_eq!(s.chats.lock().unwrap().texts.len(), 51);
    let file = &s.accounts.as_ref().unwrap().file;
    eprintln!(
        "file {} bytes",
        std::fs::metadata(file.path()).unwrap().len()
    );
    let t0 = std::time::Instant::now();
    for _ in 0..20 {
        file.read().unwrap();
    }
    eprintln!("read {:?}", t0.elapsed() / 20);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_one_removed_in_the_middle() {
    let (acc, ids) = five();
    let mut s = shop_with(None, Some(acc)).await;
    s.say("m100!").await;
    for (i, id) in ids.iter().enumerate().skip(1) {
        go(&mut s, id).await;
        s.say(&format!("m10{i}!")).await;
    }
    let file = s.accounts.as_ref().unwrap().file.clone();
    file.update(|a| a.remove(&ids[2])).unwrap();
    // The thread is on the last one and goes on.
    s.say("m110!").await;
    exact(&s, "on E").await;
    let e = s.use_account(&ids[2], vec![], false).await.unwrap_err();
    eprintln!("to the removed one: {} {} / {}", e.code, e.message, e.next);
    assert_eq!(s.on().await.0, ids[4]);
    for (n, i) in (120..).zip([3, 1, 0, 4, 3, 1, 0]) {
        let asked = go(&mut s, &ids[i]).await;
        eprintln!("to {i}: asked {asked:?}");
        s.say(&format!("m{n}!")).await;
        exact(&s, &format!("{i} after the removal")).await;
    }
    // One of the same name is another account: a new chat with everything.
    let new = NewAccount {
        backend: "claude",
        name: "Work 2",
        folder: None,
        main: None,
        around: Around::default(),
    };
    let id = file.add(&new).unwrap().id.to_string();
    let count = file.update(|a| a.begin_login(&id)).unwrap();
    file.update(|a| a.end_login(&id, count)).unwrap();
    let asked = go(&mut s, &id).await;
    assert_eq!(asked.len(), 5, "{asked:?}");
    assert!(s.last_start().resume.is_some());
    s.say("m200!").await;
    exact(&s, "the new one").await;
    assert_eq!(s.last_start().resume, None);
}

/// The thread is on the one that is removed, with a move still pending.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_removed_while_the_thread_is_on_it() {
    for pending in [false, true] {
        let (acc, ids) = five();
        let mut s = shop_with(None, Some(acc)).await;
        s.say("m100!").await;
        go(&mut s, &ids[1]).await;
        s.say("m101!").await;
        go(&mut s, &ids[2]).await;
        if !pending {
            s.say("m102!").await;
        }
        let file = s.accounts.as_ref().unwrap().file.clone();
        file.update(|a| a.remove(&ids[2])).unwrap();
        let sent = s.chats.lock().unwrap().sent.len();
        let e = s.send("m103!").await.unwrap_err();
        eprintln!("{} / {}", e.message, e.next);
        assert_eq!(s.chats.lock().unwrap().sent.len(), sent);
        go(&mut s, &ids[3]).await;
        s.say("m104!").await;
        exact(&s, "D").await;
        go(&mut s, &ids[1]).await;
        s.say("m105!").await;
        exact(&s, "B").await;
        go(&mut s, &ids[0]).await;
        s.say("m106!").await;
        exact(&s, "A").await;
    }
}

/// Escape once, long ago; then away and back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_an_interrupted_turn_only_that_message_is_sent_again() {
    let (acc, ids) = five();
    let mut s = shop_with(None, Some(acc)).await;
    s.say("m100!").await;
    s.say("stop:m101!").await;
    for n in 102..110 {
        s.say(&format!("m{n}!")).await;
    }
    go(&mut s, &ids[1]).await;
    s.say("m200!").await;
    go(&mut s, &ids[0]).await;
    s.say("m300!").await;
    let chat = s.current_chat().await;
    let twice: Vec<_> = (102..110)
        .filter(|n| chat.matches(&format!("re[m{n}!]")).count() > 1)
        .collect();
    assert_eq!(
        twice,
        Vec::<i32>::new(),
        "answered on Main, and sent to Main again"
    );
    let lead = led_before(&chat, "m300!");
    assert!(lead.contains("User: stop:m101!\n") && lead.contains("User: m200!\n"));
}

/// As before, but nothing was said elsewhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_visit_names_the_interrupted_message_and_calls_nothing_missed() {
    let (acc, ids) = five();
    let mut s = shop_with(None, Some(acc)).await;
    s.say("m100!").await;
    s.say("stop:m101!").await;
    s.say("m102!").await;
    go(&mut s, &ids[1]).await;
    go(&mut s, &ids[0]).await;
    let notice = s.notices().await.pop().unwrap();
    assert!(notice.contains("missed nothing since"), "{notice}");
    assert!(notice.contains("1 earlier message again"), "{notice}");
}

/// Two windows send the thread to two accounts at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_a_longer_list_asks_again() {
    let (acc, ids) = five();
    let mut s = shop_with(None, Some(acc)).await;
    s.say("m100!").await;
    let first = s
        .use_account(&ids[4], vec![], false)
        .await
        .unwrap()
        .needs_ok;
    assert_eq!(first, [ids[0].clone()]);
    go(&mut s, &ids[1]).await;
    s.say("m101!").await;
    let again = s.use_account(&ids[4], first, false).await.unwrap();
    assert!(!again.moved);
    assert_eq!(again.needs_ok.len(), 2);
}

/// Many missed messages of a usual size: what is cut is named.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_a_long_absence_is_cut_and_said() {
    let (acc, ids) = five();
    let mut s = shop_with(None, Some(acc)).await;
    s.say("m100!").await;
    for (i, id) in ids.iter().enumerate().skip(1) {
        go(&mut s, id).await;
        for k in 0..5 {
            s.say(&format!("m{i}{k}!{}", "x".repeat(4000))).await;
        }
    }
    go(&mut s, &ids[0]).await;
    let notice = s.notices().await.pop().unwrap();
    eprintln!("{notice}");
    assert!(notice.contains("Left out: "), "{notice}");
    s.say("m900!").await;
    let chat = s.current_chat().await;
    assert!(chat.contains("turns left out]"));
    assert!(chat.contains("m44!"));
}

/// `thread.model_changed` as a version before the accounts wrote it when the
/// user set a model: it does not say who asked.
#[tokio::test]
async fn a_model_set_before_the_upgrade_still_starts_the_next_process() {
    let mut s = shop().await;
    s.say("one").await;
    s.restart().await;
    let set = t::ModelChangedEvent {
        model: "opus".into(),
        asked: None,
    };
    s.log("thread.model_changed", set.encode_to_vec()).await;
    s.say("two").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-1"));
    assert_eq!(s.last_start().model.as_deref(), Some("opus"));
}

/// The 0.5 import writes messages and answers without turns, then the chat.
#[tokio::test]
async fn an_imported_conversation_is_not_sent_again_after_a_round_trip() {
    let mut s = shop().await;
    for n in 0..5 {
        let said = t::UserMessageEvent {
            text: format!("imported {n}."),
            images: 0,
        };
        s.log("thread.user_message", said.encode_to_vec()).await;
        let text = format!("answer {n}.");
        s.log("thread.text", t::TextEvent { text }.encode_to_vec())
            .await;
    }
    let started = t::SessionStartedEvent {
        session_id: "claude-99".into(),
        ..Default::default()
    };
    s.log("thread.session_started", started.encode_to_vec())
        .await;
    let known: String = (0..5)
        .map(|n| format!("imported {n}. answer {n}. "))
        .collect();
    (s.chats.lock().unwrap().texts).insert("claude-99".into(), known);
    s.restart().await;
    s.say("two").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-99"));
    s.swap("codex").await.unwrap();
    s.say("three").await;
    s.swap("claude").await.unwrap();
    s.say("four").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-99"));
    let chat = s.chat("claude-99");
    let lead = led_before(&chat, "four");
    assert!(lead.contains("User: three\n"), "{lead}");
    assert!(!lead.contains("imported 0."), "it has that already: {lead}");
}

#[path = "swap_moments.rs"]
mod swap_moments;

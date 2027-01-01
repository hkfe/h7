#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Routes spec 7.2: the first message after a move to another native
//! session carries the history as a seed. A delta when the target goes on
//! in its earlier session and what it missed fits; else a new session and
//! the full history. `seed_sent` is logged just before the message, and
//! `Thread.history_tokens` says how big a full seed would be.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_backend_contract::{BackendManifest, Image};
use h7_backend_runtime::handoff::{HISTORY_CLOSE, HISTORY_OPEN, without_frame};
use h7_backend_runtime::mirror::MirrorState;
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{BoxFuture, EngineError, Input, RunEnd, SessionEvent, SessionStart};
use h7_kernel::store::{ActorStore, NewEntry};
use h7_kernel::{Address, Hash, LogEntry, MsgId};
use h7_services_api::pb;
use h7_services_api::pb::thread as t;
use h7_statetree::Value;
use h7_statetree::derive::{Deriver, Tx};
use h7_statetree::traits::TreeRead;
use h7_threads::ThreadError;
use h7_threads::derive::ThreadDeriver;
use h7_threads::facts::SchemaFacts;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::route::{Route, RouteFollower};
use h7_threads::seed;
use h7_threads::session::{HeatRequest, HotSession, SessionHost};
use h7_threads::signals::TierEvent;
use prost::Message;
use tokio::sync::mpsc;

use crate::settings::{call, created_on, state, turn};
use crate::support::{self, Rig, a, rig_with};

/// What the two backends, `claude` and `codex`, hold and were sent.
#[derive(Default)]
struct Backends {
    /// Sessions that no longer open: a resume of one starts a new one.
    gone: BTreeSet<String>,
    /// A start says on the tap which session opened, and whether it is
    /// the one asked for (Codex), not with its first reply (Claude).
    early: bool,
    next: u32,
    starts: Vec<SessionStart>,
    /// Each message as it reached its backend: its text and how many
    /// images came with it.
    sent: Vec<(String, usize)>,
}

/// `claude` and `codex`, with `[seed]` values; `codex` lists the models
/// `see` (takes images) and `blind` (does not).
#[derive(Clone)]
struct Host {
    store: Arc<dyn ActorStore>,
    backends: Arc<Mutex<Backends>>,
}

impl SessionHost for Host {
    fn manifest(&self, backend: &str) -> Option<BackendManifest> {
        let model = |id: &str, images: bool| {
            format!(
                "[[models]]\nid = \"{id}\"\nname = \"{id}\"\ncontext = 200000\n\
                 max_output = 1000\nimages = {images}\n\n"
            )
        };
        let models = match backend {
            "claude" => String::new(),
            "codex" => model("see", true) + &model("blind", false),
            _ => return None,
        };
        let text = format!(
            "[backend]\nid = \"{backend}\"\nname = \"{backend}\"\nkind = \"cli\"\n\
             protocol = \"fake-json\"\n\n[capabilities]\nresume = true\n\n\
             [seed]\nreserve_tokens = 1000\n\n{models}"
        );
        Some(BackendManifest::parse(&text).unwrap())
    }

    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>> {
        let me = self.clone();
        Box::pin(async move {
            let (id, early) = {
                let mut b = me.backends.lock().unwrap();
                b.starts.push(req.start.clone());
                let resumed = req.start.resume.clone();
                let id = match resumed.filter(|id| !b.gone.contains(id)) {
                    Some(id) => id,
                    None => {
                        b.next += 1;
                        format!("{}-{}", req.start.backend, b.next)
                    }
                };
                (id, b.early)
            };
            let session = Session {
                store: me.store.clone(),
                backends: me.backends.clone(),
                thread: req.thread,
                start: req.start,
                id,
                named: AtomicBool::new(false),
                tap: req.tap,
            };
            if early {
                session.started().await;
            }
            Ok(Box::new(session) as Box<dyn HotSession>)
        })
    }
}

struct Session {
    store: Arc<dyn ActorStore>,
    backends: Arc<Mutex<Backends>>,
    thread: Address,
    start: SessionStart,
    id: String,
    /// It logged `session_started`.
    named: AtomicBool,
    tap: mpsc::Sender<SessionEvent>,
}

impl Session {
    async fn log(&self, kind: &str, payload: impl Message) {
        let e = NewEntry::new(
            self.thread.clone(),
            kind,
            Bytes::from(payload.encode_to_vec()),
        );
        self.store.append(&self.thread, &e).await.unwrap();
    }

    async fn name(&self) {
        if self.named.swap(true, Ordering::SeqCst) {
            return;
        }
        let ev = t::SessionStartedEvent {
            session_id: self.id.clone(),
            ..Default::default()
        };
        self.log("thread.session_started", ev).await;
    }

    /// As the real session: `Started` goes to the tap first, and the log
    /// has `session_started` only later (here with the first message).
    async fn started(&self) {
        let resumed = (self.start.resume.as_ref()).map(|asked| *asked == self.id);
        self.emit(h7_backend_contract::EventBody::Started {
            session_id: self.id.clone(),
            model: String::new(),
            cwd: String::new(),
            mode: String::new(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
            resumed,
        })
        .await;
    }

    async fn emit(&self, body: h7_backend_contract::EventBody) {
        let e = h7_backend_contract::BackendEvent { agent: None, body };
        let _ = self.tap.send(SessionEvent::Backend(e)).await;
    }

    /// As the real session: the log has what the person wrote, without
    /// the seed. Every message is answered.
    async fn user(&self, text: String, images: usize) {
        self.backends
            .lock()
            .unwrap()
            .sent
            .push((text.clone(), images));
        let said = without_frame(&text).to_owned();
        let ev = t::UserMessageEvent {
            text: said.clone(),
            images: u32::try_from(images).unwrap(),
        };
        self.log("thread.user_message", ev).await;
        self.name().await;
        self.log("thread.turn_started", t::TurnStartedEvent::default())
            .await;
        self.emit(support::fake_turn_started()).await;
        let answer = t::TextEvent {
            text: format!("re[{said}]"),
            origin: None,
        };
        self.log("thread.text", answer).await;
        let ended = t::TurnEndedEvent {
            status: t::TurnStatus::Completed as i32,
            ..Default::default()
        };
        self.log("thread.turn_ended", ended).await;
        self.emit(support::fake_turn_ended()).await;
    }
}

impl HotSession for Session {
    fn pid(&self) -> Option<u32> {
        None
    }

    fn send(&self, input: Input, _cause: Option<MsgId>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            if let Input::User { text, images } = input {
                self.user(text, images.len()).await;
            }
            Ok(())
        })
    }

    fn stop(
        self: Box<Self>,
        _grace: Duration,
    ) -> BoxFuture<'static, Result<WarmState, ThreadError>> {
        let end = RunEnd {
            session_id: Some(self.id.clone()),
            ..RunEnd::default()
        };
        let warm = WarmState::new(self.start.clone(), end, MirrorState::default(), 1);
        Box::pin(async move { Ok(warm) })
    }
}

/// A catalog that lists `claude` with one model of `window` tokens.
struct Small(u32);

impl RouteFollower for Small {
    fn follow(&self, _: &Address, _: &Route, _: Option<String>, _: Option<String>) {}

    fn catalog(&self) -> BoxFuture<'_, seed::Catalog> {
        let model = pb::catalog::ModelEntry {
            id: "small".into(),
            label: "Small".into(),
            default: true,
            context_window: Some(self.0),
            ..Default::default()
        };
        let claude = pb::catalog::ProviderSetEvent {
            id: "claude".into(),
            label: "Claude".into(),
            enabled: true,
            models: vec![model],
            ..Default::default()
        };
        Box::pin(async move {
            seed::Catalog {
                providers: vec![claude],
                fill: None,
            }
        })
    }
}

struct Shop {
    rig: Rig,
    at: Address,
    backends: Arc<Mutex<Backends>>,
}

async fn shop_with(follower: Option<Arc<dyn RouteFollower>>) -> Shop {
    let backends = Arc::new(Mutex::new(Backends::default()));
    let held = backends.clone();
    let mut rig = rig_with(move |mut d| {
        d.host = Arc::new(Host {
            store: Arc::new(d.store.logs().clone()),
            backends: held,
        });
        match follower {
            Some(f) => d.with_follower(f),
            None => d,
        }
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    created_on(&mut rig, &at, "claude").await;
    Shop { rig, at, backends }
}

async fn shop() -> Shop {
    shop_with(None).await
}

impl Shop {
    async fn say(&mut self, text: &str) {
        let at = self.at.clone();
        turn(&mut self.rig, &at, text).await;
    }

    /// Sends `text` with one image, and waits for its turn to end.
    async fn say_with_image(&mut self, text: &str) {
        let ended = |r: &Rig| {
            let tiers = r.tiers.0.lock().unwrap();
            let idle = |e: &&TierEvent| matches!(e, TierEvent::Busy { busy: false, .. });
            tiers.iter().filter(idle).count()
        };
        let before = ended(&self.rig);
        let say = ThreadMsg::Say(Say {
            text: text.into(),
            images: vec![Image {
                media_type: "image/png".into(),
                data: "aW1hZ2U=".into(),
            }],
        });
        let at = self.at.clone();
        assert_eq!(self.rig.call(&at, say).await, ThreadReply::Accepted);
        let r = &self.rig;
        r.until("the turn to end", || ended(r) > before).await;
    }

    async fn swap(&mut self, backend: &str, model: Option<&str>) {
        let args = t::SwapBackendRequest {
            backend: backend.into(),
            model: model.map(str::to_owned),
        };
        let at = self.at.clone();
        let body = self
            .rig
            .call_body(&at, call("swap_backend", args.encode_to_vec()))
            .await;
        let reply = pb::common::Reply::decode(body.as_wire().unwrap().as_ref()).unwrap();
        let Some(pb::common::reply::Result::Ok(bytes)) = reply.result else {
            panic!("swap_backend failed: {reply:?}");
        };
        assert!(
            t::SwapBackendReply::decode(bytes.as_slice())
                .unwrap()
                .swapped
        );
    }

    fn last_start(&self) -> SessionStart {
        self.backends
            .lock()
            .unwrap()
            .starts
            .last()
            .cloned()
            .unwrap()
    }

    fn last_sent(&self) -> (String, usize) {
        self.backends.lock().unwrap().sent.last().cloned().unwrap()
    }

    async fn entries(&self) -> Vec<(String, Vec<u8>)> {
        let got = self
            .rig
            .store
            .logs()
            .catch_up(&self.at, 0, h7_kernel::genesis_hash(&self.at), 10_000)
            .await
            .unwrap();
        let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
            panic!("entries")
        };
        entries
            .into_iter()
            .map(|e| (e.entry.kind, e.entry.payload.to_vec()))
            .collect()
    }

    /// The `seed_sent` entries, oldest first.
    async fn seeds(&self) -> Vec<t::SeedSentEvent> {
        (self.entries().await.into_iter())
            .filter(|(k, _)| k == "thread.seed_sent")
            .map(|(_, p)| t::SeedSentEvent::decode(p.as_slice()).unwrap())
            .collect()
    }

    async fn session(&self) -> String {
        let s = state(&self.rig, &self.at).await;
        s.session_id().unwrap().to_owned()
    }
}

/// The seed in front of a message, without the message.
fn seed_of(sent: &str) -> &str {
    assert!(sent.starts_with(HISTORY_OPEN), "no seed: {sent}");
    sent.split_once(HISTORY_CLOSE).unwrap().0
}

#[tokio::test]
async fn back_in_a_session_that_resumes_a_delta_goes() {
    let mut s = shop().await;
    s.say("one").await;
    let claude = s.session().await;
    s.swap("codex", None).await;
    s.say("two").await;
    s.swap("claude", None).await;
    s.say("three").await;
    assert_eq!(s.last_start().resume, Some(claude));
    let (sent, _) = s.last_sent();
    let lead = seed_of(&sent);
    assert!(lead.contains(seed::frame::DELTA_INTRO), "{lead}");
    assert!(lead.contains("User: two\nAgent: re[two]"), "{lead}");
    assert!(!lead.contains("User: one"), "it had that: {lead}");
    assert!(sent.ends_with("\n\nthree"), "{sent}");
    let kind = s.seeds().await.last().unwrap().kind;
    assert_eq!(kind, t::SeedKind::Delta as i32);
}

#[tokio::test]
async fn a_resume_that_does_not_open_gets_the_full_history() {
    let mut s = shop().await;
    s.backends.lock().unwrap().early = true;
    s.say("one").await;
    let claude = s.session().await;
    s.swap("codex", None).await;
    s.say("two").await;
    s.swap("claude", None).await;
    s.backends.lock().unwrap().gone.insert(claude.clone());
    s.say("three").await;
    // It asked for the earlier session, and the seed is built after the
    // start said on the tap that it did not open: the log does not say so
    // yet.
    assert_eq!(s.last_start().resume, Some(claude.clone()));
    assert_ne!(s.session().await, claude);
    let (sent, _) = s.last_sent();
    let lead = seed_of(&sent);
    assert!(lead.contains(seed::frame::FULL_INTRO), "{lead}");
    assert!(lead.contains("User: one\nAgent: re[one]"), "{lead}");
    assert!(lead.contains("User: two\nAgent: re[two]"), "{lead}");
    let kind = s.seeds().await.last().unwrap().kind;
    assert_eq!(kind, t::SeedKind::Full as i32);
}

#[tokio::test]
async fn a_backend_with_no_session_gets_the_full_history() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex", None).await;
    s.say("two").await;
    let start = s.last_start();
    assert_eq!((start.backend.as_str(), start.resume), ("codex", None));
    let (sent, _) = s.last_sent();
    let lead = seed_of(&sent);
    assert!(lead.contains(seed::frame::FULL_INTRO), "{lead}");
    assert!(lead.contains("User: one\nAgent: re[one]"), "{lead}");
    let sent = s.seeds().await.pop().unwrap();
    assert_eq!(sent.kind, t::SeedKind::Full as i32);
    assert_eq!(sent.route.unwrap().backend, "codex");
    assert_eq!(sent.turns_sent, 1);
}

#[tokio::test]
async fn a_delta_that_does_not_fit_starts_a_new_session_with_the_full_history() {
    // Claude's model has a window of 30,000 tokens: what it missed on
    // Codex does not fit, so neither does the whole history.
    let mut s = shop_with(Some(Arc::new(Small(30_000)))).await;
    s.say("one").await;
    s.swap("codex", None).await;
    for n in 0..3 {
        s.say(&format!("m{n} {}", "x".repeat(12_000))).await;
    }
    s.swap("claude", None).await;
    s.say("back").await;
    let start = s.last_start();
    assert_eq!((start.backend.as_str(), start.resume), ("claude", None));
    let (sent, _) = s.last_sent();
    let lead = seed_of(&sent);
    assert!(lead.contains(seed::frame::FULL_INTRO), "{lead}");
    // No model wrote a summary: H7's cut stands for what was left out.
    assert!(lead.contains("earlier turns are not included."), "{lead}");
    assert!(lead.contains("The first message was:\none"), "{lead}");
    assert!(lead.contains("User: m2 "), "the newest turn goes: {lead}");
    let budget = seed::budget::budget(Some(30_000), 0.8, 1_000, None);
    assert!(lead.len() as u64 <= budget * 3, "{}", lead.len());
    let summary = (s.entries().await.into_iter())
        .find(|(k, _)| k == "thread.context_summary")
        .map(|(_, p)| t::ContextSummaryEvent::decode(p.as_slice()).unwrap())
        .expect("a cut");
    assert_eq!(summary.maker, t::SummaryMaker::Cut as i32);
    assert_eq!(summary.for_route.unwrap().backend, "claude");
    let sent = s.seeds().await.pop().unwrap();
    assert_eq!(sent.kind, t::SeedKind::Full as i32);
    assert!(sent.summary_seq.is_some());
    // Some turns were not sent, and the cut covers all of them.
    assert!(sent.turns_sent < 4, "{}", sent.turns_sent);
    assert_eq!(sent.turns_left_out, 0);
}

#[tokio::test]
async fn seed_sent_goes_just_before_the_message_and_the_log_has_no_frame() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex", None).await;
    s.say("two").await;
    let entries = s.entries().await;
    let at = entries
        .iter()
        .position(|(k, _)| k == "thread.seed_sent")
        .unwrap();
    let (kind, payload) = &entries[at + 1];
    assert_eq!(kind, "thread.user_message");
    let said = t::UserMessageEvent::decode(payload.as_slice()).unwrap();
    assert_eq!(said.text, "two");
    for (kind, payload) in &entries {
        let text = String::from_utf8_lossy(payload);
        assert!(!text.contains(HISTORY_OPEN), "{kind}");
    }
}

#[tokio::test]
async fn the_seed_is_paid_once_its_turn_completes() {
    let mut s = shop().await;
    s.say("one").await;
    s.swap("codex", None).await;
    assert!(state(&s.rig, &s.at).await.seed_due.is_some());
    s.say("two").await;
    assert_eq!(state(&s.rig, &s.at).await.seed_due, None);
    // Settled: the next message goes alone.
    s.say("three").await;
    assert_eq!(s.last_sent(), ("three".into(), 0));
    assert_eq!(s.seeds().await.len(), 1);
}

#[tokio::test]
async fn images_go_with_the_seed_only_to_a_model_that_takes_them() {
    for (model, attached) in [("see", 1), ("blind", 0)] {
        let mut s = shop().await;
        s.say_with_image("look at this").await;
        assert_eq!(s.last_sent().1, 1);
        s.swap("codex", Some(model)).await;
        s.say("two").await;
        let (sent, images) = s.last_sent();
        assert_eq!(images, attached, "{model}");
        let marker = if attached == 1 {
            "[image: attached]"
        } else {
            "[image: not sent]"
        };
        assert!(seed_of(&sent).contains(marker), "{model}: {sent}");
        let seed = s.seeds().await.pop().unwrap();
        assert_eq!(seed.images_sent, attached as u32, "{model}");
    }
}

/// The session file trial's writer (routes spec 7.8): it takes Claude,
/// keeps what it was given, and fails when told to.
#[derive(Default)]
struct Files {
    fail: bool,
    written: Mutex<Vec<Vec<seed::file::Item>>>,
    discarded: Mutex<Vec<String>>,
}

impl seed::file::SessionFiles for Files {
    fn takes(&self, backend: &str) -> bool {
        backend == "claude"
    }

    fn write(
        &self,
        _route: &t::Route,
        _cwd: &std::path::Path,
        items: &[seed::file::Item],
    ) -> Result<String, seed::file::SessionFileError> {
        self.written.lock().unwrap().push(items.to_vec());
        if self.fail {
            return Err(seed::file::SessionFileError::failed(std::io::Error::other(
                "the disk is full",
            )));
        }
        Ok("file-1".into())
    }

    fn discard(&self, _cwd: &std::path::Path, id: &str) {
        self.discarded.lock().unwrap().push(id.to_owned());
    }
}

/// A thread on Codex with one turn, a session file writer (unless
/// `files` is `None`), and starts that say on the tap whether they opened
/// the chat asked for.
async fn on_codex(files: Option<Arc<Files>>) -> Shop {
    on_codex_with(files, |d| d, "one").await
}

/// [`on_codex`] with `more` on the thread's parts and `first` as the turn.
async fn on_codex_with(
    files: Option<Arc<Files>>,
    more: impl FnOnce(h7_threads::actor::ThreadDeps) -> h7_threads::actor::ThreadDeps,
    first: &str,
) -> Shop {
    let backends = Arc::new(Mutex::new(Backends {
        early: true,
        ..Backends::default()
    }));
    let held = backends.clone();
    let rig = rig_with(move |mut d| {
        d.host = Arc::new(Host {
            store: Arc::new(d.store.logs().clone()),
            backends: held,
        });
        more(match files {
            Some(f) => d.with_session_files(f),
            None => d,
        })
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    let mut s = Shop { rig, at, backends };
    let at = s.at.clone();
    created_on(&mut s.rig, &at, "codex").await;
    s.say(first).await;
    s
}

#[tokio::test]
async fn a_session_file_goes_in_place_of_the_text_seed() {
    let files = Arc::new(Files::default());
    let mut s = on_codex(Some(files.clone())).await;
    s.swap("claude", None).await;
    s.say("two").await;
    // Claude resumed the file, and the message went alone.
    assert_eq!(s.last_start().resume, Some("file-1".into()));
    assert_eq!(s.last_sent(), ("two".into(), 0));
    let written = files.written.lock().unwrap().clone();
    assert_eq!(
        written,
        [vec![
            seed::file::Item::User("one".into()),
            seed::file::Item::Text("re[one]".into()),
        ]]
    );
    let sent = s.seeds().await.pop().unwrap();
    assert_eq!(sent.kind, t::SeedKind::SessionFile as i32);
    assert_eq!(sent.route.unwrap().backend, "claude");
    assert_eq!(sent.turns_sent, 1);
    assert!(files.discarded.lock().unwrap().is_empty());
    // Its turn completed: the seed is paid.
    assert_eq!(state(&s.rig, &s.at).await.seed_due, None);
    s.say("three").await;
    assert_eq!(s.last_sent(), ("three".into(), 0));
}

#[tokio::test]
async fn a_session_file_does_not_say_where_the_logins_are() {
    let home = std::env::temp_dir().join("h7-no-such-home");
    let folder = home.join("accounts").join("k7fm2q9x");
    let shield = Arc::new(h7_accounts::Shield::new(&home, Vec::new()));
    let files = Arc::new(Files::default());
    let first = format!("look in {}", folder.join("a.json").display());
    let mut s = on_codex_with(Some(files.clone()), |d| d.with_shield(shield), &first).await;
    s.swap("claude", None).await;
    s.say("two").await;
    let written = format!("{:?}", files.written.lock().unwrap());
    assert!(written.contains("look in "), "{written}");
    assert!(!written.contains("k7fm2q9x"), "{written}");
}

#[tokio::test]
async fn a_write_error_sends_the_text_seed() {
    let files = Arc::new(Files {
        fail: true,
        ..Files::default()
    });
    let mut s = on_codex(Some(files.clone())).await;
    s.swap("claude", None).await;
    s.say("two").await;
    assert_eq!(files.written.lock().unwrap().len(), 1);
    assert_eq!(s.last_start().resume, None);
    let (sent, _) = s.last_sent();
    assert!(
        seed_of(&sent).contains("User: one\nAgent: re[one]"),
        "{sent}"
    );
    let kind = s.seeds().await.pop().unwrap().kind;
    assert_eq!(kind, t::SeedKind::Full as i32);
}

#[tokio::test]
async fn a_session_file_the_cli_does_not_open_sends_the_text_seed() {
    let files = Arc::new(Files::default());
    let mut s = on_codex(Some(files.clone())).await;
    s.backends.lock().unwrap().gone.insert("file-1".into());
    s.swap("claude", None).await;
    s.say("two").await;
    assert_eq!(s.last_start().resume, Some("file-1".into()));
    let (sent, _) = s.last_sent();
    assert!(
        seed_of(&sent).contains("User: one\nAgent: re[one]"),
        "{sent}"
    );
    let kinds: Vec<i32> = s.seeds().await.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [t::SeedKind::Full as i32]);
    // H7 wrote the file and the CLI did not use it: it is removed.
    assert_eq!(*files.discarded.lock().unwrap(), ["file-1"]);
}

#[tokio::test]
async fn with_the_setting_off_the_text_seed_goes() {
    let mut s = on_codex(None).await;
    s.swap("claude", None).await;
    s.say("two").await;
    assert_eq!(s.last_start().resume, None);
    let (sent, _) = s.last_sent();
    assert!(seed_of(&sent).contains(seed::frame::FULL_INTRO), "{sent}");
    let kind = s.seeds().await.pop().unwrap().kind;
    assert_eq!(kind, t::SeedKind::Full as i32);
}

#[tokio::test]
async fn a_backend_the_writer_does_not_take_gets_the_text_seed() {
    let files = Arc::new(Files::default());
    let backends = Arc::new(Mutex::new(Backends::default()));
    let held = backends.clone();
    let f = files.clone();
    let mut rig = rig_with(move |mut d| {
        d.host = Arc::new(Host {
            store: Arc::new(d.store.logs().clone()),
            backends: held,
        });
        d.with_session_files(f)
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    created_on(&mut rig, &at, "claude").await;
    let mut s = Shop { rig, at, backends };
    s.say("one").await;
    s.swap("codex", None).await;
    s.say("two").await;
    assert!(files.written.lock().unwrap().is_empty());
    let kind = s.seeds().await.pop().unwrap().kind;
    assert_eq!(kind, t::SeedKind::Full as i32);
}

struct Empty;

impl TreeRead for Empty {
    fn get(&self, _addr: &Address, _prop: &str) -> Option<&Value> {
        None
    }
    fn exists(&self, _addr: &Address) -> bool {
        false
    }
}

#[test]
fn history_tokens_grow_with_the_log() {
    let me: Address = "h7://you/laptop/thread/1".parse().unwrap();
    let created = t::CreatedEvent {
        kind: Some("thread".into()),
        backend: "claude".into(),
        cwd: "/w".into(),
        ..Default::default()
    };
    let said = t::UserMessageEvent {
        text: "fix the parser".into(),
        images: 0,
    };
    let answer = t::TextEvent {
        text: "done".into(),
        origin: None,
    };
    let call = t::ToolCallEvent {
        id: "c1".into(),
        name: "Bash".into(),
        input_json: "{\"command\":\"cargo test\"}".into(),
        ..Default::default()
    };
    let result = t::ToolResultEvent {
        id: "c1".into(),
        output: "ok".into(),
        is_error: false,
        origin: None,
    };
    let notice = t::NoticeEvent {
        text: "a notice".into(),
        ..Default::default()
    };
    let log = [
        ("thread.created", created.encode_to_vec()),
        ("thread.user_message", said.encode_to_vec()),
        ("thread.text", answer.encode_to_vec()),
        ("thread.tool_call", call.encode_to_vec()),
        ("thread.tool_result", result.encode_to_vec()),
        ("thread.notice", notice.encode_to_vec()),
    ];
    let d = ThreadDeriver::new(Arc::new(SchemaFacts));
    let mut tx = Tx::new(&Empty);
    let mut want = 0;
    let mut seen = Vec::new();
    for (seq, (kind, payload)) in (1..).zip(log) {
        let e = LogEntry {
            seq,
            prev_hash: Hash([0; 32]),
            time_ms: 1,
            cause: None,
            actor: me.clone(),
            kind: kind.into(),
            taint: 0,
            payload: Bytes::from(payload.clone()),
        };
        d.derive(&me, &e, &mut tx).unwrap();
        let entry = seed::Entry::from_log(seq, kind, &payload, std::path::Path::new("/w"));
        want += seed::estimate(&entry);
        let got = match tx.get(&me, "history_tokens") {
            Some(Value::U64(n)) => n,
            None => 0,
            other => panic!("{other:?}"),
        };
        assert_eq!(got, want, "{kind}");
        seen.push(got);
    }
    // The message, the text, the call and the result each add; the
    // creation and the notice add nothing.
    assert_eq!(seen[0], 0);
    assert!(seen[1] > 0 && seen[2] > seen[1] && seen[3] > seen[2] && seen[4] > seen[3]);
    assert_eq!(seen[5], seen[4]);
}

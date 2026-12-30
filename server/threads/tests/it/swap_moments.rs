//! Moves at bad moments, over the backends and accounts of `swap.rs`.

use super::*;
use h7_store::log::Appended;

impl Shop {
    /// The user moves the thread to `to` and says yes to what is asked.
    async fn go(&mut self, to: &str) {
        let asked = self.use_account(to, vec![], false).await.unwrap().needs_ok;
        if !asked.is_empty() {
            let reply = self.use_account(to, asked, false).await.unwrap();
            assert_eq!((reply.moved, reply.needs_ok.len()), (true, 0));
        }
        assert_eq!(self.state().await.backend(), to);
    }

    async fn subagent(&self, id: &str) {
        let child = self.at.child("agent", id).unwrap();
        let started = t::AgentStartedEvent {
            child: child.to_string(),
            parent: self.at.to_string(),
            description: "review tests".into(),
            background: true,
            ..Default::default()
        };
        self.log("thread.agent_started", started.encode_to_vec())
            .await;
    }

    fn id(&self, n: usize) -> String {
        self.accounts.as_ref().unwrap().ids[n].clone()
    }
}

async fn with_accounts() -> Shop {
    shop_with(None, Some(accounts())).await
}

/// A background subagent outlives its turn. Its process ends (the server is
/// killed), so it is over; the next process must not bring it back.
#[tokio::test]
async fn a_subagent_of_a_dead_server_does_not_block_once_a_new_process_runs() {
    let mut s = with_accounts().await;
    s.say("one").await;
    s.subagent("toolu_1").await;
    s.restart().await;
    s.say("two").await;
    let work = s.id(2);
    let got = s.use_account(&work, vec!["claude".into()], false).await;
    assert!(got.as_ref().is_ok_and(|r| r.moved), "{got:?}");
}

/// The same without a dead server: the program ends by itself.
#[tokio::test]
async fn a_subagent_of_a_dead_process_does_not_block_once_a_new_one_runs() {
    let mut s = with_accounts().await;
    s.say("one").await;
    s.subagent("toolu_1").await;
    s.say("crash:two").await;
    s.say("three").await;
    let work = s.id(2);
    let got = s.use_account(&work, vec!["claude".into()], false).await;
    assert!(got.as_ref().is_ok_and(|r| r.moved), "{got:?}");
}

/// Nor may it hold back a message after somebody signed in again.
#[tokio::test]
async fn a_dead_subagent_does_not_hold_the_old_login() {
    let mut s = with_accounts().await;
    let work = s.id(2);
    s.go(&work).await;
    s.say("one").await;
    s.subagent("toolu_1").await;
    s.restart().await;
    s.say("two").await;
    {
        let file = &s.accounts.as_ref().unwrap().file;
        let count = file.update(|a| a.begin_login(&work)).unwrap();
        file.update(|a| a.end_login(&work, count)).unwrap();
    }
    let got = s.send("three").await;
    assert!(got.is_ok(), "{got:?}");
}

/// Between the end of one turn and the start of the next, a message that
/// was sent into the first still waits for its answer.
#[tokio::test]
async fn a_steered_message_whose_turn_comes_next_counts_as_busy() {
    let mut s = with_accounts().await;
    s.say("hang:one").await;
    s.steer("two").await;
    let live = s.chats.lock().unwrap().live.clone().unwrap();
    // The first turn ends; the program has not begun the second one yet.
    let first = live.hanging.lock().unwrap().take().unwrap();
    live.end(first, TurnStatus::Completed).await;
    s.settle().await;
    let work = s.id(2);
    let got = s.use_account(&work, vec!["claude".into()], false).await;
    let answered = s.spoken().await.contains(&"re[two]".to_owned());
    assert!(
        got.is_err() || answered,
        "it moved and nobody answers \"two\": {got:?}"
    );
}

/// Without a running process a move writes only its own entry. When that
/// cannot be written the caller must hear so.
#[tokio::test]
async fn a_full_disk_refuses_the_move_of_an_idle_thread_with_words() {
    let mut s = with_accounts().await;
    s.say("one").await;
    s.restart().await;
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Status).await;
    s.full.store(true, Ordering::SeqCst);
    let work = s.id(2);
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("use_account".into())),
        args: t::UseAccountRequest {
            account: work,
            accepted: vec!["claude".into()],
            ..Default::default()
        }
        .encode_to_vec(),
    };
    let mut env = h7_kernel::Envelope::new(
        h7_kernel::Kind::Call,
        Rig::client(),
        at,
        Body::wire(call.encode_to_vec()),
    );
    env.grant = s.rig.grant.clone();
    s.rig.kernel.router().send(env).unwrap();
    let got = tokio::time::timeout(Duration::from_secs(8), s.rig.replies.recv()).await;
    assert_eq!(s.state().await.backend(), "claude");
    assert!(got.is_ok(), "no answer at all within 8 s");
}

/// The program dies with a message in the queue: a queue that will not go
/// on by itself says that it is paused.
#[tokio::test]
async fn a_crash_pauses_the_queue_and_a_move_keeps_it() {
    let mut s = with_accounts().await;
    s.say("hang:one").await;
    s.send("two").await.unwrap();
    let live = s.chats.lock().unwrap().live.clone().unwrap();
    live.exit().await;
    s.settle().await;
    let paused = s.state().await.queue.is_paused();
    let work = s.id(2);
    s.go(&work).await;
    assert_eq!(s.state().await.queue.len(), 1);
    s.say("three").await;
    for _ in 0..50 {
        s.settle().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let sent = s.chats.lock().unwrap().sent.clone();
    let sent: Vec<_> = sent
        .iter()
        .map(|m| (m.text.clone(), m.on.clone()))
        .collect();
    assert_eq!(
        sent,
        [
            ("hang:one".to_owned(), "claude".to_owned()),
            ("two".to_owned(), work.clone()),
            ("three".to_owned(), work.clone())
        ]
    );
    s.knows_all().await.unwrap();
    assert!(paused, "nothing sends \"two\" and the queue is not paused");
}

/// Two windows move the thread at the same moment, a third sends.
#[tokio::test]
async fn two_windows_move_one_thread_at_once() {
    for send_first in [false, true] {
        let mut s = with_accounts().await;
        s.say("one").await;
        let (work, uni) = (s.id(2), s.id(3));
        let before = s.entries().await.len();
        let use_account = |to: &str| {
            let args = t::UseAccountRequest {
                account: to.into(),
                accepted: vec!["claude".into()],
                ..Default::default()
            };
            ("use_account", args.encode_to_vec())
        };
        let send = t::SendRequest {
            text: "two".into(),
            images: vec![],
        };
        let send = ("send", send.encode_to_vec());
        let mut calls = vec![use_account(&work), use_account(&uni), use_account(&uni)];
        let place = if send_first { 0 } else { 1 };
        calls.insert(place, send);
        for (method, args) in &calls {
            let call = pb::common::Call {
                target: Some(pb::common::call::Target::Method((*method).into())),
                args: args.clone(),
            };
            let mut env = h7_kernel::Envelope::new(
                h7_kernel::Kind::Call,
                Rig::client(),
                s.at.clone(),
                Body::wire(call.encode_to_vec()),
            );
            env.grant = s.rig.grant.clone();
            s.rig.kernel.router().send(env).unwrap();
        }
        for _ in &calls {
            let got = tokio::time::timeout(Duration::from_secs(5), s.rig.replies.recv()).await;
            got.expect("an answer").unwrap();
        }
        s.settle().await;
        s.say("three").await;
        s.knows_all().await.unwrap();
        check_trip(&s).await.unwrap();
        let swaps = s.entries().await[before..]
            .iter()
            .filter(|(k, _)| k == "thread.backend_swapped")
            .count();
        assert!(swaps <= 2, "{swaps}");
        assert_eq!(s.chats.lock().unwrap().sent.len(), 3);
    }
}

/// A question that one window shows is not answered for what another window
/// did meanwhile.
#[tokio::test]
async fn a_yes_does_not_cover_what_another_window_added() {
    let mut s = with_accounts().await;
    s.say("one").await;
    let (work, uni) = (s.id(2), s.id(3));
    let asked = s.use_account(&work, vec![], false).await.unwrap().needs_ok;
    assert_eq!(asked, ["claude"]);
    s.go(&uni).await;
    s.say("two").await;
    let again = s.use_account(&work, asked, false).await.unwrap();
    assert!(!again.moved);
    assert_eq!(again.needs_ok, ["claude".to_owned(), uni.clone()]);
    assert_eq!(s.state().await.backend(), uni);
    let file = s.accounts.as_ref().unwrap().file.read().unwrap();
    assert!(!file.has_agreed("claude", &work));
}

/// An open approval refuses the move and stays open.
#[tokio::test]
async fn a_refused_move_leaves_the_open_approval() {
    let mut s = with_accounts().await;
    s.say("ask:one").await;
    let before = s.entries().await;
    let work = s.id(2);
    let e = s
        .use_account(&work, vec!["claude".into()], false)
        .await
        .unwrap_err();
    assert_eq!(
        e.message,
        "An approval or question is open; answer it first."
    );
    assert_eq!(s.entries().await, before);
    let file = s.accounts.as_ref().unwrap().file.read().unwrap();
    assert!(!file.has_agreed("claude", &work));
}

/// A fork in the middle of moves: each goes its own way and knows its own.
#[tokio::test]
async fn forks_and_moves_on_top_of_each_other() {
    let mut s = with_accounts().await;
    let (work, uni, codex) = (s.id(2), s.id(3), s.id(7));
    s.say("one").await;
    s.go(&work).await;
    s.say("two").await;
    let first = s.at.clone();
    let before = s.spoken().await;
    let fork = s.fork().await.unwrap();
    // The thread goes on elsewhere while the fork has not started.
    s.go(&uni).await;
    s.say("three").await;
    s.knows_all().await.unwrap();
    s.at = fork;
    s.before = before;
    assert_eq!(s.state().await.backend(), work);
    s.go(&codex).await;
    s.go("claude").await;
    s.say("four").await;
    s.knows_all().await.unwrap();
    let chat = s.current_chat().await;
    assert!(!chat.contains("three"), "{chat}");
    s.go(&work).await;
    s.say("five").await;
    s.knows_all().await.unwrap();
    s.at = first;
    s.before.clear();
    s.go(&work).await;
    s.say("six").await;
    s.knows_all().await.unwrap();
    assert!(!s.current_chat().await.contains("four"));
}

/// The server is killed after each single entry of a long journey, with the
/// last snapshot it had then or none; then the thread goes on, there or on
/// a third login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killed_after_any_entry_the_thread_goes_on_knowing_everything() {
    let mut s = with_accounts().await;
    let (work, uni, codex) = (s.id(2), s.id(3), s.id(7));
    type Point = (usize, BTreeMap<String, String>);
    let mut points: Vec<Point> = Vec::new();
    let mut snaps = Vec::new();
    let steps = [
        "one",
        ">work",
        "two",
        ">main",
        "fail:three",
        ">uni",
        "crash:four",
        ">work",
        "five",
        "/status x",
        ">codex",
        ">main",
        "six",
        ">fresh",
        "seven",
        ">codex",
        "eight",
        ">work",
        "stop:nine",
        "ten",
    ];
    for step in steps {
        match step {
            ">work" => s.go(&work).await,
            ">main" => s.go("claude").await,
            ">uni" => s.go(&uni).await,
            ">codex" => s.go(&codex).await,
            ">fresh" => {
                let on = s.state().await.backend().to_owned();
                let asked = s.use_account(&on, vec![], true).await.unwrap().needs_ok;
                if !asked.is_empty() {
                    assert!(s.use_account(&on, asked, true).await.unwrap().moved);
                }
            }
            text => s.say(text).await,
        }
        // The process writes its log on its own; let it be there.
        s.settle().await;
        let texts = s.chats.lock().unwrap().texts.clone();
        points.push((s.entries().await.len(), texts));
        if let Some(snap) = s.rig.store.latest_snapshot(&s.at).unwrap() {
            snaps.push((snap.seq, snap.state));
        }
    }
    let all = s.entries().await;
    let (sent, logs) = (
        s.chats.lock().unwrap().sent.clone(),
        s.rig.store.logs().clone(),
    );
    let mut tried = 0;
    for k in 1..=all.len() {
        for (snapped, third) in [(false, false), (true, false), (false, true), (true, true)] {
            tried += 1;
            s.at = a(&format!("h7://you/laptop/thread/k{k}-{snapped}-{third}"));
            for (kind, payload) in &all[..k] {
                s.log(kind, payload.clone()).await;
            }
            // The worst case: the program kept nothing of the turn that was
            // cut, though the log names its chat.
            let before = points.iter().rev().find(|(n, _)| *n <= k);
            let mut texts = before.map(|(_, t)| t.clone()).unwrap_or_default();
            for id in points.last().unwrap().1.keys() {
                texts.entry(id.clone()).or_default();
            }
            {
                let mut chats = s.chats.lock().unwrap();
                chats.texts = texts;
                chats.live = None;
                chats.starts.clear();
                // What was said on which login, for the agreements.
                let said = all[..k]
                    .iter()
                    .filter(|(kind, _)| kind == "thread.user_message");
                chats.sent = sent[..said.count()].to_vec();
            }
            if snapped
                && let Some((seq, state)) = snaps.iter().rev().find(|(seq, _)| *seq <= k as u64)
            {
                let genesis = h7_kernel::genesis_hash(&s.at);
                let got = logs.catch_up(&s.at, 0, genesis, 100_000).await.unwrap();
                let CatchUp::Entries { entries, .. } = got else {
                    panic!("entries")
                };
                let hash = entries[usize::try_from(*seq).unwrap() - 1].hash;
                let at = Appended { seq: *seq, hash };
                let store = &s.rig.store;
                store.put_snapshot(&s.at, at, state.clone()).await.unwrap();
            }
            let on = s.state().await.backend().to_owned();
            let to = if third { s.id(4) } else { on };
            s.go(&to).await;
            s.say("after").await;
            // One message can have been lost to a thread that never moved
            // since; any other move brings it.
            let pending = s.pending().await;
            assert!(!pending, "k {k} {snapped} {third}: still pending");
            let state = s.state().await;
            let id = state.session_id.clone().unwrap();
            let chat = s.chat(&id);
            assert!(chat.contains("after"), "k {k}: {id}");
            // Without a move a cut turn can be lost, as in any thread.
            let first = k >= points[0].0;
            assert!(
                !first || chat.contains("one"),
                "k {k} {snapped} {third}: {chat}"
            );
            if third {
                s.knows_all()
                    .await
                    .unwrap_or_else(|e| panic!("k {k} {snapped}: {e}"));
            }
            assert_eq!(s.chats.lock().unwrap().broke, Vec::<String>::new());
            assert_eq!(state.bad_entries, 0);
        }
    }
    println!("{} entries, {tried} crashes", all.len());
}

/// A thread is asked to move while its queue goes on by itself.
#[tokio::test]
async fn a_queue_that_goes_on_is_busy_and_nothing_is_lost() {
    let mut s = with_accounts().await;
    s.say("hang:one").await;
    s.send("hang:two").await.unwrap();
    s.send("three").await.unwrap();
    s.finish(TurnStatus::Completed).await;
    // Right behind the end of the turn: it reads it and sends the next.
    let work = s.id(2);
    let e = s
        .use_account(&work, vec!["claude".into()], false)
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/thread_cannot_swap");
    s.settle().await;
    let at = s.at.clone();
    s.rig.call(&at, ThreadMsg::Interrupt).await;
    s.settle().await;
    // Interrupted: "three" waits, paused, and goes first on Work.
    s.go(&work).await;
    s.say("four").await;
    for _ in 0..50 {
        s.settle().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let sent = s.chats.lock().unwrap().sent.clone();
    let on: Vec<_> = sent
        .iter()
        .map(|m| (m.text.as_str(), m.on == work))
        .collect();
    assert_eq!(
        on,
        [
            ("hang:one", false),
            ("hang:two", false),
            ("three", true),
            ("four", true)
        ]
    );
    s.knows_all().await.unwrap();
}

/// [`SwapCodec`], with the start and end of a subagent.
struct WithAgents;

impl h7_backend_runtime::codec::EntryCodec for WithAgents {
    fn encode(
        &self,
        body: &h7_backend_runtime::mirror::RecordBody,
    ) -> Result<Bytes, h7_backend_runtime::codec::CodecError> {
        use h7_backend_runtime::mirror::RecordBody;
        Ok(Bytes::from(match body {
            RecordBody::AgentStarted { child, parent, .. } => t::AgentStartedEvent {
                child: child.to_string(),
                parent: parent.to_string(),
                description: "review tests".into(),
                background: true,
                ..Default::default()
            }
            .encode_to_vec(),
            RecordBody::AgentEnded { child, .. } => t::AgentEndedEvent {
                child: child.to_string(),
                status: t::AgentStatus::Interrupted as i32,
                ..Default::default()
            }
            .encode_to_vec(),
            other => return SwapCodec.encode(other),
        }))
    }
    fn kind(&self, record_kind: &'static str) -> String {
        SwapCodec.kind(record_kind)
    }
}

/// A program whose turn for `spawn` leaves a background subagent running.
struct Spawning(BackendManifest);
struct SpawningEngine(mpsc::Sender<SessionEvent>);

impl Engine for SpawningEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let Input::User { text, .. } = input else {
                return Ok(());
            };
            let mut bodies = vec![
                EventBody::Started {
                    session_id: "claude-1".into(),
                    model: String::new(),
                    cwd: String::new(),
                    mode: String::new(),
                    tools: vec![],
                    mcp_servers: vec![],
                    slash_commands: vec![],
                },
                EventBody::TurnStarted,
            ];
            if text.ends_with("spawn") {
                bodies.push(EventBody::SubagentSpawned {
                    id: h7_backend_contract::AgentId::new("toolu_1"),
                    kind: h7_backend_contract::SubagentKind::Task,
                    description: "review tests".into(),
                    subagent_type: None,
                    background: true,
                    implicit: false,
                });
            }
            bodies.push(support::fake_turn_ended());
            for body in bodies {
                let e = SessionEvent::Backend(BackendEvent::main(body));
                self.0.send(e).await.unwrap();
            }
            Ok(())
        })
    }

    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        Box::pin(async move {
            RunEnd {
                session_id: Some("claude-1".into()),
                ..RunEnd::default()
            }
        })
    }
}

impl EngineFactory for Spawning {
    fn manifest(&self) -> &BackendManifest {
        &self.0
    }
    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }
    fn start(&self, _: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let (tx, events) = mpsc::channel(16);
        Box::pin(async move {
            Ok(Prestarted {
                engine: Box::new(SpawningEngine(tx)),
                events,
                pid: None,
                paid_by: Vec::new(),
            })
        })
    }
}

/// The same with the real session and no crash at all: H7 stops the idle
/// process (as its limits do, or `thread.close`), the subagent with it.
#[tokio::test]
async fn a_subagent_of_a_cooled_process_does_not_block_with_the_real_session() {
    let mut rig = rig_with(|mut d| {
        let store: Arc<dyn ActorStore> = Arc::new(d.store.logs().clone());
        let mut host = BackendHost::new(store, Arc::new(WithAgents));
        for id in ["claude", "codex"] {
            let manifest = BackendManifest::parse(&format!(
                "[backend]\nid = \"{id}\"\nname = \"{id}\"\nkind = \"cli\"\n\
                 protocol = \"fake-json\"\n\n[capabilities]\nresume = true\n\
                 subagents = \"mirrored\"\n"
            ));
            host = host.with_backend(Arc::new(Spawning(manifest.unwrap())));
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
    for (n, text) in ["spawn", "two"].into_iter().enumerate() {
        let send = t::SendRequest {
            text: text.into(),
            images: vec![],
        };
        ask(&mut rig, &at, "send", send).await.unwrap();
        for _ in 0..500 {
            let kinds = rig.kinds(&at).await;
            if kinds.iter().filter(|k| *k == "thread.turn_ended").count() > n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        if n == 0 {
            let kinds = rig.kinds(&at).await;
            assert!(kinds.iter().any(|k| k == "thread.agent_started"));
            // It does run now, and blocks rightly.
            let swap = t::SwapBackendRequest {
                backend: "codex".into(),
                model: None,
            };
            assert!(ask(&mut rig, &at, "swap_backend", swap).await.is_err());
            let ThreadReply::Cooled { warm } = rig.call(&at, ThreadMsg::Cool).await else {
                panic!("cooled")
            };
            assert!(warm);
        }
    }
    let kinds = rig.kinds(&at).await;
    assert!(
        kinds.iter().any(|k| k == "thread.agent_ended"),
        "nothing ended the subagent: {kinds:?}"
    );
    let swap = t::SwapBackendRequest {
        backend: "codex".into(),
        model: None,
    };
    let got = ask(&mut rig, &at, "swap_backend", swap).await;
    assert!(got.is_ok(), "{got:?}");
}

/// More of the random journeys of `swap.rs`, in one go.
#[test]
fn soak() {
    use proptest::test_runner::{RngSeed, TestRunner};
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let config = |seed| proptest::test_runner::Config {
        cases: 250,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Default::default()
    };
    let trips = (
        prop::collection::vec(trip(), 1..30),
        any::<bool>(),
        any::<bool>(),
    );
    let a = TestRunner::new(config(4242)).run(&trips, |(trips, gone, early)| {
        prop_assert_eq!(rt.block_on(travel(trips, gone, early)), Ok(()));
        Ok(())
    });
    let steps = (
        prop::collection::vec(step(), 1..25),
        any::<bool>(),
        any::<bool>(),
    );
    let b = TestRunner::new(config(777)).run(&steps, |(steps, gone, early)| {
        prop_assert_eq!(rt.block_on(run(steps, gone, early)), Ok(()));
        Ok(())
    });
    println!("trips: {a:?}\nsteps: {b:?}");
    a.unwrap();
    b.unwrap();
}

/// The turn ended, and the model takes longer than two seconds before the
/// first word of the next one.
#[tokio::test]
async fn a_steered_message_whose_turn_begins_slowly_counts_as_busy() {
    let mut s = with_accounts().await;
    s.say("hang:one").await;
    s.steer("two").await;
    let live = s.chats.lock().unwrap().live.clone().unwrap();
    let first = live.hanging.lock().unwrap().take().unwrap();
    live.end(first, TurnStatus::Completed).await;
    s.settle().await;
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    let work = s.id(2);
    let got = s.use_account(&work, vec!["claude".into()], false).await;
    let answered = s.spoken().await.contains(&"re[two]".to_owned());
    let lacks = s.state().await.earlier.first().map(|e| e.lacks.clone());
    assert!(
        got.is_err() || answered,
        "it moved, nobody answers \"two\", and Main lacks {lacks:?}: {got:?}"
    );
}

/// An imported thread is moved before any message was sent in it.
#[tokio::test]
async fn an_imported_thread_that_moves_at_once_is_not_sent_again() {
    let mut s = with_accounts().await;
    let mut known = String::new();
    for n in 0..5 {
        let (text, answer) = (format!("imported {n}."), format!("answer {n}."));
        known += &format!("{text} {answer} ");
        let said = t::UserMessageEvent { text, images: 0 };
        s.log("thread.user_message", said.encode_to_vec()).await;
        s.log("thread.text", t::TextEvent { text: answer }.encode_to_vec())
            .await;
    }
    let started = t::SessionStartedEvent {
        session_id: "claude-99".into(),
        ..Default::default()
    };
    s.log("thread.session_started", started.encode_to_vec())
        .await;
    (s.chats.lock().unwrap().texts).insert("claude-99".into(), known);
    s.restart().await;
    let work = s.id(2);
    s.go(&work).await;
    s.say("three").await;
    s.go("claude").await;
    let notice = s.notices().await.pop().unwrap();
    s.say("four").await;
    assert_eq!(s.last_start().resume.as_deref(), Some("claude-99"));
    let chat = s.chat("claude-99");
    let lead = led_before(&chat, "four");
    assert!(lead.contains("User: three\n"), "{lead}");
    assert!(!lead.contains("imported 0."), "{notice}\n{lead}");
}

/// Another person signed in on Work, so what was agreed was forgotten.
#[tokio::test]
async fn the_next_person_on_an_account_does_not_get_the_threads_there() {
    let mut s = with_accounts().await;
    let work = s.id(2);
    s.say("one").await;
    s.go(&work).await;
    s.say("two").await;
    {
        let file = &s.accounts.as_ref().unwrap().file;
        let count = file.update(|a| a.begin_login(&work)).unwrap();
        // `h7 account login work`, not confirmed as the same person.
        file.update(|a| {
            a.end_login(&work, count)?;
            Ok(a.forget_agreed(&work))
        })
        .unwrap();
        assert!(!file.read().unwrap().has_agreed("claude", &work));
    }
    let got = s.send("three").await;
    let start = s.last_start();
    let chat = start.resume.as_ref().map(|id| s.chat(id));
    assert!(
        got.is_err(),
        "sent to {} in the chat {:?}, which has {chat:?}",
        start.backend,
        start.resume
    );
}

/// A subagent's own subagent ends with their process as well.
#[tokio::test]
async fn a_subagent_of_a_subagent_ends_with_a_dead_server() {
    let mut s = with_accounts().await;
    s.say("one").await;
    s.subagent("toolu_1").await;
    let parent = s.at.clone();
    let child = parent.child("agent", "toolu_1").unwrap();
    let grand = child.child("agent", "toolu_2").unwrap();
    let store: Arc<dyn ActorStore> = Arc::new(s.rig.store.logs().clone());
    // Another one ended by itself, and what it had started runs on.
    s.subagent("toolu_3").await;
    let done = parent.child("agent", "toolu_3").unwrap();
    let left = done.child("agent", "toolu_4").unwrap();
    // As the mirror logs them: each start in the parent and in its own log.
    for (at, one, of) in [
        (&child, &child, &parent),
        (&child, &grand, &child),
        (&grand, &grand, &child),
        (&done, &done, &parent),
        (&done, &left, &done),
        (&left, &left, &done),
    ] {
        let started = t::AgentStartedEvent {
            child: one.to_string(),
            parent: of.to_string(),
            background: true,
            ..Default::default()
        };
        let e = NewEntry::new(at.clone(), "thread.agent_started", started.encode_to_vec());
        store.append(at, &e).await.unwrap();
    }
    for at in [&parent, &done] {
        let ended = t::AgentEndedEvent {
            child: done.to_string(),
            status: t::AgentStatus::Completed as i32,
            ..Default::default()
        };
        let e = NewEntry::new(at.clone(), "thread.agent_ended", ended.encode_to_vec());
        store.append(at, &e).await.unwrap();
    }
    s.restart().await;
    s.say("two").await;
    let ended = |kinds: Vec<String>| kinds.iter().any(|k| k == "thread.agent_ended");
    assert!(ended(s.rig.kinds(&child).await), "the subagent itself");
    s.rig.call(&child, ThreadMsg::Status).await;
    s.rig.call(&grand, ThreadMsg::Status).await;
    let kinds = s.rig.kinds(&grand).await;
    assert!(ended(kinds.clone()), "it works for ever: {kinds:?}");
    let kinds = s.rig.kinds(&left).await;
    assert!(ended(kinds.clone()), "it works for ever: {kinds:?}");
    // Once is enough.
    s.restart().await;
    s.say("three").await;
    for at in [&child, &grand, &done, &left] {
        let kinds = s.rig.kinds(at).await;
        let ends = kinds.iter().filter(|k| *k == "thread.agent_ended");
        let own = 1 + usize::from(*at == child || *at == done);
        assert_eq!(ends.count(), own, "{at}: {kinds:?}");
    }
}

/// The server dies between a turn and the first word of the next one, and
/// starts again some seconds later.
#[tokio::test]
async fn a_steered_message_lost_with_the_server_is_lacking() {
    let mut s = with_accounts().await;
    s.say("hang:one").await;
    s.steer("two").await;
    let live = s.chats.lock().unwrap().live.clone().unwrap();
    live.queue.lock().unwrap().clear();
    let first = live.hanging.lock().unwrap().take().unwrap();
    live.end(first, TurnStatus::Completed).await;
    s.settle().await;
    s.restart().await;
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    let work = s.id(2);
    s.go(&work).await;
    let lacks = s.state().await.earlier[0].lacks.clone();
    assert!(
        !lacks.is_empty(),
        "nobody answered \"two\", and nothing says so"
    );
}

/// Two messages answered in one turn: the chat has both, and a fork of it
/// lacks nothing.
#[tokio::test]
async fn a_fork_after_a_message_the_turn_took_along_lacks_nothing() {
    let mut s = with_accounts().await;
    s.say("hang:one").await;
    s.steer("two").await;
    let live = s.chats.lock().unwrap().live.clone().unwrap();
    // The program took both into one turn, as Claude Code can.
    live.queue.lock().unwrap().clear();
    let first = live.hanging.lock().unwrap().take().unwrap();
    live.end(first, TurnStatus::Completed).await;
    s.settle().await;
    tokio::time::sleep(Duration::from_millis(5_300)).await;
    s.at = s.fork().await.unwrap();
    let (_, created) = s.entries().await.remove(0);
    let created = t::CreatedEvent::decode(created.as_slice()).unwrap();
    assert_eq!(created.fork_behind, None);
}

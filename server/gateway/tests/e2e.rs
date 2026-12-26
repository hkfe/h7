//! Plan 8 Task 18: the whole path a client takes, end to end. A real Plan 3
//! link with a paired client key (Task 19 admission decides the handshake),
//! the Warden on every envelope, the gateway session, the replicator, and
//! back, over h7-wire's in-memory transport.
//!
//! Layer 1 checks that only paired keys link, that a refused call gets a
//! coded answer (review I16), and that a flaky link (every third send
//! busy) loses no log entry and still converges, on the fake entry source.
//! The load runs (10,000 nodes, 1,000 live updates, a reconnect) and the
//! flaky link over the real `LogStore` are `#[ignore = "nightly"]`. They
//! count operations (deltas, entries); the `LOAD` lines report counts and
//! run time and never assert a time.
//!
//! Waits block on the client's own deliveries (`Collect::wait_until`), not
//! on sleeps: a hang shows as the job's timeout.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod gateway_support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_gateway::codec::{encode, pb};
use h7_gateway::kinds::node_types;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Envelope, Kind, LogEntry, MsgId};
use h7_wire::handshake::{LocalHello, dial_handshake};
use h7_wire::link::{LinkCtx, LinkState, run_link};
use h7_wire::testing::{Collect, fake_transport};
use h7_wire::{WireConfig, WireError};
use prost::Message;
use tokio::sync::mpsc;

use gateway_support::*;

use pb::common as c;
use pb::gateway as g;

async fn server(opts: Opts) -> Served {
    serve_with(Arc::new(fake_transport()), "mem:desk", opts).await
}

/// What the client received, decoded once.
#[derive(Default)]
struct Seen {
    /// Stream items: (the stream's open id, the event).
    events: Vec<(MsgId, g::ServerEvent)>,
    /// Replies and stream closes.
    answers: Vec<Envelope>,
}

struct Client {
    to_server: mpsc::Sender<Envelope>,
    got: Arc<Collect>,
    seen: Mutex<Seen>,
}

async fn connect(s: &Served) -> Client {
    connect_with(s, s.client_key.clone()).await.unwrap()
}

async fn connect_with(s: &Served, key: Arc<Keypair>) -> Result<Client, WireError> {
    let me = a(ME);
    let target = s.endpoint.split_once(':').unwrap().1;
    let mut conn = s.transport.dial(target).await?;
    let hello = LocalHello::client(me.clone(), key);
    let peer = dial_handshake(&mut conn, &hello, Duration::from_secs(5)).await?;
    let got = Collect::new();
    let (to_server, mut submit) = mpsc::channel(256);
    let (g2, ctx) = (got.clone(), LinkCtx::new(me, peer));
    tokio::spawn(async move {
        let cfg = WireConfig::default();
        let mut state = LinkState::new(&cfg);
        run_link(&mut conn, &mut state, &mut submit, &*g2, &cfg, &ctx).await
    });
    Ok(Client {
        to_server,
        got,
        seen: Mutex::new(Seen::default()),
    })
}

impl Client {
    async fn send(&self, kind: Kind, payload: bytes::Bytes) -> MsgId {
        let env = Envelope::new(kind, a(ME), a(GW), payload);
        let id = env.id;
        self.to_server.send(env).await.unwrap();
        id
    }

    async fn open(&self, method: &str, args: impl Message) -> MsgId {
        let call = c::Call {
            target: Some(c::call::Target::Method(method.into())),
            args: args.encode_to_vec(),
        };
        self.send(Kind::StreamOpen, encode(&call)).await
    }

    /// Decodes what arrived since the last call.
    fn drain(&self) {
        let new = self.got.take();
        let mut seen = self.seen.lock().unwrap();
        for e in new {
            match e.kind {
                Kind::StreamChunk => {
                    let Some(cause) = e.cause else { continue };
                    if let Some(c::reply::Result::Ok(b)) =
                        c::Reply::decode(e.payload.clone()).unwrap().result
                    {
                        seen.events
                            .push((cause, g::ServerEvent::decode(b.as_slice()).unwrap()));
                    }
                }
                Kind::Reply | Kind::StreamClose => seen.answers.push(e),
                _ => {}
            }
        }
    }

    /// Waits until `f` holds on what arrived. Blocks on the next delivery
    /// between checks.
    async fn until<T>(&self, mut f: impl FnMut(&Seen) -> Option<T>) -> T {
        loop {
            self.drain();
            if let Some(x) = f(&self.seen.lock().unwrap()) {
                return x;
            }
            self.got.wait_until(1).await;
        }
    }

    fn with<T>(&self, f: impl FnOnce(&Seen) -> T) -> T {
        self.drain();
        f(&self.seen.lock().unwrap())
    }
}

impl Seen {
    fn of(&self, sub: MsgId) -> impl Iterator<Item = &g::ServerEvent> {
        self.events
            .iter()
            .filter(move |(c, _)| *c == sub)
            .map(|(_, e)| e)
    }

    fn batches(&self, sub: MsgId) -> impl Iterator<Item = &g::TreeBatch> {
        self.of(sub).filter_map(|e| e.tree.as_ref())
    }

    /// The `set` deltas of one property of one node type.
    fn sets(&self, sub: MsgId, ty: &str, prop: &str) -> Vec<&g::PropDelta> {
        let n = node_types()
            .unwrap()
            .for_name(ty)
            .unwrap()
            .prop(prop)
            .unwrap()
            .n;
        self.batches(sub)
            .flat_map(|b| b.deltas.iter())
            .filter_map(|d| d.set.as_ref())
            .filter(|s| s.node_type == ty && s.prop == n)
            .collect()
    }

    fn tokens(&self, sub: MsgId) -> Option<u64> {
        self.sets(sub, "Thread", "tokens")
            .last()
            .and_then(|d| d.value.as_ref().and_then(|v| v.uint))
    }

    fn log_seqs(&self, sub: MsgId) -> Vec<u64> {
        self.of(sub)
            .filter_map(|e| e.log.as_ref())
            .flat_map(|b| b.entries.iter())
            .map(|raw| LogEntry::decode(raw).unwrap().seq)
            .collect()
    }

    fn answer(&self, id: MsgId) -> Option<Envelope> {
        self.answers.iter().find(|e| e.cause == Some(id)).cloned()
    }
}

async fn attach(c: &Client) {
    let id = c
        .open(
            "attach",
            g::AttachRequest {
                name: "e2e".into(),
                client_version: "0.6.0".into(),
            },
        )
        .await;
    c.until(|s| s.of(id).find_map(|e| e.attach.clone())).await;
}

/// `rules: 0` with `resume: false`: rules only matter for a resume.
async fn subscribe(c: &Client, marks: Vec<g::Mark>, rules: u32, resume: bool) -> MsgId {
    c.open(
        "tree",
        g::TreeRequest {
            pattern: "thread/**".into(),
            rules,
            marks,
            resume,
        },
    )
    .await
}

fn usage(n: i64) -> Vec<u8> {
    n.to_le_bytes().to_vec()
}

#[tokio::test]
async fn only_a_paired_client_key_links() {
    let s = server(Opts::default()).await;
    let stranger = Arc::new(Keypair::generate(KeyKind::Client).unwrap());
    assert!(connect_with(&s, stranger).await.is_err());
    connect_with(&s, s.client_key.clone()).await.unwrap();
}

#[tokio::test]
async fn a_refused_call_gets_a_coded_answer() {
    let s = server(Opts::default()).await;
    let c = connect(&s).await;
    attach(&c).await;
    // A remote the gateway does not have: refused with a code, never silence.
    let call = c::Call {
        target: Some(c::call::Target::Remote("gateway.nope".into())),
        args: vec![],
    };
    let id = c.send(Kind::Call, encode(&call)).await;
    let answer = c.until(|s| s.answer(id)).await;
    match c::Reply::decode(answer.payload).unwrap().result {
        Some(c::reply::Result::Error(e)) => assert!(e.code.starts_with("h7/"), "{e:?}"),
        other => panic!("not an error: {other:?}"),
    }
}

/// Every third send to the client answers busy. Appends `n` usage entries
/// while a tree and a log subscription are open; every entry arrives once
/// and in order, and the tree ends at the latest total.
async fn flaky_link_run(opts: Opts, n: u64) {
    let s = server(opts).await;
    let t = a(T1);
    let c = connect(&s).await;
    attach(&c).await;
    let sub = subscribe(&c, vec![], 0, false).await;
    let log = c
        .open(
            "log",
            g::LogRequest {
                thread: T1.into(),
                from: None,
            },
        )
        .await;
    for i in 0..n {
        s.log.append(&t, "usage", usage(1)).await;
        s.rep.appended(&t);
        if i % 100 == 0 {
            tokio::task::yield_now().await;
        }
    }
    let seqs = c
        .until(|s| {
            let seqs = s.log_seqs(log);
            (seqs.len() as u64 >= n).then_some(seqs)
        })
        .await;
    assert_eq!(
        seqs,
        (1..=n).collect::<Vec<u64>>(),
        "every entry once, in order"
    );
    c.until(|s| (s.tokens(sub) == Some(n)).then_some(())).await;
    let busy = s.clients.sends.load(std::sync::atomic::Ordering::Relaxed) / opts.flaky.max(1);
    eprintln!("LOAD flaky link: {n} entries arrived in order past about {busy} busy sends");
}

#[tokio::test]
async fn a_flaky_link_loses_no_log_entry_and_the_tree_converges() {
    flaky_link_run(
        Opts {
            flaky: 3,
            real_store: false,
        },
        300,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn a_flaky_link_over_the_real_store_loses_no_log_entry() {
    flaky_link_run(
        Opts {
            flaky: 3,
            real_store: true,
        },
        2_000,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn ten_thousand_nodes_sync_then_live_updates_coalesce() {
    let s = server(Opts::default()).await;
    let t = a(T1);
    for i in 0..10_000 {
        s.log.append(&t, "agent", format!("{i}").into_bytes()).await;
    }
    s.rep.appended(&t);
    let c = connect(&s).await;
    let started = Instant::now();
    attach(&c).await;
    let sub = subscribe(&c, vec![], 0, false).await;
    c.until(|s| (s.sets(sub, "Agent", "status").len() >= 10_000).then_some(()))
        .await;
    let initial = started.elapsed();
    let initial_batches = c.with(|s| s.batches(sub).count());
    let live_start = Instant::now();
    for _ in 0..1_000 {
        s.log.append(&t, "usage", usage(1)).await;
        s.rep.appended(&t);
    }
    c.until(|s| (s.tokens(sub) == Some(1_000)).then_some(()))
        .await;
    let live = live_start.elapsed();
    let sent = c.with(|s| s.sets(sub, "Thread", "tokens").len());
    eprintln!(
        "LOAD initial sync of 10,000 nodes over the wire: {initial_batches} batches in {initial:?}"
    );
    eprintln!("LOAD 1,000 token updates reached the client as {sent} deltas in {live:?}");
    assert!(sent < 1_000, "updates must coalesce, got {sent} deltas");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn a_reconnect_resumes_from_marks_and_sends_only_the_difference() {
    let s = server(Opts::default()).await;
    let t = a(T1);
    for i in 0..1_000 {
        s.log.append(&t, "agent", format!("{i}").into_bytes()).await;
    }
    s.rep.appended(&t);
    let c = connect(&s).await;
    attach(&c).await;
    let sub = subscribe(&c, vec![], 0, false).await;
    c.until(|s| (s.sets(sub, "Agent", "status").len() >= 1_000).then_some(()))
        .await;
    let marks = c
        .until(|s| {
            s.batches(sub)
                .filter(|b| b.live)
                .last()
                .map(|b| b.marks.clone())
                .filter(|m| !m.is_empty())
        })
        .await;
    drop(c);
    // What the server binary does on Plan 3's link-closed event.
    s.gw.client_gone(&a(ME));
    for _ in 0..100 {
        s.log.append(&t, "usage", usage(1)).await;
    }
    s.rep.appended(&t);
    let started = Instant::now();
    let c = connect(&s).await;
    attach(&c).await;
    let again = subscribe(&c, marks, s.rep.rules(), true).await;
    let first = c
        .until(|s| s.batches(again).find(|b| b.live).cloned())
        .await;
    let cost = started.elapsed();
    let resent: usize = c.with(|s| s.batches(again).map(|b| b.deltas.len()).sum());
    eprintln!(
        "LOAD reconnect with 1,000 nodes and 100 missed updates: {resent} deltas in {cost:?}"
    );
    assert!(!first.full, "a resume with valid marks is not a full tree");
    assert!(
        resent < 1_000,
        "a resume never resends the whole subtree, sent {resent}"
    );
}

//! Release scenario "reconnect resume": a server streams envelopes to a
//! client on two lanes over a real loopback WebSocket, the connection dies
//! mid-stream without a clean close, a new one comes up, and delivery
//! resumes exactly once and in order per lane.
//!
//! The wire node, link driver and handshake are still stubs on core-0.6,
//! so this file carries a small link driver of its own: one reader, one
//! writer and one pump task per connection around the merged `Outbox` and
//! `Inbox` (Decision 9: no retransmit timer, unacked envelopes are resent
//! on a new connection after `Outbox::reset`). When Plan 3 Tasks 10 and 11
//! land, the driver here is replaced by `WireNode`; the assertions stay.
//!
//! The same resume over the in-process and pipe transports, and the busy
//! flow control, are h7-wire's own contract and are tested there.
//!
//! Payloads are the recorded Codex app-server events from the Codex
//! backend's fixtures, so the frames carry realistic JSON. Every wait is
//! on a signal (a `watch` channel or a task's end), never a sleep or a
//! timeout: the release job's time slice bounds a hang.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use h7_e2e::{agent, thread};
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::codec;
use h7_wire::inbox::{Deliver, Inbox, Outcome, Refused};
use h7_wire::outbox::Outbox;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{Conn, Listener, Transport, WireConfig};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Envelopes the server streams, split evenly over the two lanes.
const TOTAL: usize = 500;

const TURN: &str =
    include_str!("../../../server/backends/codex/tests/fixtures/codex-0.178.0/turn.jsonl");
const QUESTION: &str =
    include_str!("../../../server/backends/codex/tests/fixtures/codex-0.178.0/question.jsonl");

/// The two senders (one lane each) and the one receiver.
struct Lanes {
    thread: Address,
    agent: Address,
    client: Address,
}

fn lanes() -> Lanes {
    let thread = thread(1).unwrap();
    Lanes {
        agent: agent(&thread, "a").unwrap(),
        thread,
        client: "h7://e2e/box/client/1".parse().unwrap(),
    }
}

/// Recorded Codex events, one JSON object per line.
fn codex_events() -> Vec<Bytes> {
    let events: Vec<Bytes> = TURN
        .lines()
        .chain(QUESTION.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| Bytes::copy_from_slice(l.as_bytes()))
        .collect();
    assert!(events.len() > 10, "the Codex fixtures went missing");
    events
}

/// `TOTAL` event envelopes, alternating between the two lanes, in the order
/// the server queues them.
fn stream(l: &Lanes) -> Vec<Envelope> {
    let events = codex_events();
    (0..TOTAL)
        .map(|i| {
            let from = if i % 2 == 0 { &l.thread } else { &l.agent };
            Envelope::new(
                Kind::Event,
                from.clone(),
                l.client.clone(),
                events[i % events.len()].clone(),
            )
        })
        .collect()
}

/// The client's mailbox: records what it is given, and counts it on a
/// `watch` channel the test waits on.
struct Mailbox {
    got: Mutex<Vec<Envelope>>,
    count: watch::Sender<usize>,
}

impl Mailbox {
    fn new() -> Arc<Mailbox> {
        Arc::new(Mailbox {
            got: Mutex::new(Vec::new()),
            count: watch::Sender::new(0),
        })
    }

    fn got(&self) -> Vec<Envelope> {
        self.got.lock().unwrap().clone()
    }

    async fn wait_for(&self, n: usize) {
        let mut rx = self.count.subscribe();
        rx.wait_for(|c| *c >= n).await.unwrap();
    }
}

impl Deliver for Mailbox {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        self.got.lock().unwrap().push(env);
        self.count.send_modify(|c| *c += 1);
        Ok(())
    }
}

/// One end: its Outbox and Inbox outlive connections (they are the peer
/// link state); `written` logs every envelope id written, per connection.
struct Side {
    name: &'static str,
    outbox: Mutex<Outbox>,
    inbox: Mutex<Inbox>,
    mailbox: Arc<Mailbox>,
    wake: Notify,
    /// The Outbox's pending count, sent after every ack.
    acked: watch::Sender<usize>,
    written: Mutex<Vec<Vec<MsgId>>>,
    faults: Mutex<Vec<String>>,
}

impl Side {
    fn new(name: &'static str, cfg: &WireConfig) -> Arc<Side> {
        Arc::new(Side {
            name,
            outbox: Mutex::new(Outbox::new(cfg)),
            inbox: Mutex::new(Inbox::new(cfg)),
            mailbox: Mailbox::new(),
            wake: Notify::new(),
            acked: watch::Sender::new(usize::MAX),
            written: Mutex::new(Vec::new()),
            faults: Mutex::new(Vec::new()),
        })
    }

    fn push(&self, env: Envelope) {
        self.outbox.lock().unwrap().push(env);
        self.wake.notify_one();
    }

    fn pending(&self) -> usize {
        self.outbox.lock().unwrap().pending()
    }

    /// Waits until every envelope pushed has been acked.
    async fn drained(&self) {
        let mut rx = self.acked.subscribe();
        rx.wait_for(|pending| *pending == 0).await.unwrap();
    }

    fn fault(&self, what: String) {
        self.faults
            .lock()
            .unwrap()
            .push(format!("{}: {what}", self.name));
    }
}

/// The tasks driving one connection for one side. Dropping the conn halves
/// (by aborting the tasks that own them) is the unclean close: no close
/// frame, no end-of-stream marker.
struct Link {
    tasks: Vec<JoinHandle<()>>,
}

impl Link {
    fn start(side: &Arc<Side>, conn: Conn) -> Link {
        let Conn {
            mut tx,
            mut rx,
            info: _,
            guard,
        } = conn;
        let (out, mut queue) = mpsc::unbounded_channel::<Envelope>();
        let conn_no = {
            let mut written = side.written.lock().unwrap();
            written.push(Vec::new());
            written.len() - 1
        };

        // Writer: the only owner of `tx`, so the reader never waits on a
        // write and the two ends cannot block each other.
        let s = side.clone();
        let writer = tokio::spawn(async move {
            let _guard = guard;
            while let Some(env) = queue.recv().await {
                // Logged before the send, so an ack can never be seen
                // before its envelope is logged as written.
                if !codec::is_control(env.kind) {
                    s.written.lock().unwrap()[conn_no].push(env.id);
                }
                if tx.send(env).await.is_err() {
                    return;
                }
            }
        });

        // Reader: acks and busies go to the Outbox, data to the Inbox,
        // whose reply goes back through the writer.
        let s = side.clone();
        let replies = out.clone();
        let reader = tokio::spawn(async move {
            loop {
                let env = match rx.recv().await {
                    Ok(Some(env)) => env,
                    Ok(None) | Err(_) => return,
                };
                let now = Instant::now();
                match env.kind {
                    Kind::Ack => {
                        let pending = {
                            let mut ob = s.outbox.lock().unwrap();
                            if let Some(id) = env.cause {
                                ob.on_ack(id);
                            }
                            ob.pending()
                        };
                        s.acked.send_replace(pending);
                        s.wake.notify_one();
                    }
                    Kind::Busy => {
                        match codec::busy_retry_after(&env) {
                            Ok(after) => {
                                if let Some(id) = env.cause {
                                    s.outbox.lock().unwrap().on_busy(id, after, now);
                                }
                            }
                            Err(e) => s.fault(format!("bad busy: {e}")),
                        }
                        s.wake.notify_one();
                    }
                    _ => {
                        let (reply, outcome) =
                            s.inbox.lock().unwrap().receive(env, &*s.mailbox, now);
                        if outcome == Outcome::Overrun {
                            s.fault("inbox overrun: the sender ignored busy".into());
                            return;
                        }
                        if replies.send(reply).is_err() {
                            return;
                        }
                    }
                }
            }
        });

        // Pump: moves whatever the Outbox releases (credit, busy pauses)
        // to the writer, then waits until woken or the next pause ends.
        let s = side.clone();
        let pump = tokio::spawn(async move {
            loop {
                let (batch, deadline) = {
                    let mut ob = s.outbox.lock().unwrap();
                    let batch = ob.poll_send(Instant::now());
                    (batch, ob.next_deadline())
                };
                for env in batch {
                    if out.send(env).is_err() {
                        return;
                    }
                }
                match deadline {
                    Some(t) => {
                        tokio::select! {
                            () = s.wake.notified() => {}
                            () = tokio::time::sleep_until(t) => {}
                        }
                    }
                    None => s.wake.notified().await,
                }
            }
        });

        Link {
            tasks: vec![writer, reader, pump],
        }
    }

    /// Drops the connection without a clean close and waits until none of
    /// its tasks can touch the Outbox or Inbox again, so a stale envelope
    /// from the old connection cannot interleave with the new one.
    async fn kill(self) {
        for t in &self.tasks {
            t.abort();
        }
        for t in self.tasks {
            let _ = t.await;
        }
    }
}

/// A WebSocket transport listening on a free loopback port.
async fn listen(cfg: &WireConfig) -> (Arc<dyn Transport>, Box<dyn Listener>) {
    let t: Arc<dyn Transport> = Arc::new(WsTransport::new(cfg.max_frame));
    let listener = t.listen("127.0.0.1:0").await.unwrap();
    (t, listener)
}

/// Accepts and dials one connection: (server end, client end).
async fn connect(t: &Arc<dyn Transport>, listener: &mut Box<dyn Listener>) -> (Conn, Conn) {
    let endpoint = listener.local_endpoint();
    let (_, target) = split_endpoint(&endpoint).unwrap();
    let target = target.to_owned();
    let (accepted, dialed) = tokio::join!(listener.accept(), t.dial(&target));
    (accepted.unwrap(), dialed.unwrap())
}

/// Ids per sender, in order.
fn per_lane(envs: &[Envelope]) -> HashMap<Address, Vec<MsgId>> {
    let mut lanes: HashMap<Address, Vec<MsgId>> = HashMap::new();
    for e in envs {
        lanes.entry(e.from.clone()).or_default().push(e.id);
    }
    lanes
}

/// Each id arrived exactly once, unchanged, and in queue order per lane.
fn assert_exactly_once_in_order(sent: &[Envelope], got: &[Envelope]) {
    let mut seen = HashSet::new();
    for e in got {
        assert!(seen.insert(e.id), "{} delivered twice", e.id);
    }
    assert_eq!(got.len(), sent.len(), "delivered count");
    let by_id: HashMap<MsgId, &Envelope> = sent.iter().map(|e| (e.id, e)).collect();
    for e in got {
        let original = by_id
            .get(&e.id)
            .unwrap_or_else(|| panic!("unknown id {}", e.id));
        assert_eq!(*original, e, "envelope changed in transit");
    }
    assert_eq!(per_lane(got), per_lane(sent), "per-lane order");
}

fn assert_no_faults(sides: [&Side; 2]) {
    for s in sides {
        let faults = s.faults.lock().unwrap();
        assert!(faults.is_empty(), "{faults:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn a_dropped_websocket_resumes_exactly_once_and_in_order_per_lane() {
    let cfg = WireConfig::default();
    let l = lanes();
    let (t, mut listener) = listen(&cfg).await;
    let server = Side::new("server", &cfg);
    let client = Side::new("client", &cfg);

    let sent = stream(&l);
    let (s_conn, c_conn) = connect(&t, &mut listener).await;
    let s_link = Link::start(&server, s_conn);
    let c_link = Link::start(&client, c_conn);
    for e in &sent {
        server.push(e.clone());
    }

    // Halfway, both ends lose the connection at once: no close frame, no
    // end-of-stream marker, acks and envelopes in flight are lost.
    client.mailbox.wait_for(TOTAL / 2).await;
    c_link.kill().await;
    s_link.kill().await;
    let before = client.mailbox.got().len();
    let (unacked, pending_at_cut) = {
        let ob = server.outbox.lock().unwrap();
        (
            ob.inflight(&l.thread, &l.client) + ob.inflight(&l.agent, &l.client),
            ob.pending(),
        )
    };
    assert!(before < TOTAL, "the cut came after the end");
    assert!(pending_at_cut > 0, "nothing left to resume");

    // Reconnect and resume: unacked envelopes go again on the new conn.
    let (s_conn, c_conn) = connect(&t, &mut listener).await;
    server.outbox.lock().unwrap().reset();
    client.outbox.lock().unwrap().reset();
    let s_link = Link::start(&server, s_conn);
    let c_link = Link::start(&client, c_conn);
    server.wake.notify_one();

    // Every envelope acked: each resent copy was acked on the new conn,
    // so the client has seen (and deduped) all of them by now.
    client.mailbox.wait_for(TOTAL).await;
    server.drained().await;
    s_link.kill().await;
    c_link.kill().await;

    let got = client.mailbox.got();
    assert_exactly_once_in_order(&sent, &got);
    assert_eq!(server.pending(), 0, "server pending");
    assert_eq!(client.pending(), 0, "client pending");
    assert!(server.mailbox.got().is_empty(), "the server got data");
    assert_no_faults([&server, &client]);

    // Every envelope unacked at the cut was written again on the new conn.
    let written = server.written.lock().unwrap().clone();
    assert_eq!(written.len(), 2, "two connections");
    let first: HashSet<MsgId> = written[0].iter().copied().collect();
    let resent = written[1].iter().filter(|id| first.contains(id)).count();
    assert!(
        resent <= unacked,
        "{unacked} unacked at the cut, {resent} resent"
    );
    let stats = client.inbox.lock().unwrap().stats();
    assert_eq!(stats.delivered as usize, TOTAL, "inbox delivered");
    assert!(
        stats.duplicates as usize <= resent,
        "more duplicates than resends"
    );
}

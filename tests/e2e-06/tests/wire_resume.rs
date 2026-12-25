//! Scenario "reconnect resume": a server streams envelopes to a client on
//! two lanes over a real transport (in-process, local pipe, WebSocket), the
//! connection dies mid-stream without a clean close, a new one comes up,
//! and delivery resumes exactly once and in order per lane.
//!
//! The wire node, link driver and handshake are still stubs on core-0.6,
//! so this file carries a small link driver of its own: one reader, one
//! writer and one pump task per connection around the merged `Outbox` and
//! `Inbox` (Decision 9: no retransmit timer, unacked envelopes are resent
//! on a new connection after `Outbox::reset`). When Plan 3 Tasks 10 and 11
//! land, the driver here is replaced by `WireNode`; the assertions stay.
//!
//! Payloads are the recorded Codex app-server events from the Codex
//! backend's fixtures, so the frames carry realistic JSON.
//!
//! Every await is bounded (`step`) and each scenario runs under one overall
//! timeout (`WHOLE`), so a stuck delivery fails with a message instead of
//! hanging the run.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_e2e::{Home, agent, thread};
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::codec;
use h7_wire::frame::write_frame;
use h7_wire::inbox::{Deliver, Inbox, Outcome, Refused};
use h7_wire::json;
use h7_wire::outbox::Outbox;
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{Conn, Listener, Transport, WireConfig};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Envelopes the server streams, split evenly over the two lanes.
const TOTAL: usize = 500;
/// Longest any single await may take.
const STEP: Duration = Duration::from_secs(30);
/// Longest one scenario on one transport may take.
const WHOLE: Duration = Duration::from_secs(120);

const TURN: &str =
    include_str!("../../../server/backends/codex/tests/fixtures/codex-0.178.0/turn.jsonl");
const QUESTION: &str =
    include_str!("../../../server/backends/codex/tests/fixtures/codex-0.178.0/question.jsonl");

#[derive(Clone, Copy, Debug)]
enum Wire {
    Mem,
    Pipe,
    Ws,
}

const WIRES: [Wire; 3] = [Wire::Mem, Wire::Pipe, Wire::Ws];

/// Awaits `f` for at most `STEP`, failing the test with `what`.
async fn step<T>(what: &str, f: impl Future<Output = T>) -> T {
    match tokio::time::timeout(STEP, f).await {
        Ok(v) => v,
        Err(_) => panic!("timed out after {STEP:?}: {what}"),
    }
}

/// Polls `check` every few milliseconds until it holds, for at most `STEP`.
async fn until(what: &str, mut check: impl FnMut() -> bool) {
    step(what, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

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

/// The client's mailbox: records what it is given. While `gate` names a
/// sender, envelopes from it are refused with `retry_after`.
struct Mailbox {
    got: Mutex<Vec<Envelope>>,
    count: watch::Sender<usize>,
    gate: Mutex<Option<(Address, Duration)>>,
    refusals: AtomicUsize,
}

impl Mailbox {
    fn new() -> Arc<Mailbox> {
        Arc::new(Mailbox {
            got: Mutex::new(Vec::new()),
            count: watch::Sender::new(0),
            gate: Mutex::new(None),
            refusals: AtomicUsize::new(0),
        })
    }

    fn got(&self) -> Vec<Envelope> {
        self.got.lock().unwrap().clone()
    }

    fn count_from(&self, sender: &Address) -> usize {
        self.got
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.from == *sender)
            .count()
    }

    async fn wait_for(&self, n: usize, what: &str) {
        let mut rx = self.count.subscribe();
        step(what, rx.wait_for(|c| *c >= n)).await.unwrap();
    }
}

impl Deliver for Mailbox {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        if let Some((sender, retry_after)) = &*self.gate.lock().unwrap()
            && env.from == *sender
        {
            self.refusals.fetch_add(1, Ordering::SeqCst);
            return Err(Refused {
                env,
                retry_after: *retry_after,
            });
        }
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
                let id = env.id;
                let data = !codec::is_control(env.kind);
                if tx.send(env).await.is_err() {
                    return;
                }
                if data {
                    s.written.lock().unwrap()[conn_no].push(id);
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
                        if let Some(id) = env.cause {
                            s.outbox.lock().unwrap().on_ack(id);
                        }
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
        // to the writer, then sleeps until woken or the next pause ends.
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
            let _ = step("a killed link task to stop", t).await;
        }
    }
}

/// A listening transport and the endpoint to dial. The Home keeps the
/// pipe's socket folder alive on Unix.
async fn listen(
    wire: Wire,
    home: &Home,
    cfg: &WireConfig,
) -> (Arc<dyn Transport>, Box<dyn Listener>) {
    let (t, at): (Arc<dyn Transport>, String) = match wire {
        Wire::Mem => (
            Arc::new(MemTransport::new(cfg.conn_buffer)),
            "e2e-server".into(),
        ),
        Wire::Pipe => (Arc::new(PipeTransport::new(cfg.max_frame)), pipe_at(home)),
        Wire::Ws => (
            Arc::new(WsTransport::new(cfg.max_frame)),
            "127.0.0.1:0".into(),
        ),
    };
    let listener = step("listen", t.listen(&at)).await.unwrap();
    (t, listener)
}

#[cfg(unix)]
fn pipe_at(home: &Home) -> String {
    home.path()
        .join("run")
        .join("wire.sock")
        .to_string_lossy()
        .into_owned()
}

/// Windows named pipes live in one machine-wide namespace, not a folder;
/// the name is unique per process and Home.
#[cfg(windows)]
fn pipe_at(home: &Home) -> String {
    let leaf = home
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("h7-e2e-wire-{}-{leaf}", std::process::id())
}

/// Accepts and dials one connection: (server end, client end).
async fn connect(t: &Arc<dyn Transport>, listener: &mut Box<dyn Listener>) -> (Conn, Conn) {
    let endpoint = listener.local_endpoint();
    let (_, target) = split_endpoint(&endpoint).unwrap();
    let target = target.to_owned();
    let (accepted, dialed) = step("connect", async {
        tokio::join!(listener.accept(), t.dial(&target))
    })
    .await;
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
fn assert_exactly_once_in_order(wire: Wire, sent: &[Envelope], got: &[Envelope]) {
    let mut seen = HashSet::new();
    for e in got {
        assert!(seen.insert(e.id), "{wire:?}: {} delivered twice", e.id);
    }
    assert_eq!(got.len(), sent.len(), "{wire:?}: delivered count");
    let by_id: HashMap<MsgId, &Envelope> = sent.iter().map(|e| (e.id, e)).collect();
    for e in got {
        let original = by_id
            .get(&e.id)
            .unwrap_or_else(|| panic!("{wire:?}: unknown id {}", e.id));
        assert_eq!(*original, e, "{wire:?}: envelope changed in transit");
    }
    assert_eq!(per_lane(got), per_lane(sent), "{wire:?}: per-lane order");
}

/// Every envelope, framed as on a byte link, dumps to its canonical JSON
/// line, and the line parses and undumps back to the same envelope and
/// the same frame bytes.
fn assert_dumps_canonically(wire: Wire, envs: &[Envelope], cfg: &WireConfig) {
    let mut frames = Vec::new();
    for e in envs {
        write_frame(&mut frames, &codec::encode(e)).unwrap();
    }
    let mut out = Vec::new();
    let n = json::dump(frames.as_slice(), &mut out, cfg.max_frame).unwrap();
    assert_eq!(n as usize, envs.len(), "{wire:?}: dump count");
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), envs.len(), "{wire:?}: one line per frame");
    for (line, e) in lines.iter().zip(envs) {
        assert_eq!(*line, e.to_canonical_json(), "{wire:?}: dump of {}", e.id);
        let back = Envelope::from_canonical_json(line).unwrap();
        assert_eq!(back, *e, "{wire:?}: parse of {}", e.id);
        assert_eq!(
            back.to_canonical_json(),
            *line,
            "{wire:?}: not canonical: {line}"
        );
    }
    let mut again = Vec::new();
    let m = json::undump(text.as_bytes(), &mut again).unwrap();
    assert_eq!(m as usize, envs.len(), "{wire:?}: undump count");
    assert_eq!(again, frames, "{wire:?}: undump frames");
}

fn assert_no_faults(wire: Wire, sides: [&Side; 2]) {
    for s in sides {
        let faults = s.faults.lock().unwrap();
        assert!(faults.is_empty(), "{wire:?}: {faults:?}");
    }
}

async fn resume(wire: Wire) {
    let cfg = WireConfig::default();
    let home = Home::new().unwrap();
    let l = lanes();
    let (t, mut listener) = listen(wire, &home, &cfg).await;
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
    client.mailbox.wait_for(TOTAL / 2, "the first half").await;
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
    assert!(before < TOTAL, "{wire:?}: the cut came after the end");
    assert!(pending_at_cut > 0, "{wire:?}: nothing left to resume");

    // Reconnect and resume: unacked envelopes go again on the new conn.
    let (s_conn, c_conn) = connect(&t, &mut listener).await;
    server.outbox.lock().unwrap().reset();
    client.outbox.lock().unwrap().reset();
    let s_link = Link::start(&server, s_conn);
    let c_link = Link::start(&client, c_conn);
    server.wake.notify_one();

    client.mailbox.wait_for(TOTAL, "the second half").await;
    until("the server outbox to drain", || server.pending() == 0).await;
    // Late duplicates of the resent window must still be deduped.
    tokio::time::sleep(Duration::from_millis(50)).await;
    s_link.kill().await;
    c_link.kill().await;

    let got = client.mailbox.got();
    assert_exactly_once_in_order(wire, &sent, &got);
    assert_eq!(server.pending(), 0, "{wire:?}: server pending");
    assert_eq!(client.pending(), 0, "{wire:?}: client pending");
    assert!(
        server.mailbox.got().is_empty(),
        "{wire:?}: the server got data"
    );
    assert_no_faults(wire, [&server, &client]);

    // Every envelope unacked at the cut was written again on the new conn.
    let written = server.written.lock().unwrap().clone();
    assert_eq!(written.len(), 2, "{wire:?}: two connections");
    let first: HashSet<MsgId> = written[0].iter().copied().collect();
    let resent = written[1].iter().filter(|id| first.contains(id)).count();
    assert!(
        resent <= unacked,
        "{wire:?}: {unacked} unacked at the cut, {resent} resent"
    );
    let stats = client.inbox.lock().unwrap().stats();
    assert_eq!(stats.delivered as usize, TOTAL, "{wire:?}: inbox delivered");
    assert!(
        stats.duplicates as usize <= resent,
        "{wire:?}: more duplicates than resends"
    );
    eprintln!(
        "wire_resume {wire:?}: cut at {before}/{TOTAL}, {unacked} unacked, {resent} resent, {} deduped",
        stats.duplicates
    );

    assert_dumps_canonically(wire, &got, &cfg);
}

/// The client refuses the agent lane (busy with `retry_after`); the server
/// holds that lane back and keeps streaming the thread lane; once the
/// mailbox has room again the agent lane finishes in order.
async fn busy(wire: Wire) {
    let cfg = WireConfig::default();
    let home = Home::new().unwrap();
    let l = lanes();
    let (t, mut listener) = listen(wire, &home, &cfg).await;
    let server = Side::new("server", &cfg);
    let client = Side::new("client", &cfg);
    let retry_after = Duration::from_millis(100);
    *client.mailbox.gate.lock().unwrap() = Some((l.agent.clone(), retry_after));

    let sent = stream(&l);
    let (s_conn, c_conn) = connect(&t, &mut listener).await;
    let s_link = Link::start(&server, s_conn);
    let c_link = Link::start(&client, c_conn);
    let gated_at = Instant::now();
    for e in &sent {
        server.push(e.clone());
    }

    // The thread lane flows to the end while the agent lane is refused.
    client.mailbox.wait_for(TOTAL / 2, "the thread lane").await;
    until("the thread lane acks", || server.pending() == TOTAL / 2).await;
    tokio::time::sleep(retry_after * 4).await;
    let refusals = client.mailbox.refusals.load(Ordering::SeqCst);
    let held_for = gated_at.elapsed();
    assert_eq!(
        client.mailbox.count_from(&l.thread),
        TOTAL / 2,
        "{wire:?}: thread lane"
    );
    assert_eq!(
        client.mailbox.count_from(&l.agent),
        0,
        "{wire:?}: agent lane got through a busy"
    );
    assert!(refusals >= 1, "{wire:?}: the mailbox never refused");
    // The Outbox holds the lane for `retry_after` after each busy, so the
    // refused head comes back at most once per `retry_after`.
    let most = (held_for.as_millis() / retry_after.as_millis()) as usize + 3;
    assert!(
        refusals <= most,
        "{wire:?}: {refusals} retries in {held_for:?}: the lane was not held back"
    );
    {
        let ob = server.outbox.lock().unwrap();
        assert_eq!(ob.pending(), TOTAL / 2, "{wire:?}: agent lane pending");
        assert_eq!(
            ob.inflight(&l.thread, &l.client),
            0,
            "{wire:?}: thread lane inflight"
        );
        assert!(
            ob.inflight(&l.agent, &l.client) > 0,
            "{wire:?}: agent lane inflight"
        );
    }

    // Room again: the agent lane resumes from the refused envelope.
    *client.mailbox.gate.lock().unwrap() = None;
    client
        .mailbox
        .wait_for(TOTAL, "the agent lane after the busy")
        .await;
    until("the server outbox to drain", || server.pending() == 0).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    s_link.kill().await;
    c_link.kill().await;

    let got = client.mailbox.got();
    assert_exactly_once_in_order(wire, &sent, &got);
    assert_no_faults(wire, [&server, &client]);
    let stats = client.inbox.lock().unwrap().stats();
    assert!(
        stats.refused as usize >= refusals,
        "{wire:?}: inbox refusals"
    );
    eprintln!(
        "wire_busy {wire:?}: {refusals} head retries in {held_for:?}, {} busies sent",
        stats.refused
    );
    assert_dumps_canonically(wire, &got, &cfg);
}

async fn bounded(what: String, f: impl Future<Output = ()>) {
    if tokio::time::timeout(WHOLE, f).await.is_err() {
        panic!("{what} did not finish within {WHOLE:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_connection_resumes_exactly_once_on_every_transport() {
    for wire in WIRES {
        bounded(format!("resume over {wire:?}"), resume(wire)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_holds_back_one_lane_while_the_other_flows_on_every_transport() {
    for wire in WIRES {
        bounded(format!("busy over {wire:?}"), busy(wire)).await;
    }
}

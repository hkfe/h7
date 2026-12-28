//! Task 5 gateway tests: the derived state tree, subscriptions with
//! snapshot then live deltas, reconnect catch-up, slow-client coalescing,
//! and WS and pipe parity.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use serde_json::{Value, json};
use spike_core::{Address, BoxFut, Hash, LogStore, entry_hash, pb};
use spike_gateway::client::{CLIENT_ADDR, Client};
use spike_gateway::{Delta, GATEWAY_ADDR, Gateway, GatewayConfig, MAX_FRAME, StateTree};
use tokio::net::{TcpListener, TcpSocket};
use tokio::time::timeout;
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};

const WAIT: Duration = Duration::from_secs(5);

/// In-memory `LogStore` with a real hash chain.
#[derive(Default)]
struct MemStore {
    logs: Mutex<HashMap<Address, Vec<pb::LogEntry>>>,
}

impl LogStore for MemStore {
    fn append(
        &self,
        thread: &Address,
        kind: &str,
        cause: &[u8],
        payload: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        let mut logs = self.logs.lock().unwrap();
        let log = logs.entry(thread.clone()).or_default();
        let prev_hash = log.last().map(entry_hash).unwrap_or([0; 32]);
        let seq = log.len() as u64 + 1;
        log.push(pb::LogEntry {
            seq,
            prev_hash: prev_hash.to_vec(),
            time_ms: 0,
            cause: cause.to_vec(),
            actor: thread.to_string(),
            kind: kind.to_owned(),
            taint: 0,
            payload,
        });
        Box::pin(async move { Ok(seq) })
    }

    fn since(
        &self,
        thread: &Address,
        seq: u64,
        hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        let logs = self.logs.lock().unwrap();
        let log = logs.get(thread).cloned().unwrap_or_default();
        let out = if seq == 0 {
            Ok(log)
        } else {
            match log.get(seq as usize - 1) {
                Some(e) if entry_hash(e) == hash => Ok(log[seq as usize..].to_vec()),
                _ => Err(anyhow::anyhow!("hash mismatch")),
            }
        };
        Box::pin(async move { out })
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        let logs = self.logs.lock().unwrap();
        let head = logs
            .get(thread)
            .and_then(|l| l.last())
            .map(|e| (e.seq, entry_hash(e)))
            .unwrap_or((0, [0; 32]));
        Box::pin(async move { Ok(head) })
    }

    fn flush(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn th(id: u32) -> Address {
    format!("h7://me/box/thread/{id}").parse().unwrap()
}

fn entry(seq: u64, kind: &str, payload: &str) -> pb::LogEntry {
    pb::LogEntry {
        seq,
        prev_hash: vec![0; 32],
        time_ms: 0,
        cause: vec![],
        actor: String::new(),
        kind: kind.to_owned(),
        taint: 0,
        payload: payload.as_bytes().to_vec(),
    }
}

type Folded = HashMap<(String, String), Value>;

fn fold(map: &mut Folded, d: &Delta) {
    map.insert((d.addr.clone(), d.prop.clone()), d.value.clone());
}

fn folded(deltas: &[Delta]) -> Folded {
    let mut map = Folded::new();
    for d in deltas {
        fold(&mut map, d);
    }
    map
}

fn get<'a>(map: &'a Folded, addr: &Address, prop: &str) -> Option<&'a Value> {
    map.get(&(addr.to_string(), prop.to_owned()))
}

fn gateway(cfg: GatewayConfig) -> Gateway {
    Gateway::with_config(Arc::new(MemStore::default()), cfg)
}

async fn serve_ws(gw: &Gateway) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let gw = gw.clone();
    tokio::spawn(async move { gw.serve_ws_listener(listener).await });
    addr
}

fn pipe_name() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!(
        "h7-spike-gw-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

async fn serve_pipe(gw: &Gateway) -> String {
    let name = pipe_name();
    let (gw, n) = (gw.clone(), name.clone());
    tokio::spawn(async move { gw.serve_pipe(&n).await });
    name
}

async fn connect_pipe(name: &str) -> Client {
    for _ in 0..100 {
        if let Ok(c) = Client::connect_pipe(name).await {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("pipe {name} never came up");
}

async fn next(c: &mut Client) -> Delta {
    timeout(WAIT, c.next_delta())
        .await
        .expect("timed out waiting for a delta")
        .unwrap()
}

async fn take(c: &mut Client, n: u64) -> Vec<Delta> {
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(next(c).await);
    }
    out
}

fn assert_increasing(deltas: &[Delta]) {
    for w in deltas.windows(2) {
        assert!(w[0].seq < w[1].seq, "seq not increasing: {w:?}");
    }
}

#[test]
fn tree_derives_props() {
    let mut tree = StateTree::default();
    let t = th(1);
    let mut all = Vec::new();
    for e in [
        entry(1, "send", ""),
        entry(2, "send", ""),
        entry(3, "tokens", r#"{"n":120}"#),
        entry(4, "tokens", "30"),
        entry(5, "subagent_start", r#"{"id":"7"}"#),
        entry(6, "tool_call", r#"{"name":"Bash"}"#),
        entry(7, "subagent_end", r#"{"id":"7"}"#),
        entry(8, "turn_end", ""),
    ] {
        all.extend(tree.apply(&t, &e));
    }
    assert_increasing(&all);
    let map = folded(&tree.snapshot("**"));
    assert_eq!(get(&map, &t, "status"), Some(&json!("idle")));
    assert_eq!(get(&map, &t, "messages"), Some(&json!(2)));
    assert_eq!(get(&map, &t, "tokens"), Some(&json!(150)));
    assert_eq!(
        get(&map, &t.child("agent", "7"), "status"),
        Some(&json!("done"))
    );
    assert_eq!(map.len(), 4);
    // At-least-once delivery: an entry seen again yields nothing.
    assert!(tree.apply(&t, &entry(2, "send", "")).is_empty());
    // A second send while running changes messages but not status.
    let d = tree.apply(&t, &entry(9, "send", ""));
    let d2 = tree.apply(&t, &entry(10, "send", ""));
    assert_eq!(d.len(), 2);
    assert_eq!(d2.len(), 1);
    assert_eq!(d2[0].prop, "messages");
    assert_eq!(tree.version(), d2[0].seq);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribe_gets_snapshot_then_live() {
    let gw = gateway(GatewayConfig::default());
    let addr = serve_ws(&gw).await;
    let t = th(42);
    gw.publish(&t, &entry(1, "send", ""));
    gw.publish(&t, &entry(2, "tokens", r#"{"n":5}"#));

    let mut c = Client::connect_ws(addr).await.unwrap();
    let reply = c.subscribe("thread/42/**", 0, 0).await.unwrap();
    assert_eq!(reply.count, 3);
    assert_eq!(reply.seq, gw.version());
    let snap = take(&mut c, reply.count).await;
    assert_increasing(&snap);
    let map = folded(&snap);
    assert_eq!(get(&map, &t, "status"), Some(&json!("running")));
    assert_eq!(get(&map, &t, "messages"), Some(&json!(1)));
    assert_eq!(get(&map, &t, "tokens"), Some(&json!(5)));

    gw.publish(&t, &entry(3, "turn_end", ""));
    let live = next(&mut c).await;
    assert_eq!(live.addr, t.to_string());
    assert_eq!(live.prop, "status");
    assert_eq!(live.value, json!("idle"));
    assert!(snap.iter().all(|d| d.seq < live.seq));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pattern_filters_other_threads() {
    let gw = gateway(GatewayConfig::default());
    let addr = serve_ws(&gw).await;
    let mut c = Client::connect_ws(addr).await.unwrap();
    assert_eq!(c.subscribe("thread/42/**", 0, 0).await.unwrap().count, 0);

    let (t42, t43) = (th(42), th(43));
    gw.publish(&t43, &entry(1, "send", ""));
    gw.publish(&t43, &entry(2, "subagent_start", r#"{"id":"x"}"#));
    gw.publish(&t42, &entry(1, "send", ""));
    gw.publish(&t42, &entry(2, "subagent_start", r#"{"id":"y"}"#));
    gw.publish(&t42, &entry(3, "turn_end", ""));

    let mut seen = Vec::new();
    loop {
        let d = next(&mut c).await;
        let done = d.addr == t42.to_string() && d.value == json!("idle");
        seen.push(d);
        if done {
            break;
        }
    }
    let prefix = t42.to_string();
    assert!(seen.iter().all(|d| d.addr.starts_with(&prefix)), "{seen:?}");
    let agent = t42.child("agent", "y").to_string();
    assert!(seen.iter().any(|d| d.addr == agent));
    assert_increasing(&seen);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_with_last_seq_gets_only_new() {
    let gw = gateway(GatewayConfig::default());
    let addr = serve_ws(&gw).await;
    let t = th(42);
    for e in [
        entry(1, "send", ""),
        entry(2, "tokens", r#"{"n":5}"#),
        entry(3, "turn_end", ""),
        entry(4, "send", ""),
        entry(5, "tokens", "7"),
    ] {
        gw.publish(&t, &e);
    }

    let mut c = Client::connect_ws(addr).await.unwrap();
    let reply = c.subscribe("thread/42/**", 0, 0).await.unwrap();
    let epoch = reply.epoch;
    assert_eq!(epoch, gw.epoch());
    assert_eq!(reply.count, 3);
    let snap = take(&mut c, reply.count).await;
    let m = snap.iter().map(|d| d.seq).max().unwrap();
    drop(c);

    gw.publish(&t, &entry(6, "tokens", r#"{"n":1}"#));
    gw.publish(&t, &entry(7, "subagent_start", r#"{"id":"a"}"#));

    let mut c = Client::connect_ws(addr).await.unwrap();
    let reply = c.subscribe("thread/42/**", m, epoch).await.unwrap();
    assert_eq!(reply.count, 2);
    let new = take(&mut c, reply.count).await;
    assert!(new.iter().all(|d| d.seq > m), "{new:?}");
    let map = folded(&new);
    assert_eq!(get(&map, &t, "tokens"), Some(&json!(13)));
    assert_eq!(
        get(&map, &t.child("agent", "a"), "status"),
        Some(&json!("running"))
    );

    let mut c = Client::connect_ws(addr).await.unwrap();
    let reply = c.subscribe("thread/42/**", 0, 0).await.unwrap();
    let full = gw.snapshot("thread/42/**");
    assert_eq!(reply.count, full.len() as u64);
    assert_eq!(folded(&take(&mut c, reply.count).await), folded(&full));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_client_coalesces_not_grows() {
    const CAP: usize = 32;
    const SENDS: u64 = 200_000;
    const AGENTS: u64 = 100;
    let gw = gateway(GatewayConfig {
        session_queue: CAP,
        ..GatewayConfig::default()
    });
    let addr = serve_ws(&gw).await;
    let sock = TcpSocket::new_v4().unwrap();
    sock.set_recv_buffer_size(4096).unwrap();
    let tcp = sock.connect(addr).await.unwrap();
    let mut c = Client::ws_over(tcp).await.unwrap();
    assert_eq!(c.subscribe("**", 0, 0).await.unwrap().count, 0);

    // The client stops reading: the writer parks on a full socket.
    let t = th(1);
    let mut seq = 0;
    for _ in 0..SENDS {
        seq += 1;
        gw.publish(&t, &entry(seq, "send", ""));
    }
    for id in 0..AGENTS {
        seq += 1;
        gw.publish(
            &t,
            &entry(seq, "subagent_start", &format!(r#"{{"id":"{id}"}}"#)),
        );
    }
    seq += 1;
    gw.publish(&t, &entry(seq, "turn_end", ""));

    let stats = gw.stats();
    println!("slow client stats: {stats:?}");
    assert!(stats.queue_high_water <= CAP, "{stats:?}");
    assert!(stats.queue_high_water > 0, "{stats:?}");
    // 100 new agent keys cannot fit a CAP-32 queue: only a parked writer
    // makes the session overflow into a resync.
    assert!(stats.resyncs > 0, "{stats:?}");

    // On read, the latest values are all there.
    let mut map = Folded::new();
    let mut last = 0;
    let complete = |map: &Folded| {
        get(map, &t, "messages") == Some(&json!(SENDS))
            && get(map, &t, "status") == Some(&json!("idle"))
            && (0..AGENTS).all(|id| {
                get(map, &t.child("agent", &id.to_string()), "status") == Some(&json!("running"))
            })
    };
    let mut received = 0u64;
    while !complete(&map) {
        let d = next(&mut c).await;
        assert!(d.seq > last, "seq went back: {} after {last}", d.seq);
        last = d.seq;
        fold(&mut map, &d);
        received += 1;
    }
    assert_eq!(last, gw.version());
    assert!(gw.stats().queue_high_water <= CAP);
    // Uncoalesced this would be over 200,000 events (one per send); what
    // does arrive is what the socket buffers took before the writer parked.
    println!("slow client received {received} deltas");
    assert!(received < SENDS / 4, "received {received} deltas");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pipe_and_ws_see_same_deltas() {
    let gw = gateway(GatewayConfig::default());
    let addr = serve_ws(&gw).await;
    let name = serve_pipe(&gw).await;
    let mut ws = Client::connect_ws(addr).await.unwrap();
    let mut pipe = connect_pipe(&name).await;
    assert_eq!(ws.subscribe("**", 0, 0).await.unwrap().count, 0);
    assert_eq!(pipe.subscribe("**", 0, 0).await.unwrap().count, 0);

    let (a, b) = (th(1), th(2));
    let mut seqs = HashMap::new();
    let mut push = |t: &Address, kind: &str, payload: &str| {
        let s = seqs.entry(t.clone()).or_insert(0u64);
        *s += 1;
        gw.publish(t, &entry(*s, kind, payload));
    };
    for i in 0..20 {
        push(&a, "send", "");
        push(&b, "tokens", &format!("{i}"));
        push(&b, "subagent_start", &format!(r#"{{"id":"{}"}}"#, i % 3));
        if i % 2 == 0 {
            push(&b, "subagent_end", &format!(r#"{{"id":"{}"}}"#, i % 3));
        }
    }
    push(&b, "turn_end", "");
    push(&a, "turn_end", "");
    let last = gw.version();

    let mut maps = Vec::new();
    for c in [&mut ws, &mut pipe] {
        let mut map = Folded::new();
        let mut prev = 0;
        loop {
            let d = next(c).await;
            assert!(d.seq > prev);
            prev = d.seq;
            fold(&mut map, &d);
            if d.seq == last {
                break;
            }
        }
        maps.push(map);
    }
    assert_eq!(maps[0], maps[1]);
    assert_eq!(maps[0], folded(&gw.snapshot("**")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hydrate_rebuilds_tree_from_store() {
    let store = Arc::new(MemStore::default());
    let (a, b) = (th(1), th(2));
    for (t, kind, payload) in [
        (&a, "send", ""),
        (&a, "tokens", "11"),
        (&b, "send", ""),
        (&b, "subagent_start", r#"{"id":"q"}"#),
        (&a, "turn_end", ""),
    ] {
        store
            .append(t, kind, &[], payload.as_bytes().to_vec())
            .await
            .unwrap();
    }

    let fed = Gateway::new(store.clone());
    for t in [&a, &b] {
        for e in store.since(t, 0, [0; 32]).await.unwrap() {
            fed.publish(t, &e);
        }
    }

    let hydrated = Gateway::new(store.clone());
    assert_eq!(hydrated.hydrate(&a).await.unwrap(), 3);
    assert_eq!(hydrated.hydrate(&b).await.unwrap(), 2);
    assert_eq!(
        folded(&hydrated.snapshot("**")),
        folded(&fed.snapshot("**"))
    );
    assert_eq!(hydrated.snapshot("**").len(), 6);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_sessions_is_busy() {
    let gw = gateway(GatewayConfig {
        max_sessions: 1,
        ..GatewayConfig::default()
    });
    let addr = serve_ws(&gw).await;
    let mut first = Client::connect_ws(addr).await.unwrap();
    first.subscribe("**", 0, 0).await.unwrap();

    let mut second = Client::connect_ws(addr).await.unwrap();
    let env = timeout(WAIT, second.recv()).await.unwrap().unwrap();
    assert_eq!(env.kind, pb::Kind::Busy as i32);
    let payload: Value = serde_json::from_slice(&env.payload).unwrap();
    assert!(payload["retry_after_ms"].as_u64().is_some());
    assert_eq!(gw.stats().busy, 1);
    assert_eq!(gw.stats().sessions, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_ignores_last_seq_of_old_epoch() {
    let store = Arc::new(MemStore::default());
    let (t1, t2) = (th(1), th(2));
    for _ in 0..20 {
        store
            .append(&t2, "tokens", &[], b"1".to_vec())
            .await
            .unwrap();
    }
    store.append(&t1, "send", &[], vec![]).await.unwrap();
    store
        .append(&t1, "tokens", &[], b"5".to_vec())
        .await
        .unwrap();

    // Old lifetime hydrates thread 2 first.
    let old = Gateway::new(store.clone());
    old.hydrate(&t2).await.unwrap();
    old.hydrate(&t1).await.unwrap();
    let mut c = Client::connect_ws(serve_ws(&old).await).await.unwrap();
    let r = c.subscribe("**", 0, 0).await.unwrap();
    let snap = take(&mut c, r.count).await;
    let m = snap.iter().map(|d| d.seq).max().unwrap();
    let mut map = folded(&snap);
    drop(c);

    // While the client is away thread 1 ends its turn and the gateway
    // restarts, hydrating in the other order.
    store.append(&t1, "turn_end", &[], vec![]).await.unwrap();
    let new = Gateway::new(store.clone());
    new.hydrate(&t1).await.unwrap();
    new.hydrate(&t2).await.unwrap();
    assert!(new.version() > m, "the case a bare last_seq gets wrong");
    assert_ne!(new.epoch(), r.epoch);

    let addr = serve_ws(&new).await;
    let mut c = Client::connect_ws(addr).await.unwrap();
    let r2 = c.subscribe("**", m, r.epoch).await.unwrap();
    let full = new.snapshot("**");
    assert_eq!(r2.count, full.len() as u64);
    for d in take(&mut c, r2.count).await {
        fold(&mut map, &d);
    }
    assert_eq!(map, folded(&full));
    assert_eq!(get(&map, &t1, "status"), Some(&json!("idle")));

    // Within one lifetime the watermark still resumes.
    let mut c = Client::connect_ws(addr).await.unwrap();
    assert_eq!(c.subscribe("**", r2.seq, r2.epoch).await.unwrap().count, 0);
}

#[test]
fn snapshots_scale_with_the_answer_not_the_tree() {
    let mut tree = StateTree::default();
    for i in 0..100_000 {
        tree.apply(&th(i), &entry(1, "send", ""));
    }
    let t = Instant::now();
    let narrow = tree.snapshot("thread/42/**");
    let narrow_time = t.elapsed();
    let t = Instant::now();
    let recent = tree.snapshot_since("**", tree.version() - 10);
    let recent_time = t.elapsed();
    println!("100k threads: narrow snapshot {narrow_time:?}, last 10 changes {recent_time:?}");
    assert_eq!(narrow.len(), 2);
    assert_eq!(recent.len(), 10);
    assert_increasing(&recent);
    assert!(narrow_time < Duration::from_millis(20), "{narrow_time:?}");
    assert!(recent_time < Duration::from_millis(20), "{recent_time:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn publish_stays_fast_while_slow_client_resyncs() {
    const THREADS: u32 = 100_000;
    const UPDATED: u32 = 10_000;
    let gw = gateway(GatewayConfig {
        session_queue: 32,
        ..GatewayConfig::default()
    });
    for i in 0..THREADS {
        gw.publish(&th(i), &entry(1, "send", ""));
    }
    // A 1 KB in-memory pipe: unlike a TCP socket it cannot autotune its
    // buffers, so the writer parks as soon as the client falls behind.
    let (client_io, server_io) = tokio::io::duplex(1024);
    let g = gw.clone();
    tokio::spawn(async move { g.serve_io(server_io).await });
    let mut c = Client::over_io(client_io);
    let r = c.subscribe("**", gw.version(), gw.epoch()).await.unwrap();
    assert_eq!(r.count, 0);

    // A client that reads, but slower than the gateway publishes.
    let reader = tokio::spawn(async move {
        let mut done = HashSet::new();
        let mut last = 0;
        let mut n = 0u64;
        while done.len() < UPDATED as usize {
            let d = next(&mut c).await;
            assert!(d.seq > last, "seq went back: {} after {last}", d.seq);
            last = d.seq;
            if d.prop == "messages" && d.value == json!(2) {
                done.insert(d.addr);
            }
            n += 1;
            if n.is_multiple_of(20) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        last
    });

    let mut worst = Duration::ZERO;
    for i in 0..UPDATED {
        let t = Instant::now();
        gw.publish(&th(i), &entry(2, "send", ""));
        worst = worst.max(t.elapsed());
    }
    let last = timeout(Duration::from_secs(60), reader)
        .await
        .expect("client never caught up")
        .unwrap();
    let stats = gw.stats();
    println!("worst publish {worst:?} with a resyncing client: {stats:?}");
    assert!(stats.resyncs > 0, "{stats:?}");
    assert_eq!(last, gw.version());
    assert!(worst < Duration::from_millis(50), "worst publish {worst:?}");
}

#[test]
fn tokens_saturate_instead_of_panicking() {
    let mut tree = StateTree::default();
    let t = th(1);
    tree.apply(&t, &entry(1, "tokens", &u64::MAX.to_string()));
    tree.apply(&t, &entry(2, "tokens", "1"));
    let map = folded(&tree.snapshot("**"));
    assert_eq!(get(&map, &t, "tokens"), Some(&json!(u64::MAX)));
}

#[test]
fn stats_count_gaps_and_unreadable_entries() {
    let gw = gateway(GatewayConfig::default());
    let t = th(1);
    gw.publish(&t, &entry(1, "send", ""));
    gw.publish(&t, &entry(5, "send", ""));
    gw.publish(&t, &entry(6, "tokens", "not json"));
    let stats = gw.stats();
    assert_eq!((stats.gaps, stats.skipped), (1, 1), "{stats:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_handshake_frees_its_slot() {
    let gw = gateway(GatewayConfig {
        max_sessions: 1,
        handshake_timeout: Duration::from_millis(200),
        ..GatewayConfig::default()
    });
    let addr = serve_ws(&gw).await;
    // Takes the only slot and never sends a handshake.
    let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;

    let mut c = Client::connect_ws(addr).await.unwrap();
    let r = timeout(WAIT, c.subscribe("**", 0, 0)).await.unwrap();
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(gw.stats().busy, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn half_closed_client_still_gets_its_reply() {
    let gw = gateway(GatewayConfig::default());
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let g = gw.clone();
    let server = tokio::spawn(async move { g.serve_io(server_io).await });

    let codec = || {
        LengthDelimitedCodec::builder()
            .max_frame_length(MAX_FRAME)
            .new_codec()
    };
    let (rd, wr) = tokio::io::split(client_io);
    let (mut rd, mut wr) = (FramedRead::new(rd, codec()), FramedWrite::new(wr, codec()));
    let call = pb::Envelope {
        ver: 1,
        kind: pb::Kind::Call as i32,
        id: vec![1, 2, 3],
        from: CLIENT_ADDR.to_owned(),
        to: GATEWAY_ADDR.to_owned(),
        grant: vec![],
        cause: vec![],
        payload: br#"{"hello":1}"#.to_vec(),
    };
    wr.send(Bytes::from(call.encode_to_vec())).await.unwrap();
    // Half-close: no more calls, but still reading.
    SinkExt::<Bytes>::close(&mut wr).await.unwrap();

    let frame = timeout(WAIT, rd.next())
        .await
        .expect("timed out waiting for the reply")
        .expect("connection closed before the reply")
        .unwrap();
    let reply = pb::Envelope::decode(frame.freeze()).unwrap();
    assert_eq!(reply.kind, pb::Kind::Reply as i32);
    assert_eq!(reply.cause, vec![1, 2, 3]);
    timeout(WAIT, server).await.unwrap().unwrap();
    assert_eq!(gw.stats().sessions, 0);
}

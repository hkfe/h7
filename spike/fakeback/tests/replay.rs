use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use spike_core::{Address, BoxFut, Hash, LogStore, entry_hash, pb};
use spike_fakeback::replay;

/// A plain in-memory log store with a real hash chain.
#[derive(Default)]
struct MemStore {
    logs: Mutex<HashMap<Address, Vec<pb::LogEntry>>>,
    flushes: AtomicUsize,
}

impl MemStore {
    fn entries(&self, thread: &Address) -> Vec<pb::LogEntry> {
        self.logs
            .lock()
            .unwrap()
            .get(thread)
            .cloned()
            .unwrap_or_default()
    }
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
            time_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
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
        let log = self.entries(thread);
        let result = (|| {
            verify_chain(&log)?;
            let anchor = match seq {
                0 => [0; 32],
                n => entry_hash(
                    log.get(n as usize - 1)
                        .ok_or_else(|| anyhow::anyhow!("gap"))?,
                ),
            };
            anyhow::ensure!(anchor == hash, "hash mismatch at {seq}");
            Ok(log[seq as usize..].to_vec())
        })();
        Box::pin(async move { result })
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        let log = self.entries(thread);
        let head = log
            .last()
            .map(|e| (e.seq, entry_hash(e)))
            .unwrap_or((0, [0; 32]));
        Box::pin(async move { Ok(head) })
    }

    fn flush(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        self.flushes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

/// Contiguous seqs from 1, each entry linked to the one before.
fn verify_chain(log: &[pb::LogEntry]) -> anyhow::Result<()> {
    let mut prev = [0u8; 32];
    for (i, entry) in log.iter().enumerate() {
        anyhow::ensure!(entry.seq == i as u64 + 1, "gap at {}", entry.seq);
        anyhow::ensure!(entry.prev_hash == prev, "broken link at {}", entry.seq);
        prev = entry_hash(entry);
    }
    Ok(())
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../server/h7-claude/tests/fixtures"
    ))
    .join(name)
}

fn thread() -> Address {
    "h7://you/laptop/thread/1".parse().unwrap()
}

fn payload(entry: &pb::LogEntry) -> Value {
    serde_json::from_slice(&entry.payload).unwrap()
}

/// Kinds and payloads of a replayed log.
fn decoded(store: &MemStore) -> Vec<(String, Value)> {
    store
        .entries(&thread())
        .iter()
        .map(|e| (e.kind.clone(), payload(e)))
        .collect()
}

fn position(log: &[(String, Value)], kind: &str, id: &str) -> usize {
    log.iter()
        .position(|(k, p)| k == kind && p["id"] == id)
        .unwrap_or_else(|| panic!("no {kind} for {id}"))
}

async fn run(name: &str) -> (MemStore, spike_fakeback::ReplayStats) {
    let store = MemStore::default();
    let stats = replay(&fixture(name), &thread(), &store, f64::INFINITY)
        .await
        .unwrap();
    (store, stats)
}

#[tokio::test]
async fn replays_a_fixture_into_the_log() {
    let (store, stats) = run("tool.jsonl").await;
    let entries = store.entries(&thread());
    assert!(stats.events > 0);
    assert_eq!(entries.len(), stats.events);
    assert_eq!(stats.subagents, 0);
    verify_chain(&entries).unwrap();
    let all = store.since(&thread(), 0, [0; 32]).await.unwrap();
    assert_eq!(all.len(), entries.len());
    let kinds: Vec<&str> = entries.iter().map(|e| e.kind.as_str()).collect();
    let mut at = 0;
    for want in ["send", "tool_call", "tool_result", "turn_end"] {
        at += kinds[at..]
            .iter()
            .position(|k| *k == want)
            .unwrap_or_else(|| panic!("{want} missing or out of order in {kinds:?}"));
    }
    assert!(store.flushes.load(Ordering::SeqCst) >= 2);
    let log = decoded(&store);
    let call = position(&log, "tool_call", "toolu_01Gyia4kFhjDudTS1Zg1DapQ");
    assert_eq!(log[call].1["name"], "Read");
    assert_eq!(log[call].1["agent"], Value::Null);
}

#[tokio::test]
async fn task_tool_becomes_subagent_events() {
    let (store, stats) = run("subagents.jsonl").await;
    assert_eq!(stats.subagents, 1);
    verify_chain(&store.entries(&thread())).unwrap();
    let log = decoded(&store);
    let starts: Vec<_> = log.iter().filter(|(k, _)| k == "subagent_start").collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].1["id"], "toolu_task1");
    assert_eq!(starts[0].1["parent"], Value::Null);
    assert_eq!(starts[0].1["description"], "audit the auth module");
    let ends: Vec<_> = log.iter().filter(|(k, _)| k == "subagent_end").collect();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].1["status"], "completed");
    let start = position(&log, "subagent_start", "toolu_task1");
    let end = position(&log, "subagent_end", "toolu_task1");
    assert!(start < end);
    for inner in ["toolu_n1", "toolu_n2"] {
        let at = position(&log, "tool_call", inner);
        assert_eq!(log[at].1["agent"], "toolu_task1");
        assert!(start < at && at < end, "{inner} outside the subagent");
    }
    let tokens: u64 = log
        .iter()
        .filter(|(k, p)| k == "tokens" && p["agent"] == "toolu_task1")
        .map(|(_, p)| p["tokens"].as_u64().unwrap())
        .sum();
    assert_eq!(tokens, 60);
}

#[tokio::test]
async fn nested_and_forked_subagents() {
    let (store, stats) = run("subagents_nested.jsonl").await;
    assert_eq!(stats.subagents, 4);
    verify_chain(&store.entries(&thread())).unwrap();
    let log = decoded(&store);
    let start = |id: &str| log[position(&log, "subagent_start", id)].1.clone();
    assert_eq!(start("toolu_outer")["parent"], Value::Null);
    assert_eq!(start("toolu_inner")["parent"], "toolu_outer");
    let forked = start("forked-command-9c1d");
    assert_eq!(forked["implicit"], true);
    assert_eq!(forked["kind"], "forked_skill");
    assert_eq!(start("toolu_skilltask")["parent"], "forked-command-9c1d");
    let turn_end = log.iter().rposition(|(k, _)| k == "turn_end").unwrap();
    for id in [
        "toolu_outer",
        "toolu_inner",
        "forked-command-9c1d",
        "toolu_skilltask",
    ] {
        let end = position(&log, "subagent_end", id);
        assert!(position(&log, "subagent_start", id) < end);
        assert!(end < turn_end, "{id} not ended by the turn's end");
    }
}

#[tokio::test]
async fn background_subagent_ends_on_task_notification() {
    let (store, stats) = run("subagents_background.jsonl").await;
    assert_eq!(stats.subagents, 1);
    verify_chain(&store.entries(&thread())).unwrap();
    let log = decoded(&store);
    let start = position(&log, "subagent_start", "toolu_bg1");
    assert_eq!(log[start].1["background"], true);
    let launch = position(&log, "tool_result", "toolu_bg1");
    let end = position(&log, "subagent_end", "toolu_bg1");
    let turn_end = log.iter().position(|(k, _)| k == "turn_end").unwrap();
    assert!(start < launch && launch < turn_end && turn_end < end);
    assert_eq!(log[end].1["status"], "completed");
    let bash = position(&log, "tool_call", "toolu_bg2");
    assert_eq!(log[bash].1["agent"], "toolu_bg1");
    assert_eq!(log.iter().filter(|(k, _)| k == "subagent_end").count(), 1);
}

#[tokio::test]
async fn bad_speed_is_an_error() {
    let store = MemStore::default();
    for speed in [f64::NAN, 0.0, -1.0] {
        assert!(
            replay(&fixture("tool.jsonl"), &thread(), &store, speed)
                .await
                .is_err()
        );
    }
    assert!(store.entries(&thread()).is_empty());
}

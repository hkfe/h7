//! The pieces every phase builds on: the runtime factory, the stores that
//! wire actors to the gateway and fixtures to actors, the gateway call
//! handler, planted log files and RSS readings.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use actors_kameo::KameoRuntime;
use actors_ractor::RactorRuntime;
use serde_json::{Value, json};
use spike_core::{Address, BoxFut, Hash, LogStore, Msg, Runtime, RuntimeConfig, SendError, pb};
use spike_gateway::client::Client;
use spike_gateway::{CallHandler, Gateway};
use spike_store::FileStore;
use tokio::sync::oneshot;

/// Every thread actor's mailbox capacity.
pub const MAILBOX: usize = 256;

/// The store's sync window (spec 6 default).
pub const WINDOW: Duration = Duration::from_millis(50);

/// How long a send keeps retrying a busy thread before giving up.
pub const SEND_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ractor,
    Kameo,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ractor => "ractor",
            Kind::Kameo => "kameo",
        }
    }
}

impl FromStr for Kind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        match s {
            "ractor" => Ok(Kind::Ractor),
            "kameo" => Ok(Kind::Kameo),
            _ => anyhow::bail!("unknown runtime {s:?} (ractor or kameo)"),
        }
    }
}

/// Builds the runtime under test. Call inside a tokio runtime.
pub fn runtime(kind: Kind, store: Arc<dyn LogStore>) -> Arc<dyn Runtime> {
    let cfg = RuntimeConfig {
        mailbox: MAILBOX,
        store,
    };
    match kind {
        Kind::Ractor => Arc::new(RactorRuntime::new(cfg)),
        Kind::Kameo => Arc::new(KameoRuntime::new(cfg)),
    }
}

/// `h7://bench/node/thread/<tag>-<i>`.
pub fn addr(tag: &str, i: usize) -> Address {
    Address {
        owner: "bench".into(),
        node: "node".into(),
        path: vec![("thread".into(), format!("{tag}-{i}"))],
    }
}

/// Sends a user message and waits for the seq it was appended at.
/// Honours `Busy` by sleeping the hint and retrying, up to
/// `SEND_DEADLINE`. Returns the seq and the number of busy retries.
pub async fn send_text(rt: &dyn Runtime, to: &Address, text: &str) -> anyhow::Result<(u64, u64)> {
    let deadline = Instant::now() + SEND_DEADLINE;
    let mut retries = 0;
    loop {
        let (tx, rx) = oneshot::channel();
        let msg = Msg::Send {
            text: text.to_owned(),
            reply: Some(tx),
        };
        match rt.send(to, msg) {
            Ok(()) => {
                let seq = rx
                    .await
                    .map_err(|_| anyhow::anyhow!("{to} dropped the reply (store error?)"))?;
                return Ok((seq, retries));
            }
            Err(SendError::Busy(hint)) if Instant::now() < deadline => {
                retries += 1;
                tokio::time::sleep(hint).await;
            }
            Err(SendError::Busy(_)) => anyhow::bail!("busy"),
            Err(SendError::Gone) => anyhow::bail!("{to} is gone"),
        }
    }
}

/// A ping round trip, honouring `Busy` like `send_text`, up to
/// `SEND_DEADLINE`.
pub async fn ping(rt: &dyn Runtime, to: &Address) -> anyhow::Result<()> {
    ping_within(rt, to, SEND_DEADLINE).await
}

/// `ping` with its own busy deadline. The clock is read only once the
/// thread is busy, so the timed fast path does not pay for it.
async fn ping_within(rt: &dyn Runtime, to: &Address, limit: Duration) -> anyhow::Result<()> {
    let mut deadline = None;
    loop {
        let (tx, rx) = oneshot::channel();
        match rt.send(to, Msg::Ping(tx)) {
            Ok(()) => {
                return rx
                    .await
                    .map_err(|_| anyhow::anyhow!("{to} dropped the ping"));
            }
            Err(SendError::Busy(hint)) => {
                let until = *deadline.get_or_insert_with(|| Instant::now() + limit);
                anyhow::ensure!(Instant::now() < until, "{to} stayed busy (ping)");
                tokio::time::sleep(hint).await;
            }
            Err(SendError::Gone) => anyhow::bail!("{to} is gone"),
        }
    }
}

/// The realistic pipeline: an append goes to the file store's in-memory
/// tail, then into the gateway's state tree and out to subscribed
/// sessions. No fsync anywhere on it.
pub struct PublishingStore {
    pub fs: FileStore,
    pub gw: Gateway,
}

impl LogStore for PublishingStore {
    fn append(
        &self,
        thread: &Address,
        kind: &str,
        cause: &[u8],
        payload: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        let thread = thread.clone();
        let (kind, cause) = (kind.to_owned(), cause.to_vec());
        Box::pin(async move {
            let seq = self
                .fs
                .append(&thread, &kind, &cause, payload.clone())
                .await?;
            // The tree reads only seq, kind and payload.
            let entry = pb::LogEntry {
                seq,
                kind,
                payload,
                cause,
                ..Default::default()
            };
            self.gw.publish(&thread, &entry);
            Ok(seq)
        })
    }

    fn since(
        &self,
        thread: &Address,
        seq: u64,
        hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        self.fs.since(thread, seq, hash)
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        self.fs.head(thread)
    }

    fn flush(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        self.fs.flush(thread)
    }
}

/// Lets `spike_fakeback::replay` load a thread through its actor's
/// mailbox (the queue a measured send waits in): every append becomes a
/// `Msg::Event`. The cause is dropped (`Msg` has none) and the returned
/// seq is 0 (replay ignores it). Replay never reads, so `since` and
/// `head` fail; `flush` is a no-op (the actor's store syncs on its own).
pub struct ActorStore {
    pub rt: Arc<dyn Runtime>,
    pub busy_retries: AtomicU64,
}

impl ActorStore {
    pub fn new(rt: Arc<dyn Runtime>) -> Self {
        ActorStore {
            rt,
            busy_retries: AtomicU64::new(0),
        }
    }
}

impl LogStore for ActorStore {
    fn append(
        &self,
        thread: &Address,
        kind: &str,
        _cause: &[u8],
        payload: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        let thread = thread.clone();
        let kind = kind.to_owned();
        Box::pin(async move {
            loop {
                let msg = Msg::Event {
                    kind: kind.clone(),
                    payload: payload.clone(),
                };
                match self.rt.send(&thread, msg) {
                    Ok(()) => return Ok(0),
                    Err(SendError::Busy(hint)) => {
                        self.busy_retries.fetch_add(1, Ordering::Relaxed);
                        tokio::time::sleep(hint).await;
                    }
                    Err(SendError::Gone) => anyhow::bail!("{thread} is gone"),
                }
            }
        })
    }

    fn since(
        &self,
        _thread: &Address,
        _seq: u64,
        _hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        Box::pin(async { anyhow::bail!("ActorStore cannot read") })
    }

    fn head(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        Box::pin(async { anyhow::bail!("ActorStore cannot read") })
    }

    fn flush(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// Gateway `CALL {"send": "<address>", "text": ".."}`: sends the text to
/// the thread actor and replies `{"seq": n, "busy_retries": k}` once it
/// is accepted (in the mailbox and appended to the in-memory tail).
pub struct BenchHandler {
    pub rt: Arc<dyn Runtime>,
    pub busy_retries: AtomicU64,
}

impl BenchHandler {
    pub fn new(rt: Arc<dyn Runtime>) -> Self {
        BenchHandler {
            rt,
            busy_retries: AtomicU64::new(0),
        }
    }
}

impl CallHandler for BenchHandler {
    fn call(&self, payload: Value) -> BoxFut<'_, anyhow::Result<Value>> {
        Box::pin(async move {
            let to: Address = payload["send"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("expected {{\"send\": address}}"))?
                .parse()?;
            let text = payload["text"].as_str().unwrap_or_default();
            let (seq, retries) = send_text(&*self.rt, &to, text).await?;
            self.busy_retries.fetch_add(retries, Ordering::Relaxed);
            Ok(json!({ "seq": seq, "busy_retries": retries }))
        })
    }
}

/// A unique local socket name for one phase of this process.
pub fn pipe_name(tag: &str) -> String {
    format!("h7-bench-{}-{tag}", std::process::id())
}

/// Connects to the gateway pipe, waiting for the listener to come up.
pub async fn connect(name: &str) -> anyhow::Result<Client> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match Client::connect_pipe(name).await {
            Ok(c) => return Ok(c),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
}

/// The bytes of a valid, hash-chained log file with `entries` entries.
/// Entries carry no address, so the same bytes are a valid log for any
/// thread.
pub async fn template(entries: usize) -> anyhow::Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let fs = FileStore::open(dir.path(), WINDOW)?;
    let a = addr("template", 0);
    for i in 0..entries {
        let payload = format!("{{\"text\":\"template entry {i}\"}}").into_bytes();
        fs.append(&a, "send", &[], payload).await?;
    }
    fs.flush_all().await?;
    let bytes = tokio::fs::read(fs.path_for(&a)).await?;
    Ok(bytes)
}

/// Writes a copy of `bytes` as the log of every address in `addrs`, with
/// plain writes and no fsync (100,000 fsyncs would take minutes).
pub async fn plant(fs: &FileStore, addrs: &[Address], bytes: Vec<u8>) -> anyhow::Result<()> {
    let paths: Vec<PathBuf> = addrs.iter().map(|a| fs.path_for(a)).collect();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        for p in paths {
            std::fs::write(p, &bytes)?;
        }
        Ok(())
    })
    .await?
}

/// Makes `dir/name` and returns it.
pub fn subdir(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let p = dir.join(name);
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// Resident set size in KB: `(after malloc_trim, before it)`. `None` off
/// Linux.
pub fn rss_kb() -> Option<(u64, u64)> {
    let untrimmed = vm_rss_kb()?;
    trim();
    let trimmed = vm_rss_kb()?;
    Some((trimmed, untrimmed))
}

#[cfg(target_os = "linux")]
fn vm_rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn vm_rss_kb() -> Option<u64> {
    None
}

/// Asks glibc to hand freed arenas back to the OS, so RSS shows what is
/// really held.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim() {
    // SAFETY: malloc_trim only walks glibc's own heap; it has no
    // preconditions and is safe to call from any thread at any time.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim() {}

/// The first line of a small `/proc` file, if there is one.
pub fn proc_line(path: &str) -> String {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.lines().next().map(str::to_owned))
        .unwrap_or_else(|| "unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runtime whose every mailbox is full.
    struct AlwaysBusy;

    impl Runtime for AlwaysBusy {
        fn ensure(&self, _: &Address) -> BoxFut<'_, anyhow::Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn send(&self, _: &Address, _: Msg) -> Result<(), SendError> {
            Err(SendError::Busy(Duration::from_millis(1)))
        }
        fn park(&self, _: &Address) -> BoxFut<'_, anyhow::Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn live(&self) -> usize {
            0
        }
    }

    #[tokio::test]
    async fn ping_gives_up_on_a_thread_that_stays_busy() {
        let a = addr("busy", 0);
        let t = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(5),
            ping_within(&AlwaysBusy, &a, Duration::from_millis(50)),
        )
        .await
        .expect("ping must not retry forever");
        let err = res.expect_err("a thread that is always busy fails the ping");
        assert!(err.to_string().contains("stayed busy"), "{err}");
        assert!(t.elapsed() >= Duration::from_millis(50));
    }
}

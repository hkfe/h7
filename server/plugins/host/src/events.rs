//! Typed thread events for plugins (plugin API v3 8.5), the host's half.
//!
//! A plugin's `Threads.Events:Connect` reaches the pump as
//! `Outgoing::ThreadEvents`. The pump checks the plugin holds the scope
//! `threads.transcript` needs and keeps the filter in the incarnation's
//! [`Book`]. Each `threads.appended` the plugin's subscription brings is
//! matched against the book before anything goes into the VM. For a match
//! the host reads the entry and the Thread node's `turn` and `backend`
//! ([`ThreadSource`]) and hands the VM one `threads.ThreadEvent` per
//! connection (`h7_plugins_runtime::events::deliver`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_plugins_runtime::error::BAD_ARGUMENT;
use h7_plugins_runtime::outbox::CallId;
use h7_services_api::registry;
use h7_warden::Refusal;

/// The service typed thread events come through.
pub const SERVICE: &str = "threads";
/// Its event that tells of each entry.
pub const EVENT: &str = "appended";

/// The tool reading event bodies needs: the one `threads.transcript`
/// needs (spec 8.5: no new trust).
pub fn read_tool() -> &'static str {
    registry::method(SERVICE, "transcript").map_or("threads:read", |m| m.requires.tool)
}

/// One entry of a thread, read for a plugin, with the Thread node's props
/// as it is delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub at_ms: u64,
    /// The entry's payload: its kind's message, encoded.
    pub body: Vec<u8>,
    /// The seq of the running turn's `turn_started`; None outside a turn.
    pub turn: Option<u64>,
    /// The provider that runs the thread now, for display only.
    pub backend: Option<String>,
}

/// Where the host reads a thread's entry and its node. `from_seq` and
/// `from_hash` are the position `threads.appended` gave, before `seq` on
/// the same log. None when the entry cannot be read: it is skipped.
pub trait ThreadSource: Send + Sync + 'static {
    fn read<'a>(
        &'a self,
        thread: &'a Address,
        from_seq: u64,
        from_hash: &'a [u8],
        seq: u64,
    ) -> BoxFuture<'a, Option<Read>>;
}

/// Reads nothing: a host that was given no source delivers no typed
/// events.
pub struct NoThreads;

impl ThreadSource for NoThreads {
    fn read<'a>(
        &'a self,
        _: &'a Address,
        _: u64,
        _: &'a [u8],
        _: u64,
    ) -> BoxFuture<'a, Option<Read>> {
        Box::pin(async { None })
    }
}

/// The host's source, set once the server has one (`PluginHost::set_threads`).
pub struct Threads(RwLock<Arc<dyn ThreadSource>>);

impl Default for Threads {
    fn default() -> Self {
        Threads(RwLock::new(Arc::new(NoThreads)))
    }
}

impl Threads {
    pub fn set(&self, source: Arc<dyn ThreadSource>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = source;
    }

    pub fn get(&self) -> Arc<dyn ThreadSource> {
        Arc::clone(&self.0.read().unwrap_or_else(PoisonError::into_inner))
    }
}

/// One connection's filter.
struct Filter {
    /// Log kinds; empty is every kind.
    kinds: BTreeSet<String>,
    /// One thread; None is every thread.
    thread: Option<Address>,
}

/// One incarnation's thread event connections: the pump adds and removes
/// them, the actor matches events against them.
#[derive(Default)]
pub struct Book(Mutex<BTreeMap<CallId, Filter>>);

impl Book {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<CallId, Filter>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens connection `id`. `holds` says whether the plugin's grant holds
    /// a tool. `Err` is the code and the message the connection closes
    /// with: the scope it lacks, named, or a thread that is not an address.
    pub fn add(
        &self,
        id: CallId,
        kinds: Vec<String>,
        thread: Option<&str>,
        holds: impl Fn(&str) -> bool,
    ) -> Result<(), (&'static str, String)> {
        let tool = read_tool();
        if !holds(tool) {
            let r = Refusal::ToolNotGranted(tool.to_string());
            return Err((
                r.code(),
                format!("Threads.Events needs the {tool} scope, as Threads:Transcript does: {r}"),
            ));
        }
        let thread = match thread {
            None => None,
            Some(t) => Some(t.parse::<Address>().map_err(|e| {
                (
                    BAD_ARGUMENT.as_str(),
                    format!("Threads.Events: {t:?} is not a thread's address: {e}"),
                )
            })?),
        };
        self.lock().insert(
            id,
            Filter {
                kinds: kinds.into_iter().collect(),
                thread,
            },
        );
        Ok(())
    }

    pub fn remove(&self, id: CallId) {
        self.lock().remove(&id);
    }

    /// Closes every connection; returns how many there were.
    pub fn clear(&self) -> usize {
        let mut book = self.lock();
        let n = book.len();
        book.clear();
        n
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// The connections an entry of `kind` on `thread` goes to.
    pub fn matching(&self, thread: &str, kind: &str) -> Vec<CallId> {
        let book = self.lock();
        if book.is_empty() {
            return Vec::new();
        }
        let addr = thread.parse::<Address>().ok();
        book.iter()
            .filter(|(_, f)| f.kinds.is_empty() || f.kinds.contains(kind))
            .filter(|(_, f)| f.thread.is_none() || f.thread == addr)
            .map(|(id, _)| *id)
            .collect()
    }
}

/// An in-memory [`ThreadSource`] for tests and the plugin test harness.
/// It keeps `turn` as the thread deriver does: a `turn_started` sets it to
/// its own seq, a `turn_ended` clears it. `backend` is what the caller
/// says the entry set it to.
#[derive(Default)]
pub struct MemThreads(Mutex<HashMap<Address, MemLog>>);

#[derive(Default)]
struct MemLog {
    entries: Vec<Read>,
    turn: Option<u64>,
    backend: Option<String>,
}

impl MemThreads {
    /// Appends an entry; returns `(from_seq, seq)` for its
    /// `threads.appended`. `backend` is set when the entry names one
    /// (`thread.created`, `thread.backend_swapped`, `thread.route_changed`).
    pub fn append(
        &self,
        thread: &Address,
        kind: &str,
        at_ms: u64,
        body: Vec<u8>,
        backend: Option<String>,
    ) -> (u64, u64) {
        let mut logs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let log = logs.entry(thread.clone()).or_default();
        let seq = log.entries.len() as u64 + 1;
        match kind {
            "thread.turn_started" => log.turn = Some(seq),
            "thread.turn_ended" => log.turn = None,
            _ => {}
        }
        if backend.is_some() {
            log.backend = backend;
        }
        log.entries.push(Read {
            at_ms,
            body,
            turn: log.turn,
            backend: log.backend.clone(),
        });
        (seq - 1, seq)
    }
}

impl ThreadSource for MemThreads {
    fn read<'a>(
        &'a self,
        thread: &'a Address,
        _from_seq: u64,
        _from_hash: &'a [u8],
        seq: u64,
    ) -> BoxFuture<'a, Option<Read>> {
        let found = {
            let logs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let at = usize::try_from(seq).ok().and_then(|s| s.checked_sub(1));
            logs.get(thread)
                .zip(at)
                .and_then(|(log, at)| log.entries.get(at).cloned())
        };
        Box::pin(async move { found })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn thread(id: &str) -> String {
        format!("h7://you/laptop/thread/{id}")
    }

    #[test]
    fn the_book_matches_by_kind_and_thread() {
        let book = Book::default();
        let all = |_: &str| true;
        book.add(1, vec!["thread.tool_result".into()], None, all)
            .unwrap();
        book.add(2, Vec::new(), Some(thread("a").as_str()), all)
            .unwrap();
        assert_eq!(book.matching(&thread("a"), "thread.tool_result"), [1, 2]);
        assert_eq!(book.matching(&thread("b"), "thread.tool_result"), [1]);
        assert_eq!(book.matching(&thread("a"), "thread.text"), [2]);
        assert!(book.matching(&thread("b"), "thread.text").is_empty());
        book.remove(2);
        assert!(book.matching(&thread("a"), "thread.text").is_empty());
        assert_eq!(book.clear(), 1);
        assert!(book.is_empty());
    }

    #[test]
    fn a_connection_without_the_read_scope_is_refused_naming_it() {
        let book = Book::default();
        let (code, message) = book.add(1, Vec::new(), None, |_| false).unwrap_err();
        assert_eq!(code, "h7/tool_not_granted");
        assert!(message.contains(read_tool()), "{message}");
        assert!(book.is_empty());
    }

    #[test]
    fn a_thread_that_is_not_an_address_is_refused() {
        let book = Book::default();
        let (code, _) = book
            .add(1, Vec::new(), Some("not an address"), |_| true)
            .unwrap_err();
        assert_eq!(code, "h7/bad_argument");
    }

    #[tokio::test]
    async fn mem_threads_stamp_turn_and_backend_across_a_swap() {
        let mem = MemThreads::default();
        let t: Address = thread("a").parse().unwrap();
        let mut seqs = Vec::new();
        for (kind, backend) in [
            ("thread.created", Some("claude")),
            ("thread.turn_started", None),
            ("thread.turn_ended", None),
            ("thread.backend_swapped", Some("codex")),
            ("thread.turn_started", None),
        ] {
            seqs.push(mem.append(&t, kind, 1, Vec::new(), backend.map(String::from)));
        }
        assert_eq!(seqs[1], (1, 2));
        let mut reads = Vec::new();
        for seq in 1..=5 {
            let r = mem.read(&t, seq - 1, &[], seq).await.unwrap();
            reads.push((r.turn, r.backend));
        }
        let claude = Some("claude".to_string());
        let codex = Some("codex".to_string());
        assert_eq!(
            reads,
            [
                (None, claude.clone()),
                (Some(2), claude.clone()),
                (None, claude),
                (None, codex.clone()),
                (Some(5), codex),
            ]
        );
        assert!(mem.read(&t, 5, &[], 6).await.is_none());
    }
}

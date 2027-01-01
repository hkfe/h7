//! Records to logs (spec 6) through the kernel's store seam: append, wait
//! out Busy, flush before a tool runs and at the main turn's end; live
//! events to the replicator.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::EventBody;
use h7_kernel::store::{ActorStore, NewEntry, StoreFault};
use h7_kernel::{Address, MsgId};
use tokio::sync::mpsc;

use crate::codec::{CodecError, EntryCodec};
use crate::codes;
use crate::mirror::{Record, Routed, kinds};
use crate::session::SessionRoute;

#[derive(Clone, Debug, PartialEq)]
pub struct LiveEvent {
    pub thread: Address,
    pub body: EventBody,
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error(transparent)]
    Codec(#[from] CodecError),
    #[error("could not write to the log of {thread}")]
    Store {
        thread: Address,
        #[source]
        source: StoreFault,
    },
    #[error("the log of {thread} stayed busy for {waited:?}")]
    Busy { thread: Address, waited: Duration },
}

impl RecordError {
    pub fn code(&self) -> &'static str {
        codes::RECORD_FAILED
    }
}

pub struct Recorder {
    store: Arc<dyn ActorStore>,
    codec: Arc<dyn EntryCodec>,
    root: Address,
    /// The session's folder, when known: the codec reads tool calls in it.
    cwd: Option<PathBuf>,
    /// The route of the session, when known: the codec stamps it.
    route: Option<SessionRoute>,
    live: Option<mpsc::Sender<LiveEvent>>,
    max_wait: Duration,
    dirty: BTreeSet<Address>,
    live_dropped: u64,
}

impl Recorder {
    pub fn new(store: Arc<dyn ActorStore>, codec: Arc<dyn EntryCodec>, root: Address) -> Recorder {
        Recorder {
            store,
            codec,
            root,
            cwd: None,
            route: None,
            live: None,
            max_wait: Duration::from_secs(30),
            dirty: BTreeSet::new(),
            live_dropped: 0,
        }
    }

    /// Encodes records with [`EntryCodec::encode_in`] for folder `cwd`.
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Recorder {
        self.cwd = Some(cwd.into());
        self
    }

    /// Encodes records with [`EntryCodec::encode_on`] for `route`.
    pub fn with_route(mut self, route: SessionRoute) -> Recorder {
        self.route = Some(route);
        self
    }

    /// The session now runs `model`: later entries carry it.
    pub fn set_model(&mut self, model: &str) {
        if let Some(route) = &mut self.route {
            route.model = Some(model.to_owned());
        }
    }

    pub fn with_live(mut self, live: mpsc::Sender<LiveEvent>) -> Recorder {
        self.live = Some(live);
        self
    }

    pub fn with_max_wait(mut self, max_wait: Duration) -> Recorder {
        self.max_wait = max_wait;
        self
    }

    pub fn live_dropped(&self) -> u64 {
        self.live_dropped
    }

    /// Records one routed event; `Some(seq)` for a log entry, `None` for a
    /// live event. All Busy waits of one call share one `max_wait` budget.
    ///
    /// On `Err` the entry may already be in the log (a failed follow-up
    /// flush): do not retry the same record, or it is written twice.
    pub async fn record(
        &mut self,
        routed: Routed,
        cause: Option<MsgId>,
    ) -> Result<Option<u64>, RecordError> {
        let Record {
            thread,
            kind,
            body,
            taint,
        } = match routed {
            Routed::Live { thread, body } => {
                let sent = self
                    .live
                    .as_ref()
                    .is_some_and(|live| live.try_send(LiveEvent { thread, body }).is_ok());
                if !sent {
                    self.live_dropped += 1;
                }
                return Ok(None);
            }
            Routed::Log(record) => record,
        };
        let payload = match (&self.route, &self.cwd) {
            (Some(route), cwd) => {
                let cwd = cwd.as_deref().unwrap_or(Path::new(""));
                self.codec.encode_on(kind, &body, cwd, route)?
            }
            (None, Some(cwd)) => self.codec.encode_in(kind, &body, cwd)?,
            (None, None) => self.codec.encode_as(kind, &body)?,
        };
        // `kind` stays the record kind for the flush checks below.
        let mut entry =
            NewEntry::new(thread.clone(), self.codec.kind(kind), payload).with_taint(taint);
        if let Some(cause) = cause {
            entry = entry.caused_by(cause);
        }
        let mut waited = Duration::ZERO;
        let seq = self.append(&thread, &entry, &mut waited).await?;
        self.dirty.insert(thread.clone());
        if kind == kinds::TOOL_CALL {
            self.flush_within(&thread, &mut waited).await?;
        } else if kind == kinds::TURN_ENDED && thread == self.root {
            self.flush_dirty_within(&mut waited).await?;
        }
        Ok(Some(seq))
    }

    /// Flushes every thread written since its last flush, within one
    /// `max_wait` budget. Every dirty thread is tried; the first error is
    /// returned. A thread leaves the dirty set only once its flush
    /// succeeded, so a failed one is flushed again by the next call.
    pub async fn flush_dirty(&mut self) -> Result<(), RecordError> {
        let mut waited = Duration::ZERO;
        self.flush_dirty_within(&mut waited).await
    }

    async fn flush_dirty_within(&mut self, waited: &mut Duration) -> Result<(), RecordError> {
        let threads: Vec<Address> = self.dirty.iter().cloned().collect();
        let mut first = None;
        for thread in &threads {
            if let Err(e) = self.flush_within(thread, waited).await {
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub async fn flush(&mut self, thread: &Address) -> Result<(), RecordError> {
        let mut waited = Duration::ZERO;
        self.flush_within(thread, &mut waited).await
    }

    async fn flush_within(
        &mut self,
        thread: &Address,
        waited: &mut Duration,
    ) -> Result<(), RecordError> {
        loop {
            match self.store.flush(thread).await {
                Ok(()) => {
                    self.dirty.remove(thread);
                    return Ok(());
                }
                Err(StoreFault::Busy { retry_after }) => {
                    *waited = self.wait(thread, *waited, retry_after).await?
                }
                Err(source) => {
                    return Err(RecordError::Store {
                        thread: thread.clone(),
                        source,
                    });
                }
            }
        }
    }

    async fn append(
        &self,
        thread: &Address,
        entry: &NewEntry,
        waited: &mut Duration,
    ) -> Result<u64, RecordError> {
        loop {
            match self.store.append(thread, entry).await {
                Ok(head) => return Ok(head.seq),
                Err(StoreFault::Busy { retry_after }) => {
                    *waited = self.wait(thread, *waited, retry_after).await?
                }
                Err(source) => {
                    return Err(RecordError::Store {
                        thread: thread.clone(),
                        source,
                    });
                }
            }
        }
    }

    /// Sleeps out one Busy; the total so far, or `Busy` past the limit.
    async fn wait(
        &self,
        thread: &Address,
        waited: Duration,
        retry_after: Duration,
    ) -> Result<Duration, RecordError> {
        let pause = retry_after.max(Duration::from_millis(1));
        if waited + pause > self.max_wait {
            return Err(RecordError::Busy {
                thread: thread.clone(),
                waited,
            });
        }
        tokio::time::sleep(pause).await;
        Ok(waited + pause)
    }
}

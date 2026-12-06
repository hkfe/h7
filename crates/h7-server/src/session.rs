//! Sessions: one backend instance each, with a sequence-numbered event log that
//! is kept in memory, appended to `<sessions_dir>/<id>.jsonl` and broadcast live.
//!
//! # Locking
//!
//! Each session has one `std::sync::Mutex<Log>`. It guards the session state,
//! the in-memory event log (and with it the next sequence number), the
//! broadcast sender for live updates and the queue feeding the disk writer.
//! Recording an event is done entirely under it, with no `.await`: assign the
//! next seq, queue the line for disk, broadcast, push to the log. A state change
//! is broadcast under it the same way. `subscribe` takes the same lock to copy
//! the replay and create its broadcast receiver. So every event was either
//! recorded before the subscriber took the lock (it is in the replay, and the
//! receiver, created afterwards, never gets it) or after (it is not in the
//! replay, and the receiver, which already existed, gets it): a subscriber can
//! neither miss nor double-receive an event.
//!
//! The lock is never held across an `.await`: the parts that await (waiting for
//! channel capacity, waiting for exit) run outside the guard's scope, and
//! interceptors run before it is taken. `send` fails at once on an exited
//! session (whose full channel might never free a slot), otherwise reserves a
//! slot in the backend's command channel, then, under the lock, checks for `Exited`,
//! records the `UserMessage`, sets `Running` and sends on the reserved slot
//! (which is synchronous). So the backend receives messages in log order, and a
//! message is never logged for a session that had already exited. The session
//! list has its own mutex; it is released before any session lock is taken, so
//! the two never nest. Choosing an id checks for an existing log file under the
//! list mutex (one `stat` per candidate).
//!
//! A panic while ingesting an event (in an interceptor, say) is caught: the
//! session records `BackendError` and `SessionExited`, bypassing the bus, and
//! becomes `Exited`. A panic while the lock is held poisons it; the lock is
//! always taken with `PoisonError::into_inner`, so it stays usable.
//!
//! Live updates go through a bounded broadcast channel ([`LIVE_CAPACITY`]) so a
//! slow subscriber never blocks the session. A receiver that falls further
//! behind gets `RecvError::Lagged` and has lost those updates; it recovers by
//! subscribing again with `from_seq` set to the last seq it delivered, since the
//! log still holds everything.
//!
//! Disk writes happen in a per-session writer task fed through an unbounded
//! queue filled under the lock, so the file is in seq order but no file I/O
//! runs under the lock. A failed write is logged with `tracing::warn!` and the
//! session carries on; the in-memory log stays complete. When the session exits
//! the queue closes; the writer drains it and finishes, and `close` waits for it.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_protocol::event::{AgentEvent, SessionState};
use h7_protocol::methods::{SessionCreateParams, SessionInfo};
use h7_protocol::paths;
use serde::Serialize;
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tracing::instrument::WithSubscriber;

use crate::backend::{BackendCommand, BackendHandle, BackendRegistry, SessionConfig};
use crate::bus::EventBus;

/// Live updates a subscriber may fall behind by before it starts losing them.
pub const LIVE_CAPACITY: usize = 1024;
/// How long `close` waits for the backend to exit and the log to be written.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub enum SessionUpdate {
    Event { seq: u64, event: AgentEvent },
    State(SessionState),
}

/// Stored events with seq > `from_seq`, and a receiver for everything after them.
pub struct Subscription {
    /// The session state at the moment of subscribing; later changes arrive on `live`.
    pub state: SessionState,
    /// The session's last seq at the moment of subscribing (0 if it has no events).
    pub last_seq: u64,
    pub replay: Vec<(u64, AgentEvent)>,
    pub live: broadcast::Receiver<SessionUpdate>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session not found: {0}")]
    NotFound(String),
    #[error("unknown backend: {0}")]
    UnknownBackend(String),
    #[error("backend failed: {0}")]
    Backend(String),
    #[error("session {0} has exited")]
    Exited(String),
}

pub struct SessionManager {
    registry: BackendRegistry,
    bus: Arc<EventBus>,
    /// Oldest first. Sessions stay listed after they exit.
    sessions: Mutex<Vec<Arc<Session>>>,
}

impl SessionManager {
    pub fn new(registry: BackendRegistry, bus: EventBus) -> Self {
        Self {
            registry,
            bus: Arc::new(bus),
            sessions: Mutex::new(Vec::new()),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, Vec<Arc<Session>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, id: &str) -> Result<Arc<Session>, SessionError> {
        self.sessions()
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| SessionError::NotFound(id.to_string()))
    }

    /// Starts a backend session and, if `params.prompt` is set, sends it as the
    /// first message. Returns the new session's id.
    pub async fn create(&self, params: SessionCreateParams) -> Result<String, SessionError> {
        let backend = self
            .registry
            .get(&params.backend)
            .ok_or_else(|| SessionError::UnknownBackend(params.backend.clone()))?;
        let config = SessionConfig {
            cwd: params.cwd.clone(),
            permission_mode: params.permission_mode,
        };
        let BackendHandle {
            commands,
            mut events,
        } = backend
            .spawn(config)
            .await
            .map_err(|e| SessionError::Backend(format!("{e:#}")))?;

        let dir = paths::sessions_dir();
        let session = {
            let mut sessions = self.sessions();
            let id = unique_id(&sessions, &dir, random_id);
            let session = Arc::new(Session::start(
                id,
                params.backend,
                params.cwd,
                commands,
                self.bus.clone(),
            ));
            sessions.push(session.clone());
            session
        };
        tracing::info!(session_id = %session.id, backend = %session.backend, "session created");

        // Record what the backend emitted while starting before anything else,
        // so its `SessionStarted` precedes the prompt in the log.
        let mut healthy = true;
        while healthy && let Ok(event) = events.try_recv() {
            healthy = session.ingest_guarded(event);
        }
        if healthy {
            tokio::spawn(pump(session.clone(), events).with_current_subscriber());
        }

        // The session is registered, so the caller gets its id whatever
        // happens next; a failure shows up in the session's events.
        if let Some(prompt) = params.prompt
            && let Err(error) = session.send(prompt).await
        {
            tracing::warn!(session_id = %session.id, %error, "cannot deliver the prompt");
            session.record_error(format!("cannot deliver the prompt: {error}"));
        }
        Ok(session.id.clone())
    }

    /// Every session, oldest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let sessions = self.sessions().clone();
        sessions.iter().map(|s| s.info()).collect()
    }

    /// Stored events with seq > from_seq, plus a receiver for everything after them.
    pub fn subscribe(&self, id: &str, from_seq: u64) -> Result<Subscription, SessionError> {
        Ok(self.get(id)?.subscribe(from_seq))
    }

    pub async fn send(&self, id: &str, text: String) -> Result<(), SessionError> {
        self.get(id)?.send(text).await
    }

    pub async fn interrupt(&self, id: &str) -> Result<(), SessionError> {
        self.get(id)?.command(BackendCommand::Interrupt).await
    }

    /// Asks the backend to shut down and waits for it to exit. Closing an
    /// exited session succeeds at once.
    pub async fn close(&self, id: &str) -> Result<(), SessionError> {
        self.get(id)?.close().await
    }

    /// Closes every session concurrently. Failures are logged.
    pub async fn close_all(&self) {
        let sessions = self.sessions().clone();
        let mut closing = JoinSet::new();
        for session in sessions {
            closing.spawn(
                async move {
                    if let Err(error) = session.close().await {
                        tracing::warn!(session_id = %session.id, %error, "close failed");
                    }
                }
                .with_current_subscriber(),
            );
        }
        while closing.join_next().await.is_some() {}
    }
}

struct Session {
    id: String,
    backend: String,
    cwd: PathBuf,
    created_at_ms: u64,
    bus: Arc<EventBus>,
    commands: mpsc::Sender<BackendCommand>,
    log: Mutex<Log>,
    /// Mirrors `Log::state` so `close` can wait for `Exited` without the lock.
    state: watch::Receiver<SessionState>,
    /// Never sent to; `changed()` fails once the disk writer has finished.
    disk_done: watch::Receiver<()>,
}

/// Everything the session lock guards. See the module docs.
struct Log {
    state: SessionState,
    events: Vec<(u64, AgentEvent)>,
    live: broadcast::Sender<SessionUpdate>,
    state_watch: watch::Sender<SessionState>,
    /// Queue to the disk writer; dropped when the session exits.
    disk: Option<mpsc::UnboundedSender<(u64, AgentEvent)>>,
}

impl Log {
    fn last_seq(&self) -> u64 {
        self.events.last().map_or(0, |(seq, _)| *seq)
    }

    fn append(&mut self, event: AgentEvent) {
        let seq = self.last_seq() + 1;
        if let Some(disk) = &self.disk {
            // The writer only stops after `disk` is dropped, so this cannot fail.
            let _ = disk.send((seq, event.clone()));
        }
        // An error only means nobody is subscribed.
        let _ = self.live.send(SessionUpdate::Event {
            seq,
            event: event.clone(),
        });
        self.events.push((seq, event));
    }

    /// `Exited` is final: later transitions are ignored.
    fn set_state(&mut self, state: SessionState) {
        if self.state == state || self.state == SessionState::Exited {
            return;
        }
        self.state = state;
        self.state_watch.send_replace(state);
        let _ = self.live.send(SessionUpdate::State(state));
        if state == SessionState::Exited {
            self.disk = None;
        }
    }
}

impl Session {
    fn start(
        id: String,
        backend: String,
        cwd: PathBuf,
        commands: mpsc::Sender<BackendCommand>,
        bus: Arc<EventBus>,
    ) -> Self {
        let (live, _) = broadcast::channel(LIVE_CAPACITY);
        let (state_watch, state) = watch::channel(SessionState::Starting);
        let (disk, lines) = mpsc::unbounded_channel();
        let (disk_done_tx, disk_done) = watch::channel(());
        let path = log_path(&paths::sessions_dir(), &id);
        tokio::spawn(write_log(path, lines, disk_done_tx).with_current_subscriber());
        Self {
            id,
            backend,
            cwd,
            created_at_ms: now_ms(),
            bus,
            commands,
            log: Mutex::new(Log {
                state: SessionState::Starting,
                events: Vec::new(),
                live,
                state_watch,
                disk: Some(disk),
            }),
            state,
            disk_done,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_exited(&self) -> bool {
        self.lock().state == SessionState::Exited
    }

    fn info(&self) -> SessionInfo {
        let log = self.lock();
        SessionInfo {
            id: self.id.clone(),
            backend: self.backend.clone(),
            cwd: self.cwd.clone(),
            state: log.state,
            created_at_ms: self.created_at_ms,
            last_seq: log.last_seq(),
        }
    }

    fn subscribe(&self, from_seq: u64) -> Subscription {
        let log = self.lock();
        let start = log.events.partition_point(|(seq, _)| *seq <= from_seq);
        Subscription {
            state: log.state,
            last_seq: log.last_seq(),
            replay: log.events[start..].to_vec(),
            live: log.live.subscribe(),
        }
    }

    /// Passes a backend event through the bus, records the result and applies
    /// the state change the original event implies (even if the bus dropped it).
    fn ingest(&self, event: AgentEvent) {
        let transition = match &event {
            AgentEvent::TurnCompleted { .. } => Some(SessionState::Idle),
            AgentEvent::SessionExited { .. } => Some(SessionState::Exited),
            _ => None,
        };
        let events = self.bus.process(&self.id, event);
        let mut log = self.lock();
        for event in events {
            log.append(event);
        }
        if let Some(state) = transition {
            log.set_state(state);
        }
    }

    /// [`Self::ingest`], but a panic (in an interceptor, say) exits the session
    /// instead of unwinding. Returns false if it panicked.
    fn ingest_guarded(&self, event: AgentEvent) -> bool {
        let Err(panic) = catch_unwind(AssertUnwindSafe(|| self.ingest(event))) else {
            return true;
        };
        let reason = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown cause".into());
        tracing::error!(session_id = %self.id, %reason, "session pump panicked");
        // Bypasses the bus, which may be what panicked.
        let mut log = self.lock();
        if log.state != SessionState::Exited {
            log.append(AgentEvent::BackendError {
                message: format!("session pump panicked: {reason}"),
            });
            log.append(AgentEvent::SessionExited { code: None });
            log.set_state(SessionState::Exited);
        }
        drop(log);
        // Nothing reads the backend's events any more: ask it to stop.
        if let Err(error) = self.commands.try_send(BackendCommand::Shutdown) {
            tracing::warn!(
                session_id = %self.id,
                %error,
                "cannot ask the backend to shut down after the pump panicked; it may keep running"
            );
        }
        false
    }

    /// The error for a command channel that is closed: the session has exited,
    /// or (if it has not, yet) its backend no longer takes commands.
    fn closed_error(&self) -> SessionError {
        if self.is_exited() {
            SessionError::Exited(self.id.clone())
        } else {
            SessionError::Backend(format!(
                "the backend of session {} no longer accepts messages",
                self.id
            ))
        }
    }

    /// Records a `BackendError` (bypassing the bus) unless the session has exited.
    fn record_error(&self, message: String) {
        let mut log = self.lock();
        if log.state != SessionState::Exited {
            log.append(AgentEvent::BackendError { message });
        }
    }

    /// Records the message as `UserMessage`, marks the session `Running` and
    /// hands the message to the backend, all in one critical section, so the
    /// backend receives messages in the order the log records them.
    async fn send(&self, text: String) -> Result<(), SessionError> {
        // Fast path: an exited backend may never free a slot in a full
        // channel, so waiting for capacity could block for good.
        if self.is_exited() {
            return Err(SessionError::Exited(self.id.clone()));
        }
        let events = self
            .bus
            .process(&self.id, AgentEvent::UserMessage { text: text.clone() });
        // Wait for channel capacity before taking the lock; sending on the
        // permit is then synchronous.
        let permit = self
            .commands
            .reserve()
            .await
            .map_err(|_| self.closed_error())?;
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        for event in events {
            log.append(event);
        }
        log.set_state(SessionState::Running);
        permit.send(BackendCommand::UserMessage(text));
        Ok(())
    }

    async fn command(&self, command: BackendCommand) -> Result<(), SessionError> {
        if self.is_exited() {
            return Err(SessionError::Exited(self.id.clone()));
        }
        self.commands
            .send(command)
            .await
            .map_err(|_| self.closed_error())
    }

    async fn close(&self) -> Result<(), SessionError> {
        let mut state = self.state.clone();
        let mut disk_done = self.disk_done.clone();
        let shutdown = async {
            if !self.is_exited() {
                // A closed channel means the backend is already going away.
                let _ = self.commands.send(BackendCommand::Shutdown).await;
            }
            // Neither sender is dropped before the state is `Exited`, so these
            // only return once the session has exited and its log is written.
            let _ = state.wait_for(|s| *s == SessionState::Exited).await;
            let _ = disk_done.changed().await;
        };
        tokio::time::timeout(CLOSE_TIMEOUT, shutdown)
            .await
            .map_err(|_| {
                SessionError::Backend(format!(
                    "session {} did not exit within {} s",
                    self.id,
                    CLOSE_TIMEOUT.as_secs()
                ))
            })?;
        tracing::info!(session_id = %self.id, "session closed");
        Ok(())
    }
}

/// Feeds the backend's events into the session until the backend closes the
/// stream. A stream that ends without `SessionExited` still exits the session.
/// A panic while handling an event exits the session (see `ingest_guarded`).
async fn pump(session: Arc<Session>, mut events: mpsc::Receiver<AgentEvent>) {
    while let Some(event) = events.recv().await {
        if !session.ingest_guarded(event) {
            return;
        }
    }
    if !session.is_exited() {
        tracing::warn!(session_id = %session.id, "backend ended without SessionExited");
        session.ingest_guarded(AgentEvent::SessionExited { code: None });
    }
}

#[derive(Serialize)]
struct LogLine<'a> {
    seq: u64,
    event: &'a AgentEvent,
}

/// Appends each queued event to `path` as one JSON line until the queue closes.
/// Errors are logged (once per run of failures) and the line is skipped.
async fn write_log(
    path: PathBuf,
    mut lines: mpsc::UnboundedReceiver<(u64, AgentEvent)>,
    _done: watch::Sender<()>,
) {
    let mut file = None;
    let mut failing = false;
    while let Some((seq, event)) = lines.recv().await {
        match append_line(&mut file, &path, seq, &event).await {
            Ok(()) => failing = false,
            Err(error) => {
                // Reopen on the next line, in case the problem was transient.
                file = None;
                if !failing {
                    tracing::warn!(
                        path = %path.display(),
                        seq,
                        %error,
                        "cannot write the session log; the session continues"
                    );
                }
                failing = true;
            }
        }
    }
}

async fn append_line(
    file: &mut Option<tokio::fs::File>,
    path: &Path,
    seq: u64,
    event: &AgentEvent,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(&LogLine { seq, event })?;
    line.push(b'\n');
    let file = match file {
        Some(file) => file,
        None => {
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir).await?;
            }
            let opened = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .await?;
            file.insert(opened)
        }
    };
    file.write_all(&line).await?;
    file.flush().await
}

/// The first id from `candidates` that no session in `sessions` uses and that
/// has no log file in `dir` (left by this or an earlier server run).
fn unique_id(
    sessions: &[Arc<Session>],
    dir: &Path,
    mut candidates: impl FnMut() -> String,
) -> String {
    loop {
        let id = candidates();
        if !sessions.iter().any(|s| s.id == id) && !log_path(dir, &id).exists() {
            return id;
        }
    }
}

fn log_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

/// 8 lowercase hex digits, hard to predict but not cryptographically random.
fn random_id() -> String {
    // std seeds `RandomState` keys randomly once per thread and changes them
    // for every new instance, so hashing the current time with them gives an
    // unpredictable value. Collisions are left to `unique_id` to reject.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    format!("{:08x}", hasher.finish() >> 32)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use h7_protocol::test_support::TempHome;
    use tokio::sync::broadcast::error::TryRecvError;

    use super::*;
    use crate::backend::fake::FakeBackend;
    use crate::bus::Interceptor;

    const WAIT: Duration = Duration::from_secs(5);

    fn manager_with(bus: EventBus) -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        SessionManager::new(registry, bus)
    }

    fn manager() -> SessionManager {
        manager_with(EventBus::new())
    }

    fn params(prompt: Option<&str>) -> SessionCreateParams {
        SessionCreateParams {
            backend: "fake".into(),
            cwd: std::env::temp_dir(),
            prompt: prompt.map(str::to_string),
            permission_mode: None,
        }
    }

    /// Replay from seq 1, then live events, up to and including the first one matching `stop`.
    async fn events_until(
        sessions: &SessionManager,
        id: &str,
        stop: fn(&AgentEvent) -> bool,
    ) -> Vec<(u64, AgentEvent)> {
        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(id, 0).unwrap();
        let mut events = replay;
        while !events.iter().any(|(_, e)| stop(e)) {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .expect("timed out waiting for an event")
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                events.push((seq, event));
            }
        }
        events
    }

    fn is_turn_end(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::TurnCompleted { .. })
    }

    fn is_exit(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::SessionExited { .. })
    }

    fn seqs(events: &[(u64, AgentEvent)]) -> Vec<u64> {
        events.iter().map(|(seq, _)| *seq).collect()
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    /// The seven events of a fake session created with prompt `hi`.
    fn hi_turn() -> Vec<AgentEvent> {
        vec![
            AgentEvent::SessionStarted {
                backend: "fake".into(),
                model: Some("fake-1".into()),
                backend_session_id: None,
            },
            AgentEvent::UserMessage { text: "hi".into() },
            text("echo: ", true),
            text("hi", true),
            text("echo: hi", false),
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("echo: hi".into()),
            },
        ]
    }

    #[tokio::test]
    async fn create_with_prompt_runs_a_turn() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("hi"))).await.unwrap();
        assert_eq!(id.len(), 8);
        assert!(
            id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
            "{id}"
        );

        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(seqs(&events), (1..=7).collect::<Vec<_>>());
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(events, hi_turn());

        let list = sessions.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].backend, "fake");
        assert_eq!(list[0].state, SessionState::Idle);
        assert_eq!(list[0].last_seq, 7);
    }

    #[tokio::test]
    async fn state_moves_through_starting_running_idle() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(None)).await.unwrap();
        assert_eq!(sessions.list()[0].state, SessionState::Starting);

        let Subscription { mut live, .. } = sessions.subscribe(&id, 0).unwrap();
        sessions.send(&id, "hi".into()).await.unwrap();
        let mut states = Vec::new();
        while states.last() != Some(&SessionState::Idle) {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .unwrap()
                .unwrap();
            if let SessionUpdate::State(state) = update {
                states.push(state);
            }
        }
        assert_eq!(states, vec![SessionState::Running, SessionState::Idle]);
    }

    #[tokio::test]
    async fn late_subscribe_replays_everything() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("hi"))).await.unwrap();
        events_until(&sessions, &id, is_turn_end).await;

        let mut sub = sessions.subscribe(&id, 0).unwrap();
        assert_eq!(seqs(&sub.replay), (1..=7).collect::<Vec<_>>());
        assert!(matches!(sub.live.try_recv(), Err(TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn from_seq_skips() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("hi"))).await.unwrap();
        events_until(&sessions, &id, is_turn_end).await;

        let sub = sessions.subscribe(&id, 5).unwrap();
        assert_eq!(seqs(&sub.replay), vec![6, 7]);
        assert_eq!(sub.replay[0].1, hi_turn()[5]);
        assert_eq!(sub.replay[1].1, hi_turn()[6]);
    }

    #[tokio::test]
    async fn no_gap_between_replay_and_live() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("slow"))).await.unwrap();
        // Wait until the turn is in its 500 ms pause: both partials are out.
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;

        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(&id, 0).unwrap();
        let replayed = replay.len();
        let mut events = replay;
        while !events.iter().any(|(_, e)| is_turn_end(e)) {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .unwrap()
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                events.push((seq, event));
            }
        }
        // The subscription really straddled the turn: some replayed, some live.
        assert!(replayed >= 4, "replayed {replayed}");
        assert!(events.len() > replayed, "nothing arrived live");
        assert_eq!(seqs(&events), (1..=7).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn interrupt_ends_a_slow_turn() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("slow"))).await.unwrap();
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;
        sessions.interrupt(&id).await.unwrap();

        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(
            events.last().unwrap().1,
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None
            }
        );
        assert_eq!(sessions.list()[0].state, SessionState::Idle);
    }

    #[tokio::test]
    async fn send_to_exited_session_fails() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("crash"))).await.unwrap();
        let events = events_until(&sessions, &id, is_exit).await;
        assert_eq!(
            events.last().unwrap().1,
            AgentEvent::SessionExited { code: Some(1) }
        );
        assert_eq!(sessions.list()[0].state, SessionState::Exited);

        let err = sessions.send(&id, "hi".into()).await.unwrap_err();
        assert!(
            matches!(err, SessionError::Exited(ref s) if *s == id),
            "{err:?}"
        );
        // The session stays listed.
        assert_eq!(sessions.list().len(), 1);
    }

    #[tokio::test]
    async fn close_shuts_the_backend_down() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(None)).await.unwrap();
        sessions.close(&id).await.unwrap();

        let info = &sessions.list()[0];
        assert_eq!(info.state, SessionState::Exited);
        let sub = sessions.subscribe(&id, 0).unwrap();
        assert_eq!(
            sub.replay.last().unwrap().1,
            AgentEvent::SessionExited { code: Some(0) }
        );
        // Closing again is harmless.
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn close_all_closes_every_session() {
        let _home = TempHome::new();
        let sessions = manager();
        sessions.create(params(None)).await.unwrap();
        sessions.create(params(Some("hi"))).await.unwrap();
        sessions.close_all().await;
        let list = sessions.list();
        assert_eq!(list.len(), 2);
        assert!(
            list.iter().all(|s| s.state == SessionState::Exited),
            "{list:?}"
        );
    }

    #[tokio::test]
    async fn list_is_oldest_first_and_ids_are_unique() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut ids = Vec::new();
        for _ in 0..5 {
            ids.push(sessions.create(params(None)).await.unwrap());
        }
        let listed: Vec<_> = sessions.list().into_iter().map(|s| s.id).collect();
        assert_eq!(listed, ids);
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
    }

    #[tokio::test]
    async fn unknown_backend() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut p = params(None);
        p.backend = "nope".into();
        let err = sessions.create(p).await.unwrap_err();
        assert!(
            matches!(err, SessionError::UnknownBackend(ref b) if b == "nope"),
            "{err:?}"
        );
        assert!(sessions.list().is_empty());
    }

    #[tokio::test]
    async fn unknown_session() {
        let _home = TempHome::new();
        let sessions = manager();
        let is_not_found =
            |e: &SessionError| matches!(e, SessionError::NotFound(id) if id == "nope");
        assert!(is_not_found(&sessions.subscribe("nope", 0).err().unwrap()));
        assert!(is_not_found(
            &sessions.send("nope", "x".into()).await.unwrap_err()
        ));
        assert!(is_not_found(&sessions.interrupt("nope").await.unwrap_err()));
        assert!(is_not_found(&sessions.close("nope").await.unwrap_err()));
    }

    #[tokio::test]
    async fn events_are_written_to_disk() {
        let home = TempHome::new();
        let sessions = manager();
        let id = sessions.create(params(Some("hi"))).await.unwrap();
        events_until(&sessions, &id, is_turn_end).await;
        // Closing waits for the log file to be flushed.
        sessions.close(&id).await.unwrap();
        let logged = sessions.subscribe(&id, 0).unwrap().replay;

        let path = home.path().join("sessions").join(format!("{id}.jsonl"));
        let content = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = content.lines().collect();
        assert_eq!(lines.len(), logged.len(), "{content}");
        for (line, (seq, event)) in lines.iter().zip(&logged) {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(value["seq"], *seq, "{line}");
            let on_disk: AgentEvent = serde_json::from_value(value["event"].clone()).unwrap();
            assert_eq!(&on_disk, event);
        }
        assert_eq!(seqs(&logged), (1..=8).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn log_write_failure_does_not_stop_the_session() {
        let home = TempHome::new();
        // A file where the sessions directory should be makes every write fail.
        std::fs::write(home.path().join("sessions"), b"not a directory").unwrap();
        let sessions = manager();
        let id = sessions.create(params(Some("hi"))).await.unwrap();
        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(events.len(), 7);
        sessions.send(&id, "again".into()).await.unwrap();
        sessions.close(&id).await.unwrap();
        assert_eq!(sessions.list()[0].state, SessionState::Exited);
    }

    /// Connection tasks are spawned, so they can only await `Send` futures.
    #[test]
    fn manager_futures_are_send() {
        fn assert_send<T: Send>(_: &T) {}
        let sessions = manager();
        assert_send(&sessions.create(params(None)));
        assert_send(&sessions.send("x", String::new()));
        assert_send(&sessions.interrupt("x"));
        assert_send(&sessions.close("x"));
        assert_send(&sessions.close_all());
    }

    struct DropPartials;
    impl Interceptor for DropPartials {
        fn intercept(&self, _: &str, event: AgentEvent) -> Vec<AgentEvent> {
            match event {
                AgentEvent::AssistantText { partial: true, .. } => vec![],
                other => vec![other],
            }
        }
    }

    #[tokio::test]
    async fn bus_can_drop_events() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropPartials));
        let sessions = manager_with(bus);
        let id = sessions.create(params(Some("hi"))).await.unwrap();
        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(seqs(&events), (1..=5).collect::<Vec<_>>());
        let expected: Vec<_> = hi_turn()
            .into_iter()
            .filter(|e| !matches!(e, AgentEvent::AssistantText { partial: true, .. }))
            .collect();
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(events, expected);
        assert_eq!(sessions.list()[0].last_seq, 5);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_sends_reach_the_backend_in_log_order() {
        const SENDS: usize = 20;
        let _home = TempHome::new();
        let sessions = Arc::new(manager());
        let id = sessions.create(params(None)).await.unwrap();

        let mut senders = JoinSet::new();
        for i in 0..SENDS {
            let sessions = sessions.clone();
            let id = id.clone();
            senders.spawn(async move { sessions.send(&id, format!("m{i}")).await });
        }
        while let Some(sent) = senders.join_next().await {
            sent.unwrap().unwrap();
        }

        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(&id, 0).unwrap();
        let mut events: Vec<_> = replay.into_iter().map(|(_, e)| e).collect();
        while events.iter().filter(|e| is_turn_end(e)).count() < SENDS {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .expect("timed out waiting for the turns")
                .unwrap();
            if let SessionUpdate::Event { event, .. } = update {
                events.push(event);
            }
        }
        let logged: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::UserMessage { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let answered: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::AssistantText {
                    text,
                    partial: false,
                } => text.strip_prefix("echo: ").map(str::to_string),
                _ => None,
            })
            .collect();
        assert_eq!(logged.len(), SENDS);
        assert_eq!(logged, answered);
    }

    /// Panics on the fake's partial echo of `boom`.
    struct PanicOnBoom;
    impl Interceptor for PanicOnBoom {
        fn intercept(&self, _: &str, event: AgentEvent) -> Vec<AgentEvent> {
            if event == text("boom", true) {
                panic!("interceptor exploded");
            }
            vec![event]
        }
    }

    #[tokio::test]
    async fn interceptor_panic_exits_the_session() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(PanicOnBoom));
        let sessions = manager_with(bus);
        let id = sessions.create(params(Some("boom"))).await.unwrap();

        let events = events_until(&sessions, &id, is_exit).await;
        let n = events.len();
        assert!(n >= 2, "{events:?}");
        assert!(
            matches!(
                &events[n - 2].1,
                AgentEvent::BackendError { message } if message.contains("session pump panicked")
            ),
            "{events:?}"
        );
        assert_eq!(events[n - 1].1, AgentEvent::SessionExited { code: None });
        assert_eq!(sessions.list()[0].state, SessionState::Exited);
        sessions.close(&id).await.unwrap();

        // The manager is unaffected: a fresh session still runs a turn.
        let fresh = sessions.create(params(Some("hi"))).await.unwrap();
        let events = events_until(&sessions, &fresh, is_turn_end).await;
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(events, hi_turn());
    }

    #[test]
    fn ids_with_an_existing_log_file_are_skipped() {
        let home = TempHome::new();
        let dir = home.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("aaaaaaaa.jsonl"), b"").unwrap();
        let mut candidates = ["aaaaaaaa", "bbbbbbbb"].into_iter().map(str::to_string);
        let id = unique_id(&[], &dir, || candidates.next().unwrap());
        assert_eq!(id, "bbbbbbbb");
    }

    /// Spawns sessions whose command channel is already closed. It keeps the
    /// event senders so the sessions do not exit on their own.
    #[derive(Default)]
    struct DeafBackend {
        events: Mutex<Vec<mpsc::Sender<AgentEvent>>>,
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for DeafBackend {
        fn name(&self) -> &'static str {
            "deaf"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, _) = mpsc::channel(1);
            let (event_tx, events) = mpsc::channel(1);
            self.events.lock().unwrap().push(event_tx);
            Ok(BackendHandle { commands, events })
        }
    }

    #[tokio::test]
    async fn create_returns_the_id_when_the_prompt_cannot_be_delivered() {
        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(DeafBackend::default()));
        let sessions = SessionManager::new(registry, EventBus::new());
        let mut p = params(Some("hi"));
        p.backend = "deaf".into();
        let id = sessions.create(p).await.unwrap();

        assert_eq!(sessions.list()[0].id, id);
        assert_eq!(sessions.list()[0].state, SessionState::Starting);
        let replay = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(replay.len(), 1, "{replay:?}");
        let AgentEvent::BackendError { message } = &replay[0].1 else {
            panic!("{replay:?}");
        };
        assert!(message.contains("prompt"), "{message}");
        // The session has not exited, so the message must not say it has.
        assert!(!message.contains("exited"), "{message}");
        assert!(message.contains("no longer accepts messages"), "{message}");
    }

    /// Spawns sessions with a one-slot command channel that nobody reads, so
    /// it is full after one message. Keeps both channel ends it does not hand
    /// out, so the test can end the session and nothing closes on its own.
    #[derive(Default)]
    struct StuckBackend {
        ends: Mutex<Vec<(mpsc::Receiver<BackendCommand>, mpsc::Sender<AgentEvent>)>>,
    }

    impl StuckBackend {
        fn events(&self) -> mpsc::Sender<AgentEvent> {
            self.ends.lock().unwrap()[0].1.clone()
        }
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for StuckBackend {
        fn name(&self) -> &'static str {
            "stuck"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, command_rx) = mpsc::channel(1);
            let (event_tx, events) = mpsc::channel(8);
            self.ends.lock().unwrap().push((command_rx, event_tx));
            Ok(BackendHandle { commands, events })
        }
    }

    fn stuck_manager(bus: EventBus) -> (SessionManager, Arc<StuckBackend>) {
        let backend = Arc::new(StuckBackend::default());
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        (SessionManager::new(registry, bus), backend)
    }

    fn stuck_params() -> SessionCreateParams {
        let mut p = params(None);
        p.backend = "stuck".into();
        p
    }

    async fn wait_exited(sessions: &SessionManager) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while sessions.list()[0].state != SessionState::Exited {
            assert!(tokio::time::Instant::now() < deadline, "never exited");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Sending to an exited session whose command channel is full must fail at
    /// once rather than wait for a slot that never comes.
    #[tokio::test]
    async fn send_to_exited_session_with_a_full_channel_fails_at_once() {
        let _home = TempHome::new();
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = sessions.create(stuck_params()).await.unwrap();
        // Fills the only slot.
        sessions.send(&id, "first".into()).await.unwrap();
        backend
            .events()
            .send(AgentEvent::SessionExited { code: Some(0) })
            .await
            .unwrap();
        wait_exited(&sessions).await;

        let err = tokio::time::timeout(Duration::from_secs(1), sessions.send(&id, "x".into()))
            .await
            .expect("send blocked on a full channel of an exited session")
            .unwrap_err();
        assert!(
            matches!(err, SessionError::Exited(ref s) if *s == id),
            "{err:?}"
        );
    }

    /// An in-memory log sink for capturing `tracing` output in a test.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Captured {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    /// After a pump panic the session asks the backend to shut down; if that
    /// request cannot be queued, it must say so in the log.
    #[tokio::test]
    async fn failed_shutdown_request_after_a_pump_panic_is_logged() {
        let _home = TempHome::new();
        let captured = Captured::default();
        let sink = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || sink.clone())
            .with_ansi(false)
            .finish();
        let mut bus = EventBus::new();
        bus.add(Arc::new(PanicOnBoom));
        let (sessions, backend) = stuck_manager(bus);
        async {
            let id = sessions.create(stuck_params()).await.unwrap();
            // Fills the only slot, so the shutdown request cannot be queued.
            sessions.send(&id, "first".into()).await.unwrap();
            backend.events().send(text("boom", true)).await.unwrap();
            wait_exited(&sessions).await;
        }
        .with_subscriber(subscriber)
        .await;
        let log = captured.text();
        assert!(log.contains("cannot ask the backend to shut down"), "{log}");
    }
}

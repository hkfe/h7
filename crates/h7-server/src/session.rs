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
//! The lock is never held across an `.await`: the parts that await (sending
//! commands to the backend, waiting for exit) run after the guard's scope ends,
//! and interceptors run before it is taken. The session list has its own mutex;
//! it is released before any session lock is taken, so the two never nest.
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

        let session = {
            let mut sessions = self.sessions();
            let id = unique_id(&sessions);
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
        while let Ok(event) = events.try_recv() {
            session.ingest(event);
        }
        tokio::spawn(pump(session.clone(), events).with_current_subscriber());

        if let Some(prompt) = params.prompt {
            session.send(prompt).await?;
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
        let path = paths::sessions_dir().join(format!("{id}.jsonl"));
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

    /// Records the message as `UserMessage` and marks the session `Running`,
    /// atomically with the exited check, then forwards it to the backend.
    fn record_user_message(&self, text: &str) -> Result<(), SessionError> {
        let events = self.bus.process(
            &self.id,
            AgentEvent::UserMessage {
                text: text.to_string(),
            },
        );
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        for event in events {
            log.append(event);
        }
        log.set_state(SessionState::Running);
        Ok(())
    }

    async fn send(&self, text: String) -> Result<(), SessionError> {
        self.record_user_message(&text)?;
        self.command(BackendCommand::UserMessage(text)).await
    }

    async fn command(&self, command: BackendCommand) -> Result<(), SessionError> {
        if self.is_exited() {
            return Err(SessionError::Exited(self.id.clone()));
        }
        self.commands
            .send(command)
            .await
            .map_err(|_| SessionError::Exited(self.id.clone()))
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
async fn pump(session: Arc<Session>, mut events: mpsc::Receiver<AgentEvent>) {
    while let Some(event) = events.recv().await {
        session.ingest(event);
    }
    if !session.is_exited() {
        tracing::warn!(session_id = %session.id, "backend ended without SessionExited");
        session.ingest(AgentEvent::SessionExited { code: None });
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

/// 8 lowercase hex digits not used by any session in `sessions`.
fn unique_id(sessions: &[Arc<Session>]) -> String {
    loop {
        // Each `RandomState` gets fresh random keys, so this is a random number.
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        let id = format!("{:08x}", hasher.finish() >> 32);
        if !sessions.iter().any(|s| s.id == id) {
            return id;
        }
    }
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
        let Subscription { replay, mut live } = sessions.subscribe(id, 0).unwrap();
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

        let Subscription { replay, mut live } = sessions.subscribe(&id, 0).unwrap();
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
}

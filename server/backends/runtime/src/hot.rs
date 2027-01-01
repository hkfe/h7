//! A hot thread's backend session (spec 7.3): the engine, its inputs and
//! events mirrored and recorded, and the warm state it leaves when stopped.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_backend_contract::{Approval, BackendEvent, EventBody, SubagentStatus, SubagentSupport};
use h7_kernel::store::ActorStore;
use h7_kernel::{Address, MsgId, taint};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::codec::EntryCodec;
use crate::codes;
use crate::mirror::{Mirror, MirrorState, Record, RecordBody, Routed, kinds};
use crate::record::{LiveEvent, RecordError, Recorder};
use crate::session::{
    Engine, EngineError, Input, Life, NoTaint, SessionEvent, SessionStart, TaintPolicy,
};
use crate::warm::WarmState;

/// Plan 9's hook: a child thread is about to get its first entry. Plan 9
/// registers it there (directory entry, actor, the parent's grant attenuated)
/// before anything is written to its log.
pub trait Children: Send + Sync {
    fn opened(&self, child: &Address, parent: &Address, opaque: bool);
}

/// Registers nothing (tests, and sessions whose owner tracks no children).
pub struct NoChildren;

impl Children for NoChildren {
    fn opened(&self, _child: &Address, _parent: &Address, _opaque: bool) {}
}

/// Everything a session needs besides its engine.
pub struct SessionParts {
    /// The thread that owns the session; subagents are its children.
    pub root: Address,
    pub store: Arc<dyn ActorStore>,
    pub codec: Arc<dyn EntryCodec>,
    pub taint: Arc<dyn TaintPolicy>,
    pub support: SubagentSupport,
    pub children: Arc<dyn Children>,
    /// Where live-only events (deltas) go; dropped when absent or full.
    pub live: Option<mpsc::Sender<LiveEvent>>,
    /// The mirror of a warm session being resumed; a fresh one when absent.
    pub mirror: Option<MirrorState>,
    /// The owner's copy of every session event, handed over first.
    pub tap: Option<mpsc::Sender<SessionEvent>>,
}

impl SessionParts {
    /// No taint policy, mirrored subagents, no child registry, no live
    /// channel, a fresh mirror and no tap.
    pub fn new(
        root: Address,
        store: Arc<dyn ActorStore>,
        codec: Arc<dyn EntryCodec>,
    ) -> SessionParts {
        SessionParts {
            root,
            store,
            codec,
            taint: Arc::new(NoTaint),
            support: SubagentSupport::Mirrored,
            children: Arc::new(NoChildren),
            live: None,
            mirror: None,
            tap: None,
        }
    }
}

/// How the engine ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    /// H7 stopped it.
    pub expected: bool,
}

/// Where a session stands.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionStatus {
    Running,
    /// The engine ended; `expected` when H7 stopped it.
    Exited {
        code: Option<i32>,
        expected: bool,
    },
    /// The log could not be written; recording stopped. `exit` is set once
    /// the engine ends too, so a crash after a record failure still shows.
    RecordFailed {
        code: &'static str,
        exit: Option<Exit>,
    },
}

/// Why `stop` gives no warm state.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Record(#[from] RecordError),
    #[error("the session's recorder stopped unexpectedly")]
    Pump(#[source] tokio::task::JoinError),
}

impl SessionError {
    pub fn code(&self) -> &'static str {
        codes::RECORD_FAILED
    }
}

/// How far a stop has got. The pump drains and ends at `EngineDone`, so
/// it never depends on who else still holds an event sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    /// A stop was asked; the engine is stopping.
    Stopping,
    /// The engine's `stop` returned: everything it sent is queued.
    EngineDone,
}

struct Pumped {
    mirror: MirrorState,
    error: Option<RecordError>,
}

/// An input for the pump to record before the engine gets it.
struct Cmd {
    input: Input,
    cause: Option<MsgId>,
    /// A message that asks for a summary turn (`send_summary`).
    summary: bool,
    /// The taint a user message's entry carries (`send_marked`).
    taint: u32,
    /// `true` when the input is durable (or records nothing).
    done: oneshot::Sender<bool>,
}

/// How many user messages wait for a turn at most; older causes are dropped
/// (an engine that never reports `TurnStarted` must not grow this forever).
const QUEUED_MAX: usize = 32;

/// Whether the input writes to the log, so it must not reach the engine
/// unless that write succeeded. Interrupts and settings record nothing and
/// are always passed on.
fn recorded_input(input: &Input) -> bool {
    matches!(
        input,
        Input::User { .. }
            | Input::Approval { .. }
            | Input::Answer { .. }
            | Input::ToolResult { .. }
    )
}

/// A hot thread: one engine and the pump that mirrors and records it.
pub struct BackendSession {
    engine: Box<dyn Engine>,
    start: SessionStart,
    cmds: mpsc::Sender<Cmd>,
    phase: watch::Sender<Phase>,
    status: watch::Receiver<SessionStatus>,
    pump: JoinHandle<Pumped>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl BackendSession {
    /// Starts the pump on `events` (the engine's channel). Must be called
    /// inside a Tokio runtime.
    pub fn start(
        engine: Box<dyn Engine>,
        events: mpsc::Receiver<SessionEvent>,
        start: SessionStart,
        parts: SessionParts,
    ) -> BackendSession {
        let (status_tx, status_rx) = watch::channel(SessionStatus::Running);
        let (cmds_tx, cmds_rx) = mpsc::channel(16);
        let (phase_tx, phase_rx) = watch::channel(Phase::Running);
        let pump = Pump::new(parts, &start, status_tx, phase_rx);
        let pump = tokio::spawn(pump.run(events, cmds_rx));
        BackendSession {
            engine,
            start,
            cmds: cmds_tx,
            phase: phase_tx,
            status: status_rx,
            pump,
        }
    }

    /// Records `input` (caused by `cause`), then sends it to the engine.
    /// An input that could not be recorded (the log failed, or the recorder
    /// is gone) is not sent: [`EngineError::Unrecorded`].
    pub async fn send(&self, input: Input, cause: Option<MsgId>) -> Result<(), EngineError> {
        self.send_cmd(input, cause, false, taint::CLEAN).await
    }

    /// [`BackendSession::send`], a user message's entry marked with
    /// `taint`: a message a plugin rewrote carries the plugin taint.
    pub async fn send_marked(
        &self,
        input: Input,
        cause: Option<MsgId>,
        taint: u32,
    ) -> Result<(), EngineError> {
        self.send_cmd(input, cause, false, taint).await
    }

    /// Sends `prompt` as a summary turn (routes spec 8.2). The prompt is
    /// not logged as the person's message, the turn's start is logged
    /// with purpose `summary`, and the agent's text in that turn is not
    /// logged: the thread logs it as a `context_summary`. The tap still
    /// gets every event.
    pub async fn send_summary(&self, prompt: String) -> Result<(), EngineError> {
        let input = Input::User {
            text: prompt,
            images: Vec::new(),
        };
        self.send_cmd(input, None, true, taint::CLEAN).await
    }

    async fn send_cmd(
        &self,
        input: Input,
        cause: Option<MsgId>,
        summary: bool,
        taint: u32,
    ) -> Result<(), EngineError> {
        let (done, recorded) = oneshot::channel();
        let cmd = Cmd {
            input: input.clone(),
            cause,
            summary,
            taint,
            done,
        };
        let durable = match self.cmds.send(cmd).await {
            Ok(()) => recorded.await.unwrap_or(false),
            Err(_) => false,
        };
        if !durable && recorded_input(&input) {
            return Err(EngineError::Unrecorded);
        }
        self.engine.send(input).await
    }

    /// The engine's process now, if it has one.
    pub fn pid(&self) -> Option<u32> {
        self.engine.pid()
    }

    pub fn status(&self) -> watch::Receiver<SessionStatus> {
        self.status.clone()
    }

    /// The engine's process, to know when it is gone.
    pub fn life(&self) -> Option<Life> {
        self.engine.life()
    }

    /// Stops the engine, waits for the pump to record everything it sent,
    /// and returns the warm state (spec 7.3: hot to warm). Whether the
    /// process is gone by then is for [`Self::life`] to say.
    pub async fn stop(self, grace: Duration) -> Result<WarmState, SessionError> {
        let BackendSession {
            engine,
            start,
            cmds,
            phase,
            pump,
            ..
        } = self;
        phase.send_replace(Phase::Stopping);
        drop(cmds);
        let end = engine.stop(grace).await;
        phase.send_replace(Phase::EngineDone);
        let pumped = pump.await.map_err(SessionError::Pump)?;
        if let Some(error) = pumped.error {
            return Err(SessionError::Record(error));
        }
        Ok(WarmState::new(start, end, pumped.mirror, now_ms()))
    }
}

/// Resolves once the phase is `EngineDone`; `false` when the session was
/// dropped without a stop (the phase can no longer change).
async fn engine_done(phase: &mut watch::Receiver<Phase>) -> bool {
    phase.wait_for(|p| *p == Phase::EngineDone).await.is_ok()
}

/// Resolves once a stop is asked, or the session was dropped.
async fn stop_asked(phase: &mut watch::Receiver<Phase>) {
    let _ = phase.wait_for(|p| *p != Phase::Running).await;
}

struct Pump {
    root: Address,
    mirror: Mirror,
    recorder: Recorder,
    children: Arc<dyn Children>,
    tap: Option<mpsc::Sender<SessionEvent>>,
    status: watch::Sender<SessionStatus>,
    phase: watch::Receiver<Phase>,
    error: Option<RecordError>,
    /// Whether the record failure was handed to the tap as a notice.
    told: bool,
    /// Causes of user messages sent and not yet in a turn.
    queued: Vec<Option<MsgId>>,
    /// The running turn's cause.
    turn: Option<MsgId>,
    /// Which thread asked each open approval or question.
    asked: HashMap<String, Address>,
    cmds_open: bool,
    /// Where a summary turn stands (`send_summary`).
    summary: SummaryTurn,
}

/// Where a summary turn stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SummaryTurn {
    None,
    /// Its prompt went to the engine; the next turn is the summary turn.
    Asked,
    /// It runs: the agent's text is not logged.
    Running,
}

impl Pump {
    fn new(
        parts: SessionParts,
        start: &SessionStart,
        status: watch::Sender<SessionStatus>,
        phase: watch::Receiver<Phase>,
    ) -> Pump {
        let SessionParts {
            root,
            store,
            codec,
            taint,
            support,
            children,
            live,
            mirror,
            tap,
        } = parts;
        let mirror = match mirror {
            Some(state) => Mirror::restore(root.clone(), taint, state),
            None => Mirror::new(root.clone(), taint),
        }
        .with_support(support);
        // The codec stamps the session's route on what it writes.
        let mut recorder = Recorder::new(store, codec, root.clone())
            .with_cwd(start.cwd.clone())
            .with_route(start.route());
        if let Some(live) = live {
            recorder = recorder.with_live(live);
        }
        Pump {
            root,
            mirror,
            recorder,
            children,
            tap,
            status,
            phase,
            error: None,
            told: false,
            queued: Vec::new(),
            turn: None,
            asked: HashMap::new(),
            cmds_open: true,
            summary: SummaryTurn::None,
        }
    }

    fn stopping(&self) -> bool {
        *self.phase.borrow() != Phase::Running
    }

    async fn run(
        mut self,
        mut events: mpsc::Receiver<SessionEvent>,
        mut cmds: mpsc::Receiver<Cmd>,
    ) -> Pumped {
        let mut phase = self.phase.clone();
        let mut phase_open = true;
        loop {
            // Events first: an input reaches the engine only after it is
            // recorded, so no event already queued can belong to a queued
            // input, and a turn's cause is pinned before later inputs count.
            tokio::select! {
                biased;
                event = events.recv() => match event {
                    Some(event) => self.event(event, &mut cmds).await,
                    None => break,
                },
                cmd = cmds.recv(), if self.cmds_open => match cmd {
                    Some(cmd) => self.command(cmd).await,
                    None => self.cmds_open = false,
                },
                done = engine_done(&mut phase), if phase_open => {
                    if !done {
                        phase_open = false;
                        continue;
                    }
                    // The engine's stop returned: all it sent is queued.
                    while let Ok(event) = events.try_recv() {
                        self.event(event, &mut cmds).await;
                    }
                    break;
                }
            }
        }
        // The engine closed its channel without an exit event, or said more
        // after it.
        let expected = self.stopping();
        self.end_agents(expected).await;
        if self.error.is_none()
            && let Err(e) = self.recorder.flush_dirty().await
        {
            self.fail(e);
        }
        self.exited(Exit {
            code: None,
            expected,
        });
        Pumped {
            mirror: self.mirror.state(),
            error: self.error,
        }
    }

    /// Hands `event` to the tap. While it waits, inputs are still recorded
    /// (so `send` never waits on the tap's reader); once a stop is asked,
    /// what does not fit is dropped.
    async fn tap(&mut self, event: &SessionEvent, cmds: &mut mpsc::Receiver<Cmd>) {
        let Some(tap) = self.tap.clone() else { return };
        if self.stopping() {
            let _ = tap.try_send(event.clone());
            return;
        }
        let send = tap.send(event.clone());
        tokio::pin!(send);
        let mut phase = self.phase.clone();
        loop {
            tokio::select! {
                _ = &mut send => return,
                _ = stop_asked(&mut phase) => {
                    let _ = tap.try_send(event.clone());
                    return;
                }
                cmd = cmds.recv(), if self.cmds_open => match cmd {
                    Some(cmd) => self.command(cmd).await,
                    None => self.cmds_open = false,
                },
            }
        }
    }

    async fn event(&mut self, event: SessionEvent, cmds: &mut mpsc::Receiver<Cmd>) {
        // Pin the cause before the tap wait, which records later inputs.
        if let SessionEvent::Backend(e) = &event
            && e.agent.is_none()
            && matches!(e.body, EventBody::TurnStarted)
        {
            self.turn = self.queued.drain(..).next_back().flatten();
        }
        self.tap(&event, cmds).await;
        match event {
            SessionEvent::Backend(event) => {
                // A model the backend reports is the route's from here on.
                if event.agent.is_none()
                    && let EventBody::ModelChanged { model } = &event.body
                {
                    self.recorder.set_model(model);
                }
                let main = event.agent.is_none();
                let started = main && matches!(event.body, EventBody::TurnStarted);
                let ended = main && matches!(event.body, EventBody::TurnEnded { .. });
                if started && self.summary == SummaryTurn::Asked {
                    self.summary = SummaryTurn::Running;
                }
                let routed = self.mirror.route(event);
                let cause = self.turn;
                for one in routed {
                    if let Some(one) = self.summary_record(one, started) {
                        self.record(one, cause).await;
                    }
                }
                if ended {
                    self.summary = SummaryTurn::None;
                }
            }
            SessionEvent::Exited { code, expected, .. } => {
                self.end_agents(expected).await;
                if self.error.is_none()
                    && let Err(e) = self.recorder.flush_dirty().await
                {
                    self.fail(e);
                }
                self.exited(Exit { code, expected });
            }
        }
    }

    /// Records the end of every subagent still open. They ran in the engine's
    /// process tree, which is gone, and nothing else will say that they
    /// ended: their threads would show as running for good.
    async fn end_agents(&mut self, expected: bool) {
        let status = if expected {
            SubagentStatus::Stopped
        } else {
            SubagentStatus::Interrupted
        };
        let cause = self.turn;
        for one in self.mirror.end_all(status) {
            self.record(one, cause).await;
        }
    }

    /// Reports the engine's end, once: the first exit wins. After a record
    /// failure it is kept beside the failure rather than hiding it.
    fn exited(&self, exit: Exit) {
        self.status.send_if_modified(|status| match status {
            SessionStatus::Running => {
                *status = SessionStatus::Exited {
                    code: exit.code,
                    expected: exit.expected,
                };
                true
            }
            SessionStatus::RecordFailed {
                exit: slot @ None, ..
            } => {
                *slot = Some(exit);
                true
            }
            SessionStatus::Exited { .. } | SessionStatus::RecordFailed { .. } => false,
        });
    }

    /// What a summary turn records of `one`: its start with purpose
    /// `summary`, and none of the agent's text, which the thread logs as
    /// the summary. Anything else as it is.
    fn summary_record(&self, one: Routed, started: bool) -> Option<Routed> {
        if self.summary != SummaryTurn::Running {
            return Some(one);
        }
        match one {
            Routed::Log(mut r) if r.thread == self.root => {
                if started && matches!(r.body, RecordBody::Event(EventBody::TurnStarted)) {
                    r.body = RecordBody::SummaryTurn;
                } else if matches!(r.body, RecordBody::Event(EventBody::Text { .. })) {
                    return None;
                }
                Some(Routed::Log(r))
            }
            Routed::Live { thread, body } => match body {
                EventBody::TextDelta { .. } if thread == self.root => None,
                body => Some(Routed::Live { thread, body }),
            },
            one => Some(one),
        }
    }

    async fn command(&mut self, cmd: Cmd) {
        let Cmd {
            input,
            cause,
            summary,
            taint: marked,
            done,
        } = cmd;
        let gated = matches!(input, Input::Approval { .. } | Input::Answer { .. });
        if gated
            && self.error.is_none()
            && let Err(e) = self.recorder.flush_dirty().await
        {
            // What the agent did before the gated tool runs is durable first.
            self.fail(e);
        }
        let routed = match input {
            // H7's own prompt is not the person's message: the turn's
            // start says what it is.
            Input::User { .. } if summary => {
                if self.queued.len() >= QUEUED_MAX {
                    self.queued.remove(0);
                }
                self.queued.push(cause);
                self.summary = SummaryTurn::Asked;
                Vec::new()
            }
            Input::User { text, images } => {
                // A summary prompt whose turn never started is over.
                if self.summary == SummaryTurn::Asked {
                    self.summary = SummaryTurn::None;
                }
                if self.queued.len() >= QUEUED_MAX {
                    self.queued.remove(0);
                }
                self.queued.push(cause);
                // The agent gets a seed's history (or an old swap's
                // handoff); the log keeps only what the person wrote.
                let body = RecordBody::UserMessage {
                    text: crate::handoff::without_frame(&text).to_owned(),
                    images: images.len(),
                };
                vec![Routed::Log(Record {
                    thread: self.root.clone(),
                    kind: kinds::USER_MESSAGE,
                    body,
                    taint: marked,
                })]
            }
            Input::Approval {
                request_id,
                approval,
                mode,
            } => {
                let thread = self
                    .asked
                    .remove(&request_id)
                    .unwrap_or_else(|| self.root.clone());
                let (decision, edited, reason) = match approval {
                    Approval::Allow => ("allow", None, None),
                    Approval::AllowEdited(input) => ("allow_edited", Some(input), None),
                    Approval::Deny(reason) => ("deny", None, Some(reason)),
                };
                let body = RecordBody::Approval {
                    request_id,
                    decision: decision.to_owned(),
                    edited,
                    reason,
                    mode,
                };
                vec![Routed::Log(Record {
                    thread,
                    kind: kinds::APPROVAL,
                    body,
                    taint: taint::CLEAN,
                })]
            }
            Input::Answer {
                request_id,
                answers,
            } => {
                let thread = self
                    .asked
                    .remove(&request_id)
                    .unwrap_or_else(|| self.root.clone());
                let body = RecordBody::Answer {
                    request_id,
                    answers,
                };
                vec![Routed::Log(Record {
                    thread,
                    kind: kinds::ANSWER,
                    body,
                    taint: taint::CLEAN,
                })]
            }
            Input::ToolResult {
                id,
                output,
                is_error,
            } => self.mirror.route(BackendEvent::main(EventBody::ToolResult {
                id,
                output,
                is_error,
            })),
            Input::Precheck { .. }
            | Input::Interrupt
            | Input::SetModel { .. }
            | Input::SetMode { .. }
            | Input::SetEffort { .. } => Vec::new(),
        };
        for one in routed {
            self.record(one, cause).await;
        }
        let _ = done.send(self.error.is_none());
    }

    async fn record(&mut self, routed: Routed, cause: Option<MsgId>) {
        if self.error.is_some() {
            return;
        }
        if let Routed::Log(Record { thread, body, .. }) = &routed {
            match body {
                RecordBody::AgentStarted {
                    child,
                    parent,
                    opaque,
                    ..
                } if thread == child => self.children.opened(child, parent, *opaque),
                RecordBody::Event(
                    EventBody::ApprovalNeeded { request_id, .. }
                    | EventBody::Question { request_id, .. },
                ) => {
                    self.asked.insert(request_id.clone(), thread.clone());
                }
                RecordBody::Event(EventBody::ApprovalCancelled { request_id }) => {
                    self.asked.remove(request_id);
                }
                _ => {}
            }
        }
        if let Err(e) = self.recorder.record(routed, cause).await {
            self.fail(e);
        }
    }

    /// Stops recording. The log is what failed, so the owner hears it as a
    /// coded notice on the tap (once per session).
    fn fail(&mut self, e: RecordError) {
        let failed = e.code();
        self.status.send_modify(|status| {
            let exit = match status {
                SessionStatus::Exited { code, expected } => Some(Exit {
                    code: *code,
                    expected: *expected,
                }),
                SessionStatus::RecordFailed { exit, .. } => *exit,
                SessionStatus::Running => None,
            };
            *status = SessionStatus::RecordFailed { code: failed, exit };
        });
        if !self.told
            && let Some(tap) = &self.tap
        {
            self.told = true;
            let text = format!("recording stopped: {e}");
            let notice = BackendEvent::main(EventBody::error(codes::RECORD_FAILED, text));
            let _ = tap.try_send(SessionEvent::Backend(notice));
        }
        self.error = Some(e);
    }
}

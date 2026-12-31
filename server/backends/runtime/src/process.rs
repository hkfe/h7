//! One backend CLI process: stdin, stdout, stderr, its requests, its exit.
//! Three tasks: the run loop (stdout, inputs, ticks, exit), a stdin writer
//! (a large write never stops the reading of stdout) and a stopper (`stop`
//! never depends on anyone reading the events).

use std::collections::VecDeque;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_backend_contract::{BackendEvent, EventBody, TurnStatus, Usage};
use h7_warden::Vault;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::codes;
use crate::io_tap::{self, IoStream, LineSplit};
use crate::launch::{self, SpawnError};
use crate::rpc::RpcOutbox;
use crate::session::{
    BoxFuture, CliDriver, Engine, EngineError, Input, Life, Observed, Reaction, RunEnd,
    SessionEvent, SessionStart, Stopped,
};
use crate::tree::ProcessTree;

#[derive(Clone, Copy, Debug)]
pub struct ProcessOptions {
    /// How long a request may wait for its answer before it is reported.
    pub stall: Duration,
    pub tick: Duration,
    /// After the process exits, how long its last output may take.
    pub exit_drain: Duration,
    /// How long a killed process may take to be gone, before a stop says
    /// that it is not confirmed.
    pub kill_wait: Duration,
    /// How long a process whose session was refused may take to end.
    pub refused_grace: Duration,
    pub stderr_tail: usize,
    pub channel: usize,
}

impl Default for ProcessOptions {
    fn default() -> ProcessOptions {
        ProcessOptions {
            stall: Duration::from_secs(60),
            tick: Duration::from_secs(1),
            exit_drain: Duration::from_secs(2),
            kill_wait: Duration::from_secs(5),
            refused_grace: Duration::from_secs(2),
            stderr_tail: 8192,
            channel: 1024,
        }
    }
}

enum Ctl {
    Input(Input, oneshot::Sender<Result<(), EngineError>>),
}

/// `None` while running; the grace once a stop is asked.
type StopSignal = watch::Receiver<Option<Duration>>;

pub struct CliEngine {
    ctl: mpsc::Sender<Ctl>,
    stop: watch::Sender<Option<Duration>>,
    done: oneshot::Receiver<RunEnd>,
    /// The process that runs now: a fallback launch has its own.
    pid: Arc<AtomicU32>,
    life: Life,
    kill_wait: Duration,
}

/// A pid shared with the run loop; 0 is none.
fn pid_of(pid: &AtomicU32) -> Option<u32> {
    Some(pid.load(Ordering::SeqCst)).filter(|p| *p != 0)
}

impl CliEngine {
    pub fn spawn(
        driver: Box<dyn CliDriver>,
        start: &SessionStart,
        vault: &Vault,
        options: ProcessOptions,
    ) -> Result<(CliEngine, mpsc::Receiver<SessionEvent>), SpawnError> {
        let spec = driver.launch()?;
        let spawned = launch::spawn(&spec, vault)?;
        // Built now: the vault is only lent for the spawn. One that cannot
        // be built is no fallback.
        let fallback = driver.fallback().and_then(|spec| {
            Some(Fallback {
                command: launch::command(&spec, vault).ok()?,
                program: spec.program.display().to_string(),
            })
        });
        let pid = spawned.pid;
        let live = Arc::new(AtomicU32::new(pid.unwrap_or(0)));
        let kept = Arc::new(Kept {
            on: AtomicBool::new(fallback.is_some()),
            lost: AtomicUsize::new(0),
        });
        let (events_tx, events_rx) = mpsc::channel(options.channel.max(1));
        let (ctl_tx, ctl_rx) = mpsc::channel(64);
        let (stop_tx, stop_rx) = watch::channel(None);
        let (done_tx, done_rx) = oneshot::channel();
        let (over, life) = Life::new();
        let rpc = RpcOutbox::new(driver.jsonrpc_version());
        let observed = Observed::new(start);
        let program = spec.program.display().to_string();
        let run = Run {
            driver,
            rpc,
            observed,
            events: events_tx,
            options,
            program,
            stop: stop_rx,
            lines: None,
            pid,
            live: live.clone(),
            out_split: LineSplit::default(),
            killed: Arc::new(AtomicBool::new(false)),
            lost: false,
            fallback,
            kept,
        };
        tokio::spawn(async move {
            let end = run.run(spawned, ctl_rx, over).await;
            let _ = done_tx.send(end);
        });
        Ok((
            CliEngine {
                ctl: ctl_tx,
                stop: stop_tx,
                done: done_rx,
                pid: live,
                life,
                kill_wait: options.kill_wait,
            },
            events_rx,
        ))
    }

    pub fn pid(&self) -> Option<u32> {
        pid_of(&self.pid)
    }
}

impl Engine for CliEngine {
    fn pid(&self) -> Option<u32> {
        pid_of(&self.pid)
    }

    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.ctl
                .send(Ctl::Input(input, tx))
                .await
                .map_err(|_| EngineError::Gone)?;
            rx.await.map_err(|_| EngineError::Gone)?
        })
    }

    fn life(&self) -> Option<Life> {
        Some(self.life.clone())
    }

    fn stop(self: Box<Self>, grace: Duration) -> BoxFuture<'static, RunEnd> {
        let CliEngine {
            ctl,
            stop,
            done,
            life,
            kill_wait,
            ..
        } = *self;
        // The stop is asked now, not when the future is first polled, and
        // before `ctl` drops: a closed `ctl` with no stop asked reads as a
        // dropped engine, which kills the process without its grace.
        // A watch send never waits: the stopper and the writer act on it
        // even while the run loop is waiting on a full event channel.
        stop.send_replace(Some(grace));
        drop(ctl);
        Box::pin(async move {
            // Kept until the run ends: a dropped watch sender also reads as a stop.
            let _stop = stop;
            if !life.wait_over(grace.saturating_add(kill_wait)).await {
                return RunEnd {
                    stopped: Stopped::NotConfirmed,
                    ..RunEnd::default()
                };
            }
            // `Err` only if the run task panicked: its events channel closed
            // without `Exited`, and the session id is lost (no warm resume).
            done.await.unwrap_or(RunEnd {
                stopped: Stopped::Killed,
                ..RunEnd::default()
            })
        })
    }
}

/// Writes queued lines to stdin until the queue closes, a write fails, or a
/// stop is asked; then drops stdin, which closes the pipe. A CLI that never
/// reads stdin keeps a write waiting here (later inputs queue, without a
/// limit: what H7 sends is bounded by its user); `stop` still ends it, since
/// the write selects on the stop signal. A failed write is told once, with
/// the lines it lost: their inputs were already acknowledged. While a
/// fallback launch may send them again, the count is kept for the run loop.
#[allow(clippy::too_many_arguments)]
fn writer(
    mut stdin: ChildStdin,
    mut lines: mpsc::UnboundedReceiver<String>,
    mut stop: StopSignal,
    gone: Arc<AtomicBool>,
    kept: Arc<Kept>,
    events: mpsc::Sender<SessionEvent>,
    program: String,
    pid: Option<u32>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let next = tokio::select! {
                line = lines.recv() => line,
                _ = stop.wait_for(Option::is_some) => None,
            };
            let Some(mut line) = next else { break };
            if !line.ends_with('\n') {
                line.push('\n');
            }
            io_tap::emit(pid, &program, IoStream::In, &line);
            let wrote = tokio::select! {
                result = async {
                    stdin.write_all(line.as_bytes()).await?;
                    stdin.flush().await
                } => result.is_ok(),
                _ = stop.wait_for(Option::is_some) => break,
            };
            if !wrote {
                // Later inputs are refused from now on.
                gone.store(true, Ordering::SeqCst);
                lines.close();
                let mut lost = 1;
                while lines.try_recv().is_ok() {
                    lost += 1;
                }
                if kept.on.load(Ordering::SeqCst) {
                    kept.lost.fetch_add(lost, Ordering::SeqCst);
                    break;
                }
                let event = SessionEvent::Backend(lost_input(&program, lost));
                tokio::select! {
                    _ = events.send(event) => {}
                    _ = stop.wait_for(Option::is_some) => {}
                }
                break;
            }
        }
        gone.store(true, Ordering::SeqCst);
    })
}

/// A failed write's warning: `lost` lines never reached `program`.
fn lost_input(program: &str, lost: usize) -> BackendEvent {
    let text = format!("{program} closed its input: {lost} message(s) to it were lost");
    BackendEvent::main(EventBody::warn(codes::INPUT_REFUSED, text))
}

/// Waits for a stop, then its grace, then kills the tree.
fn stopper(
    tree: Arc<ProcessTree>,
    mut stop: StopSignal,
    killed: Arc<AtomicBool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let grace = match stop.wait_for(Option::is_some).await {
            Ok(grace) => grace.unwrap_or_default(),
            Err(_) => return,
        };
        tokio::time::sleep(grace).await;
        killed.store(true, Ordering::SeqCst);
        tree.kill();
    })
}

/// Waits for the process apart from the run loop, so that its end is known
/// whatever happens to that. Without the loop it kills the process.
/// `replaced`: a fallback launch may take its place, so the loop says when
/// it is over, unless the loop is gone.
fn reaper(
    mut child: Child,
    tree: Arc<ProcessTree>,
    over: Arc<watch::Sender<bool>>,
    replaced: bool,
) -> oneshot::Receiver<Option<ExitStatus>> {
    let (mut tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let status = tokio::select! {
            status = child.wait() => status,
            () = tx.closed() => {
                tree.kill();
                let _ = child.start_kill();
                child.wait().await
            }
        };
        // At once: whatever the CLI left running dies before its process
        // group id could be reused by an unrelated process.
        tree.kill();
        // Also after a wait that failed: there is no such child any more, or
        // it was killed just now. Nobody would be told of its end later.
        let _ = child.start_kill();
        let ended = status.ok();
        if !replaced {
            over.send_replace(true);
        }
        if tx.send(ended).is_err() {
            over.send_replace(true);
        }
    });
    rx
}

/// Keeps the last `limit` bytes of a stream, and hands its lines to the
/// debug tap while one is set.
fn tail_of(
    mut stderr: ChildStderr,
    limit: usize,
    pid: Option<u32>,
    program: String,
) -> (Arc<Mutex<VecDeque<u8>>>, JoinHandle<()>) {
    let tail = Arc::new(Mutex::new(VecDeque::with_capacity(limit)));
    let keep = tail.clone();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let mut split = LineSplit::default();
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                split.finish(pid, &program, IoStream::Err);
                break;
            }
            split.feed(pid, &program, IoStream::Err, &buf[..n]);
            if let Ok(mut tail) = keep.lock() {
                tail.extend(&buf[..n]);
                let over = tail.len().saturating_sub(limit);
                tail.drain(..over);
            }
        }
    });
    (tail, task)
}

fn exit_code(status: Option<ExitStatus>) -> Option<i32> {
    status.and_then(|s| s.code())
}

/// How an exit reads in a notice: its code, else the signal that ended it.
fn exit_text(status: Option<ExitStatus>) -> String {
    if let Some(code) = exit_code(status) {
        return format!("code {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.and_then(|s| s.signal()) {
            return format!("signal {signal}");
        }
    }
    "a signal".to_owned()
}

/// A wait in a notice: milliseconds below a second, else whole seconds.
fn wait_text(wait: Duration) -> String {
    if wait < Duration::from_secs(1) {
        format!("{} ms", wait.as_millis())
    } else {
        format!("{} s", wait.as_secs())
    }
}

fn not_found(event: &BackendEvent) -> bool {
    matches!(&event.body, EventBody::Notice { code: Some(code), .. }
        if code == h7_backend_contract::codes::SESSION_NOT_FOUND)
}

/// Never, without a time.
async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The driver's fallback launch, ready to start.
struct Fallback {
    command: tokio::process::Command,
    program: String,
}

/// Lines a failed write lost while a fallback launch was held: told only
/// if the fallback does not start, since it gets them again.
struct Kept {
    /// A fallback is held.
    on: AtomicBool,
    lost: AtomicUsize,
}

/// How one process ended.
struct Ended {
    status: Option<ExitStatus>,
    /// It was asked to stop, or its engine was dropped.
    expected: bool,
    /// Its driver told already why the session was refused or lost.
    told: bool,
    stderr_tail: String,
}

struct Run {
    driver: Box<dyn CliDriver>,
    rpc: RpcOutbox,
    observed: Observed,
    events: mpsc::Sender<SessionEvent>,
    options: ProcessOptions,
    program: String,
    stop: StopSignal,
    lines: Option<mpsc::UnboundedSender<String>>,
    pid: Option<u32>,
    /// `pid`, for the engine.
    live: Arc<AtomicU32>,
    /// Stdout's lines for the debug tap.
    out_split: LineSplit,
    /// Set once a stop's grace was over.
    killed: Arc<AtomicBool>,
    /// The driver said that the session does not exist: why it ended.
    lost: bool,
    /// Started at most once, in place of the process that runs. Dropped
    /// once the session started: its environment holds the vault's secrets.
    fallback: Option<Fallback>,
    kept: Arc<Kept>,
}

impl Run {
    fn stopping(&self) -> bool {
        self.stop.borrow().is_some()
    }

    /// Reports one event: waits on a full channel while running; once a stop
    /// is asked, never waits (what does not fit is dropped).
    async fn emit(&mut self, event: BackendEvent) {
        self.lost |= not_found(&event);
        self.observed.observe(&event);
        // A session that started has no use for a fallback.
        if event.agent.is_none() && matches!(event.body, EventBody::Started { .. }) {
            self.drop_fallback();
        }
        let event = SessionEvent::Backend(event);
        if self.stopping() {
            let _ = self.events.try_send(event);
            return;
        }
        let mut stop = self.stop.clone();
        tokio::select! {
            _ = self.events.send(event) => {}
            _ = stop.wait_for(Option::is_some) => {}
        }
    }

    fn write(&self, lines: Vec<String>) {
        if let Some(queue) = &self.lines {
            for line in lines {
                let _ = queue.send(line);
            }
        }
    }

    async fn react(&mut self, reaction: Reaction) {
        for event in reaction.events {
            self.emit(event).await;
        }
        self.write(reaction.lines);
    }

    /// Events, replies and answers after the driver read some output.
    async fn after_feed(&mut self, events: Vec<BackendEvent>) {
        for event in events {
            self.emit(event).await;
        }
        let lines = self.driver.take_lines();
        self.write(lines);
        for response in self.driver.take_responses() {
            if let Some(sent) = self.rpc.resolve(&response) {
                let reaction = self.driver.on_response(sent, response, &mut self.rpc);
                self.react(reaction).await;
            }
        }
    }

    fn drop_fallback(&mut self) {
        self.fallback = None;
        self.kept.on.store(false, Ordering::SeqCst);
    }

    /// Whether the driver wants its fallback launch, and has one.
    fn relaunch_due(&self) -> bool {
        self.fallback.is_some() && self.driver.relaunch_due()
    }

    async fn run(
        mut self,
        spawned: launch::Spawned,
        mut ctl: mpsc::Receiver<Ctl>,
        over: watch::Sender<bool>,
    ) -> RunEnd {
        let over = Arc::new(over);
        let mut ended = self.run_process(spawned, &mut ctl, &over).await;
        let due = !ended.expected && self.relaunch_due();
        let fallback = self.fallback.take();
        self.drop_fallback();
        // A launch the driver gave up on (a chat to resume that is gone)
        // is replaced once by its fallback, which takes the inputs from here.
        if due && let Some(Fallback { command, program }) = fallback {
            match launch::spawn_command(command, &program) {
                Ok(next) => {
                    // The fallback gets the lines the lost process did not.
                    self.kept.lost.store(0, Ordering::SeqCst);
                    self.pid = next.pid;
                    self.live.store(next.pid.unwrap_or(0), Ordering::SeqCst);
                    self.program = program;
                    // Its chat is gone: a later resume must not ask for it.
                    self.observed.session_id = None;
                    self.driver.relaunched();
                    self.lost = false;
                    ended = self.run_process(next, &mut ctl, &over).await;
                }
                Err(e) => {
                    let text = format!("{program} could not start again: {e}");
                    self.emit(BackendEvent::main(EventBody::error(
                        codes::SPAWN_FAILED,
                        text,
                    )))
                    .await;
                }
            }
        }
        // Nothing starts in its place any more.
        if ended.status.is_some() {
            over.send_replace(true);
        }
        let lost = self.kept.lost.swap(0, Ordering::SeqCst);
        if lost > 0 {
            let event = lost_input(&self.program, lost);
            self.emit(event).await;
        }
        self.end(ended, ctl).await
    }

    /// Runs one process to its end.
    async fn run_process(
        &mut self,
        spawned: launch::Spawned,
        ctl: &mut mpsc::Receiver<Ctl>,
        over: &Arc<watch::Sender<bool>>,
    ) -> Ended {
        let launch::Spawned {
            child,
            tree,
            stdin,
            mut stdout,
            stderr,
            ..
        } = spawned;
        let tree = Arc::new(tree);
        let mut exit = reaper(child, tree.clone(), over.clone(), self.fallback.is_some());
        let (stderr_tail, stderr_task) = tail_of(
            stderr,
            self.options.stderr_tail,
            self.pid,
            self.program.clone(),
        );
        let gone = Arc::new(AtomicBool::new(false));
        let (lines_tx, lines_rx) = mpsc::unbounded_channel();
        let writer = writer(
            stdin,
            lines_rx,
            self.stop.clone(),
            gone.clone(),
            self.kept.clone(),
            self.events.clone(),
            self.program.clone(),
            self.pid,
        );
        let stopper = stopper(tree.clone(), self.stop.clone(), self.killed.clone());
        self.lines = Some(lines_tx);
        let hello = self.driver.hello(&mut self.rpc);
        self.write(hello);
        let mut ticker = tokio::time::interval(self.options.tick);
        // While `emit` waits on a full channel, missed ticks must not fire in a burst.
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut buf = vec![0u8; 64 * 1024];
        let mut ctl_open = true;
        let mut stdout_open = true;
        let mut dropped = false;
        // When a refused session is killed, if it does not end by itself.
        let mut refused: Option<tokio::time::Instant> = None;
        let mut replacing = false;
        let status: Option<ExitStatus> = loop {
            if refused.is_none() && self.driver.refused() {
                refused = Some(tokio::time::Instant::now() + self.options.refused_grace);
                self.lines = None;
            }
            tokio::select! {
                read = stdout.read(&mut buf), if stdout_open => match read {
                    Ok(0) | Err(_) => stdout_open = false,
                    Ok(n) => {
                        self.out_split.feed(self.pid, &self.program, IoStream::Out, &buf[..n]);
                        let events = self.driver.feed(&buf[..n]);
                        self.after_feed(events).await;
                        // A CLI that goes on after giving up its chat is
                        // ended for the fallback.
                        if !replacing && self.relaunch_due() {
                            replacing = true;
                            tree.kill();
                        }
                    }
                },
                msg = ctl.recv(), if ctl_open => match msg {
                    Some(Ctl::Input(input, reply)) => {
                        let result = if self.stopping() || gone.load(Ordering::SeqCst) {
                            Err(EngineError::Gone)
                        } else {
                            match self.driver.input(input, &mut self.rpc) {
                                Ok(reaction) => {
                                    self.react(reaction).await;
                                    Ok(())
                                }
                                Err(e) => Err(EngineError::Driver(e)),
                            }
                        };
                        let _ = reply.send(result);
                    }
                    None => {
                        // The engine was dropped without `stop`: end the process now.
                        // Its watch sender is gone too, so the writer and `emit` act
                        // as if stopped (the queue closes, events may be dropped):
                        // a dropped engine has no consumer. `kill_on_drop` (launch)
                        // is the last line of defence if the runtime shuts down.
                        ctl_open = false;
                        if !self.stopping() {
                            dropped = true;
                            self.lines = None;
                            tree.kill();
                        }
                    }
                },
                _ = ticker.tick() => {
                    let now = Instant::now();
                    // A request reported stalled stays pending: a late answer still
                    // reaches `on_response` (a CLI may apply a mode or model after
                    // the stall limit). Growth is bounded by what H7 sends, and
                    // `drain` clears it at exit.
                    for sent in self.rpc.overdue(now, self.options.stall) {
                        let text = format!("{} has not answered {} for {}", self.program, sent.method, wait_text(self.options.stall));
                        self.emit(BackendEvent::main(EventBody::warn(codes::STALLED, text))).await;
                    }
                },
                () = until(refused) => {
                    refused = Some(tokio::time::Instant::now() + self.options.refused_grace);
                    tree.kill();
                }
                status = &mut exit => break status.unwrap_or_default(),
            }
        };
        // After a stop nothing takes its place: whoever waits for the end
        // need not wait for the last output.
        if status.is_some() && self.stopping() {
            over.send_replace(true);
        }
        stopper.abort();
        self.lines = None;
        writer.abort();
        // The last output after the exit.
        let drain_until = tokio::time::Instant::now() + self.options.exit_drain;
        while stdout_open {
            match tokio::time::timeout_at(drain_until, stdout.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => {
                    self.out_split
                        .feed(self.pid, &self.program, IoStream::Out, &buf[..n]);
                    let events = self.driver.feed(&buf[..n]);
                    self.after_feed(events).await;
                }
                _ => stdout_open = false,
            }
        }
        self.out_split
            .finish(self.pid, &self.program, IoStream::Out);
        // A grandchild that left the process group may hold stderr open: do
        // not leave its reader running behind.
        let abort = stderr_task.abort_handle();
        if tokio::time::timeout(self.options.exit_drain, stderr_task)
            .await
            .is_err()
        {
            abort.abort();
        }
        let tail = stderr_tail
            .lock()
            .map(|mut t| String::from_utf8_lossy(t.make_contiguous()).into_owned())
            .unwrap_or_default();
        let expected = self.stopping() || dropped;
        for event in self.driver.finish() {
            self.emit(event).await;
        }
        for event in self.driver.exited(&tail) {
            self.emit(event).await;
        }
        Ended {
            status,
            expected,
            told: refused.is_some() || self.lost,
            stderr_tail: tail,
        }
    }

    /// Tells how the session ended and hands over what it leaves.
    async fn end(mut self, ended: Ended, mut ctl: mpsc::Receiver<Ctl>) -> RunEnd {
        let Ended {
            status,
            expected,
            told,
            stderr_tail: tail,
        } = ended;
        if !expected && !told {
            let last = tail
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no message");
            let text = format!("{} exited ({}): {last}", self.program, exit_text(status));
            self.emit(BackendEvent::main(EventBody::error(codes::EXITED, text)))
                .await;
        }
        if self.observed.turn_open {
            let status = if expected {
                TurnStatus::Interrupted
            } else {
                TurnStatus::Failed
            };
            let body = EventBody::TurnEnded {
                status,
                usage: Usage::default(),
                context_tokens: 0,
                context_window: 0,
                cost_usd: None,
                duration_ms: 0,
            };
            self.emit(BackendEvent::main(body)).await;
        }
        for sent in self.rpc.drain() {
            if !expected {
                let text = format!("{} never answered {}", self.program, sent.method);
                self.emit(BackendEvent::main(EventBody::warn(codes::RPC_ERROR, text)))
                    .await;
            }
        }
        let exited = SessionEvent::Exited {
            code: exit_code(status),
            expected,
            stderr_tail: tail,
        };
        let _ = tokio::time::timeout(self.options.exit_drain, self.events.send(exited)).await;
        // Inputs that raced the exit learn it is gone.
        ctl.close();
        while let Ok(Ctl::Input(_, reply)) = ctl.try_recv() {
            let _ = reply.send(Err(EngineError::Gone));
        }
        let mut end = self.observed.run_end(None);
        if self.killed.load(Ordering::SeqCst) {
            end.stopped = Stopped::Killed;
        }
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_stop_answers_in_time_also_when_the_process_does_not_go() {
        let (ctl, _ctl) = mpsc::channel(1);
        let (_done, done) = oneshot::channel();
        let (over, life) = Life::new();
        let engine = Box::new(CliEngine {
            ctl,
            stop: watch::channel(None).0,
            done,
            pid: Arc::new(AtomicU32::new(0)),
            life: life.clone(),
            kill_wait: Duration::from_secs(5),
        });
        let asked = tokio::time::Instant::now();
        let end = engine.stop(Duration::from_secs(2)).await;
        assert_eq!(end.stopped, Stopped::NotConfirmed);
        assert_eq!(asked.elapsed().as_secs(), 7);
        // It can still be seen to go later.
        assert!(!life.over());
        over.send_replace(true);
        assert!(life.over());
    }
}

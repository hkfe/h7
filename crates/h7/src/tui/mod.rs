//! The interactive terminal UI opened by bare `h7`.
//!
//! `app` is the pure state model (driven by `Action`s, answering with
//! `Effect`s), `transcript` turns events into items and wrapped lines,
//! `keys` maps key events to commands, `view` draws the model into a ratatui
//! frame and `theme` holds its colours. None of those touches the terminal
//! or the network: this module is the runtime that does. `drive` is the
//! event loop, over any ratatui backend and any stream of terminal events;
//! `run` gives it the real terminal.

pub mod app;
pub mod keys;
pub mod theme;
pub mod transcript;
pub mod view;

use std::future::{Future, poll_fn};
use std::io::{self, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use clap::Args;
use crossterm::cursor;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, EventStream, KeyEventKind,
};
use crossterm::style::ResetColor;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use futures_core::Stream;
use h7_client::{Client, ClientError};
use h7_protocol::methods::{
    Empty, SessionApproveParams, SessionCreateParams, SessionCreateResult, SessionEventParams,
    SessionIdParams, SessionInfo, SessionListResult, SessionSendParams, SessionSendResult,
    SessionStateParams, SessionSubscribeParams, SessionSubscribeResult, method,
};
use h7_protocol::rpc::Notification;
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::style::Color;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use self::app::{Action, App, Effect, Mode};
use self::theme::Theme;
use crate::screensaver::{self, Animation};

/// What the terminal reports: keys, pastes, the mouse, focus and size.
pub type TermEvent = Event;

/// How often the model is told the time when nothing else happens.
const TICK: Duration = Duration::from_millis(250);

/// The most notifications applied between two redraws, so that a long replay
/// neither draws once per event nor keeps the screen from updating.
const NOTIFICATION_BATCH: usize = 256;

/// Options of bare `h7`.
#[derive(Debug, Args)]
pub struct TuiArgs {
    /// Seconds without input before the screensaver shows (0 disables it).
    #[arg(long, value_name = "N", default_value_t = 300)]
    idle_secs: u64,

    /// No colours (also when NO_COLOR is set).
    #[arg(long)]
    no_color: bool,

    /// Attach to this session instead of the most recent one for this
    /// working directory.
    #[arg(long, value_name = "ID")]
    session: Option<String>,

    /// Backend new sessions run on. Hidden: for trying the UI against the
    /// scripted `fake` backend (`H7_ENABLE_FAKE_BACKEND=1`).
    #[arg(long, default_value = "claude", hide = true)]
    backend: String,
}

/// What `drive` needs to know besides its terminal, client and input.
#[derive(Debug, Clone)]
pub struct Options {
    /// The working directory: where new sessions run, and whose most recent
    /// session is attached to at start.
    pub cwd: PathBuf,
    /// The backend new sessions run on.
    pub backend: String,
    /// Time without input before the screensaver shows; never, if `None`.
    pub idle_after: Option<Duration>,
    pub no_color: bool,
    /// The session to attach to at start (`--session`).
    pub session: Option<String>,
    /// Height of a terminal cell over its width, for the screensaver.
    pub aspect: f64,
}

/// The time, as `drive` reads it. Tests substitute one they can move.
pub trait Clock {
    fn now(&self) -> Instant;
    /// Local time of day in hours, 0..24: it picks the colours.
    fn hour(&self) -> f64;
}

/// The real time.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn hour(&self) -> f64 {
        screensaver::local_hour()
    }
}

/// Opens the UI on the terminal and runs it until the user quits. The
/// terminal is restored on every way out, a panic included.
pub fn run(args: TuiArgs) -> anyhow::Result<()> {
    crate::cmd::runtime()?.block_on(async {
        let cwd = std::env::current_dir().context("cannot read the current directory")?;
        let cwd = std::path::absolute(&cwd)
            .with_context(|| format!("cannot resolve {}", cwd.display()))?;
        // The protocol carries paths as JSON strings. Fail here, by name,
        // rather than with a serialisation error from the first request.
        anyhow::ensure!(
            cwd.to_str().is_some(),
            "the working directory {} is not valid Unicode, which H7 cannot pass to the server",
            cwd.display()
        );
        // Before the terminal is taken over, so that a server that cannot be
        // reached or started is reported like in any other command.
        let client = crate::cmd::connect(true).await?;

        let guard = TerminalGuard::enter().context("cannot take over the terminal")?;
        let mut out = io::stdout();
        // Asked before the event stream exists: the answer arrives as input.
        let aspect = screensaver::cell_aspect(&mut out);
        let options = Options {
            cwd,
            backend: args.backend,
            idle_after: (args.idle_secs > 0).then(|| Duration::from_secs(args.idle_secs)),
            no_color: args.no_color || std::env::var_os("NO_COLOR").is_some(),
            session: args.session,
            aspect,
        };
        let mut terminal =
            Terminal::new(CrosstermBackend::new(out)).context("cannot set up the terminal")?;
        let input = TerminalEvents(EventStream::new());
        let result = drive(&mut terminal, client, input, options, SystemClock).await;
        // Restored before the error (if any) is printed.
        drop(guard);
        result
    })
}

/// Whether the terminal is in the state `TerminalGuard::enter` puts it in.
static TERMINAL_TAKEN: AtomicBool = AtomicBool::new(false);

/// The terminal taken over for the UI: raw mode, the alternate screen,
/// bracketed paste, mouse capture and focus reporting. Dropping it puts all
/// of that back, and so does a panic on any thread while it lives.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<TerminalGuard> {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                // First, so that the message lands on the normal screen.
                restore_terminal();
                previous(info);
            }));
        });

        // Set before the first change, and the guard made before it too: a
        // failure half-way still undoes what was done.
        TERMINAL_TAKEN.store(true, Ordering::SeqCst);
        let guard = TerminalGuard;
        terminal::enable_raw_mode()?;
        crossterm::execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture,
            EnableFocusChange
        )?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Undoes `TerminalGuard::enter`, once: the guard and the panic hook may
/// both get here. Errors are ignored: there is nothing left to do about a
/// terminal that will not take the sequences.
fn restore_terminal() {
    if !TERMINAL_TAKEN.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    let _ = crossterm::execute!(
        out,
        DisableFocusChange,
        DisableMouseCapture,
        DisableBracketedPaste,
        ResetColor,
        cursor::Show,
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();
    let _ = out.flush();
}

/// The terminal's events as a stream that ends when they can no longer be
/// read (which ends `drive`).
struct TerminalEvents(EventStream);

impl Stream for TerminalEvents {
    type Item = TermEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<TermEvent>> {
        Pin::new(&mut self.0)
            .poll_next(cx)
            .map(|event| event.and_then(Result::ok))
    }
}

/// What a finished request tells the loop.
enum Outcome {
    Action(Action),
    /// A session list, and which list request (counted from 1) it answers.
    Sessions {
        generation: u64,
        sessions: Vec<SessionInfo>,
    },
}

/// Starts the model's effects as requests and collects what they answer.
struct Requests {
    client: Arc<Client>,
    backend: Arc<str>,
    cwd: PathBuf,
    /// Requests whose answer is awaited. Dropping the set (when `drive`
    /// returns) cancels them.
    tasks: JoinSet<()>,
    outcomes: mpsc::UnboundedSender<Outcome>,
    /// Session lists asked for so far.
    lists: Arc<AtomicU64>,
}

impl Requests {
    /// Sends the request `effect` asks for; its answer arrives on the
    /// outcome channel. Never waits: a server that does not answer leaves
    /// the request pending and the loop free.
    fn start(&mut self, effect: Effect) {
        let mut request = Box::pin(perform(
            self.client.clone(),
            effect,
            self.backend.clone(),
            self.cwd.clone(),
            self.lists.clone(),
        ));
        // The first poll, done here, hands the request's line to the client's
        // writer queue (or, were the queue full, takes a place in the line
        // for it, which is first come, first served): requests reach the
        // server in the order the model asked for them. That matters, for
        // one, to an `Unsubscribe` followed by a `Subscribe` of the same
        // session. The answer is awaited in a task of its own, which
        // registers its waker when it polls again.
        let mut first = Context::from_waker(Waker::noop());
        match request.as_mut().poll(&mut first) {
            Poll::Ready(outcome) => self.deliver(outcome),
            Poll::Pending => {
                let outcomes = self.outcomes.clone();
                self.tasks.spawn(async move {
                    if let Some(outcome) = request.await {
                        // The loop has gone if this fails.
                        let _ = outcomes.send(outcome);
                    }
                });
            }
        }
        // Forget the tasks that have finished.
        while self.tasks.try_join_next().is_some() {}
    }

    fn deliver(&self, outcome: Option<Outcome>) {
        if let Some(outcome) = outcome {
            // `drive` holds the receiver for as long as it holds `self`.
            let _ = self.outcomes.send(outcome);
        }
    }
}

/// Makes the request of one effect. A failure comes back as
/// `Action::RequestFailed` carrying the effect.
async fn perform(
    client: Arc<Client>,
    effect: Effect,
    backend: Arc<str>,
    cwd: PathBuf,
    lists: Arc<AtomicU64>,
) -> Option<Outcome> {
    let list = async || -> Result<Option<Outcome>, ClientError> {
        // Counted when asked, so that a list overtaken by a newer one can
        // be told apart when it arrives.
        let generation = lists.fetch_add(1, Ordering::SeqCst) + 1;
        let listed: SessionListResult = client.request(method::SESSION_LIST, Empty {}).await?;
        Ok(Some(Outcome::Sessions {
            generation,
            sessions: listed.sessions,
        }))
    };
    let by_id = |session_id: &String| SessionIdParams {
        session_id: session_id.clone(),
    };
    let done = |_: Empty| -> Option<Outcome> { None };

    let result: Result<Option<Outcome>, ClientError> = match &effect {
        Effect::Send { session_id, text } => {
            let params = SessionSendParams {
                session_id: session_id.clone(),
                text: text.clone(),
            };
            client
                .request(method::SESSION_SEND, params)
                .await
                .map(|_: SessionSendResult| None)
        }
        Effect::Create { text } => {
            let params = SessionCreateParams {
                backend: backend.to_string(),
                cwd,
                prompt: text.clone(),
                permission_mode: None,
            };
            client.request(method::SESSION_CREATE, params).await.map(
                |created: SessionCreateResult| {
                    Some(Outcome::Action(Action::Created {
                        session_id: created.session_id,
                    }))
                },
            )
        }
        Effect::Interrupt { session_id } => client
            .request(method::SESSION_INTERRUPT, by_id(session_id))
            .await
            .map(done),
        Effect::Approve {
            session_id,
            approval_id,
            approved,
        } => {
            let params = SessionApproveParams {
                session_id: session_id.clone(),
                approval_id: approval_id.clone(),
                approved: *approved,
            };
            client
                .request(method::SESSION_APPROVE, params)
                .await
                .map(done)
        }
        Effect::Subscribe {
            session_id,
            from_seq,
        } => {
            let params = SessionSubscribeParams {
                session_id: session_id.clone(),
                from_seq: *from_seq,
            };
            client
                .request(method::SESSION_SUBSCRIBE, params)
                .await
                .map(|_: SessionSubscribeResult| None)
        }
        Effect::Unsubscribe { session_id } => client
            .request(method::SESSION_UNSUBSCRIBE, by_id(session_id))
            .await
            .map(done),
        Effect::Close { session_id } => {
            let closed: Result<Empty, ClientError> = client
                .request(method::SESSION_CLOSE, by_id(session_id))
                .await;
            match closed {
                // The model drops the session when a list no longer has it.
                Ok(_) => list().await,
                Err(error) => Err(error),
            }
        }
        Effect::RefreshSessions => list().await,
        // The loop's own: it never gets here.
        Effect::Quit => Ok(None),
    };
    match result {
        Ok(outcome) => outcome,
        Err(error) => {
            let message = failure(&effect, &error);
            Some(Outcome::Action(Action::RequestFailed { effect, message }))
        }
    }
}

/// The status-line message for a request that failed.
fn failure(effect: &Effect, error: &ClientError) -> String {
    let what = match effect {
        Effect::Send { .. } => "could not send the message",
        Effect::Create { .. } => "could not start a session",
        Effect::Interrupt { .. } => "could not interrupt the turn",
        Effect::Approve { .. } => "could not answer the approval",
        Effect::Subscribe { .. } => "could not follow the session",
        Effect::Unsubscribe { .. } => "could not leave the session",
        Effect::Close { .. } => "could not close the session",
        Effect::RefreshSessions => "could not list the sessions",
        Effect::Quit => "could not quit",
    };
    format!("{what}: {error}")
}

/// The action a server notification stands for, if it is one the UI follows
/// and well-formed.
fn notified(notification: Notification) -> Option<Action> {
    match notification.method.as_str() {
        method::SESSION_EVENT => {
            let params: SessionEventParams = serde_json::from_value(notification.params).ok()?;
            Some(Action::Event {
                session_id: params.session_id,
                seq: params.seq,
                event: params.event,
            })
        }
        method::SESSION_STATE => {
            let params: SessionStateParams = serde_json::from_value(notification.params).ok()?;
            Some(Action::State {
                session_id: params.session_id,
                state: params.state,
            })
        }
        _ => None,
    }
}

/// The action a terminal event stands for.
fn typed(event: TermEvent) -> Option<Action> {
    match event {
        Event::Key(key) => Some(Action::Key(key)),
        Event::Paste(text) => Some(Action::Paste(text)),
        Event::Resize(columns, rows) => Some(Action::Resize(columns, rows)),
        Event::Mouse(mouse) => Some(Action::Mouse(mouse)),
        Event::FocusGained => Some(Action::FocusGained),
        Event::FocusLost => None,
    }
}

/// Whether drawing the model again could show something new after `action`.
/// Ticks and the mouse arrive all the time and mostly change nothing: for
/// them `before` (see `glance`) is compared with the model now.
fn shows(action: &Action, before: &Glance, app: &App) -> bool {
    match action {
        Action::Tick(_) | Action::Mouse(_) => *before != glance(app),
        // Windows reports releases too; the model ignores them.
        Action::Key(key) => key.kind != KeyEventKind::Release,
        _ => true,
    }
}

/// What a tick or a mouse event can change on screen: the mode, the status
/// message and how far the transcript is scrolled.
type Glance = (Mode, Option<String>, usize);

fn glance(app: &App) -> Glance {
    (
        app.mode().clone(),
        app.status_message().map(str::to_owned),
        app.scroll_offset(),
    )
}

/// The screensaver while it is on screen.
struct Showing {
    started: Instant,
    /// When the model left the screensaver and the closing animation began.
    exiting: Option<Instant>,
    /// When (in the runtime's time, not the clock's) the next frame is due.
    next_frame: tokio::time::Instant,
}

/// What woke the loop.
enum Wake {
    Input(Option<TermEvent>),
    Notification(Option<Notification>),
    Outcome(Outcome),
    Tick,
    Frame,
}

/// The UI's event loop: owns the model, feeds it terminal events, server
/// notifications, the answers to its requests and the time (at least every
/// 250 ms), runs its effects as requests that never hold the loop up, and
/// draws when something changed. While the model is in its screensaver mode
/// it draws the screensaver instead, at 60 frames a second, and its closing
/// animation once the model has left the mode.
///
/// Returns when the model asks to quit or `input` ends. Taking over and
/// restoring the terminal is the caller's business.
pub async fn drive<B, S, C>(
    terminal: &mut Terminal<B>,
    mut client: Client,
    mut input: S,
    options: Options,
    clock: C,
) -> anyhow::Result<()>
where
    B: Backend,
    B::Error: Send + Sync + 'static,
    S: Stream<Item = TermEvent> + Unpin,
    C: Clock,
{
    let mut notifications = Some(
        client
            .take_notifications()
            .context("the client's notifications are already taken")?,
    );
    let capabilities = client.hello().capabilities.clone();
    let mut app = App::new(
        options.cwd.clone(),
        capabilities,
        options.idle_after,
        clock.now(),
    )
    .with_session(options.session.clone());
    let size = terminal.size()?;
    app.update(Action::Resize(size.width, size.height));

    let (outcomes, mut answered) = mpsc::unbounded_channel();
    let mut requests = Requests {
        client: Arc::new(client),
        backend: options.backend.as_str().into(),
        cwd: options.cwd.clone(),
        tasks: JoinSet::new(),
        outcomes,
        lists: Arc::new(AtomicU64::new(0)),
    };
    // The newest session list the model has seen (see `Outcome::Sessions`).
    let mut listed = 0;
    // The model picks its session from the first list.
    requests.start(Effect::RefreshSessions);

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut theme = Theme::for_hour(clock.hour(), options.no_color);
    let mut animation = Animation::new(options.aspect);
    let mut showing: Option<Showing> = None;
    let mut dirty = true;

    loop {
        // Keep the screensaver in step with the model's mode.
        let now = clock.now();
        let idle = *app.mode() == Mode::Screensaver;
        match &mut showing {
            None if idle => {
                showing = Some(Showing {
                    started: now,
                    exiting: None,
                    next_frame: tokio::time::Instant::now(),
                });
            }
            Some(shown) if idle => shown.exiting = None,
            Some(shown) => {
                let since = *shown.exiting.get_or_insert(now);
                if screensaver::exit_progress(now.saturating_duration_since(since)) >= 1.0 {
                    showing = None;
                    dirty = true;
                }
            }
            None => {}
        }

        match &mut showing {
            Some(shown) => {
                let due = tokio::time::Instant::now();
                if due >= shown.next_frame {
                    let running = now.saturating_duration_since(shown.started);
                    let exit = shown
                        .exiting
                        .map(|at| screensaver::exit_progress(now.saturating_duration_since(at)));
                    let hour = clock.hour();
                    let color = !options.no_color;
                    terminal.draw(|frame| {
                        draw_screensaver(frame, &mut animation, running, hour, exit, color);
                    })?;
                    shown.next_frame = (shown.next_frame + screensaver::FRAME_TIME).max(due);
                }
            }
            None if dirty => {
                terminal.draw(|frame| view::draw(frame, &app, &theme))?;
                dirty = false;
            }
            None => {}
        }

        let next_frame = showing.as_ref().map(|shown| shown.next_frame);
        let wake = tokio::select! {
            event = next(&mut input) => Wake::Input(event),
            notification = notification(&mut notifications) => Wake::Notification(notification),
            Some(outcome) = answered.recv() => Wake::Outcome(outcome),
            _ = tick.tick() => Wake::Tick,
            () = frame_due(next_frame) => Wake::Frame,
        };

        let mut actions = Vec::new();
        match wake {
            // The terminal is gone.
            Wake::Input(None) => return Ok(()),
            Wake::Input(Some(event)) => {
                if let Some(action) = typed(event) {
                    // The model's clock is its last tick: bring it up to
                    // date, so that what it times from this event (idleness,
                    // the double Ctrl+C) starts now.
                    actions.push(Action::Tick(clock.now()));
                    actions.push(action);
                }
            }
            Wake::Notification(None) => {
                notifications = None;
                actions.push(Action::Disconnected);
            }
            Wake::Notification(Some(first)) => {
                actions.extend(notified(first));
                // A replay arrives as a burst: take what is already here
                // before drawing.
                if let Some(queue) = &mut notifications {
                    while actions.len() < NOTIFICATION_BATCH
                        && let Ok(more) = queue.try_recv()
                    {
                        actions.extend(notified(more));
                    }
                }
            }
            Wake::Outcome(Outcome::Action(action)) => actions.push(action),
            Wake::Outcome(Outcome::Sessions {
                generation,
                sessions,
            }) => {
                // A list overtaken by a newer one would bring back what the
                // newer one dropped.
                if generation > listed {
                    listed = generation;
                    actions.push(Action::Sessions(sessions));
                }
            }
            Wake::Tick => {
                actions.push(Action::Tick(clock.now()));
                let current = Theme::for_hour(clock.hour(), options.no_color);
                if current != theme {
                    theme = current;
                    dirty = true;
                }
                // A resize the terminal did not report still gets noticed.
                let size = terminal.size()?;
                if (size.width, size.height) != app.size() {
                    actions.push(Action::Resize(size.width, size.height));
                }
            }
            Wake::Frame => {}
        }

        for action in actions {
            let kept = action.clone();
            let before = glance(&app);
            let mut effects = app.update(action);
            dirty |= shows(&kept, &before, &app);
            // Sessions other clients started or closed are only in a fresh
            // list: the switcher gets one as it opens.
            if matches!(app.mode(), Mode::Switcher { .. })
                && !matches!(before.0, Mode::Switcher { .. })
            {
                effects.push(Effect::RefreshSessions);
            }
            for effect in effects {
                if effect == Effect::Quit {
                    return Ok(());
                }
                requests.start(effect);
            }
        }
    }
}

/// The next terminal event; `None` when there will be no more.
async fn next<S: Stream<Item = TermEvent> + Unpin>(input: &mut S) -> Option<TermEvent> {
    poll_fn(|cx| Pin::new(&mut *input).poll_next(cx)).await
}

/// The next notification; `None` when the connection has closed. Never
/// resolves once that has been seen (`queue` is `None`).
async fn notification(queue: &mut Option<mpsc::Receiver<Notification>>) -> Option<Notification> {
    match queue {
        Some(queue) => queue.recv().await,
        None => std::future::pending().await,
    }
}

/// Resolves when the screensaver's next frame is due; never, while it is
/// not showing.
async fn frame_due(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Draws one frame of the screensaver over the whole screen.
fn draw_screensaver(
    frame: &mut ratatui::Frame,
    animation: &mut Animation,
    running: Duration,
    hour: f64,
    exit: Option<f64>,
    color: bool,
) {
    let area = frame.area();
    animation.resize(area.width, area.height);
    let width = animation.width();
    if width == 0 {
        return;
    }
    let cells = animation.paint(running, hour, exit, color);
    let buf = frame.buffer_mut();
    for (row, y) in cells.chunks(width).zip(area.y..area.bottom()) {
        for (&(glyph, rgb), x) in row.iter().zip(area.x..area.right()) {
            if glyph == b' ' {
                continue;
            }
            let cell = &mut buf[(x, y)];
            cell.set_char(char::from(glyph));
            if color {
                cell.set_fg(Color::Rgb(rgb[0], rgb[1], rgb[2]));
            }
        }
    }
}

#[cfg(test)]
mod tests;

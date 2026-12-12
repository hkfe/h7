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
pub mod bottom;
pub mod card;
pub mod diff;
pub mod glyphs;
pub mod keys;
pub mod layout;
pub mod markdown;
pub mod modes;
pub mod popup;
pub mod rows;
pub mod theme;
pub mod tools;
pub mod transcript;
pub mod ui;
pub mod view;
pub mod widgets;

use std::any::Any;
use std::future::{Future, poll_fn};
use std::io::{self, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use clap::Args;
use crossterm::cursor;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, EventStream, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::style::ResetColor;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use futures_core::Stream;
use h7_client::{Client, ClientError};
use h7_protocol::event::AgentEvent;
use h7_protocol::methods::{
    Empty, SessionApproveParams, SessionCreateParams, SessionCreateResult, SessionEventParams,
    SessionIdParams, SessionInfo, SessionListResult, SessionSendParams, SessionSendResult,
    SessionStateParams, SessionSubscribeParams, SessionSubscribeResult, capability, method,
};
use h7_protocol::plugin::{
    CommandCompleteParams, CommandCompleteResult, CommandListResult, CommandRunParams,
    PluginApprovalNeededParams, PluginApproveParams, PluginListResult, PluginState,
    StatusUpdatedParams,
};
use h7_protocol::rpc::Notification;
use h7_protocol::ui::{UiOp, UiPatchParams, UiSnapshot};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::style::Color;
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinSet};
use tokio::time::MissedTickBehavior;

use self::app::{Action, App, Effect, Mode};
use self::theme::Theme;
use crate::screensaver::{self, Animation, Grain};

/// What the terminal reports: keys, pastes, the mouse, focus and size.
pub type TermEvent = Event;

/// How often the model is told the time when nothing else happens.
const TICK: Duration = Duration::from_millis(250);

/// How often it does while something works: the spinner moves at 10 frames
/// a second.
pub const TICK_FAST: Duration = Duration::from_millis(100);

/// How often the model is told the time now: fast while the session on screen
/// works (the spinner and the clocks move), unless the terminal asked for less
/// motion, which only needs the seconds.
fn tick_interval(app: &App) -> Duration {
    if app.animating() { TICK_FAST } else { TICK }
}

/// The loop's timer, which `retune` sets to the pace the model asks for.
struct Ticker {
    every: Duration,
    interval: tokio::time::Interval,
}

impl Ticker {
    fn new(every: Duration) -> Ticker {
        let mut interval = tokio::time::interval(every);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Ticker { every, interval }
    }

    /// Changes the pace; true if it was not already that.
    fn retune(&mut self, every: Duration) -> bool {
        if every == self.every {
            return false;
        }
        *self = Ticker::new(every);
        true
    }

    async fn tick(&mut self) {
        self.interval.tick().await;
    }
}

/// Whether `action` is what the bell is for (a turn ended, an approval was
/// asked) while the bell is on and the terminal is not in focus.
fn rings(bell: bool, focused: bool, live: bool, action: &Action) -> bool {
    bell && !focused
        && live
        && matches!(
            action,
            Action::Event {
                event: AgentEvent::TurnCompleted { .. } | AgentEvent::ApprovalRequested { .. },
                ..
            }
        )
}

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

    /// ASCII glyphs only (also H7_ASCII=1).
    #[arg(long)]
    ascii: bool,

    /// Colours for a dark or a light terminal background (also H7_THEME).
    #[arg(long, value_parser = ["dark", "light"])]
    theme: Option<String>,

    /// Attach to this session instead of the most recent one for this
    /// working directory.
    #[arg(long, value_name = "ID")]
    session: Option<String>,

    /// Backend new sessions run on (for example claude or codex).
    #[arg(long, default_value = "claude")]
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
    /// What the terminal can show: glyph set, colour depth, motion.
    pub caps: glyphs::Caps,
    /// Ring the terminal bell when a turn ends or an approval is asked while
    /// the terminal is not in focus (`H7_BELL=1`).
    pub bell: bool,
    /// Dark or light terminal background.
    pub variant: theme::Variant,
    /// The session to attach to at start (`--session`).
    pub session: Option<String>,
    /// Height of a terminal cell over its width, for the screensaver.
    pub aspect: f64,
    /// Called with each effect on the task that awaits its answer: lets a
    /// test make that task panic.
    #[cfg(test)]
    pub fault: Option<fn(&Effect)>,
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
        let client = crate::cmd::connect_with(
            true,
            vec![
                capability::COMMANDS.into(),
                capability::COMPLETION.into(),
                capability::PLUGIN_APPROVALS.into(),
            ],
        )
        .await?;

        let guard = TerminalGuard::enter().context("cannot take over the terminal")?;
        let mut out = io::stdout();
        let idle_after = (args.idle_secs > 0).then(|| Duration::from_secs(args.idle_secs));
        // Asked before the event stream exists: the answer arrives as input.
        let aspect = startup_aspect(idle_after, || screensaver::cell_aspect(&mut out));
        let options = Options {
            cwd,
            backend: args.backend,
            idle_after,
            no_color: args.no_color || std::env::var_os("NO_COLOR").is_some(),
            caps: glyphs::Caps::detect(|k| std::env::var(k).ok(), args.ascii, cfg!(windows)),
            bell: std::env::var("H7_BELL").is_ok_and(|v| !v.is_empty() && v != "0"),
            variant: theme::Variant::detect(
                |k| std::env::var(k).ok(),
                args.theme.as_deref().and_then(theme::Variant::parse),
            ),
            session: args.session,
            aspect,
            #[cfg(test)]
            fault: None,
        };
        let mut terminal =
            Terminal::new(CrosstermBackend::new(out)).context("cannot set up the terminal")?;
        let result = drive(
            &mut terminal,
            client,
            EventStream::new(),
            options,
            SystemClock,
        )
        .await;
        // Restored before the error (if any) is printed.
        drop(guard);
        result
    })
}

/// The cell aspect for the screensaver: measured (`measure`) only if the
/// screensaver can show, since asking the terminal drops the keys typed
/// while the answer is awaited.
fn startup_aspect(idle_after: Option<Duration>, measure: impl FnOnce() -> f64) -> f64 {
    match idle_after {
        Some(_) => measure(),
        None => screensaver::DEFAULT_ASPECT,
    }
}

/// Whether the terminal is in the state `TerminalGuard::enter` puts it in.
static TERMINAL_TAKEN: AtomicBool = AtomicBool::new(false);

/// Whether the keyboard enhancement flags were pushed, and so must be popped.
static KEYBOARD_PUSHED: AtomicBool = AtomicBool::new(false);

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
        push_keyboard_enhancement();
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Asks a terminal that speaks the kitty keyboard protocol to tell Shift+Enter
/// from Enter. Not on Windows, whose console reports modifiers already, and
/// not where the terminal does not answer yes. `restore_terminal` pops it.
fn push_keyboard_enhancement() {
    if cfg!(windows) {
        return;
    }
    if !matches!(terminal::supports_keyboard_enhancement(), Ok(true)) {
        return;
    }
    // Set first: a push that half-failed is still popped.
    KEYBOARD_PUSHED.store(true, Ordering::SeqCst);
    let _ = crossterm::execute!(
        io::stdout(),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
}

/// Undoes `TerminalGuard::enter`, once: the guard and the panic hook may
/// both get here. Errors are ignored: there is nothing left to do about a
/// terminal that will not take the sequences.
fn restore_terminal() {
    if !TERMINAL_TAKEN.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    if KEYBOARD_PUSHED.swap(false, Ordering::SeqCst) {
        let _ = crossterm::execute!(out, PopKeyboardEnhancementFlags);
    }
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

/// What a finished request tells the loop.
enum Outcome {
    Action(Action),
    /// Several actions, applied in order.
    Actions(Vec<Action>),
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
    /// returns) cancels them. `drive` joins those that finish: one that
    /// panicked ends the UI.
    tasks: JoinSet<()>,
    outcomes: mpsc::UnboundedSender<Outcome>,
    /// Session lists asked for so far.
    lists: Arc<AtomicU64>,
    #[cfg(test)]
    fault: Option<fn(&Effect)>,
}

impl Requests {
    fn new(client: Client, options: &Options, outcomes: mpsc::UnboundedSender<Outcome>) -> Self {
        Requests {
            client: Arc::new(client),
            backend: options.backend.as_str().into(),
            cwd: options.cwd.clone(),
            tasks: JoinSet::new(),
            outcomes,
            lists: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            fault: options.fault,
        }
    }

    /// Sends the request `effect` asks for; its answer arrives on the
    /// outcome channel. The request is in the client's write queue, behind
    /// those started before it, when this returns: requests reach the server
    /// in the order the model asked for them. That matters, for one, to an
    /// `Unsubscribe` followed by a `Subscribe` of the same session. Never
    /// waits: a server that does not answer leaves the task that awaits the
    /// answer pending and the loop free.
    fn start(&mut self, effect: Effect) {
        let answer = self.send(&effect);
        let outcomes = self.outcomes.clone();
        #[cfg(test)]
        let fault = self.fault;
        self.tasks.spawn(async move {
            #[cfg(test)]
            if let Some(fault) = fault {
                fault(&effect);
            }
            let outcome = match answer.await {
                Ok(outcome) => outcome,
                Err(error) => {
                    let message = failure(&effect, &error);
                    Some(Outcome::Action(Action::RequestFailed { effect, message }))
                }
            };
            if let Some(outcome) = outcome {
                // The loop has gone if this fails.
                let _ = outcomes.send(outcome);
            }
        });
    }

    /// Queues the request of one effect and returns what its answer will
    /// tell the loop. A request that could not be queued (the write queue
    /// is full when the server has stopped reading, or the connection has
    /// closed) is a failed request like any other.
    fn send(&self, effect: &Effect) -> Answer {
        let client = &self.client;
        let by_id = |session_id: &String| SessionIdParams {
            session_id: session_id.clone(),
        };
        match effect {
            Effect::Send { session_id, text } => {
                let params = SessionSendParams {
                    session_id: session_id.clone(),
                    text: text.clone(),
                };
                answer(
                    client.start_request(method::SESSION_SEND, params),
                    |_: SessionSendResult| None,
                )
            }
            Effect::Create { text } => {
                let params = SessionCreateParams {
                    backend: self.backend.to_string(),
                    cwd: self.cwd.clone(),
                    prompt: text.clone(),
                    permission_mode: None,
                };
                answer(
                    client.start_request(method::SESSION_CREATE, params),
                    |created: SessionCreateResult| {
                        Some(Outcome::Action(Action::Created {
                            session_id: created.session_id,
                        }))
                    },
                )
            }
            Effect::Interrupt { session_id } => answer(
                client.start_request(method::SESSION_INTERRUPT, by_id(session_id)),
                |_: Empty| None,
            ),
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
                answer(
                    client.start_request(method::SESSION_APPROVE, params),
                    |_: Empty| None,
                )
            }
            Effect::Subscribe {
                session_id,
                from_seq,
            } => {
                let params = SessionSubscribeParams {
                    session_id: session_id.clone(),
                    from_seq: *from_seq,
                };
                answer(
                    client.start_request(method::SESSION_SUBSCRIBE, params),
                    |_: SessionSubscribeResult| None,
                )
            }
            Effect::Unsubscribe { session_id } => answer(
                client.start_request(method::SESSION_UNSUBSCRIBE, by_id(session_id)),
                |_: Empty| None,
            ),
            Effect::Close { session_id } => {
                let closed =
                    client.start_request::<_, Empty>(method::SESSION_CLOSE, by_id(session_id));
                let client = client.clone();
                let lists = self.lists.clone();
                Box::pin(async move {
                    closed.await?;
                    // The model drops the session when a list no longer has
                    // it. This list follows the close; it has no place to
                    // keep among the requests started meanwhile.
                    let generation = lists.fetch_add(1, Ordering::SeqCst) + 1;
                    let listed =
                        client.request::<_, SessionListResult>(method::SESSION_LIST, Empty {});
                    Ok(Some(match listed.await {
                        Ok(listed) => Outcome::Sessions {
                            generation,
                            sessions: listed.sessions,
                        },
                        // The close went through: what failed is the list.
                        Err(error) => Outcome::Action(Action::RequestFailed {
                            message: failure(&Effect::RefreshSessions, &error),
                            effect: Effect::RefreshSessions,
                        }),
                    }))
                })
            }
            Effect::RefreshSessions => {
                // Counted when asked, so that a list overtaken by a newer
                // one can be told apart when it arrives.
                let generation = self.lists.fetch_add(1, Ordering::SeqCst) + 1;
                answer(
                    client.start_request(method::SESSION_LIST, Empty {}),
                    move |listed: SessionListResult| {
                        Some(Outcome::Sessions {
                            generation,
                            sessions: listed.sessions,
                        })
                    },
                )
            }
            Effect::ListCommands => answer(
                client.start_request(method::COMMAND_LIST, Empty {}),
                |listed: CommandListResult| {
                    Some(Outcome::Action(Action::Commands {
                        commands: listed.commands,
                        keys: listed.keys,
                    }))
                },
            ),
            Effect::Complete {
                session_id,
                name,
                args,
            } => {
                // What the input was when asked: the answer applies only if
                // it still is.
                let input = format!("/{name} {args}");
                let reply_session = session_id.clone();
                let params = CommandCompleteParams {
                    session_id: session_id.clone(),
                    name: name.clone(),
                    args: args.clone(),
                };
                answer(
                    client.start_request(method::COMMAND_COMPLETE, params),
                    move |done: CommandCompleteResult| {
                        Some(Outcome::Action(Action::Completions {
                            session_id: reply_session,
                            input,
                            candidates: done.candidates,
                        }))
                    },
                )
            }
            Effect::Walk { root } => {
                let root = root.clone();
                Box::pin(async move {
                    // Reads the disk: off the runtime's threads.
                    let paths = tokio::task::spawn_blocking({
                        let root = root.clone();
                        move || popup::walk(&root, popup::WALK_LIMIT)
                    })
                    .await
                    .unwrap_or_default();
                    Ok(Some(Outcome::Action(Action::Walked { root, paths })))
                })
            }
            Effect::ApprovePlugin {
                name,
                permissions,
                approved,
            } => {
                let params = PluginApproveParams {
                    name: name.clone(),
                    permissions: permissions.clone(),
                    approved: *approved,
                };
                answer(
                    client.start_request(method::PLUGIN_APPROVE, params),
                    |_: Empty| None,
                )
            }
            Effect::ListPlugins => answer(
                client.start_request(method::PLUGIN_LIST, Empty {}),
                |listed: PluginListResult| {
                    Some(Outcome::Actions(
                        listed
                            .plugins
                            .into_iter()
                            .filter(|p| p.state == PluginState::NeedsApproval)
                            .map(Action::PluginApprovalNeeded)
                            .collect(),
                    ))
                },
            ),
            Effect::RunCommand {
                session_id,
                name,
                args,
            } => {
                let params = CommandRunParams {
                    session_id: session_id.clone(),
                    name: name.clone(),
                    args: args.clone(),
                };
                let name = name.clone();
                answer(
                    client.start_request(method::COMMAND_RUN, params),
                    move |_: Empty| Some(Outcome::Action(Action::CommandRan { name })),
                )
            }
            Effect::AttachUi => answer(
                client.start_request(method::UI_ATTACH, Empty {}),
                |snapshot: UiSnapshot| Some(Outcome::Action(Action::UiSnapshot(snapshot))),
            ),
            Effect::UiEvent(params) => answer(
                client.start_request(method::UI_EVENT, params.clone()),
                |_: Empty| None,
            ),
            // The loop's own: it never gets here.
            Effect::Quit => Box::pin(std::future::ready(Ok(None))),
        }
    }
}

/// What the answer to an effect's request will tell the loop, if anything.
type Answer = Pin<Box<dyn Future<Output = Result<Option<Outcome>, ClientError>> + Send>>;

/// The answer to a request already queued, read with `means`.
fn answer<R>(
    response: impl Future<Output = Result<R, ClientError>> + Send + 'static,
    means: impl FnOnce(R) -> Option<Outcome> + Send + 'static,
) -> Answer {
    Box::pin(async move { response.await.map(means) })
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
        Effect::ListCommands => "could not list commands",
        Effect::Complete { .. } => return format!("could not complete: {error}"),
        Effect::ApprovePlugin { name, .. } => {
            return format!("could not approve plugin {name}: {error}");
        }
        Effect::Walk { .. } => "could not list files",
        Effect::ListPlugins => "could not list plugins",
        Effect::AttachUi => "could not show plugin panels",
        // The plugin's own toast already names what went wrong.
        Effect::UiEvent(_) => return error.to_string(),
        // The model puts `/<name>: ` in front of the server's own words.
        Effect::RunCommand { .. } => return error.to_string(),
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
        method::STATUS_UPDATED => {
            let params: StatusUpdatedParams = serde_json::from_value(notification.params).ok()?;
            Some(Action::Status {
                session_id: params.session_id,
                segments: params.segments,
            })
        }
        method::COMMAND_CHANGED => Some(Action::CommandsChanged),
        method::UI_PATCH => {
            // Ops one by one: a malformed op is dropped, the rest are applied.
            let rev = notification
                .params
                .get("rev")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let ops = notification
                .params
                .get("ops")
                .and_then(serde_json::Value::as_array)
                .map(|ops| {
                    ops.iter()
                        .filter_map(|op| serde_json::from_value::<UiOp>(op.clone()).ok())
                        .collect()
                })
                .unwrap_or_default();
            Some(Action::UiPatch(UiPatchParams { rev, ops }))
        }
        method::PLUGIN_APPROVAL_NEEDED => {
            let params: PluginApprovalNeededParams =
                serde_json::from_value(notification.params).ok()?;
            Some(Action::PluginApprovalNeeded(params.plugin))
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
type Glance = (Mode, Option<String>, usize, usize, u64);

fn glance(app: &App) -> Glance {
    (
        app.mode().clone(),
        app.status_message().map(str::to_owned),
        app.scroll_offset(),
        app.ui().toasts().len(),
        app.working_step(),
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
    Input(Option<io::Result<TermEvent>>),
    Notification(Option<Notification>),
    Outcome(Outcome),
    /// A request's task has ended.
    Finished(Result<(), JoinError>),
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
/// Returns when the model asks to quit or `input` ends; with an error when
/// the terminal cannot be read or drawn on, or a request's task panicked.
/// Taking over and restoring the terminal is the caller's business.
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
    S: Stream<Item = io::Result<TermEvent>> + Unpin,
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
    app.set_caps(options.caps);
    let size = terminal.size()?;
    app.update(Action::Resize(size.width, size.height));

    let (outcomes, mut answered) = mpsc::unbounded_channel();
    let mut requests = Requests::new(client, &options, outcomes);
    // The newest session list the model has seen (see `Outcome::Sessions`).
    let mut listed = 0;
    // The model picks its session from the first list.
    requests.start(Effect::RefreshSessions);

    let mut tick = Ticker::new(tick_interval(&app));
    let mut focused = true;
    let mut theme = Theme::new(clock.hour(), options.variant, options.no_color);
    let mut animation = Animation::new(options.aspect, Grain::Braille).with_caption_room();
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
                    let caption = app.saver_caption(now, hour);
                    let saver = SaverFrame {
                        running,
                        hour,
                        exit,
                        color: !options.no_color,
                        caps: options.caps,
                        theme: &theme,
                        caption: &caption,
                    };
                    terminal.draw(|frame| draw_screensaver(frame, &mut animation, &saver))?;
                    shown.next_frame = (shown.next_frame + screensaver::FRAME_TIME).max(due);
                }
            }
            None if dirty => {
                terminal.draw(|frame| view::draw(frame, &app, &theme))?;
                dirty = false;
            }
            None => {}
        }

        // Fast ticks while something works, slow ones otherwise.
        tick.retune(tick_interval(&app));

        let next_frame = showing.as_ref().map(|shown| shown.next_frame);
        let wake = tokio::select! {
            event = next(&mut input) => Wake::Input(event),
            notification = notification(&mut notifications) => Wake::Notification(notification),
            Some(outcome) = answered.recv() => Wake::Outcome(outcome),
            Some(finished) = requests.tasks.join_next() => Wake::Finished(finished),
            () = tick.tick() => Wake::Tick,
            () = frame_due(next_frame) => Wake::Frame,
        };

        let mut actions = Vec::new();
        match wake {
            // The terminal is gone.
            Wake::Input(None) => return Ok(()),
            Wake::Input(Some(Err(error))) => {
                return Err(error).context("cannot read from the terminal");
            }
            Wake::Input(Some(Ok(event))) => {
                match event {
                    Event::FocusLost => focused = false,
                    Event::FocusGained => focused = true,
                    _ => {}
                }
                // The screensaver is still on screen, closing, but the model
                // is back in the mode under it: keys, pastes and the mouse
                // would act on a UI the user cannot see yet. They are
                // dropped. (The input that ended the screensaver went to
                // the model, which took it for nothing more than that.)
                let closing = showing.is_some() && *app.mode() != Mode::Screensaver;
                let blind = matches!(event, Event::Key(_) | Event::Paste(_) | Event::Mouse(_));
                if closing && blind {
                    continue;
                }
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
                // The clock again: an approval arriving here starts the
                // time its keys wait for (`APPROVAL_GUARD`) from now, not
                // from the last tick.
                actions.push(Action::Tick(clock.now()));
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
            Wake::Outcome(Outcome::Actions(list)) => actions.extend(list),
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
            Wake::Finished(Ok(())) => {}
            Wake::Finished(Err(error)) => {
                // A request that panicked never reports back: the model
                // would wait for it for good, and the panic hook has put the
                // terminal back under a UI that still draws. The panic ends
                // the UI instead.
                if let Ok(panic) = error.try_into_panic() {
                    anyhow::bail!("a request's task panicked: {}", panic_message(&*panic));
                }
                // Otherwise it was cancelled, which only `drive` ending does.
            }
            Wake::Tick => {
                actions.push(Action::Tick(clock.now()));
                let current = Theme::new(clock.hour(), options.variant, options.no_color);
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
            let effects = app.update(action);
            dirty |= shows(&kept, &before, &app);
            let live = match &kept {
                Action::Event {
                    session_id, seq, ..
                } => app.is_live(session_id, *seq),
                _ => false,
            };
            if rings(options.bell, focused, live, &kept) {
                let mut out = io::stdout();
                let _ = out.write_all(b"\x07").and_then(|()| out.flush());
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

/// What a panic said, if it said it in words.
fn panic_message(panic: &(dyn Any + Send)) -> &str {
    if let Some(message) = panic.downcast_ref::<&str>() {
        message
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message
    } else {
        "no message"
    }
}

/// The next terminal event; `None` when there will be no more.
async fn next<S>(input: &mut S) -> Option<io::Result<TermEvent>>
where
    S: Stream<Item = io::Result<TermEvent>> + Unpin,
{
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

/// What `draw_screensaver` draws one frame from.
struct SaverFrame<'a> {
    /// Time since the screensaver began.
    running: Duration,
    /// Time of day, for the colours.
    hour: f64,
    /// Progress of the closing animation, once it has begun.
    exit: Option<f64>,
    color: bool,
    caps: glyphs::Caps,
    theme: &'a Theme,
    /// The two caption lines (`App::saver_caption`).
    caption: &'a (String, String),
}

/// Draws one frame of the screensaver over the whole screen: the scene in
/// braille dots (plain ASCII under `caps.ascii`) and, while it is not
/// closing, two caption lines under it. No cell gets a background.
fn draw_screensaver(frame: &mut ratatui::Frame, animation: &mut Animation, saver: &SaverFrame) {
    let area = frame.area();
    animation.set_grain(if saver.caps.ascii {
        Grain::Ascii
    } else {
        Grain::Braille
    });
    animation.resize(area.width, area.height);
    let width = animation.width();
    if width == 0 {
        return;
    }
    let cells = animation.paint(saver.running, saver.hour, saver.exit, saver.color);
    let buf = frame.buffer_mut();
    for (row, y) in cells.chunks(width).zip(area.y..area.bottom()) {
        for (&(glyph, rgb), x) in row.iter().zip(area.x..area.right()) {
            if glyph == ' ' {
                continue;
            }
            let cell = &mut buf[(x, y)];
            cell.set_char(glyph);
            if saver.color {
                cell.set_fg(Color::Rgb(rgb[0], rgb[1], rgb[2]));
            }
        }
    }

    // Two lines, centred, in the rows the scene leaves free.
    if saver.exit.is_none() && usize::from(area.height) > 2 * screensaver::CAPTION_ROWS {
        let (status, leave) = saver.caption;
        let lines = [
            (status, saver.theme.fg(theme::Tone::Dim)),
            (leave, saver.theme.fg(theme::Tone::Muted)),
        ];
        for (offset, (text, style)) in lines.into_iter().enumerate() {
            let used = view::cells(transcript::display_width(text));
            let x = area.x + area.width.saturating_sub(used) / 2;
            let y = area.bottom() - screensaver::CAPTION_ROWS as u16 + offset as u16;
            view::put(buf, area, x, y, text, style);
        }
    }
}

#[cfg(test)]
mod snapshot;
#[cfg(test)]
mod tests;

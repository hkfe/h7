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
pub mod dev;
pub mod diff;
pub mod glyphs;
pub mod jobs;
pub mod keys;
pub mod layout;
pub mod markdown;
pub mod modes;
pub mod os;
pub mod plugin_work;
pub mod plugins;
pub mod popup;
pub mod question;
pub mod rows;
pub mod theme;
pub mod theme_file;
pub mod tools;
pub mod transcript;
pub mod tunnel;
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
use h7_client::{Client, ClientError, ConnectOptions};
use h7_protocol::event::AgentEvent;
use h7_protocol::input::{MentionCompleteParams, MentionCompleteResult};
use h7_protocol::methods::{
    ClientKind, Empty, SessionAnswerParams, SessionApproveParams, SessionCreateParams,
    SessionCreateResult, SessionEventParams, SessionIdParams, SessionInfo, SessionListResult,
    SessionLiveParams, SessionResumeResult, SessionSendParams, SessionSendResult,
    SessionStateParams, SessionSubscribeParams, SessionSubscribeResult, capability, method,
};
use h7_protocol::os::{OsRequestId, OsRequestParams, OsRespondParams, OsResult, reason};
use h7_protocol::plugin::{
    CommandCompleteParams, CommandCompleteResult, CommandListResult, CommandRunParams, JobInfo,
    PluginApprovalNeededParams, PluginApproveParams, PluginJobCancelParams, PluginJobsParams,
    PluginJobsResult, PluginListResult, PluginState, StatusUpdatedParams,
};
use h7_protocol::rpc::{Notification, code};
use h7_protocol::tunnel::{
    TunnelActivity, TunnelInboxParams, TunnelInboxResult, TunnelPolicyParams, TunnelPolicyResult,
    TunnelRecentParams, TunnelRecentResult, TunnelSendParams, TunnelSendResult,
};
use h7_protocol::ui::{UiOp, UiPatchParams, UiSnapshot};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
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

/// How long a mention query waits for the next key before it is asked: only
/// the newest is, so typing never queues work on the plugins.
const MENTION_DEBOUNCE: Duration = Duration::from_millis(80);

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

    /// Restart the UI when its binary is rebuilt, attached to the same
    /// session (also H7_DEV=1).
    #[arg(long)]
    dev: bool,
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
    /// The theme, the colours the terminal has, and theme file changes.
    pub look: Look,
    /// Under `h7 --dev`: the watch of the binary, to end for a restart.
    pub dev: Option<dev::Dev>,
    /// The session to attach to at start (`--session`).
    pub session: Option<String>,
    /// How the tool tree folds itself (`[tools]` in `config.toml`).
    pub tools: tools::ToolsConfig,
    /// The keymap at start (`[keys]` in `config.toml`); the config watch
    /// (`Look::updates`) brings its changes.
    pub keymap: keys::Keymap,
    /// How to connect again when the connection closes, if the server has
    /// the `resume` capability; `None`: a closed connection ends the UI.
    pub reconnect: Option<ConnectOptions>,
    /// How this window does OS actions for plugins; `None`: it does not offer them (`os`).
    pub os: Option<os::OsSide>,
    /// Called with each effect on the task that awaits its answer: lets a
    /// test make that task panic.
    #[cfg(test)]
    pub fault: Option<fn(&Effect)>,
}

/// The theme `drive` draws with.
#[derive(Debug, Clone, Default)]
pub struct Look {
    /// The theme at start (`ember` by default).
    pub palette: Arc<theme::Palette>,
    pub depth: theme::ColorDepth,
    /// Each change of the theme files (`theme_file::watch`); none in tests
    /// that do not ask.
    pub updates: Option<tokio::sync::watch::Receiver<theme_file::ThemeNews>>,
    /// Where the theme files are, for the previews plugins ask for (`UiOp::Theme`).
    pub themes: PathBuf,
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
pub fn run(args: TuiArgs) -> anyhow::Result<std::process::ExitCode> {
    if dev::is_launcher(args.dev, |k| std::env::var(k).ok()) {
        return dev::launch();
    }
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
        let offered: Vec<String> = vec![
            capability::COMMANDS.into(),
            capability::COMPLETION.into(),
            capability::INPUT_HOOKS.into(),
            capability::PLUGIN_APPROVALS.into(),
            capability::UI_TEXT.into(),
            capability::UI_DIFF.into(),
            capability::UI_ACTIONS.into(),
            capability::UI_FOCUS.into(),
            capability::UI_THEME.into(),
            capability::LIVE_EVENTS.into(),
            capability::TUNNEL.into(),
            capability::OS.into(),
        ];
        let client = crate::cmd::connect_with(true, offered.clone()).await?;

        // Read before the terminal is taken over; a mistake shows in the
        // status line once the UI is up, and ember is used meanwhile.
        let (live, theme_warning) = theme_file::Live::new(&h7_protocol::paths::home_dir());
        let palette = Arc::clone(live.current());
        let keymap = live.keymap().0.clone();
        let (updates, _theme_watcher) = theme_file::watch(live, theme_warning);
        let caps = glyphs::Caps::detect(|k| std::env::var(k).ok(), args.ascii, cfg!(windows));
        let look = Look {
            themes: theme_file::themes_dir(&h7_protocol::paths::home_dir()),
            palette,
            depth: theme::ColorDepth::detect(|k| std::env::var(k).ok(), caps.truecolor),
            updates: Some(updates),
        };

        let dev = dev::Dev::from_env();
        let (dev, _binary_watcher) = match dev {
            Some((dev, watcher)) => (Some(dev), Some(watcher)),
            None => (None, None),
        };

        let guard = TerminalGuard::enter().context("cannot take over the terminal")?;
        let out = io::stdout();
        let idle_after = (args.idle_secs > 0).then(|| Duration::from_secs(args.idle_secs));
        let options = Options {
            cwd,
            backend: args.backend,
            idle_after,
            no_color: args.no_color || std::env::var_os("NO_COLOR").is_some(),
            caps,
            bell: std::env::var("H7_BELL").is_ok_and(|v| !v.is_empty() && v != "0"),
            variant: theme::Variant::detect(
                |k| std::env::var(k).ok(),
                args.theme.as_deref().and_then(theme::Variant::parse),
            ),
            look,
            dev: dev.clone(),
            session: args.session,
            tools: tools::ToolsConfig::load(&h7_protocol::paths::config_file()),
            keymap,
            // A restarting server starts on its own: no autostart that
            // could race it.
            reconnect: Some(ConnectOptions {
                autostart: false,
                kind: ClientKind::Cli,
                capabilities: offered,
            }),
            os: Some(os::OsSide::detect()),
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
        result?;
        Ok(match &dev {
            Some(dev) if dev.restarting() => std::process::ExitCode::from(dev::RESTART),
            _ => std::process::ExitCode::SUCCESS,
        })
    })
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
    /// The newest mention query asked for (`Effect::MentionComplete`).
    mentions: Arc<AtomicU64>,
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
            mentions: Arc::new(AtomicU64::new(0)),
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
                Err(ClientError::Rpc(error)) if error.code == code::MESSAGE_REFUSED => {
                    Some(Outcome::Action(Action::Refused {
                        effect: Box::new(effect),
                        reason: error.message,
                    }))
                }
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

    /// Does an `os.request` on a task of its own and answers it with `os.respond`. A request
    /// this build cannot read (a newer op) is answered `unsupported` by its id; without a
    /// backend (`os` not offered) it is ignored, and the server times it out. When it is done,
    /// the loop is woken, so the escapes it queued are written without waiting for a tick.
    fn os_request(
        &mut self,
        params: serde_json::Value,
        backend: Option<Arc<dyn h7_os::OsBackend>>,
    ) {
        let Some(backend) = backend else {
            return;
        };
        let client = Arc::clone(&self.client);
        let outcomes = self.outcomes.clone();
        self.tasks.spawn(async move {
            let (id, result) = match serde_json::from_value::<OsRequestParams>(params.clone()) {
                Ok(request) => (request.id, os::perform(backend, request.op).await),
                Err(_) => match serde_json::from_value::<OsRequestId>(params) {
                    Ok(OsRequestId { id }) => (id, OsResult::fail(reason::UNSUPPORTED)),
                    Err(_) => return,
                },
            };
            let _ = outcomes.send(Outcome::Actions(Vec::new()));
            // An answer that cannot be delivered is the server's timeout to report.
            let _ = client
                .start_request::<_, Empty>(method::OS_RESPOND, OsRespondParams { id, result })
                .await;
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
            Effect::Send {
                session_id,
                text,
                mentions,
            } => {
                let params = SessionSendParams {
                    session_id: session_id.clone(),
                    text: text.clone(),
                    mentions: mentions.clone(),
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
                    model: None,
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
            Effect::Answer {
                session_id,
                approval_id,
                answers,
            } => {
                let params = SessionAnswerParams {
                    session_id: session_id.clone(),
                    approval_id: approval_id.clone(),
                    answers: answers.clone(),
                };
                answer(
                    client.start_request(method::SESSION_ANSWER, params),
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
                let session_id = session_id.clone();
                answer(
                    client.start_request(method::SESSION_SUBSCRIBE, params),
                    move |result: SessionSubscribeResult| {
                        (!result.live.is_empty()).then_some({
                            Outcome::Action(Action::LiveTail {
                                session_id,
                                last_seq: result.last_seq,
                                events: result.live,
                            })
                        })
                    },
                )
            }
            Effect::Unsubscribe { session_id } => answer(
                client.start_request(method::SESSION_UNSUBSCRIBE, by_id(session_id)),
                |_: Empty| None,
            ),
            Effect::Resume { session_id } => {
                let session_id = session_id.clone();
                answer(
                    client.start_request(method::SESSION_RESUME, by_id(&session_id)),
                    move |_: SessionResumeResult| {
                        Some(Outcome::Action(Action::Resumed { session_id }))
                    },
                )
            }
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
                        mentions: listed.mentions,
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
                            items: done.items,
                        }))
                    },
                )
            }
            Effect::MentionComplete {
                session_id,
                query,
                generation,
            } => {
                self.mentions.store(*generation, Ordering::Relaxed);
                let (client, latest, generation) =
                    (Arc::clone(client), Arc::clone(&self.mentions), *generation);
                let params = MentionCompleteParams {
                    session_id: session_id.clone(),
                    query: query.clone(),
                };
                Box::pin(async move {
                    tokio::time::sleep(MENTION_DEBOUNCE).await;
                    if latest.load(Ordering::Relaxed) != generation {
                        return Ok(None);
                    }
                    let found: MentionCompleteResult = client
                        .start_request(method::MENTION_COMPLETE, params)
                        .await?;
                    Ok(Some(Outcome::Action(Action::Mentions {
                        generation,
                        items: found.items,
                    })))
                })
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
                            .map(|p| Action::PluginApprovalNeeded(Box::new(p)))
                            .collect(),
                    ))
                },
            ),
            Effect::PluginsList => answer(
                client.start_request(method::PLUGIN_LIST, Empty {}),
                |listed: PluginListResult| {
                    Some(Outcome::Action(Action::PluginsListed(listed.plugins)))
                },
            ),
            Effect::PluginCatalog => Box::pin(async {
                let catalog = plugin_work::load_catalog().await.map(Box::new);
                Ok(Some(Outcome::Action(Action::PluginCatalog(catalog))))
            }),
            Effect::PluginOp(op) => {
                let client = Arc::clone(client);
                let op = op.clone();
                Box::pin(async move {
                    let outcome = plugin_work::run(client, op).await;
                    Ok(Some(Outcome::Action(Action::PluginOpDone(Box::new(
                        outcome,
                    )))))
                })
            }
            Effect::ListJobs => answer(
                client.start_request(method::PLUGIN_JOBS, PluginJobsParams::default()),
                |listed: PluginJobsResult| Some(Outcome::Action(Action::Jobs(listed.jobs))),
            ),
            Effect::CancelJob { id } => answer(
                client.start_request(
                    method::PLUGIN_JOB_CANCEL,
                    PluginJobCancelParams { id: id.clone() },
                ),
                |_: JobInfo| Some(Outcome::Action(Action::JobCancelled)),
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
            Effect::ReportFocus(params) => answer(
                client.start_request(method::UI_FOCUS, params.clone()),
                |_: Empty| None,
            ),
            Effect::TunnelSend { to, body } => {
                let params = TunnelSendParams {
                    to: to.clone(),
                    body: body.clone(),
                    subject: None,
                    deliver: None,
                    reply_to: None,
                };
                let to = to.clone();
                answer(
                    client.start_request(method::TUNNEL_SEND, params),
                    move |_: TunnelSendResult| Some(Outcome::Action(Action::TunnelSent { to })),
                )
            }
            Effect::TunnelInbox { session_id } => {
                let params = TunnelInboxParams {
                    address: format!("session:{session_id}"),
                    unread_only: false,
                    limit: None,
                    // The user looking is not the agent reading.
                    mark_read: Some(false),
                };
                let session_id = session_id.clone();
                answer(
                    client.start_request(method::TUNNEL_INBOX, params),
                    move |inbox: TunnelInboxResult| {
                        Some(Outcome::Action(Action::Inbox {
                            session_id,
                            messages: inbox.messages,
                        }))
                    },
                )
            }
            Effect::TunnelRecent => answer(
                client.start_request(
                    method::TUNNEL_RECENT,
                    TunnelRecentParams { limit: Some(50) },
                ),
                |recent: TunnelRecentResult| {
                    Some(Outcome::Action(Action::TunnelRecent(recent.messages)))
                },
            ),
            Effect::TunnelPolicy { session_id, accept } => answer(
                client.start_request(
                    method::TUNNEL_POLICY,
                    TunnelPolicyParams {
                        session_id: session_id.clone(),
                        accept: Some(*accept),
                    },
                ),
                |done: TunnelPolicyResult| {
                    Some(Outcome::Action(Action::TunnelPolicy {
                        accept: done.accept,
                    }))
                },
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
        Effect::Answer { .. } => "could not answer the questions",
        Effect::Subscribe { .. } => "could not follow the session",
        Effect::Unsubscribe { .. } => "could not leave the session",
        Effect::Close { .. } => "could not close the session",
        Effect::Resume { .. } => "could not resume the session",
        Effect::RefreshSessions => "could not list the sessions",
        Effect::ListCommands => "could not list commands",
        Effect::Complete { .. } => return format!("could not complete: {error}"),
        Effect::ApprovePlugin { name, .. } => {
            return format!("could not approve plugin {name}: {error}");
        }
        Effect::Walk { .. } => "could not list files",
        Effect::MentionComplete { .. } => "could not ask for mentions",
        Effect::ListPlugins => "could not list plugins",
        Effect::ListJobs => "could not list jobs",
        Effect::PluginsList => "could not list plugins",
        // These answer with their own errors.
        Effect::PluginCatalog | Effect::PluginOp(_) => return error.to_string(),
        Effect::CancelJob { .. } => "could not cancel the job",
        Effect::AttachUi => "could not show plugin panels",
        Effect::ReportFocus(_) => "could not report the focus",
        // The plugin's own toast already names what went wrong.
        Effect::UiEvent(_) => return error.to_string(),
        // The model puts `/<name>: ` in front of the server's own words.
        Effect::RunCommand { .. } => return error.to_string(),
        Effect::TunnelSend { .. } => "could not send",
        Effect::TunnelInbox { .. } => "could not read the inbox",
        Effect::TunnelRecent => "could not list the tunnel's messages",
        Effect::TunnelPolicy { .. } => "could not set who may message this session",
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
        method::SESSION_LIVE => {
            let params: SessionLiveParams = serde_json::from_value(notification.params).ok()?;
            Some(Action::Live {
                session_id: params.session_id,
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
        method::TUNNEL_ACTIVITY => {
            let activity: TunnelActivity = serde_json::from_value(notification.params).ok()?;
            Some(Action::TunnelActivity(activity))
        }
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
            Some(Action::PluginApprovalNeeded(Box::new(params.plugin)))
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
        Event::FocusLost => Some(Action::FocusLost),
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
    /// The theme files changed; `None` once they can no longer be watched.
    Theme(Option<theme_file::ThemeNews>),
    /// Under `--dev`, the binary was rebuilt.
    Rebuilt,
    /// The try to connect again ended.
    Reconnected(Result<Result<Client, ClientError>, JoinError>),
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
    app.set_tools(options.tools);
    app.set_keymap(options.keymap.clone());
    let size = terminal.size()?;
    app.update(Action::Resize(size.width, size.height));

    let (outcomes, mut answered) = mpsc::unbounded_channel();
    let mut requests = Requests::new(client, &options, outcomes);
    // OS actions for plugins (`os.request`), when this window offers them.
    let os_side = options.os.clone();
    let os_backend = os_side.as_ref().map(|side| Arc::clone(&side.backend));
    // The newest session list the model has seen (see `Outcome::Sessions`).
    let mut listed = 0;
    // The model picks its session from the first list.
    requests.start(Effect::RefreshSessions);

    let mut tick = Ticker::new(tick_interval(&app));
    let mut focused = true;
    let mut theme_updates = options.look.updates.clone();
    let mut rebuilt = options.dev.as_ref().map(|dev| dev.rebuilt.clone());
    let mut palette = Arc::clone(&options.look.palette);
    if let Some(updates) = &mut theme_updates {
        let news = updates.borrow_and_update().clone();
        palette = news.palette;
        app.set_keymap(news.keys);
        if let Some(warning) = news.warning {
            app.flash(&format!("theme: {warning}"));
        }
        if let Some(warning) = news.keys_warning {
            app.flash(&format!("keys: {warning}"));
        }
    }
    let paint = |palette: &theme::Palette, hour: f64| {
        Theme::build(
            palette,
            hour,
            options.variant,
            options.no_color,
            options.look.depth,
        )
    };
    // A plugin's preview (`UiOp::Theme`), drawn instead of `palette` until it ends or the
    // configured theme changes.
    let mut preview: Option<Arc<theme::Palette>> = None;
    let mut theme = paint(&palette, clock.hour());
    let mut animation = Animation::new(Grain::Braille);
    let mut showing: Option<Showing> = None;
    let mut dirty = true;
    // The try to connect again after the connection closed.
    let mut reconnecting: Option<tokio::task::JoinHandle<Result<Client, ClientError>>> = None;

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
                    let saver = SaverFrame {
                        running,
                        exit,
                        caps: options.caps,
                        theme: &theme,
                        census: app.saver_census(),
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

        // Terminal escapes of OS actions go out between frames, never inside one.
        if let Some(side) = &os_side {
            side.flush_escapes()?;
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
            news = theme_news(&mut theme_updates) => Wake::Theme(news),
            () = rebuilt_binary(&mut rebuilt) => Wake::Rebuilt,
            done = reconnect_done(&mut reconnecting) => Wake::Reconnected(done),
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
                match &options.reconnect {
                    Some(connect) if app.has_capability(capability::RESUME) => {
                        actions.push(Action::Reconnecting);
                        reconnecting = Some(tokio::spawn(h7_client::reconnect(
                            connect.clone(),
                            h7_client::RECONNECT_WINDOW,
                        )));
                    }
                    _ => actions.push(Action::Disconnected),
                }
            }
            Wake::Reconnected(done) => {
                reconnecting = None;
                match done {
                    Ok(Ok(mut client)) => {
                        notifications = client.take_notifications();
                        requests.client = Arc::new(client);
                        actions.push(Action::Reconnected);
                    }
                    _ => actions.push(Action::Disconnected),
                }
            }
            Wake::Notification(Some(first)) => {
                // The clock again: an approval arriving here starts the
                // time its keys wait for (`APPROVAL_GUARD`) from now, not
                // from the last tick.
                actions.push(Action::Tick(clock.now()));
                if first.method == method::OS_REQUEST {
                    requests.os_request(first.params, os_backend.clone());
                } else {
                    actions.extend(notified(first));
                }
                // A replay arrives as a burst: take what is already here
                // before drawing. OS requests add no actions, so the
                // notifications taken are counted too.
                if let Some(queue) = &mut notifications {
                    let mut taken = 1;
                    while taken < NOTIFICATION_BATCH
                        && actions.len() < NOTIFICATION_BATCH
                        && let Ok(more) = queue.try_recv()
                    {
                        taken += 1;
                        if more.method == method::OS_REQUEST {
                            requests.os_request(more.params, os_backend.clone());
                        } else {
                            actions.extend(notified(more));
                        }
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
                let current = paint(preview.as_ref().unwrap_or(&palette), clock.hour());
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
            Wake::Theme(None) => theme_updates = None,
            Wake::Rebuilt => {
                if let Some(dev) = &options.dev {
                    dev.hand_over(app.active_session().map(|s| s.id.as_str()));
                }
                return Ok(());
            }
            Wake::Theme(Some(news)) => {
                palette = news.palette;
                preview = None;
                theme = paint(&palette, clock.hour());
                app.set_keymap(news.keys);
                if let Some(warning) = news.warning {
                    app.flash(&format!("theme: {warning}"));
                }
                if let Some(warning) = news.keys_warning {
                    app.flash(&format!("keys: {warning}"));
                }
                dirty = true;
            }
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
            if let Some(request) = app.take_theme_request() {
                preview = match request {
                    None => None,
                    Some(name) => match theme_file::load(&name, &options.look.themes) {
                        Ok(shown) => Some(Arc::new(shown)),
                        Err(error) => {
                            app.flash(&format!("theme: {error}"));
                            preview
                        }
                    },
                };
                theme = paint(preview.as_ref().unwrap_or(&palette), clock.hour());
                dirty = true;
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

/// The end of the try to connect again; never resolves when there is none.
async fn reconnect_done(
    trying: &mut Option<tokio::task::JoinHandle<Result<Client, ClientError>>>,
) -> Result<Result<Client, ClientError>, JoinError> {
    match trying {
        Some(handle) => handle.await,
        None => std::future::pending().await,
    }
}

/// The next notification; `None` when the connection has closed. Never
/// resolves once that has been seen (`queue` is `None`).
async fn notification(queue: &mut Option<mpsc::Receiver<Notification>>) -> Option<Notification> {
    match queue {
        Some(queue) => queue.recv().await,
        None => std::future::pending().await,
    }
}

/// The next change of the theme files; `None` once the watcher has gone
/// (and then never again, as `updates` is `None`).
async fn theme_news(
    updates: &mut Option<tokio::sync::watch::Receiver<theme_file::ThemeNews>>,
) -> Option<theme_file::ThemeNews> {
    match updates {
        Some(rx) => match rx.changed().await {
            Ok(()) => Some(rx.borrow_and_update().clone()),
            Err(_) => None,
        },
        None => std::future::pending().await,
    }
}

/// Resolves when the binary has been rebuilt (`--dev`); never otherwise.
async fn rebuilt_binary(rebuilt: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    match rebuilt {
        Some(rx) => {
            if rx.changed().await.is_err() {
                *rebuilt = None;
                std::future::pending::<()>().await;
            }
        }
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
    /// Progress of the closing animation, once it has begun.
    exit: Option<f64>,
    caps: glyphs::Caps,
    /// The dots are drawn in its accent; without colour, in the terminal's
    /// own foreground.
    theme: &'a Theme,
    /// The sessions the caption counts (`App::saver_census`), read from the
    /// model at every frame so it follows them while the screensaver shows.
    census: screensaver::Census,
}

/// Draws one frame of the screensaver over the whole screen: the scene in
/// braille dots (plain ASCII under `caps.ascii`) in the theme's accent at
/// reduced intensity and, while it is not closing, one caption centred both
/// ways. No cell gets a background.
fn draw_screensaver(frame: &mut ratatui::Frame, animation: &mut Animation, saver: &SaverFrame) {
    use ratatui::style::{Modifier, Style};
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
    let accent = saver.theme.accent_rgb();
    let depth = saver.theme.depth();
    // Sixteen colours have no reduced intensity of the accent: the plain
    // accent, dimmed by the terminal.
    let sixteen = (depth == theme::ColorDepth::Ansi16).then(|| {
        saver
            .theme
            .fg(theme::Tone::Accent)
            .add_modifier(Modifier::DIM)
    });
    let cells = animation.paint_with(
        saver.running,
        accent.unwrap_or_default(),
        saver.exit,
        accent.is_some(),
    );
    let buf = frame.buffer_mut();
    for (row, y) in cells.chunks(width).zip(area.y..area.bottom()) {
        for (&(glyph, rgb), x) in row.iter().zip(area.x..area.right()) {
            if glyph == ' ' {
                continue;
            }
            let cell = &mut buf[(x, y)];
            cell.set_char(glyph);
            if accent.is_some() {
                match sixteen {
                    Some(style) => {
                        cell.set_style(style);
                    }
                    None => {
                        cell.set_style(Style::new().fg(depth.paint(rgb)));
                    }
                }
            }
        }
    }

    if saver.exit.is_none() {
        let text = screensaver::caption_text(Some(saver.census), saver.caps.ascii);
        let text_width = transcript::display_width(&text);
        if let Some(at) =
            screensaver::CaptionBox::centred(width, usize::from(area.height), text_width)
        {
            let y = area.y + view::cells(at.row);
            let x = area.x + view::cells(at.x);
            // The padded box is cleared, then the text drawn in the
            // terminal's own foreground.
            for dx in 0..view::cells(at.len) {
                if let Some(cell) = buf.cell_mut((x + dx, y)) {
                    cell.reset();
                }
            }
            view::put(buf, area, x + 1, y, &text, Style::new());
        }
    }
}

#[cfg(test)]
mod snapshot;
#[cfg(test)]
mod tests;

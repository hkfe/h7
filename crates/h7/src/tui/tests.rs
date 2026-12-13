//! `drive` against a real server (in this process, with the scripted `fake`
//! backend, under a temporary `H7_HOME`), a `TestBackend` for a screen and a
//! scripted stream for a keyboard.
//!
//! Nothing here sleeps to let something happen: every wait is for a screen
//! that satisfies a condition, woken by the backend's flushes and bounded by
//! `WAIT`. Time, where a test needs it to pass, is a clock the test moves.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::convert::Infallible;
use std::path::Path;
use std::sync::Mutex;
use std::task::{Context, Poll};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use h7_client::ConnectOptions;
use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::event::SessionState;
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::methods::{ClientKind, HelloResult, capability};
use h7_protocol::os::OsOp;
use h7_protocol::plugin::{
    ArgKind, ArgSpec, CommandInfo, KeyBinding, PermissionSet, PluginInfo, PluginState,
    StatusSegment, ToolCallResult, ToolInfo,
};
use h7_protocol::rpc::{Message, Response, RpcError, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport;
use h7_protocol::ui::{
    ListItem, PanelSpec, Region, Span, Toast, UiEvent, UiEventKind, Widget, panel_id,
};
use h7_server::ServerConfig;
use h7_server::bus::{AfterRecord, Interceptor};
use h7_server::plugins::{CommandArgs, Origin, PluginError, PluginHost, SessionActions, StatusCx};
use h7_server::ui::UiHub;
use ratatui::backend::{ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::style::Color;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use unicode_width::UnicodeWidthStr;

use super::app::DISCONNECTED_MESSAGE;
use super::*;

/// How long a test waits for something that should happen.
const WAIT: Duration = Duration::from_secs(10);

const COLUMNS: u16 = 80;
const ROWS: u16 = 24;

/// A `TestBackend` the test can look at while `drive` draws on it. Every
/// flush (one per draw) is counted and announced.
struct SharedBackend {
    screen: Arc<Mutex<TestBackend>>,
    draws: watch::Sender<u64>,
}

impl SharedBackend {
    fn with<T>(&self, f: impl FnOnce(&mut TestBackend) -> T) -> T {
        f(&mut self.screen.lock().unwrap())
    }
}

impl Backend for SharedBackend {
    type Error = Infallible;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Infallible>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.with(|b| b.draw(content))
    }

    fn hide_cursor(&mut self) -> Result<(), Infallible> {
        self.with(|b| b.hide_cursor())
    }

    fn show_cursor(&mut self) -> Result<(), Infallible> {
        self.with(|b| b.show_cursor())
    }

    fn get_cursor_position(&mut self) -> Result<Position, Infallible> {
        self.with(|b| b.get_cursor_position())
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Infallible> {
        self.with(|b| b.set_cursor_position(position))
    }

    fn clear(&mut self) -> Result<(), Infallible> {
        self.with(|b| b.clear())
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Infallible> {
        self.with(|b| b.clear_region(clear_type))
    }

    fn size(&self) -> Result<Size, Infallible> {
        self.with(|b| b.size())
    }

    fn window_size(&mut self) -> Result<WindowSize, Infallible> {
        self.with(|b| b.window_size())
    }

    fn flush(&mut self) -> Result<(), Infallible> {
        self.with(|b| b.flush())?;
        self.draws.send_modify(|count| *count += 1);
        Ok(())
    }
}

/// A keyboard the test types on. Counts and announces the events the UI
/// has taken from it.
struct Scripted {
    events: mpsc::UnboundedReceiver<io::Result<TermEvent>>,
    taken: watch::Sender<u64>,
}

impl Stream for Scripted {
    type Item = io::Result<TermEvent>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<TermEvent>>> {
        let event = self.events.poll_recv(cx);
        if matches!(event, Poll::Ready(Some(_))) {
            self.taken.send_modify(|count| *count += 1);
        }
        event
    }
}

/// A clock whose time stands still until the test moves it. Its time of day
/// does not: like the real one's, it is a second later whenever it is read,
/// starting at noon.
#[derive(Clone)]
struct ManualClock {
    now: Arc<Mutex<Instant>>,
    hours_read: Arc<AtomicU64>,
}

impl ManualClock {
    fn new() -> Self {
        ManualClock {
            now: Arc::new(Mutex::new(Instant::now())),
            hours_read: Arc::new(AtomicU64::new(0)),
        }
    }

    fn advance(&self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap()
    }

    fn hour(&self) -> f64 {
        let seconds = self.hours_read.fetch_add(1, Ordering::SeqCst);
        12.0 + seconds as f64 / 3600.0
    }
}

/// A server in this process, under its own `H7_HOME`. Holds the environment
/// lock: tests with a server run one at a time.
struct Server {
    task: JoinHandle<anyhow::Result<()>>,
    home: TempHome,
}

impl Server {
    async fn start() -> Server {
        Server::start_with(None).await
    }

    async fn start_with(plugins: Option<Arc<dyn PluginHost>>) -> Server {
        let home = TempHome::new();
        let task = tokio::spawn(h7_server::run(ServerConfig {
            enable_fake_backend: true,
            handle_signals: false,
            take_start_lock: true,
            plugins,
            ..Default::default()
        }));
        let server = Server { task, home };
        // Wait until it has bound.
        drop(connect().await);
        server
    }

    /// The directory the tests' sessions run in.
    fn cwd(&self) -> &Path {
        self.home.path()
    }

    /// Shuts the server down, as `h7 server stop` does, and waits for it.
    async fn stop(self) {
        let client = connect().await;
        let stopped: Result<Empty, _> =
            timeout(WAIT, client.request(method::SERVER_SHUTDOWN, Empty {}))
                .await
                .expect("timed out asking the server to shut down");
        stopped.unwrap();
        timeout(WAIT, self.task)
            .await
            .expect("timed out waiting for the server to stop")
            .unwrap()
            .unwrap();
    }
}

/// Connects to the test's server, retrying while it has not bound yet.
async fn connect() -> Client {
    connect_with(vec![]).await
}

async fn connect_with(capabilities: Vec<String>) -> Client {
    let connecting = async {
        loop {
            let options = ConnectOptions {
                autostart: false,
                kind: ClientKind::Cli,
                capabilities: capabilities.clone(),
            };
            match Client::connect(options).await {
                Ok(client) => return client,
                Err(ClientError::NotRunning) => tokio::task::yield_now().await,
                Err(error) => panic!("cannot connect: {error}"),
            }
        }
    };
    timeout(WAIT, connecting)
        .await
        .expect("timed out connecting to the test server")
}

/// A `drive` running in a task, with its screen, keyboard and clock.
struct Ui {
    keyboard: mpsc::UnboundedSender<io::Result<TermEvent>>,
    /// Events sent on `keyboard`, and how many of them the UI has taken.
    sent: AtomicU64,
    taken: watch::Receiver<u64>,
    screen: Arc<Mutex<TestBackend>>,
    draws: watch::Receiver<u64>,
    clock: ManualClock,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Ui {
    /// Opens a UI in `cwd` with no idle time and no colour.
    async fn open(cwd: &Path) -> Ui {
        Ui::open_with(cwd, |_| {}).await
    }

    async fn open_with(cwd: &Path, adjust: impl FnOnce(&mut Options)) -> Ui {
        let mut options = Options {
            cwd: cwd.to_owned(),
            backend: "fake".into(),
            idle_after: None,
            no_color: true,
            caps: crate::tui::glyphs::Caps::default(),
            bell: false,
            variant: crate::tui::theme::Variant::Dark,
            look: Default::default(),
            dev: None,
            session: None,
            tools: Default::default(),
            keymap: crate::tui::keys::Keymap::classic(),
            reconnect: None,
            os: None,
            fault: None,
        };
        adjust(&mut options);
        let mut capabilities: Vec<String> = vec![
            capability::COMMANDS.into(),
            capability::COMPLETION.into(),
            capability::INPUT_HOOKS.into(),
            capability::PLUGIN_APPROVALS.into(),
        ];
        if options.os.is_some() {
            capabilities.push(capability::OS.into());
        }
        let client = connect_with(capabilities).await;
        let screen = Arc::new(Mutex::new(TestBackend::new(COLUMNS, ROWS)));
        let (draws_tx, draws) = watch::channel(0);
        let backend = SharedBackend {
            screen: screen.clone(),
            draws: draws_tx,
        };
        let (keyboard, events) = mpsc::unbounded_channel();
        let (taken_tx, taken) = watch::channel(0);
        let input = Scripted {
            events,
            taken: taken_tx,
        };
        let clock = ManualClock::new();
        let drive_clock = clock.clone();
        let task = tokio::spawn(async move {
            let mut terminal = Terminal::new(backend).unwrap();
            drive(&mut terminal, client, input, options, drive_clock).await
        });
        Ui {
            keyboard,
            sent: AtomicU64::new(0),
            taken,
            screen,
            draws,
            clock,
            task,
        }
    }

    fn event(&self, event: io::Result<TermEvent>) {
        self.keyboard.send(event).expect("the UI has ended");
        self.sent.fetch_add(1, Ordering::SeqCst);
    }

    fn press(&self, code: KeyCode, modifiers: KeyModifiers) {
        self.event(Ok(Event::Key(KeyEvent::new(code, modifiers))));
    }

    /// Waits until the UI has taken every event sent so far. An event is
    /// acted on, or dropped, as it is taken.
    async fn taken_all(&mut self) {
        let sent = self.sent.load(Ordering::SeqCst);
        timeout(WAIT, self.taken.wait_for(|taken| *taken >= sent))
            .await
            .expect("timed out waiting for the UI to take its input")
            .expect("the UI has ended");
    }

    fn key(&self, code: KeyCode) {
        self.press(code, KeyModifiers::NONE);
    }

    /// Gives the screen another size and reports it, as a terminal does.
    fn resize(&self, columns: u16, rows: u16) {
        self.screen.lock().unwrap().resize(columns, rows);
        self.event(Ok(Event::Resize(columns, rows)));
    }

    fn ctrl(&self, c: char) {
        self.press(KeyCode::Char(c), KeyModifiers::CONTROL);
    }

    fn type_text(&self, text: &str) {
        text.chars().for_each(|c| self.key(KeyCode::Char(c)));
    }

    /// Types `text` and presses Enter.
    fn say(&self, text: &str) {
        self.type_text(text);
        self.key(KeyCode::Enter);
    }

    /// Types `/name args` and presses Enter once the window knows the command. The command list
    /// arrives some time after the window connects, and a name it does not know yet is sent to
    /// the agent as text.
    async fn command(&mut self, name: &str, args: &str) {
        let typed = format!("/{name}");
        self.type_text(&typed);
        let prompt = format!("› {typed}");
        self.wait(&format!("{typed} to be a known command"), |rows| {
            has(rows, &prompt) && !has(rows, "no matching command")
        })
        .await;
        if !args.is_empty() {
            self.type_text(&format!(" {args}"));
        }
        self.key(KeyCode::Enter);
    }

    /// The rows of the screen, without trailing blanks.
    fn rows(&self) -> Vec<String> {
        let screen = self.screen.lock().unwrap();
        let buffer = screen.buffer();
        let (columns, rows) = (buffer.area.width, buffer.area.height);
        (0..rows)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < columns {
                    let symbol = buffer[(x, y)].symbol();
                    row.push_str(symbol);
                    x += u16::try_from(symbol.width()).unwrap().max(1);
                }
                row.trim_end().to_owned()
            })
            .collect()
    }

    fn draws(&self) -> u64 {
        *self.draws.borrow()
    }

    /// Waits until the screen satisfies `wanted` and returns its rows. Gives
    /// up after `limit`, with `None`.
    async fn wait_up_to(
        &mut self,
        limit: Duration,
        wanted: impl Fn(&[String]) -> bool,
    ) -> Option<Vec<String>> {
        let waiting = async {
            loop {
                let rows = self.rows();
                if wanted(&rows) {
                    return rows;
                }
                // Woken by the next draw. The sender lives in the UI's
                // terminal: if the UI has ended, there is nothing to wait for.
                if self.draws.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        timeout(limit, waiting).await.ok()
    }

    /// Waits until the screen satisfies `wanted`; panics, showing the screen,
    /// if it does not within `WAIT`.
    async fn wait(&mut self, what: &str, wanted: impl Fn(&[String]) -> bool) -> Vec<String> {
        match self.wait_up_to(WAIT, wanted).await {
            Some(rows) => rows,
            None => panic!(
                "timed out waiting for {what}; the screen:\n{}",
                self.rows().join("\n")
            ),
        }
    }

    /// Waits until some row contains each of `needles`.
    async fn wait_for(&mut self, needles: &[&str]) -> Vec<String> {
        self.wait(&format!("{needles:?}"), |rows| {
            needles.iter().all(|needle| has(rows, needle))
        })
        .await
    }

    /// Moves the clock, a little at a time, until the screen satisfies
    /// `wanted`: at most 750 ms, which is less than the second that makes
    /// the UIs of these tests idle. The closing animation takes 280 ms of
    /// the clock's time, counted from when the loop saw the key, which the
    /// test cannot see.
    async fn advance_until(&mut self, wanted: impl Fn(&[String]) -> bool) -> Vec<String> {
        for _ in 0..15 {
            self.clock.advance(Duration::from_millis(50));
            let seen = self.wait_up_to(Duration::from_millis(200), &wanted).await;
            if let Some(rows) = seen {
                return rows;
            }
        }
        panic!("not shown as the clock moved: {:#?}", self.rows());
    }

    /// Waits for `drive` to return.
    async fn ended(self) -> anyhow::Result<()> {
        timeout(WAIT, self.task)
            .await
            .expect("timed out waiting for the UI to end")
            .unwrap()
    }

    /// Quits with Ctrl+D and waits for `drive` to return.
    async fn quit(self) {
        self.ctrl('d');
        self.ended().await.unwrap();
    }
}

/// A needle `has` reads as "the session on screen is idle": H7 draws no
/// status line, so no word says so; the rule then carries no working
/// indicator.
const IDLE: &str = "\u{0}idle";

/// A needle `has` reads as "no session is attached": the input's placeholder
/// says what Enter does then.
const NO_SESSION: &str = "\u{0}no session";

fn has(rows: &[String], needle: &str) -> bool {
    match needle {
        IDLE => rows
            .iter()
            .rev()
            .find(|row| row.starts_with('\u{2500}'))
            .is_some_and(|rule| rule.chars().nth(1) == Some('\u{2500}')),
        NO_SESSION => has(rows, super::bottom::PLACEHOLDER_NO_SESSION),
        _ => rows.iter().any(|row| row.contains(needle)),
    }
}

fn count(rows: &[String], needle: &str) -> usize {
    rows.iter().filter(|row| row.contains(needle)).count()
}

/// The rows of the transcript on a screen with a one-row input: all but
/// the rule and the input (no plugin fills the bars here).
fn transcript(rows: &[String]) -> &[String] {
    &rows[..rows.len() - 2]
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_a_message_with_no_session_creates_one() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.wait_for(&[NO_SESSION, view::EMPTY_HINT]).await;

    ui.say("hello");
    let rows = ui
        .wait_for(&["▌ hello", "echo: hello", "1/1 sessions", IDLE])
        .await;
    assert_eq!(count(&rows, "echo: hello"), 1, "{rows:#?}");
    // The message went with the session's creation, not a second time.
    assert_eq!(count(&rows, "▌ hello"), 1, "{rows:#?}");
    // The input is empty again.
    assert!(
        rows[rows.len() - 1].starts_with(" › ask anything"),
        "{rows:#?}"
    );

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_ui_attached_to_the_session_shows_the_same_transcript() {
    let server = Server::start().await;
    let mut first = Ui::open(server.cwd()).await;
    first.say("hello");
    first.wait_for(&["echo: hello", IDLE]).await;

    // It attaches to the most recent session of its working directory.
    let mut second = Ui::open(server.cwd()).await;
    // Idle can show (from the session list) before the replay has reached the
    // end of the reply, which still has its streaming cursor until then.
    let seen = second
        .wait("the replay to its end", |rows| {
            has(rows, "echo: hello") && has(rows, IDLE) && !has(rows, "echo: hello▍")
        })
        .await;
    // A replay has no duration: the first UI timed its turn live and shows
    // it (`0.3s`); the second cannot. Blank rows differ with it.
    let shown = |rows: &[String]| -> Vec<String> {
        transcript(rows)
            .iter()
            .map(|row| row.trim_end().to_owned())
            .filter(|row| {
                let word = row.trim();
                let timing = word.ends_with('s')
                    && word.starts_with(|c: char| c.is_ascii_digit() || c == '<')
                    && !word.contains(' ');
                !row.is_empty() && !timing
            })
            .collect()
    };
    assert_eq!(shown(&seen), shown(&first.rows()), "{seen:#?}");

    // What one says, both show, once.
    second.say("again");
    let done =
        |rows: &[String]| has(rows, "echo: again") && has(rows, IDLE) && !has(rows, "echo: again▍");
    let theirs = first.wait("the reply in the first", done).await;
    let ours = second.wait("the reply in the second", done).await;
    assert_eq!(shown(&ours), shown(&theirs), "{ours:#?}");
    assert_eq!(count(&ours, "▌ again"), 1, "{ours:#?}");
    assert_eq!(count(&ours, "echo: hello"), 1, "{ours:#?}");

    // A session one starts shows in the other's switcher when it opens.
    second.ctrl('n');
    second.wait_for(&["2 sessions", "session started"]).await;
    let cwd = server
        .cwd()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    first.ctrl('s');
    first
        .wait("both sessions in the switcher", |rows| {
            has(rows, "enter open") && count(rows, &cwd) == 2
        })
        .await;
    first.key(KeyCode::Esc);

    first.quit().await;
    second.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_is_asked_for_in_the_bar_and_y_grants_it() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;

    ui.say("approve");
    let rows = ui.wait_for(&["y allow", "run echo hi"]).await;
    assert!(!has(&rows, "approved"), "{rows:#?}");

    // A y typed within a second of the bar appearing goes to the input.
    ui.key(KeyCode::Char('y'));
    ui.taken_all().await;
    let rows = ui.wait_for(&["› y"]).await;
    assert!(has(&rows, "y allow"), "{rows:#?}");
    ui.key(KeyCode::Backspace);
    ui.clock.advance(Duration::from_secs(1));
    ui.key(KeyCode::Char('y'));
    let rows = ui
        .wait("the approval's answer", |rows| {
            has(rows, "approved") && has(rows, IDLE) && !has(rows, "y allow")
        })
        .await;
    // `y` answered the approval; it was not typed into the input.
    assert!(
        rows[rows.len() - 1].starts_with(" › ask anything"),
        "{rows:#?}"
    );

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_s_questions_are_answered_in_the_picker() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;

    ui.say("question");
    ui.wait_for(&["What should the project be?", "Generative art", "Other"])
        .await;
    ui.key(KeyCode::Enter);
    ui.wait_for(&["Which tools?", "[ ] plain JS"]).await;
    ui.key(KeyCode::Char(' '));
    ui.wait_for(&["[x] plain JS"]).await;
    ui.key(KeyCode::Enter);
    let rows = ui
        .wait("the answers", |rows| {
            has(rows, "answered") && has(rows, "Ask 2 questions") && has(rows, IDLE)
        })
        .await;
    assert!(
        has(&rows, "Project: Generative art"),
        "the answers are the call's result: {rows:#?}"
    );
    assert!(!has(&rows, "allowed"), "{rows:#?}");

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switcher_lists_both_sessions_and_switching_repeats_nothing() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", "1/1 sessions", IDLE]).await;

    ui.ctrl('n');
    ui.wait("the new session", |rows| {
        has(rows, "/2 sessions") && has(rows, "session started") && !has(rows, "echo: hello")
    })
    .await;
    ui.say("second");
    let rows = ui.wait_for(&["echo: second", IDLE]).await;
    assert!(!has(&rows, "hello"), "{rows:#?}");
    // Where the server lists the new session: first or second.
    let new_is_last = has(&rows, "2/2 sessions");

    // The switcher lists both, by their working directory.
    let cwd = server
        .cwd()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    ui.ctrl('s');
    let rows = ui.wait_for(&["Sessions", "enter open"]).await;
    assert_eq!(count(&rows, &cwd), 2, "{rows:#?}");

    // To the first session: its transcript, and nothing of the other's.
    let (to_old, to_new) = if new_is_last {
        (KeyCode::Up, KeyCode::Down)
    } else {
        (KeyCode::Down, KeyCode::Up)
    };
    ui.key(to_old);
    ui.key(KeyCode::Enter);
    let rows = ui
        .wait("the first session", |rows| {
            has(rows, "echo: hello") && !has(rows, "enter open")
        })
        .await;
    assert!(!has(&rows, "second"), "{rows:#?}");
    for line in ["session started", "▌ hello", "echo: hello"] {
        assert_eq!(count(&rows, line), 1, "{line}: {rows:#?}");
    }

    // And back: the transcript seen before is not replayed on top of itself.
    ui.ctrl('s');
    ui.wait_for(&["enter open"]).await;
    ui.key(to_new);
    ui.key(KeyCode::Enter);
    let rows = ui
        .wait("the second session", |rows| {
            has(rows, "echo: second") && !has(rows, "enter open")
        })
        .await;
    assert!(!has(&rows, "hello"), "{rows:#?}");
    for line in ["session started", "▌ second", "echo: second"] {
        assert_eq!(count(&rows, line), 1, "{line}: {rows:#?}");
    }

    // A message sent now is answered here: the session is followed again.
    ui.say("third");
    let rows = ui.wait_for(&["echo: third", IDLE]).await;
    assert_eq!(count(&rows, "▌ third"), 1, "{rows:#?}");

    ui.quit().await;
    server.stop().await;
}

/// A turn of 20 000 events: the UI follows it to its end, keeps no more of
/// it than a transcript may hold, says so at the top, and still answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_of_20_000_events_is_followed_to_its_end_and_the_oldest_lines_are_dropped() {
    const TEXTS: usize = 20_000;
    /// The turn is long: more patience than `WAIT`.
    const LONG: Duration = Duration::from_secs(60);

    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say(&format!("burst {TEXTS}"));
    let last = format!("line {TEXTS}");
    let rows = ui
        .wait_up_to(LONG, |rows| has(rows, &last) && has(rows, IDLE))
        .await
        .unwrap_or_else(|| panic!("the turn was not followed to its end: {:#?}", ui.rows()));
    // Following: the newest lines, in order, fill the transcript, down to
    // the last one: no row of time or cost under it.
    let body = transcript(&rows);
    assert_eq!(body.last().unwrap(), &format!(" • {last}"), "{rows:#?}");
    // The lines on screen are the newest, in order.
    let numbers: Vec<usize> = body
        .iter()
        .filter_map(|row| row.trim().strip_prefix("• line ")?.parse().ok())
        .collect();
    assert!(numbers.len() >= 8, "{rows:#?}");
    assert!(numbers.windows(2).all(|w| w[1] == w[0] + 1), "{rows:#?}");
    assert_eq!(numbers.last(), Some(&TEXTS));

    // To the top of what is kept, on a taller screen so that a few pages
    // get there. The session's start, the message and the 20 000 lines are
    // 20 002 items. The transcript dropped 1 000 when the 10 001st arrived
    // and 1 000 more for every 1 000 after that: 11 000, the first 10 998
    // lines among them.
    ui.resize(COLUMNS, 1_000);
    // Two rows an item now: more pages to the top.
    for _ in 0..30 {
        ui.key(KeyCode::PageUp);
    }
    let rows = ui
        .wait("the top of the transcript", |rows| {
            rows.len() == 1_000 && rows[0].contains("older items dropped")
        })
        .await;
    assert_eq!(
        rows[0..3],
        [
            " · 11000 older items dropped: a transcript keeps at most 10000",
            "",
            " • line 10999",
        ]
    );

    // Back at the bottom, the UI still answers.
    ui.resize(COLUMNS, ROWS);
    ui.press(KeyCode::End, KeyModifiers::CONTROL);
    ui.say("hello");
    let rows = ui.wait_for(&["▌ hello", "echo: hello", IDLE]).await;
    assert_eq!(rows.len(), usize::from(ROWS));

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_server_is_shown_and_the_next_key_quits() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", IDLE]).await;

    server.stop().await;
    let rows = ui.wait_for(&[DISCONNECTED_MESSAGE]).await;
    // What was on screen stays readable.
    assert!(has(&rows, "echo: hello"), "{rows:#?}");

    ui.key(KeyCode::Char('x'));
    ui.ended().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_screensaver_shows_when_idle_and_a_key_brings_the_transcript_back() {
    let server = Server::start().await;
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.idle_after = Some(Duration::from_secs(1));
    })
    .await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", IDLE]).await;

    // A second passes without input: the next tick finds the UI idle.
    ui.clock.advance(Duration::from_secs(2));
    let rows = ui
        .wait("the screensaver", |rows| !has(rows, "echo: hello"))
        .await;
    // The session line is gone; the caption counts the sessions.
    assert!(!has(&rows, "1/1 sessions"), "{rows:#?}");
    assert!(
        has(&rows, "h7 \u{b7} 1 session \u{b7} any key"),
        "{rows:#?}"
    );
    let drawn: usize = rows.iter().map(|row| row.trim().len()).sum();
    assert!(drawn > 100, "the screensaver drew little: {rows:#?}");

    // It is animated: the clock moves, the picture changes.
    ui.clock.advance(Duration::from_millis(400));
    ui.wait("another frame", |now| now != rows.as_slice()).await;

    // A key ends it, after the closing animation.
    ui.key(KeyCode::Char('x'));
    let rows = ui
        .advance_until(|rows| has(rows, "echo: hello") && has(rows, "1/1 sessions"))
        .await;
    // The key was consumed: it only ended the screensaver.
    assert!(
        rows[rows.len() - 1].starts_with(" › ask anything"),
        "{rows:#?}"
    );

    // The UI takes input as before.
    ui.say("more");
    ui.wait_for(&["echo: more"]).await;

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_request_is_reported_and_the_ui_carries_on() {
    let server = Server::start().await;
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.backend = "no-such-backend".into();
    })
    .await;

    ui.say("hello");
    let rows = ui.wait_for(&["could not start a session"]).await;
    // Still without a session.
    assert!(has(&rows, view::EMPTY_HINT), "{rows:#?}");

    // The failed create is over: the next one is tried, and reported, too.
    ui.clock.advance(Duration::from_secs(6));
    ui.wait("the message to expire", |rows| {
        !has(rows, "could not start a session")
    })
    .await;
    ui.say("again");
    ui.wait_for(&["could not start a session"]).await;

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_drawn_while_nothing_changes() {
    nothing_is_drawn_while_nothing_changes_with(true).await;
}

/// The colours follow the time of day, which moves all the time; what is on
/// screen rarely does.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_drawn_while_no_colour_changes() {
    nothing_is_drawn_while_nothing_changes_with(false).await;
}

async fn nothing_is_drawn_while_nothing_changes_with(no_color: bool) {
    let server = Server::start().await;
    let mut ui = Ui::open_with(server.cwd(), |options| options.no_color = no_color).await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", IDLE]).await;

    // Let the answers to the last requests (the session list) arrive, then
    // watch a few ticks go by. A late answer would only add draws, so this
    // cannot pass by timing.
    let settled = async {
        loop {
            let before = ui.draws();
            tokio::time::sleep(TICK * 3).await;
            if ui.draws() == before {
                return;
            }
        }
    };
    timeout(WAIT, settled)
        .await
        .expect("the UI keeps drawing while nothing changes");

    // And a change is drawn.
    let before = ui.draws();
    ui.key(KeyCode::Char('z'));
    ui.wait("the typed letter", |rows| rows[rows.len() - 1] == " › z")
        .await;
    assert!(ui.draws() > before);

    // Ctrl+D quits only with an empty input.
    ui.key(KeyCode::Backspace);
    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_input_ends_the_ui() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.wait_for(&[NO_SESSION]).await;

    let Ui { keyboard, task, .. } = ui;
    drop(keyboard);
    timeout(WAIT, task)
        .await
        .expect("timed out waiting for the UI to end")
        .unwrap()
        .unwrap();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_asked_for_by_id_is_the_one_attached_to() {
    let server = Server::start().await;
    let mut first = Ui::open(server.cwd()).await;
    first.say("one");
    first.wait_for(&["echo: one", "1/1 sessions", IDLE]).await;
    first.ctrl('n');
    first
        .wait("the new session", |rows| {
            has(rows, "/2 sessions") && !has(rows, "echo: one")
        })
        .await;
    first.say("two");
    first.wait_for(&["echo: two", IDLE]).await;

    let client = connect().await;
    let listed: SessionListResult = timeout(WAIT, client.request(method::SESSION_LIST, Empty {}))
        .await
        .expect("timed out listing the sessions")
        .unwrap();
    // The first session made: the older of the two.
    let first_made = listed
        .sessions
        .iter()
        .min_by_key(|session| session.created_at_ms)
        .map(|session| session.id.clone())
        .expect("two sessions");
    let older: Vec<&SessionInfo> = listed
        .sessions
        .iter()
        .filter(|session| session.id == first_made)
        .collect();
    assert_eq!(older.len(), 1, "{listed:#?}");

    // The older session, by id, rather than the most recent one.
    let mut second = Ui::open_with(server.cwd(), |options| {
        options.session = Some(older[0].id.clone());
    })
    .await;
    let rows = second.wait_for(&["echo: one", IDLE]).await;
    assert!(!has(&rows, "echo: two"), "{rows:#?}");

    first.quit().await;
    second.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_cannot_be_read_ends_the_ui_with_an_error() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.wait_for(&[NO_SESSION]).await;

    ui.event(Err(io::Error::other("the keyboard caught fire")));
    let error = ui.ended().await.expect_err("the UI ended without an error");
    let error = format!("{error:#}");
    assert!(error.contains("cannot read from the terminal"), "{error}");
    assert!(error.contains("the keyboard caught fire"), "{error}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_in_a_request_task_ends_the_ui_with_an_error() {
    let server = Server::start().await;
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.fault = Some(|effect| {
            if matches!(effect, Effect::Create { .. }) {
                panic!("the request fell over");
            }
        });
    })
    .await;
    ui.wait_for(&[NO_SESSION]).await;

    ui.say("hello");
    let error = ui.ended().await.expect_err("the UI ended without an error");
    let error = format!("{error:#}");
    assert!(error.contains("panicked"), "{error}");
    assert!(error.contains("the request fell over"), "{error}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn input_during_the_closing_animation_is_dropped() {
    let server = Server::start().await;
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.idle_after = Some(Duration::from_secs(1));
    })
    .await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", IDLE]).await;
    ui.clock.advance(Duration::from_secs(2));
    ui.wait("the screensaver", |rows| !has(rows, "echo: hello"))
        .await;

    // The first key ends the screensaver. The clock stands still, so the
    // closing animation is still on screen when the rest arrives: typed at
    // a UI that cannot be seen.
    ui.key(KeyCode::Char('x'));
    ui.type_text("rm");
    ui.event(Ok(Event::Paste("pasted".into())));
    ui.key(KeyCode::Enter);
    ui.taken_all().await;

    let rows = ui
        .advance_until(|rows| has(rows, "echo: hello") && has(rows, "1/1 sessions"))
        .await;
    assert!(
        rows[rows.len() - 1].starts_with(" › ask anything"),
        "{rows:#?}"
    );
    assert_eq!(count(&rows, "▌"), 1, "something was sent: {rows:#?}");

    // Once the transcript is back, input counts again.
    ui.key(KeyCode::Char('z'));
    ui.wait("the typed letter", |rows| {
        !rows[rows.len() - 1].starts_with(" › ask anything")
    })
    .await;
    assert_eq!(ui.rows()[ROWS as usize - 1], " › z");

    ui.key(KeyCode::Backspace);
    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_request_comes_back_with_the_effect_that_failed() {
    let server = Server::start().await;
    let options = Options {
        cwd: server.cwd().to_owned(),
        backend: "fake".into(),
        idle_after: None,
        no_color: true,
        caps: crate::tui::glyphs::Caps::default(),
        bell: false,
        variant: crate::tui::theme::Variant::Dark,
        look: Default::default(),
        dev: None,
        session: None,
        tools: Default::default(),
        keymap: Default::default(),
        reconnect: None,
        os: None,
        fault: None,
    };
    let (outcomes, mut answered) = mpsc::unbounded_channel();
    let mut requests = Requests::new(connect().await, &options, outcomes);

    let nowhere = || "no-such-session".to_owned();
    let effects = [
        Effect::Send {
            session_id: nowhere(),
            text: "hello".into(),
            mentions: Vec::new(),
        },
        Effect::Subscribe {
            session_id: nowhere(),
            from_seq: 7,
        },
        Effect::Interrupt {
            session_id: nowhere(),
        },
        Effect::Approve {
            session_id: nowhere(),
            approval_id: "a1".into(),
            approved: true,
        },
        Effect::Close {
            session_id: nowhere(),
        },
    ];
    // One at a time: each answer is the one to the effect just started.
    for effect in effects {
        requests.start(effect.clone());
        let outcome = timeout(WAIT, answered.recv())
            .await
            .expect("timed out waiting for the request to fail")
            .unwrap();
        let Outcome::Action(Action::RequestFailed {
            effect: failed,
            message,
        }) = outcome
        else {
            panic!("{effect:?} did not fail");
        };
        assert_eq!(failed, effect, "{message}");
        assert!(message.starts_with("could not "), "{message}");
    }
    drop(requests);
    server.stop().await;
}

/// A server that only keeps the record: it lists the sessions `a` and `b`
/// (idle, in `cwd`), agrees to every subscribe and unsubscribe, and reports
/// each request, as `method` or `method session-id`, in the order it arrived.
fn recording_server(cwd: &Path) -> (mpsc::UnboundedReceiver<String>, JoinHandle<()>) {
    let listener = transport::bind().unwrap();
    let (record, recorded) = mpsc::unbounded_channel();
    let session = |id: &str, created_at_ms| SessionInfo {
        id: id.into(),
        backend: "fake".into(),
        cwd: cwd.to_owned(),
        state: SessionState::Idle,
        created_at_ms,
        last_seq: 0,
        queued: 0,
        pending_approvals: 0,
        model: None,
        mode: None,
        labels: Default::default(),
        suspended: false,
        resumable: false,
        creator: Default::default(),
        mode_origin: Default::default(),
    };
    let sessions = vec![session("a", 2), session("b", 1)];
    let task = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = MessageReader::new(read);
        while let Ok(Some(Message::Request(request))) = reader.next().await {
            let result = match request.method.as_str() {
                method::HELLO => serde_json::to_value(HelloResult {
                    protocol_version: PROTOCOL_VERSION,
                    server_version: env!("CARGO_PKG_VERSION").into(),
                    client_id: 1,
                    capabilities: vec![capability::UNSUBSCRIBE.into()],
                }),
                method::SESSION_LIST => serde_json::to_value(SessionListResult {
                    sessions: sessions.clone(),
                }),
                method::SESSION_SUBSCRIBE => serde_json::to_value(SessionSubscribeResult {
                    last_seq: 0,
                    live: Vec::new(),
                }),
                method::SESSION_UNSUBSCRIBE => serde_json::to_value(Empty {}),
                _ => Ok(serde_json::Value::Null),
            };
            let response = match (request.method.as_str(), result) {
                (method::HELLO | method::SESSION_LIST, Ok(result))
                | (method::SESSION_SUBSCRIBE | method::SESSION_UNSUBSCRIBE, Ok(result)) => {
                    Response::ok(request.id, result)
                }
                _ => Response::err(
                    request.id,
                    RpcError::new(code::METHOD_NOT_FOUND, "not in this test"),
                ),
            };
            let line = match request.params.get("session_id").and_then(|id| id.as_str()) {
                Some(id) => format!("{} {id}", request.method),
                None => request.method.clone(),
            };
            let _ = record.send(line);
            if write_message(&mut write, &Message::Response(response))
                .await
                .is_err()
            {
                return;
            }
        }
    });
    (recorded, task)
}

/// Switching from a session to another and back asks the server to stop
/// following the first before asking to follow it again. The other way
/// round the server would end the subscription just made, and the transcript
/// would stop without a word.
///
/// The tasks that await the answers to the unsubscribes are held up here,
/// each for a moment before it first runs: the order on the wire must be
/// the order the requests were started in, whatever those tasks do. (The
/// sleep only gives a runtime that orders requests by its tasks the time to
/// get it wrong; nothing waits for it to pass.)
#[tokio::test(flavor = "multi_thread")]
async fn switching_there_and_back_reaches_the_server_in_the_order_asked() {
    const ROUNDS: usize = 8;
    let home = TempHome::new();
    let (mut recorded, server) = recording_server(home.path());
    let mut ui = Ui::open_with(home.path(), |options| {
        options.fault = Some(|effect| {
            if matches!(effect, Effect::Unsubscribe { .. }) {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    })
    .await;
    ui.wait_for(&["1/2 sessions"]).await;

    // All at once, so that requests are started while earlier ones are
    // still on their way: to `b` and back to `a`, again and again.
    for _ in 0..ROUNDS {
        ui.ctrl('s');
        ui.key(KeyCode::Down);
        ui.key(KeyCode::Enter);
        ui.ctrl('s');
        ui.key(KeyCode::Up);
        ui.key(KeyCode::Enter);
    }
    ui.taken_all().await;

    let mut expected = vec!["session.subscribe a".to_owned()];
    for _ in 0..ROUNDS {
        expected.extend(
            [
                "session.unsubscribe a",
                "session.subscribe b",
                "session.unsubscribe b",
                "session.subscribe a",
            ]
            .map(str::to_owned),
        );
    }
    let mut arrived = Vec::new();
    while arrived.len() < expected.len() {
        let line = timeout(WAIT, recorded.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out after {arrived:#?}"))
            .expect("the server has gone");
        if line.starts_with("session.subscribe") || line.starts_with("session.unsubscribe") {
            arrived.push(line);
        }
    }
    assert_eq!(arrived, expected);

    ui.quit().await;
    server.abort();
}

/// A close that succeeds is not reported as a failed close when the session
/// list fetched after it fails: what failed is the list.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_list_after_a_close_is_reported_as_a_failed_list() {
    let home = TempHome::new();
    let listener = transport::bind().unwrap();
    // Answers hello and session.close, and fails session.list.
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = MessageReader::new(read);
        while let Ok(Some(Message::Request(request))) = reader.next().await {
            let response = match request.method.as_str() {
                method::HELLO => Response::ok(
                    request.id,
                    serde_json::to_value(HelloResult {
                        protocol_version: PROTOCOL_VERSION,
                        server_version: env!("CARGO_PKG_VERSION").into(),
                        client_id: 1,
                        capabilities: vec![],
                    })
                    .unwrap(),
                ),
                method::SESSION_CLOSE => {
                    Response::ok(request.id, serde_json::to_value(Empty {}).unwrap())
                }
                _ => Response::err(request.id, RpcError::new(code::INTERNAL_ERROR, "no list")),
            };
            if write_message(&mut write, &Message::Response(response))
                .await
                .is_err()
            {
                return;
            }
        }
    });
    let options = Options {
        cwd: home.path().to_owned(),
        backend: "fake".into(),
        idle_after: None,
        no_color: true,
        caps: crate::tui::glyphs::Caps::default(),
        bell: false,
        variant: crate::tui::theme::Variant::Dark,
        look: Default::default(),
        dev: None,
        session: None,
        tools: Default::default(),
        keymap: Default::default(),
        reconnect: None,
        os: None,
        fault: None,
    };
    let (outcomes, mut answered) = mpsc::unbounded_channel();
    let mut requests = Requests::new(connect().await, &options, outcomes);

    requests.start(Effect::Close {
        session_id: "s1".into(),
    });
    let outcome = timeout(WAIT, answered.recv())
        .await
        .expect("timed out waiting for the answer")
        .unwrap();
    let Outcome::Action(Action::RequestFailed { effect, message }) = outcome else {
        panic!("the failed list was not reported");
    };
    assert_eq!(effect, Effect::RefreshSessions, "{message}");
    assert!(
        message.starts_with("could not list the sessions"),
        "{message}"
    );
    drop(requests);
    server.abort();
}

/// A plugin host with one command, `hello`, which notices `hello <args>` in
/// its session, and a status segment naming the session's state.
struct HelloHost {
    actions: Mutex<Option<Arc<dyn SessionActions>>>,
    changes: watch::Sender<u64>,
}

impl HelloHost {
    fn shared() -> Arc<dyn PluginHost> {
        Arc::new(HelloHost {
            actions: Mutex::new(None),
            changes: watch::channel(0).0,
        })
    }
}

struct PassThrough;

#[async_trait::async_trait]
impl Interceptor for PassThrough {
    async fn intercept(&self, _: &str, event: AgentEvent, _: &mut AfterRecord) -> Vec<AgentEvent> {
        vec![event]
    }
}

#[async_trait::async_trait]
impl PluginHost for HelloHost {
    async fn start(&self, actions: Arc<dyn SessionActions>) {
        *self.actions.lock().unwrap() = Some(actions);
    }
    async fn stop(&self) {}
    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(PassThrough)
    }
    fn commands(&self) -> Vec<CommandInfo> {
        vec![CommandInfo {
            name: "hello".into(),
            description: "Greets".into(),
            plugin: "stub".into(),
            args: vec![],
        }]
    }
    async fn run_command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        _client: Option<u64>,
    ) -> Result<(), PluginError> {
        let CommandArgs::Text(args) = args else {
            return Err(PluginError::Failed("text only".into()));
        };
        if name != "hello" {
            return Err(PluginError::UnknownCommand(name.into()));
        }
        let actions = self.actions.lock().unwrap().clone().unwrap();
        actions
            .notice(session_id, NoticeLevel::Info, format!("hello {args}"))
            .map_err(|e| PluginError::Failed(e.to_string()))
    }
    fn tools(&self) -> Vec<ToolInfo> {
        Vec::new()
    }
    async fn call_tool(&self, _: Option<&str>, name: &str, _: serde_json::Value) -> ToolCallResult {
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }
    async fn status(&self, cx: &StatusCx) -> Vec<StatusSegment> {
        let state = serde_json::to_value(cx.state).unwrap();
        vec![StatusSegment {
            plugin: "stub".into(),
            text: format!("seg-{}", state.as_str().unwrap()),
        }]
    }
    fn list(&self) -> Vec<PluginInfo> {
        Vec::new()
    }
    async fn reload(&self, _: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        Ok(Vec::new())
    }
    async fn set_enabled(&self, name: &str, _: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.into()))
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_command_runs_and_completes() {
    let server = Server::start_with(Some(HelloHost::shared())).await;
    // The default keys (and Ctrl+D, which `quit` presses): a short help,
    // with room for the commands.
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.keymap = crate::tui::keys::Keymap::from_toml("[keys]\n\"ctrl+d\" = \"quit\"\n").0;
    })
    .await;
    ui.say("hi");
    ui.wait_for(&["echo: hi", IDLE]).await;

    ui.command("hello", "you").await;
    // Its status segment is not drawn: H7 has no status line of its own (a
    // plugin shows segments with a `status` live value).
    let rows = ui.wait_for(&["hello you", IDLE]).await;
    assert!(!has(&rows, "seg-idle"), "{rows:#?}");

    // Tab completes, and /help lists the command the server gave.
    ui.type_text("/hel");
    ui.key(KeyCode::Tab);
    ui.wait_for(&["› /hello"]).await;
    ui.key(KeyCode::Esc);
    // Taller than the default: the server's built-in /model and /permissions come first.
    ui.resize(COLUMNS, 40);
    ui.say("/help");
    ui.wait_for(&["Commands", "/model", "/permissions", "/hello", "Greets"])
        .await;
    ui.key(KeyCode::Esc);

    // A name H7 does not know is text: it reaches the agent as typed.
    ui.say("/nope");
    ui.wait_for(&["echo: /nope"]).await;

    ui.quit().await;
    server.stop().await;
}

/// A plugin host with `/review` (three arguments, completing to "quickly"),
/// a Ctrl+R binding for it and one plugin, `g`, that waits for its `exec git`
/// to be approved. Calls that matter are recorded.
struct ReviewHost {
    record: Arc<Mutex<Vec<String>>>,
    changes: watch::Sender<u64>,
}

fn git_permissions() -> PermissionSet {
    PermissionSet {
        exec: vec!["git".into()],
        ..PermissionSet::default()
    }
}

#[async_trait::async_trait]
impl PluginHost for ReviewHost {
    async fn start(&self, _: Arc<dyn SessionActions>) {}
    async fn stop(&self) {}
    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(PassThrough)
    }
    fn commands(&self) -> Vec<CommandInfo> {
        let arg = |name: &str, kind| ArgSpec {
            name: name.into(),
            kind,
            description: String::new(),
            values: Vec::new(),
            optional: true,
        };
        vec![CommandInfo {
            name: "review".into(),
            description: "Reviews".into(),
            plugin: "r".into(),
            args: vec![
                arg("file", ArgKind::Path),
                arg("scope", ArgKind::String),
                arg("note", ArgKind::Rest),
            ],
        }]
    }
    async fn run_command(
        &self,
        _: &str,
        name: &str,
        args: CommandArgs,
        _: Option<u64>,
    ) -> Result<(), PluginError> {
        let args = match args {
            CommandArgs::Text(text) => text,
            CommandArgs::Declared(map) => map
                .values()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        };
        self.record
            .lock()
            .unwrap()
            .push(format!("run_command {name} \"{args}\""));
        Ok(())
    }
    fn keys(&self) -> Vec<KeyBinding> {
        vec![KeyBinding {
            key: "ctrl+g".into(),
            command: "review".into(),
            args: "README.md bugs".into(),
            plugin: "r".into(),
        }]
    }
    async fn complete(&self, _: &str, _: &str, _: &str, _: &str) -> Vec<String> {
        vec!["quickly".into()]
    }
    fn tools(&self) -> Vec<ToolInfo> {
        Vec::new()
    }
    async fn call_tool(&self, _: Option<&str>, name: &str, _: serde_json::Value) -> ToolCallResult {
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }
    async fn status(&self, _: &StatusCx) -> Vec<StatusSegment> {
        Vec::new()
    }
    fn list(&self) -> Vec<PluginInfo> {
        vec![PluginInfo {
            name: "g".into(),
            state: PluginState::NeedsApproval,
            detail: None,
            commands: Vec::new(),
            tools: Vec::new(),
            status: false,
            permissions: Some(git_permissions()),
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        }]
    }
    async fn reload(&self, _: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        Ok(self.list())
    }
    async fn set_enabled(&self, name: &str, _: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.into()))
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
    async fn approve(
        &self,
        name: &str,
        permissions: &PermissionSet,
        approved: bool,
    ) -> Result<PluginInfo, PluginError> {
        assert_eq!(permissions, &git_permissions());
        self.record
            .lock()
            .unwrap()
            .push(format!("approve {name} {approved}"));
        let mut info = self.list().remove(0);
        info.state = PluginState::Loaded;
        Ok(info)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn completion_key_bindings_and_plugin_approval_work_against_a_server() {
    let record = Arc::new(Mutex::new(Vec::new()));
    let host: Arc<dyn PluginHost> = Arc::new(ReviewHost {
        record: record.clone(),
        changes: watch::channel(0).0,
    });
    let server = Server::start_with(Some(host)).await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hi");
    ui.wait_for(&["echo: hi", IDLE]).await;

    // The plugin bar asks about `g`.
    ui.wait_for(&["Allow plugin g these permissions?"]).await;

    // Tab completes the last argument through the server.
    ui.type_text("/review src/ tests q");
    ui.key(KeyCode::Tab);
    ui.wait_for(&["› /review src/ tests quickly"]).await;
    ui.key(KeyCode::Esc);

    // The binding runs its command.
    ui.ctrl('g');
    // A path argument is made absolute by the server.
    wait_record(&record, "README.md bugs\"").await;

    // An `a` typed right after the bar appeared goes to the input.
    ui.key(KeyCode::Char('a'));
    ui.taken_all().await;
    ui.wait_for(&["› a"]).await;
    assert!(
        !record
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.starts_with("approve"))
    );
    ui.key(KeyCode::Backspace);
    ui.clock.advance(Duration::from_secs(2));
    // `a` then approves the plugin.
    ui.key(KeyCode::Char('a'));
    wait_record(&record, "approve g true").await;

    ui.quit().await;
    server.stop().await;
}

async fn wait_record(record: &Arc<Mutex<Vec<String>>>, wanted: &str) {
    let found = async {
        loop {
            if record.lock().unwrap().iter().any(|r| r.ends_with(wanted)) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    if timeout(WAIT, found).await.is_err() {
        panic!("never recorded {wanted:?}: {:?}", record.lock().unwrap());
    }
}

/// A plugin host that shows panels through the server's UI hub and records
/// the events its panels receive.
struct PanelHost {
    actions: Mutex<Option<Arc<dyn SessionActions>>>,
    changes: watch::Sender<u64>,
    seen: Mutex<Vec<(Origin, UiEvent)>>,
}

impl PanelHost {
    fn new() -> Arc<PanelHost> {
        Arc::new(PanelHost {
            actions: Mutex::new(None),
            changes: watch::channel(0).0,
            seen: Mutex::new(Vec::new()),
        })
    }

    /// The server's hub, once it has started the host.
    async fn hub(&self) -> UiHub {
        timeout(WAIT, async {
            loop {
                let hub = self
                    .actions
                    .lock()
                    .unwrap()
                    .clone()
                    .and_then(|actions| actions.ui());
                match hub {
                    Some(hub) => return hub,
                    None => tokio::task::yield_now().await,
                }
            }
        })
        .await
        .expect("the server did not start the host")
    }

    fn seen(&self) -> Vec<(Origin, UiEvent)> {
        self.seen.lock().unwrap().clone()
    }
}

fn list_items(items: &[(&str, &str)]) -> Vec<ListItem> {
    items
        .iter()
        .map(|(id, text)| ListItem {
            id: (*id).into(),
            text: vec![Span::plain(*text)],
            hint: Vec::new(),
        })
        .collect()
}

fn stub_panel(region: Region, local: &str, client: Option<u64>, widget: Widget) -> PanelSpec {
    PanelSpec {
        id: panel_id("stub", local, client),
        plugin: "stub".into(),
        region,
        title: if region == Region::Overlay {
            "Pick".into()
        } else {
            "Things".into()
        },
        order: 0,
        width: None,
        height: None,
        session: None,
        client,
        events: vec![UiEventKind::Submit, UiEventKind::Cancel],
        widget,
    }
}

#[async_trait::async_trait]
impl PluginHost for PanelHost {
    async fn start(&self, actions: Arc<dyn SessionActions>) {
        *self.actions.lock().unwrap() = Some(actions);
    }
    async fn stop(&self) {}
    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(PassThrough)
    }
    fn commands(&self) -> Vec<CommandInfo> {
        vec![CommandInfo {
            name: "pick".into(),
            description: "Picks".into(),
            plugin: "stub".into(),
            args: vec![],
        }]
    }
    async fn run_command(
        &self,
        _: &str,
        name: &str,
        _: CommandArgs,
        client: Option<u64>,
    ) -> Result<(), PluginError> {
        if name != "pick" {
            return Err(PluginError::UnknownCommand(name.into()));
        }
        let hub = self.hub().await;
        hub.upsert(stub_panel(
            Region::Overlay,
            "pick",
            client,
            Widget::Picker {
                placeholder: "search".into(),
                items: list_items(&[("a", "alpha"), ("b", "beta")]),
                text: None,
            },
        ))
        .map_err(|e| PluginError::Failed(e.to_string()))
    }
    fn tools(&self) -> Vec<ToolInfo> {
        Vec::new()
    }
    async fn call_tool(&self, _: Option<&str>, name: &str, _: serde_json::Value) -> ToolCallResult {
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }
    async fn status(&self, _: &StatusCx) -> Vec<StatusSegment> {
        Vec::new()
    }
    fn list(&self) -> Vec<PluginInfo> {
        Vec::new()
    }
    async fn reload(&self, _: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        Ok(Vec::new())
    }
    async fn set_enabled(&self, name: &str, _: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.into()))
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
    async fn ui_event(
        &self,
        origin: &Origin,
        _: &PanelSpec,
        event: UiEvent,
    ) -> Result<(), PluginError> {
        self.seen
            .lock()
            .unwrap()
            .push((origin.clone(), event.clone()));
        let item = match &event {
            UiEvent::Submit {
                item: Some(item), ..
            }
            | UiEvent::Select { item } => item.clone(),
            _ => String::new(),
        };
        self.hub().await.toast(
            origin.client,
            Toast {
                plugin: "stub".into(),
                text: format!("got {item}"),
                level: NoticeLevel::Info,
                timeout_ms: 5_000,
            },
        );
        Ok(())
    }
}

/// The colour `needle`'s first cell is drawn in, if it is on screen.
fn colour_of(ui: &Ui, needle: &str) -> Option<Color> {
    let screen = ui.screen.lock().unwrap();
    let buffer = screen.buffer();
    for y in 0..buffer.area.height {
        let row: String = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        if let Some(at) = row.find(needle) {
            let x = u16::try_from(row[..at].chars().count()).ok()?;
            return Some(buffer[(x, y)].fg);
        }
    }
    None
}

/// Waits until `needle` is drawn in a colour `wanted` accepts.
async fn wait_colour(ui: &Ui, needle: &str, wanted: impl Fn(Color) -> bool) -> Color {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(colour) = colour_of(ui, needle).filter(|c| wanted(*c)) {
            return colour;
        }
        assert!(
            Instant::now() < deadline,
            "{needle} never took the colour asked for"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_s_theme_preview_recolours_the_window_until_it_ends() {
    let host = PanelHost::new();
    let server = Server::start_with(Some(host.clone())).await;
    let hub = host.hub().await;
    let themes = tempfile::tempdir().unwrap();
    std::fs::write(
        themes.path().join("loud.toml"),
        "fg.text = \"#ff0000\"\nfg.muted = \"#ff0000\"\nfg.dim = \"#ff0000\"\n",
    )
    .unwrap();
    hub.upsert(stub_panel(
        Region::Sidebar,
        "s",
        None,
        Widget::List {
            items: list_items(&[("a", "alpha")]),
            empty: String::new(),
        },
    ))
    .unwrap();
    let dir = themes.path().to_owned();
    let mut ui = Ui::open_with(server.cwd(), move |options| {
        options.no_color = false;
        options.look.themes = dir;
    })
    .await;
    ui.resize(100, 30);
    ui.wait_for(&["stub · Things"]).await;
    let before = wait_colour(&ui, "Things", |_| true).await;

    hub.preview_theme(None, Some("loud".into()));
    let loud = wait_colour(&ui, "Things", |c| c != before).await;
    hub.preview_theme(None, Some("missing".into()));
    ui.wait_for(&["no theme missing"]).await;
    assert_eq!(
        colour_of(&ui, "Things"),
        Some(loud),
        "a theme that does not load changes nothing"
    );
    hub.preview_theme(None, None);
    wait_colour(&ui, "Things", |c| c == before).await;
    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_panels_reach_the_screen_and_choices_reach_the_plugin() {
    let host = PanelHost::new();
    let server = Server::start_with(Some(host.clone())).await;
    let hub = host.hub().await;
    let things = |items: &[(&str, &str)]| Widget::List {
        items: list_items(items),
        empty: String::new(),
    };
    hub.upsert(stub_panel(
        Region::Sidebar,
        "s",
        None,
        things(&[("a", "alpha"), ("b", "beta")]),
    ))
    .unwrap();

    let mut ui = Ui::open(server.cwd()).await;
    ui.resize(100, 30);
    ui.wait_for(&["stub · Things", "alpha"]).await;

    hub.update_widget(
        "stub/s",
        things(&[("a", "alpha"), ("b", "beta"), ("c", "gamma")]),
    )
    .unwrap();
    ui.wait_for(&["gamma"]).await;

    ui.key(KeyCode::F(2));
    ui.key(KeyCode::Down);
    ui.key(KeyCode::Enter);
    ui.wait_for(&["stub · got b"]).await;
    assert!(
        host.seen().iter().any(|(_, e)| *e
            == UiEvent::Submit {
                item: Some("b".into()),
                text: None,
            }),
        "{:?}",
        host.seen()
    );

    hub.remove_plugin("stub");
    ui.wait("the panel gone", |rows| !has(rows, "Things")).await;

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_overlay_from_a_command_is_modal_on_its_window() {
    let host = PanelHost::new();
    let server = Server::start_with(Some(host.clone())).await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hi");
    ui.wait_for(&["echo: hi", IDLE]).await;

    ui.command("pick", "").await;
    ui.wait_for(&["stub · Pick", "alpha", "beta"]).await;
    ui.type_text("be");
    ui.wait("the list filtered", |rows| {
        has(rows, "beta") && !has(rows, "alpha")
    })
    .await;
    ui.key(KeyCode::Enter);
    // The server closes the overlay before it hands the choice to the
    // plugin, so the screen can show it closed before the plugin has seen
    // anything. The plugin's toast says that it has.
    ui.wait("the overlay closed and the plugin's answer", |rows| {
        !has(rows, "stub · Pick") && has(rows, "got b")
    })
    .await;

    let seen = host.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(
        seen[0].1,
        UiEvent::Submit {
            item: Some("b".into()),
            text: None,
        }
    );
    assert!(seen[0].0.client.is_some(), "{seen:?}");

    ui.quit().await;
    server.stop().await;
}

#[test]
fn the_ui_ticks_fast_only_while_working() {
    use super::app::App;
    let mut app = App::new(PathBuf::from("/w"), Vec::new(), None, Instant::now());
    assert_eq!(super::tick_interval(&app), Duration::from_millis(250));
    app.update(super::app::Action::Sessions(vec![
        h7_protocol::methods::SessionInfo {
            id: "s1".into(),
            backend: "claude".into(),
            cwd: PathBuf::from("/w"),
            state: h7_protocol::event::SessionState::Running,
            created_at_ms: 1,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: None,
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        },
    ]));
    assert_eq!(super::tick_interval(&app), super::TICK_FAST);
    assert!(super::TICK_FAST <= Duration::from_millis(100));
    app.set_caps(super::glyphs::Caps {
        reduced_motion: true,
        ..Default::default()
    });
    assert_eq!(super::tick_interval(&app), Duration::from_millis(250));
    app.update(super::app::Action::State {
        session_id: "s1".into(),
        state: h7_protocol::event::SessionState::Idle,
    });
    app.set_caps(Default::default());
    assert_eq!(super::tick_interval(&app), Duration::from_millis(250));
}

#[test]
fn the_bell_rings_for_turn_ends_and_approvals_while_unfocused() {
    use h7_protocol::event::{AgentEvent, ToolKind};
    let done = super::app::Action::Event {
        session_id: "s1".into(),
        seq: 1,
        event: AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: None,
        },
    };
    let ask = super::app::Action::Event {
        session_id: "s1".into(),
        seq: 2,
        event: AgentEvent::ApprovalRequested {
            id: "a".into(),
            tool: "t".into(),
            kind: ToolKind::Other,
            input: serde_json::json!({}),
        },
    };
    let text = super::app::Action::Event {
        session_id: "s1".into(),
        seq: 3,
        event: AgentEvent::AssistantText {
            text: "x".into(),
            partial: false,
        },
    };
    assert!(super::rings(true, false, true, &done));
    assert!(super::rings(true, false, true, &ask));
    assert!(!super::rings(true, false, true, &text));
    assert!(!super::rings(true, true, true, &done), "focused");
    assert!(!super::rings(false, false, true, &done), "bell off");
    assert!(!super::rings(true, false, false, &done), "replayed");
}

#[tokio::test(start_paused = true)]
async fn the_ticker_runs_fast_while_working_and_slow_when_idle() {
    use super::app::{Action, App};
    use h7_protocol::event::SessionState;
    let session = |state| h7_protocol::methods::SessionInfo {
        id: "s1".into(),
        backend: "claude".into(),
        cwd: PathBuf::from("/w"),
        state,
        created_at_ms: 1,
        last_seq: 0,
        queued: 0,
        pending_approvals: 0,
        model: None,
        mode: None,
        labels: Default::default(),
        suspended: false,
        resumable: false,
        creator: Default::default(),
        mode_origin: Default::default(),
    };
    let mut app = App::new(PathBuf::from("/w"), Vec::new(), None, Instant::now());
    app.update(Action::Sessions(vec![session(SessionState::Idle)]));
    let mut ticker = super::Ticker::new(super::tick_interval(&app));
    // The gap between two ticks, after the one a new timer fires at once.
    async fn gap(ticker: &mut super::Ticker) -> Duration {
        ticker.tick().await;
        let from = tokio::time::Instant::now();
        ticker.tick().await;
        from.elapsed()
    }
    assert_eq!(gap(&mut ticker).await, Duration::from_millis(250), "idle");
    app.update(Action::State {
        session_id: "s1".into(),
        state: SessionState::Running,
    });
    assert!(ticker.retune(super::tick_interval(&app)));
    let fast = gap(&mut ticker).await;
    assert!(
        fast >= Duration::from_millis(90) && fast < Duration::from_millis(240),
        "working: {fast:?}"
    );
    app.update(Action::State {
        session_id: "s1".into(),
        state: SessionState::Idle,
    });
    assert!(ticker.retune(super::tick_interval(&app)));
    assert!(
        gap(&mut ticker).await >= Duration::from_millis(240),
        "idle again"
    );
    assert!(
        !ticker.retune(super::tick_interval(&app)),
        "no change, no new timer"
    );
}

/// An app that has been idle for five minutes, in its screensaver mode,
/// drawn once by `draw_screensaver` on a `columns` x `rows` terminal in
/// `theme`.
fn screensaver_screen(
    caps: super::glyphs::Caps,
    columns: u16,
    rows: u16,
    theme: &Theme,
) -> (Vec<String>, ratatui::buffer::Buffer) {
    let t0 = Instant::now();
    let mut app = App::new(
        PathBuf::from("/work/project"),
        Vec::new(),
        Some(Duration::from_secs(300)),
        t0,
    );
    app.set_caps(caps);
    let now = t0 + Duration::from_secs(300);
    app.update(Action::Tick(now));
    assert_eq!(app.mode(), &Mode::Screensaver);

    let grain = if caps.ascii {
        screensaver::Grain::Ascii
    } else {
        screensaver::Grain::Braille
    };
    let mut animation = Animation::new(grain);
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(columns, rows)).unwrap();
    terminal
        .draw(|frame| {
            draw_screensaver(
                frame,
                &mut animation,
                &SaverFrame {
                    running: Duration::from_secs(6),
                    exit: None,
                    caps,
                    theme,
                    census: screensaver::Census {
                        sessions: 2,
                        running: 1,
                        waiting: 0,
                    },
                },
            );
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let text = (0..rows)
        .map(|y| {
            (0..columns)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    (text, buffer)
}

#[test]
fn the_screensaver_draws_braille_in_the_accent_with_one_caption_in_the_middle() {
    use super::theme::{ColorDepth, Palette, Variant};
    let mut palette = Palette::ember();
    palette.dark.accent = Some([200, 100, 50]);
    let theme = Theme::build(&palette, 12.0, Variant::Dark, false, ColorDepth::TrueColor);
    let (rows, buffer) = screensaver_screen(Default::default(), 213, 60, &theme);
    assert!(
        rows[30].contains("h7 \u{b7} 2 sessions \u{b7} 1 running \u{b7} any key"),
        "{rows:#?}"
    );
    // Centred: as many columns free on either side, give or take one.
    let start = rows[30].find("h7").unwrap();
    let text = "h7 · 2 sessions · 1 running · any key";
    let left = rows[30][..start].chars().count();
    let right = 213 - left - text.chars().count();
    assert!(left.abs_diff(right) <= 1, "{left} {right}");
    assert_eq!(rows.iter().filter(|r| r.contains("any key")).count(), 1);
    assert!(
        rows.iter()
            .any(|r| r.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)))
    );
    // The dots are in the accent at reduced intensity, nothing else in colour.
    let dimmed = Color::Rgb(110, 55, 28);
    assert!(buffer.content().iter().any(|c| c.fg == dimmed));
    assert!(
        buffer
            .content()
            .iter()
            .all(|c| c.fg == dimmed || c.fg == Color::Reset)
    );
    assert!(buffer.content().iter().all(|c| c.bg == Color::Reset));

    // Sixteen colours: the plain accent, dimmed by the terminal.
    let sixteen = Theme::build(&palette, 12.0, Variant::Dark, false, ColorDepth::Ansi16);
    let accent = sixteen.fg(super::theme::Tone::Accent).fg.unwrap();
    let (_, buffer) = screensaver_screen(Default::default(), 80, 24, &sixteen);
    let dots: Vec<_> = buffer
        .content()
        .iter()
        .filter(|c| ('\u{2801}'..='\u{28ff}').contains(&c.symbol().chars().next().unwrap()))
        .collect();
    assert!(!dots.is_empty());
    assert!(
        dots.iter()
            .all(|c| c.fg == accent && c.modifier.contains(ratatui::style::Modifier::DIM))
    );

    let ascii = super::glyphs::Caps {
        ascii: true,
        ..Default::default()
    };
    let (rows, buffer) = screensaver_screen(ascii, 80, 24, &theme);
    assert!(
        rows.iter()
            .all(|r| r.chars().all(|c| (' '..='~').contains(&c)))
    );
    assert!(
        rows[12].contains("h7 - 2 sessions - 1 running - any key"),
        "{rows:#?}"
    );
    assert!(buffer.content().iter().all(|c| c.bg == Color::Reset));
    assert!(
        buffer
            .content()
            .iter()
            .all(|c| c.symbol().bytes().all(|b| (0x20..=0x7e).contains(&b)))
    );
}

/// A theme file change reaches the loop as `ThemeNews` (injected here; the
/// watcher and its debounce are tested on their own): the screen is drawn
/// again in the new colours at once, and a refused file says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_theme_change_is_drawn_at_once_and_a_bad_file_says_why() {
    use crate::tui::theme::Palette;
    use crate::tui::theme_file::ThemeNews;
    use ratatui::style::Color;

    let server = Server::start().await;
    let (news, updates) = watch::channel(ThemeNews {
        palette: Arc::new(Palette::ember()),
        warning: None,
        keys: crate::tui::keys::Keymap::classic(),
        keys_warning: None,
    });
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.no_color = false;
        options.look.updates = Some(updates);
    })
    .await;
    ui.wait_for(&[NO_SESSION]).await;

    let pinned = Color::Rgb(1, 2, 3);
    let painted = |ui: &Ui| {
        let screen = ui.screen.lock().unwrap();
        screen.buffer().content.iter().any(|cell| cell.fg == pinned)
    };
    assert!(!painted(&ui));

    let mut palette = Palette::ember();
    palette.dark.accent = Some([1, 2, 3]);
    news.send_replace(ThemeNews {
        palette: Arc::new(palette.clone()),
        warning: Some("mine.toml: `fg.user`: unknown token".into()),
        keys: crate::tui::keys::Keymap::classic(),
        keys_warning: None,
    });
    ui.wait_for(&["theme: mine.toml"]).await;
    let waiting = async {
        while !painted(&ui) {
            if ui.draws.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    timeout(WAIT, waiting)
        .await
        .expect("the accent of the new theme is drawn");
    ui.quit().await;
    server.stop().await;
}

/// A plugin host with input hooks: one `@` provider, `notes`, and a pre-send
/// hook that refuses any message with "secret" in it.
struct HookHost {
    changes: watch::Sender<u64>,
}

struct Hooks;

#[async_trait::async_trait]
impl h7_server::input::InputHooks for Hooks {
    fn mentions(&self) -> Vec<h7_protocol::input::MentionInfo> {
        vec![h7_protocol::input::MentionInfo {
            name: "notes".into(),
            description: "Notes".into(),
            plugin: "stub".into(),
        }]
    }

    async fn mention_complete(&self, _: &str, query: &str) -> Vec<h7_protocol::input::MentionItem> {
        ["alpha", "beta"]
            .iter()
            .filter(|v| v.starts_with(query))
            .map(|v| h7_protocol::input::MentionItem {
                provider: "notes".into(),
                value: (*v).into(),
                label: format!("{v} note"),
                detail: "a test note".into(),
            })
            .collect()
    }

    async fn complete_items(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Vec<h7_protocol::input::CompletionItem> {
        Vec::new()
    }

    async fn on_submit(&self, _: Option<&str>, text: String) -> h7_server::input::SubmitOutcome {
        if text.contains("secret") {
            h7_server::input::SubmitOutcome::Refused {
                plugin: "stub".into(),
                reason: "no secrets".into(),
            }
        } else {
            h7_server::input::SubmitOutcome::Keep(text)
        }
    }

    async fn expand(
        &self,
        _: &str,
        mentions: &[h7_protocol::input::MentionRef],
    ) -> Vec<(String, String)> {
        mentions
            .iter()
            .map(|m| ("stub".to_owned(), format!("about {}", m.value)))
            .collect()
    }
}

#[async_trait::async_trait]
impl PluginHost for HookHost {
    async fn start(&self, _: Arc<dyn SessionActions>) {}
    async fn stop(&self) {}
    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(PassThrough)
    }
    fn commands(&self) -> Vec<CommandInfo> {
        Vec::new()
    }
    async fn run_command(
        &self,
        _: &str,
        name: &str,
        _: CommandArgs,
        _: Option<u64>,
    ) -> Result<(), PluginError> {
        Err(PluginError::UnknownCommand(name.into()))
    }
    fn tools(&self) -> Vec<ToolInfo> {
        Vec::new()
    }
    async fn call_tool(&self, _: Option<&str>, name: &str, _: serde_json::Value) -> ToolCallResult {
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }
    fn list(&self) -> Vec<PluginInfo> {
        Vec::new()
    }
    async fn reload(&self, _: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        Ok(Vec::new())
    }
    async fn set_enabled(&self, name: &str, _: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.into()))
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
    async fn status(&self, _: &StatusCx) -> Vec<StatusSegment> {
        Vec::new()
    }
    fn input_hooks(&self) -> Option<Arc<dyn h7_server::input::InputHooks>> {
        Some(Arc::new(Hooks))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mentions_pop_up_and_a_refused_message_comes_back() {
    let host: Arc<dyn PluginHost> = Arc::new(HookHost {
        changes: watch::channel(0).0,
    });
    let server = Server::start_with(Some(host)).await;
    let mut ui = Ui::open_with(server.cwd(), |options| {
        options.keymap = crate::tui::keys::Keymap::from_toml("[keys]\n\"ctrl+d\" = \"quit\"\n").0;
    })
    .await;
    ui.say("hi");
    ui.wait_for(&["echo: hi", IDLE]).await;

    // The provider's items share the popup card, their provider at the right.
    ui.type_text("look at @al");
    ui.wait_for(&["Mentions", "› alpha note", "a test note", "notes"])
        .await;
    ui.key(KeyCode::Tab);
    ui.say("please");
    // The mention's context goes before the message.
    ui.wait_for(&["echo: about alpha", IDLE]).await;

    // Refused: nothing reaches the agent, the text is back and says why.
    ui.say("my secret");
    let rows = ui
        .wait_for(&["refused by stub: no secrets", "my secret"])
        .await;
    assert!(!has(&rows, "echo: my secret"), "{rows:#?}");
    for _ in 0.."my secret".len() {
        ui.key(KeyCode::Backspace);
    }

    ui.quit().await;
    server.stop().await;
}

/// A plugin host whose `/notify`, `/copy` and `/paste` ask the server for OS actions and
/// notice the answer.
struct OsHost {
    actions: Mutex<Option<Arc<dyn SessionActions>>>,
    changes: watch::Sender<u64>,
}

#[async_trait::async_trait]
impl PluginHost for OsHost {
    async fn start(&self, actions: Arc<dyn SessionActions>) {
        *self.actions.lock().unwrap() = Some(actions);
    }
    async fn stop(&self) {}
    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(PassThrough)
    }
    fn commands(&self) -> Vec<CommandInfo> {
        ["notify", "copy", "paste"]
            .map(|name| CommandInfo {
                name: name.into(),
                description: String::new(),
                plugin: "stub".into(),
                args: vec![],
            })
            .to_vec()
    }
    async fn run_command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        _client: Option<u64>,
    ) -> Result<(), PluginError> {
        let CommandArgs::Text(args) = args else {
            return Err(PluginError::Failed("text only".into()));
        };
        let op = match name {
            "notify" => OsOp::Notify {
                title: "stub".into(),
                body: args,
            },
            "copy" => OsOp::ClipboardSet { text: args },
            "paste" => OsOp::ClipboardGet,
            other => return Err(PluginError::UnknownCommand(other.into())),
        };
        let actions = self.actions.lock().unwrap().clone().unwrap();
        let r = actions.os("stub", op).await;
        let answer = r.text.or(r.reason).unwrap_or_else(|| "ok".into());
        actions
            .notice(session_id, NoticeLevel::Info, format!("{name}: {answer}"))
            .map_err(|e| PluginError::Failed(e.to_string()))
    }
    fn tools(&self) -> Vec<ToolInfo> {
        Vec::new()
    }
    async fn call_tool(&self, _: Option<&str>, name: &str, _: serde_json::Value) -> ToolCallResult {
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }
    async fn status(&self, _: &StatusCx) -> Vec<StatusSegment> {
        Vec::new()
    }
    fn list(&self) -> Vec<PluginInfo> {
        Vec::new()
    }
    async fn reload(&self, _: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        Ok(Vec::new())
    }
    async fn set_enabled(&self, name: &str, _: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.into()))
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_does_os_actions_for_plugins() {
    use crate::tui::os::{EscapeQueue, FirstSupported, OsSide};
    use h7_os::{FakeCall, FakeOs, Multiplexer, Notification, OsBackend, OsError, TerminalOs};

    let host: Arc<dyn PluginHost> = Arc::new(OsHost {
        actions: Mutex::new(None),
        changes: watch::channel(0).0,
    });
    let server = Server::start_with(Some(host)).await;
    let fake = Arc::new(FakeOs::new());
    fake.set_clipboard("from the user");
    let written = EscapeQueue::default(); // stands in for the terminal
    let terminal = EscapeQueue::default();
    let backend: Arc<dyn OsBackend> = Arc::new(FirstSupported(vec![
        fake.clone() as Arc<dyn OsBackend>,
        Arc::new(TerminalOs::new(terminal.clone(), Multiplexer::None)),
    ]));
    let side = OsSide::new(backend, terminal, Box::new(written.clone()));
    let mut ui = Ui::open_with(server.cwd(), move |o| o.os = Some(side)).await;
    ui.say("hi");
    ui.wait_for(&["echo: hi"]).await;

    ui.command("notify", "built").await;
    ui.wait_for(&["notify: ok"]).await;
    ui.command("paste", "").await;
    ui.wait_for(&["paste: from the user"]).await;
    assert_eq!(
        fake.calls()[0],
        FakeCall::Notify(Notification {
            title: "stub".into(),
            body: "built".into()
        })
    );

    // Native cannot: the terminal escape is queued and written between frames.
    fake.fail_with(Some(OsError::Unsupported("no clipboard tool".into())));
    ui.command("copy", "secret").await;
    ui.wait_for(&["copy: ok"]).await;
    let deadline = std::time::Instant::now() + WAIT;
    while written.0.lock().unwrap().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the escape never reached the terminal"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(written.take(), b"\x1b]52;c;c2VjcmV0\x07");

    ui.quit().await;
    server.stop().await;
}

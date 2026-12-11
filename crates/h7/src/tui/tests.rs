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

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use h7_client::ConnectOptions;
use h7_protocol::methods::ClientKind;
use h7_protocol::test_support::TempHome;
use h7_server::ServerConfig;
use ratatui::backend::{ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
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

/// A keyboard the test types on.
struct Scripted(mpsc::UnboundedReceiver<TermEvent>);

impl Stream for Scripted {
    type Item = TermEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<TermEvent>> {
        self.0.poll_recv(cx)
    }
}

/// A clock that stands still until the test moves it.
#[derive(Clone)]
struct ManualClock(Arc<Mutex<Instant>>);

impl ManualClock {
    fn new() -> Self {
        ManualClock(Arc::new(Mutex::new(Instant::now())))
    }

    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }

    fn hour(&self) -> f64 {
        12.0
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
        let home = TempHome::new();
        let task = tokio::spawn(h7_server::run(ServerConfig {
            enable_fake_backend: true,
            handle_signals: false,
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
    let connecting = async {
        loop {
            let options = ConnectOptions {
                autostart: false,
                kind: ClientKind::Cli,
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
    keyboard: mpsc::UnboundedSender<TermEvent>,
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
            session: None,
            aspect: 2.0,
        };
        adjust(&mut options);
        let client = connect().await;
        let screen = Arc::new(Mutex::new(TestBackend::new(COLUMNS, ROWS)));
        let (draws_tx, draws) = watch::channel(0);
        let backend = SharedBackend {
            screen: screen.clone(),
            draws: draws_tx,
        };
        let (keyboard, events) = mpsc::unbounded_channel();
        let clock = ManualClock::new();
        let drive_clock = clock.clone();
        let task = tokio::spawn(async move {
            let mut terminal = Terminal::new(backend).unwrap();
            drive(
                &mut terminal,
                client,
                Scripted(events),
                options,
                drive_clock,
            )
            .await
        });
        Ui {
            keyboard,
            screen,
            draws,
            clock,
            task,
        }
    }

    fn press(&self, code: KeyCode, modifiers: KeyModifiers) {
        let key = Event::Key(KeyEvent::new(code, modifiers));
        self.keyboard.send(key).expect("the UI has ended");
    }

    fn key(&self, code: KeyCode) {
        self.press(code, KeyModifiers::NONE);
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

    /// The rows of the screen, without trailing blanks.
    fn rows(&self) -> Vec<String> {
        let screen = self.screen.lock().unwrap();
        let buffer = screen.buffer();
        (0..ROWS)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < COLUMNS {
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

fn has(rows: &[String], needle: &str) -> bool {
    rows.iter().any(|row| row.contains(needle))
}

fn count(rows: &[String], needle: &str) -> usize {
    rows.iter().filter(|row| row.contains(needle)).count()
}

/// The rows of the transcript on a screen with a one-row input.
fn transcript(rows: &[String]) -> &[String] {
    &rows[..rows.len() - 2]
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_a_message_with_no_session_creates_one() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.wait_for(&["no session", view::EMPTY_HINT]).await;

    ui.say("hello");
    let rows = ui
        .wait_for(&["> hello", "echo: hello", "1/1 sessions", "idle"])
        .await;
    assert_eq!(count(&rows, "echo: hello"), 1, "{rows:#?}");
    // The message went with the session's creation, not a second time.
    assert_eq!(count(&rows, "> hello"), 1, "{rows:#?}");
    // The input is empty again.
    assert_eq!(rows[rows.len() - 2], "›", "{rows:#?}");

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_ui_attached_to_the_session_shows_the_same_transcript() {
    let server = Server::start().await;
    let mut first = Ui::open(server.cwd()).await;
    first.say("hello");
    first.wait_for(&["echo: hello", "idle"]).await;

    // It attaches to the most recent session of its working directory.
    let mut second = Ui::open(server.cwd()).await;
    let seen = second.wait_for(&["echo: hello", "idle"]).await;
    assert_eq!(transcript(&seen), transcript(&first.rows()), "{seen:#?}");

    // What one says, both show, once.
    second.say("again");
    let theirs = first.wait_for(&["echo: again", "idle"]).await;
    let ours = second.wait_for(&["echo: again", "idle"]).await;
    assert_eq!(transcript(&ours), transcript(&theirs));
    assert_eq!(count(&ours, "> again"), 1, "{ours:#?}");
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
            has(rows, "Enter switch") && count(rows, &cwd) == 2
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
    let rows = ui.wait_for(&["[y] allow", "shell", "echo hi"]).await;
    assert!(!has(&rows, "approved"), "{rows:#?}");

    ui.key(KeyCode::Char('y'));
    let rows = ui
        .wait("the approval's answer", |rows| {
            has(rows, "approved") && has(rows, "idle") && !has(rows, "[y] allow")
        })
        .await;
    // `y` answered the approval; it was not typed into the input.
    assert_eq!(rows[rows.len() - 2], "›", "{rows:#?}");

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switcher_lists_both_sessions_and_switching_repeats_nothing() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", "1/1 sessions", "idle"]).await;

    ui.ctrl('n');
    ui.wait("the new session", |rows| {
        has(rows, "/2 sessions") && has(rows, "session started") && !has(rows, "echo: hello")
    })
    .await;
    ui.say("second");
    let rows = ui.wait_for(&["echo: second", "idle"]).await;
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
    let rows = ui.wait_for(&["Sessions", "Enter switch"]).await;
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
            has(rows, "echo: hello") && !has(rows, "Enter switch")
        })
        .await;
    assert!(!has(&rows, "second"), "{rows:#?}");
    for line in ["session started", "> hello", "echo: hello"] {
        assert_eq!(count(&rows, line), 1, "{line}: {rows:#?}");
    }

    // And back: the transcript seen before is not replayed on top of itself.
    ui.ctrl('s');
    ui.wait_for(&["Enter switch"]).await;
    ui.key(to_new);
    ui.key(KeyCode::Enter);
    let rows = ui
        .wait("the second session", |rows| {
            has(rows, "echo: second") && !has(rows, "Enter switch")
        })
        .await;
    assert!(!has(&rows, "hello"), "{rows:#?}");
    for line in ["session started", "> second", "echo: second"] {
        assert_eq!(count(&rows, line), 1, "{line}: {rows:#?}");
    }

    // A message sent now is answered here: the session is followed again.
    ui.say("third");
    let rows = ui.wait_for(&["echo: third", "idle"]).await;
    assert_eq!(count(&rows, "> third"), 1, "{rows:#?}");

    ui.quit().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_server_is_shown_and_the_next_key_quits() {
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", "idle"]).await;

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
    ui.wait_for(&["echo: hello", "idle"]).await;

    // A second passes without input: the next tick finds the UI idle.
    ui.clock.advance(Duration::from_secs(2));
    let rows = ui
        .wait("the screensaver", |rows| !has(rows, "echo: hello"))
        .await;
    assert!(!has(&rows, "sessions"), "{rows:#?}");
    let drawn: usize = rows.iter().map(|row| row.trim().len()).sum();
    assert!(drawn > 100, "the screensaver drew little: {rows:#?}");

    // It is animated: the clock moves, the picture changes.
    ui.clock.advance(Duration::from_millis(400));
    ui.wait("another frame", |now| now != rows.as_slice()).await;

    // A key ends it. The closing animation takes 280 ms of the clock's
    // time, counted from when the loop saw the key, which the test cannot
    // see: the clock moves in steps until the transcript is back, well
    // within the second that would make the UI idle again.
    ui.key(KeyCode::Char('x'));
    let mut back = None;
    for _ in 0..15 {
        ui.clock.advance(Duration::from_millis(50));
        back = ui
            .wait_up_to(Duration::from_millis(200), |rows| {
                has(rows, "echo: hello") && has(rows, "1/1 sessions")
            })
            .await;
        if back.is_some() {
            break;
        }
    }
    let rows = back.unwrap_or_else(|| panic!("the transcript is not back: {:#?}", ui.rows()));
    // The key was consumed: it only ended the screensaver.
    assert_eq!(rows[rows.len() - 2], "›", "{rows:#?}");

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
    let server = Server::start().await;
    let mut ui = Ui::open(server.cwd()).await;
    ui.say("hello");
    ui.wait_for(&["echo: hello", "idle", "1↑"]).await;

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
    ui.wait("the typed letter", |rows| rows[rows.len() - 2] == "› z")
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
    ui.wait_for(&["no session"]).await;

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
    let rows = first.wait_for(&["echo: one", "1/1 sessions", "idle"]).await;
    // The status line starts `● <id>`, the id cut short if it is long.
    let shown = rows[rows.len() - 1].split_whitespace().nth(1).unwrap();
    let shown = shown.trim_end_matches('…').to_owned();
    first.ctrl('n');
    first
        .wait("the new session", |rows| {
            has(rows, "/2 sessions") && !has(rows, "echo: one")
        })
        .await;
    first.say("two");
    first.wait_for(&["echo: two", "idle"]).await;

    let client = connect().await;
    let listed: SessionListResult = timeout(WAIT, client.request(method::SESSION_LIST, Empty {}))
        .await
        .expect("timed out listing the sessions")
        .unwrap();
    let older: Vec<&SessionInfo> = listed
        .sessions
        .iter()
        .filter(|session| session.id.starts_with(&shown))
        .collect();
    assert_eq!(older.len(), 1, "{shown}: {listed:#?}");

    // The older session, by id, rather than the most recent one.
    let mut second = Ui::open_with(server.cwd(), |options| {
        options.session = Some(older[0].id.clone());
    })
    .await;
    let rows = second.wait_for(&["echo: one", "idle"]).await;
    assert!(!has(&rows, "echo: two"), "{rows:#?}");

    first.quit().await;
    second.quit().await;
    server.stop().await;
}

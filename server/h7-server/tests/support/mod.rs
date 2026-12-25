//! A real `h7-server` on a temp home with `fake-claude`, and a test client.

#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

pub mod chaos;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use h7_protocol::framing::encode;
use h7_protocol::{ServerMessage, transport};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf,
};

const WAIT: Duration = Duration::from_secs(10);

/// How long [`Client::connect`] waits for a starting server to listen: as
/// long as the real client does. A loaded Windows runner can take more
/// than [`WAIT`] to start a fresh home.
const CONNECT: Duration = Duration::from_secs(30);

pub struct Server {
    pub temp: tempfile::TempDir,
    pub home: PathBuf,
    pub endpoint: PathBuf,
    env: Vec<(String, String)>,
    child: Child,
}

impl Server {
    /// Starts a server on a fresh temp home whose `claude` is fake-claude.
    pub fn start() -> Server {
        Server::start_with(&[])
    }

    /// [`Server::start`] with extra environment variables for the server.
    pub fn start_with(env: &[(&str, &str)]) -> Server {
        Server::start_prepared(env, |_| {})
    }

    /// [`Server::start_with`] with `config` added to `config.toml` before
    /// the server starts, so it holds from the first request on.
    pub fn start_configured(config: &str, env: &[(&str, &str)]) -> Server {
        Server::start_full(config, env, |_| {})
    }

    /// [`Server::start_with`], once `prepare` has set up the home (put a
    /// plugin in `scripts/`, say).
    pub fn start_prepared(env: &[(&str, &str)], prepare: impl FnOnce(&Path)) -> Server {
        Server::start_full("", env, prepare)
    }

    /// [`Server::start_configured`] and [`Server::start_prepared`] at once.
    fn start_full(config: &str, env: &[(&str, &str)], prepare: impl FnOnce(&Path)) -> Server {
        let temp = tempfile::tempdir().unwrap();
        let home = transport::canonical_home(&temp.path().join("h7")).unwrap();
        fs::create_dir_all(temp.path().join("claude")).unwrap();
        let fake = fake_claude().to_string_lossy().replace('\\', "\\\\");
        fs::write(
            home.join("config.toml"),
            format!("claude = \"{fake}\"\n{config}"),
        )
        .unwrap();
        prepare(&home);
        let endpoint = transport::endpoint(&home);
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        fs::create_dir_all(temp.path().join("codex")).unwrap();
        let child = spawn(&home, &temp.path().join("claude"), &env);
        Server {
            temp,
            home,
            endpoint,
            env,
            child,
        }
    }

    /// Leaves out the extra environment variables from the next
    /// [`Server::restart`] on (a chaos test's faults, say).
    pub fn clear_env(&mut self) {
        self.env.clear();
    }

    /// Another server process for the same home.
    pub fn spawn_again(&self) -> Child {
        spawn(&self.home, &self.temp.path().join("claude"), &self.env)
    }

    pub fn claude_dir(&self) -> PathBuf {
        self.temp.path().join("claude")
    }

    /// The server's `CODEX_HOME`.
    pub fn codex_home(&self) -> PathBuf {
        self.temp.path().join("codex")
    }

    /// A chat folder where fake-claude replays `fixture` from h7-claude.
    pub fn folder(&self, name: &str, fixture: &str) -> PathBuf {
        let dir = self.temp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
        fs::copy(fixtures.join(fixture), dir.join("fake-claude.jsonl")).unwrap();
        dir
    }

    /// [`Server::folder`], trusted as `/trust` would: an agent other than
    /// Claude Code starts only in a folder the user trusted.
    pub fn trusted_folder(&self, name: &str, fixture: &str) -> PathBuf {
        let dir = self.folder(name, fixture);
        let path = self.home.join("trusted.json");
        let mut trusted: Value = (fs::read_to_string(&path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_else(|| json!({"version": 1, "folders": []}));
        let folders = trusted["folders"].as_array_mut().unwrap();
        folders.push(json!(h7_core::folder_key(&dir)));
        fs::write(&path, trusted.to_string()).unwrap();
        dir
    }

    pub async fn client(&self) -> Client {
        let mut client = Client::connect(&self.endpoint).await;
        client.hello().await;
        client
    }

    /// A protocol-8 window that draws the v2 plugins' floats: the client
    /// and its window id (see [`Float`]).
    pub async fn float_window(&self) -> (Client, u64) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut client = Client::connect(&self.endpoint).await;
        let declaration = json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
            "caps":["view","ui.keys"],"instance":format!("{n:016x}"),
            "view":{"components":["Text","Row","Column","Stack","Box","Spacer","List","TextField"],
                    "surfaces":["segment","float"]}});
        let hello = client.hello_v8(declaration).await.unwrap();
        (client, hello["conn"].as_u64().unwrap())
    }

    /// The server's process id.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Ends the server at once, as a crash or a kill would.
    pub fn kill(&mut self) {
        left_behind(&self.endpoint);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Starts the server again on the same home, once the last one is
    /// gone (it is killed if it still runs, as a crash would end it).
    pub fn restart(&mut self) {
        self.kill();
        self.child = self.spawn_again();
    }

    /// Whether the server has exited, without waiting.
    pub fn exited(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }

    /// Waits for the server to exit.
    pub fn wait_exit(&mut self) -> ExitStatus {
        wait_exit(&mut self.child)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking()
            && let Some(dir) = std::env::var_os("H7_ARTIFACTS").filter(|d| !d.is_empty())
        {
            keep_evidence(self.temp.path(), &self.home, Path::new(&dir));
        }
    }
}

/// The most of one file kept as evidence: its end, where a failure is.
const EVIDENCE_FILE: u64 = 2 * 1024 * 1024;

/// For a test that failed, copies what explains it into
/// `<artifacts>/rust/<test>/`: the home's logs, thread list and crash
/// records, and each folder's `fake-claude.log`. Never the server key. CI
/// uploads the folder (`.github/workflows/ci.yml`); a copy that fails is
/// skipped, as the test has already failed.
pub fn keep_evidence(temp: &Path, home: &Path, artifacts: &Path) {
    let thread = std::thread::current();
    let test: String = thread
        .name()
        .unwrap_or("unnamed")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let to = artifacts
        .join("rust")
        .join(format!("{test}-{}", std::process::id()));
    let keep = |from: &Path, name: &str| {
        let _ = fs::create_dir_all(&to);
        let _ = copy_tail(from, &to.join(name));
    };
    if let Ok(entries) = fs::read_dir(home) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let wanted = name.starts_with("server.log")
                || name == "threads.json"
                || name == "config.toml"
                || name.ends_with(".out");
            if wanted && entry.path().is_file() {
                keep(&entry.path(), &name);
            }
        }
    }
    if let Ok(crashes) = fs::read_dir(home.join("crashes")) {
        for entry in crashes.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            keep(&entry.path(), &format!("crash-{name}"));
        }
    }
    if let Ok(traces) = fs::read_dir(temp.join("traces")) {
        for entry in traces.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            keep(&entry.path(), &format!("trace-{name}"));
        }
    }
    if let Ok(folders) = fs::read_dir(temp) {
        for entry in folders.flatten() {
            let log = entry.path().join("fake-claude.log");
            if log.is_file() {
                let folder = entry.file_name().to_string_lossy().into_owned();
                keep(&log, &format!("fake-claude-{folder}.log"));
            }
        }
    }
}

/// Copies `from` to `to`, only its last [`EVIDENCE_FILE`] bytes if longer.
fn copy_tail(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(from)?;
    let len = file.metadata()?.len();
    if len > EVIDENCE_FILE {
        file.seek(SeekFrom::Start(len - EVIDENCE_FILE))?;
    }
    let mut bytes = Vec::new();
    file.take(EVIDENCE_FILE).read_to_end(&mut bytes)?;
    fs::write(to, bytes)
}

/// A process killed when the test ends, even one that fails.
pub struct Reaped(pub Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn wait_exit(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "the server did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A server for `home`, as [`Server::start`] runs it.
pub fn spawn(home: &Path, claude_dir: &Path, env: &[(String, String)]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .env("H7_HOME", home)
        .env("CLAUDE_CONFIG_DIR", claude_dir)
        // A Codex backend's home: never the user's ~/.codex sessions and
        // sign-in, even for a test that would reach a real codex.
        .env("CODEX_HOME", claude_dir.with_file_name("codex"))
        // Its own chat locks: fixtures share chat ids, and nothing here may
        // touch ~/.h7.
        .env("H7_LOCK_DIR", claude_dir.with_file_name("locks"))
        // Never a real Discord: a pipe or socket nobody listens on, unless
        // a test gives its fake one.
        .env("H7_DISCORD_IPC", claude_dir.join("no-discord-ipc"))
        // Never a real notification: notes go to a file in the test's dir.
        .env("H7_NOTIFY_SINK", claude_dir.with_file_name("notes.jsonl"))
        // Faults only when a test asks for them.
        .env_remove("H7_CHAOS")
        // Memory is never low unless a test says so: a busy host would add
        // a status line to what a test reads.
        .env("H7_TEST_MEMORY", "normal")
        // The tests of the v1 runtime run v1 test scripts, which 0.5.0
        // does not load (spec 20.1): a test build loads them when told.
        // A test of that gate passes `refuse`.
        .env("H7_TEST_V1_PLUGINS", "load")
        // In CI, every tap record goes to <temp>/traces, which a failed
        // test keeps (keep_evidence).
        .envs(
            std::env::var_os("H7_ARTIFACTS")
                .filter(|d| !d.is_empty())
                .map(|_| ("H7_TRACE_DIR", claude_dir.with_file_name("traces"))),
        )
        .envs(env.iter().map(|(k, v)| (k, v)))
        .spawn()
        .unwrap()
}

/// The fake-claude binary, built next to the server.
pub fn fake_claude() -> PathBuf {
    let server = PathBuf::from(env!("CARGO_BIN_EXE_h7-server"));
    let path = server
        .parent()
        .unwrap()
        .join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "fake-claude is not built: run `cargo test --workspace`"
    );
    path
}

/// A folder holding `fake-cli` as each of `names` (`gh`, `git`), for a
/// test's `PATH`. See fake-claude's `fake-cli` for what they answer.
pub fn fake_tools(dir: &Path, names: &[&str]) -> PathBuf {
    let server = PathBuf::from(env!("CARGO_BIN_EXE_h7-server"));
    let suffix = std::env::consts::EXE_SUFFIX;
    let fake = server.parent().unwrap().join(format!("fake-cli{suffix}"));
    assert!(
        fake.exists(),
        "fake-cli is not built: run `cargo test --workspace`"
    );
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    for name in names {
        fs::copy(&fake, bin.join(format!("{name}{suffix}"))).unwrap();
    }
    bin
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

pub struct Client {
    reader: BufReader<ReadHalf<Box<dyn Io>>>,
    writer: WriteHalf<Box<dyn Io>>,
    next_id: u64,
    /// Messages read while waiting for something else.
    queue: VecDeque<Value>,
    /// `sessions_changed` messages, kept apart: tests that want them ask
    /// with [`Client::news`].
    news: VecDeque<Value>,
    /// Whether the notice that plugin UI needs an update is read: a
    /// protocol-6 or 7 window gets it on any server with plugin UI, so
    /// only the tests that ask for it ([`Client::keep_update_notice`]) see
    /// it.
    update_notice: bool,
}

/// The socket file a killed server left at its endpoint (Unix): who to
/// never connect to again. A killed server is gone once reaped, but its
/// listening socket is not always: a process it was starting just then
/// holds a copy of every one of its files from fork until exec (Rust sets
/// close-on-exec, which acts only at exec). Meanwhile that socket takes
/// connections nobody will accept and resets them when it closes, and the
/// copy of `server.lock` keeps the next server waiting, so it has not
/// bound its own socket yet. A client that connects then reaches the dead
/// server and hears "the server closed the connection".
#[cfg(unix)]
static LEFT: std::sync::Mutex<Vec<(PathBuf, SocketFile)>> = std::sync::Mutex::new(Vec::new());

/// A socket file's device, inode and change time (an inode number is often
/// reused at once for the next file).
#[cfg(unix)]
type SocketFile = (u64, u64, i64, i64);

#[cfg(unix)]
fn socket_file(endpoint: &Path) -> Option<SocketFile> {
    use std::os::unix::fs::MetadataExt;
    (fs::symlink_metadata(endpoint).ok()).map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

/// Notes the socket file of `endpoint`'s server, which is about to be
/// killed: [`Client::connect`] waits for the next server's own.
pub fn left_behind(endpoint: &Path) {
    #[cfg(unix)]
    if let Some(file) = socket_file(endpoint) {
        let mut left = LEFT.lock().unwrap_or_else(|e| e.into_inner());
        left.retain(|(path, _)| path != endpoint);
        left.push((endpoint.to_path_buf(), file));
    }
    #[cfg(not(unix))]
    let _ = endpoint;
}

/// Whether `endpoint` still names the socket a killed server left (see
/// [`LEFT`]): the next server has not bound its own yet. Named pipes on
/// Windows end with the server: none is ever left.
fn still_left(endpoint: &Path) -> bool {
    #[cfg(unix)]
    {
        let left = LEFT.lock().unwrap_or_else(|e| e.into_inner());
        (left.iter()).any(|(path, file)| path == endpoint && socket_file(endpoint) == Some(*file))
    }
    #[cfg(not(unix))]
    {
        let _ = endpoint;
        false
    }
}

impl Client {
    /// Connects, retrying for a while: the server may still be starting.
    /// Never to the socket a killed server left (see [`LEFT`]): that is
    /// waited out as one that does not listen yet.
    pub async fn connect(endpoint: &Path) -> Client {
        let deadline = Instant::now() + CONNECT;
        loop {
            let opened = if still_left(endpoint) {
                Err(std::io::Error::other(
                    "the endpoint is still the killed server's socket",
                ))
            } else {
                open(endpoint).await
            };
            match opened {
                Ok(io) => {
                    let (read, writer) = tokio::io::split(io);
                    return Client {
                        reader: BufReader::new(read),
                        writer,
                        next_id: 1,
                        queue: VecDeque::new(),
                        news: VecDeque::new(),
                        update_notice: false,
                    };
                }
                Err(e) if Instant::now() > deadline => panic!("cannot connect: {e}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    }

    /// A protocol-6 hello, as every v0.2.x window says it (the legacy
    /// profile: every piece, no declaration).
    pub async fn hello(&mut self) -> Value {
        let reply = self
            .request(json!({"type":"hello","protocol":h7_protocol::MIN_PROTOCOL,"client":"test","version":"0"}))
            .await
            .expect("hello");
        assert_eq!(reply["type"], "hello_ok");
        reply
    }

    /// A protocol-7 hello with `declaration`: the reply, or the error.
    pub async fn hello_v7(&mut self, declaration: Value) -> Result<Value, Value> {
        self.hello_at(7, declaration).await
    }

    /// A protocol-8 hello with `declaration`: the reply, or the error.
    pub async fn hello_v8(&mut self, declaration: Value) -> Result<Value, Value> {
        self.hello_at(8, declaration).await
    }

    /// A hello speaking only `protocol`, with `declaration`.
    pub async fn hello_at(&mut self, protocol: u32, declaration: Value) -> Result<Value, Value> {
        self.request(
            json!({"type":"hello","protocol":protocol,"min_protocol":protocol,
                            "client":"test","version":"0","declaration":declaration}),
        )
        .await
    }

    /// Closes the client's write half: the server reads EOF, and the
    /// client can still read.
    pub async fn close_write(&mut self) {
        self.writer.shutdown().await.unwrap();
    }

    pub async fn send_line(&mut self, line: &str) {
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    /// Sends a request; its `ok` result (or the `hello_ok`), or the error.
    pub async fn request(&mut self, mut message: Value) -> Result<Value, Value> {
        let id = self.next_id;
        self.next_id += 1;
        message["id"] = json!(id);
        self.send_line(&encode(&message)).await;
        loop {
            let reply = self
                .read(WAIT)
                .await
                .expect("the server closed the connection");
            if reply["id"] != json!(id) {
                self.queue.push_back(reply);
                continue;
            }
            return match reply["type"].as_str() {
                Some("ok") => Ok(reply["result"].clone()),
                Some("hello_ok") => Ok(reply),
                _ => Err(reply),
            };
        }
    }

    /// The next message, or `None` when the server closed the connection.
    pub async fn next(&mut self) -> Option<Value> {
        self.next_within(WAIT).await
    }

    /// [`Client::next`], waiting up to `limit`: for a message that comes
    /// after work outside the server (Python, say), which takes what the
    /// machine takes.
    pub async fn next_within(&mut self, limit: Duration) -> Option<Value> {
        match self.queue.pop_front() {
            Some(message) => Some(message),
            None => self.read(limit).await,
        }
    }

    /// Events (whole messages) up to and including the first of `kind`.
    pub async fn events_until(&mut self, kind: &str) -> Vec<Value> {
        self.events_until_within(kind, WAIT).await
    }

    /// [`Client::events_until`], each message waited for up to `limit`:
    /// for a test whose server has slow work to do first (a debug build
    /// parsing a line of many megabytes, on a slow runner).
    pub async fn events_until_within(&mut self, kind: &str, limit: Duration) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let message = self.next_within(limit).await.expect("connection closed");
            if message["type"] != "event" {
                continue;
            }
            let done = message["event"]["kind"] == kind;
            seen.push(message);
            if done {
                return seen;
            }
        }
    }

    /// The next `sessions_changed` message, or `None` when the server
    /// closed the connection. Other messages read meanwhile stay queued.
    pub async fn news(&mut self) -> Option<Value> {
        loop {
            if let Some(news) = self.news.pop_front() {
                return Some(news);
            }
            let message = self.read_any(WAIT).await?;
            if message["type"] == "sessions_changed" {
                return Some(message);
            }
            self.queue.push_back(message);
        }
    }

    /// `sessions_changed` messages until one where `done` holds for a
    /// record, which it returns with the message.
    pub async fn news_until(&mut self, done: impl Fn(&Value) -> bool) -> (Value, Value) {
        loop {
            let news = self.news().await.expect("connection closed");
            if let Some(session) = news["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| done(s))
            {
                return (session.clone(), news);
            }
        }
    }

    /// Reads the notice that plugin UI needs an update (`ui_id`
    /// `h7/plugin-ui-update`), which is skipped otherwise.
    pub fn keep_update_notice(&mut self) {
        self.update_notice = true;
    }

    /// Messages already queued (read while waiting for replies).
    pub fn queued(&self) -> Vec<Value> {
        self.queue.iter().cloned().collect()
    }

    /// The next message other than `sessions_changed` (kept for
    /// [`Client::news`]) and, unless kept, the notice that plugin UI needs
    /// an update.
    async fn read(&mut self, limit: Duration) -> Option<Value> {
        loop {
            let message = self.read_any(limit).await?;
            if message["type"] == "sessions_changed" {
                self.news.push_back(message);
                continue;
            }
            if !self.update_notice && message["ui_id"] == "h7/plugin-ui-update" {
                continue;
            }
            return Some(message);
        }
    }

    async fn read_any(&mut self, limit: Duration) -> Option<Value> {
        let mut line = String::new();
        let read = tokio::time::timeout(limit, self.reader.read_line(&mut line))
            .await
            .expect("no message from the server in time")
            .ok()?;
        if read == 0 {
            return None;
        }
        let value: Value = serde_json::from_str(&line).unwrap();
        // Every message the server sends has a protocol shape.
        serde_json::from_value::<ServerMessage>(value.clone())
            .unwrap_or_else(|e| panic!("not a server message: {e}: {line}"));
        Some(value)
    }
}

#[cfg(windows)]
async fn open(endpoint: &Path) -> std::io::Result<Box<dyn Io>> {
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)?;
    Ok(Box::new(pipe))
}

#[cfg(unix)]
async fn open(endpoint: &Path) -> std::io::Result<Box<dyn Io>> {
    Ok(Box::new(tokio::net::UnixStream::connect(endpoint).await?))
}

/// A v2 plugin's float as a [`Server::float_window`] got it mounted: its
/// view id, tree and revision.
pub struct Float {
    pub view: String,
    pub tree: Value,
    pub rev: u64,
}

impl Float {
    /// Every text it draws, in order.
    pub fn texts(&self) -> Vec<String> {
        fn walk(node: &Value, out: &mut Vec<String>) {
            if let Some(text) = node["p"]["text"].as_str() {
                out.push(text.to_string());
            }
            for key in ["c", "children"] {
                for child in node[key].as_array().into_iter().flatten() {
                    walk(child, out);
                }
            }
            for item in node["p"]["items"].as_array().into_iter().flatten() {
                walk(&item["content"], out);
            }
        }
        let mut out = Vec::new();
        walk(&self.tree, &mut out);
        out
    }

    /// The ids of its list's items, in order.
    pub fn ids(&self) -> Vec<String> {
        fn list(node: &Value) -> Option<&Value> {
            if node["t"] == "List" {
                return Some(node);
            }
            ["c", "children"]
                .iter()
                .flat_map(|key| node[*key].as_array().into_iter().flatten())
                .find_map(list)
        }
        (list(&self.tree).and_then(|l| l["p"]["items"].as_array()))
            .into_iter()
            .flatten()
            .map(|i| i["id"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// The id of the list's item whose row says `mark`, if one does.
    pub fn marked(&self, mark: &str) -> Option<String> {
        fn list(node: &Value) -> Option<&Value> {
            if node["t"] == "List" {
                return Some(node);
            }
            (node["c"].as_array().into_iter().flatten()).find_map(list)
        }
        let list = list(&self.tree)?;
        let items = list["p"]["items"].as_array()?;
        let rows = list["c"].as_array()?;
        items.iter().zip(rows).find_map(|(item, row)| {
            let row = Float {
                view: String::new(),
                tree: row.clone(),
                rev: 0,
            };
            (row.texts().iter().any(|t| t == mark))
                .then(|| item["id"].as_str().unwrap().to_string())
        })
    }

    /// Presses `key` in it, as the TUI sends a key no node takes.
    pub async fn press(&self, client: &mut Client, key: &str) {
        let event = json!({"type":"view.event","view":self.view,"node":[],"event":"key",
                           "value":key,"rev":self.rev});
        client.request(event).await.unwrap();
    }
}

/// Reads until a message passes `take`, which makes it the answer; the
/// messages read on the way stay queued, in order, for what reads next.
async fn take_until<T>(client: &mut Client, what: &str, take: impl Fn(&Value) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut passed = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message =
            (client.next_within(left).await).unwrap_or_else(|| panic!("no {what} in time"));
        if let Some(taken) = take(&message) {
            for message in passed.into_iter().rev() {
                client.queue.push_front(message);
            }
            return taken;
        }
        passed.push(message);
    }
}

/// Reads until float `id` of `plugin` mounts in window `window` (a
/// [`Server::float_window`]); a `notice` on the way is `Err` with its text.
pub async fn float_or_notice(
    client: &mut Client,
    plugin: &str,
    id: &str,
    window: u64,
) -> Result<Float, String> {
    let view = format!("{plugin}/{id}#w{window}#float");
    let what = format!("float {view} or a notice");
    take_until(client, &what, |message| {
        if message["type"] == "view.mount" && message["view"] == view {
            return Some(Ok(Float {
                view: view.clone(),
                tree: message["tree"].clone(),
                rev: message["rev"].as_u64().unwrap_or_default(),
            }));
        }
        let piece = &message["piece"];
        let text = piece["text"].as_str().unwrap_or_default();
        (message["type"] == "ui" && piece["kind"] == "notice" && !other_did_not_load(text, plugin))
            .then(|| Err(text.to_string()))
    })
    .await
}

/// Whether `notice` says that a plugin other than `plugin` did not load:
/// on a slow machine a default plugin may say so (its load ran past its
/// budget) while `plugin` answers. Not the answer: taken for it, the float
/// that comes next would wait, queued, for whatever reads next.
fn other_did_not_load(notice: &str, plugin: &str) -> bool {
    let own = notice.starts_with(&format!("{plugin} "))
        || notice.starts_with(&format!("plugin {plugin} "));
    notice.contains(" did not load") && !own
}

/// Reads until a v2 plugin's toast says `text` (an info toast is the
/// client's `toast` action).
pub async fn toasted(client: &mut Client, text: &str) {
    take_until(client, &format!("toast {text:?}"), |message| {
        let piece = &message["piece"];
        (message["type"] == "ui" && piece["name"] == "toast" && piece["arg"] == text).then_some(())
    })
    .await;
}

/// Reads until float `id` of `plugin` mounts in window `window`.
pub async fn float(client: &mut Client, plugin: &str, id: &str, window: u64) -> Float {
    match float_or_notice(client, plugin, id, window).await {
        Ok(float) => float,
        Err(notice) => panic!("a notice, not float {plugin}/{id}: {notice}"),
    }
}

/// A registry folder as 0.4's installer (tools/h7pkg) reads one, made in
/// `into`: the frozen v1 indexes (`plugin-registry/`) beside the frozen
/// copy of the folders they hash (`tests/fixtures/migrate-v1`), so the
/// ports and cuts in `plugins/` do not break it.
pub fn v1_registry(into: &Path) -> PathBuf {
    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let registry = into.join("registry");
    fs::create_dir_all(&registry).unwrap();
    for name in ["index.json", "index.v2.json"] {
        fs::copy(repo.join("plugin-registry").join(name), registry.join(name)).unwrap();
    }
    let folders = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/migrate-v1");
    for entry in fs::read_dir(folders).unwrap() {
        let dir = entry.unwrap().path();
        if dir.is_dir() {
            copy_dir(&dir, &registry.join(dir.file_name().unwrap()));
        }
    }
    registry
}

/// The event kinds of a list of event messages.
pub fn kinds(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| e["event"]["kind"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Claude's project folder name for a chat folder.
pub fn project_key(dir: &Path) -> String {
    dir.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

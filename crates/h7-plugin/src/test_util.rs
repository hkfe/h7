//! Helpers for the unit tests of this crate.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mlua::{Function, IntoLuaMulti, Lua, MultiValue};

use crate::api::{self, ApiContext, LogLevel};
use crate::error::HandlerError;
use crate::gate::Gate;
use crate::link::SessionLink;
use crate::permissions::Grants;
use crate::registry::Registry;
use crate::thread::spawn_plugin_thread;
use crate::{prelude, sandbox};

pub const MS: Duration = Duration::from_millis(1);
pub const SECOND: Duration = Duration::from_secs(1);

/// No test may hang the suite: a sandbox escape or an endless loop ends here.
const TEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Runs `test` on a plugin thread and fails if it panics or does not finish.
pub fn on_plugin_thread<F, Fut>(test: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let (tx, rx) = mpsc::channel();
    let thread = spawn_plugin_thread("test", move || async move {
        test().await;
        let _ = tx.send(());
    })
    .expect("spawn the plugin thread");
    match rx.recv_timeout(TEST_TIMEOUT) {
        Ok(()) => thread.join().expect("the plugin thread ends cleanly"),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the test did not finish in time"),
        // The sender was dropped without a send: the test body panicked.
        Err(mpsc::RecvTimeoutError::Disconnected) => match thread.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => panic!("the plugin thread ended without running the test"),
        },
    }
}

/// For a test that could take the whole process down if the code under test
/// regressed (a runaway allocation, say): runs the test again in a child
/// process, alone, and checks that it passed there.
///
/// `name` is the test's full path (`convert::tests::x`). Returns `true` in
/// the child, which then runs the body; `false` in the parent once the child
/// has passed.
pub fn in_child_process(name: &str) -> bool {
    const VAR: &str = "H7_PLUGIN_CHILD_TEST";
    const CHILD_TIMEOUT: Duration = Duration::from_secs(60);
    if std::env::var(VAR).as_deref() == Ok(name) {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(VAR, name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start the child test");
    let read = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stdout = read(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = read(child.stderr.take().map(|p| Box::new(p) as _));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > CHILD_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the child test {name} ran for more than {CHILD_TIMEOUT:?}");
        }
        std::thread::sleep(10 * MS);
    };
    let (stdout, stderr) = (stdout.join().unwrap(), stderr.join().unwrap());
    assert!(
        status.success() && stdout.contains("1 passed"),
        "the child test {name} failed ({status}):\n{stdout}\n{stderr}"
    );
    false
}

/// What the plugin logged, oldest first.
pub type Logged = Rc<RefCell<Vec<(LogLevel, String)>>>;

/// A sandboxed state as an instance will hold it: the whole API, called only
/// through `invoke`.
pub struct TestState {
    pub lua: Lua,
    pub gate: Arc<Gate>,
    pub shim: Function,
    pub wrap: Function,
    pub memory_for: Function,
    pub registry: Rc<RefCell<Registry>>,
    pub logged: Logged,
    dir: tempfile::TempDir,
}

impl TestState {
    pub fn new() -> TestState {
        Self::with(64 * 1024 * 1024, |_| Ok(()))
    }

    /// Like `new`, with the grants and server link a test of `h7.sessions` needs.
    pub fn with_parts(grants: Grants, link: Option<SessionLink>) -> TestState {
        Self::build_full(64 * 1024 * 1024, |_, _| Ok(()), Some(grants), link, None)
    }

    /// Like `with_parts`, with plugin calls going to `peers`; `h7.__test_enter(depth)` marks the
    /// running thread as an export handler at that depth.
    pub fn with_peers(grants: Grants, peers: Arc<dyn crate::api::peers::Peers>) -> TestState {
        Self::build_full(
            64 * 1024 * 1024,
            crate::api::peers::install_test_enter,
            Some(grants),
            None,
            Some(peers),
        )
    }

    /// `extra` runs after the API is installed and before the sandbox
    /// closes: the place for test-only globals.
    pub fn with(memory_bytes: usize, extra: impl FnOnce(&Lua) -> mlua::Result<()>) -> TestState {
        Self::build_full(memory_bytes, |lua, _| extra(lua), None, None, None)
    }

    /// `extra` gets the state and the `h7` table, which is not frozen yet.
    fn build_full(
        memory_bytes: usize,
        extra: impl FnOnce(&Lua, &mlua::Table) -> mlua::Result<()>,
        grants: Option<Grants>,
        link: Option<SessionLink>,
        peers: Option<Arc<dyn crate::api::peers::Peers>>,
    ) -> TestState {
        let dir = tempfile::tempdir().unwrap();
        let logged = Logged::default();
        let sink = Rc::clone(&logged);
        let registry = Rc::new(RefCell::new(Registry::default()));
        let cx = Rc::new(ApiContext {
            name: "test-plugin".into(),
            version: "1.2.3".into(),
            dir: dir.path().to_path_buf(),
            log: Box::new(move |level, line| sink.borrow_mut().push((level, line))),
            registry: Rc::clone(&registry),
            link,
            sends: Default::default(),
            tasks: Default::default(),
            ext: Default::default(),
            peers,
            system: Default::default(),
            grants: Rc::new(grants.unwrap_or_else(|| Grants::none("test-plugin", dir.path()))),
        });
        let mut shim = None;
        let mut wrap = None;
        let mut memory_for = None;
        let (lua, gate) = sandbox::build(dir.path(), &[], memory_bytes, |lua| {
            let prelude = api::install(lua, cx)?;
            extra(lua, &prelude.h7)?;
            shim = Some(prelude.invoke);
            wrap = Some(prelude.wrap);
            memory_for = Some(prelude.memory_for);
            Ok(prelude.h7)
        })
        .expect("build the state");
        TestState {
            lua,
            gate,
            shim: shim.expect("the API was installed"),
            wrap: wrap.expect("the API was installed"),
            memory_for: memory_for.expect("the API was installed"),
            registry,
            logged,
            dir,
        }
    }

    pub fn open_registry(&self) {
        self.registry.borrow_mut().open = true;
    }

    pub fn close_registry(&self) {
        self.registry.borrow_mut().open = false;
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Compiles `source` as the chunk `main`.
    pub fn function(&self, source: &str) -> Function {
        sandbox::load_text(&self.lua, source.as_bytes(), "=main").expect("the chunk compiles")
    }

    pub async fn call(
        &self,
        f: &Function,
        args: impl IntoLuaMulti,
        budget: Duration,
    ) -> Result<MultiValue, HandlerError> {
        let deadline = Instant::now() + budget;
        prelude::invoke(&self.lua, &self.gate, &self.shim, f, args, deadline).await
    }

    /// Compiles and calls `source` under `budget`.
    pub async fn run(&self, source: &str, budget: Duration) -> Result<MultiValue, HandlerError> {
        self.call(&self.function(source), (), budget).await
    }
}

/// The first value as an integer.
pub fn first_i64(values: &MultiValue) -> Option<i64> {
    values.front().and_then(mlua::Value::as_i64)
}

/// A tokio runtime standing in for the server's, with one worker thread named `test-server`.
pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("test-server")
        .enable_all()
        .build()
        .unwrap()
}

/// Sets its flag when dropped.
pub struct SetOnDrop(pub std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// `SessionActions` over small in-memory data: two sessions, `a` and `b`, on the backend `fake`
/// (models `fake-1`, `fake-2`). Every call records a line in `calls`. The ids `missing`, `gone`,
/// `hops` and `slow` make the calls that take one fail with `NotFound`, `Exited`, `HopLimit` and
/// `Timeout`.
#[derive(Default)]
pub struct RecordingActions {
    pub calls: std::sync::Mutex<Vec<String>>,
    /// The name of the thread the last `send` ran on.
    pub thread: std::sync::Mutex<Option<String>>,
    /// Set when a `send` of "hang" is dropped.
    pub hung: Arc<std::sync::atomic::AtomicBool>,
    /// The topics the store publishes on.
    pub topics: h7_server::bus::Topics,
    /// A real store, when made with `with_memory`.
    pub store: Option<Arc<h7_server::memory::MemoryStore>>,
    /// What `setting` returns, by key.
    pub settings: std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>,
    /// What `ui()` returns.
    pub ui: Option<h7_server::ui::UiHub>,
    /// Every `emit`, as (session, plugin, name, data); answered with seq 7.
    pub emitted: std::sync::Mutex<Vec<(String, String, String, serde_json::Value)>>,
    /// What `os` answers next, oldest first; empty: `{ ok = true }`.
    pub os_results: std::sync::Mutex<std::collections::VecDeque<h7_protocol::os::OsResult>>,
    /// The theme `config.toml` picks: what `theme` answers and `set_theme` writes.
    pub theme: std::sync::Mutex<Option<String>>,
}

impl RecordingActions {
    /// With a real `MemoryStore` in `dir`; every session's project root is `/proj`.
    pub fn with_memory(dir: &Path) -> Self {
        let topics = h7_server::bus::Topics::new();
        let store = Arc::new(h7_server::memory::MemoryStore::new(
            dir.to_path_buf(),
            topics.clone(),
        ));
        Self {
            topics,
            store: Some(store),
            ..Self::default()
        }
    }

    fn note(&self, line: String) {
        self.calls.lock().unwrap().push(line);
    }

    fn fail(id: &str) -> Result<(), h7_server::session::SessionError> {
        use h7_server::session::SessionError;
        match id {
            "missing" => Err(SessionError::NotFound(id.into())),
            "gone" => Err(SessionError::Exited(id.into())),
            "hops" => Err(SessionError::HopLimit {
                from: "a".into(),
                to: id.into(),
                hop: 5,
            }),
            "slow" => Err(SessionError::Timeout),
            _ => Ok(()),
        }
    }

    fn info(id: &str, model: Option<&str>) -> h7_protocol::methods::SessionInfo {
        h7_protocol::methods::SessionInfo {
            id: id.into(),
            backend: "fake".into(),
            cwd: std::env::temp_dir(),
            state: h7_protocol::event::SessionState::Idle,
            created_at_ms: 1,
            last_seq: 7,
            queued: 0,
            pending_approvals: 0,
            model: model.map(str::to_owned),
            mode: None,
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        }
    }
}

#[async_trait::async_trait]
impl h7_server::plugins::SessionActions for RecordingActions {
    async fn send(
        &self,
        session_id: &str,
        text: String,
    ) -> Result<u64, h7_server::session::SessionError> {
        if text == "hang" {
            let _guard = SetOnDrop(Arc::clone(&self.hung));
            std::future::pending::<()>().await;
        }
        Self::fail(session_id)?;
        *self.thread.lock().unwrap() = std::thread::current().name().map(str::to_string);
        self.note(format!("send {session_id} {text}"));

        Ok(3)
    }

    fn notice(
        &self,
        session_id: &str,
        level: h7_protocol::event::NoticeLevel,
        text: String,
    ) -> Result<(), h7_server::session::SessionError> {
        self.note(format!("notice {session_id} {level:?} {text}"));
        Ok(())
    }

    async fn create(
        &self,
        _plugin: &str,
        params: h7_protocol::methods::SessionCreateParams,
    ) -> Result<String, h7_server::plugins::CoreError> {
        let model = params
            .model
            .as_deref()
            .map(|m| format!(" model={m}"))
            .unwrap_or_default();
        self.note(format!(
            "create {} prompt={:?} mode={:?}{model}",
            params.backend, params.prompt, params.permission_mode
        ));
        Ok("c1".into())
    }

    fn list(&self) -> Vec<h7_protocol::methods::SessionInfo> {
        vec![Self::info("a", Some("fake-1")), Self::info("b", None)]
    }

    fn backend_info(
        &self,
        id: &str,
    ) -> Result<h7_server::backend::BackendInfo, h7_server::plugins::CoreError> {
        Self::fail(id)?;
        Ok(h7_server::backend::BackendInfo {
            name: "fake",
            tool_injection: false,
            gate_tools: false,
            models: &["fake-1", "fake-2"],
            modes: &[],
            // "wild" stands for a session the user put in a mode that never asks.
            asking_modes: if id == "wild" {
                &[]
            } else {
                &["default", "plan"]
            },
            resumable: false,
        })
    }

    fn backend(&self, name: &str) -> Option<h7_server::backend::BackendInfo> {
        let asking_modes: &'static [&'static str] = match name {
            "codex" => &["read-only", "plan"],
            _ => &["default", "plan"],
        };
        Some(h7_server::backend::BackendInfo {
            name: "fake",
            tool_injection: false,
            gate_tools: false,
            models: &[],
            modes: &[],
            asking_modes,
            resumable: false,
        })
    }

    async fn relay(
        &self,
        _plugin: &str,
        from: &str,
        to: &str,
        text: String,
    ) -> Result<u64, h7_server::plugins::CoreError> {
        Self::fail(to)?;
        self.note(format!("relay {from} {to} {text}"));
        Ok(4)
    }

    async fn interrupt(&self, id: &str) -> Result<(), h7_server::plugins::CoreError> {
        Self::fail(id)?;
        self.note(format!("interrupt {id}"));
        Ok(())
    }

    async fn close(&self, id: &str) -> Result<(), h7_server::plugins::CoreError> {
        Self::fail(id)?;
        self.note(format!("close {id}"));
        Ok(())
    }

    fn history(
        &self,
        id: &str,
        from_seq: u64,
        limit: usize,
    ) -> Result<Vec<(u64, h7_protocol::event::AgentEvent)>, h7_server::plugins::CoreError> {
        Self::fail(id)?;
        self.note(format!("history {id} {from_seq} {limit}"));
        Ok(vec![
            (
                1,
                h7_protocol::event::AgentEvent::Notice {
                    level: h7_protocol::event::NoticeLevel::Info,
                    text: "one".into(),
                },
            ),
            (
                2,
                h7_protocol::event::AgentEvent::Notice {
                    level: h7_protocol::event::NoticeLevel::Warn,
                    text: "two".into(),
                },
            ),
        ])
    }

    fn label(
        &self,
        id: &str,
        changes: h7_server::session::LabelChanges,
    ) -> Result<std::collections::BTreeMap<String, String>, h7_server::plugins::CoreError> {
        use h7_server::session::SessionError;
        Self::fail(id)?;
        self.note(format!("label {id} {changes:?}"));
        if changes.contains_key("refused") {
            return Err(SessionError::InvalidLabel("bad".into()).into());
        }
        Ok(changes
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect())
    }

    async fn wait(
        &self,
        id: &str,
        until: h7_server::session::WaitFor,
        timeout: std::time::Duration,
    ) -> Result<h7_server::session::WaitOutcome, h7_server::plugins::CoreError> {
        Self::fail(id)?;
        self.note(format!("wait {id} {until:?} {timeout:?}"));
        let turn = match until {
            h7_server::session::WaitFor::Turn(turn) => Some(h7_server::session::TurnEnd {
                turn,
                is_error: false,
                result: Some("done".into()),
            }),
            _ => None,
        };
        Ok(h7_server::session::WaitOutcome {
            state: h7_protocol::event::SessionState::Idle,
            turn,
        })
    }

    fn project_root(&self, id: &str) -> Result<std::path::PathBuf, h7_server::plugins::CoreError> {
        Self::fail(id)?;
        Ok(std::path::PathBuf::from("/proj"))
    }

    fn memory(&self) -> Option<Arc<h7_server::memory::MemoryStore>> {
        self.store.clone()
    }

    fn setting(&self, _plugin: &str, key: &str) -> Option<serde_json::Value> {
        self.settings.lock().unwrap().get(key).cloned()
    }

    fn topics(&self) -> Option<tokio::sync::broadcast::Receiver<h7_server::bus::ServerTopic>> {
        Some(self.topics.subscribe())
    }

    fn attach(
        &self,
        id: &str,
        from: &str,
        text: String,
    ) -> Result<(), h7_server::plugins::CoreError> {
        self.note(format!("attach {id} {from} {text}"));
        Ok(())
    }

    async fn set_model(
        &self,
        id: &str,
        model: String,
    ) -> Result<(), h7_server::plugins::CoreError> {
        self.note(format!("set_model {id} {model}"));
        Ok(())
    }

    fn theme(&self) -> Option<String> {
        self.theme.lock().unwrap().clone()
    }

    fn set_theme(&self, name: &str) -> Result<(), h7_server::plugins::CoreError> {
        self.calls.lock().unwrap().push(format!("set_theme {name}"));
        *self.theme.lock().unwrap() = Some(name.to_owned());
        Ok(())
    }

    fn ui(&self) -> Option<h7_server::ui::UiHub> {
        self.ui.clone()
    }

    async fn emit(
        &self,
        session_id: &str,
        plugin: &str,
        name: &str,
        data: serde_json::Value,
    ) -> Result<u64, h7_server::session::SessionError> {
        Self::fail(session_id)?;
        self.emitted
            .lock()
            .unwrap()
            .push((session_id.into(), plugin.into(), name.into(), data));
        Ok(7)
    }

    async fn os(&self, plugin: &str, op: h7_protocol::os::OsOp) -> h7_protocol::os::OsResult {
        use h7_protocol::os::OsOp;
        let call = match &op {
            OsOp::Notify { title, body } => format!("os {plugin} notify {title} {body}"),
            OsOp::ClipboardGet => format!("os {plugin} clipboard_get"),
            OsOp::ClipboardSet { text } => format!("os {plugin} clipboard_set {text}"),
        };
        self.note(call);
        self.os_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(h7_protocol::os::OsResult::done)
    }
}

/// The `echo_lines` example of `h7-server`, built once per test run (its own helpers are
/// `#[cfg(test)]` there and invisible here). With `--sleep <secs>` it only sleeps; given a file
/// as its first argument it appends a byte to it every 50 ms while it runs.
pub fn echo_lines() -> &'static Path {
    static EXE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        // Ask cargo where it put the example: the target layout differs between versions.
        let output = std::process::Command::new(cargo)
            .args([
                "build",
                "--quiet",
                "-p",
                "h7-server",
                "--example",
                "echo_lines",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(std::process::Stdio::inherit())
            .output()
            .expect("run cargo build");
        assert!(output.status.success(), "building echo_lines failed");
        let path = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|message| {
                message["reason"] == "compiler-artifact"
                    && message["target"]["name"] == "echo_lines"
            })
            .filter_map(|message| message["executable"].as_str().map(std::path::PathBuf::from))
            .next_back()
            .expect("cargo reported no executable for echo_lines");
        assert!(path.exists(), "{} missing", path.display());
        path
    })
}

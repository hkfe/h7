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
    pub registry: Rc<RefCell<Registry>>,
    pub logged: Logged,
    dir: tempfile::TempDir,
}

impl TestState {
    pub fn new() -> TestState {
        Self::with(64 * 1024 * 1024, |_| Ok(()))
    }

    /// `extra` runs after the API is installed and before the sandbox
    /// closes: the place for test-only globals.
    pub fn with(memory_bytes: usize, extra: impl FnOnce(&Lua) -> mlua::Result<()>) -> TestState {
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
            link: None,
            grants: Rc::new(Grants::none("test-plugin", dir.path())),
        });
        let mut shim = None;
        let mut wrap = None;
        let (lua, gate) = sandbox::build(dir.path(), memory_bytes, |lua| {
            let prelude = api::install(lua, cx)?;
            extra(lua)?;
            shim = Some(prelude.invoke);
            wrap = Some(prelude.wrap);
            Ok(prelude.h7)
        })
        .expect("build the state");
        TestState {
            lua,
            gate,
            shim: shim.expect("the API was installed"),
            wrap: wrap.expect("the API was installed"),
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

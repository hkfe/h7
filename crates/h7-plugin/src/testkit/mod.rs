//! `h7 plugin test`: runs a plugin's `tests/*.luau` in sandboxed driver states, one per file, on a
//! plugin thread. The driver talks to a server through [`Driver`], implemented by the `h7` binary
//! over a client (and by a fake in the tests below). Every driver call runs on the caller's
//! runtime: the client's sockets belong to it.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mlua::{FromLuaMulti, Function, IntoLuaMulti, Lua, Table, Value};

use crate::api::{self, ApiContext, host_async_reply, host_fn};
use crate::convert::JsonValue;
use crate::error::{ErrorCode, HandlerError, HostError};
use crate::limits::DEFAULT_MEMORY_BYTES;
use crate::link::AbortOnDrop;
use crate::permissions::Grants;
use crate::registry::Registry;
use crate::sandbox::{self, load_text};
use crate::thread::spawn_plugin_thread;

/// One test's budget.
pub const TEST_BUDGET: Duration = Duration::from_secs(60);
/// How long `t.turn` waits for the turn to end.
const TURN_WAIT: Duration = Duration::from_secs(30);

/// What a test file can ask of the server.
#[async_trait::async_trait]
pub trait Driver: Send + Sync {
    /// A fake session, subscribed, after its first turn.
    async fn create_session(&self) -> Result<String, String>;
    async fn send(&self, session: &str, text: &str) -> Result<(), String>;
    /// Every event the session delivered so far, as wire JSON.
    async fn events(&self, session: &str) -> Result<Vec<serde_json::Value>, String>;
    async fn approve(&self, session: &str, id: &str, allowed: bool) -> Result<(), String>;
    async fn command(&self, session: &str, name: &str, args: &str) -> Result<(), String>;
    async fn complete(&self, session: &str, name: &str, args: &str) -> Result<Vec<String>, String>;
    /// `Err(why)` when the plugin under test no longer runs (stopped after faults, say). Asked
    /// before each test: a test run against a stopped plugin would fail for a reason it does
    /// not show ("unknown command"), or pass for the wrong one.
    async fn plugin_running(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestOutcome {
    /// `tests/<file>.luau`.
    pub file: String,
    /// The test's name, or `(load)` when the file itself failed.
    pub name: String,
    pub passed: bool,
    pub message: Option<String>,
}

/// The test files of `dir`, sorted.
fn test_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("tests"))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "luau"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// Runs every test file of `dir` (tests whose name contains `filter`, if given). `libraries` are
/// the plugin's declared libraries (name, folder): test files `require("@lib")` them as the
/// plugin does.
pub async fn run_dir(
    dir: &Path,
    filter: Option<String>,
    libraries: Vec<(String, PathBuf)>,
    driver: Arc<dyn Driver>,
    runtime: tokio::runtime::Handle,
) -> Result<Vec<TestOutcome>, String> {
    let files = test_files(dir);
    if files.is_empty() {
        return Err(format!(
            "no tests: {} has no *.luau files",
            dir.join("tests").display()
        ));
    }
    let mut outcomes = Vec::new();
    for file in files {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (filter, driver, runtime) = (filter.clone(), Arc::clone(&driver), runtime.clone());
        let (tests_dir, libraries) = (dir.join("tests"), libraries.clone());
        spawn_plugin_thread("test-driver", move || async move {
            let outcomes = run_file(
                &tests_dir,
                &file,
                filter.as_deref(),
                &libraries,
                driver,
                runtime,
            )
            .await;
            // The receiver only goes away if the run itself was dropped.
            let _ = tx.send(outcomes);
        })
        .map_err(|e| format!("cannot start the test thread: {e}"))?;
        outcomes.extend(
            rx.await
                .map_err(|_| "the test thread ended early".to_owned())?,
        );
    }
    Ok(outcomes)
}

fn failed(error: impl std::fmt::Display) -> HostError {
    HostError::new(ErrorCode::Failed, error.to_string())
}

/// A driver call, run on the caller's runtime; aborted if the test is dropped.
async fn on_runtime<T: Send + 'static>(
    runtime: &tokio::runtime::Handle,
    work: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, HostError> {
    AbortOnDrop(runtime.spawn(work))
        .await
        .map_err(failed)?
        .map_err(failed)
}

/// The tests a file declared, in order. `open` until the file's top level has run.
struct Collected {
    open: Cell<bool>,
    tests: RefCell<Vec<(String, Function)>>,
}

/// Sets `raw[name]` to a host function that runs `work` on the driver's runtime.
fn driver_call<A, R, F, Fut>(
    lua: &Lua,
    raw: &Table,
    name: &str,
    driver: &Arc<dyn Driver>,
    runtime: &tokio::runtime::Handle,
    work: F,
) -> mlua::Result<()>
where
    A: FromLuaMulti + 'static,
    R: IntoLuaMulti + Send + 'static,
    F: Fn(Arc<dyn Driver>, A) -> Fut + 'static,
    Fut: Future<Output = Result<R, String>> + Send + 'static,
{
    let (driver, runtime) = (Arc::clone(driver), runtime.clone());
    raw.set(
        name,
        host_async_reply(lua, move |_lua, args: A| {
            let job = work(Arc::clone(&driver), args);
            let runtime = runtime.clone();
            async move { on_runtime(&runtime, job).await }
        })?,
    )
}

fn install_raw(
    lua: &Lua,
    raw: &Table,
    driver: &Arc<dyn Driver>,
    runtime: &tokio::runtime::Handle,
    collected: &Rc<Collected>,
) -> mlua::Result<()> {
    let c = Rc::clone(collected);
    raw.set(
        "test",
        host_fn(lua, move |lua, (name, f): (Value, Value)| {
            let result = match (name, f) {
                (Value::String(name), Value::Function(f)) if c.open.get() => {
                    c.tests.borrow_mut().push((name.to_str()?.to_string(), f));
                    Ok(())
                }
                (Value::String(_), Value::Function(_)) => Err(HostError::invalid_argument(
                    "t.test: tests are declared at the top level of a test file",
                )),
                _ => Err(HostError::invalid_argument(
                    "t.test(name, fn): a string and a function",
                )),
            };
            crate::prelude::reply(lua, result)
        })?,
    )?;
    driver_call(
        lua,
        raw,
        "session",
        driver,
        runtime,
        |d, (): ()| async move { d.create_session().await },
    )?;
    driver_call(
        lua,
        raw,
        "send",
        driver,
        runtime,
        |d, (s, text): (String, String)| async move { d.send(&s, &text).await },
    )?;
    driver_call(
        lua,
        raw,
        "approve",
        driver,
        runtime,
        |d, (s, id, allowed): (String, String, bool)| async move { d.approve(&s, &id, allowed).await },
    )?;
    driver_call(
        lua,
        raw,
        "complete",
        driver,
        runtime,
        |d, (s, name, args): (String, String, String)| async move { d.complete(&s, &name, &args).await },
    )?;
    driver_call(
        lua,
        raw,
        "command",
        driver,
        runtime,
        |d, (s, name, args): (String, String, String)| async move { d.command(&s, &name, &args).await },
    )?;
    driver_call(
        lua,
        raw,
        "events",
        driver,
        runtime,
        |d, s: String| async move {
            d.events(&s)
                .await
                .map(|list| JsonValue(serde_json::Value::Array(list)))
        },
    )?;
    driver_call(
        lua,
        raw,
        "turn",
        driver,
        runtime,
        |d, (s, text, approve): (String, String, bool)| async move {
            turn(&*d, &s, &text, approve)
                .await
                .map(|list| JsonValue(serde_json::Value::Array(list)))
        },
    )?;
    Ok(())
}

/// Sends `text` and returns the events of its turn, up to `turn_completed`, answering approvals
/// if asked.
async fn turn(
    d: &dyn Driver,
    session: &str,
    text: &str,
    approve: bool,
) -> Result<Vec<serde_json::Value>, String> {
    let start = d.events(session).await?.len();
    d.send(session, text).await?;
    let deadline = tokio::time::Instant::now() + TURN_WAIT;
    let mut answered = 0;
    loop {
        let events = d.events(session).await?;
        let new = events.get(start..).unwrap_or_default().to_vec();
        if approve {
            let asked: Vec<String> = new
                .iter()
                .filter(|e| e["type"] == "approval_requested")
                .filter_map(|e| e["id"].as_str().map(str::to_owned))
                .collect();
            for id in asked.iter().skip(answered) {
                d.approve(session, id, true).await?;
            }
            answered = asked.len();
        }
        if new.iter().any(|e| e["type"] == "turn_completed") {
            return Ok(new);
        }
        if tokio::time::Instant::now() > deadline {
            return Err(format!(
                "t.turn: the turn did not end within {} s",
                TURN_WAIT.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// [`Driver::plugin_running`], on the driver's runtime.
async fn plugin_running(
    driver: &Arc<dyn Driver>,
    runtime: &tokio::runtime::Handle,
) -> Result<(), String> {
    let driver = Arc::clone(driver);
    on_runtime(runtime, async move { driver.plugin_running().await })
        .await
        .map_err(|e| e.message)
}

fn handler_message(error: HandlerError) -> String {
    match error {
        HandlerError::Raised { message, .. } => message,
        HandlerError::Budget => format!("did not finish within {} s", TEST_BUDGET.as_secs()),
        HandlerError::Memory => "ran out of memory".into(),
        HandlerError::Poisoned => "a host function failed".into(),
    }
}

async fn run_file(
    tests_dir: &Path,
    file: &Path,
    filter: Option<&str>,
    libraries: &[(String, PathBuf)],
    driver: Arc<dyn Driver>,
    runtime: tokio::runtime::Handle,
) -> Vec<TestOutcome> {
    let file_name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let shown = format!("tests/{file_name}");
    let load_failure = |message: String| {
        vec![TestOutcome {
            file: shown.clone(),
            name: "(load)".into(),
            passed: false,
            message: Some(message),
        }]
    };
    let collected = Rc::new(Collected {
        open: Cell::new(true),
        tests: RefCell::new(Vec::new()),
    });
    let cx = Rc::new(ApiContext {
        name: "plugin-test".into(),
        version: String::new(),
        dir: tests_dir.to_path_buf(),
        log: Box::new(|_, line| eprintln!("  log: {line}")),
        registry: Rc::new(RefCell::new(Registry::default())),
        link: None,
        grants: Rc::new(Grants::none("plugin-test", tests_dir)),
        sends: Default::default(),
        system: Default::default(),
        tasks: Default::default(),
        ext: Default::default(),
        peers: None,
    });
    let mut prelude = None;
    let built = sandbox::build(tests_dir, libraries, DEFAULT_MEMORY_BYTES, |lua| {
        let p = api::install(lua, cx)?;
        let raw = lua.create_table()?;
        install_raw(lua, &raw, &driver, &runtime, &collected)?;
        let glue = load_text(lua, include_str!("t.luau").as_bytes(), "=@h7/testkit/t")?;
        let t: Table = glue.call((raw, p.wrap.clone()))?;
        lua.globals().set("t", t)?;
        let h7 = p.h7.clone();
        prelude = Some(p);
        Ok(h7)
    });
    let (lua, gate) = match built {
        Ok(state) => state,
        Err(error) => return load_failure(error.to_string()),
    };
    let Some(prelude) = prelude else {
        return load_failure("the API was not installed".into());
    };
    let source = match std::fs::read(file) {
        Ok(source) => source,
        Err(error) => return load_failure(format!("{shown}: {error}")),
    };
    let chunk = match load_text(&lua, &source, &format!("@{shown}")) {
        Ok(chunk) => chunk,
        Err(error) => return load_failure(error.to_string()),
    };
    let loaded = crate::prelude::invoke(
        &lua,
        &gate,
        &prelude.invoke,
        &chunk,
        (),
        Instant::now() + TEST_BUDGET,
    )
    .await;
    collected.open.set(false);
    let mut outcomes = Vec::new();
    let tests: Vec<(String, Function)> = collected.tests.borrow().clone();
    for (name, f) in tests {
        if filter.is_some_and(|wanted| !name.contains(wanted)) {
            continue;
        }
        if let Err(why) = plugin_running(&driver, &runtime).await {
            outcomes.push(TestOutcome {
                file: shown.clone(),
                name,
                passed: false,
                message: Some(format!("not run: {why}")),
            });
            continue;
        }
        let result = crate::prelude::invoke(
            &lua,
            &gate,
            &prelude.invoke,
            &f,
            (),
            Instant::now() + TEST_BUDGET,
        )
        .await;
        let mut message = result.err().map(handler_message);
        // A test can pass for the wrong reason once the plugin is gone (an error it expected).
        if let Err(why) = plugin_running(&driver, &runtime).await {
            let stopped = format!("the plugin stopped during this test: {why}");
            message = Some(match message {
                Some(message) => format!("{message} ({stopped})"),
                None => stopped,
            });
        }
        outcomes.push(TestOutcome {
            file: shown.clone(),
            name,
            passed: message.is_none(),
            message,
        });
    }
    if let Err(error) = loaded {
        outcomes.extend(load_failure(handler_message(error)));
    }
    outcomes
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::Mutex;

    /// A server stand-in: every session echoes the text it is sent, then ends the turn.
    #[derive(Default)]
    struct FakeDriver {
        events: Mutex<Vec<serde_json::Value>>,
        commands: Mutex<Vec<String>>,
        /// Set by the command `crash`: the plugin stopped.
        stopped: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl Driver for FakeDriver {
        async fn create_session(&self) -> Result<String, String> {
            Ok("s1".into())
        }
        async fn send(&self, _session: &str, text: &str) -> Result<(), String> {
            let mut events = self.events.lock().unwrap();
            events.push(serde_json::json!({ "type": "user_message", "text": text }));
            events.push(serde_json::json!({ "type": "assistant_text", "text": format!("echo: {text}"), "partial": false }));
            events.push(serde_json::json!({ "type": "notice", "level": "info", "text": format!("saw {text}") }));
            events.push(serde_json::json!({ "type": "turn_completed", "is_error": false }));
            Ok(())
        }
        async fn events(&self, _session: &str) -> Result<Vec<serde_json::Value>, String> {
            Ok(self.events.lock().unwrap().clone())
        }
        async fn approve(&self, _s: &str, _id: &str, _allowed: bool) -> Result<(), String> {
            Ok(())
        }
        async fn command(&self, _s: &str, name: &str, args: &str) -> Result<(), String> {
            if name == "boom" {
                return Err("unknown command: /boom".into());
            }
            if name == "crash" {
                self.stopped
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.commands.lock().unwrap().push(format!("{name} {args}"));
            Ok(())
        }
        async fn complete(&self, _s: &str, _name: &str, args: &str) -> Result<Vec<String>, String> {
            Ok(vec![format!("{args}x")])
        }
        async fn plugin_running(&self) -> Result<(), String> {
            if self.stopped.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("plugin p stopped: disabled after 5 faults: timeout".into());
            }
            Ok(())
        }
    }

    fn plugin_with_tests(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tests")).unwrap();
        std::fs::write(dir.path().join("init.luau"), "").unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join("tests").join(name), text).unwrap();
        }
        dir
    }

    fn run(dir: &Path, filter: Option<&str>) -> Vec<TestOutcome> {
        run_with(dir, filter, &[])
    }

    fn run_with(
        dir: &Path,
        filter: Option<&str>,
        libraries: &[(String, PathBuf)],
    ) -> Vec<TestOutcome> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(run_dir(
            dir,
            filter.map(str::to_owned),
            libraries.to_vec(),
            Arc::new(FakeDriver::default()),
            rt.handle().clone(),
        ))
        .unwrap()
    }

    #[test]
    fn passing_and_failing_tests_with_their_lines() {
        let dir = plugin_with_tests(&[(
            "a.luau",
            r#"
t.test("turns echo", function()
    local s = t.session()
    local events = t.turn(s, "ping")
    t.eq(events[2].text, "echo: ping")
    t.eq(t.notices(s), { "saw ping" })
end)
t.test("a wrong value", function()
    t.eq({ a = 1 }, { a = 2 }, "tables differ")
end)
t.test("commands and completion", function()
    local s = t.session()
    t.command(s, "hello", "bob")
    t.eq(t.complete(s, "hello", "b"), { "bx" })
    local e = t.fails(function() t.command(s, "boom") end, "command_failed")
    t.ok(string.find(e.message, "boom"))
end)
"#,
        )]);
        let out = run(dir.path(), None);
        assert_eq!(out.len(), 3);
        assert!(out[0].passed, "{:?}", out[0]);
        assert!(!out[1].passed);
        let message = out[1].message.as_deref().unwrap();
        assert!(message.contains("tests/a.luau:9"), "{message}");
        assert!(message.contains("tables differ"), "{message}");
        assert!(
            message.contains(r#"{"a":1}"#) && message.contains(r#"{"a":2}"#),
            "{message}"
        );
        assert!(out[2].passed, "{:?}", out[2]);
        assert_eq!(out[0].file, "tests/a.luau");
    }

    #[test]
    fn a_filter_a_broken_file_and_a_slow_test() {
        let dir = plugin_with_tests(&[
            (
                "b.luau",
                "t.test('one', function() end)\nt.test('two', function() end)\n",
            ),
            ("c.luau", "this is not luau"),
        ]);
        let out = run(dir.path(), Some("two"));
        let names: Vec<(&str, bool)> = out.iter().map(|o| (o.name.as_str(), o.passed)).collect();
        assert_eq!(names, [("two", true), ("(load)", false)]);
        assert!(out[1].message.as_deref().unwrap().contains("tests/c.luau"));
    }

    #[test]
    fn no_tests_is_a_harness_error() {
        let dir = plugin_with_tests(&[]);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(run_dir(
                dir.path(),
                None,
                Vec::new(),
                Arc::new(FakeDriver::default()),
                rt.handle().clone(),
            ))
            .unwrap_err();
        assert!(err.contains("no tests"), "{err}");
    }

    #[test]
    fn tests_after_the_plugin_stopped_fail_with_the_reason() {
        let dir = plugin_with_tests(&[(
            "f.luau",
            r#"
t.test("before", function() end)
t.test("stops it", function() t.command(t.session(), "crash") end)
t.test("after", function() end)
"#,
        )]);
        let out = run(dir.path(), None);
        let names: Vec<(&str, bool)> = out.iter().map(|o| (o.name.as_str(), o.passed)).collect();
        assert_eq!(
            names,
            [("before", true), ("stops it", false), ("after", false)]
        );
        let stopped = out[1].message.as_deref().unwrap();
        assert!(stopped.contains("stopped during this test"), "{stopped}");
        let message = out[2].message.as_deref().unwrap();
        assert!(message.contains("not run"), "{message}");
        assert!(message.contains("disabled after 5 faults"), "{message}");
    }

    #[test]
    fn registering_a_test_inside_a_test_is_refused() {
        let dir = plugin_with_tests(&[(
            "d.luau",
            "t.test('outer', function() t.test('inner', function() end) end)\n",
        )]);
        let out = run(dir.path(), None);
        assert_eq!(out.len(), 1);
        assert!(!out[0].passed);
        assert!(out[0].message.as_deref().unwrap().contains("t.test"));
    }

    #[test]
    fn test_files_require_the_declared_libraries() {
        let lib = tempfile::tempdir().unwrap();
        std::fs::create_dir(lib.path().join("lib")).unwrap();
        std::fs::write(
            lib.path().join("lib").join("init.luau"),
            "return { twice = function(n) return n * 2 end }\n",
        )
        .unwrap();
        let dir = plugin_with_tests(&[(
            "e.luau",
            r#"
t.test("a declared library", function()
    t.eq(require("@numbers").twice(21), 42)
end)
t.test("an undeclared one", function()
    t.ok(not pcall(require, "@other"))
end)
"#,
        )]);
        let libraries = [("numbers".to_owned(), lib.path().to_path_buf())];
        let out = run_with(dir.path(), None, &libraries);
        assert!(out.iter().all(|o| o.passed), "{out:?}");
        assert_eq!(out.len(), 2);
    }
}

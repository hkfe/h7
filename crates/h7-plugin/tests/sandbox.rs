//! The sandbox invariants: what a plugin's Luau state can and cannot reach.
//!
//! Every test builds its state with `sandbox::build` on a plugin thread, with
//! a temporary plugin directory, and gives up after `TEST_TIMEOUT` so that an
//! escape or an endless loop fails the test instead of hanging the suite.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use h7_plugin::api::{self, ApiContext};
use h7_plugin::error::HandlerError;
use h7_plugin::gate::{Gate, WatchGuard, Watchdog};
use h7_plugin::thread::spawn_plugin_thread;
use h7_plugin::{prelude, sandbox};
use mlua::{FromLuaMulti, Function, Lua, MultiValue, Table, Value};

const TEST_TIMEOUT: Duration = Duration::from_secs(60);
const MIB: usize = 1024 * 1024;

/// Runs `test` on a plugin thread and fails if it panics or does not finish.
fn on_plugin_thread<F, Fut>(test: F)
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

/// A plugin directory with `util.luau`, and `secret.luau` beside (outside) it.
struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    plugin: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let plugin = root.join("plugin");
    std::fs::create_dir_all(plugin.join("sub")).unwrap();
    std::fs::write(plugin.join("util.luau"), "return { answer = 42 }").unwrap();
    std::fs::write(
        plugin.join("sub").join("deep.luau"),
        "return { util = require('util') }",
    )
    .unwrap();
    std::fs::write(root.join("secret.luau"), "return 'the secret'").unwrap();
    Fixture {
        _tmp: tmp,
        root,
        plugin,
    }
}

/// A stand-in for the real API: `h7 = { log = { info = function() end } }`.
fn tiny_api(lua: &Lua) -> mlua::Result<Table> {
    let h7 = lua.create_table()?;
    let log = lua.create_table()?;
    log.set("info", api::host_fn(lua, |_, ()| Ok(()))?)?;
    h7.set("log", log)?;
    Ok(h7)
}

fn build(plugin_dir: &Path) -> Lua {
    let (lua, _gate) =
        sandbox::build(plugin_dir, &[], 64 * MIB, tiny_api).expect("build the state");
    lua
}

/// Runs `source` as a chunk of the plugin.
fn run<R: FromLuaMulti>(lua: &Lua, source: &str) -> mlua::Result<R> {
    sandbox::load_text(lua, source.as_bytes(), "=test")?.call(())
}

fn is_true(lua: &Lua, source: &str) {
    assert!(
        run::<bool>(lua, source).unwrap_or_else(|e| panic!("{source}: {e}")),
        "{source}"
    );
}

fn raises(lua: &Lua, source: &str) {
    assert!(run::<Value>(lua, source).is_err(), "must raise: {source}");
}

#[test]
fn there_is_no_dynamic_code_and_no_file_access() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        is_true(&lua, r#"return typeof(loadstring) == "nil""#);
        for name in ["io", "package", "load", "dofile", "loadfile"] {
            is_true(&lua, &format!("return {name} == nil"));
        }
    });
}

#[test]
fn plugins_cannot_make_coroutines() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        is_true(
            &lua,
            "return coroutine.create == nil and coroutine.wrap == nil",
        );
        // Nor reach a thread the host made: a handler could resume another
        // handler's thread, running its code (and catching its errors) inside
        // itself.
        is_true(
            &lua,
            "return coroutine.running == nil and coroutine.resume == nil \
             and coroutine.close == nil and coroutine.status == nil",
        );
        is_true(&lua, r#"return type(coroutine.yield) == "function""#);
    });
}

#[test]
fn plugins_cannot_read_or_change_environments() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        // `getfenv` turns off Luau's safe-environment optimisations for the
        // state; `setfenv` rebinds the globals of the host's own Luau code.
        is_true(&lua, "return getfenv == nil and setfenv == nil");
    });
}

#[test]
fn require_reads_only_regular_files_of_a_bounded_size() {
    on_plugin_thread(|| async {
        let fx = fixture();
        std::fs::create_dir(fx.plugin.join("folder.luau")).unwrap();
        let big = format!(
            "-- {}\nreturn 1",
            "x".repeat(h7_plugin::limits::MAX_MODULE_BYTES as usize)
        );
        std::fs::write(fx.plugin.join("big.luau"), big).unwrap();
        let lua = build(&fx.plugin);
        raises(&lua, r#"return require("folder")"#);
        let error = run::<Value>(&lua, r#"return require("big")"#).unwrap_err();
        assert!(error.to_string().contains("too large"), "{error}");
    });
}

#[test]
fn os_and_debug_are_the_harmless_subsets() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        let keys = "local function keys(t) local k = {} for name in t do table.insert(k, name) end \
                    table.sort(k) return table.concat(k, ',') end ";
        assert_eq!(
            run::<String>(&lua, &format!("{keys} return keys(os)")).unwrap(),
            "clock,date,difftime,time"
        );
        assert_eq!(
            run::<String>(&lua, &format!("{keys} return keys(debug)")).unwrap(),
            "info,traceback"
        );
    });
}

#[test]
fn require_loads_modules_of_the_plugin_once() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        is_true(&lua, r#"return require("util").answer == 42"#);
        is_true(&lua, r#"return require("util") == require("util")"#);
        // A module in a subdirectory, requiring a module itself.
        is_true(
            &lua,
            r#"return require("sub/deep").util == require("util")"#,
        );
        raises(&lua, r#"return require("missing")"#);
    });
}

#[test]
fn an_error_inside_a_module_names_it() {
    on_plugin_thread(|| async {
        let fx = fixture();
        std::fs::write(
            fx.plugin.join("util.luau"),
            "local x = 1\nerror('broken on purpose')",
        )
        .unwrap();
        let lua = build(&fx.plugin);
        let error = run::<Value>(&lua, r#"return require("util")"#).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("util:2"), "{message}");
        assert!(message.contains("broken on purpose"), "{message}");
        // The failure is not cached as a module.
        raises(&lua, r#"return require("util")"#);
    });
}

#[test]
fn require_cannot_leave_the_plugin_directory() {
    on_plugin_thread(|| async {
        let fx = fixture();
        assert!(fx.root.join("secret.luau").is_file());
        let lua = build(&fx.plugin);
        for name in [
            "../secret",
            "sub/../../secret",
            "C:/Windows/win",
            "/etc/passwd",
            "\\\\host\\share\\x",
        ] {
            lua.globals().set("name", name).unwrap();
            let caught = run::<bool>(&lua, "return (pcall(require, name))").unwrap();
            assert!(!caught, "require({name:?}) must raise");
        }
        // The absolute path of the secret, in both spellings.
        let absolute = fx.root.join("secret").to_string_lossy().into_owned();
        for name in [absolute.replace('\\', "/"), absolute] {
            lua.globals().set("name", name.as_str()).unwrap();
            let caught = run::<bool>(&lua, "return (pcall(require, name))").unwrap();
            assert!(!caught, "require({name:?}) must raise");
        }
    });
}

#[cfg(unix)]
#[test]
fn require_does_not_follow_a_symlink_out_of_the_plugin_directory() {
    on_plugin_thread(|| async {
        let fx = fixture();
        std::os::unix::fs::symlink(fx.root.join("secret.luau"), fx.plugin.join("link.luau"))
            .unwrap();
        std::os::unix::fs::symlink(&fx.root, fx.plugin.join("up")).unwrap();
        let lua = build(&fx.plugin);
        raises(&lua, r#"return require("link")"#);
        raises(&lua, r#"return require("up/secret")"#);
    });
}

#[test]
fn bytecode_is_never_loaded() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        let bytecode = mlua::chunk::Compiler::new()
            .compile("return 1")
            .expect("compile");
        // Refused as bytecode, not merely unparsable as text.
        let error = sandbox::load_text(&lua, &bytecode, "=bytecode").unwrap_err();
        assert!(error.to_string().contains("binary chunk"), "{error}");
        let text = sandbox::load_text(&lua, b"return 1", "=text").expect("text loads");
        assert_eq!(text.call::<i64>(()).unwrap(), 1);
        // The same through `require`.
        std::fs::write(fx.plugin.join("binary.luau"), &bytecode).unwrap();
        let error = run::<Value>(&lua, r#"return require("binary")"#).unwrap_err();
        assert!(error.to_string().contains("binary chunk"), "{error}");
    });
}

#[test]
fn libraries_and_the_api_are_frozen() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        for source in [
            "string.rep = nil",
            r#"getmetatable("").__index = {}"#,
            r#"rawset(table, "insert", nil)"#,
            "h7.x = 1",
            "h7.log.info = nil",
        ] {
            raises(&lua, source);
        }
        is_true(&lua, r#"return string.rep("a", 2) == "aa""#);
        is_true(&lua, r#"return type(h7.log.info) == "function""#);
    });
}

#[test]
fn collectgarbage_only_counts() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        is_true(&lua, r#"return type(collectgarbage("count")) == "number""#);
        // It raises or returns; either way nothing was collected (the weak
        // table still holds its otherwise unreferenced value) and the state
        // stays usable.
        is_true(
            &lua,
            r#"local weak = setmetatable({}, { __mode = "v" })
               weak[1] = {}
               pcall(collectgarbage, "collect")
               pcall(collectgarbage)
               pcall(collectgarbage, "step", 100000)
               return weak[1] ~= nil"#,
        );
        assert_eq!(run::<i64>(&lua, "return 1 + 1").unwrap(), 2);
    });
}

#[test]
fn plugin_globals_last_and_stay_in_their_state() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let lua = build(&fx.plugin);
        run::<()>(&lua, "counter = 1").unwrap();
        assert_eq!(run::<i64>(&lua, "return counter").unwrap(), 1);
        // Modules of the plugin see them too.
        std::fs::write(fx.plugin.join("reader.luau"), "return counter").unwrap();
        assert_eq!(run::<i64>(&lua, r#"return require("reader")"#).unwrap(), 1);

        let second = build(&fx.plugin);
        is_true(&second, "return counter == nil");
    });
}

#[test]
fn two_states_share_nothing() {
    on_plugin_thread(|| async {
        let fx = fixture();
        // The first state's host changes a library and a global before the
        // sandbox closes; its plugin then sets what it still can.
        let (first, _gate) = sandbox::build(&fx.plugin, &[], 64 * MIB, |lua| {
            let string: Table = lua.globals().get("string")?;
            string.set("extra", 1)?;
            lua.globals().set("host_global", 1)?;
            tiny_api(lua)
        })
        .unwrap();
        is_true(&first, "return string.extra == 1 and host_global == 1");
        run::<()>(&first, "plugin_global = 1").unwrap();
        run::<()>(&first, r#"require("util").answer = 43"#).unwrap();

        let second = build(&fx.plugin);
        is_true(
            &second,
            "return string.extra == nil and host_global == nil and plugin_global == nil",
        );
        is_true(&second, r#"return require("util").answer == 42"#);
    });
}

/// A state with the whole API, as an instance will hold it (with a watch for
/// unresponsive polls; the time limits need none).
struct Plugin {
    lua: Lua,
    gate: Arc<Gate>,
    shim: Function,
    _watch: WatchGuard,
}

fn plugin(plugin_dir: &Path, memory_bytes: usize) -> Plugin {
    let cx = Rc::new(ApiContext {
        name: "test-plugin".into(),
        version: "0.0.1".into(),
        dir: plugin_dir.to_path_buf(),
        log: Box::new(|_, _| {}),
        registry: Default::default(),
        link: None,
        sends: Default::default(),
        tasks: Default::default(),
        ext: Default::default(),
        peers: None,
        system: Default::default(),
        grants: Rc::new(h7_plugin::permissions::Grants::none(
            "test-plugin",
            plugin_dir,
        )),
    });
    let mut shim = None;
    let (lua, gate) = sandbox::build(plugin_dir, &[], memory_bytes, |lua| {
        let prelude = api::install(lua, cx)?;
        shim = Some(prelude.invoke);
        Ok(prelude.h7)
    })
    .expect("build the state");
    let watch = Watchdog::global()
        .watch(&gate, Box::new(|| {}))
        .expect("watch the state");
    Plugin {
        lua,
        gate,
        shim: shim.expect("the API was installed"),
        _watch: watch,
    }
}

impl Plugin {
    /// Calls `source` as a handler, under a 20 s budget.
    async fn call(&self, source: &str) -> Result<MultiValue, HandlerError> {
        let f = sandbox::load_text(&self.lua, source.as_bytes(), "=main").expect("it compiles");
        let deadline = Instant::now() + Duration::from_secs(20);
        prelude::invoke(&self.lua, &self.gate, &self.shim, &f, (), deadline).await
    }

    async fn works(&self) {
        let values = self.call("return 1 + 1").await.expect("the state works");
        assert_eq!(values.front().and_then(Value::as_i64), Some(2));
    }
}

const EAT_MEMORY: &str =
    r#"local t = {} while true do t[#t + 1] = string.rep("x", 1024) .. #t end"#;

#[test]
fn a_plugin_that_eats_memory_is_stopped() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        for _ in 0..3 {
            let result = plugin.call(EAT_MEMORY).await;
            assert!(matches!(result, Err(HandlerError::Memory)), "{result:?}");
            // The heap was collected: the next call works.
            assert!(plugin.lua.used_memory() < 2 * MIB);
            plugin.works().await;
        }
    });
}

#[test]
fn a_plugin_can_catch_its_own_out_of_memory() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        for _ in 0..3 {
            let source = format!("return (pcall(function() {EAT_MEMORY} end))");
            // Whether `pcall` itself can still allocate to catch the error
            // depends on the allocator: either the plugin sees `false`, or the
            // error reaches the host as a memory fault. Both leave the state usable.
            match plugin.call(&source).await {
                Ok(values) => {
                    assert_eq!(values.front(), Some(&Value::Boolean(false)));
                    // The plugin caught the error and its garbage is still on the heap: without
                    // a collection, even compiling the next chunk can run out of memory.
                    plugin.lua.gc_collect().expect("collect");
                }
                Err(error) => assert!(matches!(error, HandlerError::Memory), "{error:?}"),
            }
            plugin.works().await;
        }
    });
}

#[test]
fn one_huge_allocation_is_a_memory_error_not_a_hang() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        let started = Instant::now();
        let result = plugin.call(r#"return #string.rep("x", 1e9)"#).await;
        assert!(matches!(result, Err(HandlerError::Memory)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        plugin.works().await;
        // The same from a host function that allocates in the plugin's heap.
        let result = plugin
            .call(r#"local big = string.rep("[1,2,3,4],", 150000) return h7.json.decode("[" .. big .. "0]")"#)
            .await;
        assert!(matches!(result, Err(HandlerError::Memory)), "{result:?}");
        plugin.works().await;
    });
}

#[test]
fn a_fresh_state_with_the_api_is_small() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        let used = plugin.lua.used_memory();
        assert!(used < MIB, "a fresh state uses {used} bytes");
    });
}

#[test]
fn the_api_is_frozen_all_the_way_down() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        for source in [
            "h7.x = 1",
            "h7.null = nil",
            "h7.log.info = nil",
            "h7.json.encode = nil",
            "h7.plugin.name = 'other'",
            "getmetatable(h7.json.array()).__index = {}",
            "setmetatable(h7.json.array(), nil)",
            "getfenv(h7.sleep).pcall = nil",
        ] {
            let result = plugin.call(source).await;
            assert!(
                matches!(result, Err(HandlerError::Raised { .. })),
                "{source}: {result:?}"
            );
        }
        plugin.works().await;
    });
}

#[test]
fn a_module_required_by_a_handler_shares_the_plugin_s_globals() {
    on_plugin_thread(|| async {
        let fx = fixture();
        std::fs::write(
            fx.plugin.join("setter.luau"),
            "from_module = (from_main or 0) + 1 return {}",
        )
        .unwrap();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        let values = plugin
            .call(r#"from_main = 41 require("setter") return from_module"#)
            .await
            .expect("the handler runs");
        assert_eq!(values.front().and_then(Value::as_i64), Some(42));
        let values = plugin.call("return from_module").await.unwrap();
        assert_eq!(values.front().and_then(Value::as_i64), Some(42));
    });
}

#[test]
fn no_closure_keeps_the_state_alive() {
    on_plugin_thread(|| async {
        let fx = fixture();
        let plugin = plugin(&fx.plugin, 8 * MIB);
        // Use what registers closures lazily, too.
        plugin
            .call(r#"require("util") h7.sleep(1) print(h7.json.encode({ h7.now() })) pcall(error, "x")"#)
            .await
            .expect("the handler runs");
        let weak = plugin.lua.weak();
        let Plugin {
            lua,
            gate,
            shim,
            _watch,
        } = plugin;
        drop(shim);
        drop(lua);
        assert!(
            weak.try_upgrade().is_none(),
            "something still holds the state"
        );
        // Only this test's handle is left of the gate: the interrupt
        // closure went with the state.
        drop(_watch);
        assert_eq!(Arc::strong_count(&gate), 1);
    });
}

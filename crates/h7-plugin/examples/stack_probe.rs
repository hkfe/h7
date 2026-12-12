//! Child process of `tests/stack.rs`: runs one piece of Luau that recurses
//! as deep as it can, on a plugin thread, and prints `survived`.
//!
//! Whatever Luau makes of the case (a value, an error, a timeout) is fine.
//! What must not happen is a native stack overflow, which kills the process
//! before it prints anything.
//!
//! Usage: `stack_probe <case index>`.

// A test fixture: a failed expectation is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::rc::Rc;
use std::time::{Duration, Instant};

use h7_plugin::api::{self, ApiContext};
use h7_plugin::convert::from_lua;
use h7_plugin::gate::Watchdog;
use h7_plugin::thread::spawn_plugin_thread;
use h7_plugin::{prelude, sandbox};
use mlua::{Function, MultiValue, Value};

const MEMORY_BYTES: usize = 256 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(30);

fn source(case: usize) -> String {
    let fixed = match case {
        0 => "local function f(n) return 1 + f(n + 1) end return f(1)",
        1 => "local function f() return pcall(f) end return f()",
        2 => {
            "local t = {} setmetatable(t, { __index = function(s, k) return s[k .. \"x\"] end }) return t.a"
        }
        3 => {
            "local function f() table.sort({3, 2, 1}, function(a, b) f() return a < b end) end f()"
        }
        4 => "local function f() return (string.gsub(\"a\", \"a\", f)) end return f()",
        5 => {
            "local t = setmetatable({}, {}) getmetatable(t).__tostring = function(s) return tostring(s) end return tostring(t)"
        }
        6 => "local function f() return call_it(f) end return f()",
        7 => return format!("return {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        8 => return format!("return {}{}", "{".repeat(100_000), "}".repeat(100_000)),
        9 => "local t = {} local c = t for i = 1, 100000 do c.x = {} c = c.x end return to_json(t)",
        10 => "return string.find(\"x\", string.rep(\"(\", 100000))",
        11 => "return string.find(string.rep(\"a\", 200000), string.rep(\"a?\", 200000))",
        other => panic!("no case {other}"),
    };
    fixed.to_owned()
}

fn main() {
    let case: usize = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .expect("usage: stack_probe <case index>");
    let source = source(case);
    let dir = std::env::temp_dir();

    let thread = spawn_plugin_thread("probe", move || async move {
        let cx = Rc::new(ApiContext {
            name: "probe".into(),
            version: "0.0.0".into(),
            dir: dir.clone(),
            data_dir: dir.clone(),
            log: Box::new(|_, _| {}),
        });
        let mut shim = None;
        let (lua, gate) = sandbox::build(&dir, MEMORY_BYTES, |lua| {
            let prelude = api::install(lua, cx)?;
            // Rust between two Luau frames, as every host function that
            // takes a callback is.
            let call_it = lua.create_function(|_, f: Function| f.call::<MultiValue>(()))?;
            lua.globals().set("call_it", call_it)?;
            let to_json = lua.create_function(|lua, value: Value| {
                from_lua::<serde_json::Value>(lua, value)
                    .map(|_| true)
                    .map_err(mlua::Error::runtime)
            })?;
            lua.globals().set("to_json", to_json)?;
            shim = Some(prelude.invoke);
            Ok(prelude.h7)
        })
        .expect("build the state");
        let shim = shim.expect("the API was installed");
        let _watch = Watchdog::global().watch(&gate, Box::new(|| {}));

        let outcome = match sandbox::load_text(&lua, source.as_bytes(), "=probe") {
            Ok(f) => {
                let deadline = Instant::now() + BUDGET;
                match prelude::invoke(&lua, &gate, &shim, &f, (), deadline).await {
                    Ok(values) => format!("returned {} values", values.len()),
                    Err(error) => {
                        let mut text = format!("{error:?}");
                        text.truncate(200);
                        format!("failed: {text}")
                    }
                }
            }
            Err(error) => {
                let mut text = error.to_string();
                text.truncate(200);
                format!("did not compile: {text}")
            }
        };
        eprintln!("case {case}: {outcome}");
    })
    .expect("spawn the plugin thread");
    thread.join().expect("the plugin thread ended cleanly");
    println!("survived");
}

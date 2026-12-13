//! Child process of `tests/stack.rs`: runs one piece of Luau that recurses
//! as deep as it can, on a plugin thread, and prints `survived`.
//!
//! Whatever Luau makes of the case (a value, an error, a timeout) is fine.
//! What must not happen is a native stack overflow, which kills the process
//! before it prints anything. The recursive cases record how deep they got
//! in the global `depth`, and the probe reports it: a case that stopped at
//! depth 1 proved nothing.
//!
//! Usage: `stack_probe <case index>`.

// A test fixture: a failed expectation is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use h7_plugin::api::{self, ApiContext};
use h7_plugin::convert::from_lua;
use h7_plugin::thread::spawn_plugin_thread;
use h7_plugin::{prelude, sandbox};
use mlua::{Function, MultiValue, Value};

const MEMORY_BYTES: usize = 256 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(30);
/// Modules in the chain of case 12: more than Luau's limit of nested C calls.
const MODULES: usize = 400;

fn source(case: usize) -> String {
    let fixed = match case {
        0 => "local function f(n) depth = n return 1 + f(n + 1) end return f(1)",
        1 => "local n = 0 local function f() n += 1 depth = n return pcall(f) end return f()",
        2 => {
            "local n = 0 local t = {} setmetatable(t, { __index = function(s, k) n += 1 depth = n \
             return s[k .. \"x\"] end }) return t.a"
        }
        3 => {
            "local n = 0 local function f() n += 1 depth = n \
             table.sort({3, 2, 1}, function(a, b) f() return a < b end) end f()"
        }
        4 => {
            "local n = 0 local function f() n += 1 depth = n return (string.gsub(\"a\", \"a\", f)) end \
             return f()"
        }
        5 => {
            "local n = 0 local t = setmetatable({}, {}) getmetatable(t).__tostring = function(s) \
             n += 1 depth = n return tostring(s) end return tostring(t)"
        }
        6 => "local n = 0 local function f() n += 1 depth = n return call_it(f) end return f()",
        7 => return format!("return {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        8 => return format!("return {}{}", "{".repeat(100_000), "}".repeat(100_000)),
        9 => "local t = {} local c = t for i = 1, 100000 do c.x = {} c = c.x end return to_json(t)",
        10 => "return string.find(\"x\", string.rep(\"(\", 100000))",
        11 => "return string.find(string.rep(\"a\", 200000), string.rep(\"a?\", 200000))",
        // A chain of distinct modules, each requiring the next (written by `write_modules`).
        12 => "return require(\"m1\")",
        // Rust (the log line) -> Luau (`__tostring`) -> Rust (the log line) -> ...
        13 => {
            "local n = 0 local t = setmetatable({}, { __tostring = function(s) n += 1 depth = n \
             h7.log.info(s) return \"x\" end }) h7.log.info(t)"
        }
        other => panic!("no case {other}"),
    };
    fixed.to_owned()
}

fn write_modules(dir: &Path) {
    for i in 1..=MODULES {
        let body = if i == MODULES {
            format!("depth = {i} return {i}")
        } else {
            format!("depth = {i} return require(\"m{}\")", i + 1)
        };
        std::fs::write(dir.join(format!("m{i}.luau")), body).unwrap();
    }
}

/// `text` cut to at most `max` bytes, on a character boundary.
fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

fn main() {
    let case: usize = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .expect("usage: stack_probe <case index>");
    let source = source(case);
    let dir = tempfile::tempdir().expect("a temporary plugin directory");
    if case == 12 {
        write_modules(dir.path());
    }
    let dir_path = dir.path().to_path_buf();

    let thread = spawn_plugin_thread("probe", move || async move {
        let dir = dir_path;
        let cx = Rc::new(ApiContext {
            name: "probe".into(),
            version: "0.0.0".into(),
            dir: dir.clone(),
            log: Box::new(|_, _| {}),
            registry: Default::default(),
            link: None,
            sends: Default::default(),
            tasks: Default::default(),
            ext: Default::default(),
            peers: None,
            system: Default::default(),
            grants: Rc::new(h7_plugin::permissions::Grants::none("probe", &dir)),
        });
        let mut shim = None;
        let (lua, gate) = sandbox::build(&dir, &[], MEMORY_BYTES, |lua| {
            let prelude = api::install(lua, cx)?;
            // Rust between two Luau frames, as every host function that
            // takes a callback is.
            let call_it = api::host_fn(lua, |_, f: Function| f.call::<MultiValue>(()))?;
            lua.globals().set("call_it", call_it)?;
            let to_json = api::host_fn(lua, |lua, value: Value| {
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

        let outcome = match sandbox::load_text(&lua, source.as_bytes(), "=probe") {
            Ok(f) => {
                let deadline = Instant::now() + BUDGET;
                match prelude::invoke(&lua, &gate, &shim, &f, (), deadline).await {
                    Ok(values) => format!("returned {} values", values.len()),
                    Err(error) => format!("failed: {}", cut(format!("{error:?}"), 200)),
                }
            }
            Err(error) => format!("did not compile: {}", cut(error.to_string(), 200)),
        };
        let depth = match sandbox::load_text(&lua, b"return depth", "=depth") {
            Ok(f) => {
                match prelude::invoke(&lua, &gate, &shim, &f, (), Instant::now() + BUDGET).await {
                    Ok(values) => match values.front() {
                        Some(Value::Integer(depth)) => depth.to_string(),
                        _ => "-".to_owned(),
                    },
                    Err(_) => "?".to_owned(),
                }
            }
            Err(_) => "?".to_owned(),
        };
        eprintln!("case {case}: depth {depth}, {outcome}");
    })
    .expect("spawn the plugin thread");
    thread.join().expect("the plugin thread ended cleanly");
    drop(dir);
    println!("survived");
}

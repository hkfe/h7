//! Windows on a real hub: a window that says hello or goes away is seen
//! without any other thread activity.

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use mlua::{Lua, Value};

use super::SERVICE;
use crate::services::api::{Grant, WindowsHost};

/// Waits up to 5 s for `done`.
fn until(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

#[test]
fn a_window_that_connects_or_leaves_is_seen_at_once() {
    let home = tempfile::tempdir().unwrap();
    let h7 = home.path().join("h7");
    std::fs::create_dir_all(&h7).unwrap();
    let core = h7_core::Core::new(
        h7.clone(),
        home.path().join("claude"),
        std::sync::Arc::new(crate::backends::Drivers),
    )
    .unwrap();
    let hub = crate::hub::Hub::new(
        core,
        &crate::kept::Held::default(),
        h7_lua::StoreBook::new(&h7),
    );
    let windows = hub.plugins_v2.core().windows.clone();
    let lua = Lua::new();
    let grant = Grant::new("demo").with(SERVICE, &["drive"]);
    let t = lua.create_table().unwrap();
    for name in ["Opened", "Closed"] {
        let signal = windows.signal(&lua, &grant, name.into()).unwrap();
        t.set(name, signal).unwrap();
    }
    lua.globals().set("Windows", t).unwrap();
    lua.load(
        "seen = {}
         Windows.Opened:Connect(function(w) table.insert(seen, 'open ' .. w.Id) end)
         Windows.Closed:Connect(function(w) table.insert(seen, 'close ' .. w.Id .. ' ' .. tostring(w.Open:Get())) end)",
    )
    .exec()
    .unwrap();
    let get = |id: f64| windows.get(&lua, &grant, id).unwrap();

    let view = serde_json::json!({"components":["Text"]});
    let (window, _lines) = crate::conn::testing::window(1, &["view"], view);
    hub.greet(&window);
    assert!(
        until(|| !matches!(get(1.0), Value::Nil)),
        "Get(1) after greet"
    );
    assert!(windows.pump(&lua, &grant).is_empty());
    let Value::Table(w) = get(1.0) else {
        panic!("no window 1")
    };
    lua.globals().set("w", w).unwrap();
    assert!(lua.load("return w.Open:Get()").eval::<bool>().unwrap());

    window.leave();
    hub.disconnect(1);
    assert!(
        until(|| !lua.load("return w.Open:Get()").eval::<bool>().unwrap()),
        "Open after disconnect"
    );
    assert!(windows.pump(&lua, &grant).is_empty());
    assert!(matches!(get(1.0), Value::Nil));
    // A closed window's drive methods do nothing.
    lua.load("w:Compose('after close')").exec().unwrap();
    let seen: Vec<String> = lua.load("return seen").eval().unwrap();
    assert_eq!(seen, ["open 1", "close 1 false"]);
}

#[test]
fn what_a_window_says_of_its_user_is_seen_at_once() {
    let home = tempfile::tempdir().unwrap();
    let h7 = home.path().join("h7");
    std::fs::create_dir_all(&h7).unwrap();
    let core = h7_core::Core::new(
        h7.clone(),
        home.path().join("claude"),
        std::sync::Arc::new(crate::backends::Drivers),
    )
    .unwrap();
    let hub = crate::hub::Hub::new(
        core,
        &crate::kept::Held::default(),
        h7_lua::StoreBook::new(&h7),
    );
    let windows = hub.plugins_v2.core().windows.clone();
    let lua = Lua::new();
    let grant = Grant::new("demo");
    let t = lua.create_table().unwrap();
    t.set("Focused", windows.focused(&lua, &grant).unwrap())
        .unwrap();
    lua.globals().set("Windows", t).unwrap();
    let view = serde_json::json!({"components":["Text"]});
    let caps = ["view", "window.state"];
    let (one, _one_lines) = crate::conn::testing::window(1, &caps, view.clone());
    let (two, _two_lines) = crate::conn::testing::window(2, &caps, view);
    hub.greet(&one);
    hub.greet(&two);
    let eval_id = || {
        lua.load("local w = Windows.Focused:Get() return w and w.Id or 0")
            .eval::<u64>()
            .unwrap()
    };
    // Nothing said yet: focused, idle 0, and the window that came last.
    assert!(until(|| eval_id() == 2), "Focused before any input");
    let Value::Table(w1) = windows.get(&lua, &grant, 1.0).unwrap() else {
        panic!("no window 1")
    };
    lua.globals().set("w1", w1).unwrap();
    assert!(lua.load("return w1.Focused:Get()").eval::<bool>().unwrap());
    assert_eq!(lua.load("return w1.IdleMs:Get()").eval::<u64>().unwrap(), 0);

    // Window 1 had a key a minute ago; window 2's terminal lost the focus.
    hub.window_state(&one, None, Some(60_000));
    hub.window_state(&two, Some(false), None);
    assert!(until(|| eval_id() == 1), "Focused after window 2 blurred");
    let idle = lua.load("return w1.IdleMs:Get()").eval::<u64>().unwrap();
    assert!((60_000..120_000).contains(&idle), "IdleMs {idle}");

    // A key now in window 2, back in focus, makes it the focused one.
    hub.window_state(&two, Some(true), Some(0));
    assert!(until(|| eval_id() == 2), "Focused after window 2's key");
    one.leave();
    two.leave();
    hub.disconnect(1);
    hub.disconnect(2);
}

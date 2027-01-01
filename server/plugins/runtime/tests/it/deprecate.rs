//! `h7:Deprecate(name, use, removal)` (plugin API v3 spec 16.5): a plugin
//! deprecates its own exports as the schema deprecates a call, and each
//! caller gets one warning in the plugin's log.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use h7_plugins_runtime::bridge::{self, LocalFn};
use h7_plugins_runtime::faults::Level;
use h7_plugins_runtime::outbox::{Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Print, Vm, VmConfig};
use h7_plugins_runtime::stdlib::deprecation;
use h7_plugins_runtime::{exports, future};

type Lines = Arc<Mutex<Vec<(Level, String)>>>;

/// A VM with a log, `Plugins` and an outbox.
fn vm() -> (Vm, Lines, tokio::sync::mpsc::Receiver<Outgoing>) {
    let lines: Lines = Arc::default();
    let seen = Arc::clone(&lines);
    let print: Print = Arc::new(move |level: Level, text: &str| {
        seen.lock().unwrap().push((level, text.to_string()));
    });
    let find = exports::no_interfaces();
    let locals: Vec<(&'static str, LocalFn)> =
        vec![("Plugins", exports::plugins_local(BTreeSet::new(), find))];
    let config = VmConfig::new(Budgets::default())
        .with_get_service(bridge::get_service(BTreeSet::new(), locals))
        .with_print(print);
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, rx) = Outbox::channel(64);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    (vm, lines, rx)
}

fn warned(lines: &Lines) -> Vec<String> {
    let lines = lines.lock().unwrap();
    assert!(lines.iter().all(|(level, _)| *level == Level::Warn));
    lines.iter().map(|(_, text)| text.clone()).collect()
}

#[test]
fn each_place_that_calls_a_deprecated_function_is_warned_once() {
    let (mut vm, lines, _rx) = vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"local function Old()
    h7:Deprecate("Old", "New", "2.0")
end
for _ = 1, 3 do
    Old()
end
Old()
"#,
    )
    .unwrap();
    assert_eq!(
        warned(&lines),
        [
            deprecation("Old", Some("New"), "2.0", "init.luau:5"),
            deprecation("Old", Some("New"), "2.0", "init.luau:7"),
        ]
    );
    assert_eq!(
        warned(&lines)[0],
        "Old is deprecated and goes away in 2.0: use New (called from init.luau:5)"
    );
}

#[test]
fn use_may_be_nil_and_each_name_is_its_own() {
    let (mut vm, lines, _rx) = vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"local function A() h7:Deprecate("A", nil, "3.0") end
local function B() h7:Deprecate("B", "C", "3.0") end
local function both() A() B() end
both()
both()
"#,
    )
    .unwrap();
    assert_eq!(
        warned(&lines),
        [
            "A is deprecated and goes away in 3.0 (called from init.luau:3)".to_string(),
            deprecation("B", Some("C"), "3.0", "init.luau:3"),
        ]
    );
}

#[test]
fn bad_arguments_are_refused() {
    let (mut vm, lines, _rx) = vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"
assert(not pcall(h7.Deprecate, "Old", "New", "2.0"))
assert(not pcall(function() h7:Deprecate(1, "New", "2.0") end))
assert(not pcall(function() h7:Deprecate("", "New", "2.0") end))
assert(not pcall(function() h7:Deprecate("Old", 5, "2.0") end))
assert(not pcall(function() h7:Deprecate("Old", "New") end))
assert(not pcall(function() h7:Deprecate("Old", "New", "") end))
"#,
    )
    .unwrap();
    assert!(warned(&lines).is_empty());
}

#[test]
fn an_export_another_plugin_calls_warns_that_plugin_once() {
    let (mut vm, lines, _rx) = vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"h7:GetService("Plugins"):Export({
    Old = function()
        h7:Deprecate("Old", "New", "2.0")
        return 1
    end,
})
"#,
    )
    .unwrap();
    for (id, caller) in [(1, "notes"), (2, "notes"), (3, "chats")] {
        vm.run(Entry::Event, |lua| {
            exports::serve_for(lua, id, "Old", "[]", 0, Some(caller))
        })
        .unwrap();
        vm.deliver();
    }
    assert_eq!(
        warned(&lines),
        [
            deprecation("Old", Some("New"), "2.0", "plugin notes"),
            deprecation("Old", Some("New"), "2.0", "plugin chats"),
        ]
    );
}

#[test]
fn without_a_log_deprecate_does_nothing() {
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"h7:Deprecate("Old", "New", "2.0")"#,
    )
    .unwrap();
}

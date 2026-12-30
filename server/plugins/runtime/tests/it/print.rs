//! A plugin's `print` and `warn` (VmConfig::with_print): each call hands
//! one line, redacted, to the host at info or warn.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use h7_plugins_runtime::faults::Level;
use h7_plugins_runtime::rt::{Budgets, Entry, Print, Vm, VmConfig};
use h7_plugins_runtime::scrub::{REDACT_BYTES, redact};
use mlua::Value;

type Lines = Arc<Mutex<Vec<(Level, String)>>>;

fn printing_vm() -> (Vm, Lines) {
    let lines: Lines = Arc::default();
    let seen = Arc::clone(&lines);
    let print: Print = Arc::new(move |level: Level, text: &str| {
        seen.lock().unwrap().push((level, text.to_string()));
    });
    let vm = Vm::new("p", VmConfig::new(Budgets::default()).with_print(print)).unwrap();
    (vm, lines)
}

#[test]
fn print_and_warn_hand_their_line_to_the_host() {
    let (mut vm, lines) = printing_vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"
        local shown = setmetatable({}, { __tostring = function() return "shown" end })
        print("hi", 1, nil, true, shown)
        warn("careful")
        print()
        "#,
    )
    .unwrap();
    assert_eq!(
        *lines.lock().unwrap(),
        [
            (Level::Info, "hi\t1\tnil\ttrue\tshown".to_string()),
            (Level::Warn, "careful".to_string()),
            (Level::Info, String::new()),
        ]
    );
}

#[test]
fn a_printed_secret_is_redacted() {
    let (mut vm, lines) = printing_vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"print("key ghp_0123456789abcdefghijklmnopqrstuvwxyz in C:\\Users\\ann\\x")"#,
    )
    .unwrap();
    let lines = lines.lock().unwrap();
    let (level, text) = &lines[0];
    assert_eq!(*level, Level::Info);
    assert!(text.starts_with("key <"), "{text}");
    assert!(!text.contains("ghp_") && !text.contains("ann"), "{text}");
}

#[test]
fn without_a_host_print_is_luaus_own_and_warn_is_nil() {
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    let warn = vm
        .run(Entry::Load, |lua| lua.globals().get::<Value>("warn"))
        .unwrap();
    assert!(warn.is_nil());
}

#[test]
fn redact_reads_a_bounded_text() {
    let long = "a ".repeat(REDACT_BYTES);
    assert_eq!(redact(&long).len(), REDACT_BYTES);
    // A cut never splits a character.
    let wide = "€".repeat(REDACT_BYTES);
    assert!(redact(&wide).len() <= REDACT_BYTES);
}

//! A plugin's `print`, `warn` and `Log` (VmConfig::with_print): each call
//! hands one line, redacted and rate-capped, to the host at its level.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_plugins_runtime::bridge::{self, LocalFn};
use h7_plugins_runtime::faults::{FaultBook, Level};
use h7_plugins_runtime::log::{self, LINE_BYTES, LINES_PER_MINUTE, RATE_WINDOW, Sink};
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
    let locals: Vec<(&'static str, LocalFn)> = vec![("Log", log::local())];
    let config = VmConfig::new(Budgets::default())
        .with_get_service(bridge::get_service(Default::default(), locals))
        .with_print(print);
    let vm = Vm::new("p", config).unwrap();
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

#[test]
fn log_writes_at_its_level_with_its_fields() {
    let (mut vm, lines) = printing_vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"
        local Log = h7:GetService("Log")
        Log:Info("ready")
        Log:Warn("slow", { host = "api" })
        Log:Error("failed", { step = "push", value = "fake-hidden-value" })
        "#,
    )
    .unwrap();
    let lines = lines.lock().unwrap();
    assert_eq!(lines[0], (Level::Info, "ready".to_string()));
    assert_eq!(
        lines[1],
        (Level::Warn, r#"slow {"host":"api"}"#.to_string())
    );
    let (level, text) = &lines[2];
    assert_eq!(*level, Level::Error);
    // `value` holds a secret in an H7 message (SetRequest.value).
    assert!(text.contains(r#""value":"[secret]""#), "{text}");
    assert!(text.contains(r#""step":"push""#), "{text}");
    assert!(!text.contains("fake-hidden-value"), "{text}");
}

#[test]
fn log_writes_an_error_value_as_its_code_message_and_fix() {
    let (mut vm, lines) = printing_vm();
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"
        local Log = h7:GetService("Log")
        Log:Error({ code = "p/no_repo", message = "no repo here", fix = "run git init" })
        Log:Warn({ code = "h7/denied", message = "denied" }, { step = "push" })
        "#,
    )
    .unwrap();
    let lines = lines.lock().unwrap();
    assert_eq!(
        lines[0],
        (
            Level::Error,
            "p/no_repo: no repo here; fix: run git init".to_string()
        )
    );
    assert_eq!(
        lines[1],
        (
            Level::Warn,
            r#"h7/denied: denied {"step":"push"}"#.to_string()
        )
    );
}

#[test]
fn log_refuses_a_bad_message_or_fields_and_a_dot_call() {
    let (mut vm, lines) = printing_vm();
    for (source, says) in [
        (r#"h7:GetService("Log"):Info(5)"#, "message as a string"),
        (
            r#"h7:GetService("Log"):Info({ code = "x" })"#,
            "a code and a message",
        ),
        (r#"h7:GetService("Log"):Info("x", 5)"#, "fields as a table"),
        (
            r#"h7:GetService("Log"):Info("x", { f = function() end })"#,
            "JSON data",
        ),
        (r#"h7:GetService("Log").Info("x")"#, "with a colon"),
    ] {
        let err = vm.exec(Entry::Load, "init.luau", source).unwrap_err();
        assert!(err.to_string().contains(says), "{source}: {err}");
    }
    assert!(lines.lock().unwrap().is_empty());
}

#[test]
fn a_burst_past_the_minute_cap_is_dropped() {
    let (mut vm, lines) = printing_vm();
    vm.exec(Entry::Load, "init.luau", "for i = 1, 250 do print(i) end")
        .unwrap();
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), LINES_PER_MINUTE as usize);
    assert_eq!(lines.last().unwrap().1, LINES_PER_MINUTE.to_string());
}

#[test]
fn the_next_minute_starts_with_the_dropped_count() {
    let seen: Lines = Arc::default();
    let into = Arc::clone(&seen);
    let print: Print = Arc::new(move |level: Level, text: &str| {
        into.lock().unwrap().push((level, text.to_string()));
    });
    let start = Instant::now();
    let at = Arc::new(Mutex::new(start));
    let clock = Arc::clone(&at);
    let sink = Sink::with_clock(print, Arc::new(move || *clock.lock().unwrap()));
    for i in 0..300 {
        sink.line(Level::Info, &i.to_string());
    }
    assert_eq!(seen.lock().unwrap().len(), LINES_PER_MINUTE as usize);
    // Just inside the minute: still dropped.
    *at.lock().unwrap() = start + RATE_WINDOW - Duration::from_millis(1);
    sink.line(Level::Info, "late");
    assert_eq!(seen.lock().unwrap().len(), LINES_PER_MINUTE as usize);
    *at.lock().unwrap() = start + RATE_WINDOW;
    sink.line(Level::Error, "next");
    let seen = seen.lock().unwrap();
    let tail: Vec<_> = seen[LINES_PER_MINUTE as usize..].to_vec();
    assert_eq!(
        tail,
        [
            (
                Level::Warn,
                "dropped 101 lines: more than 200 a minute".to_string()
            ),
            (Level::Error, "next".to_string()),
        ]
    );
}

#[test]
fn a_plugin_line_keeps_two_kilobytes() {
    let mut book = FaultBook::new("p");
    book.write_plugin(Level::Info, &"a".repeat(LINE_BYTES + 10));
    assert_eq!(book.take_new()[0].text.len(), LINE_BYTES);
    // A cut never splits a character.
    book.write_plugin(Level::Info, &"\u{20ac}".repeat(LINE_BYTES));
    let text = &book.take_new()[0].text;
    assert!(text.len() <= LINE_BYTES && text.chars().all(|c| c == '\u{20ac}'));
}

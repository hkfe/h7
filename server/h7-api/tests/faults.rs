//! Faults and reporting (design spec 7.1 and 7.4): each plugin's fault
//! book turns it off after 5 errors in 60 s or 3 timeouts, reloads it
//! once after out-of-memory, shows one notice when it turns off, rate
//! limits its problems and keeps a log ring that never holds an error's
//! text.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use h7_api::rt::faults::{
    ERROR_LIMIT, ERROR_WINDOW, FaultBook, LINE_CHARS, LOG_LINES, Level, OOM_WINDOW, PROBLEMS_KEPT,
    PROBLEMS_SHOWN, PROBLEMS_WINDOW, Problem, Stamps, TIMEOUT_LIMIT, Verdict, error_line,
};
use h7_api::rt::{Budgets, Entry, Fault, Vm, VmConfig};

fn stamps(at: u64) -> Stamps {
    vec![(
        PathBuf::from("git/init.luau"),
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(at)),
    )]
}

fn error(text: &str) -> Fault {
    Fault::Error(text.to_string())
}

fn timeout() -> Fault {
    Fault::Timeout {
        budget: Duration::from_millis(200),
        file: Some("git/init.luau".into()),
    }
}

fn problem(code: &str) -> Problem {
    Problem {
        code: code.into(),
        level: Level::Warn,
        message: "no repository here".into(),
        help: None,
        shown: false,
        at: SystemTime::now(),
    }
}

const OFF: &str = "git turned off after repeated errors · l for log";

#[test]
fn five_errors_in_a_minute_turn_the_plugin_off_with_one_notice() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for n in 0..ERROR_LIMIT - 1 {
        let at = start + Duration::from_secs(n as u64);
        assert_eq!(
            book.record(&error("init.luau:3: boom"), || stamps(1), at),
            Verdict::Logged
        );
    }
    assert!(!book.is_off());
    let verdict = book.record(
        &error("init.luau:3: boom"),
        || stamps(1),
        start + Duration::from_secs(10),
    );
    assert_eq!(verdict, Verdict::Off(OFF.into()));
    assert!(book.is_off());
    // Off already: no second notice.
    assert_eq!(
        book.record(&error("x"), || stamps(1), start + Duration::from_secs(11)),
        Verdict::Ignored
    );
}

#[test]
fn errors_spread_over_more_than_a_minute_do_not() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for n in 0..ERROR_LIMIT * 3 {
        let at = start + (ERROR_WINDOW / 2) * n as u32;
        assert_eq!(
            book.record(&error("boom"), || stamps(1), at),
            Verdict::Logged
        );
    }
    assert!(!book.is_off());
}

#[test]
fn three_timeouts_turn_the_plugin_off() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for n in 0..TIMEOUT_LIMIT - 1 {
        let at = start + Duration::from_secs(3600 * n as u64);
        assert_eq!(book.record(&timeout(), || stamps(1), at), Verdict::Logged);
    }
    let at = start + Duration::from_secs(3600 * 9);
    assert_eq!(
        book.record(&timeout(), || stamps(1), at),
        Verdict::Off(OFF.into())
    );
    assert!(
        book.log()
            .iter()
            .any(|l| l == "timeout: git/init.luau (200 ms)")
    );
}

#[test]
fn failed_export_calls_and_dead_vms_do_not_count() {
    let mut book = FaultBook::new("git");
    let now = Instant::now();
    for _ in 0..ERROR_LIMIT * 2 {
        assert_eq!(
            book.record(
                &Fault::CallError("init.luau:9: bad input".into()),
                || stamps(1),
                now
            ),
            Verdict::Logged
        );
        assert_eq!(
            book.record(&Fault::Dead, || stamps(1), now),
            Verdict::Ignored
        );
    }
    assert!(!book.is_off());
    assert_eq!(book.log().back().unwrap(), "call error: init.luau:9");
}

#[test]
fn out_of_memory_reloads_once_then_turns_off_within_ten_minutes() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    assert_eq!(
        book.record(&Fault::OutOfMemory, || stamps(1), start),
        Verdict::Reload
    );
    assert!(!book.is_off());
    let again = start + OOM_WINDOW - Duration::from_secs(1);
    assert_eq!(
        book.record(&Fault::OutOfMemory, || stamps(1), again),
        Verdict::Off(OFF.into())
    );
    assert!(book.is_off());
}

#[test]
fn out_of_memory_ten_minutes_apart_reloads_each_time() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for n in 0..4u32 {
        let at = start + (OOM_WINDOW + Duration::from_secs(1)) * n;
        assert_eq!(
            book.record(&Fault::OutOfMemory, || stamps(1), at),
            Verdict::Reload
        );
    }
}

#[test]
fn a_crash_of_the_vm_counts_as_out_of_memory_does() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    assert_eq!(
        book.record(
            &Fault::Panic("index out of bounds".into()),
            || stamps(1),
            start
        ),
        Verdict::Reload
    );
    assert_eq!(
        book.record(
            &Fault::OutOfMemory,
            || stamps(1),
            start + Duration::from_secs(5)
        ),
        Verdict::Off(OFF.into())
    );
    // A host panic's text is not the plugin's: the log still leaves it out.
    assert!(
        book.log()
            .iter()
            .all(|l| !l.contains("index out of bounds"))
    );
}

#[test]
fn an_off_plugin_comes_back_when_its_files_change() {
    let mut book = FaultBook::new("git");
    let now = Instant::now();
    for _ in 0..TIMEOUT_LIMIT {
        book.record(&timeout(), || stamps(1), now);
    }
    assert!(book.is_off());
    assert!(!book.retry(&stamps(1)), "same files: stays off");
    assert!(book.is_off());
    assert!(book.retry(&stamps(2)), "edited: on again");
    assert!(!book.is_off());
    // With a clean record.
    for _ in 0..TIMEOUT_LIMIT - 1 {
        assert_eq!(book.record(&timeout(), || stamps(2), now), Verdict::Logged);
    }
    // A plugin that is on is not retried.
    assert!(!book.retry(&stamps(3)));
}

#[test]
fn problems_show_five_in_ten_seconds_and_keep_the_last_fifty() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for _ in 0..PROBLEMS_SHOWN {
        assert_eq!(
            book.problem(problem("git/no_repo"), start).as_deref(),
            Some("git/no_repo: no repository here")
        );
    }
    assert_eq!(book.problem(problem("git/no_repo"), start), None);
    assert!(
        book.problem(problem("git/no_repo"), start + PROBLEMS_WINDOW)
            .is_some()
    );
    let shown: Vec<bool> = book.problems().iter().map(|p| p.shown).collect();
    assert_eq!(shown, [true, true, true, true, true, false, true]);

    let later = start + PROBLEMS_WINDOW * 10;
    for n in 0..PROBLEMS_KEPT + 3 {
        book.problem(problem(&format!("git/n{n}")), later);
    }
    let kept = book.problems();
    assert_eq!(kept.len(), PROBLEMS_KEPT);
    assert_eq!(kept[0].code, "git/n3");
}

#[test]
fn a_problem_notice_carries_its_help() {
    let mut book = FaultBook::new("git");
    let mut p = problem("git/no_repo");
    p.help = Some("run git init".into());
    assert_eq!(
        book.problem(p, Instant::now()).as_deref(),
        Some("git/no_repo: no repository here run git init")
    );
}

#[test]
fn the_log_ring_keeps_the_last_lines_cut_short() {
    let mut book = FaultBook::new("git");
    for n in 0..LOG_LINES + 2 {
        book.write(&format!("line {n}"));
    }
    assert_eq!(book.log().len(), LOG_LINES);
    assert_eq!(book.log()[0], "line 2");
    book.write(&"é".repeat(1000));
    assert_eq!(book.log().back().unwrap().chars().count(), LINE_CHARS);
}

#[test]
fn an_error_line_has_the_file_line_and_code_never_the_text() {
    assert_eq!(
        error_line("git/init.luau:12: git/no_repo: password=hunter2"),
        "error: git/init.luau:12 (git/no_repo)"
    );
    assert_eq!(
        error_line("init.luau:3: token ghp_123\nstack traceback:\n\t[C]: in ?"),
        "error: init.luau:3"
    );
    assert_eq!(
        error_line("[string \"init.luau\"]:4: oops"),
        "error: init.luau:4"
    );
    assert_eq!(
        error_line("runtime error: init.luau:5: git/no_repo: x"),
        "error: init.luau:5 (git/no_repo)"
    );
    assert_eq!(error_line("password=hunter2: oops"), "error");
    assert_eq!(
        error_line("h7/bad_argument: secret"),
        "error (h7/bad_argument)"
    );
    assert_eq!(error_line("my secret.luau:3: x"), "error");
}

#[test]
fn a_real_vm_error_is_logged_with_its_place_and_not_its_text() {
    let mut vm = Vm::new("git", VmConfig::new(Budgets::scaled(200))).unwrap();
    let fault = vm
        .exec(
            Entry::Event,
            "git/init.luau",
            "\n\nerror('token=ghp_secret')",
        )
        .unwrap_err();
    let mut book = FaultBook::new("git");
    assert_eq!(
        book.record(&fault, || stamps(1), Instant::now()),
        Verdict::Logged
    );
    assert_eq!(
        book.log().back().unwrap(),
        "error: git/init.luau:3",
        "{fault:?}"
    );
    assert!(book.log().iter().all(|l| !l.contains("ghp_secret")));
}

#[test]
fn a_real_out_of_memory_reloads_then_turns_off() {
    let mut budgets = Budgets::scaled(5000);
    budgets.heap = 16 << 20;
    let grow = "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end";
    let mut book = FaultBook::new("git");
    let start = Instant::now();

    let mut vm = Vm::new("git", VmConfig::new(budgets)).unwrap();
    let fault = vm.exec(Entry::Event, "git/init.luau", grow).unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert!(!vm.alive());
    assert_eq!(book.record(&fault, || stamps(1), start), Verdict::Reload);

    // The host makes it again once; it runs until it fills its heap again.
    let mut vm = Vm::new("git", VmConfig::new(budgets)).unwrap();
    vm.exec(Entry::Load, "git/init.luau", "ready = true")
        .unwrap();
    let fault = vm.exec(Entry::Event, "git/init.luau", grow).unwrap_err();
    let at = start + Duration::from_secs(60);
    assert_eq!(
        book.record(&fault, || stamps(1), at),
        Verdict::Off(OFF.into())
    );
}

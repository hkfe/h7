//! Faults and reporting (design spec 7.1 and 7.4): each plugin's fault
//! book turns it off after 5 errors in 60 s or 3 timeouts, reloads it
//! once after out-of-memory, shows one notice when it turns off, rate
//! limits its problems and keeps a log ring that never holds an error's
//! text.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use h7_api::rt::faults::{
    ERROR_LIMIT, ERROR_WINDOW, FaultBook, LINE_CHARS, LOG_LINES, Level, LogLine, OOM_WINDOW,
    PROBLEM_CHARS, PROBLEMS_KEPT, PROBLEMS_SHOWN, PROBLEMS_WINDOW, Problem, Stamps, TIMEOUT_LIMIT,
    Verdict, error_line,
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
const OFF_TIMEOUTS: &str = "git turned off after repeated timeouts · l for log";
const OFF_CRASHES: &str =
    "git turned off after crashing or running out of memory twice · l for log";

/// The log's texts, oldest first.
fn texts(book: &FaultBook) -> Vec<&str> {
    book.log().iter().map(|l| l.text.as_str()).collect()
}

fn last(book: &FaultBook) -> &LogLine {
    book.log().back().unwrap()
}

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
        Verdict::Off(OFF_TIMEOUTS.into())
    );
    assert!(texts(&book).contains(&"timeout: git/init.luau (200 ms)"));
    assert_eq!(last(&book).text, "turned off after repeated timeouts");
    assert_eq!(last(&book).level, Level::Error);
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
    assert_eq!(last(&book).text, "call error: init.luau:9");
    assert_eq!(last(&book).level, Level::Warn);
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
        Verdict::Off(OFF_CRASHES.into())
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
        Verdict::Off(OFF_CRASHES.into())
    );
    // A host panic's text is not the plugin's: the log still leaves it out.
    assert!(
        texts(&book)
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
fn a_problem_after_the_plugin_is_off_is_kept_but_not_shown() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for _ in 0..ERROR_LIMIT {
        book.record(&error("boom"), || stamps(1), start);
    }
    assert!(book.is_off());
    assert_eq!(book.problem(problem("git/no_repo"), start), None);
    let kept = book.problems();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].code, "git/no_repo");
    assert!(!kept[0].shown);
}

#[test]
fn the_log_ring_keeps_the_last_lines_cut_short() {
    let mut book = FaultBook::new("git");
    for n in 0..LOG_LINES + 2 {
        book.write(Level::Info, &format!("line {n}"));
    }
    assert_eq!(book.log().len(), LOG_LINES);
    assert_eq!(book.log()[0].text, "line 2");
    book.write(Level::Warn, &"é".repeat(1000));
    assert_eq!(last(&book).text.chars().count(), LINE_CHARS);
}

#[test]
fn a_log_line_has_its_level_and_time() {
    let mut book = FaultBook::new("git");
    let before = SystemTime::now();
    let start = Instant::now();
    book.record(&error("init.luau:3: boom"), || stamps(1), start);
    book.record(&Fault::OutOfMemory, || stamps(1), start);
    let after = SystemTime::now();
    let levels: Vec<Level> = book.log().iter().map(|l| l.level).collect();
    assert_eq!(levels, [Level::Error, Level::Error, Level::Info]);
    assert_eq!(
        texts(&book),
        ["error: init.luau:3", "out of memory", "reloading"]
    );
    assert!(book.log().iter().all(|l| before <= l.at && l.at <= after));
}

#[test]
fn five_errors_in_59_seconds_turn_the_plugin_off() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    let edge = ERROR_WINDOW - Duration::from_secs(1);
    for n in 0..ERROR_LIMIT - 1 {
        let at = start + edge / 4 * n as u32;
        assert_eq!(
            book.record(&error("boom"), || stamps(1), at),
            Verdict::Logged
        );
    }
    assert_eq!(
        book.record(&error("boom"), || stamps(1), start + edge),
        Verdict::Off(OFF.into())
    );
}

#[test]
fn a_fifth_error_exactly_60_seconds_after_the_first_does_not() {
    let mut book = FaultBook::new("git");
    let start = Instant::now();
    for n in 0..ERROR_LIMIT - 1 {
        let at = start + ERROR_WINDOW / 4 * n as u32;
        assert_eq!(
            book.record(&error("boom"), || stamps(1), at),
            Verdict::Logged
        );
    }
    assert_eq!(
        book.record(&error("boom"), || stamps(1), start + ERROR_WINDOW),
        Verdict::Logged
    );
    assert!(!book.is_off());
}

#[test]
fn an_error_line_has_the_file_line_and_code_never_the_text() {
    assert_eq!(
        error_line("git", "git/init.luau:12: git/no_repo: password=hunter2"),
        "error: git/init.luau:12 (git/no_repo)"
    );
    assert_eq!(
        error_line(
            "git",
            "init.luau:3: token ghp_123\nstack traceback:\n\t[C]: in ?"
        ),
        "error: init.luau:3"
    );
    assert_eq!(
        error_line("git", "[string \"init.luau\"]:4: oops"),
        "error: init.luau:4"
    );
    assert_eq!(
        error_line("git", "runtime error: init.luau:5: git/no_repo: x"),
        "error: init.luau:5 (git/no_repo)"
    );
    assert_eq!(error_line("git", "password=hunter2: oops"), "error");
    assert_eq!(
        error_line("git", "h7/bad_argument: secret"),
        "error (h7/bad_argument)"
    );
    assert_eq!(error_line("git", "my secret.luau:3: x"), "error");
    // An error that is only a code keeps the code.
    assert_eq!(
        error_line("git", "git/init.luau:3: git/no_repo"),
        "error: git/init.luau:3 (git/no_repo)"
    );
    assert_eq!(
        error_line("git", "h7/bad_argument"),
        "error (h7/bad_argument)"
    );
}

#[test]
fn data_shaped_like_a_code_stays_out_of_the_log() {
    // error(owner .. "/" .. repo .. ": not found") from the git plugin.
    assert_eq!(
        error_line("git", "init.luau:3: acme/private_repo: not found"),
        "error: init.luau:3"
    );
    assert_eq!(error_line("git", "acme/private_repo"), "error");
    // Another plugin's code is not this plugin's.
    assert_eq!(
        error_line("git", "init.luau:3: jj/no_repo: x"),
        "error: init.luau:3"
    );
    let mut book = FaultBook::new("git");
    book.record(
        &error("init.luau:3: acme/private_repo: not found"),
        || stamps(1),
        Instant::now(),
    );
    assert_eq!(last(&book).text, "error: init.luau:3");
}

#[test]
fn a_problem_is_kept_cut_short() {
    let mut book = FaultBook::new("git");
    let mut p = problem("git/no_repo");
    p.message = "m".repeat(PROBLEM_CHARS * 4);
    p.help = Some("é".repeat(PROBLEM_CHARS * 4));
    let notice = book.problem(p, Instant::now()).unwrap();
    let kept = book.problems().back().unwrap();
    assert_eq!(kept.message.chars().count(), PROBLEM_CHARS);
    assert_eq!(kept.help.as_ref().unwrap().chars().count(), PROBLEM_CHARS);
    assert_eq!(notice, kept.text());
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
    assert_eq!(last(&book).text, "error: git/init.luau:3", "{fault:?}");
    assert!(texts(&book).iter().all(|l| !l.contains("ghp_secret")));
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
        Verdict::Off(OFF_CRASHES.into())
    );
}

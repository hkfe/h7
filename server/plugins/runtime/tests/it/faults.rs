#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use h7_errors::Severity;
use h7_errors::once::{SUMMARY_MS, Seen};
use h7_plugins_runtime::fault::Fault;
use h7_plugins_runtime::faults::{
    ERROR_CHARS, FaultBook, LINE_CHARS, Level, PROBLEMS_KEPT, Problem, Stopped, Verdict, cause_of,
    error_line, next_step,
};

fn error(text: &str) -> Fault {
    Fault::Error(text.into())
}

fn stopped(v: Verdict) -> Stopped {
    match v {
        Verdict::Stop(s) => s,
        other => panic!("expected a stop, got {other:?}"),
    }
}

#[test]
fn four_errors_are_logged_and_the_fifth_in_a_minute_stops_it() {
    let mut book = FaultBook::new("manager");
    let t = Instant::now();
    for i in 0..4 {
        assert_eq!(
            book.record(&error("src/a.luau:3: boom"), t + Duration::from_secs(i)),
            Verdict::Logged
        );
    }
    let s = stopped(book.record(
        &error("src/profile.luau:38: floor() got nil (Costs.Calls missing)"),
        t + Duration::from_secs(5),
    ));
    assert_eq!(s.code, "h7/plugin_error");
    assert_eq!(s.message, "manager stopped after 5 errors in a minute");
    assert_eq!(
        s.cause,
        "src/profile.luau:38 floor() got nil (Costs.Calls missing)"
    );
    assert_eq!(book.restarts(), 1);
}

#[test]
fn errors_older_than_the_window_do_not_count() {
    let mut book = FaultBook::new("p");
    let t = Instant::now();
    for i in 0..4 {
        book.record(&error("x"), t + Duration::from_secs(i));
    }
    assert_eq!(
        book.record(&error("x"), t + Duration::from_secs(70)),
        Verdict::Logged
    );
}

#[test]
fn the_third_overrun_since_start_stops_it() {
    let mut book = FaultBook::new("p");
    let t = Instant::now();
    let slow = Fault::Timeout {
        budget: Duration::from_millis(200),
        file: Some("src/init.luau".into()),
    };
    assert_eq!(book.record(&slow, t), Verdict::Logged);
    assert_eq!(book.record(&slow, t), Verdict::Logged);
    let s = stopped(book.record(&slow, t));
    assert_eq!(s.message, "p stopped after 3 overruns");
    assert_eq!(s.cause, "took longer than 200 ms in src/init.luau");
}

#[test]
fn out_of_memory_and_panics_stop_at_once() {
    let mut book = FaultBook::new("p");
    let s = stopped(book.record(&Fault::OutOfMemory, Instant::now()));
    assert_eq!(s.message, "p ran out of memory");
    book.started();
    let s = stopped(book.record(&Fault::Panic("index out of bounds".into()), Instant::now()));
    assert_eq!(s.message, "p stopped: H7 failed inside it");
    assert_eq!(s.cause, "H7 failed inside the plugin: index out of bounds");
}

#[test]
fn the_next_step_names_the_kernels_hold_rounded_up() {
    let p = "it restarts in 30 s, or /plugin reload p · /plugin log p";
    assert_eq!(next_step("p", Some(Duration::from_secs(30))), p);
    assert_eq!(
        next_step("p", Some(Duration::from_millis(29_400))),
        p,
        "the hold left is a little under 30 s"
    );
    assert_eq!(
        next_step("p", Some(Duration::from_millis(119_900))),
        "it restarts in 2 min, or /plugin reload p · /plugin log p"
    );
    assert_eq!(
        next_step("p", Some(Duration::from_secs(600))),
        "it restarts in 10 min, or /plugin reload p · /plugin log p"
    );
    assert_eq!(
        next_step("p", None),
        "it stays stopped until /plugin reload p · /plugin log p"
    );
}

#[test]
fn restarts_count_stops_until_revived_and_each_stop_is_noticed_once() {
    let mut book = FaultBook::new("p");
    let t = Instant::now();
    for i in 0..3u64 {
        book.load_failed("src/init.luau:1: oops", t + Duration::from_secs(i));
        book.started();
    }
    assert_eq!(book.restarts(), 3);
    assert_eq!(book.take_unnoticed().unwrap().message, "p failed to load");
    assert!(book.take_unnoticed().is_none(), "one notice per stop");
    book.revived();
    assert_eq!(book.restarts(), 0);
    let s = book.stopped(Stopped {
        code: h7_errors::Code::new("h7/service_unknown"),
        message: "p cannot start".into(),
        cause: "[services] nope".into(),
    });
    assert_eq!(s.code, "h7/service_unknown");
    assert_eq!(book.restarts(), 1);
    assert_eq!(book.take_unnoticed().unwrap().code, "h7/service_unknown");
}

#[test]
fn handled_and_call_errors_are_logged_never_counted() {
    let mut book = FaultBook::new("p");
    let t = Instant::now();
    for _ in 0..10 {
        assert_eq!(book.record(&Fault::Handled("x".into()), t), Verdict::Logged);
        assert_eq!(
            book.record(&Fault::CallError("x".into()), t),
            Verdict::Logged
        );
    }
    assert_eq!(book.record(&Fault::Dead, t), Verdict::Ignored);
    assert_eq!(book.totals(), (0, 0));
}

#[test]
fn render_is_spec_10_2() {
    let mut book = FaultBook::new("manager");
    let s = book.load_failed(
        "runtime error: src/profile.luau:38: floor() got nil (Costs.Calls missing)",
        Instant::now(),
    );
    assert_eq!(
        s.render(
            "manager",
            &next_step("manager", Some(std::time::Duration::from_secs(30)))
        ),
        "manager stopped: h7/plugin_error\n  cause:  src/profile.luau:38 floor() got nil (Costs.Calls missing)\n  next:   it restarts in 30 s, or /plugin reload manager · /plugin log manager"
    );
}

#[test]
fn causes_and_log_lines_keep_the_place() {
    assert_eq!(
        cause_of("runtime error: src/a.luau:12: git/no_repo: not a repo\nstack"),
        "src/a.luau:12 git/no_repo: not a repo"
    );
    assert_eq!(cause_of("no place here"), "no place here");
    assert_eq!(
        error_line("runtime error: src/a.luau:12: git/no_repo: x"),
        "error: src/a.luau:12 git/no_repo: x"
    );
    assert_eq!(error_line(""), "error");
}

#[test]
fn log_lines_keep_the_error_text_with_secrets_redacted() {
    let mut book = FaultBook::new("git");
    let t = Instant::now();
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    // The host redacts a fault before it takes the books' lock.
    book.record(
        &error(&format!(
            "runtime error: src/a.luau:7: push failed for /home/ann/repo with token={token}"
        ))
        .redacted(),
        t,
    );
    book.record(&Fault::Handled(format!("Bearer {token}")).redacted(), t);
    let lines: Vec<String> = book.take_new().into_iter().map(|l| l.text).collect();
    assert!(
        lines[0].starts_with("error: src/a.luau:7 push failed for ~/repo with token=<"),
        "{lines:?}"
    );
    assert!(lines[1].starts_with("handled error: Bearer <"), "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|l| !l.contains(token) && !l.contains("ann")),
        "{lines:?}"
    );
}

#[test]
fn a_stop_cause_is_redacted_too() {
    let mut book = FaultBook::new("git");
    let t = Instant::now();
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let fault = error(&format!("src/a.luau:3: token={token} at /home/ann/repo")).redacted();
    for _ in 1..5 {
        book.record(&fault, t);
    }
    let s = stopped(book.record(&fault, t));
    assert!(s.cause.starts_with("src/a.luau:3 token=<"), "{}", s.cause);
    assert!(
        !s.cause.contains(token) && !s.cause.contains("ann"),
        "{}",
        s.cause
    );
    let panic = Fault::Panic(format!("bad {token}")).redacted();
    let mut book = FaultBook::new("p");
    let s = stopped(book.record(&panic, t));
    assert!(!s.cause.contains(token), "{}", s.cause);
}

#[test]
fn an_error_line_keeps_more_than_a_plain_line() {
    let mut book = FaultBook::new("p");
    let long = format!("src/a.luau:3: {}\nstack traceback: here", "x".repeat(1000));
    book.record(&error(&long), Instant::now());
    let line = &book.take_new()[0].text;
    assert!(line.chars().count() > LINE_CHARS, "{line}");
    assert!(line.ends_with("stack traceback: here"), "{line}");
    book.record(&error(&"y".repeat(ERROR_CHARS + 50)), Instant::now());
    assert_eq!(book.take_new()[0].text.chars().count(), ERROR_CHARS);
}

#[test]
fn a_line_has_no_control_characters() {
    let mut book = FaultBook::new("p");
    book.write(Level::Info, "one\ntwo\t\x1b[2Jthree");
    assert_eq!(book.take_new()[0].text, "one two  [2Jthree");
}

#[test]
fn a_refusal_is_logged_once_per_tool_and_counted() {
    let mut book = FaultBook::new("git");
    let first = book.refused("git:read", "h7/tool_not_granted", "declare it", 10);
    assert_eq!(first, Seen::First);
    let again = book.refused("git:read", "h7/tool_not_granted", "declare it", 20);
    assert_eq!(again, Seen::Counted);
    // The once key of h7/plugin_refused is the plugin and the tool.
    let other = book.refused("git:read", "h7/read_only", "ask", 30);
    assert_eq!(other, Seen::Counted);
    let lines: Vec<(Level, String)> = (book.take_new().into_iter())
        .map(|l| (l.level, l.text))
        .collect();
    let warn = |t: &str| (Level::Warn, t.to_string());
    assert_eq!(
        lines,
        [
            warn("h7/plugin_refused git was refused git:read (x3)"),
            warn("  fix:    declare it"),
            warn("  next:   update the plugin, or tell its author: /plugin log shows the fix"),
        ]
    );
    let (kept, over) = book.refusals();
    let r = &kept[0];
    assert_eq!(
        (r.tool.as_str(), r.code.as_str()),
        ("git:read", "h7/tool_not_granted")
    );
    assert_eq!((r.count, r.first_ms, r.last_ms), (3, 10, 30));
    assert_eq!(r.fix, "declare it");
    assert_eq!(over, 0);
}

#[test]
fn a_problem_is_one_line_with_its_count_fix_and_next() {
    let mut book = FaultBook::new("git");
    book.refusals_of("1.0.0");
    let key = book.key("git/no_repo", &["folder"], |_| {
        Some("/home/me/notes".into())
    });
    let p = || Problem {
        code: "git/no_repo".into(),
        severity: Severity::Error,
        message: "/home/me/notes is not inside a git repository".into(),
        fix: "check the folder before calling Git:Status".into(),
        next: "open a chat in a folder inside a repository".into(),
    };
    for i in 0..3 {
        book.problem(&key, p, i);
    }
    let lines: Vec<String> = (book.log().iter())
        .map(|l| format!("{:?} {}", l.level, l.text))
        .collect();
    assert_eq!(
        lines,
        [
            "Error git/no_repo /home/me/notes is not inside a git repository (x3)",
            "Error   fix:    check the folder before calling Git:Status",
            "Error   next:   open a chat in a folder inside a repository",
        ]
    );
    // Another folder is another problem; a revive logs the first again.
    let other = book.key("git/no_repo", &["folder"], |_| Some("/tmp".into()));
    assert_eq!(book.problem(&other, p, 4), Seen::First);
    book.revived();
    book.take_new();
    assert_eq!(book.problem(&key, p, 5), Seen::First);
    let head = &book.take_new()[0].text;
    assert_eq!(
        head,
        "git/no_repo /home/me/notes is not inside a git repository"
    );
    assert_eq!(book.refusals(), (vec![], 0), "a problem is not a refusal");
}

#[test]
fn a_problem_whose_line_left_the_log_is_still_counted() {
    let mut book = FaultBook::new("p");
    let key = book.key("p/x", &[], |_| None);
    let p = || Problem {
        code: "p/x".into(),
        severity: Severity::Info,
        message: "x".into(),
        fix: String::new(),
        next: String::new(),
    };
    assert_eq!(book.problem(&key, p, 0), Seen::First);
    for i in 0..250 {
        book.write(Level::Info, &format!("line {i}"));
    }
    assert_eq!(book.problem(&key, p, 1), Seen::Counted);
    assert!(book.log().iter().all(|l| l.text.starts_with("line ")));
}

#[test]
fn three_hundred_refusals_are_one_line_one_notice_and_a_count() {
    let mut book = FaultBook::new("git");
    book.refusals_of("1.0.0");
    book.started();
    book.take_new();
    for i in 0..300 {
        book.refused("git:write", "h7/tool_not_granted", "declare it", i);
    }
    let lines = book.take_new();
    assert_eq!(lines.len(), 3, "one line and its details");
    assert_eq!(
        lines[0].text,
        "h7/plugin_refused git was refused git:write (x300)"
    );
    let due = book.take_refusals().unwrap();
    assert_eq!(due.notice.len(), 1, "one notice");
    assert_eq!(due.rows[0].count, 300);
    assert_eq!(book.take_refusals(), None, "nothing new");
    book.refused("git:write", "h7/tool_not_granted", "declare it", 300);
    assert_eq!(book.take_refusals(), None, "a repeat is only counted");
}

#[test]
fn a_start_raises_the_rows_again_and_a_new_version_starts_over() {
    let mut book = FaultBook::new("git");
    book.refusals_of("1.0.0");
    book.refused("git:write", "h7/tool_not_granted", "declare it", 0);
    assert_eq!(book.take_refusals().unwrap().notice.len(), 1);
    // A start clears the plugin's notices and node: both come back.
    book.started();
    let due = book.take_refusals().unwrap();
    assert_eq!((due.rows.len(), due.notice.len()), (1, 1));
    // The same version loads again: the rows stay.
    book.refusals_of("1.0.0");
    assert_eq!(book.take_refusals(), None);
    // Another version is another key: the rows go, and its first
    // refusal is logged and raised again.
    book.refusals_of("1.1.0");
    assert_eq!(book.take_refusals().unwrap().rows, vec![]);
    book.take_new();
    let first = book.refused("git:write", "h7/tool_not_granted", "declare it", 5);
    assert_eq!(first, Seen::First);
    assert_eq!(book.take_new().len(), 3);
    assert_eq!(book.take_refusals().unwrap().notice.len(), 1);
}

#[test]
fn a_growing_count_is_summed_up_every_five_minutes() {
    let mut book = FaultBook::new("git");
    let tool = ("git:write", "h7/tool_not_granted", "declare it");
    assert_eq!(book.refused(tool.0, tool.1, tool.2, 0), Seen::First);
    book.take_refusals();
    let early = book.refused(tool.0, tool.1, tool.2, SUMMARY_MS - 1);
    assert_eq!(early, Seen::Counted);
    let due = book.refused(tool.0, tool.1, tool.2, SUMMARY_MS);
    assert_eq!(due, Seen::Summary(3));
    // The node gets the new count; no second notice.
    let rows = book.take_refusals().unwrap();
    assert_eq!((rows.rows[0].count, rows.notice.len()), (3, 0));
    let soon = book.refused(tool.0, tool.1, tool.2, SUMMARY_MS + 1);
    assert_eq!(soon, Seen::Counted);
}

#[test]
fn refusals_past_the_cap_are_counted_never_logged() {
    let mut book = FaultBook::new("p");
    for i in 0..PROBLEMS_KEPT {
        let r = book.refused(&format!("net:h{i}"), "h7/tool_not_granted", "x", 0);
        assert_eq!(r, Seen::First);
    }
    book.take_new();
    for _ in 0..2 {
        let r = book.refused("net:more", "h7/tool_not_granted", "x", 0);
        assert_eq!(r, Seen::Counted);
    }
    assert!(book.take_new().is_empty());
    let (kept, over) = book.refusals();
    assert_eq!((kept.len(), over), (PROBLEMS_KEPT, 2));
}

#[test]
fn the_log_keeps_the_last_lines_and_hands_out_new_ones() {
    let mut book = FaultBook::new("p");
    for i in 0..250 {
        book.write(Level::Info, &format!("line {i}"));
    }
    assert_eq!(book.log().len(), 200);
    assert_eq!(book.take_new().len(), 200);
    assert!(book.take_new().is_empty());
    book.write(Level::Warn, &"x".repeat(500));
    assert_eq!(book.take_new()[0].text.chars().count(), 200);
}

#[test]
fn an_empty_error_gives_a_cause_that_says_so() {
    assert_eq!(cause_of(""), "no message");
    assert_eq!(cause_of("runtime error: \nstack"), "no message");
    let mut book = FaultBook::new("p");
    assert_eq!(book.load_failed("", Instant::now()).cause, "no message");
}

#[test]
fn late_faults_after_a_stop_are_logged_and_totalled_but_never_stop_it_again() {
    let mut book = FaultBook::new("p");
    let t = Instant::now();
    stopped(book.record(&Fault::OutOfMemory, t));
    assert!(book.take_unnoticed().is_some());
    book.take_new();
    let slow = Fault::Timeout {
        budget: Duration::from_millis(200),
        file: Some("src/init.luau".into()),
    };
    for _ in 0..6 {
        assert_eq!(
            book.record(&error("src/a.luau:3: boom"), t),
            Verdict::Ignored
        );
        assert_eq!(book.record(&slow, t), Verdict::Ignored);
    }
    assert_eq!(
        book.record(&Fault::Handled("x".into()), t),
        Verdict::Ignored
    );
    assert_eq!(book.record(&Fault::OutOfMemory, t), Verdict::Ignored);
    assert_eq!(book.restarts(), 1, "one stop is counted once");
    assert!(book.take_unnoticed().is_none(), "no second notice");
    assert_eq!(book.totals(), (6, 6));
    let lines: Vec<String> = book.take_new().into_iter().map(|l| l.text).collect();
    assert_eq!(lines.len(), 13, "{lines:?}");
    assert_eq!(lines[0], "error: src/a.luau:3 boom");
    assert_eq!(lines[1], "timeout: src/init.luau (200 ms)");
    assert_eq!(lines[12], "handled error: x");
    // Counting starts again once the plugin has started.
    book.started();
    assert_eq!(book.record(&slow, t), Verdict::Logged);
}

#[test]
fn last_stop_survives_take_unnoticed_and_revive_clears_it() {
    let mut book = FaultBook::new("crash");
    assert!(book.last_stop().is_none());
    assert!(!book.halted());
    let s = book.load_failed("src/init.luau:4: attempt to index nil", Instant::now());
    assert!(book.halted());
    assert_eq!(book.take_unnoticed(), Some(s.clone()));
    // The notice took it; plugins.list still shows it.
    assert_eq!(book.last_stop(), Some(s));
    book.revived();
    assert!(book.last_stop().is_none());
    // Revived is not started: it stays halted until the next load.
    assert!(book.halted());
    book.started();
    assert!(!book.halted());
}

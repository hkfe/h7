#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use h7_plugins_runtime::fault::Fault;
use h7_plugins_runtime::faults::{
    ERROR_CHARS, FaultBook, LINE_CHARS, Level, REFUSALS_KEPT, Stopped, Verdict, cause_of,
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
fn a_refusal_is_logged_once_per_tool_and_code_and_counted() {
    let mut book = FaultBook::new("git");
    assert!(book.refused("git:read", "h7/tool_not_granted", "declare it"));
    assert!(!book.refused("git:read", "h7/tool_not_granted", "declare it"));
    assert!(book.refused("git:read", "h7/read_only", "ask"));
    let lines: Vec<String> = book.take_new().into_iter().map(|l| l.text).collect();
    assert_eq!(
        lines,
        [
            "refused git:read (h7/tool_not_granted): declare it",
            "refused git:read (h7/read_only): ask"
        ]
    );
    let (kept, over) = book.refusals();
    assert_eq!(
        kept[1],
        ("git:read".to_string(), "h7/tool_not_granted".to_string(), 2)
    );
    assert_eq!(over, 0);
}

#[test]
fn refusals_past_the_cap_are_counted_never_logged() {
    let mut book = FaultBook::new("p");
    for i in 0..REFUSALS_KEPT {
        assert!(book.refused(&format!("net:h{i}"), "h7/tool_not_granted", "x"));
    }
    book.take_new();
    assert!(!book.refused("net:more", "h7/tool_not_granted", "x"));
    assert!(!book.refused("net:more", "h7/tool_not_granted", "x"));
    assert!(book.take_new().is_empty());
    let (kept, over) = book.refusals();
    assert_eq!((kept.len(), over), (REFUSALS_KEPT, 2));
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

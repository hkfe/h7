use std::io::{self, BufRead, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use h7_backend::Limits;
use h7_backend::tree;
use serde_json::{Value, json};

use super::{check, read};

/// What the fake `claude` does (see [`fake_claude`]).
const PLAY: &str = "H7_TEST_CLAUDE_USAGE_PLAY";
/// Long enough for a slow machine to start a process.
const WAIT: Duration = Duration::from_secs(30);

/// This test binary again, as a `claude` that plays `play`: a real process
/// on every system.
fn command(play: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "usage::tests::fake_claude", "--nocapture"])
        .env(PLAY, play)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    tree::own_group(&mut command);
    command
}

/// Not a test: the process [`command`] starts. Without the variable, as in
/// a normal run, it does nothing.
#[test]
fn fake_claude() {
    let Ok(play) = std::env::var(PLAY) else {
        return;
    };
    // The test harness has begun a line on stdout.
    println!();
    for line in io::stdin().lock().lines() {
        let line: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let id = &line["request_id"];
        let response = match (line["request"]["subtype"].as_str(), play.as_str()) {
            (Some("initialize"), _) => {
                json!({"subtype": "success", "request_id": id, "response": {"models": []}})
            }
            (_, "exit") => return,
            (_, "silent") => continue,
            (Some("get_usage"), "answers") => {
                assert_eq!(line["request"]["skip_behaviors"], true);
                json!({"subtype": "success", "request_id": id, "response": usage()})
            }
            _ => json!({"subtype": "error", "request_id": id, "error": "Unsupported"}),
        };
        println!(
            "{}",
            json!({"type": "control_response", "response": response})
        );
        io::stdout().flush().unwrap();
    }
}

/// An answer in the shape the Agent SDK's types give it.
fn usage() -> Value {
    json!({
        "subscription_type": "max",
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": {"utilization": 25, "resets_at": "2026-12-25T18:00:00.123456+00:00"},
            "seven_day": {"utilization": 41.5, "resets_at": "2026-12-29T09:00:00Z"},
            "seven_day_opus": null,
            "extra_usage": {"is_enabled": false},
        },
        "behaviors": null,
    })
}

#[test]
fn a_claude_that_is_asked_tells_both_windows() {
    let limits = check(command("answers"), WAIT).unwrap().unwrap();
    assert_eq!(
        limits,
        Limits {
            session: Some(0.25),
            weekly: Some(0.415),
            ..Limits::default()
        }
    );
}

#[test]
fn an_older_claude_that_does_not_know_the_question_tells_nothing() {
    assert_eq!(check(command("old"), WAIT).unwrap(), None);
}

#[test]
fn a_claude_that_exits_or_says_nothing_is_an_error_in_time() {
    assert!(check(command("exit"), WAIT).is_err());
    let at = Instant::now();
    let silent = check(command("silent"), Duration::from_millis(300));
    assert_eq!(silent.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(at.elapsed() < WAIT);
}

#[test]
fn a_full_window_limits_until_the_last_reset_unless_extra_usage_is_on() {
    let mut answer = usage();
    answer["rate_limits"]["five_hour"]["utilization"] = json!(100);
    let ms = |text| h7_history::rfc3339_ms(text);
    let limits = read(&answer).unwrap();
    assert!(limits.limited);
    assert_eq!(limits.resets_at_ms, ms("2026-12-25T18:00:00.123Z"));
    answer["rate_limits"]["seven_day"]["utilization"] = json!(100);
    assert_eq!(
        read(&answer).unwrap().resets_at_ms,
        ms("2026-12-29T09:00:00Z")
    );
    answer["rate_limits"]["extra_usage"]["is_enabled"] = json!(true);
    let paid = read(&answer).unwrap();
    assert!(!paid.limited && paid.resets_at_ms.is_none());
}

#[test]
fn an_account_without_plan_limits_has_none() {
    assert_eq!(read(&json!({"rate_limits": null})), None);
    assert_eq!(read(&json!({})), None);
}

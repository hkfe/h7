#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_commands::log::{DEFAULT_LINES, Level, LogQuery, MAX_LINES, USAGE, parse_words, read, records};
use h7_commands::parse::{Line, ParseError, parse};
use h7_commands::service::{Commands, NoCaller};
use h7_commands::{About, COMMANDS};
use h7_services_api::pb::commands::{Action, RunRequest};

const LOG: &str = "\
2026-12-25T10:00:00.000001Z  INFO h7_server_06: h7-server-06 0.6.0 listening
2026-12-25T10:00:01.000001Z  WARN h7_kernel::notice: actor restarted code=h7/actor_restarted
2026-12-25T10:00:02.000001Z ERROR h7_trace::report: manager stopped: h7/plugin_error
  cause:  src/profile.luau:38 floor() got nil (Costs.Calls missing)
  next:   it restarts in 30 s, or /plugin reload manager · /plugin log manager code=h7/plugin_error
2026-12-25T10:00:03.000001Z  INFO h7_gateway: client attached
";

fn query(lines: usize, level: Option<Level>, code: Option<&str>) -> LogQuery {
    LogQuery { lines, level, code: code.map(str::to_string) }
}

#[test]
fn words_parse_in_any_order() {
    assert_eq!(parse_words(&[]), Ok(LogQuery::default()));
    assert_eq!(LogQuery::default(), query(DEFAULT_LINES, None, None));
    assert_eq!(parse_words(&["200", "warn"]), Ok(query(200, Some(Level::Warn), None)));
    assert_eq!(parse_words(&["error", "h7/plugin_error"]), Ok(query(DEFAULT_LINES, Some(Level::Error), Some("h7/plugin_error"))));
    assert_eq!(parse_words(&["5000"]), Ok(query(MAX_LINES, None, None)));
    assert_eq!(parse_words(&["0"]), Err(USAGE));
    assert_eq!(parse_words(&["loud"]), Err(USAGE));
    assert_eq!(parse_words(&["1", "2"]), Err(USAGE));
    assert_eq!(parse("/log 3 warn"), Ok(Line::Log(query(3, Some(Level::Warn), None))));
    assert_eq!(parse("/log nope"), Err(ParseError::Usage(USAGE)));
    assert!(COMMANDS.iter().any(|c| c.name == "log" && c.usage == USAGE));
}

#[test]
fn records_keep_continuation_lines_and_drop_a_cut_first_record() {
    let cut = &LOG[20..]; // starts inside the first record, as a tail read does
    let r = records(cut);
    assert_eq!(r.len(), 3);
    assert!(r[1].contains("cause:  src/profile.luau:38"));
    assert!(r[1].ends_with("code=h7/plugin_error"));
    assert_eq!(records(LOG).len(), 4);
    assert!(records("").is_empty());
}

#[test]
fn read_filters_and_limits() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("server.log"), LOG).unwrap();
    let all = read(dir.path(), &LogQuery::default()).unwrap();
    assert_eq!(all.lines().next().unwrap(), LOG.lines().next().unwrap());
    let last = read(dir.path(), &query(1, None, None)).unwrap();
    assert_eq!(last, "2026-12-25T10:00:03.000001Z  INFO h7_gateway: client attached");
    let warn = read(dir.path(), &query(50, Some(Level::Warn), None)).unwrap();
    assert_eq!(warn.matches("2026-12-25T").count(), 2);
    let error = read(dir.path(), &query(50, Some(Level::Error), None)).unwrap();
    assert!(error.starts_with("2026-12-25T10:00:02") && error.contains("next:"));
    let code = read(dir.path(), &query(50, None, Some("h7/actor_restarted"))).unwrap();
    assert_eq!(code.matches("2026-12-25T").count(), 1);
    let none = read(dir.path(), &query(50, None, Some("h7/nothing_like_it"))).unwrap();
    assert_eq!(none, "no matching records in server.log");
}

#[test]
fn read_continues_into_the_rotated_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("server.log.1"), "2026-12-24T09:00:00.000001Z  INFO old: before\n").unwrap();
    fs::write(dir.path().join("server.log"), "2026-12-25T09:00:00.000001Z  INFO new: after\n").unwrap();
    let text = read(dir.path(), &LogQuery::default()).unwrap();
    assert_eq!(text, "2026-12-24T09:00:00.000001Z  INFO old: before\n2026-12-25T09:00:00.000001Z  INFO new: after");
    // Right after a rotation server.log may not exist yet: the rotated file still answers.
    fs::remove_file(dir.path().join("server.log")).unwrap();
    assert_eq!(read(dir.path(), &LogQuery::default()).unwrap(), "2026-12-24T09:00:00.000001Z  INFO old: before");
}

#[test]
fn a_missing_log_is_said_and_an_unreadable_one_is_coded() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read(dir.path(), &LogQuery::default()).unwrap(), "server.log is empty");
    fs::create_dir(dir.path().join("server.log")).unwrap(); // a folder cannot be read as text
    let err = read(dir.path(), &LogQuery::default()).unwrap_err();
    assert_eq!(err.code(), "h7/command_log_unreadable");
}

#[tokio::test]
async fn the_service_runs_log() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("server.log"), LOG).unwrap();
    let about = About::of_this_build("0.6.0");
    let svc = Commands::new(about, dir.path().to_path_buf());
    let req = RunRequest { line: "/log 1".into(), thread: None, client: None };
    let reply = svc.run_line(req, &NoCaller).await.unwrap();
    assert_eq!(reply.action(), Action::Show);
    assert!(reply.text.ends_with("client attached"));
}

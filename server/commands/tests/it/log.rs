#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_commands::log::{
    DEFAULT_LINES, Level, LogQuery, MAX_LINES, NEXT_GRANT, TAIL_BYTES, TOOL, USAGE, parse_words,
    read, records, request,
};
use h7_commands::parse::{Line, ParseError, parse};
use h7_commands::service::{Caller, Commands};
use h7_commands::{About, COMMANDS};
use h7_services_api::commands::{CommandsService, dispatch};
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{Action, LogRequest, RunRequest};
use h7_services_api::pb::intents::{IntentKind, Outcome};
use h7_services_api::rt::{BoxFuture, Dispatched, ServiceError};

/// Sends `commands.*` calls back into `svc`, as the router does, after the
/// check the Warden makes: a grant without [`TOOL`] is refused the way the
/// router refuses it (`h7/tool_not_granted`, "check the grant").
struct Loopback<'s> {
    svc: &'s Commands,
    logs_read: bool,
}

impl Caller for Loopback<'_> {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        Box::pin(async move {
            assert_eq!((service, method), ("commands", "log"));
            if !self.logs_read {
                return Err(ServiceError::new(
                    "h7/tool_not_granted",
                    format!("tool {TOOL:?} is not in the grant"),
                    "check the grant",
                ));
            }
            match dispatch(
                self.svc as &dyn CommandsService<Loopback<'_>>,
                self,
                method,
                &args,
            )? {
                Dispatched::Unary(fut) => fut.await,
                _ => panic!("log is unary"),
            }
        })
    }
}

const LOG: &str = "\
2026-12-25T10:00:00.000001Z  INFO h7_server_06: h7-server-06 0.6.0 listening
2026-12-25T10:00:01.000001Z  WARN h7_kernel::notice: actor restarted code=h7/actor_restarted
2026-12-25T10:00:02.000001Z ERROR h7_trace::report: manager stopped: h7/plugin_error
  cause:  src/profile.luau:38 floor() got nil (Costs.Calls missing)
  next:   it restarts in 30 s, or /plugin reload manager · /plugin log manager code=h7/plugin_error
2026-12-25T10:00:03.000001Z  INFO h7_gateway: client attached
";

fn query(lines: usize, level: Option<Level>, code: Option<&str>) -> LogQuery {
    LogQuery {
        lines,
        level,
        code: code.map(str::to_string),
    }
}

#[test]
fn words_parse_in_any_order() {
    assert_eq!(parse_words(&[]), Ok(LogQuery::default()));
    assert_eq!(LogQuery::default(), query(DEFAULT_LINES, None, None));
    assert_eq!(
        parse_words(&["200", "warn"]),
        Ok(query(200, Some(Level::Warn), None))
    );
    assert_eq!(
        parse_words(&["error", "h7/plugin_error"]),
        Ok(query(
            DEFAULT_LINES,
            Some(Level::Error),
            Some("h7/plugin_error")
        ))
    );
    assert_eq!(parse_words(&["5000"]), Ok(query(MAX_LINES, None, None)));
    assert_eq!(parse_words(&["0"]), Err(USAGE));
    assert_eq!(parse_words(&["loud"]), Err(USAGE));
    assert_eq!(parse_words(&["1", "2"]), Err(USAGE));
    assert_eq!(
        parse("/log 3 warn"),
        Ok(Line::Log(query(3, Some(Level::Warn), None)))
    );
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
    assert_eq!(
        last,
        "2026-12-25T10:00:03.000001Z  INFO h7_gateway: client attached"
    );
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
    fs::write(
        dir.path().join("server.log.1"),
        "2026-12-24T09:00:00.000001Z  INFO old: before\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("server.log"),
        "2026-12-25T09:00:00.000001Z  INFO new: after\n",
    )
    .unwrap();
    let text = read(dir.path(), &LogQuery::default()).unwrap();
    assert_eq!(
        text,
        "2026-12-24T09:00:00.000001Z  INFO old: before\n2026-12-25T09:00:00.000001Z  INFO new: after"
    );
    // Right after a rotation server.log may not exist yet: the rotated file still answers.
    fs::remove_file(dir.path().join("server.log")).unwrap();
    assert_eq!(
        read(dir.path(), &LogQuery::default()).unwrap(),
        "2026-12-24T09:00:00.000001Z  INFO old: before"
    );
}

#[test]
fn a_missing_log_is_said_and_an_unreadable_one_is_coded() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        read(dir.path(), &LogQuery::default()).unwrap(),
        "server.log is empty"
    );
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
    let req = RunRequest {
        line: "/log 1".into(),
        thread: None,
        client: None,
        caller: None,
    };
    let caller = Loopback {
        svc: &svc,
        logs_read: true,
    };
    let reply = svc.run_line(req, &caller).await.unwrap();
    assert_eq!(reply.action(), Action::Show);
    assert!(reply.text.ends_with("client attached"));
    // The server log is a reply, not a view: it names no plugin.
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    let [it] = r.intents.as_slice() else {
        panic!("one intent: {:?}", r.intents)
    };
    assert_eq!(it.kind, IntentKind::Reply as i32);
    assert_eq!(it.reply.as_ref().unwrap().text, reply.text);
}

/// `/log` needs `logs:read`, not only `commands:run`: without it the
/// refusal keeps its code and says how to get the tool.
#[tokio::test]
async fn log_without_logs_read_is_refused_with_how_to_get_it() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("server.log"), LOG).unwrap();
    let svc = Commands::new(About::of_this_build("0.6.0"), dir.path().to_path_buf());
    let req = RunRequest {
        line: "/log".into(),
        thread: None,
        client: None,
        caller: None,
    };
    let caller = Loopback {
        svc: &svc,
        logs_read: false,
    };
    let Err(CommandsError::Other(e)) = svc.run_line(req, &caller).await else {
        panic!("/log was not refused")
    };
    assert_eq!(e.code, "h7/tool_not_granted");
    assert_eq!(e.next, NEXT_GRANT);
    assert!(NEXT_GRANT.contains(TOOL));
    assert!(!e.message.contains("client attached"), "{e:?}");
}

/// What `/log` sends is what `commands.log` reads back, and a direct call
/// is checked like `/log`'s words.
#[test]
fn a_log_request_is_read_back_as_its_query() {
    for q in [
        LogQuery::default(),
        query(3, Some(Level::Warn), Some("h7/plugin_error")),
        query(MAX_LINES, Some(Level::Error), None),
    ] {
        assert_eq!(h7_commands::log::query(&request(&q)).unwrap(), q);
    }
    let req = |lines: u32, level: Option<&str>, code: Option<&str>| LogRequest {
        lines,
        level: level.map(str::to_string),
        code: code.map(str::to_string),
    };
    assert_eq!(
        h7_commands::log::query(&req(0, None, None)).unwrap().lines,
        DEFAULT_LINES
    );
    assert_eq!(
        h7_commands::log::query(&req(u32::MAX, None, None))
            .unwrap()
            .lines,
        MAX_LINES
    );
    for bad in [
        req(1, Some("info"), None),
        req(1, None, Some("plugin_error")),
    ] {
        let err = h7_commands::log::query(&bad).unwrap_err();
        assert_eq!(err.code(), "h7/command_usage", "{bad:?}");
    }
}

#[test]
fn a_count_too_big_to_parse_is_lowered_not_refused() {
    assert_eq!(
        parse_words(&["99999999999999999999999"]),
        Ok(query(MAX_LINES, None, None))
    );
    assert_eq!(parse_words(&["00"]), Err(USAGE));
}

#[test]
fn the_level_is_read_from_the_level_column_not_the_message() {
    let dir = tempfile::tempdir().unwrap();
    let log = "2026-12-25T10:00:00.000001Z  INFO h7_gateway: the client said ERROR twice\n\
               2026-12-25T10:00:01.000001Z ERROR h7_trace::report: real failure\n";
    fs::write(dir.path().join("server.log"), log).unwrap();
    let error = read(dir.path(), &query(50, Some(Level::Error), None)).unwrap();
    assert_eq!(
        error,
        "2026-12-25T10:00:01.000001Z ERROR h7_trace::report: real failure"
    );
    let warn = read(dir.path(), &query(50, Some(Level::Warn), None)).unwrap();
    assert_eq!(warn.matches("2026-12-25T").count(), 1);
}

#[test]
fn an_existing_but_empty_log_is_said_to_be_empty() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("server.log"), "").unwrap();
    assert_eq!(
        read(dir.path(), &LogQuery::default()).unwrap(),
        "server.log is empty"
    );
    // Only a cut fragment, no whole record, is empty too.
    fs::write(dir.path().join("server.log"), "  next:   cut tail\n").unwrap();
    assert_eq!(
        read(dir.path(), &LogQuery::default()).unwrap(),
        "server.log is empty"
    );
}

#[test]
fn a_record_cut_by_the_tail_read_is_dropped() {
    // The first record is long and ends in a mark; the tail read starts
    // inside it, so the mark is read but must not be shown.
    let dir = tempfile::tempdir().unwrap();
    let mb = 1024 * 1024;
    let mut text = format!(
        "2026-12-25T09:00:00.000001Z  INFO h7_first: {} FIRST-RECORD-MARK\n",
        "x".repeat(2 * mb)
    );
    for i in 0..2 {
        text.push_str(&format!(
            "2026-12-25T09:00:0{}.000001Z  INFO h7_filler: {}\n",
            i + 1,
            "y".repeat(mb)
        ));
    }
    text.push_str("2026-12-25T09:00:09.000001Z  INFO h7_last: the end\n");
    let len = text.len() as u64;
    assert!(
        len > TAIL_BYTES && len - TAIL_BYTES < 2 * mb as u64,
        "the cut must land inside the first record"
    );
    fs::write(dir.path().join("server.log"), &text).unwrap();
    let all = read(dir.path(), &query(MAX_LINES, None, None)).unwrap();
    assert!(
        !all.contains("FIRST-RECORD-MARK"),
        "the cut first record leaked in"
    );
    assert_eq!(all.matches("2026-12-25T").count(), 3);
    assert!(all.ends_with("the end"));
}

#[test]
fn a_code_matches_only_as_a_whole_word() {
    let dir = tempfile::tempdir().unwrap();
    let log = "2026-12-25T10:00:00.000001Z  WARN h7_plugins: code=h7/plugin_error\n\
               2026-12-25T10:00:01.000001Z  WARN h7_plugins: code=h7/plugin\n\
               2026-12-25T10:00:02.000001Z  WARN h7_plugins: failed (h7/plugin).\n";
    fs::write(dir.path().join("server.log"), log).unwrap();
    let plugin = read(dir.path(), &query(50, None, Some("h7/plugin"))).unwrap();
    assert_eq!(plugin.matches("2026-12-25T").count(), 2);
    assert!(!plugin.contains("plugin_error"));
    assert_eq!(
        read(dir.path(), &query(50, None, Some("h7/plugin_err"))).unwrap(),
        "no matching records in server.log"
    );
    assert_eq!(
        read(dir.path(), &query(50, None, Some("h7/plugin_error")))
            .unwrap()
            .matches("2026-12-25T")
            .count(),
        1
    );
}

#[test]
fn a_rotation_between_the_two_reads_does_not_repeat_records() {
    // server.log was read, then rotated into server.log.1 before that was read.
    let dir = tempfile::tempdir().unwrap();
    let a = "2026-12-25T09:00:00.000001Z  INFO h7_a: one\n2026-12-25T09:00:01.000001Z  INFO h7_a: two\n";
    fs::write(
        dir.path().join("server.log.1"),
        format!("2026-12-24T08:00:00.000001Z  INFO h7_old: zero\n{a}"),
    )
    .unwrap();
    fs::write(dir.path().join("server.log"), a).unwrap();
    let text = read(dir.path(), &LogQuery::default()).unwrap();
    assert_eq!(
        text,
        "2026-12-24T08:00:00.000001Z  INFO h7_old: zero\n2026-12-25T09:00:00.000001Z  INFO h7_a: one\n2026-12-25T09:00:01.000001Z  INFO h7_a: two"
    );
}

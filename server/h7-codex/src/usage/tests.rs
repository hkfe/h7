use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::tree;
use h7_backend::{Backend, LimitState, UsageCheck, UsageLimit};
use serde_json::{Value, json};

use super::check;
use crate::CodexBackend;

/// What the fake app-server does (see [`fake_app_server`]).
const PLAY: &str = "H7_TEST_USAGE_PLAY";
/// Where it connects: the connection ends when it dies.
const ALIVE: &str = "H7_TEST_USAGE_ALIVE";
/// Long enough for a slow machine to start a process.
const WAIT: Duration = Duration::from_secs(30);

/// This test binary again, as an app-server that plays `play`: a real
/// process on every system.
fn command(play: &str, alive: &TcpListener) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "usage::tests::fake_app_server", "--nocapture"])
        .env(PLAY, play)
        .env(ALIVE, alive.local_addr().unwrap().to_string());
    tree::own_group(&mut command);
    command
}

/// Not a test: the process [`command`] starts. Without the variable, as in
/// a normal run, it does nothing.
#[test]
fn fake_app_server() {
    let Ok(play) = std::env::var(PLAY) else {
        return;
    };
    let _alive = TcpStream::connect(std::env::var(ALIVE).unwrap()).unwrap();
    if play == "sleep" {
        thread::sleep(WAIT * 4);
        return;
    }
    // The test harness has begun a line on stdout.
    println!();
    let send = |message: Value| {
        println!("{message}");
        io::stdout().flush().unwrap();
    };
    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let id = &message["id"];
        match message["method"].as_str().unwrap_or_default() {
            "initialize" if play == "silent" => {
                // With a process of its own, like an MCP server.
                let _child = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "usage::tests::fake_app_server", "--nocapture"])
                    .env(PLAY, "sleep")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap();
                thread::sleep(WAIT * 4);
            }
            "initialize" => {
                assert_eq!(message["params"]["clientInfo"]["name"], "h7");
                // It may ask something itself: that must not stop the check.
                send(json!({"id":"q", "method":"account/chatgptAuthTokens/refresh", "params":{}}));
                send(json!({"id":id, "result":{}}));
            }
            "initialized" => {}
            "account/rateLimits/read" => match play.as_str() {
                "signed out" => send(json!({"id":id, "error":{"code":-32600,
                    "message":"codex account authentication required to read rate limits"}})),
                "exit" => return,
                _ => send(json!({"id":id, "result":{"ordinaryUsageAllowed":true,
                    "rateLimits":{"primary":{"usedPercent":42, "windowDurationMins":300,
                        "resetsAt":1796593800}, "secondary":null}}})),
            },
            // The refusal of its own request.
            "" => assert_eq!(message["error"]["code"], -32601),
            // No thread, ever.
            other => panic!("unexpected {other}"),
        }
    }
}

/// Waits until the process on the next connection has died.
fn dies(alive: &TcpListener) {
    alive.set_nonblocking(true).unwrap();
    let start = Instant::now();
    let mut connection = loop {
        match alive.accept() {
            Ok((connection, _)) => break connection,
            Err(_) if start.elapsed() < WAIT => thread::sleep(Duration::from_millis(10)),
            Err(error) => panic!("no process connected: {error}"),
        }
    };
    connection.set_nonblocking(false).unwrap();
    connection.set_read_timeout(Some(WAIT)).unwrap();
    // The end of the connection, or its reset, but not a timeout.
    if let Err(error) = connection.read(&mut [0]) {
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset, "{error}");
    }
}

fn why(answer: UsageCheck) -> String {
    match answer {
        UsageCheck::Unknown { why } => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_check_asks_once_and_stops_the_process() {
    let alive = TcpListener::bind("127.0.0.1:0").unwrap();
    assert_eq!(
        check(command("answer", &alive), WAIT),
        UsageCheck::Known {
            limit: UsageLimit {
                state: LimitState::Ok,
                used_percent: Some(42.0),
                resets_at: Some(1796593800),
                window: Some("five_hour".into()),
            },
            allowed: Some(true),
        }
    );
    dies(&alive);
}

#[test]
fn a_signed_out_codex_is_unknown() {
    let alive = TcpListener::bind("127.0.0.1:0").unwrap();
    let why = why(check(command("signed out", &alive), WAIT));
    assert!(why.contains("authentication required"), "{why}");
    dies(&alive);
}

#[test]
fn a_codex_that_exits_is_unknown_at_once() {
    let alive = TcpListener::bind("127.0.0.1:0").unwrap();
    let start = Instant::now();
    let why = why(check(command("exit", &alive), WAIT));
    assert!(why.contains("account/rateLimits/read"), "{why}");
    assert!(start.elapsed() < WAIT);
    dies(&alive);
}

#[test]
fn a_silent_codex_is_given_up_and_killed_with_what_it_started() {
    let alive = TcpListener::bind("127.0.0.1:0").unwrap();
    let timeout = Duration::from_secs(5);
    let start = Instant::now();
    let why = why(check(command("silent", &alive), timeout));
    assert_eq!(why, "codex: initialize: no answer");
    assert!(start.elapsed() < timeout * 2, "{:?}", start.elapsed());
    dies(&alive);
    dies(&alive);
}

#[test]
fn a_missing_program_is_unknown() {
    let backend = CodexBackend::new("missing-codex-program");
    let answer = backend.check_usage(WAIT);
    assert!(matches!(answer, UsageCheck::Unknown { .. }), "{answer:?}");
}

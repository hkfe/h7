#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use h7_backend_contract::codes as contract;
use h7_backend_contract::rpc::RpcResponse;
use h7_backend_contract::{BackendEvent, EventBody, TurnStatus, Usage};
use h7_backend_runtime::process::{CliEngine, ProcessOptions};
use h7_backend_runtime::{
    CliDriver, DriverError, Engine, EngineError, Input, LaunchSpec, Life, Reaction, RpcOutbox,
    Sent, SessionEvent, SessionStart, Stopped, codes,
};
use h7_warden::Vault;
use tokio::sync::mpsc::Receiver;

/// A driver over `sh -c <script>`: stdout lines `text:<t>` are text,
/// `turn` opens a turn, `end` ends it; a user message is written as is.
/// With a fallback script, `lost` on stdout or `no such chat` on stderr
/// asks for it once, and the fallback gets the messages again.
struct ShDriver {
    script: String,
    buf: Vec<u8>,
    ask_on_hello: bool,
    refused: bool,
    fallback: Option<String>,
    lost: bool,
    relaunched: bool,
    sent: Vec<String>,
}

fn sh(script: &str) -> Box<ShDriver> {
    Box::new(ShDriver {
        script: script.into(),
        buf: Vec::new(),
        ask_on_hello: false,
        refused: false,
        fallback: None,
        lost: false,
        relaunched: false,
        sent: Vec::new(),
    })
}

fn sh_or(script: &str, fallback: &str) -> Box<ShDriver> {
    let mut driver = sh(script);
    driver.fallback = Some(fallback.into());
    driver
}

fn sh_spec(script: &str) -> LaunchSpec {
    let mut spec = LaunchSpec::new("sh", "/");
    spec.args = vec!["-c".into(), script.into()];
    spec
}

fn ended(status: TurnStatus) -> EventBody {
    EventBody::TurnEnded {
        status,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    }
}

impl CliDriver for ShDriver {
    fn launch(&self) -> Result<LaunchSpec, DriverError> {
        Ok(sh_spec(&self.script))
    }

    fn hello(&mut self, rpc: &mut RpcOutbox) -> Vec<String> {
        if self.relaunched {
            return std::mem::take(&mut self.sent);
        }
        if self.ask_on_hello {
            vec![rpc.request("ping", serde_json::json!({})).1]
        } else {
            Vec::new()
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(at) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=at).collect();
            let line = String::from_utf8_lossy(&line).trim().to_owned();
            let body = match line.as_str() {
                "lost" => {
                    self.lost = true;
                    continue;
                }
                "turn" => EventBody::TurnStarted,
                "end" => ended(TurnStatus::Completed),
                "refuse" => {
                    self.refused = true;
                    EventBody::error("h7/test", "refused".into())
                }
                l => match l.strip_prefix("text:") {
                    Some(t) => EventBody::Text { text: t.into() },
                    None => continue,
                },
            };
            out.push(BackendEvent::main(body));
        }
        out
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        Vec::new()
    }

    fn exited(&mut self, stderr_tail: &str) -> Vec<BackendEvent> {
        let lost = stderr_tail.contains("no such chat");
        self.lost |= lost;
        let e = EventBody::error(contract::SESSION_NOT_FOUND, "no such chat".into());
        lost.then(|| BackendEvent::main(e)).into_iter().collect()
    }

    fn refused(&self) -> bool {
        self.refused
    }

    fn take_lines(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        Vec::new()
    }

    fn on_response(
        &mut self,
        _sent: Sent,
        _response: RpcResponse,
        _rpc: &mut RpcOutbox,
    ) -> Reaction {
        Reaction::default()
    }

    fn input(&mut self, input: Input, _rpc: &mut RpcOutbox) -> Result<Reaction, DriverError> {
        match input {
            Input::User { text, .. } => {
                if self.fallback.is_some() && !self.relaunched {
                    self.sent.push(text.clone());
                }
                Ok(Reaction::lines(vec![text]))
            }
            _ => Err(DriverError::Unsupported("anything but text")),
        }
    }

    fn fallback(&self) -> Option<LaunchSpec> {
        self.fallback.as_deref().map(sh_spec)
    }

    fn relaunch_due(&self) -> bool {
        self.lost && !self.relaunched
    }

    fn relaunched(&mut self) {
        self.relaunched = true;
        self.buf.clear();
    }
}

fn options() -> ProcessOptions {
    ProcessOptions {
        stall: Duration::from_millis(150),
        tick: Duration::from_millis(20),
        ..ProcessOptions::default()
    }
}

fn start(driver: Box<ShDriver>) -> (CliEngine, Receiver<SessionEvent>) {
    CliEngine::spawn(
        driver,
        &SessionStart::new("sh", "/"),
        &Vault::new(),
        options(),
    )
    .unwrap()
}

async fn next_body(events: &mut Receiver<SessionEvent>) -> EventBody {
    match tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        SessionEvent::Backend(e) => e.body,
        SessionEvent::Exited { .. } => panic!("exited early"),
    }
}

async fn rest(events: &mut Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
        out.push(e);
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_goes_to_stdin_and_output_comes_back_as_events() {
    let (engine, mut events) = start(sh("while read l; do echo \"text:$l\"; done"));
    assert!(engine.pid().is_some());
    engine
        .send(Input::User {
            text: "hi".into(),
            images: vec![],
        })
        .await
        .unwrap();
    assert_eq!(
        next_body(&mut events).await,
        EventBody::Text { text: "hi".into() }
    );
    let refused = engine.send(Input::Interrupt).await.unwrap_err();
    assert!(matches!(
        refused,
        EngineError::Driver(DriverError::Unsupported(_))
    ));
    let end = Box::new(engine).stop(Duration::from_secs(2)).await;
    assert_eq!((end.session_id, end.stopped), (None, Stopped::Ended));
    let tail = rest(&mut events).await;
    // sh sees stdin close and exits by itself within the grace: code 0, no kill.
    assert!(
        matches!(
            tail.last(),
            Some(SessionEvent::Exited {
                code: Some(0),
                expected: true,
                ..
            })
        ),
        "{tail:?}"
    );
    assert!(
        !tail.iter().any(
            |e| matches!(e, SessionEvent::Backend(b) if matches!(b.body, EventBody::Notice { .. }))
        ),
        "a stop is not an error: {tail:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_is_a_coded_error_with_the_last_stderr_line() {
    let (_engine, mut events) = start(sh("echo text:boom; echo 'it broke' >&2; exit 3"));
    let all = rest(&mut events).await;
    let bodies: Vec<&EventBody> = all
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Backend(b) => Some(&b.body),
            _ => None,
        })
        .collect();
    assert_eq!(
        bodies[0],
        &EventBody::Text {
            text: "boom".into()
        }
    );
    assert!(bodies.iter().any(|b| matches!(b, EventBody::Notice { code: Some(code), text, .. } if code == codes::EXITED && text.contains("it broke") && text.contains('3'))), "{bodies:?}");
    match all.last() {
        Some(SessionEvent::Exited {
            code,
            expected,
            stderr_tail,
        }) => {
            assert_eq!((*code, *expected), (Some(3), false));
            assert!(stderr_tail.contains("it broke"));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_turn_is_ended_when_the_process_dies() {
    let (_engine, mut events) = start(sh("echo turn; echo text:half; exit 1"));
    let all = rest(&mut events).await;
    assert!(
        all.iter()
            .any(|e| matches!(e, SessionEvent::Backend(b) if b.body == ended(TurnStatus::Failed))),
        "{all:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_polled_late_still_gives_the_cli_its_grace() {
    // The stop is asked when `stop` is called, not when its future is first
    // polled: dropping the engine in between must not read as a drop (kill).
    let (engine, mut events) = start(sh(
        "while read l; do :; done; sleep 0.2; echo text:bye; exit 0",
    ));
    let stopping = Box::new(engine).stop(Duration::from_secs(2));
    tokio::time::sleep(Duration::from_millis(100)).await;
    stopping.await;
    let tail = rest(&mut events).await;
    assert!(
        tail.iter().any(
            |e| matches!(e, SessionEvent::Backend(b) if b.body == EventBody::Text { text: "bye".into() })
        ),
        "{tail:?}"
    );
    assert!(
        matches!(
            tail.last(),
            Some(SessionEvent::Exited {
                code: Some(0),
                expected: true,
                ..
            })
        ),
        "{tail:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_handed_to_another_task_still_gives_the_cli_its_grace() {
    let (engine, mut events) = start(sh(
        "while read l; do :; done; sleep 0.2; echo text:bye; exit 0",
    ));
    let stopping = tokio::spawn(Box::new(engine).stop(Duration::from_secs(2)));
    stopping.await.unwrap();
    let tail = rest(&mut events).await;
    assert!(
        matches!(
            tail.last(),
            Some(SessionEvent::Exited {
                code: Some(0),
                expected: true,
                ..
            })
        ),
        "{tail:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_kills_a_process_that_ignores_its_closed_stdin() {
    let (engine, mut events) = start(sh("trap '' TERM HUP; while true; do sleep 1; done"));
    let started = Instant::now();
    let life = engine.life().unwrap();
    assert!(!life.over());
    let end = Box::new(engine).stop(Duration::from_millis(200)).await;
    assert_eq!(end.stopped, Stopped::Killed);
    assert!(life.over());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    let tail = rest(&mut events).await;
    assert!(matches!(
        tail.last(),
        Some(SessionEvent::Exited { expected: true, .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_request_is_reported_stalled_once() {
    let mut driver = sh("cat > /dev/null");
    driver.ask_on_hello = true;
    let (engine, mut events) = start(driver);
    let body = next_body(&mut events).await;
    assert!(
        matches!(&body, EventBody::Notice { code: Some(code), text, .. } if code == codes::STALLED && text.contains("ping")),
        "{body:?}"
    );
    let more = tokio::time::timeout(Duration::from_millis(400), events.recv()).await;
    assert!(more.is_err(), "told once: {more:?}");
    Box::new(engine).stop(Duration::from_millis(500)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_to_an_ended_process_is_gone() {
    let (engine, mut events) = start(sh("exit 0"));
    rest(&mut events).await;
    let err = engine
        .send(Input::User {
            text: "late".into(),
            images: vec![],
        })
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Gone));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_input_never_stops_the_reading_of_output() {
    // The CLI writes more than a pipe holds before it reads stdin, while H7
    // writes a line larger than a pipe holds: neither side may wait on the other.
    let script = "i=0; while [ $i -lt 20000 ]; do echo text:$i; i=$((i+1)); done; read l; echo text:got-${#l}";
    let (engine, mut events) = start(sh(script));
    // Events are read while the input is sent: the run loop waits on a full
    // event channel (backpressure), so a consumer that awaits `send` before
    // reading events can wait on itself.
    let sending = engine.send(Input::User {
        text: "x".repeat(200_000),
        images: vec![],
    });
    let reading = async {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(
                Instant::now() < deadline,
                "stdin and stdout waited on each other"
            );
            if next_body(&mut events).await
                == (EventBody::Text {
                    text: "got-200000".into(),
                })
            {
                break;
            }
        }
    };
    let (sent, ()) = tokio::time::timeout(Duration::from_secs(40), async {
        tokio::join!(sending, reading)
    })
    .await
    .expect("stdin and stdout waited on each other");
    sent.unwrap();
    Box::new(engine).stop(Duration::from_millis(500)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_returns_when_nobody_reads_the_events() {
    let small = ProcessOptions {
        channel: 2,
        ..options()
    };
    let (engine, _unread) = CliEngine::spawn(
        sh("while true; do echo text:flood; done"),
        &SessionStart::new("sh", "/"),
        &Vault::new(),
        small,
    )
    .unwrap();
    // The channel fills and the run loop waits on it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let stopped = tokio::time::timeout(
        Duration::from_secs(6),
        Box::new(engine).stop(Duration::from_millis(200)),
    )
    .await;
    assert!(stopped.is_ok(), "stop waited for a reader that never came");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_after_the_cli_closed_its_stdin_is_gone() {
    let (engine, mut events) = start(sh("exec 0<&-; echo text:closed; sleep 5"));
    assert_eq!(
        next_body(&mut events).await,
        EventBody::Text {
            text: "closed".into()
        }
    );
    // The first may be queued before the writer finds the pipe broken: then
    // its loss is told, not silent.
    let first = engine
        .send(Input::User {
            text: "first".into(),
            images: vec![],
        })
        .await;
    match first {
        Ok(()) => {
            let body = next_body(&mut events).await;
            assert!(
                matches!(&body, EventBody::Notice { code: Some(code), text, .. } if code == codes::INPUT_REFUSED && text.contains("1 message")),
                "{body:?}"
            );
        }
        Err(err) => assert!(matches!(err, EngineError::Gone), "{err:?}"),
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let err = engine
        .send(Input::User {
            text: "second".into(),
            images: vec![],
        })
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Gone), "{err:?}");
    Box::new(engine).stop(Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_that_cannot_start_is_a_spawn_error() {
    let driver = Box::new(MissingDriver(sh("")));
    let err = CliEngine::spawn(
        driver,
        &SessionStart::new("x", "/"),
        &Vault::new(),
        options(),
    )
    .err()
    .unwrap();
    assert_eq!(err.code(), codes::SPAWN_FAILED);
}

/// A ShDriver whose program does not exist.
struct MissingDriver(Box<ShDriver>);

impl CliDriver for MissingDriver {
    fn launch(&self) -> Result<LaunchSpec, DriverError> {
        Ok(LaunchSpec::new("/definitely/not/here", "/"))
    }
    fn hello(&mut self, rpc: &mut RpcOutbox) -> Vec<String> {
        self.0.hello(rpc)
    }
    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        self.0.feed(bytes)
    }
    fn finish(&mut self) -> Vec<BackendEvent> {
        self.0.finish()
    }
    fn take_lines(&mut self) -> Vec<String> {
        self.0.take_lines()
    }
    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.0.take_responses()
    }
    fn on_response(&mut self, sent: Sent, response: RpcResponse, rpc: &mut RpcOutbox) -> Reaction {
        self.0.on_response(sent, response, rpc)
    }
    fn input(&mut self, input: Input, rpc: &mut RpcOutbox) -> Result<Reaction, DriverError> {
        self.0.input(input, rpc)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_killed_by_a_signal_names_the_signal() {
    let (_engine, mut events) = start(sh("kill -9 $$"));
    let all = rest(&mut events).await;
    assert!(all.iter().any(|e| matches!(e, SessionEvent::Backend(b) if matches!(&b.body, EventBody::Notice { code: Some(code), text, .. } if code == codes::EXITED && text.contains("signal 9")))), "{all:?}");
    assert!(
        matches!(
            all.last(),
            Some(SessionEvent::Exited {
                code: None,
                expected: false,
                ..
            })
        ),
        "{all:?}"
    );
}

/// The codes of the notices a CLI left.
fn codes_of(events: &[SessionEvent]) -> Vec<&str> {
    let codes = events.iter().filter_map(|e| match e {
        SessionEvent::Backend(b) => match &b.body {
            EventBody::Notice { code, .. } => code.as_deref(),
            _ => None,
        },
        SessionEvent::Exited { .. } => None,
    });
    codes.collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_session_ends_its_process() {
    // One that ends when its input closes, and one that has to be killed.
    for script in [
        "echo refuse; read l",
        "echo refuse; while true; do sleep 1; done",
    ] {
        let quick = ProcessOptions {
            refused_grace: Duration::from_millis(100),
            ..options()
        };
        let start = SessionStart::new("sh", "/");
        let (engine, mut events) =
            CliEngine::spawn(sh(script), &start, &Vault::new(), quick).unwrap();
        let all = rest(&mut events).await;
        assert!(
            matches!(
                all.last(),
                Some(SessionEvent::Exited {
                    expected: false,
                    ..
                })
            ),
            "{script}: {all:?}"
        );
        assert_eq!(codes_of(&all), ["h7/test"], "told once: {script}");
        assert!(engine.life().unwrap().over());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_driver_tells_that_a_chat_is_missing_in_place_of_the_exit() {
    let (_engine, mut events) = start(sh("echo 'no such chat' >&2; exit 1"));
    let all = rest(&mut events).await;
    assert_eq!(codes_of(&all), [contract::SESSION_NOT_FOUND]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_engine_still_says_when_its_process_is_gone() {
    let (engine, _events) = start(sh("trap '' TERM HUP; while true; do sleep 1; done"));
    let life = engine.life().unwrap();
    drop(engine);
    assert!(life.wait_over(Duration::from_secs(5)).await);
}

#[tokio::test(start_paused = true)]
async fn a_process_is_gone_only_once_that_is_seen() {
    let limit = Duration::from_secs(5);
    let (over, life) = Life::new();
    assert!(!life.wait_over(limit).await);
    over.send(true).unwrap();
    assert!(life.wait_over(limit).await && life.over());
    // Whoever watched it is gone without having seen its end.
    let (over, life) = Life::new();
    drop(over);
    assert!(!life.wait_over(limit).await && !life.over());
}

/// The backend events of `all`, in order.
fn bodies(all: &[SessionEvent]) -> Vec<&EventBody> {
    (all.iter())
        .filter_map(|e| match e {
            SessionEvent::Backend(b) => Some(&b.body),
            SessionEvent::Exited { .. } => None,
        })
        .collect()
}

fn coded<'a>(bodies: &[&'a EventBody]) -> Vec<&'a str> {
    (bodies.iter())
        .filter_map(|b| match b {
            EventBody::Notice {
                code: Some(code), ..
            } => Some(code.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_that_lost_its_chat_is_replaced_by_the_fallback() {
    let (engine, mut events) = start(sh_or(
        "echo 'no such chat' >&2; exit 1",
        "while read l; do echo \"text:$l\"; done",
    ));
    let first = engine.pid();
    // The input reaches the fallback process.
    engine
        .send(Input::User {
            text: "hi".into(),
            images: vec![],
        })
        .await
        .unwrap();
    let mut seen = Vec::new();
    loop {
        let body = next_body(&mut events).await;
        let text = matches!(body, EventBody::Text { .. });
        seen.push(body);
        if text {
            break;
        }
    }
    assert_eq!(
        seen.last(),
        Some(&EventBody::Text { text: "hi".into() }),
        "{seen:?}"
    );
    // The lost chat is told; its exit is no error. A write that raced
    // the exit is not told as lost: the fallback got the message again.
    let seen: Vec<&EventBody> = seen.iter().collect();
    assert_eq!(coded(&seen), [contract::SESSION_NOT_FOUND], "{seen:?}");
    // The engine says the process that runs now.
    assert!(engine.pid().is_some() && engine.pid() != first);
    Box::new(engine).stop(Duration::from_secs(2)).await;
    let tail = rest(&mut events).await;
    assert!(
        matches!(
            tail.last(),
            Some(SessionEvent::Exited { expected: true, .. })
        ),
        "{tail:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_write_is_told_when_no_fallback_starts() {
    let (engine, mut events) = start(sh_or(
        "exec 0<&-; echo text:closed; sleep 1",
        "echo text:fallback",
    ));
    assert_eq!(
        next_body(&mut events).await,
        EventBody::Text {
            text: "closed".into()
        }
    );
    let first = engine
        .send(Input::User {
            text: "first".into(),
            images: vec![],
        })
        .await;
    let all = rest(&mut events).await;
    // Kept while a fallback could send it again, then told at the end.
    let want: &[&str] = match first {
        Ok(()) => &[codes::INPUT_REFUSED, codes::EXITED],
        Err(_) => &[codes::EXITED],
    };
    assert_eq!(coded(&bodies(&all)), want, "{all:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_that_goes_on_after_losing_its_chat_is_ended_for_the_fallback() {
    let (engine, mut events) = start(sh_or(
        "echo lost; while read l; do :; done",
        "echo text:fresh; while read l; do :; done",
    ));
    assert_eq!(
        next_body(&mut events).await,
        EventBody::Text {
            text: "fresh".into()
        }
    );
    Box::new(engine).stop(Duration::from_secs(2)).await;
    let all = rest(&mut events).await;
    assert!(coded(&bodies(&all)).is_empty(), "{all:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fallback_runs_once() {
    let lost = "echo 'no such chat' >&2; exit 1";
    let (_engine, mut events) = start(sh_or(lost, lost));
    let all = rest(&mut events).await;
    // Each process tells its lost chat; only the second exit is an error.
    assert_eq!(
        coded(&bodies(&all)),
        [
            contract::SESSION_NOT_FOUND,
            contract::SESSION_NOT_FOUND,
            codes::EXITED
        ],
        "{all:?}"
    );
    assert!(
        matches!(
            all.last(),
            Some(SessionEvent::Exited {
                code: Some(1),
                expected: false,
                ..
            })
        ),
        "{all:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_fallback_a_lost_chat_ends_the_session() {
    let (_engine, mut events) = start(sh("echo lost; echo 'no such chat' >&2; exit 1"));
    let all = rest(&mut events).await;
    assert_eq!(
        coded(&bodies(&all)),
        [contract::SESSION_NOT_FOUND, codes::EXITED],
        "{all:?}"
    );
}

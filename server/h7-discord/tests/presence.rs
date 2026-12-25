//! The presence client against a fake Discord: a pipe (Windows) or socket
//! (Unix) server of the tests' own, under a name of their own. Nothing here
//! connects to a real Discord.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_discord::{Activity, CLOSE, FRAME, HANDSHAKE, Options, Presence, Status};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// What the fake received: the connection's number, the opcode and JSON.
type Log = Arc<Mutex<Vec<(usize, u32, Value)>>>;

/// How the fake answers a handshake.
#[derive(Clone)]
enum Answer {
    Ready,
    Refuse(&'static str),
    /// Ready, but answers `evt: ERROR` to an activity with these details.
    RefuseDetails(&'static str),
    /// The first connection's READY waits for the gate; later ones are
    /// ready at once.
    Gated(Arc<tokio::sync::Notify>),
    /// Refuses this app id; ready for any other.
    RefuseId(&'static str),
    /// Ready, but the first connection's update number `n` (from 1)
    /// waits for the gate and then the connection closes unanswered.
    DropSet(usize, Arc<tokio::sync::Notify>),
}

struct FakeDiscord {
    runtime: Option<tokio::runtime::Runtime>,
    log: Log,
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A fresh endpoint name, never Discord's.
fn endpoint() -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("h7-test-discord-{}-{n}", std::process::id());
    if cfg!(windows) {
        PathBuf::from(format!(r"\\.\pipe\{name}"))
    } else {
        std::env::temp_dir().join(name)
    }
}

async fn read_frame<S: AsyncRead + Unpin>(s: &mut S) -> Option<(u32, Value)> {
    let mut header = [0u8; 8];
    s.read_exact(&mut header).await.ok()?;
    let op = u32::from_le_bytes(header[..4].try_into().unwrap());
    let len = u32::from_le_bytes(header[4..].try_into().unwrap());
    let mut body = vec![0u8; len as usize];
    s.read_exact(&mut body).await.ok()?;
    Some((op, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

async fn write_frame<S: AsyncWrite + Unpin>(s: &mut S, op: u32, body: Value) -> Option<()> {
    let mut bytes = Vec::new();
    h7_discord::write_frame(&mut bytes, op, &body).ok()?;
    s.write_all(&bytes).await.ok()
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, conn: usize, log: Log, answer: Answer) {
    let mut updates = 0;
    while let Some((op, body)) = read_frame(&mut s).await {
        log.lock().unwrap().push((conn, op, body.clone()));
        if op == FRAME {
            updates += 1;
        }
        match (op, &answer) {
            (HANDSHAKE, Answer::Gated(gate)) => {
                if conn == 1 {
                    gate.notified().await;
                }
                let ready = json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}});
                write_frame(&mut s, FRAME, ready).await;
            }
            (HANDSHAKE, Answer::RefuseId(bad)) if body["client_id"] == *bad => {
                let close = json!({"code": 4000, "message": "Invalid Client ID"});
                write_frame(&mut s, CLOSE, close).await;
                return;
            }
            (
                HANDSHAKE,
                Answer::Ready
                | Answer::RefuseDetails(_)
                | Answer::RefuseId(_)
                | Answer::DropSet(..),
            ) => {
                let ready = json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}});
                write_frame(&mut s, FRAME, ready).await;
            }
            (HANDSHAKE, Answer::Refuse(why)) => {
                write_frame(&mut s, CLOSE, json!({"code": 4000, "message": why})).await;
                return;
            }
            (FRAME, Answer::DropSet(n, gate)) if conn == 1 && updates == *n => {
                gate.notified().await;
                return;
            }
            (FRAME, Answer::RefuseDetails(bad)) if body["args"]["activity"]["details"] == *bad => {
                let data = json!({"code": 4000, "message": "child \"details\" fails"});
                let reply = json!({"cmd": body["cmd"], "nonce": body["nonce"], "evt": "ERROR", "data": data});
                write_frame(&mut s, FRAME, reply).await;
            }
            (FRAME, _) => {
                let reply =
                    json!({"cmd": body["cmd"], "nonce": body["nonce"], "evt": null, "data": {}});
                write_frame(&mut s, FRAME, reply).await;
            }
            (CLOSE, _) => return,
            _ => {}
        }
    }
}

impl FakeDiscord {
    fn start(at: &Path, answer: Answer) -> FakeDiscord {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let log: Log = Arc::default();
        let (at, l) = (at.to_path_buf(), Arc::clone(&log));
        let (ready, listening) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            let mut conn = 0;
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ServerOptions;
                let mut server = ServerOptions::new()
                    .first_pipe_instance(true)
                    .create(&at)
                    .unwrap();
                ready.send(()).unwrap();
                loop {
                    if server.connect().await.is_err() {
                        return;
                    }
                    let connected = server;
                    server = ServerOptions::new().create(&at).unwrap();
                    conn += 1;
                    tokio::spawn(serve(connected, conn, Arc::clone(&l), answer.clone()));
                }
            }
            #[cfg(unix)]
            {
                let _ = std::fs::remove_file(&at);
                let listener = tokio::net::UnixListener::bind(&at).unwrap();
                ready.send(()).unwrap();
                while let Ok((stream, _)) = listener.accept().await {
                    conn += 1;
                    tokio::spawn(serve(stream, conn, Arc::clone(&l), answer.clone()));
                }
            }
        });
        listening.recv().unwrap();
        FakeDiscord {
            runtime: Some(runtime),
            log,
        }
    }

    /// Discord quits: its pipe and every connection close.
    fn quit(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }

    fn frames(&self) -> Vec<(usize, u32, Value)> {
        self.log.lock().unwrap().clone()
    }

    /// The activities set, in order (`Null` for a clear).
    fn activities(&self) -> Vec<Value> {
        (self.frames().into_iter())
            .filter(|(_, op, body)| *op == FRAME && body["cmd"] == "SET_ACTIVITY")
            .map(|(_, _, body)| body["args"]["activity"].clone())
            .collect()
    }
}

impl Drop for FakeDiscord {
    fn drop(&mut self) {
        self.quit();
    }
}

fn options(endpoints: Vec<PathBuf>, client_id: &str) -> Options {
    let id = client_id.to_string();
    Options {
        client_id: Arc::new(move || id.clone()),
        endpoints,
        retry: Duration::from_millis(100),
        min_interval: Duration::from_millis(10),
        pid: 4242,
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn working(details: &str) -> Activity {
    Activity {
        details: Some(details.into()),
        state: Some("Working".into()),
        large_image: Some("h7".into()),
        large_text: Some("h7.dev".into()),
        ..Activity::default()
    }
}

#[test]
fn it_shakes_hands_then_sets_the_activity_with_the_pid_and_a_nonce() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![at], "1234"));
    assert_eq!(presence.status(), Status::Unused);
    presence.set(working("Fixing the build"));
    wait_until("the activity", || discord.activities().len() == 1);
    let frames = discord.frames();
    assert_eq!(frames[0].1, HANDSHAKE);
    assert_eq!(frames[0].2, json!({"v": 1, "client_id": "1234"}));
    let set = &frames[1].2;
    assert_eq!(set["cmd"], "SET_ACTIVITY");
    assert_eq!(set["args"]["pid"], 4242);
    assert!(
        set["nonce"].as_str().is_some_and(|n| !n.is_empty()),
        "{set}"
    );
    assert_eq!(
        set["args"]["activity"],
        json!({
            "details": "Fixing the build",
            "state": "Working",
            "assets": {"large_image": "h7", "large_text": "h7.dev"},
        })
    );
    assert_eq!(presence.status(), Status::Connected);
    assert_eq!(presence.describe(), "connected to Discord");
}

#[test]
fn nothing_connects_until_an_activity_is_set() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let presence = Presence::start(Options {
        client_id: Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
            "1234".into()
        }),
        ..options(vec![at], "")
    });
    // Several `retry`s (100 ms).
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(presence.status(), Status::Unused);
    assert!(discord.frames().is_empty());
    // Nor is the fallback app id asked for.
    assert_eq!(asked.load(Ordering::Relaxed), 0);
    presence.set(working("one"));
    wait_until("the card", || discord.activities().len() == 1);
    assert!(asked.load(Ordering::Relaxed) > 0);
}

#[test]
fn without_discord_it_waits_quietly_and_finds_it_once_it_starts() {
    let at = endpoint();
    let presence = Presence::start(options(vec![at.clone()], "1234"));
    presence.set(working("one"));
    wait_until("waiting", || presence.status() == Status::Waiting);
    assert_eq!(
        presence.describe(),
        "Discord is not running; trying every 100 ms"
    );
    presence.set(working("two"));
    let discord = FakeDiscord::start(&at, Answer::Ready);
    wait_until("the activity", || !discord.activities().is_empty());
    // Only the latest one.
    assert_eq!(discord.activities().len(), 1);
    assert_eq!(discord.activities()[0]["details"], "two");
    assert_eq!(presence.status(), Status::Connected);
}

#[test]
fn it_uses_the_first_endpoint_that_answers() {
    let (missing, at) = (endpoint(), endpoint());
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![missing, at], "1234"));
    presence.set(working("one"));
    wait_until("the activity", || discord.activities().len() == 1);
}

#[test]
fn without_an_app_id_it_never_connects_and_says_how_to_set_one() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let id = Arc::new(Mutex::new(String::new()));
    let ask = Arc::clone(&id);
    let presence = Presence::start(Options {
        client_id: Arc::new(move || ask.lock().unwrap().clone()),
        ..options(vec![at], "")
    });
    presence.set(working("one"));
    wait_until("no app id", || presence.status() == Status::NoClientId);
    assert!(
        presence
            .describe()
            .contains("client_id under [plugins.discord]"),
        "{}",
        presence.describe()
    );
    std::thread::sleep(Duration::from_millis(250));
    assert!(discord.frames().is_empty());

    // Set in config.toml later: it connects without a restart.
    *id.lock().unwrap() = "5678".into();
    wait_until("the activity", || discord.activities().len() == 1);
    assert_eq!(discord.frames()[0].2["client_id"], "5678");
}

#[test]
fn a_refused_app_id_is_reported_and_tried_again_later() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Refuse("Invalid Client ID"));
    let presence = Presence::start(options(vec![at], "1111"));
    presence.set(working("one"));
    wait_until("refused", || {
        presence.status() == Status::Refused("Invalid Client ID".into())
    });
    assert_eq!(
        presence.describe(),
        "Discord refused the app id (Invalid Client ID); trying every 100 ms"
    );
    wait_until("a second try", || {
        discord.frames().iter().filter(|f| f.1 == HANDSHAKE).count() >= 2
    });
    assert!(discord.activities().is_empty());
}

#[test]
fn it_reconnects_when_discord_restarts_and_shows_the_latest_activity() {
    let at = endpoint();
    let mut first = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![at.clone()], "1234"));
    presence.set(working("one"));
    wait_until("the first activity", || first.activities().len() == 1);
    first.quit();

    presence.set(working("two"));
    wait_until("waiting", || presence.status() == Status::Waiting);
    let second = FakeDiscord::start(&at, Answer::Ready);
    presence.set(working("three"));
    wait_until("the activity again", || {
        second
            .activities()
            .last()
            .is_some_and(|a| a["details"] == "three")
    });
    let frames = second.frames();
    assert_eq!(frames[0].1, HANDSHAKE, "{frames:?}");
    assert_eq!(presence.status(), Status::Connected);
}

// The card users see most is unchanged: "Idle" with a window open. A
// Discord restart must be noticed without a new activity, and the same
// activity set again must reach the new Discord.
#[test]
fn a_discord_restart_is_noticed_and_the_same_activity_comes_back() {
    let at = endpoint();
    let mut first = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![at.clone()], "1234"));
    presence.set(working("idle"));
    wait_until("the first activity", || !first.activities().is_empty());
    first.quit();

    // Nothing new is set, yet the dead connection is found.
    wait_until("waiting", || presence.status() == Status::Waiting);
    presence.set(working("idle"));
    let second = FakeDiscord::start(&at, Answer::Ready);
    wait_until("the same activity again", || {
        (second.activities().last()).is_some_and(|a| a["details"] == "idle")
    });
    assert_eq!(presence.status(), Status::Connected);
}

#[test]
fn it_sends_at_most_one_update_per_interval_keeping_the_latest() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(Options {
        min_interval: Duration::from_millis(400),
        // No check of the idle connection during the test.
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    // The first goes out after this moment, and the next no sooner than
    // 400 ms after it. (Timed from when the test saw the first, a loaded
    // runner that saw it late made the gap look short.)
    let before_first = Instant::now();
    presence.set(working("first"));
    wait_until("the first", || discord.activities().len() == 1);
    for details in ["second", "third", "fourth"] {
        presence.set(working(details));
    }
    wait_until("the latest", || discord.activities().len() == 2);
    let gap = before_first.elapsed();
    assert!(gap >= Duration::from_millis(400), "{gap:?}");
    std::thread::sleep(Duration::from_millis(500));
    let details: Vec<Value> = (discord.activities().iter())
        .map(|a| a["details"].clone())
        .collect();
    assert_eq!(details, [json!("first"), json!("fourth")]);

    // The same activity again is not an update.
    presence.set(working("fourth"));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(discord.activities().len(), 2);
}

#[test]
fn stopping_clears_the_activity_and_closes() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![at], "1234"));
    presence.set(working("one"));
    wait_until("the activity", || discord.activities().len() == 1);
    presence.stop(Duration::from_secs(5));
    let activities = discord.activities();
    assert_eq!(activities.len(), 2, "{activities:?}");
    assert_eq!(activities[1], Value::Null);
    wait_until("the close", || {
        discord.frames().iter().any(|f| f.1 == CLOSE)
    });
    assert_eq!(presence.status(), Status::Stopped);

    // A clear needs no update when nothing shows.
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![at], "1234"));
    presence.set(working("one"));
    wait_until("the activity", || discord.activities().len() == 1);
    presence.clear();
    wait_until("the clear", || discord.activities().len() == 2);
    presence.stop(Duration::from_secs(5));
    assert_eq!(discord.activities().len(), 2);
}

#[test]
fn a_refused_update_clears_the_card_instead_of_leaving_the_old_one() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::RefuseDetails("refused"));
    let presence = Presence::start(options(vec![at], "1234"));
    presence.set(working("Waiting for you"));
    wait_until("the first", || discord.activities().len() == 1);
    presence.set(working("refused"));
    // Discord keeps the last card it took, so the refused one is followed
    // by a clear rather than leaving "Waiting for you" up.
    wait_until("the clear", || discord.activities().len() == 3);
    let activities = discord.activities();
    assert_eq!(activities[1]["details"], "refused");
    assert_eq!(activities[2], Value::Null, "{activities:?}");
    wait_until("the error in /plugin info", || {
        presence
            .describe()
            .ends_with("Discord refused the last update: child \"details\" fails")
    });

    // The next different card goes out, and nothing more is cleared.
    presence.set(working("Working"));
    wait_until("the next", || discord.activities().len() == 4);
    assert_eq!(discord.activities()[3]["details"], "Working");
    wait_until("the error gone", || {
        presence.describe() == "connected to Discord"
    });

    // On stop, what shows is cleared once.
    presence.stop(Duration::from_secs(5));
    assert_eq!(discord.activities().len(), 5);
}

/// The SET_ACTIVITY details each connection got, by the app id it shook
/// hands with.
fn sent_per_app(discord: &FakeDiscord) -> Vec<(String, Value)> {
    let frames = discord.frames();
    let app = |conn: usize| {
        (frames.iter())
            .find(|(c, op, _)| *c == conn && *op == HANDSHAKE)
            .map(|(_, _, body)| body["client_id"].as_str().unwrap_or("").to_string())
            .unwrap_or_default()
    };
    (frames.iter())
        .filter(|(_, op, body)| *op == FRAME && body["cmd"] == "SET_ACTIVITY")
        .map(|(c, _, body)| (app(*c), body["args"]["activity"]["details"].clone()))
        .collect()
}

// A new app id that comes while the old one's handshake waits for READY
// must not send its activity over the old app's connection.
#[test]
fn an_app_id_that_changes_during_the_handshake_is_never_shown_under_the_old_app() {
    let at = endpoint();
    let gate = Arc::new(tokio::sync::Notify::new());
    let discord = FakeDiscord::start(&at, Answer::Gated(Arc::clone(&gate)));
    let presence = Presence::start(Options {
        // A wrong send would hold the right one back this long.
        min_interval: Duration::from_secs(3),
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    presence.set_as(Some("111"), working("one"));
    wait_until("the first handshake", || {
        discord.frames().iter().any(|f| f.1 == HANDSHAKE)
    });
    presence.set_as(Some("222"), working("two"));
    assert_eq!(presence.app_id(), "222");
    // READY for 111 only once the app id has changed.
    gate.notify_one();
    wait_until("the activity under 222", || {
        sent_per_app(&discord).contains(&("222".into(), json!("two")))
    });
    assert_eq!(sent_per_app(&discord), [("222".into(), json!("two"))]);
}

// A stop that gives up waiting during the handshake: the activity queued
// before it never goes out once READY comes.
#[test]
fn a_stop_during_the_handshake_never_shows_the_activity() {
    let at = endpoint();
    let gate = Arc::new(tokio::sync::Notify::new());
    let discord = FakeDiscord::start(&at, Answer::Gated(Arc::clone(&gate)));
    let presence = Presence::start(options(vec![at], "1234"));
    presence.set(working("one"));
    wait_until("the handshake", || {
        discord.frames().iter().any(|f| f.1 == HANDSHAKE)
    });
    presence.stop(Duration::from_millis(50));
    gate.notify_one();
    wait_until("the close", || {
        discord.frames().iter().any(|f| f.1 == CLOSE)
    });
    assert_eq!(discord.activities(), Vec::<Value>::new());
}

// After a refusal, a corrected app id is tried at once, not after `retry`.
#[test]
fn a_corrected_app_id_does_not_wait_out_the_refusal() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::RefuseId("13"));
    let presence = Presence::start(Options {
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    presence.set_as(Some("13"), working("one"));
    wait_until("refused", || {
        presence.status() == Status::Refused("Invalid Client ID".into())
    });
    let fixed = Instant::now();
    presence.set_as(Some("14"), working("one"));
    wait_until("the activity under 14", || {
        sent_per_app(&discord).contains(&("14".into(), json!("one")))
    });
    assert!(
        fixed.elapsed() < Duration::from_secs(5),
        "{:?}",
        fixed.elapsed()
    );
    assert_eq!(presence.status(), Status::Connected);
}

fn handshakes(discord: &FakeDiscord) -> usize {
    (discord.frames().iter())
        .filter(|f| f.1 == HANDSHAKE)
        .count()
}

/// Two plugins that alternate app ids, an event every 10 ms for a second.
fn alternate(presence: &Presence) {
    for i in 0..100 {
        let id = if i % 2 == 0 { "111" } else { "222" };
        presence.set_as(Some(id), working(id));
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Each new app id needs a handshake: they go at most one per interval,
// never one per event.
#[test]
fn alternating_app_ids_reconnect_at_most_once_per_interval() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(Options {
        min_interval: Duration::from_millis(250),
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    let start = Instant::now();
    alternate(&presence);
    let most = start.elapsed().as_millis() / 250 + 2;
    let n = handshakes(&discord);
    assert!(n as u128 <= most, "{n} handshakes, at most {most}");
    // The last app id still wins.
    wait_until("the last card", || {
        sent_per_app(&discord).last() == Some(&("222".into(), json!("222")))
    });
}

// The same holds when Discord refuses both.
#[test]
fn alternating_refused_app_ids_keep_the_backoff() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Refuse("Invalid Client ID"));
    let presence = Presence::start(Options {
        min_interval: Duration::from_millis(250),
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    let start = Instant::now();
    alternate(&presence);
    let most = start.elapsed().as_millis() / 250 + 2;
    let n = handshakes(&discord);
    assert!(n as u128 <= most, "{n} handshakes, at most {most}");
}

// A clear after a refusal leaves nothing to show: no more handshakes for
// the plugin's app id.
#[test]
fn a_clear_after_a_refusal_stops_the_retries() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Refuse("Invalid Client ID"));
    let presence = Presence::start(options(vec![at], "1234"));
    presence.set_as(Some("13"), working("one"));
    wait_until("refused", || {
        presence.status() == Status::Refused("Invalid Client ID".into())
    });
    presence.clear();
    // A try already under way may still land.
    std::thread::sleep(Duration::from_millis(50));
    let before = handshakes(&discord);
    // Several `retry`s (100 ms).
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(handshakes(&discord), before);
    // No try is coming, so it no longer says one is.
    assert_eq!(presence.status(), Status::Stopped);
    assert_eq!(presence.describe(), "stopped");
}

// A connection lost while a new app id waits must not let the new
// handshake go before `min_interval` after the last one.
#[test]
fn a_lost_connection_does_not_rush_a_pending_app_id() {
    let at = endpoint();
    let gate = Arc::new(tokio::sync::Notify::new());
    let discord = FakeDiscord::start(&at, Answer::DropSet(1, Arc::clone(&gate)));
    let presence = Presence::start(Options {
        min_interval: Duration::from_secs(3),
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    let start = Instant::now();
    presence.set_as(Some("111"), working("one"));
    wait_until("the first update", || discord.activities().len() == 1);
    presence.set_as(Some("222"), working("two"));
    // The update under 111 fails: the connection is gone.
    gate.notify_one();
    // Until 3 s after the first handshake, none for 222.
    while start.elapsed() < Duration::from_millis(2800) {
        assert_eq!(handshakes(&discord), 1, "{:?}", start.elapsed());
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_until("the card under 222", || {
        sent_per_app(&discord).contains(&("222".into(), json!("two")))
    });
    assert_eq!(handshakes(&discord), 2);
}

// An update whose reply never comes still counts: the next app id's
// first update waits `min_interval` after it, not after the last
// answered one.
#[test]
fn an_unanswered_update_still_counts_across_a_switch() {
    let at = endpoint();
    let gate = Arc::new(tokio::sync::Notify::new());
    let discord = FakeDiscord::start(&at, Answer::DropSet(2, Arc::clone(&gate)));
    let interval = Duration::from_secs(2);
    let presence = Presence::start(Options {
        min_interval: interval,
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    presence.set_as(Some("111"), working("one"));
    wait_until("the first update", || discord.activities().len() == 1);
    presence.set_as(Some("111"), working("two"));
    wait_until("the second update", || discord.activities().len() == 2);
    let second = Instant::now();
    presence.set_as(Some("222"), working("three"));
    // The second update gets no reply: the connection is gone.
    gate.notify_one();
    while second.elapsed() < interval - Duration::from_millis(200) {
        assert!(
            !sent_per_app(&discord).contains(&("222".into(), json!("three"))),
            "{:?}",
            second.elapsed()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_until("the card under 222", || {
        sent_per_app(&discord).contains(&("222".into(), json!("three")))
    });
}

// Asking for another app id after a refusal, then going back before it
// was tried, keeps the refused id's backoff.
#[test]
fn a_brief_other_app_id_keeps_the_refusal_backoff() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Refuse("Invalid Client ID"));
    let presence = Presence::start(Options {
        min_interval: Duration::from_secs(1),
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    presence.set_as(Some("13"), working("one"));
    wait_until("refused", || {
        presence.status() == Status::Refused("Invalid Client ID".into())
    });
    presence.set_as(Some("14"), working("one"));
    std::thread::sleep(Duration::from_millis(50));
    presence.set_as(Some("13"), working("one"));
    // Well past `min_interval`, well before `retry`.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(handshakes(&discord), 1);
}

// A clear while a new app id waits closes the old connection; the status
// says so instead of `connected`.
#[test]
fn a_clear_before_a_pending_switch_says_stopped() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(Options {
        min_interval: Duration::from_secs(2),
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    presence.set_as(Some("111"), working("one"));
    wait_until("the card", || discord.activities().len() == 1);
    presence.set_as(Some("222"), working("two"));
    presence.clear();
    wait_until("stopped", || presence.status() == Status::Stopped);
    wait_until("the close", || {
        discord.frames().iter().any(|f| f.1 == CLOSE)
    });
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(handshakes(&discord), 1);
    // A new card connects again.
    presence.set_as(Some("222"), working("three"));
    wait_until("the card under 222", || {
        sent_per_app(&discord).contains(&("222".into(), json!("three")))
    });
    assert_eq!(presence.status(), Status::Connected);
}

// An app id that is not 1 to 20 digits never reaches a handshake, nor
// replaces the connection.
#[test]
fn a_malformed_app_id_is_dropped() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(Options {
        // No check of the idle connection during the test.
        retry: Duration::from_secs(30),
        ..options(vec![at], "1234")
    });
    presence.set_as(Some("111"), working("one"));
    wait_until("the card", || discord.activities().len() == 1);
    let long = "9".repeat(21);
    for bad in ["12a", "x\"}", long.as_str()] {
        presence.set_as(Some(bad), working("two"));
    }
    assert_eq!(presence.app_id(), "111");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(handshakes(&discord), 1);
    assert_eq!(sent_per_app(&discord), [("111".into(), json!("one"))]);
}

// A fallback app id that is not 1 to 20 digits never reaches a
// handshake either: it counts as none.
#[test]
fn a_malformed_fallback_app_id_counts_as_none() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let presence = Presence::start(options(vec![at], "nope"));
    presence.set(working("one"));
    wait_until("no app id", || presence.status() == Status::NoClientId);
    assert!(!presence.has_client_id());
    std::thread::sleep(Duration::from_millis(250));
    assert!(discord.frames().is_empty());
}

// A clear that lands while the fallback app id is asked leaves nothing
// to show: no connection is made for it.
#[test]
fn a_clear_while_the_app_id_is_asked_does_not_connect() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let (asking, asked) = std::sync::mpsc::channel();
    let (answer, answered) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some((asking, answered)));
    let presence = Presence::start(Options {
        client_id: Arc::new(move || {
            // The first ask waits until the test has cleared.
            if let Some((asking, answered)) = gate.lock().unwrap().take() {
                asking.send(()).unwrap();
                answered.recv().unwrap();
            }
            "1234".into()
        }),
        ..options(vec![at], "")
    });
    presence.set(working("one"));
    asked.recv_timeout(Duration::from_secs(10)).unwrap();
    presence.clear();
    answer.send(()).unwrap();
    // Several `retry`s (100 ms).
    std::thread::sleep(Duration::from_millis(300));
    assert!(discord.frames().is_empty(), "{:?}", discord.frames());
    assert_eq!(presence.status(), Status::Stopped);
}

// The fallback app id is asked without the presence's lock held: a
// callback that calls into the presence must not deadlock.
#[test]
fn the_fallback_app_id_is_asked_outside_the_lock() {
    let at = endpoint();
    let discord = FakeDiscord::start(&at, Answer::Ready);
    let cell: Arc<std::sync::OnceLock<std::sync::Weak<Presence>>> = Arc::default();
    let ask = Arc::clone(&cell);
    let presence = Arc::new(Presence::start(Options {
        client_id: Arc::new(move || {
            if let Some(p) = ask.get().and_then(std::sync::Weak::upgrade) {
                let _ = p.status();
            }
            "1234".into()
        }),
        ..options(vec![at], "")
    }));
    cell.set(Arc::downgrade(&presence)).unwrap();
    presence.set(working("one"));
    wait_until("the card", || discord.activities().len() == 1);
    presence.stop(Duration::from_secs(5));
}

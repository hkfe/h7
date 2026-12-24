//! Approvals through plugin hooks (the gate), against the fake `claude`:
//! hooks never hold the session's lock, a slow or silent hook asks the
//! user after the deadline, a deny reaches Claude with who refused, and
//! "don't ask again" re-checks the waiting calls it covers.
//!
//! Hooks here answer on their own thread, as the plugin thread does: the
//! event pump is never held up by them.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_claude::ClaudeOnly;
use h7_core::gate::{GATE_DEADLINE, GateRequest, Narrow, OfferChoice, Policy, Verdicts};
use h7_core::{Approval, Core, Event, Open, Session};
use serde_json::Value;

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
    let dir = exe
        .ancestors()
        .find(|d| d.join(&name).is_file())
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(name)
}

struct World {
    temp: tempfile::TempDir,
    core: Core,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let h7 = temp.path().join("h7");
        fs::create_dir_all(&h7).unwrap();
        let config = format!("claude = '{}'\n", fake_claude().display());
        fs::write(h7.join("config.toml"), config).unwrap();
        let core = Core::new(h7, temp.path().join("claude"), Arc::new(ClaudeOnly)).unwrap();
        World { temp, core }
    }

    /// A session in a folder where fake-claude replays `fixture`.
    fn session(&self, fixture: &str) -> (Session, PathBuf) {
        let dir = self.temp.path().join("chat");
        fs::create_dir_all(&dir).unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../h7-claude/tests/fixtures")
            .join(fixture);
        fs::copy(from, dir.join("fake-claude.jsonl")).unwrap();
        (self.core.open(Open::New(dir.clone())).unwrap(), dir)
    }
}

fn until(events: &Receiver<Event>, stop: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .expect("event in time");
        let done = stop(&event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// The control responses fake-claude got, in order.
fn responses(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["type"] == "control_response")
        .collect()
}

/// Waits until fake-claude got `n` control responses (it logs each as it
/// reads it, a moment after it was sent), then returns them.
fn responses_soon(dir: &Path, n: usize) -> Vec<Value> {
    let begun = Instant::now();
    loop {
        let got = fs::read_to_string(dir.join("fake-claude.log"))
            .map(|_| responses(dir))
            .unwrap_or_default();
        if got.len() >= n || begun.elapsed() > Duration::from_secs(10) {
            return got;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

type Decide = dyn Fn(&GateRequest) -> Option<Verdicts> + Send + Sync;

/// Hooks that answer as `decide` says (never, for `None`): at once, or
/// `delay` after they are asked, on a thread of their own; when each was
/// asked is recorded.
struct Hooks {
    decide: Arc<Decide>,
    delay: Duration,
    /// What they say [`Policy::warming`] is: still loading for that long.
    warming: Duration,
    asked: Mutex<Vec<(Instant, GateRequest)>>,
}

impl Hooks {
    fn new(
        delay: Duration,
        decide: impl Fn(&GateRequest) -> Option<Verdicts> + Send + Sync + 'static,
    ) -> Arc<Hooks> {
        Hooks::warming(delay, Duration::ZERO, decide)
    }

    fn warming(
        delay: Duration,
        warming: Duration,
        decide: impl Fn(&GateRequest) -> Option<Verdicts> + Send + Sync + 'static,
    ) -> Arc<Hooks> {
        Arc::new(Hooks {
            decide: Arc::new(decide),
            delay,
            warming,
            asked: Mutex::new(Vec::new()),
        })
    }
}

impl Policy for Hooks {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }
    fn warming(&self) -> Duration {
        self.warming
    }
    fn decide(&self, req: GateRequest, _: Duration, done: Box<dyn FnOnce(Verdicts) + Send>) {
        self.asked
            .lock()
            .unwrap()
            .push((Instant::now(), req.clone()));
        let (decide, delay) = (Arc::clone(&self.decide), self.delay);
        // At once: no race with the deadline on a slow machine.
        if delay.is_zero() {
            if let Some(v) = decide(&req) {
                done(v);
            }
            return;
        }
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            if let Some(v) = decide(&req) {
                done(v);
            }
        });
    }
}

fn one(narrow: Narrow) -> Verdicts {
    Verdicts {
        answers: vec![("guard".into(), narrow, OfferChoice::default())],
        ..Verdicts::default()
    }
}

#[test]
fn a_deny_reaches_claude_with_who_refused_and_why() {
    let world = World::new();
    let (session, dir) = world.session("approval_allow.jsonl");
    let hooks = Hooks::new(Duration::ZERO, |_| {
        Some(one(Narrow::Deny {
            reason: "no new files".into(),
        }))
    });
    session.set_policy(hooks);
    let events = session.subscribe();
    session.send("create a file").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    // Never shown to the user; they are told instead.
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::ApprovalNeeded { .. }))
    );
    assert!(
        seen.iter().any(
            |e| matches!(e, Event::Notice { text } if text == "denied by guard: no new files")
        )
    );
    let reply = &responses(&dir)[0]["response"]["response"];
    assert_eq!(reply["behavior"], "deny");
    assert_eq!(reply["message"], "denied by guard: no new files");
}

#[test]
fn a_silent_hook_asks_the_user_after_the_deadline() {
    let world = World::new();
    let (session, _dir) = world.session("approval_allow.jsonl");
    let hooks = Hooks::new(Duration::ZERO, |_| None);
    session.set_policy(hooks.clone());
    let events = session.subscribe();
    session.send("create a file").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let shown = Instant::now();
    let asked = hooks.asked.lock().unwrap()[0].0;
    let waited = shown - asked;
    // The deadline's clock starts just before the hooks are asked.
    let slack = Duration::from_millis(50);
    assert!(waited + slack >= GATE_DEADLINE, "shown after {waited:?}");
    // 300 ms is the aim; a loaded CI machine gets more room.
    assert!(waited < Duration::from_secs(2), "shown after {waited:?}");
    assert!(session.waiting());
}

// Plugins still loading as the server starts get the time they need: a
// deny that comes after the deadline, but within it, still denies. It
// used to ask the user, past the hook that would have refused.
#[test]
fn hooks_still_loading_get_their_time_before_the_deadline() {
    let world = World::new();
    let (session, dir) = world.session("approval_allow.jsonl");
    let late = GATE_DEADLINE * 4;
    let hooks = Hooks::warming(late, late * 4, |_| {
        Some(one(Narrow::Deny {
            reason: "no new files".into(),
        }))
    });
    session.set_policy(hooks);
    let events = session.subscribe();
    session.send("create a file").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::ApprovalNeeded { .. })),
        "{seen:?}"
    );
    let reply = &responses(&dir)[0]["response"]["response"];
    assert_eq!(reply["behavior"], "deny");
}

// The same for a call "don't ask again" covers while the hooks still load:
// it is allowed once they pass, not left waiting for the user.
#[test]
fn a_covered_call_waits_for_hooks_still_loading() {
    let world = World::new();
    let (session, dir) = world.session("approval_parallel.jsonl");
    // Every look passes, late: with no rule yet, the user is asked first.
    let hooks = Hooks::warming(GATE_DEADLINE * 4, GATE_DEADLINE * 16, |_| {
        Some(one(Narrow::Pass))
    });
    session.set_policy(hooks);
    let events = session.subscribe();
    session.send("run both").unwrap();
    let mut ids = Vec::new();
    while ids.len() < 2 {
        let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
        if let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() {
            ids.push(request_id.clone());
        }
    }
    session.approve_always("req-par-0").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(!session.waiting());
    assert_eq!(responses(&dir).len(), 2);
}

#[test]
fn a_slow_hook_never_blocks_answering_another_request() {
    let world = World::new();
    let (session, dir) = world.session("approval_parallel.jsonl");
    // Each hook call takes a second; the deadline shows each request first.
    let hooks = Hooks::new(Duration::from_secs(1), |_| Some(one(Narrow::Pass)));
    session.set_policy(hooks);
    let events = session.subscribe();
    session.send("run both").unwrap();
    let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() else {
        unreachable!()
    };
    // The second request's hooks are still running: answering this one
    // does not wait for them.
    let started = Instant::now();
    session.approve(request_id, Approval::Allow).unwrap();
    assert!(started.elapsed() < Duration::from_millis(500));
    let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() else {
        unreachable!()
    };
    session.approve(request_id, Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(responses(&dir).len(), 2);
}

/// Covered waiting calls are checked again: one the hooks refuse is
/// denied, one they pass is allowed.
fn dont_ask_again_with(refuse_b: bool) -> (Session, PathBuf, Receiver<Event>, World) {
    let world = World::new();
    let (session, dir) = world.session("approval_parallel.jsonl");
    // First asks have no covering rule and pass (so the user is asked);
    // the re-check of `cargo test b` under the new rule is refused.
    let hooks = Hooks::new(Duration::ZERO, move |req| {
        let b = req.input["command"] == "cargo test b";
        if refuse_b && b && !req.eligible.is_empty() {
            return Some(one(Narrow::Deny {
                reason: "not b".into(),
            }));
        }
        Some(one(Narrow::Pass))
    });
    session.set_policy(hooks);
    let events = session.subscribe();
    session.send("run both").unwrap();
    let mut ids = Vec::new();
    while ids.len() < 2 {
        let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
        if let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() {
            ids.push(request_id.clone());
        }
    }
    assert!(ids.contains(&"req-par-0".to_string()));
    session.approve_always("req-par-0").unwrap();
    (session, dir, events, world)
}

#[test]
fn dont_ask_again_re_checks_covered_calls_and_a_refusal_denies_them() {
    let (session, dir, events, _world) = dont_ask_again_with(true);
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::Notice { text } if text == "denied by guard: not b"))
    );
    assert!(!session.waiting());
    let replies = responses(&dir);
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[1]["response"]["response"]["behavior"], "deny");
    // Whoever hears its ApprovalResolved can tell it was a deny.
    assert!(session.denied("req-par-1"));
    assert!(!session.denied("req-par-0"));
}

#[test]
fn dont_ask_again_never_allows_a_call_a_hook_asked_about() {
    let world = World::new();
    let (session, dir) = world.session("approval_parallel.jsonl");
    // The first look at `cargo test b` asks the user; later ones pass.
    let hooks = Hooks::new(Duration::ZERO, |req| {
        let b = req.input["command"] == "cargo test b";
        Some(one(if b && req.eligible.is_empty() {
            Narrow::Ask
        } else {
            Narrow::Pass
        }))
    });
    session.set_policy(hooks.clone());
    let events = session.subscribe();
    session.send("run both").unwrap();
    let mut ids = Vec::new();
    while ids.len() < 2 {
        let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
        if let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() {
            ids.push(request_id.clone());
        }
    }
    session.approve_always("req-par-0").unwrap();
    assert_eq!(responses_soon(&dir, 1).len(), 1);
    // Not asked about again: it waits for the user.
    std::thread::sleep(GATE_DEADLINE * 2);
    assert_eq!(hooks.asked.lock().unwrap().len(), 2);
    assert!(session.waiting());
    assert_eq!(responses(&dir).len(), 1);
    session.approve("req-par-1", Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(responses(&dir).len(), 2);
}

#[test]
fn dont_ask_again_allows_covered_calls_the_hooks_pass() {
    let (session, dir, events, _world) = dont_ask_again_with(false);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(!session.waiting());
    assert_eq!(responses(&dir).len(), 2);
}

/// A world where `git`'s install allowed its read-only `status` without
/// asking (a tagged rule in config.toml), and `git` is installed with
/// `status` read-only.
fn with_install_rule() -> World {
    let world = World::new();
    let h7 = world.temp.path().join("h7");
    let config = h7.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str(
        "[approvals]\nallow = [{ rule = \"mcp__h7__git_status\", by = \"install:git\" }]\n",
    );
    fs::write(&config, text).unwrap();
    let git = h7.join("scripts").join("git");
    fs::create_dir_all(&git).unwrap();
    fs::write(
        git.join("plugin.toml"),
        "schema = 2\nname = \"git\"\n[tools.status]\nread_only = true\n[tools.diff]\n",
    )
    .unwrap();
    world
}

/// Runs the turn of `approval_h7_tools.jsonl`, allowing whatever the user
/// is asked: the requests they were asked about, and how each was
/// answered (request id, behavior) in order.
fn h7_tools_turn(world: &World, hooks: Option<Arc<Hooks>>) -> (Vec<String>, Vec<(String, String)>) {
    let (session, dir) = world.session("approval_h7_tools.jsonl");
    if let Some(hooks) = hooks {
        session.set_policy(hooks);
    }
    let events = session.subscribe();
    session.send("status and diff").unwrap();
    let mut asked = Vec::new();
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("event in time")
        {
            Event::ApprovalNeeded { request_id, .. } => {
                session.approve(&request_id, Approval::Allow).unwrap();
                asked.push(request_id);
            }
            Event::TurnEnded { .. } => break,
            _ => {}
        }
    }
    let answers = (responses_soon(&dir, 2).iter())
        .map(|r| {
            let id = r["response"]["request_id"].as_str().unwrap_or_default();
            let behavior = r["response"]["response"]["behavior"].as_str();
            (id.to_string(), behavior.unwrap_or_default().to_string())
        })
        .collect();
    asked.sort();
    (asked, answers)
}

#[test]
fn an_install_rule_allows_its_h7_tool_and_no_other() {
    let world = with_install_rule();
    let (asked, answers) = h7_tools_turn(&world, None);
    // git_status is allowed by the rule; git_diff, with none, is asked.
    assert_eq!(asked, ["req-h7-1"]);
    assert!(
        answers.contains(&("req-h7-0".into(), "allow".into())),
        "{answers:?}"
    );
    assert!(
        answers.contains(&("req-h7-1".into(), "allow".into())),
        "{answers:?}"
    );
}

#[test]
fn a_narrower_that_asks_holds_an_install_ruled_h7_tool() {
    let world = with_install_rule();
    let hooks = Hooks::new(Duration::ZERO, |req| {
        Some(one(if req.tool == "mcp__h7__git_status" {
            Narrow::Ask
        } else {
            Narrow::Pass
        }))
    });
    let (asked, _) = h7_tools_turn(&world, Some(hooks.clone()));
    assert_eq!(asked, ["req-h7-0", "req-h7-1"]);
    // The hooks saw the rule as eligible for git_status.
    let seen = hooks.asked.lock().unwrap();
    let status = seen.iter().find(|(_, r)| r.tool == "mcp__h7__git_status");
    assert!(status.is_some_and(|(_, r)| !r.eligible.is_empty()));
}

#[test]
fn an_install_rule_of_a_plugin_deleted_outside_the_server_allows_nothing() {
    let world = with_install_rule();
    fs::remove_dir_all(world.temp.path().join("h7").join("scripts").join("git")).unwrap();
    let (asked, _) = h7_tools_turn(&world, None);
    assert_eq!(asked, ["req-h7-0", "req-h7-1"]);
}

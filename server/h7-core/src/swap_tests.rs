//! Changing a thread's agent in place, on scripted backends: what the
//! session keeps, refuses and hands over. A [`Thread`] has a listener that
//! keeps the transcript and renews the handoff, as the server's hub does.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Handle, Reply};
use h7_backend::{Approval, Backend, Caps, Catalog, Driver, Event, Image, Launch, Limits, Probe};
use serde_json::json;

use crate::agents::Agents;
use crate::session::Session;
use crate::swap::{
    AgentChat, EarlierAgent, HandoffTexts, PendingSwap, Swap, SwapError, SwapMemory, SwapPoint,
    SwapStart, SwapTarget, Swapped, SwappedThread,
};
use crate::{Agent, AgentState, Phase, Rule, Todo, Update};

const SOON: Duration = Duration::from_secs(10);

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn claude() -> FakeBackend {
    fake("claude", true)
}

fn codex() -> FakeBackend {
    fake("codex", false)
}

fn fake(id: &str, is_claude: bool) -> FakeBackend {
    FakeBackend::new(id)
        .with_caps(Caps {
            resume: true,
            history: is_claude,
            slash_commands: is_claude,
            modes: ["default", "acceptEdits", "plan", "bypassPermissions"]
                .map(String::from)
                .into(),
            ..Caps::default()
        })
        .with_catalog(Catalog {
            efforts: vec!["high".into()],
            ..Catalog::default()
        })
}

fn target(backend: &(impl Backend + Clone + 'static)) -> SwapTarget {
    SwapTarget {
        backend: Arc::new(backend.clone()),
        model: None,
        effort: None,
        store: None,
    }
}

/// What the listener knows: what was said, and everything it heard.
#[derive(Default)]
struct Kept {
    said: Vec<String>,
    heard: Vec<Update>,
}

impl Kept {
    /// The handoff texts, readable: what is in them, in square brackets.
    fn texts(&self, session: &Session) -> HandoffTexts {
        let memory = session.snapshot().swap.unwrap_or_default();
        let seen = memory.earlier(&session.backend_id()).map(|e| e.seen);
        texts(&self.said, seen)
    }
}

fn texts(said: &[String], seen: Option<u64>) -> HandoffTexts {
    let text = |said: &[String]| (!said.is_empty()).then(|| format!("[{}]", said.join("|")));
    HandoffTexts {
        missed: seen.and_then(|seen| text(&said[seen as usize..])),
        whole: text(said),
    }
}

struct Thread {
    session: Session,
    kept: Arc<Mutex<Kept>>,
    /// Hold it to keep the listener from taking in anything more.
    slow: Arc<Mutex<()>>,
}

impl Thread {
    fn on(backend: &(impl Backend + Clone + 'static)) -> Thread {
        Thread::of(Session::on(
            Arc::new(backend.clone()),
            PathBuf::from("."),
            None,
            None,
            None,
            Vec::new(),
            0,
        ))
    }

    fn of(session: Session) -> Thread {
        let kept: Arc<Mutex<Kept>> = Arc::default();
        let slow: Arc<Mutex<()>> = Arc::default();
        let updates = session.listen();
        {
            let (session, kept, slow) = (session.clone(), Arc::clone(&kept), Arc::clone(&slow));
            thread::spawn(move || keep(&session, &kept, &slow, updates));
        }
        Thread {
            session,
            kept,
            slow,
        }
    }

    /// Changes the agent, as the hub does it.
    fn swap(&self, backend: &(impl Backend + Clone + 'static)) -> Result<(), SwapError> {
        self.swap_with(target(backend), "default", |_| {})
    }

    fn swap_with(
        &self,
        target: SwapTarget,
        mode: &str,
        change: impl FnOnce(&mut Swap),
    ) -> Result<(), SwapError> {
        let transition = self.session.transition();
        transition.swappable()?;
        transition.wake().unwrap();
        let version = transition.fence(SOON).unwrap();
        let said = self.kept.lock().unwrap().said.clone();
        let memory = self.session.snapshot().swap.unwrap_or_default();
        let seen = memory.earlier(&target.id()).map(|e| e.seen);
        let mut swap = Swap {
            target,
            mode: mode.into(),
            seen: said.len() as u64,
            version,
            texts: texts(&said, seen),
            fresh: false,
            notice: "swapped".into(),
        };
        change(&mut swap);
        transition.swap(swap)
    }

    /// The listener took in all there is.
    fn caught_up(&self) {
        self.session.transition().fence(SOON).unwrap();
    }

    fn heard(&self) -> Vec<Update> {
        self.caught_up();
        self.kept.lock().unwrap().heard.clone()
    }

    fn notices(&self) -> Vec<String> {
        (self.heard().into_iter())
            .filter_map(|u| match u {
                Update::Event(Event::Notice { text, .. }) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn idle(&self) {
        wait_for("the turn ends", || self.session.phase() == Phase::Idle);
        self.caught_up();
    }

    /// Sends `text`, and the agent answers with `end`.
    fn turn(&self, backend: &FakeBackend, text: &str, is_error: bool) {
        self.session.send(text).unwrap();
        let handle = last(backend);
        handle.emit(started(&chat_of(backend)));
        handle.emit(says("ok"));
        handle.emit(ended(is_error));
        self.idle();
    }

    fn memory(&self) -> SwapMemory {
        self.session.snapshot().swap.unwrap()
    }

    fn pending(&self) -> Option<PendingSwap> {
        self.session.snapshot().swap.and_then(|m| m.pending)
    }

    fn chat(&self) -> Option<String> {
        self.session.status().session_id
    }

    /// The swaps that settled: from, to and where.
    fn points(&self) -> Vec<(&'static str, &'static str, u64)> {
        let id = |id: &str| if id == "claude" { "claude" } else { "codex" };
        (self.memory().points.iter())
            .map(|p| (id(&p.from), id(&p.to), p.at))
            .collect()
    }
}

/// The hub's part: it keeps what was said, and renews a pending handoff
/// after every end.
fn keep(session: &Session, kept: &Mutex<Kept>, slow: &Mutex<()>, updates: Receiver<Update>) {
    for update in updates {
        drop(slow.lock());
        let mut ends = false;
        match &update {
            Update::Fence(fence) => {
                fence.reach();
                continue;
            }
            Update::Event(Event::UserMessage { text, .. } | Event::Text { text }) => {
                kept.lock().unwrap().said.push(text.clone());
            }
            Update::Event(Event::TurnEnded { .. } | Event::Ended { .. }) => ends = true,
            _ => {}
        }
        kept.lock().unwrap().heard.push(update);
        if ends {
            let texts = kept.lock().unwrap().texts(session);
            session.renew_handoff(texts);
        }
    }
}

fn last(backend: &FakeBackend) -> Handle {
    backend.handles().last().unwrap().clone()
}

/// The id the fake's last process has for its chat.
fn chat_of(backend: &FakeBackend) -> String {
    let handles = backend.handles();
    let launch = &handles[handles.len() - 1].launch;
    (launch.resume.clone()).unwrap_or_else(|| format!("{}-{}", backend.id(), handles.len()))
}

/// What the fake's last process was sent.
fn sent(backend: &FakeBackend) -> Vec<String> {
    (last(backend).calls().into_iter())
        .filter_map(|call| match call {
            Call::Send { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn started(chat: &str) -> Event {
    Event::Started {
        session_id: chat.into(),
        model: "m".into(),
        cwd: ".".into(),
        permission_mode: "default".into(),
        tools: Vec::new(),
        mcp_servers: Vec::new(),
        slash_commands: vec!["compact".into()],
    }
}

fn says(text: &str) -> Event {
    Event::Text { text: text.into() }
}

fn ended(is_error: bool) -> Event {
    Event::TurnEnded {
        usage: json!({}),
        context_tokens: 7,
        context_window: 100,
        cost_usd: 0.5,
        duration_ms: 0,
        is_error,
    }
}

fn asks(id: &str) -> Event {
    Event::ApprovalNeeded {
        request_id: id.into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: None,
    }
}

fn earlier(backend: &str, chat: &str, seen: u64) -> EarlierAgent {
    EarlierAgent {
        backend: backend.into(),
        chat_id: chat.into(),
        seen,
    }
}

#[test]
fn a_swap_keeps_the_thread_and_resets_only_what_was_the_old_agents() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    let events = thread.session.subscribe();
    thread.turn(&a, "hi", false);
    thread.session.set_effort("high").unwrap();
    thread.session.set_rules(vec![Rule::Command {
        tool: "Bash".into(),
        words: vec!["ls".into()],
    }]);
    let key = thread.session.key();
    let before = events.try_iter().count();
    assert!(before > 0);
    assert!(!thread.session.owns_transcript());

    let to = SwapTarget {
        model: Some("big".into()),
        ..target(&b)
    };
    thread.swap_with(to, "plan", |_| {}).unwrap();

    assert_eq!(thread.session.key(), key);
    assert_eq!(thread.session.backend_id(), "codex");
    assert!(thread.session.owns_transcript());
    assert_eq!(last(&a).calls().last(), Some(&Call::Stop));
    // Nothing runs until the next message.
    assert!(b.handles().is_empty());
    let snapshot = thread.session.snapshot();
    assert_eq!(snapshot.backend, "codex");
    assert_eq!(snapshot.phase, Phase::Idle);
    assert!(snapshot.rules.is_empty());
    assert!(thread.session.slash_commands().is_empty());
    let start = thread.pending().unwrap().start;
    let left = start.as_ref().map(|start| (start.from.as_str(), start.at));
    assert_eq!(left, Some(("claude", 2)));
    let status = snapshot.status;
    assert_eq!(status.model.as_deref(), Some("big"));
    assert_eq!(status.mode, "plan");
    assert_eq!(status.effort, None);
    assert!(!status.running && !status.busy);
    assert_eq!((status.context_tokens, status.context_window), (0, 0));
    // What it cost stays, and its chat is the one that works.
    assert_eq!(status.cost_usd, 0.5);
    assert_eq!(status.session_id.as_deref(), Some("claude-1"));
    assert_eq!(
        snapshot.swap.unwrap(),
        SwapMemory {
            earlier: vec![earlier("claude", "claude-1", 2)],
            pending: Some(PendingSwap {
                from: Some(AgentChat {
                    backend: "claude".into(),
                    chat_id: "claude-1".into(),
                    model: Some("m".into()),
                    effort: Some("high".into()),
                }),
                started: None,
                start,
            }),
            points: Vec::new(),
        }
    );
    // Listeners hear the swap last, and no `Ended` of the old process;
    // plain event receivers hear nothing.
    let heard = thread.heard();
    assert_eq!(
        heard.last(),
        Some(&Update::Swapped(Swapped {
            model: Some("big".into()),
            mode: "plan".into(),
            effort: None,
            notice: "swapped".into(),
        }))
    );
    assert!(
        !heard
            .iter()
            .any(|u| matches!(u, Update::Event(Event::Ended { .. })))
    );
    assert_eq!(events.try_iter().count(), 0);
    // The same receivers go on with the new agent.
    thread.session.send("more").unwrap();
    assert_eq!(last(&b).launch.mode.as_deref(), Some("plan"));
    assert_eq!(last(&b).launch.model.as_deref(), Some("big"));
    assert_eq!(last(&b).launch.resume, None);
    assert_eq!(events.try_iter().count(), 1);
}

/// Hooks that never answer.
struct Silent;

impl crate::gate::Policy for Silent {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }

    fn decide(
        &self,
        _: crate::gate::GateRequest,
        _: Duration,
        done: Box<dyn FnOnce(crate::gate::Verdicts) + Send>,
    ) {
        std::mem::forget(done);
    }
}

/// `thread` refuses to change agent with `why`, checked when it is asked
/// and again when it commits, and nothing about it changed.
fn refuses(thread: &Thread, a: &FakeBackend, why: &SwapError) {
    let b = codex();
    thread.caught_up();
    let before = thread.session.snapshot();
    let calls = a.handles().last().map(Handle::calls);
    let heard = thread.heard().len();
    let transition = thread.session.transition();
    assert_eq!(transition.swappable().as_ref(), Err(why));
    let swap = Swap {
        target: target(&b),
        mode: "default".into(),
        seen: 0,
        version: before.version,
        texts: HandoffTexts::default(),
        fresh: false,
        notice: String::new(),
    };
    assert_eq!(transition.swap(swap).as_ref(), Err(why));
    drop(transition);
    assert_eq!(thread.session.snapshot(), before, "{why:?}");
    assert_eq!(thread.session.backend_id(), "claude");
    assert_eq!(a.handles().last().map(Handle::calls), calls);
    assert_eq!(thread.heard().len(), heard);
}

#[test]
fn a_thread_that_is_not_free_refuses_and_nothing_changes() {
    let a = claude();
    let thread = Thread::on(&a);
    thread.session.send("go").unwrap();
    refuses(&thread, &a, &SwapError::Busy);
    last(&a).emit(asks("r1"));
    wait_for("asked", || thread.session.waiting());
    refuses(&thread, &a, &SwapError::Waiting);
    thread.session.approve("r1", Approval::Allow).unwrap();
    // A subagent that works on after the turn.
    last(&a).emit(Event::ToolCall {
        id: "t1".into(),
        name: "Task".into(),
        input: json!({"description": "look"}),
    });
    last(&a).emit(ended(false));
    thread.idle();
    refuses(&thread, &a, &SwapError::Agents);
    last(&a).emit(Event::ToolResult {
        id: "t1".into(),
        output: "done".into(),
        is_error: false,
    });
    wait_for("the agent ends", || {
        thread.session.agents()[0].state == AgentState::Done
    });
    // Hooks decide on a request nobody has seen.
    thread.session.set_policy(Arc::new(Silent));
    last(&a).emit(asks("r2"));
    last(&a).emit(Event::ModelChanged { model: "z".into() });
    wait_for("held", || {
        thread.session.status().model.as_deref() == Some("z")
    });
    refuses(&thread, &a, &SwapError::Waiting);
    thread.session.close();
    refuses(&thread, &a, &SwapError::Closed);
}

#[test]
fn a_fork_that_was_not_sent_is_refused() {
    let a = claude();
    let session = Session::on(
        Arc::new(a.clone()),
        ".".into(),
        Some("c1".into()),
        None,
        None,
        Vec::new(),
        0,
    )
    .with_fork(None);
    refuses(&Thread::of(session), &a, &SwapError::UnstartedFork);
}

#[test]
fn a_swap_that_does_not_fit_is_refused_and_nothing_changes() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "hi", false);
    let before = thread.session.snapshot();
    let refused = |to: &FakeBackend, mode: &str, older: u64| {
        let result = thread.swap_with(target(to), mode, |swap| swap.version -= older);
        assert_eq!(thread.session.snapshot(), before);
        assert_eq!(last(&a).calls().len(), 1);
        result.unwrap_err()
    };
    assert_eq!(
        refused(&claude(), "default", 0),
        SwapError::Same("Fake".into())
    );
    assert_eq!(refused(&b, "default", 1), SwapError::Moved);
    for mode in ["bypassPermissions", "auto"] {
        assert_eq!(refused(&b, mode, 0), SwapError::Mode(mode.into()));
    }
    // Asleep, it must be woken first: its transcript is not at hand.
    let transition = thread.session.transition();
    assert!(transition.sleep());
    assert_eq!(transition.swappable(), Ok(()));
    let swap = Swap {
        target: target(&b),
        mode: "default".into(),
        seen: 2,
        version: thread.session.snapshot().version,
        texts: HandoffTexts::default(),
        fresh: false,
        notice: String::new(),
    };
    assert_eq!(transition.swap(swap), Err(SwapError::Moved));
    assert_eq!(thread.session.backend_id(), "claude");
}

#[test]
fn the_handoff_goes_once_and_only_the_agent_sees_it() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", false);
    assert_eq!(sent(&b), ["[one|ok]two"]);
    assert_eq!(thread.kept.lock().unwrap().said, ["one", "ok", "two", "ok"]);
    // The turn worked: the thread is settled on the new chat.
    assert_eq!(thread.chat().as_deref(), Some("codex-1"));
    assert_eq!(
        thread.memory(),
        SwapMemory {
            earlier: vec![earlier("claude", "claude-1", 2)],
            pending: None,
            points: thread.memory().points,
        }
    );
    assert_eq!(thread.points(), [("claude", "codex", 2)]);
    thread.turn(&b, "three", false);
    assert_eq!(sent(&b), ["[one|ok]two", "three"]);
    assert!(!thread.session.renew_handoff(HandoffTexts::default()));
    // A later process resumes the new agent's chat.
    thread.session.set_effort("high").unwrap();
    thread.session.send("four").unwrap();
    assert_eq!(last(&b).launch.resume.as_deref(), Some("codex-1"));
    assert_eq!(sent(&b), ["four"]);
}

#[test]
fn images_go_with_the_handoff() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    let image = Image {
        media_type: "image/png".into(),
        data: "AA==".into(),
    };
    thread.session.send_with("see", &[image]).unwrap();
    assert_eq!(
        last(&b).calls(),
        [Call::Send {
            text: "[one|ok]see".into(),
            images: 1
        }]
    );
}

#[test]
fn the_handoff_is_kept_until_a_turn_that_had_it_succeeds() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    // It cannot start: the message is given back.
    b.fail_spawn(Some("not installed"));
    assert!(thread.session.send("two").is_err());
    b.fail_spawn(None);
    assert!(thread.pending().is_some());
    // It dies before it says it started.
    thread.session.send("two").unwrap();
    assert_eq!(sent(&b), ["[one|ok]two"]);
    last(&b).exit("died");
    thread.idle();
    // It dies in the turn: that chat is not resumed.
    thread.session.send("three").unwrap();
    assert_eq!(sent(&b), ["[one|ok|two]three"]);
    last(&b).emit(started("codex-lost"));
    wait_for("started", || {
        thread.pending().unwrap().started.as_deref() == Some("codex-lost")
    });
    assert_eq!(thread.chat().as_deref(), Some("claude-1"));
    last(&b).exit("died");
    thread.idle();
    assert_eq!(thread.pending().unwrap().started, None);
    // The turn ends with an error: the same process gets it again.
    thread.turn(&b, "four", true);
    assert_eq!(last(&b).launch.resume, None);
    assert!(thread.pending().is_some());
    assert_eq!(thread.chat().as_deref(), Some("claude-1"));
    thread.turn(&b, "five", false);
    assert_eq!(
        sent(&b),
        ["[one|ok|two|three]four", "[one|ok|two|three|four|ok]five"]
    );
    assert_eq!(thread.pending(), None);
    assert_eq!(thread.chat().as_deref(), Some("codex-3"));
}

#[test]
fn swapping_back_resumes_the_old_chat_with_what_it_missed() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", false);
    thread.swap(&a).unwrap();
    thread.turn(&a, "three", false);
    assert_eq!(last(&a).launch.resume.as_deref(), Some("claude-1"));
    assert_eq!(sent(&a), ["[two|ok]three"]);
    assert_eq!(thread.chat().as_deref(), Some("claude-1"));
    assert_eq!(thread.memory().earlier, [earlier("codex", "codex-1", 4)]);
    // H7 owns the transcript from now on, on Claude too.
    assert!(thread.session.owns_transcript());
    thread.swap(&b).unwrap();
    thread.turn(&b, "four", false);
    assert_eq!(last(&b).launch.resume.as_deref(), Some("codex-1"));
    assert_eq!(sent(&b), ["[three|ok]four"]);
    assert_eq!(thread.memory().earlier, [earlier("claude", "claude-1", 6)]);
}

#[test]
fn an_earlier_chat_known_to_be_gone_is_not_resumed() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", false);
    thread
        .swap_with(target(&a), "default", |swap| swap.fresh = true)
        .unwrap();
    assert_eq!(thread.memory().earlier, [earlier("codex", "codex-1", 4)]);
    thread.session.send("three").unwrap();
    assert_eq!(last(&a).launch.resume, None);
    assert_eq!(sent(&a), ["[one|ok|two|ok]three"]);
}

#[test]
fn an_earlier_chat_that_cannot_be_reopened_is_given_up() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", false);
    thread.swap(&a).unwrap();
    for text in ["three", "four"] {
        assert!(thread.notices().is_empty());
        thread.session.send(text).unwrap();
        assert_eq!(last(&a).launch.resume.as_deref(), Some("claude-1"));
        last(&a).exit("no such chat");
        thread.idle();
    }
    assert_eq!(thread.notices().len(), 1);
    thread.turn(&a, "five", false);
    assert_eq!(last(&a).launch.resume, None);
    assert_eq!(sent(&a), ["[one|ok|two|ok|three|four]five"]);
    assert_eq!(thread.pending(), None);
    assert_eq!(thread.chat(), Some(chat_of(&a)));
}

#[test]
fn a_swap_taken_back_before_anything_was_said_leaves_nothing_pending() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.swap(&a).unwrap();
    assert_eq!(thread.memory(), SwapMemory::default());
    assert!(thread.session.owns_transcript());
    thread.turn(&a, "two", false);
    assert_eq!(last(&a).launch.resume.as_deref(), Some("claude-1"));
    assert_eq!(sent(&a), ["two"]);
}

#[test]
fn a_swap_taken_back_after_a_failed_turn_hands_that_turn_over() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", true);
    thread.swap(&a).unwrap();
    // The agent in between leaves no trace.
    assert_eq!(thread.memory().earlier, [earlier("claude", "claude-1", 2)]);
    assert_eq!(thread.pending().unwrap().from.unwrap().backend, "claude");
    thread.turn(&a, "three", false);
    assert_eq!(last(&a).launch.resume.as_deref(), Some("claude-1"));
    assert_eq!(sent(&a), ["[two|ok]three"]);
    assert_eq!(thread.memory(), SwapMemory::default());
}

#[test]
fn every_settled_swap_leaves_a_point_where_the_new_agents_part_begins() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    let before = crate::session::now_ms();
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    // Nothing yet: it has not settled.
    assert_eq!(thread.points(), []);
    let asked = thread.pending().unwrap().start.unwrap().time_ms;
    assert!((before..=crate::session::now_ms()).contains(&asked));
    // A turn that failed on the new agent is part of what it was asked.
    thread.turn(&b, "two", true);
    thread.turn(&b, "three", false);
    assert_eq!(thread.points(), [("claude", "codex", 2)]);
    assert_eq!(thread.memory().points[0].time_ms, asked);

    // Taken back before and after a failed turn: no point of either.
    thread.swap(&a).unwrap();
    thread.swap(&b).unwrap();
    thread.swap(&a).unwrap();
    thread.turn(&a, "four", true);
    thread.swap(&b).unwrap();
    thread.turn(&b, "five", false);
    assert_eq!(thread.pending(), None);
    assert_eq!(thread.points(), [("claude", "codex", 2)]);

    // To and fro before it settles: from the agent that last worked, and
    // from where the last swap was.
    thread.swap(&a).unwrap();
    thread.turn(&a, "six", true);
    thread.swap(&b).unwrap();
    thread.turn(&b, "seven", true);
    thread.swap(&a).unwrap();
    let at = thread.kept.lock().unwrap().said.len() as u64;
    thread.turn(&a, "eight", false);
    let both = [("claude", "codex", 2), ("codex", "claude", at)];
    assert_eq!(thread.points(), both);

    // Kept while it sleeps, and by turns that change nothing.
    assert!(thread.session.transition().sleep());
    thread.turn(&a, "nine", false);
    assert_eq!(thread.points(), both);
}

#[test]
fn a_thread_nothing_was_said_in_just_becomes_a_new_one() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&b);
    let store = tempfile::tempdir().unwrap();
    let to = SwapTarget {
        store: Some(store.path().into()),
        ..target(&a)
    };
    thread.swap_with(to, "acceptEdits", |_| {}).unwrap();
    assert_eq!(thread.session.snapshot().swap, None);
    assert!(!thread.session.owns_transcript());
    thread.turn(&a, "one", false);
    assert_eq!(sent(&a), ["one"]);
    assert_eq!(thread.chat().as_deref(), Some("claude-1"));
}

#[test]
fn a_thread_whose_agent_never_gave_a_chat_has_the_first_one_a_new_agent_gives() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.session.send("one").unwrap();
    last(&a).exit("died");
    thread.idle();
    thread.swap(&b).unwrap();
    assert_eq!(thread.pending().unwrap().from, None);
    assert_eq!(thread.chat(), None);
    thread.turn(&b, "two", true);
    // It is kept from now on, but that chat is not resumed.
    assert_eq!(thread.chat().as_deref(), Some("codex-1"));
    let from = thread.pending().unwrap().from.unwrap();
    assert_eq!(
        (from.backend.as_str(), from.chat_id.as_str()),
        ("codex", "codex-1")
    );
    assert!(thread.session.transition().sleep());
    thread.turn(&b, "three", false);
    assert_eq!(last(&b).launch.resume, None);
    assert_eq!(sent(&b), ["[one|two|ok]three"]);
    assert_eq!((thread.pending(), thread.memory().earlier), (None, vec![]));
    // The point names the agent that never had a chat, not the first chat.
    assert_eq!(thread.points(), [("claude", "codex", 1)]);
    assert_eq!(thread.chat().as_deref(), Some("codex-2"));
}

#[test]
fn a_slash_command_goes_alone_and_the_next_message_brings_the_conversation() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&b);
    thread.turn(&b, "one", false);
    thread.swap(&a).unwrap();
    thread.turn(&a, "/compact", false);
    assert_eq!(sent(&a), ["/compact"]);
    assert_eq!(thread.notices().len(), 1);
    assert!(thread.pending().is_some());
    // A new effort starts another process: it knows nothing of the command.
    thread.session.set_effort("high").unwrap();
    thread.turn(&a, "/usr/lib is full", false);
    assert_eq!(a.handles().len(), 2);
    assert_eq!(last(&a).launch.resume, None);
    assert_eq!(sent(&a), ["[one|ok|/compact|ok]/usr/lib is full"]);
    assert_eq!(thread.pending(), None);
    // An agent without commands gets one as any message.
    thread.swap(&b).unwrap();
    thread.session.send("/compact").unwrap();
    assert_eq!(sent(&b), ["[/compact|ok|/usr/lib is full|ok]/compact"]);
}

#[test]
fn a_message_waits_until_the_handoff_has_all_that_was_said() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.session.send("two").unwrap();
    let slow = thread.slow.lock().unwrap();
    last(&b).emit(started("codex-1"));
    last(&b).emit(ended(true));
    wait_for("the turn ends", || thread.session.phase() == Phase::Idle);
    // The listener does not get to it: the message is refused, nothing sent.
    let refused = thread.session.send("three").unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(sent(&b).len(), 1);
    assert_eq!(thread.session.phase(), Phase::Idle);
    let sending = {
        let session = thread.session.clone();
        thread::spawn(move || session.send("three"))
    };
    thread::sleep(Duration::from_millis(50));
    assert_eq!(sent(&b).len(), 1);
    drop(slow);
    sending.join().unwrap().unwrap();
    assert_eq!(sent(&b), ["[one|ok]two", "[one|ok|two]three"]);
}

#[test]
fn a_queued_message_goes_with_the_renewed_handoff() {
    // After an error, and after a success that did not settle: the turn
    // ended before the agent said it started.
    for error in [true, false] {
        let (a, b) = (claude(), codex());
        let thread = Thread::on(&a);
        thread.turn(&a, "one", false);
        thread.swap(&b).unwrap();
        thread.session.send("two").unwrap();
        thread.session.send("three").unwrap();
        let slow = thread.slow.lock().unwrap();
        last(&b).emit(ended(error));
        wait_for("the turn ends", || thread.session.phase() == Phase::Idle);
        assert_eq!(sent(&b).len(), 1);
        {
            // It is waiting to be sent: neither sleep nor a swap loses it.
            let transition = thread.session.transition();
            assert!(!transition.sleep());
            assert_eq!(transition.swappable(), Err(SwapError::Queued));
        }
        drop(slow);
        if error {
            // A failed turn pauses the queue: it goes when the user says so,
            // with the renewed handoff all the same.
            let queued = thread.session.snapshot().queued;
            assert_eq!((queued.len(), sent(&b).len()), (1, 1));
            (thread.session.send_queued_now(&queued[0].id, queued[0].rev)).unwrap();
        }
        wait_for("the queued one goes", || sent(&b).len() == 2);
        assert_eq!(sent(&b), ["[one|ok]two", "[one|ok|two]three"]);
        // Its turn settles the swap, and the next in the queue goes plain.
        thread.session.send("four").unwrap();
        last(&b).emit(started("codex-1"));
        last(&b).emit(ended(false));
        wait_for("the next one goes", || sent(&b).len() == 3);
        assert_eq!(sent(&b)[2], "four");
        assert_eq!(thread.pending(), None);
    }
}

#[test]
fn a_queue_is_sent_even_if_nobody_keeps_the_transcript() {
    let (a, b) = (claude().with_reply(Reply::Echo), codex());
    let session = Session::on_backend_for_test(&a);
    session.send("one").unwrap();
    wait_for("the turn ends", || {
        !session.status().busy && session.status().session_id.is_some()
    });
    let transition = session.transition();
    let swap = Swap {
        target: target(&b),
        mode: "default".into(),
        seen: 1,
        version: transition.fence(SOON).unwrap(),
        texts: texts(&["one".into()], None),
        fresh: false,
        notice: String::new(),
    };
    transition.swap(swap).unwrap();
    drop(transition);
    session.send("two").unwrap();
    session.send("three").unwrap();
    // Not settled: the agent never said it started. (A failed turn
    // would pause the queue.)
    last(&b).emit(ended(false));
    wait_for("the turn ends", || !session.status().busy);
    session.send("four").unwrap();
    assert_eq!(sent(&b), ["[one]two", "[one]three"]);
    // "four" is behind it.
    assert_eq!(session.transition().swappable(), Err(SwapError::Busy));
}

impl Session {
    fn on_backend_for_test(backend: &FakeBackend) -> Session {
        let backend = Arc::new(backend.clone());
        Session::on(backend, ".".into(), None, None, None, Vec::new(), 0)
    }
}

#[test]
fn a_swapped_thread_keeps_its_transcript_and_the_swap_while_it_sleeps() {
    let (a, b) = (claude(), codex());
    let store = tempfile::tempdir().unwrap();
    let history = vec![(
        Some(5),
        Event::UserMessage {
            text: "old".into(),
            send_id: None,
        },
    )];
    let session = Session::on(
        Arc::new(a.clone()),
        ".".into(),
        Some("c0".into()),
        None,
        None,
        history,
        0,
    )
    .with_store(store.path().into());
    let thread = Thread::of(session);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    for (backend, pending) in [(&b, true), (&a, true), (&b, false)] {
        if thread.session.backend_id() != backend.id() {
            thread.swap(backend).unwrap();
        }
        if !pending {
            thread.turn(backend, "two", false);
        }
        assert_eq!(
            thread.pending().is_some(),
            pending && backend.id() == "codex"
        );
        assert!(thread.session.transition().sleep());
        assert_eq!(thread.session.phase(), Phase::Asleep);
        assert_eq!(thread.session.history_timed().len(), 1);
        // Claude's folder is empty: reading the chat again would lose it.
        assert!(thread.session.transition().wake().unwrap());
        assert_eq!(thread.session.history_timed()[0].0, Some(5));
        assert_eq!(thread.heard().last(), Some(&Update::Woke));
    }
}

#[test]
fn a_pending_swap_wakes_with_its_handoff() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", true);
    assert!(thread.session.transition().sleep());
    thread.turn(&b, "three", false);
    assert_eq!(b.handles().len(), 2);
    assert_eq!(last(&b).launch.resume, None);
    assert_eq!(sent(&b), ["[one|ok|two|ok]three"]);
}

#[test]
fn closing_does_not_count_as_a_failed_start() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    thread.turn(&b, "two", false);
    thread.swap(&a).unwrap();
    thread.session.send("three").unwrap();
    last(&a).exit("died");
    thread.idle();
    thread.session.send("four").unwrap();
    thread.session.close();
    let memory = thread.memory();
    assert!(memory.pending.is_some());
    assert!(memory.earlier("claude").is_some(), "{memory:?}");
}

type Hook = Box<dyn FnOnce() + Send>;

/// A fake that counts the processes running over all that share `running`,
/// takes a moment to stop them, and runs `hook` once when its catalog is
/// asked for.
#[derive(Clone)]
struct Watched {
    fake: FakeBackend,
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    hook: Arc<Mutex<Option<Hook>>>,
}

impl Watched {
    fn new(fake: FakeBackend) -> Watched {
        Watched {
            fake,
            running: Arc::default(),
            most: Arc::default(),
            hook: Arc::default(),
        }
    }

    /// Another backend, counted together with this one.
    fn beside(&self, fake: FakeBackend) -> Watched {
        Watched {
            fake,
            ..self.clone()
        }
    }
}

impl Backend for Watched {
    fn id(&self) -> &str {
        self.fake.id()
    }
    fn name(&self) -> &str {
        self.fake.name()
    }
    fn caps(&self) -> Caps {
        self.fake.caps()
    }
    fn probe(&self) -> Probe {
        self.fake.probe()
    }
    fn catalog(&self) -> std::io::Result<Catalog> {
        let hook = self.hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        self.fake.catalog()
    }
    fn spawn(&self, launch: &Launch) -> std::io::Result<(Box<dyn Driver>, Receiver<Event>)> {
        let (driver, events) = self.fake.spawn(launch)?;
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        let counted = Counted {
            driver: Some(driver),
            running: Arc::clone(&self.running),
        };
        Ok((Box::new(counted), events))
    }
}

struct Counted {
    driver: Option<Box<dyn Driver>>,
    running: Arc<AtomicUsize>,
}

impl Counted {
    fn driver(&mut self) -> &mut Box<dyn Driver> {
        self.driver.as_mut().unwrap()
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Driver for Counted {
    fn send(&mut self, text: &str, images: &[Image]) -> std::io::Result<()> {
        self.driver().send(text, images)
    }
    fn approve(
        &mut self,
        id: &str,
        input: &serde_json::Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> std::io::Result<()> {
        self.driver().approve(id, input, approval, then_mode)
    }
    fn answer(
        &mut self,
        id: &str,
        input: &serde_json::Value,
        answers: &BTreeMap<String, String>,
    ) -> std::io::Result<()> {
        self.driver().answer(id, input, answers)
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        self.driver().interrupt()
    }
    fn set_model(&mut self, model: &str) -> std::io::Result<()> {
        self.driver().set_model(model)
    }
    fn set_mode(&mut self, mode: &str) -> std::io::Result<()> {
        self.driver().set_mode(mode)
    }
    fn set_stall_timeout(&mut self, stall: Duration) {
        self.driver().set_stall_timeout(stall);
    }
    fn stop(self: Box<Self>) {
        self.stop_within(Duration::ZERO);
    }
    fn stop_within(mut self: Box<Self>, grace: Duration) -> bool {
        thread::sleep(Duration::from_millis(2));
        self.driver.take().unwrap().stop_within(grace)
    }
}

#[test]
fn an_effort_picked_for_the_old_agent_is_not_set_on_the_new_one() {
    let (a, b) = (Watched::new(claude()), codex());
    let thread = Arc::new(Thread::on(&a));
    thread.turn(&a.fake, "one", false);
    let swapping = Arc::clone(&thread);
    *a.hook.lock().unwrap() = Some(Box::new(move || swapping.swap(&b).unwrap()));
    let refused = thread.session.set_effort("high").unwrap_err();
    assert!(refused.to_string().contains("changed agent"), "{refused}");
    assert_eq!(thread.session.status().effort, None);
}

#[test]
fn swaps_racing_messages_never_hang_or_run_two_processes() {
    let a = Watched::new(claude().with_reply(Reply::Echo));
    let b = a.beside(codex().with_reply(Reply::Echo));
    let thread = Arc::new(Thread::on(&a));
    let (done, all_done) = std::sync::mpsc::channel();
    for n in 0..3 {
        let (thread, done) = (Arc::clone(&thread), done.clone());
        thread::spawn(move || {
            for m in 0..40 {
                thread.session.send(&format!("m{n}-{m}")).unwrap();
                thread::sleep(Duration::from_millis(1));
            }
            let _ = done.send(0);
        });
    }
    for to in [&a, &b] {
        let (thread, to, done) = (Arc::clone(&thread), to.clone(), done.clone());
        thread::spawn(move || {
            let mut swaps = 0;
            for _ in 0..200 {
                match thread.swap(&to) {
                    Ok(()) => swaps += 1,
                    Err(
                        SwapError::Busy | SwapError::Queued | SwapError::Moved | SwapError::Same(_),
                    ) => {}
                    Err(other) => panic!("{other:?}"),
                }
                thread::sleep(Duration::from_millis(1));
            }
            let _ = done.send(swaps);
        });
    }
    let swaps: u32 = (0..5)
        .map(|_| all_done.recv_timeout(Duration::from_secs(60)).unwrap())
        .sum();
    assert!(swaps > 0);
    // Every message was sent and answered, each once.
    wait_for("the queue empties", || {
        thread.caught_up();
        thread.session.transition().swappable().is_ok()
    });
    thread.caught_up();
    let said = thread.kept.lock().unwrap().said.clone();
    let mine: Vec<_> = said.iter().filter(|s| s.starts_with('m')).collect();
    let once: std::collections::HashSet<_> = mine.iter().collect();
    assert_eq!((mine.len(), once.len()), (120, 120));
    assert_eq!(a.most.load(Ordering::SeqCst), 1);
    thread.session.close();
    assert_eq!(a.running.load(Ordering::SeqCst), 0);
}

#[test]
fn a_swap_target_is_an_enabled_agent_that_may_run_in_the_folder() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    std::fs::write(&config, "model = 'opus'\neffort = 'high'\n").unwrap();
    let core = || {
        crate::Core::new(
            home.path().into(),
            home.path().join("claude"),
            std::sync::Arc::new(crate::backend_tests::Drivers),
        )
        .unwrap()
    };
    let cwd = home.path();
    let refused = |backend: &str| match core().swap_target(backend, cwd) {
        Ok(target) => panic!("a target: {}", target.id()),
        Err(error) => error,
    };
    for id in ["gemini", "nonesuch"] {
        assert_eq!(refused(id), SwapError::NotSwappable(id.into()));
    }
    assert_eq!(refused("codex"), SwapError::Disabled("codex".into()));
    std::fs::write(
        &config,
        "model = 'opus'\neffort = 'high'\n[backends.codex]\nenabled = true\n",
    )
    .unwrap();
    assert!(matches!(refused("codex"), SwapError::Untrusted(_)));
    core().trust_folder(cwd).unwrap();
    let codex = core().swap_target("codex", cwd).unwrap();
    assert_eq!(codex.id(), "codex");
    assert_eq!((codex.model, codex.effort, codex.store), (None, None, None));
    let claude = core().swap_target("claude", cwd).unwrap();
    assert_eq!(claude.model.as_deref(), Some("opus"));
    assert_eq!(claude.effort.as_deref(), Some("high"));
    assert_eq!(claude.store, Some(home.path().join("claude")));
}

fn agent(id: &str, state: AgentState) -> Agent {
    Agent {
        id: id.into(),
        n: 1,
        name: "look".into(),
        kind: String::new(),
        state,
        action: None,
        started_at: 10,
        ended_at: (state == AgentState::Done).then_some(20),
        tools: 3,
        tokens: 4,
        todos: Vec::new(),
        result: None,
        todo: None,
        parent: None,
    }
}

fn todo() -> Todo {
    Todo {
        content: "x".into(),
        status: "pending".into(),
        active_form: None,
    }
}

#[test]
fn restored_agents_are_as_they_were_but_none_runs() {
    let done = agent("t1", AgentState::Done);
    let shown = vec![
        done.clone(),
        agent("t2", AgentState::Running),
        agent("t3", AgentState::Waiting),
    ];
    let agents = Agents::restored(std::path::Path::new("."), shown, vec![todo()], 99);
    assert!(!agents.active() && !agents.is_empty());
    assert_eq!(agents.todos(), [todo()]);
    let list = agents.list();
    assert_eq!(list[0], done);
    for stopped in &list[1..] {
        assert_eq!(stopped.state, AgentState::Failed);
        assert_eq!((stopped.ended_at, stopped.tools), (Some(99), 3));
    }
}

#[test]
fn a_swapped_thread_is_restored_asleep_on_the_agent_it_is_on() {
    let home = tempfile::tempdir().unwrap();
    let config = "model = 'opus'\npermission_mode = 'plan'\n";
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    let core = crate::Core::new(
        home.path().into(),
        home.path().join("claude"),
        std::sync::Arc::new(crate::backend_tests::Drivers),
    )
    .unwrap();
    let memory = SwapMemory {
        earlier: vec![earlier("claude", "c1", 2)],
        pending: Some(PendingSwap {
            from: Some(AgentChat {
                backend: "claude".into(),
                chat_id: "c1".into(),
                model: Some("sonnet".into()),
                effort: None,
            }),
            started: Some("gone".into()),
            start: Some(SwapStart {
                from: "claude".into(),
                at: 2,
                time_ms: 5,
            }),
        }),
        points: vec![SwapPoint {
            from: "codex".into(),
            to: "claude".into(),
            at: 1,
            time_ms: 4,
        }],
    };
    let kept = |backend: &str| SwappedThread {
        backend: backend.into(),
        chat_id: "c1".into(),
        cwd: home.path().into(),
        memory: memory.clone(),
        agents: vec![agent("t1", AgentState::Running)],
        todos: vec![todo()],
        since_ms: 50,
    };
    // Codex is not enabled: the thread can be read all the same.
    for backend in ["codex", "claude"] {
        let session = core.restore_swapped(kept(backend)).unwrap();
        let snapshot = session.snapshot();
        assert_eq!(snapshot.backend, backend);
        assert_eq!(snapshot.phase, Phase::Asleep);
        assert_eq!(snapshot.status.session_id.as_deref(), Some("c1"));
        assert_eq!(snapshot.status.model, None);
        assert_eq!(snapshot.status.mode, "plan");
        let mut restored = memory.clone();
        restored.pending.as_mut().unwrap().started = None;
        assert_eq!(snapshot.swap, Some(restored));
        assert!(session.owns_transcript());
        assert_eq!(session.agents()[0].ended_at, Some(50));
        assert_eq!(session.todos(), [todo()]);
        // Its file is not there, and is not asked for.
        assert!(session.renew_handoff(HandoffTexts::default()));
        assert!(session.transition().wake().unwrap());
    }
    assert!(core.restore_swapped(kept("nonesuch")).is_err());
}

#[test]
fn a_restored_pending_swap_hands_over_with_the_next_message() {
    let b = codex();
    let memory = SwapMemory {
        earlier: vec![earlier("claude", "c1", 1), earlier("codex", "x1", 0)],
        pending: Some(PendingSwap::default()),
        points: Vec::new(),
    };
    let restored = |memory: &SwapMemory| {
        let agents = Agents::new(std::path::Path::new("."));
        let session = Session::on_backend_for_test(&b).with_swap(memory.clone(), agents);
        session.doze();
        assert!(session.renew_handoff(HandoffTexts {
            missed: Some("[missed]".into()),
            whole: Some("[whole]".into()),
        }));
        session
    };
    let session = restored(&memory);
    session.send("go").unwrap();
    assert_eq!(last(&b).launch.resume.as_deref(), Some("x1"));
    assert_eq!(sent(&b), ["[missed]go"]);
    // Its record did not say where the swap was: it settles without a point.
    last(&b).emit(started("x1"));
    last(&b).emit(ended(false));
    let settled = || session.snapshot().swap.unwrap();
    wait_for("it settles", || settled().pending.is_none());
    assert_eq!(settled().points, []);
    let mut fresh = memory;
    fresh.earlier.pop();
    restored(&fresh).send("go").unwrap();
    assert_eq!(last(&b).launch.resume, None);
    assert_eq!(sent(&b), ["[whole]go"]);
}

#[test]
fn a_mode_the_agent_has_not_confirmed_is_told_until_it_says_its_mode() {
    let a = claude();
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    let before = thread.session.snapshot();
    assert_eq!(before.asked_mode, None);

    thread.session.set_mode("acceptEdits").unwrap();
    thread.session.set_mode("plan").unwrap();
    let asked = thread.session.snapshot();
    assert_eq!(asked.status.mode, "default");
    assert_eq!(asked.asked_mode.as_deref(), Some("plan"));
    // A swap made ready before that is made ready again.
    assert!(asked.version > before.version);

    let changed = |mode: &str| Event::ModeChanged { mode: mode.into() };
    // The answer to the first is none to the second.
    last(&a).emit(changed("acceptEdits"));
    wait_for("the first answer", || {
        thread.session.status().mode == "acceptEdits"
    });
    let now = thread.session.snapshot();
    assert_eq!(now.asked_mode.as_deref(), Some("plan"));
    last(&a).emit(changed("plan"));
    wait_for("the second answer", || {
        thread.session.status().mode == "plan"
    });
    assert_eq!(thread.session.snapshot().asked_mode, None);

    // One that is refused is forgotten once the agent says where it is.
    thread.session.set_mode("default").unwrap();
    thread.session.send("two").unwrap();
    last(&a).emit(started("claude-1"));
    wait_for("the agent says its mode", || {
        thread.session.snapshot().asked_mode.is_none()
    });
}

#[test]
fn a_fenced_snapshot_tells_when_the_listener_has_all_of_it() {
    let a = claude();
    let session = Session::on(
        Arc::new(a.clone()),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    );
    assert!(session.fenced_snapshot().1.is_none(), "nobody listens");
    let thread = Thread::of(session);
    let slow = Arc::clone(&thread.slow);
    let held = slow.lock().unwrap();
    thread.session.send("one").unwrap();
    last(&a).emit(started("claude-1"));
    last(&a).emit(says("ok"));
    last(&a).emit(ended(false));
    wait_for("the turn ends", || thread.session.phase() == Phase::Idle);
    let (snapshot, fence) = thread.session.fenced_snapshot();
    let fence = fence.unwrap();
    assert_eq!(snapshot, thread.session.snapshot());
    assert!(!fence.wait(Duration::from_millis(20)));
    drop(held);
    assert!(fence.wait(SOON));
    assert_eq!(thread.kept.lock().unwrap().said, ["one", "ok"]);
}

#[test]
fn a_message_sent_now_goes_before_the_others_that_wait_for_the_handoff() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.swap(&b).unwrap();
    for text in ["two", "three", "four"] {
        thread.session.send(text).unwrap();
    }
    // The failed turn pauses the queue: "send now" lets it go on.
    last(&b).emit(ended(true));
    wait_for("the turn ends", || thread.session.phase() == Phase::Idle);
    let four = thread.session.snapshot().queued[1].clone();
    (thread.session.send_queued_now(&four.id, four.rev)).unwrap();
    assert_eq!(sent(&b), ["[one|ok]two", "[one|ok|two]four"]);
}

#[test]
fn a_swap_ends_the_wait_for_the_old_agents_limit() {
    let (a, b) = (claude(), codex());
    let thread = Thread::on(&a);
    thread.turn(&a, "one", false);
    thread.session.send("two").unwrap();
    let limited = |limited: bool, resets_at_ms: Option<u64>| {
        Event::Limits(Limits {
            limited,
            resets_at_ms,
            ..Limits::default()
        })
    };
    last(&a).emit(limited(true, Some(crate::session::now_ms() + 3_600_000)));
    last(&a).emit(ended(true));
    let told = |what: &str| {
        let notices = thread.notices();
        notices.iter().filter(|n| n.contains(what)).count()
    };
    wait_for("it waits to resume", || told("resumes at") == 1);
    thread.idle();
    thread.swap(&b).unwrap();
    wait_for("the wait ends", || told("auto-resume cancelled") == 1);
    // The old agent's limit is over or not: nothing is sent by itself.
    thread.session.send("three").unwrap();
    last(&b).emit(started("codex-1"));
    last(&b).emit(ended(true));
    thread.idle();
    assert_eq!(told("resumes at"), 1);
    assert_eq!(sent(&b).len(), 1);
}

/// H7's own copy of a chat had the end that an earlier H7 made up for a
/// background task of which Claude's file does not tell the end.
#[test]
fn a_restored_agent_that_ran_for_days_ended_as_claudes_file_says() {
    const HOUR: u64 = 3_600_000;
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("claude/projects/p");
    std::fs::create_dir_all(project.join("c1/subagents")).unwrap();
    let start = h7_history::rfc3339_ms("2026-01-01T10:00:00Z").unwrap();
    let line = |minute: u32, kind: &str, more: serde_json::Value, content: serde_json::Value| {
        let mut line = serde_json::json!({"type":kind,"timestamp":format!("2026-01-01T10:{minute:02}:00Z"),
            "message":{"role":kind,"content":content}});
        line.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        line.to_string()
    };
    let none = || serde_json::json!({});
    let calls = ["silent", "known", "short"].map(|id| {
        serde_json::json!({"type":"tool_use","id":id,"name":"Task","input":{"description":id}})
    });
    let launched = |id: &str| {
        line(
            1,
            "user",
            serde_json::json!({"toolUseResult":{"status":"async_launched","agentId":id}}),
            serde_json::json!([{"type":"tool_result","tool_use_id":id,"content":"Async agent launched"}]),
        )
    };
    let mut lines = vec![line(0, "assistant", none(), serde_json::json!(calls))];
    lines.extend(["silent", "known", "short"].map(launched));
    lines.push(line(59, "user", none(), serde_json::json!("go on")));
    std::fs::write(project.join("c1.jsonl"), lines.join("\n")).unwrap();
    for id in ["silent", "known", "short"] {
        let file = project.join(format!("c1/subagents/agent-{id}.jsonl"));
        std::fs::write(&file, "{}").unwrap();
        let wrote = std::time::UNIX_EPOCH + Duration::from_millis(start + 20 * 60_000);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(wrote)
            .unwrap();
    }
    let core = crate::Core::new(
        home.path().join("h7"),
        home.path().join("claude"),
        std::sync::Arc::new(crate::backend_tests::Drivers),
    )
    .unwrap();
    let kept = |id: &str, result: &str, ran: u64| Agent {
        result: Some(result.into()),
        started_at: start,
        ended_at: Some(start + ran),
        tools: 7,
        ..agent(id, AgentState::Failed)
    };
    let session = core
        .restore_swapped(SwappedThread {
            backend: "claude".into(),
            chat_id: "c1".into(),
            cwd: home.path().into(),
            memory: SwapMemory::default(),
            agents: vec![
                kept("silent", "stopped", 50 * HOUR),
                kept("known", "no runner", 50 * HOUR),
                kept("short", "stopped", HOUR / 2),
                kept("elsewhere", "stopped", 50 * HOUR),
            ],
            todos: Vec::new(),
            since_ms: start + 50 * HOUR,
        })
        .unwrap();
    let ran: Vec<_> = (session.agents().iter())
        .map(|a| {
            (
                a.id.clone(),
                (a.ended_at.unwrap() - start) / 60_000,
                a.tools,
            )
        })
        .collect();
    let ran: Vec<_> = ran.iter().map(|(id, m, t)| (id.as_str(), *m, *t)).collect();
    assert_eq!(
        ran,
        [
            ("silent", 20, 7),
            ("known", 3000, 7),
            ("short", 30, 7),
            ("elsewhere", 3000, 7)
        ]
    );
}

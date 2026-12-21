#![allow(clippy::unwrap_used)]

use super::*;
use crate::services::BAD_ARGUMENT;
use h7_backend::{Catalog, ModeInfo};

fn mode(id: &str, bypass: bool) -> ModeInfo {
    ModeInfo {
        id: id.into(),
        name: id.into(),
        description: String::new(),
        h7: None,
        bypass,
    }
}

/// Records what it was asked to start; refuses with `refuse`. With
/// `ends_at_once`, the thread's process ends while its prompt is sent.
/// Its backend offers `catalog` (or `plan` and a bypassing `yolo`), and a
/// thread without a Mode runs in `default_mode` (or `plan`).
#[derive(Default)]
struct Starts {
    catalog: Option<Catalog>,
    default_mode: Option<String>,
    asked: Mutex<Vec<(String, StartSpec)>>,
    sent: Mutex<Vec<(String, String)>>,
    refuse: Option<String>,
    refuse_send: Option<String>,
    ends_at_once: std::sync::OnceLock<AgentsHost>,
}

impl Starter for Starts {
    fn bypasses(&self, spec: &StartSpec) -> bool {
        let catalog = self.catalog.clone().unwrap_or_else(|| Catalog {
            modes: vec![mode("plan", false), mode("yolo", true)],
            ..Catalog::default()
        });
        let default = self.default_mode.as_deref().unwrap_or("plan");
        catalog.bypasses(spec.mode.as_deref().unwrap_or(default))
    }

    fn open(&self, from: &str, spec: &StartSpec) -> Result<String, String> {
        if let Some(why) = &self.refuse {
            return Err(why.clone());
        }
        let mut asked = self.asked.lock().unwrap();
        asked.push((from.to_string(), spec.clone()));
        Ok(format!("bg{}", asked.len()))
    }

    fn send(&self, id: &str, prompt: &str) -> Result<(), String> {
        if let Some(why) = &self.refuse_send {
            if let Some(host) = self.ends_at_once.get() {
                host.process_ended(id);
            }
            return Err(why.clone());
        }
        (self.sent.lock().unwrap()).push((id.to_string(), prompt.to_string()));
        if let Some(host) = self.ends_at_once.get() {
            host.process_ended(id);
        }
        Ok(())
    }
}

fn host() -> (AgentsHost, Arc<Starts>) {
    let starts = Arc::new(Starts::default());
    (
        AgentsHost::new(Arc::clone(&starts) as Arc<dyn Starter>),
        starts,
    )
}

fn agent(id: &str, n: u32, state: AgentState) -> Agent {
    Agent {
        id: id.into(),
        n,
        name: format!("task {n}"),
        kind: "general-purpose".into(),
        state,
        action: None,
        started_at: 1000,
        ended_at: None,
        tools: 0,
        tokens: 0,
        todos: Vec::new(),
        result: None,
        todo: Some("port the gate".into()),
    }
}

fn spec() -> StartSpec {
    StartSpec {
        cwd: std::env::temp_dir().display().to_string(),
        prompt: "review the diff".into(),
        name: "review".into(),
        ..StartSpec::default()
    }
}

const READ: &[&str] = &["read"];

#[test]
fn reads_need_read_and_start_implies_it() {
    let (host, _) = host();
    let p = Caller::new("agents");
    assert_eq!(host.for_(&p, &[], "s1").unwrap_err().code, SCOPE_DENIED);
    assert_eq!(host.get(&p, &[], "s1", "a").unwrap_err().code, SCOPE_DENIED);
    assert_eq!(
        host.watch(&p, &[], "s1", "a").unwrap_err().code,
        SCOPE_DENIED
    );
    assert_eq!(host.listen(&p, &[]).unwrap_err().code, SCOPE_DENIED);
    assert!(host.for_(&p, READ, "s1").is_ok());
    assert!(host.for_(&p, &["start"], "s1").is_ok());
}

#[test]
fn for_lists_a_threads_subagents_in_start_order_live() {
    let (host, _) = host();
    let p = Caller::new("agents");
    host.opened("s1");
    host.opened("s2");
    let list = host.for_(&p, READ, "s1").unwrap();
    assert!(list.borrow().is_empty());
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    host.changed("s1", &[Change::Agent(agent("t2", 2, AgentState::Running))]);
    let mut waiting = agent("t1", 1, AgentState::Waiting);
    waiting.action = Some("Run cargo test".into());
    waiting.tools = 3;
    host.changed("s1", &[Change::Agent(waiting)]);
    let now = list.borrow().clone();
    let ids: Vec<&str> = now.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["t1", "t2"]);
    assert_eq!(now[0].state, "waiting");
    assert_eq!(now[0].action.as_deref(), Some("Run cargo test"));
    assert_eq!(now[0].tools, 3);
    assert_eq!(now[0].todo.as_deref(), Some("port the gate"));
    // Another thread's are its own.
    assert!(host.for_(&p, READ, "s2").unwrap().borrow().is_empty());
}

#[test]
fn get_finds_one_by_id() {
    let (host, _) = host();
    let p = Caller::new("agents");
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    assert_eq!(host.get(&p, READ, "s1", "t1").unwrap().unwrap().n, 1);
    assert_eq!(host.get(&p, READ, "s1", "t9").unwrap(), None);
    assert_eq!(host.get(&p, READ, "s9", "t1").unwrap(), None);
}

#[test]
fn watch_is_nil_until_registered_then_live() {
    let (host, _) = host();
    let p = Caller::new("agents-cards");
    host.opened("s1");
    let one = host.watch(&p, READ, "s1", "t1").unwrap();
    assert_eq!(*one.borrow(), None);
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    assert_eq!(one.borrow().as_ref().unwrap().state, "running");
    let mut done = agent("t1", 1, AgentState::Done);
    done.result = Some("All 12 tests pass".into());
    done.ended_at = Some(5000);
    host.changed("s1", &[Change::Agent(done)]);
    let got = one.borrow().clone().unwrap();
    assert_eq!(got.state, "done");
    assert_eq!(got.result.as_deref(), Some("All 12 tests pass"));
    assert_eq!(got.ended_at_ms, Some(5000));
    // A second watch of a known one starts with its value.
    let again = host.watch(&p, READ, "s1", "t1").unwrap();
    assert_eq!(again.borrow().as_ref().unwrap().state, "done");
    assert_eq!(
        host.watch(&p, READ, "s1", " ").unwrap_err().code,
        BAD_ARGUMENT
    );
}

#[test]
fn early_watches_are_capped_per_plugin() {
    let (host, _) = host();
    let (p, q) = (Caller::new("p"), Caller::new("q"));
    host.opened("s1");
    let mut held = Vec::new();
    for i in 0..EARLY_WATCH_CAP {
        held.push(host.watch(&p, READ, "s1", &format!("t{i}")).unwrap());
    }
    let err = host.watch(&p, READ, "s1", "one-more").unwrap_err();
    assert_eq!(err.code, TOO_MANY);
    // One already watched, or one H7 knows, is still fine.
    assert!(host.watch(&p, READ, "s1", "t0").is_ok());
    host.changed(
        "s1",
        &[Change::Agent(agent("known", 1, AgentState::Running))],
    );
    assert!(host.watch(&p, READ, "s1", "known").is_ok());
    // Another plugin has slots of its own.
    assert!(host.watch(&q, READ, "s1", "q0").is_ok());
    // A registered id frees its slot.
    host.changed("s1", &[Change::Agent(agent("t1", 2, AgentState::Running))]);
    let _freed = host.watch(&p, READ, "s1", "freed-1").unwrap();
    assert_eq!(
        host.watch(&p, READ, "s1", "full-again").unwrap_err().code,
        TOO_MANY
    );
    // So does one no one watches any more.
    held.truncate(10);
    assert!(host.watch(&p, READ, "s1", "freed-2").is_ok());
}

#[test]
fn unknown_threads_store_nothing() {
    let (host, _) = host();
    let p = Caller::new("p");
    let list = host.for_(&p, READ, "made-up").unwrap();
    let one = host.watch(&p, READ, "made-up", "t1").unwrap();
    assert!(list.borrow().is_empty());
    assert_eq!(*one.borrow(), None);
    assert!(host.lock().threads.is_empty());
    // A thread H7 opens, or one with subagents, is known.
    host.opened("s1");
    host.changed("s2", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    assert_eq!(host.lock().threads.len(), 2);
}

#[test]
fn signals_queue_for_listeners_once_each() {
    let (host, _) = host();
    let (a, b, deaf) = (Caller::new("a"), Caller::new("b"), Caller::new("deaf"));
    host.listen(&a, READ).unwrap();
    host.listen(&b, &["start"]).unwrap();
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Waiting))]);
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Failed))]);
    // A later change of an ended one fires nothing new.
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Failed))]);
    let got = host.take(&a);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(matches!(&got[0], Fired::SubagentStarted(s, x) if s == "s1" && x.id == "t1"));
    assert!(matches!(&got[1], Fired::SubagentFinished(_, x) if x.state == "failed"));
    assert_eq!(host.take(&b).len(), 2);
    assert!(host.take(&a).is_empty());
    assert!(host.take(&deaf).is_empty());
    // Other changes are not this service's.
    host.changed("s1", &[Change::Todos(Vec::new())]);
    assert!(host.take(&a).is_empty());
}

#[test]
fn one_seen_already_ended_starts_and_finishes() {
    let (host, _) = host();
    let a = Caller::new("a");
    host.listen(&a, READ).unwrap();
    host.changed("s1", &[Change::Agent(agent("skill", 1, AgentState::Done))]);
    let got = host.take(&a);
    assert!(matches!(
        got.as_slice(),
        [Fired::SubagentStarted(..), Fired::SubagentFinished(..)]
    ));
}

#[test]
fn a_queue_drops_its_oldest_past_the_cap() {
    let (host, _) = host();
    let a = Caller::new("a");
    host.listen(&a, READ).unwrap();
    for i in 0..QUEUE_CAP as u32 + 5 {
        host.changed(
            "s1",
            &[Change::Agent(agent(
                &format!("t{i}"),
                i + 1,
                AgentState::Running,
            ))],
        );
    }
    let got = host.take(&a);
    assert_eq!(got.len(), QUEUE_CAP);
    assert!(matches!(&got[0], Fired::SubagentStarted(_, x) if x.id == "t5"));
}

#[test]
fn start_needs_start_and_a_whole_spec() {
    let (host, starts) = host();
    let p = Caller::new("dispatch");
    let err = host.start(&p, READ, false, spec()).unwrap_err();
    assert!(starts.sent.lock().unwrap().is_empty());
    assert_eq!(err.code, SCOPE_DENIED);
    for bad in [
        StartSpec {
            prompt: " ".into(),
            ..spec()
        },
        StartSpec {
            name: String::new(),
            ..spec()
        },
        StartSpec {
            cwd: "relative/dir".into(),
            ..spec()
        },
        StartSpec {
            model: Some(String::new()),
            ..spec()
        },
    ] {
        let err = host.start(&p, &["start"], false, bad).unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
    }
    assert!(starts.asked.lock().unwrap().is_empty());
    let id = host.start(&p, &["start"], false, spec()).unwrap();
    assert_eq!(id, "bg1");
    let asked = starts.asked.lock().unwrap();
    assert_eq!(asked[0].0, "dispatch");
    assert_eq!(asked[0].1.prompt, "review the diff");
    assert_eq!(
        *starts.sent.lock().unwrap(),
        [("bg1".to_string(), "review the diff".to_string())]
    );
    // Its subagents fill from the start.
    host.changed("bg1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    assert_eq!(host.for_(&p, READ, "bg1").unwrap().borrow().len(), 1);
}

#[test]
fn an_end_while_the_prompt_is_sent_still_reaches_the_starter() {
    let (host, starts) = host();
    starts.ends_at_once.set(host.clone()).ok().unwrap();
    let p = Caller::new("dispatch");
    host.listen(&p, &["start"]).unwrap();
    let id = host.start(&p, &["start"], false, spec()).unwrap();
    let got = host.take(&p);
    assert!(
        matches!(got.as_slice(), [Fired::BackgroundEnded(s, r)] if *s == id && r.is_error),
        "{got:?}"
    );
}

#[test]
fn a_failed_send_is_unavailable_and_claims_nothing() {
    let starts = Arc::new(Starts {
        refuse_send: Some("pipe closed".into()),
        ..Starts::default()
    });
    let host = AgentsHost::new(Arc::clone(&starts) as Arc<dyn Starter>);
    // The process ends while the failing prompt is sent.
    starts.ends_at_once.set(host.clone()).ok().unwrap();
    let p = Caller::new("dispatch");
    host.listen(&p, &["start"]).unwrap();
    let err = host.start(&p, &["start"], false, spec()).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    assert!(err.message.contains("pipe closed"));
    let inner = host.lock();
    assert!(inner.started.is_empty());
    assert!(inner.threads.is_empty());
    drop(inner);
    assert!(host.take(&p).is_empty());
}

#[test]
fn approvals_off_needs_sessions_bypass() {
    let (host, starts) = host();
    let p = Caller::new("dispatch");
    // The catalog's bypass flag decides, not the id.
    let off = StartSpec {
        mode: Some("yolo".into()),
        ..spec()
    };
    let err = host.start(&p, &["start"], false, off.clone()).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    assert!(err.message.contains("bypass"), "{}", err.message);
    assert!(starts.asked.lock().unwrap().is_empty());
    assert!(host.start(&p, &["start"], true, off).is_ok());
    // Another mode needs no bypass.
    let plan = StartSpec {
        mode: Some("plan".into()),
        ..spec()
    };
    assert!(host.start(&p, &["start"], false, plan).is_ok());
}

#[test]
fn an_inherited_bypass_default_needs_sessions_bypass_too() {
    let host = AgentsHost::new(Arc::new(Starts {
        catalog: Some(Catalog {
            modes: vec![mode("bypassPermissions", false), mode("free", true)],
            ..Catalog::default()
        }),
        default_mode: Some("free".into()),
        ..Starts::default()
    }));
    let p = Caller::new("dispatch");
    let err = host.start(&p, &["start"], false, spec()).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    // An id that only looks like bypass is not one here.
    let named = StartSpec {
        mode: Some("bypassPermissions".into()),
        ..spec()
    };
    assert!(host.start(&p, &["start"], false, named).is_ok());
}

#[test]
fn notify_session_is_reserved_and_a_refusal_is_unavailable() {
    let (host, starts) = host();
    let p = Caller::new("dispatch");
    let later = StartSpec {
        notify_session: Some("s1".into()),
        ..spec()
    };
    let err = host.start(&p, &["start"], false, later).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    assert!(starts.asked.lock().unwrap().is_empty());
    let refusing = AgentsHost::new(Arc::new(Starts {
        refuse: Some("no such backend".into()),
        ..Starts::default()
    }));
    let err = refusing.start(&p, &["start"], false, spec()).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    assert!(err.message.contains("no such backend"));
}

#[test]
fn background_ended_goes_to_its_starter_once() {
    let (host, _) = host();
    let (starter, other) = (Caller::new("dispatch"), Caller::new("status"));
    host.listen(&starter, &["start"]).unwrap();
    host.listen(&other, READ).unwrap();
    let id = host.start(&starter, &["start"], false, spec()).unwrap();
    let result = TurnResult {
        last_text: Some("done: 3 fixes".into()),
        ..TurnResult::default()
    };
    host.turn_ended(&id, result.clone());
    host.turn_ended(&id, TurnResult::default());
    assert_eq!(
        host.take(&starter),
        vec![Fired::BackgroundEnded(id.clone(), result)]
    );
    assert!(host.take(&other).is_empty());
    // A thread nobody started tells no one.
    host.turn_ended("s1", TurnResult::default());
    assert!(host.take(&starter).is_empty());
}

#[test]
fn a_process_end_or_close_before_the_first_turn_ends_it() {
    let (host, _) = host();
    let p = Caller::new("dispatch");
    host.listen(&p, &["start"]).unwrap();
    let crashed = host.start(&p, &["start"], false, spec()).unwrap();
    let closed = host.start(&p, &["start"], false, spec()).unwrap();
    host.process_ended(&crashed);
    host.closed(&closed);
    let got = host.take(&p);
    assert!(matches!(&got[0], Fired::BackgroundEnded(s, r) if *s == crashed && r.is_error));
    assert!(matches!(&got[1], Fired::BackgroundEnded(s, r) if *s == closed && r.interrupted));
    assert_eq!(got.len(), 2);
}

#[test]
fn unload_drops_signals_and_the_starters_claim() {
    let (host, _) = host();
    let p = Caller::new("dispatch");
    host.listen(&p, &["start"]).unwrap();
    let id = host.start(&p, &["start"], false, spec()).unwrap();
    host.unload(&p);
    host.listen(&p, &["start"]).unwrap();
    host.turn_ended(&id, TurnResult::default());
    assert!(host.take(&p).is_empty());
}

#[test]
fn a_closed_thread_keeps_old_values_and_starts_new_ones_empty() {
    let (host, _) = host();
    let p = Caller::new("agents");
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    let old = host.for_(&p, READ, "s1").unwrap();
    host.closed("s1");
    assert_eq!(old.borrow().len(), 1);
    assert!(host.for_(&p, READ, "s1").unwrap().borrow().is_empty());
    assert_eq!(host.get(&p, READ, "s1", "t1").unwrap(), None);
}

#[test]
fn a_change_after_close_leaves_no_thread() {
    let (host, _) = host();
    let p = Caller::new("agents");
    host.listen(&p, &["read"]).unwrap();
    host.opened("s1");
    host.closed("s1");
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    assert!(!host.lock().threads.contains_key("s1"));
    assert!(host.take(&p).is_empty());
    // Opened again, it takes changes again.
    host.opened("s1");
    host.changed("s1", &[Change::Agent(agent("t1", 1, AgentState::Running))]);
    assert_eq!(host.for_(&p, READ, "s1").unwrap().borrow().len(), 1);
}

#[test]
fn state_names_are_the_apis_ones() {
    assert_eq!(state_name(AgentState::Running), "running");
    assert_eq!(state_name(AgentState::Waiting), "waiting");
    assert_eq!(state_name(AgentState::Done), "done");
    assert_eq!(state_name(AgentState::Failed), "failed");
}

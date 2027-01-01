#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Routes spec 7.1 and 10: a thread's route, its native sessions and the
//! seed it owes come from its log alone. Old threads (recorded in
//! `fixtures/routes`) reduce without a byte of their log changing.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::{Address, ChainHead, Hash, LogEntry, entry_hash, genesis_hash, verify_chain};
use h7_services_api::pb;
use h7_services_api::pb::thread as t;
use h7_statetree::Value;
use h7_statetree::derive::{Deriver, Op, Tx};
use h7_statetree::traits::TreeRead;
use h7_threads::derive::ThreadDeriver;
use h7_threads::facts::SchemaFacts;
use h7_threads::kinds::backend::stored;
use h7_threads::kinds::thread;
use h7_threads::route::{Native, Pending, Route, SeedDue, native_key};
use h7_threads::state::ThreadState;
use prost::Message;

const T: &str = "h7://you/laptop/thread/1";

fn me() -> Address {
    T.parse().unwrap()
}

fn route(backend: &str, model: &str) -> Route {
    Route::new(backend, Some(model.to_owned()))
}

fn native(session_id: &str, synced_to: u64, model: &str) -> Native {
    Native {
        session_id: session_id.into(),
        synced_to,
        model: Some(model.into()),
        person: 0,
    }
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// A recorded old thread: each entry as the store keeps it, chained from
/// the thread's genesis hash.
fn recorded(name: &str) -> Vec<Vec<u8>> {
    let path = format!(
        "{}/tests/it/fixtures/routes/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(path).unwrap();
    let me = me();
    let mut prev = genesis_hash(&me);
    let mut stored = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let seq = v["seq"].as_u64().unwrap();
        assert_eq!(seq, u64::try_from(i).unwrap() + 1, "{name}: entry {i}");
        let e = LogEntry {
            seq,
            prev_hash: prev,
            time_ms: 1_000 + seq,
            cause: None,
            actor: me.clone(),
            kind: v["kind"].as_str().unwrap().into(),
            taint: 0,
            payload: Bytes::from(hex(v["payload"].as_str().unwrap())),
        };
        let bytes = e.encode_to_vec();
        prev = entry_hash(&bytes);
        stored.push(bytes);
    }
    stored
}

/// Folds the first `n` stored entries, and checks that folding changed
/// neither their bytes nor their chain.
fn fold(stored: &[Vec<u8>], n: usize) -> ThreadState {
    let me = me();
    let before = stored.to_vec();
    let mut state = ThreadState::new(&me);
    for bytes in &stored[..n] {
        let e = LogEntry::decode(bytes).unwrap();
        state.apply(&me, &e, entry_hash(bytes), &SchemaFacts);
        assert_eq!(&e.encode_to_vec(), bytes);
    }
    assert_eq!(stored, &before[..]);
    let head = verify_chain(ChainHead::genesis(&me), &stored[..n]).unwrap();
    assert_eq!((state.head_seq, state.head_hash), (head.seq, head.hash));
    assert_eq!(state.bad_entries, 0);
    state
}

fn natives(list: &[(&str, Native)]) -> BTreeMap<String, Native> {
    list.iter()
        .map(|(k, n)| ((*k).to_owned(), n.clone()))
        .collect()
}

#[test]
fn a_swap_to_codex_and_back_resumes_the_earlier_chat() {
    let log = recorded("swap_and_back");
    let claude = route("claude", "opus");
    let codex = route("codex", "gpt-5");
    // On Codex, with the seed done.
    let s = fold(&log, 17);
    assert_eq!(s.route(), Some(&codex));
    assert_eq!(s.seed_due, None);
    assert_eq!(s.session_id(), Some("codex-1"));
    // Back on Claude: its chat saw everything up to the first swap.
    let s = fold(&log, 18);
    assert_eq!(
        s.seed_due,
        Some(SeedDue {
            route: claude.clone(),
            since: Some(9),
        })
    );
    assert_eq!(s.resume(), Some("claude-1"));
    let s = fold(&log, log.len());
    assert_eq!(s.route(), Some(&claude));
    assert_eq!(s.seed_due, None);
    assert_eq!(
        s.native,
        natives(&[
            ("claude", native("claude-1", 25, "claude-opus-4")),
            ("codex", native("codex-1", 18, "gpt-5")),
        ])
    );
    assert_eq!(s.session_id(), Some("claude-1"));
    assert_eq!(s.pending_route, None);
}

#[test]
fn a_resume_that_failed_owes_the_whole_conversation() {
    let log = recorded("resume_failed");
    let claude = route("claude", "opus");
    let s = fold(&log, 20);
    assert_eq!(
        s.seed_due,
        Some(SeedDue {
            route: claude.clone(),
            since: None,
        })
    );
    assert_eq!(s.native["claude"], native("claude-2", 0, "claude-opus-4"));
    assert_eq!(s.resume(), None);
    let s = fold(&log, log.len());
    assert_eq!(s.route(), Some(&claude));
    assert_eq!(s.seed_due, None);
    assert_eq!(
        s.native,
        natives(&[
            ("claude", native("claude-2", 25, "claude-opus-4")),
            ("codex", native("codex-1", 18, "gpt-5")),
        ])
    );
}

#[test]
fn a_handoff_in_flight_is_a_seed_due() {
    let log = recorded("handoff_in_flight");
    let s = fold(&log, log.len());
    let codex = route("codex", "gpt-5");
    assert_eq!(s.route(), Some(&codex));
    assert_eq!(
        s.seed_due,
        Some(SeedDue {
            route: codex,
            since: None,
        })
    );
    assert_eq!(
        s.native,
        natives(&[
            ("claude", native("claude-1", 9, "claude-opus-4")),
            ("codex", native("codex-1", 0, "gpt-5")),
        ])
    );
    // The message whose turn failed is one the session may lack.
    assert_eq!(s.unheard, Some(13));
}

#[test]
fn two_earlier_chats_are_two_native_sessions() {
    let log = recorded("two_earlier");
    let s = fold(&log, log.len());
    assert_eq!(s.route(), Some(&route("gemini", "gemini-pro")));
    assert_eq!(s.seed_due, None);
    assert_eq!(
        s.native,
        natives(&[
            ("claude", native("claude-1", 9, "claude-opus-4")),
            ("codex", native("codex-1", 18, "gpt-5")),
            ("gemini", native("gemini-1", 25, "gemini-pro")),
        ])
    );
}

#[test]
fn origin_at_is_the_route_applied_at_each_seq() {
    let log = recorded("swap_and_back");
    let s = fold(&log, log.len());
    let claude = route("claude", "opus");
    let codex = route("codex", "gpt-5");
    assert_eq!(s.origin_at(0), None);
    for seq in 1..=25 {
        let want = match seq {
            9..=17 => &codex,
            _ => &claude,
        };
        assert_eq!(s.origin_at(seq), Some(want), "seq {seq}");
    }
}

/// A thread on Claude with one native session, folded from stored
/// entries, so new entries can follow it.
struct Log {
    seq: u64,
    state: ThreadState,
}

impl Log {
    fn new() -> Log {
        let mut log = Log {
            seq: 0,
            state: ThreadState::new(&me()),
        };
        let created = t::CreatedEvent {
            kind: Some("thread".into()),
            title: Some("fix".into()),
            backend: "claude".into(),
            model: Some("opus".into()),
            mode: Some("default".into()),
            cwd: "/w".into(),
            ..Default::default()
        };
        log.push(thread::CREATED, created.encode_to_vec());
        log.started("claude-1", None);
        log
    }

    fn push(&mut self, kind: &str, payload: Vec<u8>) {
        self.seq += 1;
        let e = LogEntry {
            seq: self.seq,
            prev_hash: Hash([0; 32]),
            time_ms: 1_000 + self.seq,
            cause: None,
            actor: me(),
            kind: kind.into(),
            taint: 0,
            payload: Bytes::from(payload),
        };
        self.state.apply(&me(), &e, Hash([0; 32]), &SchemaFacts);
    }

    fn started(&mut self, session_id: &str, backend: Option<&str>) {
        let e = t::SessionStartedEvent {
            session_id: session_id.into(),
            backend: backend.map(str::to_owned),
            ..Default::default()
        };
        self.push(stored::SESSION_STARTED, e.encode_to_vec());
    }

    fn changed(&mut self, to: &Route, kind: t::RouteChange, mode: Option<&str>) {
        let from = self.state.route().unwrap().to_pb();
        let e = t::RouteChangedEvent {
            fresh: None,
            route: Some(to.to_pb()),
            from: Some(from),
            kind: kind as i32,
            by: "person".into(),
            mode: mode.map(str::to_owned),
            effort: Some("high".into()),
        };
        self.push(thread::ROUTE_CHANGED, e.encode_to_vec());
    }

    /// The person's message and its turn, which ends with `status`.
    fn said(&mut self, text: &str, status: t::TurnStatus) {
        let said = t::UserMessageEvent {
            text: text.into(),
            images: 0,
        };
        self.push(stored::USER_MESSAGE, said.encode_to_vec());
        let started = t::TurnStartedEvent::default();
        self.push(stored::TURN_STARTED, started.encode_to_vec());
        let ended = t::TurnEndedEvent {
            status: status as i32,
            ..Default::default()
        };
        self.push(stored::TURN_ENDED, ended.encode_to_vec());
    }

    fn requested(&mut self, to: &Route) {
        let e = t::RouteRequestedEvent {
            route: Some(to.to_pb()),
            by: "person".into(),
            mode: Some("plan".into()),
            effort: None,
        };
        self.push(thread::ROUTE_REQUESTED, e.encode_to_vec());
    }

    fn text(&mut self, text: &str) {
        let e = t::TextEvent {
            text: text.into(),
            origin: None,
        };
        self.push(stored::TEXT, e.encode_to_vec());
    }
}

#[test]
fn a_route_change_to_another_backend_owes_a_seed_and_seed_sent_pays_it() {
    let mut log = Log::new();
    let codex = route("codex", "gpt-5");
    log.changed(&codex, t::RouteChange::Session, Some("default"));
    let s = &log.state;
    assert_eq!(s.route(), Some(&codex));
    // The outgoing session saw everything before the change.
    assert_eq!(s.native["claude"].synced_to, 2);
    assert_eq!(
        s.seed_due,
        Some(SeedDue {
            route: codex.clone(),
            since: None,
        })
    );
    assert_eq!(
        (s.mode.as_deref(), s.effort.as_deref()),
        (Some("default"), Some("high"))
    );
    assert_eq!(s.created.as_ref().unwrap().backend, "codex");
    log.started("codex-1", Some("codex"));
    assert_eq!(log.state.native["codex"].synced_to, 0);
    let sent = t::SeedSentEvent {
        kind: t::SeedKind::Full as i32,
        route: Some(codex.to_pb()),
        from_seq: 1,
        to_seq: 3,
        ..Default::default()
    };
    log.push(thread::SEED_SENT, sent.encode_to_vec());
    // The seed is paid once a turn of the message it went with completes:
    // one that fails sends it again.
    assert!(log.state.seed_due.is_some());
    log.said("hello", t::TurnStatus::Failed);
    assert!(log.state.seed_due.is_some());
    assert_eq!(log.state.native["codex"].synced_to, 0);
    log.push(thread::SEED_SENT, sent.encode_to_vec());
    log.said("again", t::TurnStatus::Completed);
    assert_eq!(log.state.seed_due, None);
    assert_eq!(log.state.native["codex"].synced_to, 12);
    // From now on its session takes part in every entry.
    log.text("done");
    assert_eq!(log.state.native["codex"].synced_to, 13);
    // The session left stays where it was.
    assert_eq!(log.state.native["claude"].synced_to, 2);
    // Back to Claude: its session goes on, and only what it missed is owed.
    let claude = route("claude", "opus");
    log.changed(&claude, t::RouteChange::Session, None);
    assert_eq!(
        log.state.seed_due,
        Some(SeedDue {
            route: claude,
            since: Some(2),
        })
    );
    assert_eq!(log.state.resume(), Some("claude-1"));
    assert_eq!(log.state.native["codex"].synced_to, 13);
}

/// Routes spec 7.8: a session file seed is paid when its turn completes,
/// unless the CLI said it lacks that chat: then the seed is owed again.
#[test]
fn a_session_file_the_cli_did_not_open_is_owed_again() {
    for lost in [false, true] {
        let mut log = Log::new();
        let claude = route("claude", "opus");
        log.changed(&route("codex", "gpt-5"), t::RouteChange::Session, None);
        log.said("on codex", t::TurnStatus::Completed);
        log.changed(&claude, t::RouteChange::Session, None);
        let sent = t::SeedSentEvent {
            kind: t::SeedKind::SessionFile as i32,
            route: Some(claude.to_pb()),
            ..Default::default()
        };
        log.push(thread::SEED_SENT, sent.encode_to_vec());
        let said = t::UserMessageEvent {
            text: "back".into(),
            images: 0,
        };
        log.push(stored::USER_MESSAGE, said.encode_to_vec());
        if lost {
            let notice = t::NoticeEvent {
                text: "claude could not resume the chat".into(),
                code: Some(h7_backend_contract::codes::SESSION_NOT_FOUND.into()),
                ..Default::default()
            };
            log.push(stored::NOTICE, notice.encode_to_vec());
        }
        log.push(
            stored::TURN_STARTED,
            t::TurnStartedEvent::default().encode_to_vec(),
        );
        let ended = t::TurnEndedEvent {
            status: t::TurnStatus::Completed as i32,
            ..Default::default()
        };
        log.push(stored::TURN_ENDED, ended.encode_to_vec());
        assert_eq!(log.state.seed_due.is_some(), lost, "lost = {lost}");
    }
}

#[test]
fn another_account_is_another_native_session() {
    let mut log = Log::new();
    let work = Route {
        backend: "claude".into(),
        model: Some("opus".into()),
        account: Some("work".into()),
    };
    assert_eq!(work.key(), "claude:work");
    assert_eq!(native_key("claude", Some("")), "claude");
    // The entry says model, but the session is another one.
    log.changed(&work, t::RouteChange::Model, None);
    assert!(log.state.seed_due.is_some());
    // A session_started that names a backend and no account is the
    // default login's.
    log.started("claude-2", Some("claude"));
    assert_eq!(log.state.native["claude"].session_id, "claude-2");
    assert_eq!(log.state.session_id(), None);
    let e = t::SessionStartedEvent {
        session_id: "work-2".into(),
        backend: Some("claude".into()),
        account: Some("work".into()),
        ..Default::default()
    };
    log.push(stored::SESSION_STARTED, e.encode_to_vec());
    assert_eq!(log.state.session_id(), Some("work-2"));
}

#[test]
fn a_model_change_keeps_the_native_session() {
    let mut log = Log::new();
    let sonnet = route("claude", "sonnet");
    log.changed(&sonnet, t::RouteChange::Model, None);
    let s = &log.state;
    assert_eq!(s.route(), Some(&sonnet));
    assert_eq!(s.seed_due, None);
    assert_eq!(s.model.as_deref(), Some("sonnet"));
    // The mode goes on; the effort is the change's.
    assert_eq!(
        (s.mode.as_deref(), s.effort.as_deref()),
        (Some("default"), Some("high"))
    );
    assert_eq!(s.session_id(), Some("claude-1"));
    assert_eq!(s.native["claude"].synced_to, 3);
}

#[test]
fn a_model_change_to_the_default_model_drops_the_created_model() {
    let mut log = Log::new();
    let default = Route::new("claude", None);
    log.changed(&default, t::RouteChange::Model, None);
    let s = &log.state;
    assert_eq!(s.route(), Some(&default));
    assert_eq!(s.model, None);
    // A start that falls back to the created model gets no old one.
    assert_eq!(s.created.as_ref().unwrap().model, None);
    assert_eq!(s.session_id(), Some("claude-1"));
}

#[test]
fn a_model_change_the_backend_reports_moves_the_route() {
    let mut log = Log::new();
    let e = t::ModelChangedEvent {
        asked: None,
        model: "haiku".into(),
    };
    log.push(stored::MODEL_CHANGED, e.encode_to_vec());
    assert_eq!(log.state.route(), Some(&route("claude", "haiku")));
    assert_eq!(log.state.origin_at(2), Some(&route("claude", "opus")));
    assert_eq!(log.state.origin_at(3), Some(&route("claude", "haiku")));
    // The same model again changes nothing.
    log.push(stored::MODEL_CHANGED, e.encode_to_vec());
    let applied: Vec<u64> = log.state.routes.all().iter().map(|r| r.seq).collect();
    assert_eq!(applied, [1, 3]);
}

#[test]
fn route_requested_sets_and_clears_the_pending_route() {
    let mut log = Log::new();
    let codex = route("codex", "gpt-5");
    log.requested(&codex);
    assert_eq!(
        log.state.pending_route,
        Some(Pending {
            route: codex.clone(),
            mode: Some("plan".into()),
            effort: None,
            by: Some("person".into()),
        })
    );
    // Still on Claude.
    assert_eq!(log.state.route(), Some(&route("claude", "opus")));
    // Asking for the applied route clears it.
    log.requested(&route("claude", "opus"));
    assert_eq!(log.state.pending_route, None);
    // So does the change it waited for.
    log.requested(&codex);
    log.changed(&codex, t::RouteChange::Session, None);
    assert_eq!(log.state.pending_route, None);
}

#[test]
fn a_snapshot_with_native_sessions_round_trips() {
    let log = recorded("swap_and_back");
    let s = fold(&log, 18);
    assert!(!s.native.is_empty() && s.seed_due.is_some());
    let bytes = s.encode(&me()).unwrap();
    let back = ThreadState::decode(&me(), &bytes, s.head_seq, s.head_hash).unwrap();
    assert_eq!(back, s);
}

// The Thread node: `backend`, `model`, `mode` and `effort` mirror the
// applied route and settings, never a pending one (routes spec 6.5).

struct Empty;

impl TreeRead for Empty {
    fn get(&self, _addr: &Address, _prop: &str) -> Option<&Value> {
        None
    }
    fn exists(&self, _addr: &Address) -> bool {
        false
    }
}

/// Derives `entries` in one transaction and returns the final value of
/// each Thread prop.
fn props(entries: Vec<(&str, Vec<u8>)>) -> BTreeMap<String, Value> {
    let d = ThreadDeriver::new(Arc::new(SchemaFacts));
    let me = me();
    let mut tx = Tx::new(&Empty);
    for (i, (kind, payload)) in entries.into_iter().enumerate() {
        let e = LogEntry {
            seq: u64::try_from(i).unwrap() + 1,
            prev_hash: Hash([0; 32]),
            time_ms: 77,
            cause: None,
            actor: me.clone(),
            kind: kind.into(),
            taint: 0,
            payload: Bytes::from(payload),
        };
        d.derive(&me, &e, &mut tx).unwrap();
    }
    let mut out = BTreeMap::new();
    for op in tx.ops() {
        if let Op::Set { addr, prop, value } = op
            && *addr == me
        {
            out.insert(prop.clone(), value.clone());
        }
    }
    out
}

fn route_prop(r: &Route) -> Value {
    Value::Bytes(r.to_pb().encode_to_vec().into())
}

fn created_payload() -> Vec<u8> {
    t::CreatedEvent {
        kind: Some("thread".into()),
        title: Some("fix".into()),
        backend: "claude".into(),
        model: Some("opus".into()),
        mode: Some("default".into()),
        cwd: "/w".into(),
        ..Default::default()
    }
    .encode_to_vec()
}

fn requested_payload(to: &Route) -> Vec<u8> {
    t::RouteRequestedEvent {
        route: Some(to.to_pb()),
        by: "person".into(),
        mode: Some("plan".into()),
        effort: None,
    }
    .encode_to_vec()
}

#[test]
fn a_pending_route_leaves_the_mirrors_alone() {
    let codex = route("codex", "gpt-5");
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (thread::ROUTE_REQUESTED, requested_payload(&codex)),
    ]);
    assert_eq!(m["route"], route_prop(&route("claude", "opus")));
    assert_eq!(m["pending_route"], route_prop(&codex));
    assert_eq!(m["backend"], Value::from("claude"));
    assert_eq!(m["model"], Value::from("opus"));
    assert_eq!(m["mode"], Value::from("default"));
    // Asking for the applied route clears it.
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (thread::ROUTE_REQUESTED, requested_payload(&codex)),
        (
            thread::ROUTE_REQUESTED,
            requested_payload(&route("claude", "opus")),
        ),
    ]);
    assert_eq!(m["pending_route"], Value::Null);
}

#[test]
fn an_applied_route_moves_the_mirrors() {
    let codex = route("codex", "gpt-5");
    let changed = t::RouteChangedEvent {
        fresh: None,
        route: Some(codex.to_pb()),
        from: Some(route("claude", "opus").to_pb()),
        kind: t::RouteChange::Session as i32,
        by: "person".into(),
        mode: Some("plan".into()),
        effort: Some("high".into()),
    };
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (thread::ROUTE_REQUESTED, requested_payload(&codex)),
        (thread::ROUTE_CHANGED, changed.encode_to_vec()),
    ]);
    assert_eq!(m["route"], route_prop(&codex));
    assert_eq!(m["pending_route"], Value::Null);
    assert_eq!(m["backend"], Value::from("codex"));
    assert_eq!(m["model"], Value::from("gpt-5"));
    assert_eq!(m["mode"], Value::from("plan"));
    assert_eq!(m["effort"], Value::from("high"));
    // A model change with no mode keeps the mode; its effort is unset.
    let sonnet = route("claude", "sonnet");
    let changed = t::RouteChangedEvent {
        fresh: None,
        route: Some(sonnet.to_pb()),
        from: Some(route("claude", "opus").to_pb()),
        kind: t::RouteChange::Model as i32,
        by: "person".into(),
        mode: None,
        effort: None,
    };
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (thread::ROUTE_CHANGED, changed.encode_to_vec()),
    ]);
    assert_eq!(m["model"], Value::from("sonnet"));
    assert_eq!(m["mode"], Value::from("default"));
    assert_eq!(m["effort"], Value::Null);
}

#[test]
fn a_model_change_the_backend_reports_moves_the_route_prop() {
    let reported = t::ModelChangedEvent {
        asked: None,
        model: "haiku".into(),
    };
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (stored::MODEL_CHANGED, reported.encode_to_vec()),
    ]);
    assert_eq!(m["route"], route_prop(&route("claude", "haiku")));
    assert_eq!(m["model"], Value::from("haiku"));
}

#[test]
fn a_reported_session_model_leaves_the_route_model() {
    let started = t::SessionStartedEvent {
        session_id: "claude-1".into(),
        model: "claude-opus-4".into(),
        ..Default::default()
    };
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (stored::SESSION_STARTED, started.encode_to_vec()),
    ]);
    assert_eq!(m["route"], route_prop(&route("claude", "opus")));
    assert_eq!(m["model"], Value::from("opus"));
    assert_eq!(m["session_id"], Value::from("claude-1"));
}

#[test]
fn an_old_swap_sets_the_route_prop() {
    let swapped = pb::thread::BackendSwappedEvent {
        fresh: None,
        backend: "codex".into(),
        from: "claude".into(),
        model: Some("gpt-5".into()),
        mode: None,
    };
    let m = props(vec![
        (thread::CREATED, created_payload()),
        (thread::BACKEND_SWAPPED, swapped.encode_to_vec()),
    ]);
    assert_eq!(m["route"], route_prop(&route("codex", "gpt-5")));
    assert_eq!(m["backend"], Value::from("codex"));
}

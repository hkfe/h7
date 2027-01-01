#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_backend_contract::{AgentId, BackendEvent, EventBody, Limits, SubagentKind};
use h7_backend_runtime::mirror::{AgentEntry, Mirror, MirrorState};
use h7_backend_runtime::warm::{WARM_LIMIT, WARM_VERSION, WarmError, WarmState};
use h7_backend_runtime::{NoTaint, RunEnd, SecretEnv, SessionStart, Stopped, codes};
use serde_json::json;

fn start() -> SessionStart {
    let mut s = SessionStart::new("claude", "/w");
    s.model = Some("sonnet".into());
    s.mode = Some("default".into());
    s.secrets.push(SecretEnv {
        env: "ANTHROPIC_API_KEY".into(),
        secret: "CLAUDE_KEY".into(),
    });
    s
}

fn end() -> RunEnd {
    RunEnd {
        stopped: Stopped::Ended,
        session_id: Some("s-9".into()),
        model: Some("opus".into()),
        mode: Some("plan".into()),
        limits: Some(Limits {
            session: Some(0.25),
            ..Limits::default()
        }),
        engine_state: Some(json!({"messages": []})),
    }
}

#[test]
fn a_warm_state_resumes_the_reported_session_with_the_latest_model_and_mode() {
    let warm = WarmState::new(start(), end(), MirrorState::default(), 1_700_000_000_000);
    let resume = warm.resume_start();
    assert_eq!(resume.resume.as_deref(), Some("s-9"));
    assert_eq!(resume.model.as_deref(), Some("opus"));
    assert_eq!(resume.mode.as_deref(), Some("plan"));
    assert!(!resume.fork);
    assert_eq!(
        resume.secrets,
        start().secrets,
        "secret names carry over; values never were here"
    );
    let fork = warm.fork_start();
    assert!(fork.fork);
    assert_eq!(fork.resume.as_deref(), Some("s-9"));
}

#[test]
fn a_session_that_never_reported_an_id_starts_fresh() {
    let warm = WarmState::new(start(), RunEnd::default(), MirrorState::default(), 0);
    let resume = warm.resume_start();
    assert_eq!(resume.resume, None);
    assert_eq!(
        resume.model.as_deref(),
        Some("sonnet"),
        "the start's model when none was reported"
    );
}

#[test]
fn encoding_round_trips_with_a_version_byte() {
    let mut mirror = Mirror::new(
        "h7://you/laptop/thread/1".parse().unwrap(),
        Arc::new(NoTaint),
    );
    mirror.route(BackendEvent::main(EventBody::SubagentSpawned {
        id: AgentId::new("toolu_1"),
        kind: SubagentKind::Task,
        description: "d".into(),
        subagent_type: None,
        background: true,
        implicit: false,
    }));
    let warm = WarmState::new(start(), end(), mirror.state(), 42);
    let bytes = warm.encode().unwrap();
    assert_eq!(bytes[0], WARM_VERSION);
    assert_eq!(WarmState::decode(&bytes).unwrap(), warm);
}

#[test]
fn bad_bytes_are_typed_errors() {
    assert!(matches!(WarmState::decode(&[]), Err(WarmError::Empty)));
    assert!(matches!(
        WarmState::decode(&[9, b'{', b'}']),
        Err(WarmError::Version(9))
    ));
    let err = WarmState::decode(&[WARM_VERSION, b'{']).err().unwrap();
    assert!(matches!(err, WarmError::Json(_)));
    assert_eq!(err.code(), codes::RECORD_FAILED);
}

#[test]
fn a_thousand_agents_stay_under_the_warm_limit_and_a_huge_conversation_is_refused() {
    let mut mirror = Mirror::new(
        "h7://you/laptop/thread/1".parse().unwrap(),
        Arc::new(NoTaint),
    );
    for n in 0..1000 {
        mirror.route(BackendEvent::main(EventBody::SubagentSpawned {
            id: AgentId::new(format!("toolu_{n:024}")),
            kind: SubagentKind::Task,
            description: String::new(),
            subagent_type: None,
            background: false,
            implicit: false,
        }));
    }
    let warm = WarmState::new(start(), end(), mirror.state(), 0);
    let bytes = warm.encode().unwrap();
    assert!(bytes.len() < WARM_LIMIT, "{} bytes", bytes.len());
    let mut huge = end();
    huge.engine_state = Some(json!({"text": "x".repeat(WARM_LIMIT)}));
    let err = WarmState::new(start(), huge, MirrorState::default(), 0)
        .encode()
        .err()
        .unwrap();
    assert!(matches!(err, WarmError::TooLarge { bytes } if bytes > WARM_LIMIT));
}

#[test]
fn a_state_too_large_still_cools_by_dropping_what_a_resume_can_do_without() {
    let mut huge = end();
    huge.engine_state = Some(json!({"text": "x".repeat(WARM_LIMIT)}));
    let warm = WarmState::new(start(), huge, MirrorState::default(), 0);
    let (bytes, dropped) = warm.encode_fitting().unwrap();
    assert!(dropped);
    assert!(bytes.len() <= WARM_LIMIT);
    let back = WarmState::decode(&bytes).unwrap();
    assert_eq!(back.engine_state, None);
    assert_eq!(
        back.session_id.as_deref(),
        Some("s-9"),
        "what a resume needs stays"
    );
    let (_, untouched) = WarmState::new(start(), end(), MirrorState::default(), 0)
        .encode_fitting()
        .unwrap();
    assert!(!untouched);
}

#[test]
fn a_fork_with_no_reported_session_is_a_fresh_start() {
    let warm = WarmState::new(start(), RunEnd::default(), MirrorState::default(), 0);
    let fork = warm.fork_start();
    assert_eq!(fork.resume, None);
    assert!(!fork.fork, "nothing to fork from");
}

#[test]
fn a_state_still_too_large_drops_closed_agents_and_keeps_open_ones() {
    let root: h7_kernel::Address = "h7://you/laptop/thread/1".parse().unwrap();
    let agent = |n: usize, open: bool| {
        (
            AgentId::new(format!("toolu_{n}")),
            AgentEntry {
                address: root.clone(),
                parent: root.clone(),
                open,
                opaque: false,
            },
        )
    };
    let mirror = MirrorState {
        agents: (0..10).map(|n| agent(n, n % 2 == 0)).collect(),
    };
    let mut big = start();
    big.args.push("x".repeat(WARM_LIMIT));
    let warm = WarmState::new(big, end(), mirror, 0);
    let (bytes, dropped) = warm.encode_fitting().unwrap();
    assert!(dropped);
    assert!(
        bytes.len() > WARM_LIMIT,
        "open agents and the start stay even over the limit"
    );
    let back = WarmState::decode(&bytes).unwrap();
    assert_eq!(back.engine_state, None);
    assert_eq!(back.mirror.agents.len(), 5);
    assert!(back.mirror.agents.iter().all(|(_, a)| a.open));
    assert_eq!(back.start.args, warm.start.args);
}

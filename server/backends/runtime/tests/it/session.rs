#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_backend_contract::{BackendEvent, EventBody, Limits, TurnStatus, Usage};
use h7_backend_runtime::{
    DriverError, EngineError, LaunchSpec, NoTaint, Observed, SecretEnv, SessionStart, TaintPolicy,
    codes, taint,
};

fn started(session: &str, model: &str, mode: &str) -> EventBody {
    EventBody::Started {
        session_id: session.into(),
        model: model.into(),
        cwd: "/w".into(),
        mode: mode.into(),
        tools: vec![],
        mcp_servers: vec![],
        slash_commands: vec![],
    }
}

fn ended() -> EventBody {
    EventBody::TurnEnded {
        status: TurnStatus::Completed,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    }
}

#[test]
fn a_session_start_round_trips_and_defaults_what_it_leaves_out() {
    let mut start = SessionStart::new("claude", "/work");
    start.model = Some("opus".into());
    start.secrets.push(SecretEnv {
        env: "ANTHROPIC_API_KEY".into(),
        secret: "CLAUDE_KEY".into(),
    });
    let text = serde_json::to_string(&start).unwrap();
    assert!(
        text.contains("\"env\":\"ANTHROPIC_API_KEY\"")
            && text.contains("\"secret\":\"CLAUDE_KEY\""),
        "a start names its secrets: {text}"
    );
    let back: SessionStart = serde_json::from_str(&text).unwrap();
    assert_eq!(back, start);
    let minimal: SessionStart = serde_json::from_str(r#"{"backend":"codex","cwd":"/w"}"#).unwrap();
    assert_eq!(minimal, SessionStart::new("codex", "/w"));
    assert!(!minimal.fork && minimal.resume.is_none() && minimal.env.is_empty());
}

#[test]
fn observed_follows_the_main_agent_only() {
    let mut start = SessionStart::new("claude", "/w");
    start.model = Some("sonnet".into());
    let mut seen = Observed::new(&start);
    assert_eq!(seen.model.as_deref(), Some("sonnet"));
    seen.observe(&BackendEvent::main(started("s-1", "opus", "default")));
    seen.observe(&BackendEvent::main(EventBody::TurnStarted));
    assert!(seen.turn_open);
    // A subagent's events never change the session's facts.
    seen.observe(&BackendEvent::sub(
        h7_backend_contract::AgentId::new("toolu_1"),
        EventBody::ModelChanged {
            model: "haiku".into(),
        },
    ));
    seen.observe(&BackendEvent::main(EventBody::ModeChanged {
        mode: "plan".into(),
    }));
    let limits = Limits {
        session: Some(0.5),
        weekly: None,
        resets_at_ms: None,
        limited: false,
        paid_extra: true,
    };
    seen.observe(&BackendEvent::main(EventBody::Limits(limits.clone())));
    seen.observe(&BackendEvent::main(ended()));
    assert!(!seen.turn_open);
    let end = seen.run_end(Some(serde_json::json!({"k": 1})));
    assert_eq!(end.session_id.as_deref(), Some("s-1"));
    assert_eq!(end.model.as_deref(), Some("opus"));
    assert_eq!(end.mode.as_deref(), Some("plan"));
    assert_eq!(end.limits, Some(limits));
    assert_eq!(end.engine_state, Some(serde_json::json!({"k": 1})));
}

#[test]
fn a_resumed_session_keeps_its_id_until_started_but_a_fork_does_not() {
    let mut start = SessionStart::new("drv", "/w");
    start.resume = Some("parent".into());
    assert_eq!(Observed::new(&start).session_id.as_deref(), Some("parent"));
    start.fork = true;
    let mut seen = Observed::new(&start);
    assert_eq!(
        seen.session_id, None,
        "a fork must not inherit the parent's id"
    );
    assert_eq!(seen.run_end(None).session_id, None);
    seen.observe(&BackendEvent::main(started("child", "", "")));
    assert_eq!(seen.run_end(None).session_id.as_deref(), Some("child"));
}

#[test]
fn an_empty_model_in_started_keeps_the_known_one() {
    let mut start = SessionStart::new("acp", "/w");
    start.model = Some("m".into());
    let mut seen = Observed::new(&start);
    seen.observe(&BackendEvent::main(started("s", "", "")));
    assert_eq!(seen.model.as_deref(), Some("m"));
    assert_eq!(seen.mode, None);
}

#[test]
fn codes_are_unique_and_named_like_h7_codes() {
    let set: BTreeSet<&str> = codes::ALL.iter().copied().collect();
    assert_eq!(set.len(), codes::ALL.len());
    for code in codes::ALL {
        assert!(code.starts_with("h7/backend_"), "{code}");
    }
}

#[test]
fn every_code_is_registered_with_a_next_step() {
    let registry = h7_errors::Registry::builtin();
    for code in codes::ALL {
        let spec = registry
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not in h7_errors::BUILTIN"));
        assert!(!spec.title.is_empty() && !spec.next.is_empty(), "{code}");
    }
}

#[test]
fn errors_are_coded() {
    assert_eq!(DriverError::Unsupported("x").code(), codes::INPUT_REFUSED);
    assert_eq!(EngineError::Gone.code(), codes::INPUT_REFUSED);
    assert_eq!(
        EngineError::from(DriverError::NoRequest("r".into())).code(),
        codes::INPUT_REFUSED
    );
    assert_eq!(EngineError::Unrecorded.code(), codes::RECORD_FAILED);
}

#[test]
fn no_taint_is_clean() {
    assert_eq!(NoTaint.tool_result("WebFetch"), taint::CLEAN);
}

#[test]
fn a_launch_spec_takes_cwd_env_and_secret_names_from_the_start() {
    let mut start = SessionStart::new("claude", "/work");
    start.env.insert("A".into(), Some("1".into()));
    start.env.insert("B".into(), None);
    start.secrets.push(SecretEnv {
        env: "K".into(),
        secret: "S".into(),
    });
    let spec = LaunchSpec::from_start("claude".into(), vec!["-p".into()], &start);
    assert_eq!(spec.cwd, std::path::PathBuf::from("/work"));
    assert_eq!(spec.args, ["-p"]);
    assert_eq!(spec.env, start.env);
    assert_eq!(spec.secrets, start.secrets);
    assert_eq!(LaunchSpec::new("x", "/w").args.len(), 0);
    assert_eq!(spec.hint, None);
    assert_eq!(
        spec.with_hint(Some("npm i -g x".into())).hint.as_deref(),
        Some("npm i -g x")
    );
}

// Vault secrets go into the process last: one for a variable the account
// owns would put another login, or another folder, back.
#[test]
fn a_start_on_an_account_takes_no_secret_that_picks_a_login() {
    let manifest = h7_backend_contract::BackendManifest::parse(
        r#"
[backend]
id = "agent"
name = "Agent"
kind = "cli"
protocol = "agent-json"
[install]
program = "agent"
[accounts]
folder_env = "AGENT_HOME"
login = ["login"]
logout = ["logout"]
status = ["status"]
login_files = ["auth.json"]
clear_env = ["VENDOR_*"]
"#,
    )
    .unwrap();
    let secret = |env: &str| SecretEnv {
        env: env.into(),
        secret: "S".into(),
    };
    let mut start = SessionStart::new("agent.k7fm2q9x", "/work");
    start.resume = Some("s1".into());
    start.env.insert("VENDOR_MODEL".into(), Some("m".into()));
    start.secrets = ["VENDOR_KEY", "AGENT_HOME", "DB_PASSWORD"]
        .map(secret)
        .into();
    let folder = std::env::temp_dir().join("agent.k7fm2q9x");
    let (on, left_out) = start
        .on_account(&manifest, &folder, ["VENDOR_KEY", "PATH"])
        .unwrap();
    assert_eq!(on.secrets, [secret("DB_PASSWORD")]);
    assert_eq!(left_out, ["AGENT_HOME", "VENDOR_KEY", "VENDOR_MODEL"]);
    assert_eq!(
        on.env,
        [
            ("AGENT_HOME".to_owned(), folder.to_str().map(str::to_owned)),
            ("VENDOR_KEY".to_owned(), None),
        ]
        .into()
    );
    // The rest of the start is the same.
    start.env = on.env.clone();
    start.secrets = on.secrets.clone();
    assert_eq!(on, start);
}

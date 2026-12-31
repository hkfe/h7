//! 0.5's built-in ACP agents, gemini and opencode, as presets: their ids,
//! their programs, and the arguments that start ACP mode. Nothing here
//! starts an agent.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use h7_backend_acp::{AcpBackend, gemini_flag};
use h7_backend_contract::Backend;
use h7_backend_runtime::{CliBackend, SessionStart};

/// The value of a future that needs no wake-up (its first poll ends it).
fn now<T>(f: impl Future<Output = T>) -> T {
    let mut cx = Context::from_waker(Waker::noop());
    match pin!(f).as_mut().poll(&mut cx) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the future waited"),
    }
}

fn prepared(backend: &AcpBackend, start: SessionStart) -> SessionStart {
    now(CliBackend::prepare(backend, start))
}

#[test]
fn the_presets_keep_their_05_ids_and_name_their_programs() {
    for (backend, id, name, program) in [
        (
            AcpBackend::gemini().unwrap(),
            "gemini",
            "Gemini CLI",
            "gemini",
        ),
        (
            AcpBackend::opencode().unwrap(),
            "opencode",
            "OpenCode",
            "opencode",
        ),
    ] {
        let m = backend.manifest();
        assert_eq!(
            (backend.id(), m.backend.name.as_str()),
            (id, name),
            "a user's backend from 0.5 keeps its id"
        );
        assert_eq!(m.backend.protocol, "acp");
        let install = m.install.as_ref().unwrap();
        assert_eq!(install.program, program);
        assert!(install.hint.starts_with("Install "), "{}", install.hint);
        assert!(
            m.settings.is_empty(),
            "a preset needs no setting before it can be picked"
        );
    }
}

#[test]
fn opencode_starts_with_acp_and_its_installed_program() {
    let backend = AcpBackend::opencode().unwrap();
    let start = prepared(&backend, SessionStart::new("opencode", "/w"));
    assert_eq!(start.args, ["acp"]);
    let spec = backend.driver(&start).unwrap().launch().unwrap();
    assert_eq!(spec.program, PathBuf::from("opencode"));
    assert_eq!(spec.args, ["acp"]);
    assert!(spec.hint.unwrap().contains("@opencode/cli"));
}

#[test]
fn a_start_that_names_its_own_arguments_keeps_them() {
    let backend = AcpBackend::opencode().unwrap();
    let mut start = SessionStart::new("opencode", "/w");
    start.program = Some("/opt/opencode-dev".into());
    start.args = vec!["acp".into(), "--print-logs".into()];
    let kept = prepared(&backend, start.clone());
    assert_eq!(kept, start);
    let spec = backend.driver(&kept).unwrap().launch().unwrap();
    assert_eq!(spec.program, PathBuf::from("/opt/opencode-dev"));
}

#[test]
fn the_generic_agent_is_left_as_it_came() {
    let backend = AcpBackend::new().unwrap();
    let start = SessionStart::new("acp", "/w");
    assert_eq!(prepared(&backend, start.clone()), start);
    assert!(
        backend.driver(&start).is_err(),
        "it still needs its command"
    );
}

#[test]
fn gemini_uses_acp_when_its_help_cannot_be_read() {
    let backend = AcpBackend::gemini().unwrap();
    let mut start = SessionStart::new("gemini", "/w");
    start.program = Some("/nonexistent/h7-test/gemini".into());
    let start = prepared(&backend, start);
    assert_eq!(start.args, ["--acp"]);
    let spec = backend.driver(&start).unwrap().launch().unwrap();
    assert_eq!(spec.program, PathBuf::from("/nonexistent/h7-test/gemini"));
}

#[test]
fn gemini_falls_back_to_the_experimental_flag_only_where_help_lists_only_it() {
    assert_eq!(
        gemini_flag("  --acp  Starts the agent in ACP mode"),
        "--acp"
    );
    assert_eq!(
        gemini_flag("  --experimental-acp  Starts the agent in ACP mode"),
        "--experimental-acp"
    );
    assert_eq!(
        gemini_flag("--acp, --experimental-acp  ACP mode"),
        "--acp",
        "both listed: the current one"
    );
    assert_eq!(gemini_flag(""), "--acp");
}

/// Every ACP agent has a `[seed]` table, so each takes a thread over in
/// place (routes spec 12, T3), with ACP's reserve.
#[test]
fn every_acp_agent_takes_a_thread_over() {
    for backend in [
        AcpBackend::new().unwrap(),
        AcpBackend::gemini().unwrap(),
        AcpBackend::opencode().unwrap(),
    ] {
        let manifest = backend.manifest();
        let seed = manifest.seed.as_ref().unwrap();
        assert_eq!(seed.reserve_tokens, 12_000, "{}", manifest.backend.id);
        assert!(manifest.takes_over(), "{}", manifest.backend.id);
    }
}

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_identity::Level;
use h7_services_api::pb::exec as x;
use h7_services_api::registry;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted, check_requires};
use h7_svc_exec::{Exec, find_program};
use prost::Message;

fn run_req(program: &str, args: &[&str]) -> x::RunRequest {
    x::RunRequest {
        program: program.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        stdin: None,
        timeout_ms: None,
        env: BTreeMap::new(),
    }
}

async fn run(ctx: &CallCtx, req: x::RunRequest) -> Result<x::RunReply, String> {
    unary(Exec::default().dispatch(ctx, "run", &req.encode_to_vec()))
        .await
        .map(|b| x::RunReply::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

async fn has(ctx: &CallCtx, program: &str) -> bool {
    let req = x::HasRequest {
        program: program.into(),
    }
    .encode_to_vec();
    x::HasReply::decode(
        unary(Exec::default().dispatch(ctx, "has", &req))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap()
    .found
}

#[tokio::test]
async fn runs_an_allowed_program_in_the_workspace() {
    assert!(
        find_program("cargo").is_some(),
        "cargo is on PATH on the ci runners"
    );
    let env = TestEnv::new();
    let ctx = env.i1(&["exec:run", "exec:cargo"]);
    let r = run(&ctx, run_req("cargo", &["--version"])).await.unwrap();
    assert_eq!(r.code, Some(0));
    assert!(String::from_utf8_lossy(&r.stdout).starts_with("cargo "));
    assert!(!r.truncated);
}

#[tokio::test]
async fn only_named_bare_programs_run() {
    let env = TestEnv::new();
    let ctx = env.i1(&["exec:run", "exec:cargo", "exec:h7-no-such-program"]);
    assert_eq!(
        run(&ctx, run_req("git", &[])).await.unwrap_err(),
        "h7/exec_not_allowed"
    );
    assert_eq!(
        run(&ctx, run_req("../cargo", &[])).await.unwrap_err(),
        "h7/exec_not_allowed"
    );
    assert_eq!(
        run(&ctx, run_req("h7-no-such-program", &[]))
            .await
            .unwrap_err(),
        "h7/exec_not_found"
    );
    let mut outside = run_req("cargo", &["--version"]);
    outside.cwd = Some("..".into());
    assert_eq!(
        run(&ctx, outside).await.unwrap_err(),
        "h7/path_outside_workspace"
    );
    for name in [
        "LD_PRELOAD",
        "PATH",
        "dyld_insert_libraries",
        "GIT_SSH_COMMAND",
    ] {
        let mut loader = run_req("cargo", &["--version"]);
        loader.env.insert(name.into(), "x".into());
        assert_eq!(
            run(&ctx, loader).await.unwrap_err(),
            "h7/bad_argument",
            "{name}"
        );
    }
    // exec:<program> without exec:run is not enough.
    let only = env.i1(&["exec:cargo"]);
    assert_eq!(
        run(&only, run_req("cargo", &["--version"]))
            .await
            .unwrap_err(),
        "h7/exec_not_allowed"
    );
}

#[tokio::test]
async fn has_tells_whether_a_program_can_run() {
    let env = TestEnv::new();
    let ctx = env.i1(&["exec:run", "exec:cargo"]);
    assert!(has(&ctx, "cargo").await);
    assert!(!has(&ctx, "git").await);
}

#[test]
fn run_and_has_are_i0_only() {
    let env = TestEnv::new();
    for method in ["run", "has"] {
        let req = &registry::method("exec", method).unwrap().requires;
        let i1 = env.limits(Level::I1, &["exec:run", "exec:cargo"], false);
        assert_eq!(
            check_requires(req, &i1, Level::I1).unwrap_err().code,
            "h7/denied",
            "{method}"
        );
        let i0 = env.limits(Level::I0, &["exec:run", "exec:cargo"], false);
        assert!(check_requires(req, &i0, Level::I0).is_ok(), "{method}");
    }
}

#[tokio::test]
async fn names_that_are_not_bare_never_run() {
    let env = TestEnv::new();
    let bad = ["gh;rm", "-x", ".x", "a b"];
    let mut tools = vec!["exec:run".to_owned()];
    tools.extend(bad.iter().map(|b| format!("exec:{b}")));
    let tools: Vec<&str> = tools.iter().map(String::as_str).collect();
    let ctx = env.i1(&tools);
    for name in bad {
        assert_eq!(
            run(&ctx, run_req(name, &[])).await.unwrap_err(),
            "h7/exec_not_allowed",
            "{name}"
        );
        assert!(!has(&ctx, name).await, "{name}");
    }
}

#[tokio::test]
async fn bad_variables_and_limits_are_bad_arguments() {
    let env = TestEnv::new();
    let ctx = env.i1(&["exec:run", "exec:cargo"]);
    for (name, value) in [("", "x"), ("A=B", "x"), ("A", "x\0y")] {
        let mut req = run_req("cargo", &["--version"]);
        req.env.insert(name.into(), value.into());
        assert_eq!(
            run(&ctx, req).await.unwrap_err(),
            "h7/bad_argument",
            "{name:?}"
        );
    }
    let mut zero = run_req("cargo", &["--version"]);
    zero.timeout_ms = Some(0);
    assert_eq!(run(&ctx, zero).await.unwrap_err(), "h7/bad_argument");
}

#[tokio::test]
async fn cwd_must_be_a_folder_in_the_workspace() {
    let env = TestEnv::new();
    let ctx = env.i1(&["exec:run", "exec:cargo"]);
    std::fs::write(env.root().join("file"), "x").unwrap();
    std::fs::create_dir_all(env.root().join("sub")).unwrap();
    for dir in ["nowhere", "file"] {
        let mut req = run_req("cargo", &["--version"]);
        req.cwd = Some(dir.into());
        assert_eq!(
            run(&ctx, req).await.unwrap_err(),
            "h7/bad_argument",
            "{dir}"
        );
    }
    let mut sub = run_req("cargo", &["--version"]);
    sub.cwd = Some("sub".into());
    assert_eq!(run(&ctx, sub).await.unwrap().code, Some(0));
}

#[cfg(unix)]
mod unix {
    use std::time::{Duration, Instant};

    use super::*;

    #[tokio::test]
    async fn a_run_past_its_limit_is_stopped() {
        let env = TestEnv::new();
        let ctx = env.i1(&["exec:run", "exec:sh"]);
        let mut req = run_req("sh", &["-c", "sleep 30"]);
        req.timeout_ms = Some(300);
        let started = Instant::now();
        assert_eq!(run(&ctx, req).await.unwrap_err(), "h7/exec_timed_out");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_process_left_behind_does_not_hold_the_run() {
        let env = TestEnv::new();
        let ctx = env.i1(&["exec:run", "exec:sh"]);
        let started = Instant::now();
        let r = run(&ctx, run_req("sh", &["-c", "sleep 30 & echo done"]))
            .await
            .unwrap();
        assert_eq!(r.code, Some(0));
        assert_eq!(r.stdout, b"done\n");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn the_child_sees_only_the_kept_variables() {
        let env = TestEnv::new();
        let ctx = env.i1(&["exec:run", "exec:env"]);
        let mut req = run_req("env", &[]);
        req.env.insert("H7_PROBE".into(), "1".into());
        let out = String::from_utf8(run(&ctx, req).await.unwrap().stdout).unwrap();
        assert!(out.lines().any(|l| l == "H7_PROBE=1"), "{out}");
        assert!(out.lines().any(|l| l == "GIT_TERMINAL_PROMPT=0"), "{out}");
        assert!(!out.contains("CARGO_PKG_NAME="), "{out}");
    }
}

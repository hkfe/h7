#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Hook points (plugin API v3 8.3, 8.4): the manifest's `[hooks]`, the
//! scope it grants, `plugin check` on `Hooks:On`, and the host's registry
//! of who holds each point.

use crate::support;

use std::path::{Path, PathBuf};

use h7_errors::{Coded, codes};
use h7_kernel::budget::RestartPolicy;
use h7_kernel::{Body, Envelope, Kind, Letter};
use h7_plugins_host::catalog::{self, UseError};
use h7_plugins_host::hooks::{Holder, Ran, Tier};
use h7_plugins_host::manifest::{Manifest, Service, check_dir, parse};
use h7_plugins_runtime::hooks::Outcome;
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::pb::plugin::CommandRequest;
use h7_services_api::pb::thread as pb;
use h7_services_api::registry::GRANTS;
use prost::Message;
use support::{addr, start, start_host, until};

const GUARD: &str = "guard";
const CHECK: &str = "tool.check";

fn manifest(rest: &str) -> Result<Manifest, String> {
    let toml =
        format!("schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{rest}");
    parse(&toml, "plugin.toml").map_err(|problems| {
        (problems.iter())
            .map(|p| p.message.clone())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

const DECLARED: &str = "[hooks.tool_check]\nwhy = \"Stops git push while tests fail.\"\n";

#[test]
fn a_declaration_reads_why_priority_and_fail() {
    let m = manifest(&format!("{DECLARED}priority = -20\nfail = \"deny\"\n")).unwrap();
    let d = &m.hooks["tool_check"];
    assert_eq!(d.why, "Stops git push while tests fail.");
    assert_eq!((d.priority, d.fail.as_deref()), (-20, Some("deny")));
    let m = manifest(DECLARED).unwrap();
    assert_eq!(
        (
            m.hooks["tool_check"].priority,
            m.hooks["tool_check"].fail.as_deref()
        ),
        (0, None)
    );
}

#[test]
fn the_declaration_alone_grants_the_scope_and_loads_the_plugin_at_start() {
    let m = manifest(DECLARED).unwrap();
    let uses = catalog::uses(&m, GRANTS).unwrap();
    assert!(uses.tools.contains("hooks:check"), "{:?}", uses.tools);
    assert_eq!(uses.forced, Some(("hooks", "check")));
    assert!(uses.names.is_empty(), "{:?}", uses.names);
    assert_eq!(
        catalog::why_of(&m, "hooks:check").as_deref(),
        Some("Stops git push while tests fail.")
    );
}

#[test]
fn check_refuses_an_unknown_point_a_bad_fail_a_bad_priority_and_no_why() {
    let err = manifest("[hooks.tool_chek]\nwhy = \"x\"\n").unwrap_err();
    assert!(err.contains("did you mean tool_check"), "{err}");
    let err = manifest(&format!("{DECLARED}fail = \"pass\"\n")).unwrap_err();
    assert!(
        err.contains("tool.check takes fail = \"ask\" or \"deny\""),
        "{err}"
    );
    let err = manifest(&format!("{DECLARED}priority = 101\n")).unwrap_err();
    assert!(err.contains("priority is from -100 to 100"), "{err}");
    let err = manifest("[hooks.tool_check]\npriority = 1\n").unwrap_err();
    assert!(err.contains("needs why"), "{err}");
    let err = manifest("[hooks.tool_check]\nwhy = \"\"\n").unwrap_err();
    assert!(err.contains("why is empty: say why"), "{err}");
    assert!(!err.contains("leave it out"), "{err}");
    let err = manifest(&format!("{DECLARED}stop = true\n")).unwrap_err();
    assert!(err.contains("stop"), "{err}");
    // Plugin API 2 has no hook points.
    let toml =
        format!("schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{DECLARED}");
    assert!(parse(&toml, "plugin.toml").is_err());
}

#[test]
fn a_hooks_service_entry_is_refused_at_check_and_at_start() {
    let err = manifest("[services]\nhooks = \"^3.0\"\n").unwrap_err();
    assert!(err.contains("[hooks.<point>]"), "{err}");
    // The grant calculator refuses it too, so check and start agree.
    let mut m = manifest(DECLARED).unwrap();
    let svc = Service {
        req: semver::VersionReq::STAR,
        scopes: vec!["check".into()],
        params: Default::default(),
        why: None,
    };
    m.services.insert("hooks".into(), svc);
    let err = catalog::uses(&m, GRANTS).unwrap_err();
    assert_eq!(err, UseError::HooksListed);
    assert_eq!(err.code(), codes::MANIFEST_INVALID);
}

/// A schema-4 plugin folder with `extra` in its manifest and `code` as
/// its `src/init.luau`.
fn plugin(root: &Path, extra: &str, code: &str) -> PathBuf {
    let dir = root.join("demo");
    for sub in ["src", "tests", "assets"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let manifest =
        format!("schema = 4\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{extra}");
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("README.md"), "# demo\n").unwrap();
    std::fs::write(dir.join("CHANGELOG.md"), "## 0.1.0\n").unwrap();
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
    dir
}

/// The hook problems `plugin check` finds: `(code, key or line, message)`.
fn hook_problems(extra: &str, code: &str) -> Vec<(String, String)> {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), extra, code);
    (check_dir(&dir).into_iter())
        .filter(|p| p.message.contains("Hooks:On") || p.message.contains("hook point"))
        .map(|p| (p.code.as_str().to_string(), p.message))
        .collect()
}

#[test]
fn check_matches_hooks_on_and_the_declarations_both_ways() {
    let on = "--!strict\nlocal Hooks = h7:GetService(\"Hooks\")\n\
              Hooks:On(\"tool.check\", function() return \"pass\" end)\n";
    assert_eq!(hook_problems(DECLARED, on), []);
    // A handler with no declaration.
    let found = hook_problems("", on);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "h7/check_binding_undeclared");
    assert!(found[0].1.contains("[hooks.tool_check]"), "{found:?}");
    // A declaration with no handler.
    let found = hook_problems(DECLARED, "--!strict\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "h7/check_handler_missing");
    // A point that does not exist.
    let typo = "--!strict\nlocal Hooks = h7:GetService(\"Hooks\")\n\
                Hooks:On(\"tool.chek\", function() return \"pass\" end)\n";
    let found = hook_problems(DECLARED, typo);
    assert!(
        found
            .iter()
            .any(|(c, m)| c == "h7/check_binding_undeclared" && m.contains("no hook point")),
        "{found:?}"
    );
}

/// A `tool.check` input.
fn tool_check(tool: &str, kind: i32, input: &str) -> Vec<u8> {
    pb::ToolCheck {
        thread: "h7://you/laptop/thread/t1".into(),
        turn: 1,
        kind,
        tool: tool.into(),
        input_json: input.into(),
        backend: "claude".into(),
        ..Default::default()
    }
    .encode_to_vec()
}

const RUN: i32 = 1;
const LOOK: i32 = 2;

fn guard_holder(lost: bool) -> Holder {
    Holder {
        point: CHECK,
        plugin: GUARD.into(),
        tier: Tier::User,
        priority: 5,
        fail: "deny".into(),
        lost,
    }
}

fn spin() -> Letter {
    let req = CommandRequest {
        name: "spin".into(),
        args: String::new(),
        thread: None,
        caller: None,
        request: None,
    };
    let call = Call {
        target: Some(Target::Method("command".into())),
        args: req.encode_to_vec(),
    };
    Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/tui".parse().unwrap(),
        addr(GUARD),
        Body::wire(call.encode_to_vec()),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guard_joins_the_chain_when_it_starts_and_leaves_when_it_stops() {
    let fx = start(&[GUARD]);
    let hooks = fx.shared.hooks.clone();
    assert!(hooks.chain(CHECK).is_empty());
    fx.kernel.ensure(&addr(GUARD)).await.unwrap();
    until("the guard holds tool.check", || {
        (hooks.held(CHECK) == 1).then_some(())
    })
    .await;
    assert_eq!(hooks.chain(CHECK), [guard_holder(false)]);
    assert!(hooks.chain("turn.on_stop").is_empty());
    // Parked (the person stopped it): it leaves the chain at once.
    let parking = hooks.parking(GUARD);
    fx.kernel.park(&addr(GUARD)).await.unwrap();
    drop(parking);
    until("the guard left", || {
        hooks.chain(CHECK).is_empty().then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guard_dropped_without_an_asked_park_stays_in_the_chain_as_lost() {
    let fx = start(&[GUARD]);
    let hooks = fx.shared.hooks.clone();
    fx.kernel.ensure(&addr(GUARD)).await.unwrap();
    until("held", || (hooks.held(CHECK) == 1).then_some(())).await;
    // The kernel drops the behaviour with no stop, as on a panic in
    // `handle` or a store fault, and the host asked for no park.
    fx.kernel.park(&addr(GUARD)).await.unwrap();
    until("the guard is lost", || {
        (hooks.chain(CHECK) == [guard_holder(true)]).then_some(())
    })
    .await;
    let ran = hooks
        .run(GUARD, CHECK, tool_check("Read", LOOK, "{}"))
        .await;
    assert_eq!(ran, Ran::Lost);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_handler_answers_each_verdict_through_the_registry() {
    let fx = start(&[GUARD]);
    let hooks = fx.shared.hooks.clone();
    fx.kernel.ensure(&addr(GUARD)).await.unwrap();
    until("held", || (hooks.held(CHECK) == 1).then_some(())).await;
    let verdict = |v: i32| pb::HookVerdictOut {
        verdict: v,
        ..Default::default()
    };
    let ran = hooks
        .run(
            GUARD,
            CHECK,
            tool_check("Bash", RUN, r#"{"command":"git push"}"#),
        )
        .await;
    assert_eq!(
        ran,
        Ran::Outcome(Outcome::Verdict(pb::HookVerdictOut {
            reason: Some("tests are red".into()),
            ..verdict(3)
        }))
    );
    let ran = hooks
        .run(GUARD, CHECK, tool_check("Read", LOOK, "{}"))
        .await;
    assert_eq!(ran, Ran::Outcome(Outcome::Verdict(verdict(1))));
    let ran = hooks
        .run(GUARD, CHECK, tool_check("careful", LOOK, "{}"))
        .await;
    assert_eq!(
        ran,
        Ran::Outcome(Outcome::Verdict(pb::HookVerdictOut {
            reason: Some("look first".into()),
            offer: Some(pb::OfferChoice {
                suppress: false,
                scopes: vec!["thread".into()],
            }),
            ..verdict(2)
        }))
    );
    match hooks
        .run(GUARD, CHECK, tool_check("boom", LOOK, "{}"))
        .await
    {
        Ran::Outcome(Outcome::Fault { code, .. }) => {
            assert_eq!(code, codes::PLUGIN_HOOK_FAULT);
        }
        other => panic!("{other:?}"),
    }
    // A point the plugin does not hold runs nothing.
    let stop = pb::OnStop::default().encode_to_vec();
    assert_eq!(hooks.run(GUARD, "turn.on_stop", stop).await, Ran::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guard_stopped_by_faults_stays_in_the_chain_as_lost() {
    let fx = start(&[GUARD]);
    let hooks = fx.shared.hooks.clone();
    fx.kernel.ensure(&addr(GUARD)).await.unwrap();
    until("held", || (hooks.held(CHECK) == 1).then_some(())).await;
    // Three overruns stop it.
    for _ in 0..3 {
        fx.kernel.router().send(spin()).unwrap();
    }
    until("plugins.stopped", || {
        fx.store.last(&addr(GUARD), "plugins.stopped")
    })
    .await;
    assert_eq!(hooks.chain(CHECK), [guard_holder(true)]);
    let ran = hooks
        .run(GUARD, CHECK, tool_check("Read", LOOK, "{}"))
        .await;
    assert_eq!(ran, Ran::Lost);
    // The person reloads or removes it: the lost holder goes.
    hooks.forget(GUARD);
    assert!(hooks.chain(CHECK).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_takes_a_lost_guard_back_into_the_chain() {
    let h = start_host(&[GUARD], RestartPolicy::plugin()).await;
    let hooks = h.host.hooks();
    until("held", || (hooks.held(CHECK) == 1).then_some(())).await;
    hooks.lose(GUARD, u64::MAX);
    assert!(hooks.chain(CHECK).iter().all(|h| h.lost));
    h.host.reload(GUARD).await.unwrap();
    until("held again, not lost", || {
        (hooks.chain(CHECK) == [guard_holder(false)]).then_some(())
    })
    .await;
}

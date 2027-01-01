#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Hook points (plugin API v3 8.3, 8.4): the manifest's `[hooks]`, the
//! scope it grants, `plugin check` on `Hooks:On`, and the host's registry
//! of who holds each point.

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use h7_errors::{Code, Coded, codes};
use h7_kernel::budget::RestartPolicy;
use h7_kernel::{Body, Envelope, Kind, Letter};
use h7_plugins_host::catalog::{self, UseError};
use h7_plugins_host::hooks::{
    CHIP_MAX, CHIPS_MAX, Chain, Holder, REWRITE_MAX, Ran, Tier, order, run_chain, verdict_name,
    verdict_value,
};
use h7_plugins_host::manifest::{Manifest, Service, check_dir, parse};
use h7_plugins_runtime::hooks::Outcome;
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::pb::plugin::CommandRequest;
use h7_services_api::pb::thread as pb;
use h7_services_api::registry::{self, GRANTS};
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
async fn a_guard_that_crashes_while_it_handles_a_call_counts_as_lost() {
    let fx = start(&[GUARD]);
    let hooks = fx.shared.hooks.clone();
    fx.kernel.ensure(&addr(GUARD)).await.unwrap();
    until("held", || (hooks.held(CHECK) == 1).then_some(())).await;
    let call = {
        let hooks = hooks.clone();
        tokio::spawn(async move {
            hooks
                .run(GUARD, CHECK, tool_check("hold", LOOK, "{}"))
                .await
        })
    };
    until("the guard holds the call", || {
        let log = fx.shared.books.log(GUARD);
        log.iter().any(|l| l.text.contains("holding")).then_some(())
    })
    .await;
    // Dropped with no park asked for, as on a crash, mid-call: this call
    // counts as lost, not left out, so its deny does not vanish.
    fx.kernel.park(&addr(GUARD)).await.unwrap();
    assert_eq!(call.await.unwrap(), Ran::Lost);
    assert_eq!(hooks.chain(CHECK), [guard_holder(true)]);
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

// The chain runner (plugin API v3 8.3).

/// A holder of `point` (dotted) with `fail`.
fn holder(plugin: &str, point: &str, fail: &str, lost: bool) -> Holder {
    Holder {
        point: registry::hook_named(point).unwrap().name,
        plugin: plugin.into(),
        tier: Tier::User,
        priority: 0,
        fail: fail.into(),
        lost,
    }
}

fn s(text: &str) -> String {
    text.to_string()
}

fn out(name: &str) -> pb::HookVerdictOut {
    pb::HookVerdictOut {
        verdict: verdict_value(name),
        ..Default::default()
    }
}

fn answered(v: pb::HookVerdictOut) -> Ran {
    Ran::Outcome(Outcome::Verdict(v))
}

/// Runs `point`'s chain over `holders`. Each plugin in `script` answers
/// its `Ran` after its delay in ms; any other is never reached. Returns
/// the chain and each call, in order, with its input.
async fn chain_of(
    point: &str,
    holders: &[Holder],
    script: &[(&str, u64, Ran)],
    input: Vec<u8>,
) -> (Chain, Vec<(String, Vec<u8>)>) {
    let info = registry::hook_named(point).unwrap();
    let script: BTreeMap<String, (u64, Ran)> = (script.iter())
        .map(|(p, ms, ran)| (p.to_string(), (*ms, ran.clone())))
        .collect();
    let calls = Mutex::new(Vec::new());
    let chain = run_chain(
        info,
        holders,
        input,
        Duration::from_secs(5),
        |plugin, input| {
            calls.lock().unwrap().push((plugin.clone(), input));
            let (ms, ran) = script
                .get(&plugin)
                .cloned()
                .unwrap_or_else(|| panic!("{plugin} was not to run"));
            async move {
                // test-rules: allow(sleep): every caller runs on a paused clock
                tokio::time::sleep(Duration::from_millis(ms)).await;
                ran
            }
        },
    )
    .await;
    (chain, calls.into_inner().unwrap())
}

fn verdicts(c: &Chain) -> Vec<(String, &'static str, Option<String>, bool)> {
    (c.reply.answers.iter())
        .map(|a| {
            let v = verdict_name(a.out.as_ref().unwrap().verdict);
            (a.plugin.clone(), v, a.code.clone(), a.lost)
        })
        .collect()
}

fn names(calls: &[(String, Vec<u8>)]) -> Vec<&str> {
    calls.iter().map(|(p, _)| p.as_str()).collect()
}

fn final_verdict(c: &Chain) -> &'static str {
    verdict_name(c.reply.out.as_ref().unwrap().verdict)
}

#[test]
fn the_chain_runs_user_before_builtin_then_by_priority_then_name() {
    let h = |plugin: &str, tier, priority| Holder {
        tier,
        priority,
        ..holder(plugin, CHECK, "ask", false)
    };
    let mut chain = vec![
        h("zed", Tier::Builtin, 100),
        h("beta", Tier::User, 0),
        h("alpha", Tier::User, 0),
        h("top", Tier::User, 50),
        h("low", Tier::User, -100),
    ];
    order(&mut chain);
    let names: Vec<&str> = chain.iter().map(|h| h.plugin.as_str()).collect();
    assert_eq!(names, ["top", "alpha", "beta", "low", "zed"]);
}

#[tokio::test(start_paused = true)]
async fn one_deadline_is_shared_by_the_whole_chain() {
    // tool.check has 250 ms: a takes 200, b gets the 50 left and
    // overruns, c is left no time and never runs. c's deny still counts,
    // but c did nothing wrong: only b's timeout is a fault.
    let holders = [
        holder("a", CHECK, "ask", false),
        holder("b", CHECK, "ask", false),
        holder("c", CHECK, "deny", false),
    ];
    let script = [
        ("a", 200, answered(out("pass"))),
        ("b", 100, answered(out("pass"))),
    ];
    let (chain, calls) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    assert_eq!(names(&calls), ["a", "b"]);
    let timeout = Some(codes::PLUGIN_HOOK_TIMEOUT.as_str().to_string());
    assert_eq!(
        verdicts(&chain),
        [
            (s("a"), "pass", None, false),
            (s("b"), "ask", timeout, false),
            (s("c"), "deny", None, false),
        ]
    );
    assert_eq!(final_verdict(&chain), "deny");
    assert_eq!(chain.faults.len(), 1);
    assert_eq!(chain.faults[0].plugin, "b");
    assert_eq!(chain.reply.answers[1].ms, 50);
}

#[tokio::test(start_paused = true)]
async fn each_fault_kind_counts_as_the_plugins_fail_choice() {
    let holders = [
        holder("raises", CHECK, "ask", false),
        holder("odd", CHECK, "ask", false),
        holder("slow", CHECK, "ask", false),
    ];
    let raised = Ran::Outcome(Outcome::Fault {
        code: codes::PLUGIN_HOOK_FAULT,
        why: "the guard broke".into(),
    });
    let script = [
        ("raises", 0, raised),
        // A verdict tool.check does not take.
        ("odd", 0, answered(out("rewrite"))),
        ("slow", 1000, answered(out("pass"))),
    ];
    let (chain, _) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    let code = |c: Code| Some(c.as_str().to_string());
    assert_eq!(
        verdicts(&chain),
        [
            (s("raises"), "ask", code(codes::PLUGIN_HOOK_FAULT), false),
            (s("odd"), "ask", code(codes::PLUGIN_HOOK_BAD_VERDICT), false),
            (s("slow"), "ask", code(codes::PLUGIN_HOOK_TIMEOUT), false),
        ]
    );
    let faults: Vec<(&str, Code)> = (chain.faults.iter())
        .map(|f| (f.plugin.as_str(), f.code))
        .collect();
    assert_eq!(
        faults,
        [
            ("raises", codes::PLUGIN_HOOK_FAULT),
            ("odd", codes::PLUGIN_HOOK_BAD_VERDICT),
            ("slow", codes::PLUGIN_HOOK_TIMEOUT),
        ]
    );
    assert_eq!(chain.faults[0].why, "the guard broke");
    let got = chain.reply.out.as_ref().unwrap();
    assert_eq!(verdict_name(got.verdict), "ask");
    assert_eq!(got.reason.as_deref(), Some("raises failed"));
}

#[tokio::test(start_paused = true)]
async fn a_lost_holder_counts_as_its_fail_on_every_run() {
    let holders = [holder(GUARD, CHECK, "deny", true)];
    for _ in 0..3 {
        // A lost holder runs nothing: the script is empty.
        let (chain, calls) = chain_of(CHECK, &holders, &[], Vec::new()).await;
        assert!(calls.is_empty());
        assert_eq!(verdicts(&chain), [(s(GUARD), "deny", None, true)]);
        assert_eq!(final_verdict(&chain), "deny");
        assert!(chain.faults.is_empty());
    }
    // Lost on a point whose fail is pass: still listed, and the chain
    // goes on.
    let holders = [
        holder("gone", "turn.on_stop", "pass", true),
        holder("next", "turn.on_stop", "pass", false),
    ];
    let script = [("next", 0, answered(out("pass")))];
    let (chain, calls) = chain_of("turn.on_stop", &holders, &script, Vec::new()).await;
    assert_eq!(names(&calls), ["next"]);
    assert_eq!(chain.reply.answers.len(), 2);
    assert!(chain.reply.answers[0].lost);
}

#[tokio::test(start_paused = true)]
async fn a_holder_lost_mid_call_counts_as_its_fail() {
    let holders = [
        holder("crashed", CHECK, "deny", false),
        holder("next", CHECK, "ask", false),
    ];
    let script = [("crashed", 10, Ran::Lost)];
    let (chain, calls) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    assert_eq!(names(&calls), ["crashed"]);
    assert_eq!(verdicts(&chain), [(s("crashed"), "deny", None, true)]);
    assert_eq!(final_verdict(&chain), "deny");
    assert!(chain.faults.is_empty());
}

#[tokio::test(start_paused = true)]
async fn strictest_stops_at_deny_and_never_allows() {
    let holders = [
        holder("a", CHECK, "ask", false),
        holder("b", CHECK, "ask", false),
        holder("c", CHECK, "ask", false),
    ];
    let deny = pb::HookVerdictOut {
        reason: Some("tests are red".into()),
        ..out("deny")
    };
    let script = [
        ("a", 0, answered(out("ask"))),
        ("b", 0, answered(deny.clone())),
    ];
    let (chain, calls) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    assert_eq!(names(&calls), ["a", "b"]);
    assert_eq!(chain.reply.out, Some(deny));
    // Every hook passing gives pass, never more.
    let script = [
        ("a", 0, answered(out("pass"))),
        ("b", 0, answered(out("pass"))),
        ("c", 0, answered(out("pass"))),
    ];
    let (chain, _) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    assert_eq!(final_verdict(&chain), "pass");
}

#[tokio::test(start_paused = true)]
async fn the_offer_only_narrows_across_the_chain() {
    let holders = [
        holder("a", CHECK, "ask", false),
        holder("b", CHECK, "ask", false),
    ];
    let offer = |scopes: &[&str]| pb::OfferChoice {
        suppress: false,
        scopes: scopes.iter().map(|s| s.to_string()).collect(),
    };
    let script = [
        (
            "a",
            0,
            answered(pb::HookVerdictOut {
                offer: Some(offer(&["session", "folder"])),
                ..out("pass")
            }),
        ),
        (
            "b",
            0,
            answered(pb::HookVerdictOut {
                reason: Some("look first".into()),
                offer: Some(offer(&["folder", "global"])),
                ..out("ask")
            }),
        ),
    ];
    let (chain, _) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    let got = chain.reply.out.unwrap();
    assert_eq!(verdict_name(got.verdict), "ask");
    assert_eq!(got.reason.as_deref(), Some("look first"));
    assert_eq!(got.offer, Some(offer(&["folder"])));
    // No scope in common: nothing is offered.
    let script = [
        (
            "a",
            0,
            answered(pb::HookVerdictOut {
                offer: Some(offer(&["session"])),
                ..out("pass")
            }),
        ),
        (
            "b",
            0,
            answered(pb::HookVerdictOut {
                offer: Some(offer(&["global"])),
                ..out("pass")
            }),
        ),
    ];
    let (chain, _) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    assert!(chain.reply.out.unwrap().offer.unwrap().suppress);
}

const SEND: &str = "prompt.before_send";

fn before_send(text: &str, chips: usize) -> Vec<u8> {
    pb::BeforeSend {
        thread: "h7://you/laptop/thread/t1".into(),
        text: text.into(),
        context: (0..chips).map(|i| chip(&format!("c{i}"), 1)).collect(),
        ..Default::default()
    }
    .encode_to_vec()
}

fn chip(id: &str, bytes: usize) -> pb::ContextChip {
    pb::ContextChip {
        id: id.into(),
        title: id.into(),
        kind: "text".into(),
        body: "x".repeat(bytes),
    }
}

fn rewrite(text: &str) -> Ran {
    answered(pb::HookVerdictOut {
        text: Some(text.into()),
        ..out("rewrite")
    })
}

fn add(c: pb::ContextChip) -> Ran {
    answered(pb::HookVerdictOut {
        chip: Some(c),
        ..out("add_context")
    })
}

#[tokio::test(start_paused = true)]
async fn a_sequence_passes_the_text_along() {
    let holders = [
        holder("a", SEND, "pass", false),
        holder("b", SEND, "pass", false),
        holder("c", SEND, "pass", false),
    ];
    let script = [
        ("a", 0, rewrite("hello A")),
        ("b", 0, rewrite("hello A B")),
        ("c", 0, add(chip("notes", 10))),
    ];
    let (chain, calls) = chain_of(SEND, &holders, &script, before_send("hello", 0)).await;
    let seen: Vec<(String, usize)> = (calls.iter())
        .map(|(_, input)| {
            let send = pb::BeforeSend::decode(input.as_slice()).unwrap();
            (send.text, send.context.len())
        })
        .collect();
    assert_eq!(
        seen,
        [(s("hello"), 0), (s("hello A"), 0), (s("hello A B"), 0)]
    );
    let got = chain.reply.out.as_ref().unwrap();
    assert_eq!(verdict_name(got.verdict), "rewrite");
    assert_eq!(got.text.as_deref(), Some("hello A B"));
    assert_eq!(chain.reply.chips, [chip("notes", 10)]);
    // A block holds the message back and ends the chain.
    let block = pb::HookVerdictOut {
        reason: Some("tests are red".into()),
        ..out("block")
    };
    let script = [("a", 0, rewrite("hi")), ("b", 0, answered(block.clone()))];
    let (chain, calls) = chain_of(SEND, &holders, &script, before_send("hello", 0)).await;
    assert_eq!(names(&calls), ["a", "b"]);
    assert_eq!(chain.reply.out, Some(block));
}

#[tokio::test(start_paused = true)]
async fn first_stops_at_the_first_continue() {
    const STOP: &str = "turn.on_stop";
    let holders = [
        holder("a", STOP, "pass", false),
        holder("b", STOP, "pass", false),
        holder("c", STOP, "pass", false),
    ];
    let go = pb::HookVerdictOut {
        text: Some("keep going".into()),
        ..out("continue")
    };
    let script = [
        ("a", 0, answered(out("pass"))),
        ("b", 0, answered(go.clone())),
    ];
    let (chain, calls) = chain_of(STOP, &holders, &script, Vec::new()).await;
    assert_eq!(names(&calls), ["a", "b"]);
    assert_eq!(chain.reply.out, Some(go));
}

#[tokio::test(start_paused = true)]
async fn a_rewrite_or_chip_past_its_cap_is_a_fault() {
    let holders = [
        holder("big", SEND, "pass", false),
        holder("next", SEND, "pass", false),
    ];
    let script = [
        ("big", 0, rewrite(&"x".repeat(REWRITE_MAX + 1))),
        ("next", 0, answered(out("pass"))),
    ];
    let (chain, calls) = chain_of(SEND, &holders, &script, before_send("hello", 0)).await;
    // The fault counts as pass: the next hook sees the text unchanged.
    let next = pb::BeforeSend::decode(calls[1].1.as_slice()).unwrap();
    assert_eq!(next.text, "hello");
    let fault = Some(codes::PLUGIN_HOOK_FAULT.as_str().to_string());
    assert_eq!(
        verdicts(&chain)[0],
        (s("big"), "pass", fault.clone(), false)
    );
    assert_eq!(final_verdict(&chain), "pass");
    // A long text may shrink.
    let long = "y".repeat(REWRITE_MAX + 10);
    let script = [
        ("big", 0, rewrite(&"y".repeat(REWRITE_MAX + 5))),
        ("next", 0, answered(out("pass"))),
    ];
    let (chain, _) = chain_of(SEND, &holders, &script, before_send(&long, 0)).await;
    assert!(chain.faults.is_empty());
    // A chip too big, and a ninth chip.
    let script = [
        ("big", 0, add(chip("huge", CHIP_MAX + 1))),
        ("next", 0, add(chip("ninth", 1))),
    ];
    let (chain, _) = chain_of(SEND, &holders, &script, before_send("hello", CHIPS_MAX)).await;
    assert_eq!(
        verdicts(&chain),
        [
            (s("big"), "pass", fault.clone(), false),
            (s("next"), "pass", fault, false),
        ]
    );
    assert!(chain.reply.chips.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_plugin_let_go_or_with_no_handler_is_left_out() {
    // "gone" was parked, disabled or removed on purpose while it ran.
    let holders = [
        holder("gone", CHECK, "deny", false),
        holder("none", CHECK, "deny", false),
        holder("ok", CHECK, "ask", false),
    ];
    let script = [
        ("gone", 0, Ran::Stopped),
        ("none", 0, Ran::Outcome(Outcome::NoHandler)),
        ("ok", 0, answered(out("pass"))),
    ];
    let (chain, calls) = chain_of(CHECK, &holders, &script, Vec::new()).await;
    assert_eq!(names(&calls), ["gone", "none", "ok"]);
    assert_eq!(verdicts(&chain), [(s("ok"), "pass", None, false)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn run_hook_runs_the_guard_and_books_its_fault_once() {
    let h = start_host(&[GUARD], RestartPolicy::plugin()).await;
    let hooks = h.host.hooks();
    until("held", || (hooks.held(CHECK) == 1).then_some(())).await;
    let deadline = Duration::from_millis(5000);
    let reply = h
        .host
        .run_hook(
            CHECK,
            tool_check("Bash", RUN, r#"{"command":"git push"}"#),
            deadline,
        )
        .await
        .unwrap();
    let got = reply.out.unwrap();
    assert_eq!(verdict_name(got.verdict), "deny");
    assert_eq!(got.reason.as_deref(), Some("tests are red"));
    assert_eq!(reply.answers.len(), 1);
    // The guard raises twice: its fail (deny) both times, one notice.
    for _ in 0..2 {
        let reply = h
            .host
            .run_hook(CHECK, tool_check("boom", LOOK, "{}"), deadline)
            .await
            .unwrap();
        let a = &reply.answers[0];
        assert_eq!(verdict_name(a.out.as_ref().unwrap().verdict), "deny");
        assert_eq!(a.code.as_deref(), Some(codes::PLUGIN_HOOK_FAULT.as_str()));
    }
    let raised = (h.notices.0.lock().unwrap().iter())
        .filter(|n| n.code == codes::PLUGIN_HOOK_FAULT.as_str())
        .count();
    assert_eq!(raised, 1);
    let log = h.host.log(GUARD).unwrap();
    let lines = (log.iter())
        .filter(|l| l.text.contains("h7/plugin_hook_fault on tool.check"))
        .count();
    assert_eq!(lines, 1);
    // An unknown point is refused.
    let err = h.host.run_hook("tool.chek", Vec::new(), deadline).await;
    assert_eq!(err.unwrap_err().code, codes::BAD_ARGUMENT.as_str());
}

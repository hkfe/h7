#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use h7_errors::codes;
use h7_plugins_runtime::hooks::{self, Outcome};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::{bridge, future, outbox::Outbox};
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::thread as pb;
use prost::Message;

/// A VM whose manifest declares the hook points `points` (dotted).
fn make(points: &[&str]) -> Vm {
    make_over(points, Arc::new(hooks::NoCoverage))
}

/// [`make`], with `Hooks:Coverage` reading `coverage`.
fn make_over(points: &[&str], coverage: Arc<dyn hooks::CoverageOf>) -> Vm {
    let points: BTreeSet<String> = points.iter().map(|s| s.to_string()).collect();
    let locals: Vec<(&'static str, bridge::LocalFn)> =
        vec![("Hooks", hooks::hooks_local(points, coverage))];
    let config = VmConfig::new(Budgets::default())
        .with_get_service(bridge::get_service(BTreeSet::new(), locals));
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, _rx) = Outbox::channel(64);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    vm
}

/// Loads `src`, then ends the load: the points it registered.
fn load(vm: &mut Vm, src: &str) -> Vec<&'static str> {
    vm.run(Entry::Load, |lua| {
        lua.load(src).exec()?;
        Ok(hooks::loaded(lua))
    })
    .unwrap()
}

/// A `tool.check` input for a tool named `tool`.
fn check(tool: &str, input: &str) -> Vec<u8> {
    pb::ToolCheck {
        thread: "h7://you/laptop/thread/t1".into(),
        turn: 3,
        kind: 1,
        tool: tool.into(),
        input_json: input.into(),
        backend: "claude".into(),
        ..Default::default()
    }
    .encode_to_vec()
}

/// Serves `point` with `input` and runs the tasks: the outcome, if any
/// came, and the faults the run counted.
fn serve(vm: &mut Vm, point: &str, input: &[u8]) -> (Option<Outcome>, Vec<Fault>) {
    let got: Rc<RefCell<Option<Outcome>>> = Rc::default();
    let sink = Rc::clone(&got);
    vm.run(Entry::Call, |lua| {
        hooks::serve(
            lua,
            point,
            input,
            Box::new(move |o| *sink.borrow_mut() = Some(o)),
        )
    })
    .unwrap();
    let faults = vm.deliver();
    let out = got.borrow_mut().take();
    (out, faults)
}

const GUARD: &str = r#"
local Hooks = h7:GetService("Hooks")
Hooks:On("tool.check", function(req)
    if req.Tool == "push" and string.find(req.InputJson, "git push", 1, true) then
        return { Deny = "tests are red" }
    end
    if req.Tool == "ask" then return "ask" end
    if req.Tool == "why" then return { Ask = "look first" } end
    if req.Tool == "narrow" then return { Ask = "look first", Offer = { "thread" } } end
    if req.Tool == "quiet" then return { Pass = true, Offer = "none" } end
    if req.Tool == "odd" then return { Rewrite = "x" } end
    if req.Tool == "nothing" then return nil end
    if req.Tool == "two" then return { Ask = "a", Deny = "b" } end
    if req.Tool == "boom" then error("the guard broke") end
    return "pass"
end)
"#;

fn verdict(v: i32) -> pb::HookVerdictOut {
    pb::HookVerdictOut {
        verdict: v,
        ..Default::default()
    }
}

const PASS: i32 = 1;
const ASK: i32 = 2;
const DENY: i32 = 3;

#[test]
fn on_registers_a_handler_and_load_lists_its_point() {
    let mut vm = make(&["tool.check"]);
    assert_eq!(load(&mut vm, GUARD), ["tool.check"]);
}

#[test]
fn the_handler_answers_each_verdict_shape() {
    let mut vm = make(&["tool.check"]);
    load(&mut vm, GUARD);
    let mut cases: Vec<(&str, &str, pb::HookVerdictOut)> = vec![
        ("read", "{}", verdict(PASS)),
        ("ask", "{}", verdict(ASK)),
        (
            "push",
            r#"{"command":"git push"}"#,
            pb::HookVerdictOut {
                reason: Some("tests are red".into()),
                ..verdict(DENY)
            },
        ),
        (
            "why",
            "{}",
            pb::HookVerdictOut {
                reason: Some("look first".into()),
                ..verdict(ASK)
            },
        ),
    ];
    // The offer: an ask may keep fewer scopes, a pass may take it away.
    cases.push((
        "narrow",
        "{}",
        pb::HookVerdictOut {
            reason: Some("look first".into()),
            offer: Some(pb::OfferChoice {
                suppress: false,
                scopes: vec!["thread".into()],
            }),
            ..verdict(ASK)
        },
    ));
    cases.push((
        "quiet",
        "{}",
        pb::HookVerdictOut {
            offer: Some(pb::OfferChoice {
                suppress: true,
                scopes: Vec::new(),
            }),
            ..verdict(PASS)
        },
    ));
    for (tool, input, want) in cases {
        let (got, faults) = serve(&mut vm, "tool.check", &check(tool, input));
        assert!(faults.is_empty(), "{tool}: {faults:?}");
        assert_eq!(got, Some(Outcome::Verdict(want)), "{tool}");
    }
}

#[test]
fn a_verdict_the_point_does_not_take_is_a_bad_verdict() {
    let mut vm = make(&["tool.check"]);
    load(&mut vm, GUARD);
    for tool in ["odd", "nothing", "two"] {
        let (got, _) = serve(&mut vm, "tool.check", &check(tool, "{}"));
        match got {
            Some(Outcome::Fault { code, why }) => {
                assert_eq!(code, codes::PLUGIN_HOOK_BAD_VERDICT, "{tool}: {why}");
            }
            other => panic!("{tool}: {other:?}"),
        }
    }
}

#[test]
fn an_error_in_the_handler_is_a_fault_the_plugin_counts() {
    let mut vm = make(&["tool.check"]);
    load(&mut vm, GUARD);
    let (got, faults) = serve(&mut vm, "tool.check", &check("boom", "{}"));
    match got {
        Some(Outcome::Fault { code, why }) => {
            assert_eq!(code, codes::PLUGIN_HOOK_FAULT);
            assert!(why.contains("the guard broke"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    // The handler is the plugin's own code: its error counts against it.
    assert!(matches!(faults.as_slice(), [f] if f.counts()), "{faults:?}");
}

#[test]
fn a_point_with_no_handler_answers_at_once() {
    let mut vm = make(&["tool.check", "turn.on_stop"]);
    load(&mut vm, GUARD);
    let stop = pb::OnStop::default().encode_to_vec();
    let (got, _) = serve(&mut vm, "turn.on_stop", &stop);
    assert_eq!(got, Some(Outcome::NoHandler));
}

#[test]
fn disconnect_drops_the_handler() {
    let mut vm = make(&["tool.check"]);
    let src = r#"
        local h = h7:GetService("Hooks"):On("tool.check", function() return "ask" end)
        h:Disconnect()
        h:Disconnect()
    "#;
    assert!(load(&mut vm, src).is_empty());
    let (got, _) = serve(&mut vm, "tool.check", &check("x", "{}"));
    assert_eq!(got, Some(Outcome::NoHandler));
}

#[test]
fn on_refuses_an_unknown_an_undeclared_or_a_second_handler_and_after_load() {
    let refused = |points: &[&str], src: &str| -> String {
        let mut vm = make(points);
        vm.run(Entry::Load, |lua| lua.load(src).exec())
            .unwrap_err()
            .to_string()
    };
    let f = "function() return 'pass' end";
    let err = refused(
        &["tool.check"],
        &format!("h7:GetService('Hooks'):On('tool.chek', {f})"),
    );
    assert!(
        err.contains("h7/bad_argument") && err.contains("no hook point"),
        "{err}"
    );
    let err = refused(
        &[],
        &format!("h7:GetService('Hooks'):On('tool.check', {f})"),
    );
    assert!(err.contains("[hooks.tool_check]"), "{err}");
    let err = refused(
        &["tool.check"],
        &format!(
            "local H = h7:GetService('Hooks')\nH:On('tool.check', {f})\nH:On('tool.check', {f})"
        ),
    );
    assert!(err.contains("one handler per point"), "{err}");

    let mut vm = make(&["tool.check"]);
    load(&mut vm, "");
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load(format!("h7:GetService('Hooks'):On('tool.check', {f})"))
                .exec()
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("as the plugin loads"), "{err}");
}

/// Threads by address and the backend each runs on, with each backend's
/// coverage as its catalog provider lists it.
#[derive(Default)]
struct Backends {
    threads: Mutex<BTreeMap<String, String>>,
}

impl Backends {
    fn on(&self, thread: &str, backend: &str) {
        let mut threads = self.threads.lock().unwrap();
        threads.insert(thread.into(), backend.into());
    }
}

fn entry(point: &str, reach: c::HookReach) -> c::HookCoverage {
    c::HookCoverage {
        point: point.into(),
        reach: reach as i32,
    }
}

impl hooks::CoverageOf for Backends {
    fn coverage(&self, thread: &str) -> Option<Vec<c::HookCoverage>> {
        let backend = self.threads.lock().unwrap().get(thread).cloned()?;
        let tool_check = match backend.as_str() {
            "claude" | "api" => c::HookReach::All,
            _ => c::HookReach::Asked,
        };
        Some(vec![
            entry("tool.check", tool_check),
            entry("prompt.before_send", c::HookReach::All),
            entry("turn.on_stop", c::HookReach::All),
        ])
    }
}

/// What `Hooks:Coverage(thread)` says of `point`.
fn reach_of(vm: &mut Vm, thread: &str, point: &str) -> String {
    let src = format!(
        r#"
        for _, c in ipairs(h7:GetService("Hooks"):Coverage("{thread}")) do
            if c.Point == "{point}" then return c.Reach end
        end
        return "none"
        "#
    );
    vm.run(Entry::Event, |lua| lua.load(src).eval::<String>())
        .unwrap()
}

#[test]
fn coverage_says_how_much_each_point_sees_on_the_threads_backend() {
    let backends = Arc::new(Backends::default());
    for (n, backend) in ["claude", "api", "codex", "acp"].iter().enumerate() {
        backends.on(&format!("h7://you/laptop/thread/{n}"), backend);
    }
    let mut vm = make_over(&["tool.check"], backends.clone());
    load(&mut vm, "");
    let want = [
        ("claude", "all"),
        ("api", "all"),
        ("codex", "asked"),
        ("acp", "asked"),
    ];
    for (n, (backend, reach)) in want.iter().enumerate() {
        let thread = format!("h7://you/laptop/thread/{n}");
        assert_eq!(
            reach_of(&mut vm, &thread, "tool.check"),
            *reach,
            "{backend}"
        );
        // H7 runs these itself on every backend.
        assert_eq!(
            reach_of(&mut vm, &thread, "turn.on_stop"),
            "all",
            "{backend}"
        );
    }
}

#[test]
fn coverage_follows_the_thread_to_its_new_backend() {
    let backends = Arc::new(Backends::default());
    let thread = "h7://you/laptop/thread/1";
    backends.on(thread, "claude");
    let mut vm = make_over(&["tool.check"], backends.clone());
    load(&mut vm, "");
    assert_eq!(reach_of(&mut vm, thread, "tool.check"), "all");
    backends.on(thread, "codex");
    assert_eq!(reach_of(&mut vm, thread, "tool.check"), "asked");
}

#[test]
fn coverage_refuses_an_unknown_thread_no_address_or_a_plugin_with_no_point() {
    let mut vm = make_over(&["tool.check"], Arc::new(Backends::default()));
    load(&mut vm, "");
    let mut err = |src: &str| {
        vm.run(Entry::Event, |lua| lua.load(src).exec())
            .unwrap_err()
            .to_string()
    };
    let unknown = err(r#"h7:GetService("Hooks"):Coverage("h7://you/laptop/thread/9")"#);
    assert!(
        unknown.contains(codes::THREADS_NOT_FOUND.as_str()),
        "{unknown}"
    );
    let bad = err(r#"h7:GetService("Hooks"):Coverage(42)"#);
    assert!(bad.contains("h7/bad_argument"), "{bad}");

    let backends = Arc::new(Backends::default());
    backends.on("h7://you/laptop/thread/1", "codex");
    let mut vm = make_over(&[], backends);
    load(&mut vm, "");
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load(r#"h7:GetService("Hooks"):Coverage("h7://you/laptop/thread/1")"#)
                .exec()
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("[hooks.tool_check]"), "{err}");
}

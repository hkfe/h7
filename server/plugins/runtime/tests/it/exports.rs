#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use h7_errors::codes;

use h7_plugins_runtime::outbox::{BACKLOG, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::{bridge, exports, future};

fn make(deps: &[&str]) -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    make_with(deps, Budgets::default())
}

fn make_with(deps: &[&str], budgets: Budgets) -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    make_found(deps, budgets, exports::no_interfaces())
}

fn make_found(
    deps: &[&str],
    budgets: Budgets,
    find: exports::FindInterface,
) -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    let deps: BTreeSet<String> = deps.iter().map(|s| s.to_string()).collect();
    let locals: Vec<(&'static str, bridge::LocalFn)> =
        vec![("Plugins", exports::plugins_local(deps, find))];
    let config =
        VmConfig::new(budgets).with_get_service(bridge::get_service(BTreeSet::new(), locals));
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, rx) = Outbox::channel(64);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    (vm, rx)
}

#[test]
fn export_lists_functions_and_copies_data() {
    let (mut vm, _rx) = make(&[]);
    vm.run(Entry::Load, |lua| {
        exports::set_version(lua, "1.2.0");
        lua.load(
            "h7:GetService('Plugins'):Export({ Branch = function() return 'main' end, Limit = 3 })",
        )
        .exec()
    })
    .unwrap();
    let l = vm
        .run(Entry::Event, |lua| Ok(exports::listing(lua)))
        .unwrap();
    assert_eq!(l.version, "1.2.0");
    assert_eq!(l.functions, ["Branch"]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&l.data).unwrap(),
        serde_json::json!({ "Limit": 3 })
    );
}

#[test]
fn a_plugin_that_exported_nothing_lists_an_empty_object() {
    let (mut vm, _rx) = make(&[]);
    let l = vm
        .run(Entry::Event, |lua| Ok(exports::listing(lua)))
        .unwrap();
    assert!(l.functions.is_empty());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&l.data).unwrap(),
        serde_json::json!({})
    );
}

#[test]
fn exporting_twice_is_refused() {
    let (mut vm, _rx) = make(&[]);
    vm.run(Entry::Load, |lua| {
        lua.load("h7:GetService('Plugins'):Export({})").exec()
    })
    .unwrap();
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load("h7:GetService('Plugins'):Export({})").exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

/// A provider `prov` that exports the live value `Branch` (`V`, "main")
/// and a consumer that depends on it.
fn live_pair() -> (Vm, Receiver, Vm, Receiver) {
    let (mut prov, prx) = make(&[]);
    prov.run(Entry::Load, |lua| {
        lua.load("V = h7.Root:Value('main') h7:GetService('Plugins'):Export({ Branch = V })")
            .exec()
    })
    .unwrap();
    let (cons, crx) = make(&["prov"]);
    (prov, prx, cons, crx)
}

type Receiver = tokio::sync::mpsc::Receiver<Outgoing>;

/// The next item, which must be an invoke: its id and arguments.
fn next_invoke(rx: &mut Receiver) -> (u64, String) {
    match rx.try_recv().unwrap() {
        Outgoing::Invoke {
            id,
            plugin,
            function,
            args,
            depth,
        } => {
            assert_eq!(
                (plugin.as_str(), function.as_str(), depth),
                ("prov", "Branch", 0)
            );
            (id, args)
        }
        other => panic!("{other:?}"),
    }
}

/// Serves call `id` in the provider and hands back its answer, if it
/// came now.
fn serve_now(
    prov: &mut Vm,
    rx: &mut Receiver,
    id: u64,
    args: &str,
) -> Option<Result<String, String>> {
    prov.run(Entry::Call, |lua| {
        exports::serve(lua, id, "Branch", args, 0)
    })
    .unwrap();
    answer_of(rx, id)
}

fn answer_of(rx: &mut Receiver, want: u64) -> Option<Result<String, String>> {
    match rx.try_recv() {
        Ok(Outgoing::Answer { id, result }) => {
            assert_eq!(id, want);
            Some(result.map_err(|e| e.code))
        }
        Ok(other) => panic!("{other:?}"),
        Err(_) => None,
    }
}

/// Calls `Branch` in the consumer and passes the call to the provider:
/// `M` is the mirror once its answer settles the Future.
fn mirror(prov: &mut Vm, prx: &mut Receiver, cons: &mut Vm, crx: &mut Receiver) {
    cons.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):Get('prov').Branch() F:Then(function(m) M = m end)")
            .exec()
    })
    .unwrap();
    let (id, args) = next_invoke(crx);
    assert_eq!(args, "[]");
    let answer = serve_now(prov, prx, id, &args).expect("a live value answers at once");
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, id, answer.map_err(|code| failure(&code)))
    })
    .unwrap();
    cons.deliver();
}

fn failure(code: &str) -> future::Failure {
    future::Failure {
        code: code.to_string(),
        message: "it failed".into(),
        next: String::new(),
    }
}

fn read(cons: &mut Vm, code: &str) -> String {
    cons.run(Entry::Event, |lua| lua.load(code).eval::<String>())
        .unwrap()
}

#[test]
fn a_live_value_is_mirrored_and_the_mirror_follows_its_changes() {
    let (mut prov, mut prx, mut cons, mut crx) = live_pair();
    let l = prov
        .run(Entry::Event, |lua| Ok(exports::listing(lua)))
        .unwrap();
    assert_eq!(l.functions, ["Branch"]);
    mirror(&mut prov, &mut prx, &mut cons, &mut crx);
    assert_eq!(read(&mut cons, "return M:Get()"), "main");
    let read_only = cons
        .run(Entry::Event, |lua| lua.load("M:Set('x')").exec())
        .unwrap_err();
    assert!(read_only.to_string().contains("read-only"), "{read_only}");
    // The mirror asks for the change after the one it shows.
    let (watch, args) = next_invoke(&mut crx);
    assert_eq!(args, "[1]");
    assert_eq!(
        serve_now(&mut prov, &mut prx, watch, &args),
        None,
        "it waits"
    );
    prov.run(Entry::Event, |lua| lua.load("V:Set('dev')").exec())
        .unwrap();
    prov.deliver();
    let answer = answer_of(&mut prx, watch).unwrap().unwrap();
    assert!(answer.starts_with("@live 2 "), "{answer}");
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, watch, Ok(answer))
    })
    .unwrap();
    assert_eq!(read(&mut cons, "return M:Get()"), "dev");
    let following: bool = cons
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugins'):Stale(M) == nil")
                .eval()
        })
        .unwrap();
    assert!(following, "a mirror that follows is not stale");
    // It waits MIRROR_GAP before it asks again: at most 30 changes a second.
    let Outgoing::Timer { id: timer, after } = crx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(after, exports::MIRROR_GAP);
    assert!(exports::MIRROR_GAP * exports::MIRROR_RATE >= Duration::from_secs(1));
    assert!(crx.try_recv().is_err(), "nothing is asked during the gap");
    cons.run(Entry::Event, |lua| exports::fired(lua, timer))
        .unwrap();
    let (_, args) = next_invoke(&mut crx);
    assert_eq!(args, "[2]");
}

#[test]
fn changes_during_the_gap_are_coalesced_into_one() {
    let (mut prov, mut prx, _, _) = live_pair();
    assert!(serve_now(&mut prov, &mut prx, 1, "[]").is_some());
    for v in ["a", "b", "c"] {
        prov.run(Entry::Event, |lua| lua.load(format!("V:Set('{v}')")).exec())
            .unwrap();
        prov.deliver();
    }
    assert!(prx.try_recv().is_err(), "no one waited");
    // A mirror that saw change 1 gets the newest value at once.
    let answer = serve_now(&mut prov, &mut prx, 2, "[1]").unwrap().unwrap();
    assert_eq!(answer, "@live 4 \"c\"");
    // A live value takes no other arguments.
    let refused = serve_now(&mut prov, &mut prx, 3, "[\"x\"]").unwrap();
    assert_eq!(refused, Err("h7/bad_argument".to_string()));
}

#[test]
fn copy_limits_hold_for_a_live_value() {
    // Its value when exported counts toward the Export.
    let (mut vm, _rx) = make(&[]);
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load(
                "h7:GetService('Plugins'):Export({ V = h7.Root:Value(string.rep('x', 2 ^ 20 + 1)) })",
            )
            .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(err.to_string().contains("more than 1048576 bytes"), "{err}");
    let l = vm
        .run(Entry::Event, |lua| Ok(exports::listing(lua)))
        .unwrap();
    assert!(l.functions.is_empty(), "a failed Export keeps nothing");
    // A live value inside a table is still refused.
    let (mut vm, _rx) = make(&[]);
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load("h7:GetService('Plugins'):Export({ T = { V = h7.Root:Value(1) } })")
                .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("live value"), "{err}");
    // A change too large to copy fails the wait, and the mirror is stale
    // with the code, keeping its last value.
    let (mut prov, mut prx, mut cons, mut crx) = live_pair();
    mirror(&mut prov, &mut prx, &mut cons, &mut crx);
    let (watch, args) = next_invoke(&mut crx);
    assert_eq!(serve_now(&mut prov, &mut prx, watch, &args), None);
    prov.run(Entry::Event, |lua| {
        lua.load("V:Set(string.rep('x', 2 ^ 20 + 1))").exec()
    })
    .unwrap();
    let faults = prov.deliver();
    assert!(!faults.is_empty(), "the provider's fault");
    let Some(Outgoing::Answer { result: Err(e), .. }) = prx.try_recv().ok() else {
        panic!()
    };
    assert_eq!(e.code, "h7/call_failed");
    assert!(
        e.message.contains("more than 1048576 bytes"),
        "{}",
        e.message
    );
    cons.run(Entry::Event, |lua| {
        let f = future::Failure {
            code: e.code.clone(),
            message: e.message.clone(),
            next: e.next.clone(),
        };
        exports::answered(lua, watch, Err(f))
    })
    .unwrap();
    assert_eq!(
        read(&mut cons, "return h7:GetService('Plugins'):Stale(M).code"),
        "h7/call_failed"
    );
    assert_eq!(read(&mut cons, "return M:Get()"), "main");
    assert!(crx.try_recv().is_err(), "a stale mirror stops asking");
}

#[test]
fn the_provider_stopping_makes_the_mirror_stale_until_it_is_called_again() {
    let (mut prov, mut prx, mut cons, mut crx) = live_pair();
    mirror(&mut prov, &mut prx, &mut cons, &mut crx);
    let (watch, _) = next_invoke(&mut crx);
    // The host answers what a stopped plugin owed.
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, watch, Err(failure("h7/plugin_error")))
    })
    .unwrap();
    assert_eq!(
        read(&mut cons, "return h7:GetService('Plugins'):Stale(M).code"),
        "h7/plugin_error"
    );
    assert_eq!(read(&mut cons, "return M:Get()"), "main");
    assert!(crx.try_recv().is_err(), "a stale mirror stops asking");
    // A new incarnation counts from 1 again; calling the export brings
    // back the same mirror, following.
    let (mut prov, mut prx, _, _) = live_pair();
    prov.run(Entry::Event, |lua| lua.load("V:Set('next')").exec())
        .unwrap();
    cons.run(Entry::Event, |lua| {
        lua.load(
            "h7:GetService('Plugins'):Get('prov').Branch():Then(function(m) Same = m == M end)",
        )
        .exec()
    })
    .unwrap();
    let (id, args) = next_invoke(&mut crx);
    let answer = serve_now(&mut prov, &mut prx, id, &args).unwrap();
    assert!(
        answer.as_ref().unwrap().starts_with("@live 1 "),
        "{answer:?}"
    );
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, id, answer.map_err(|code| failure(&code)))
    })
    .unwrap();
    cons.deliver();
    let same: bool = cons
        .run(Entry::Event, |lua| {
            lua.load("return Same and h7:GetService('Plugins'):Stale(M) == nil")
                .eval()
        })
        .unwrap();
    assert!(same);
    assert_eq!(read(&mut cons, "return M:Get()"), "next");
    let (_, args) = next_invoke(&mut crx);
    assert_eq!(args, "[1]");
}

#[test]
fn a_mirror_takes_a_restarted_providers_lower_seq() {
    let (mut prov, mut prx, mut cons, mut crx) = live_pair();
    mirror(&mut prov, &mut prx, &mut cons, &mut crx);
    let (watch, args) = next_invoke(&mut crx);
    assert_eq!(serve_now(&mut prov, &mut prx, watch, &args), None);
    prov.run(Entry::Event, |lua| lua.load("V:Set('dev')").exec())
        .unwrap();
    prov.deliver();
    let answer = answer_of(&mut prx, watch).unwrap();
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, watch, answer.map_err(|code| failure(&code)))
    })
    .unwrap();
    let Outgoing::Timer { id: timer, .. } = crx.try_recv().unwrap() else {
        panic!()
    };
    // The provider restarts during the gap, so nothing is in flight and
    // the mirror is not stale. The new one counts from 1 again.
    let (mut prov, mut prx, _, _) = live_pair();
    prov.run(Entry::Event, |lua| lua.load("V:Set('next')").exec())
        .unwrap();
    cons.run(Entry::Event, |lua| exports::fired(lua, timer))
        .unwrap();
    let (watch, args) = next_invoke(&mut crx);
    assert_eq!(args, "[2]");
    let answer = serve_now(&mut prov, &mut prx, watch, &args).unwrap();
    assert!(
        answer.as_ref().unwrap().starts_with("@live 1 "),
        "{answer:?}"
    );
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, watch, answer.map_err(|code| failure(&code)))
    })
    .unwrap();
    assert_eq!(read(&mut cons, "return M:Get()"), "next");
    let Outgoing::Timer { id: timer, .. } = crx.try_recv().unwrap() else {
        panic!()
    };
    cons.run(Entry::Event, |lua| exports::fired(lua, timer))
        .unwrap();
    let (_, args) = next_invoke(&mut crx);
    assert_eq!(args, "[1]", "it now waits on the new provider");
}

#[test]
fn a_cancelled_call_makes_no_mirror() {
    let (mut prov, mut prx, mut cons, mut crx) = live_pair();
    cons.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):Get('prov').Branch() F:Cancel()")
            .exec()
    })
    .unwrap();
    let (id, args) = next_invoke(&mut crx);
    let answer = serve_now(&mut prov, &mut prx, id, &args).unwrap();
    cons.run(Entry::Event, |lua| {
        exports::answered(lua, id, answer.map_err(|code| failure(&code)))
    })
    .unwrap();
    cons.deliver();
    assert!(crx.try_recv().is_err(), "no mirror asks for changes");
}

#[test]
fn stale_takes_only_a_mirror() {
    let (mut vm, _rx) = make(&[]);
    for code in [
        "h7:GetService('Plugins'):Stale(h7.Root:Value(1))",
        "h7:GetService('Plugins'):Stale(nil)",
        "h7:GetService('Plugins'):Stale({})",
        "h7:GetService('Plugins').Stale(h7.Root:Value(1))",
    ] {
        let err = vm
            .run(Entry::Event, |lua| lua.load(code).exec())
            .unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{code}: {err}");
    }
}

#[test]
fn get_needs_a_dependency_and_its_calls_post_invoke() {
    let (mut vm, mut rx) = make(&["git"]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugins'):Get('other')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/dep_missing"), "{err}");
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):Get('git').Branch('x', 2)")
            .exec()
    })
    .unwrap();
    let Outgoing::Invoke {
        id,
        plugin,
        function,
        args,
        depth,
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (plugin.as_str(), function.as_str(), depth),
        ("git", "Branch", 0)
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&args).unwrap(),
        serde_json::json!(["x", 2])
    );
    vm.run(Entry::Event, |lua| {
        exports::answered(lua, id, Ok("\"main\"".into()))
    })
    .unwrap();
    let state: String = vm
        .run(Entry::Event, |lua| lua.load("return F:State()").eval())
        .unwrap();
    assert_eq!(state, "done");
}

#[test]
fn interface_calls_the_provider_the_host_finds_or_refuses_with_its_code() {
    let find: exports::FindInterface = Arc::new(|name: &str| match name {
        "status" => Ok("gitstatus".to_string()),
        "picker" => Err((
            codes::PLUGIN_EXPORT_MISSING,
            "no installed plugin provides picker".to_string(),
        )),
        _ => Err((
            codes::legacy::DEP_MISSING,
            format!("{name} is not under [uses] in plugin.toml"),
        )),
    });
    let (mut vm, mut rx) = make_found(&[], Budgets::default(), find);
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):Interface('status').Branch(1)")
            .exec()
    })
    .unwrap();
    let Outgoing::Invoke {
        plugin, function, ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (plugin.as_str(), function.as_str()),
        ("gitstatus", "Branch")
    );
    // A user of a missing interface gets the coded refusal.
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugins'):Interface('picker')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(
        err.to_string().contains("h7/plugin_export_missing"),
        "{err}"
    );
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugins'):Interface('other')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/dep_missing"), "{err}");
    assert!(err.to_string().contains("[uses]"), "{err}");
}

#[test]
fn a_method_call_on_the_proxy_sends_only_its_arguments_and_it_is_read_only() {
    let (mut vm, mut rx) = make(&["git"]);
    vm.run(Entry::Event, |lua| {
        lua.load("G = h7:GetService('Plugins'):Get('git') F = G:Branch('x')")
            .exec()
    })
    .unwrap();
    let Outgoing::Invoke { args, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&args).unwrap(),
        serde_json::json!(["x"])
    );
    let err = vm
        .run(Entry::Event, |lua| lua.load("G.Branch = 1").exec())
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    // An argument that cannot be copied is refused before anything is sent.
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("G.Branch(function() end)").exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(rx.try_recv().is_err());
}

#[test]
fn an_answer_that_is_not_json_fails_the_future() {
    let (mut vm, mut rx) = make(&["git"]);
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):Get('git').Branch()")
            .exec()
    })
    .unwrap();
    let Outgoing::Invoke { id, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    vm.run(Entry::Event, |lua| {
        exports::answered(lua, id, Ok("not json".into()))
    })
    .unwrap();
    let state: String = vm
        .run(Entry::Event, |lua| lua.load("return F:State()").eval())
        .unwrap();
    assert_eq!(state, "failed");
}

#[test]
fn serve_runs_the_function_and_answers_and_an_error_answers_call_failed() {
    let (mut vm, mut rx) = make(&[]);
    vm.run(Entry::Load, |lua| {
        lua.load(
            "h7:GetService('Plugins'):Export({ Add = function(a, b) return a + b end, Boom = function() error('x') end })",
        )
        .exec()
    })
    .unwrap();
    vm.run(Entry::Event, |lua| {
        exports::serve(lua, 7, "Add", "[2, 3]", 0)
    })
    .unwrap();
    vm.deliver();
    assert_eq!(
        rx.try_recv().unwrap(),
        Outgoing::Answer {
            id: 7,
            result: Ok("5".into())
        }
    );
    vm.run(Entry::Event, |lua| exports::serve(lua, 8, "Boom", "[]", 0))
        .unwrap();
    let faults = vm.deliver();
    let Outgoing::Answer {
        id: 8,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/plugin_call_failed");
    assert!(!e.next.is_empty(), "an answer error carries its next step");
    // The caller's error fails the call, not the provider.
    assert!(
        matches!(faults.as_slice(), [Fault::CallError(_)]),
        "{faults:?}"
    );
    assert!(faults.iter().all(|f| !f.counts()));
    // A refusal answers at once, without deliver.
    vm.run(Entry::Event, |lua| {
        exports::serve(lua, 9, "Missing", "[]", 0)
    })
    .unwrap();
    let Outgoing::Answer {
        id: 9,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/plugin_call_failed");
    assert!(!e.next.is_empty());
    vm.run(Entry::Event, |lua| exports::serve(lua, 10, "Add", "{}", 0))
        .unwrap();
    let Outgoing::Answer {
        id: 10,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/bad_argument");
    assert!(!e.next.is_empty());
}

#[test]
fn a_result_that_cannot_be_copied_answers_call_failed() {
    let (mut vm, mut rx) = make(&[]);
    vm.run(Entry::Load, |lua| {
        lua.load("h7:GetService('Plugins'):Export({ F = function() return function() end end })")
            .exec()
    })
    .unwrap();
    vm.run(Entry::Event, |lua| exports::serve(lua, 3, "F", "[]", 0))
        .unwrap();
    vm.deliver();
    let Outgoing::Answer {
        id: 3,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/plugin_call_failed");
    assert!(e.message.contains("function"), "{}", e.message);
}

#[test]
fn an_export_that_overruns_still_answers_and_counts_against_the_provider() {
    let budgets = Budgets {
        call: Duration::from_millis(50),
        ..Budgets::default()
    };
    let (mut vm, mut rx) = make_with(&[], budgets);
    vm.run(Entry::Load, |lua| {
        lua.load("h7:GetService('Plugins'):Export({ Spin = function() while true do end end })")
            .exec()
    })
    .unwrap();
    vm.run(Entry::Event, |lua| exports::serve(lua, 4, "Spin", "[]", 0))
        .unwrap();
    let faults = vm.deliver();
    let Outgoing::Answer {
        id: 4,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/plugin_call_failed");
    assert!(
        matches!(faults.as_slice(), [Fault::Timeout { .. }]),
        "{faults:?}"
    );
}

#[test]
fn nested_calls_carry_depth_and_the_eighth_level_is_a_cycle() {
    let (mut vm, mut rx) = make(&["git"]);
    // Hop awaits the inner call, so its answer is the inner result (a
    // Future itself does not copy as JSON).
    vm.run(Entry::Load, |lua| {
        lua.load(
            "h7:GetService('Plugins'):Export({ Hop = function() return h7:GetService('Plugins'):Get('git').Hop():Await() end })",
        )
        .exec()
    })
    .unwrap();
    vm.run(Entry::Event, |lua| exports::serve(lua, 1, "Hop", "[]", 3))
        .unwrap();
    assert!(
        rx.try_recv().is_err(),
        "serve queues the task; nothing runs before deliver"
    );
    vm.deliver();
    let Outgoing::Invoke {
        id: inner, depth, ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(depth, 4, "one deeper than the call being served");
    vm.run(Entry::Event, |lua| exports::serve(lua, 2, "Hop", "[]", 8))
        .unwrap();
    let Outgoing::Answer {
        id: 2,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/plugin_export_cycle");
    vm.run(Entry::Event, |lua| {
        exports::answered(lua, inner, Ok("\"done\"".into()))
    })
    .unwrap();
    vm.deliver();
    assert_eq!(
        rx.try_recv().unwrap(),
        Outgoing::Answer {
            id: 1,
            result: Ok("\"done\"".into())
        }
    );
}

#[test]
fn copies_refuse_functions_cycles_and_depth() {
    let lua = mlua::Lua::new();
    let f: mlua::Value = lua.load("return function() end").eval().unwrap();
    assert!(exports::copy_of(&f).is_err());
    let deep: mlua::Value = lua
        .load("local t = {} local c = t for i = 1, 40 do c.x = {} c = c.x end return t")
        .eval()
        .unwrap();
    assert!(
        exports::copy_of(&deep)
            .unwrap_err()
            .to_string()
            .contains("deep")
    );
    let cyc: mlua::Value = lua.load("local t = {} t.self = t return t").eval().unwrap();
    assert!(exports::copy_of(&cyc).is_err());
}

#[test]
fn the_copy_limit_holds_for_a_whole_export_not_each_key() {
    let (mut vm, _rx) = make(&[]);
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load(
                "local s = string.rep('x', 600 * 1024) h7:GetService('Plugins'):Export({ A = s, B = s })",
            )
            .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(err.to_string().contains("more than 1048576 bytes"), "{err}");
    let l = vm
        .run(Entry::Event, |lua| Ok(exports::listing(lua)))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&l.data).unwrap(),
        serde_json::json!({})
    );
}

#[test]
fn the_copy_limit_holds_for_all_the_arguments_of_one_call() {
    let (mut vm, mut rx) = make(&["git"]);
    // Each argument alone fits.
    vm.run(Entry::Event, |lua| {
        lua.load("S = string.rep('x', 600 * 1024) G = h7:GetService('Plugins'):Get('git') G.F(S)")
            .exec()
    })
    .unwrap();
    assert!(matches!(rx.try_recv().unwrap(), Outgoing::Invoke { .. }));
    let err = vm
        .run(Entry::Event, |lua| lua.load("G.F(S, S)").exec())
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(err.to_string().contains("more than 1048576 bytes"), "{err}");
    assert!(rx.try_recv().is_err(), "nothing is posted");
}

#[test]
fn an_answer_is_posted_even_when_the_backlog_is_full() {
    let (mut vm, mut rx) = make(&[]);
    vm.run(Entry::Load, |lua| {
        lua.load("h7:GetService('Plugins'):Export({ Add = function(a, b) return a + b end })")
            .exec()
    })
    .unwrap();
    // Fill the outbox (64) and the backlog: a new request is refused.
    let flooded = vm
        .run(Entry::Event, |lua| {
            for id in 0..(64 + BACKLOG as u64) {
                Outbox::post(lua, Outgoing::Close { id })?;
            }
            Ok(Outbox::post(lua, Outgoing::Close { id: u64::MAX }).is_err())
        })
        .unwrap();
    assert!(flooded, "past the backlog a request is refused");
    vm.run(Entry::Event, |lua| {
        exports::serve(lua, 7, "Add", "[2, 3]", 0)
    })
    .unwrap();
    vm.deliver();
    // A refusal answers past the cap too.
    vm.run(Entry::Event, |lua| {
        exports::serve(lua, 8, "Missing", "[]", 0)
    })
    .unwrap();
    let mut answers = Vec::new();
    let mut count = 0;
    loop {
        let waiting = vm.run(Entry::Event, Outbox::drain).unwrap();
        while let Ok(out) = rx.try_recv() {
            count += 1;
            if let Outgoing::Answer { id, result } = out {
                answers.push((id, result.map_err(|e| e.code)));
            }
        }
        if waiting == 0 {
            break;
        }
    }
    assert_eq!(count, 64 + BACKLOG + 2, "nothing is lost, answers last");
    assert_eq!(
        answers,
        [
            (7, Ok("5".to_string())),
            (8, Err("h7/plugin_call_failed".to_string()))
        ]
    );
}

#[test]
fn a_call_that_cannot_start_still_answers() {
    let budgets = Budgets {
        heap: 32 << 20,
        ..Budgets::default()
    };
    let (mut vm, mut rx) = make_with(&[], budgets);
    vm.run(Entry::Load, |lua| {
        lua.load("h7:GetService('Plugins'):Export({ Len = function(s) return #s end })")
            .exec()
    })
    .unwrap();
    // The argument does not fit in the provider's heap.
    let args = serde_json::json!(["x".repeat(48 << 20)]).to_string();
    let out = vm.run(Entry::Event, |lua| exports::serve(lua, 5, "Len", &args, 0));
    assert!(out.is_err(), "{out:?}");
    let Outgoing::Answer {
        id: 5,
        result: Err(e),
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(e.code, "h7/plugin_call_failed");
    assert!(!e.next.is_empty());
}

#[test]
fn export_is_refused_once_the_plugin_has_loaded() {
    let (mut vm, _rx) = make(&[]);
    vm.run(Entry::Load, |lua| {
        exports::loaded(lua);
        Ok(())
    })
    .unwrap();
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Plugins'):Export({ F = function() end })")
                .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    let l = vm
        .run(Entry::Event, |lua| Ok(exports::listing(lua)))
        .unwrap();
    assert!(l.functions.is_empty());
}

#[test]
fn a_proxy_key_that_is_not_a_string_is_a_coded_error() {
    let (mut vm, _rx) = make(&["git"]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("local _ = h7:GetService('Plugins'):Get('git')[true]")
                .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn a_call_from_a_coroutine_inside_a_call_task_carries_the_depth() {
    let (mut vm, mut rx) = make(&["git"]);
    vm.run(Entry::Load, |lua| {
        lua.load(
            "h7:GetService('Plugins'):Export({ Hop = function()
                local co = coroutine.create(function()
                    return h7:GetService('Plugins'):Get('git').Hop()
                end)
                local _, f = coroutine.resume(co)
                return f:Await()
            end })",
        )
        .exec()
    })
    .unwrap();
    vm.run(Entry::Event, |lua| exports::serve(lua, 1, "Hop", "[]", 2))
        .unwrap();
    vm.deliver();
    let Outgoing::Invoke { depth, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(depth, 3);
}

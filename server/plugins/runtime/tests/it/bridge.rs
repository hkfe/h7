#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use h7_plugins_runtime::bridge::{self, LocalFn};
use h7_plugins_runtime::future::{self, Failure};
use h7_plugins_runtime::outbox::{Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};
use h7_plugins_runtime::stream;
use h7_services_api::pb::common::{Reply, ServiceError, StreamClose, reply};
use prost::Message;

fn vm_with(
    allowed: &[&str],
    locals: Vec<(&'static str, LocalFn)>,
) -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    let allowed: BTreeSet<String> = allowed.iter().map(|s| s.to_string()).collect();
    let config =
        VmConfig::new(Budgets::default()).with_get_service(bridge::get_service(allowed, locals));
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, rx) = Outbox::channel(16);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    (vm, rx)
}

/// The next item that is not an event subscription (a declared service's
/// table subscribes to its events when it is built, decision 10).
fn next_call(rx: &mut tokio::sync::mpsc::Receiver<Outgoing>) -> Outgoing {
    loop {
        match rx.try_recv().unwrap() {
            Outgoing::Subscribe { .. } => continue,
            other => return other,
        }
    }
}

fn echo_local() -> LocalFn {
    Arc::new(|lua: &mlua::Lua, generated: Option<mlua::Table>| {
        let t = lua.create_table()?;
        t.set("HasGenerated", generated.is_some())?;
        Ok(t)
    })
}

#[test]
fn a_local_table_is_cached_and_an_unknown_name_is_nil() {
    let (mut vm, _rx) = vm_with(&[], vec![("UI", echo_local())]);
    let same: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('UI') == h7:GetService('UI')")
                .eval()
        })
        .unwrap();
    assert!(same);
    let nil: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('NoSuchThing') == nil")
                .eval()
        })
        .unwrap();
    assert!(nil);
    let has: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('UI').HasGenerated").eval()
        })
        .unwrap();
    assert!(!has);
}

#[test]
fn a_schema_service_not_declared_throws_service_undeclared() {
    // `Plugins` is a schema service (Task 9); the plugin did not declare it.
    let (mut vm, _rx) = vm_with(&[], vec![]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugins')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/service_undeclared"), "{err}");
}

#[test]
fn a_declared_schema_service_is_its_generated_table() {
    let (mut vm, _rx) = vm_with(&["Plugins"], vec![]);
    let kind: String = vm
        .run(Entry::Event, |lua| {
            lua.load("return type(h7:GetService('Plugins').List)")
                .eval()
        })
        .unwrap();
    assert_eq!(kind, "function");
}

#[test]
fn plugin_is_never_handed_out() {
    let (mut vm, _rx) = vm_with(&["Plugin"], vec![]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugin')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/service_undeclared"), "{err}");
    assert!(err.to_string().contains("never handed to plugins"), "{err}");
}

#[test]
fn a_call_posts_the_request_and_its_reply_settles_the_future() {
    let (mut vm, mut rx) = vm_with(&["Plugins"], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):List(); S = F:State()")
            .exec()
    })
    .unwrap();
    let Outgoing::Call {
        id,
        service,
        method,
        ..
    } = next_call(&mut rx)
    else {
        panic!("not a call")
    };
    assert_eq!((service, method), ("plugins", "list"));
    let state: String = vm
        .run(Entry::Event, |lua| lua.load("return S").eval())
        .unwrap();
    assert_eq!(state, "pending");
    let ok = Reply {
        result: Some(reply::Result::Ok(Vec::new())),
        taint: 0,
    }
    .encode_to_vec();
    vm.run(Entry::Event, |lua| bridge::reply(lua, id, &ok))
        .unwrap();
    let state: String = vm
        .run(Entry::Event, |lua| lua.load("return F:State()").eval())
        .unwrap();
    assert_eq!(state, "done");
    vm.run(Entry::Event, |lua| {
        lua.load("V = nil; F:Then(function(v) V = v end)").exec()
    })
    .unwrap();
    vm.deliver();
    let kind: String = vm
        .run(Entry::Event, |lua| lua.load("return type(V)").eval())
        .unwrap();
    assert_eq!(kind, "table", "the Future settles with the decoded reply");
}

#[test]
fn a_failed_reply_fails_the_future_with_code_message_and_next() {
    let (mut vm, mut rx) = vm_with(&["Plugins"], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):Reload('x')").exec()
    })
    .unwrap();
    let Outgoing::Call { id, .. } = next_call(&mut rx) else {
        panic!()
    };
    let err = ServiceError {
        code: "h7/plugin_unknown".into(),
        message: "no plugin is named x".into(),
        next: "/plugin list".into(),
        cause: String::new(),
        details: Vec::new(),
        problem: None,
    };
    let bytes = Reply {
        result: Some(reply::Result::Error(err)),
        taint: 0,
    }
    .encode_to_vec();
    vm.run(Entry::Event, |lua| bridge::reply(lua, id, &bytes))
        .unwrap();
    let state: String = vm
        .run(Entry::Event, |lua| lua.load("return F:State()").eval())
        .unwrap();
    assert_eq!(state, "failed");
    // The error a waiting task gets is { code, message, next }.
    vm.run(Entry::Event, |lua| {
        lua.load("E = nil; F:Then(function(_, err) E = err end)")
            .exec()
    })
    .unwrap();
    vm.deliver();
    let got: (String, String) = vm
        .run(Entry::Event, |lua| lua.load("return E.code, E.next").eval())
        .unwrap();
    assert_eq!(
        got,
        ("h7/plugin_unknown".to_string(), "/plugin list".to_string())
    );
}

#[test]
fn awaiting_outside_a_task_says_not_async() {
    let (mut vm, _rx) = vm_with(&[], vec![]);
    vm.run(Entry::Event, |lua| {
        let f = future::pending(lua, 99)?;
        lua.globals().set("F", f)
    })
    .unwrap();
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return F:Await()").eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/not_async"), "{err}");
}

#[test]
fn a_full_outbox_makes_calls_wait_not_fail() {
    // vm_with's outbox holds 16 items: 6 event subscriptions (one per
    // Plugins event) and 10 calls; the other 10 calls wait in the backlog.
    let (mut vm, mut rx) = vm_with(&["Plugins"], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.load("FS = {} for i = 1, 20 do FS[i] = h7:GetService('Plugins'):List() end")
            .exec()
    })
    .unwrap();
    let mut sent = 0;
    while rx.try_recv().is_ok() {
        sent += 1;
    }
    assert_eq!(sent, 16);
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(future::in_flight(lua)))
            .unwrap(),
        20,
        "every call has its Future"
    );
    assert_eq!(vm.run(Entry::Event, Outbox::drain).unwrap(), 0);
    let mut late = 0;
    while rx.try_recv().is_ok() {
        late += 1;
    }
    assert_eq!(late, 10);
    vm.run(Entry::Event, |lua| {
        future::settle(
            lua,
            1,
            Err(Failure {
                code: "h7/cancelled".into(),
                message: "x".into(),
                next: String::new(),
            }),
        )
    })
    .unwrap();
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(future::in_flight(lua)))
            .unwrap(),
        19
    );
}

#[test]
fn a_stream_queues_items_then_ends() {
    let (mut vm, _rx) = vm_with(&[], vec![]);
    fn decode(lua: &mlua::Lua, b: &[u8]) -> mlua::Result<mlua::MultiValue> {
        Ok(mlua::MultiValue::from_vec(vec![mlua::Value::String(
            lua.create_string(b)?,
        )]))
    }
    vm.run(Entry::Event, |lua| {
        let s = stream::open(lua, 5, decode)?;
        lua.globals().set("S", s)?;
        let chunk = Reply {
            result: Some(reply::Result::Ok(b"a".to_vec())),
            taint: 0,
        }
        .encode_to_vec();
        bridge::chunk(lua, 5, &chunk)?;
        bridge::close(
            lua,
            5,
            &StreamClose {
                error: None,
                taint: 0,
            }
            .encode_to_vec(),
        )
    })
    .unwrap();
    let (first, done): (String, bool) = vm
        .run(Entry::Event, |lua| {
            lua.load("local a = S:Next(); local b, e = S:Next(); return a, b == nil and e == nil")
                .eval()
        })
        .unwrap();
    assert_eq!((first.as_str(), done), ("a", true));
}

#[test]
fn a_stream_nobody_reads_ends_with_stream_overrun_and_closes_instead_of_dropping() {
    let (mut vm, mut rx) = vm_with(&[], vec![]);
    fn decode(lua: &mlua::Lua, b: &[u8]) -> mlua::Result<mlua::MultiValue> {
        Ok(mlua::MultiValue::from_vec(vec![mlua::Value::String(
            lua.create_string(b)?,
        )]))
    }
    vm.run(Entry::Event, |lua| {
        lua.globals().set("S", stream::open(lua, 5, decode)?)?;
        let chunk = Reply {
            result: Some(reply::Result::Ok(b"a".to_vec())),
            taint: 0,
        }
        .encode_to_vec();
        for _ in 0..=stream::STREAM_QUEUE {
            bridge::chunk(lua, 5, &chunk)?;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 5 });
    let (items, code): (i64, String) = vm
        .run(Entry::Event, |lua| lua.load("local n = 0 while true do local v, e = S:Next() if v == nil then return n, e.code end n += 1 end").eval())
        .unwrap();
    assert_eq!(
        (items, code.as_str()),
        (stream::STREAM_QUEUE as i64, "h7/stream_overrun")
    );
}

#[test]
fn a_declared_services_events_are_subscribed_once_and_fire_their_signals() {
    let (mut vm, mut rx) = vm_with(&["Plugins"], vec![]);
    vm.run(Entry::Event, |lua| lua.load(
        "N = nil; STOPS = 0; h7:GetService('Plugins').Started:Connect(function(name) N = name end); h7:GetService('Plugins').Stopped:Connect(function() STOPS += 1 end)"
    ).exec()).unwrap();
    let mut subs = Vec::new();
    while let Ok(out) = rx.try_recv() {
        subs.push(out);
    }
    assert_eq!(
        subs,
        [
            Outgoing::Subscribe {
                service: "plugins",
                event: "health_set"
            },
            Outgoing::Subscribe {
                service: "plugins",
                event: "panel_removed"
            },
            Outgoing::Subscribe {
                service: "plugins",
                event: "panel_set"
            },
            Outgoing::Subscribe {
                service: "plugins",
                event: "refused"
            },
            Outgoing::Subscribe {
                service: "plugins",
                event: "started"
            },
            Outgoing::Subscribe {
                service: "plugins",
                event: "stopped"
            },
        ],
        "one subscription per event, and the cached table does not subscribe again"
    );
    let started = h7_services_api::pb::plugins::StartedEvent {
        name: "git".into(),
        version: "1.0.0".into(),
        runs: "home".into(),
        trust: None,
    };
    vm.run(Entry::Event, |lua| {
        bridge::event(lua, "plugins", "stopped", b"")
    })
    .unwrap();
    vm.run(Entry::Event, |lua| {
        bridge::event(lua, "plugins", "started", &started.encode_to_vec())
    })
    .unwrap();
    vm.run(Entry::Event, |lua| {
        bridge::event(lua, "plugins", "no_such_event", b"")
    })
    .unwrap();
    vm.deliver();
    let (n, stops): (String, i64) = vm
        .run(Entry::Event, |lua| lua.load("return N, STOPS").eval())
        .unwrap();
    assert_eq!(
        (n.as_str(), stops),
        ("git", 1),
        "each event fired its own signal once"
    );
}

fn bytes_item(lua: &mlua::Lua, b: &[u8]) -> mlua::Result<mlua::MultiValue> {
    Ok(mlua::MultiValue::from_vec(vec![mlua::Value::String(
        lua.create_string(b)?,
    )]))
}

fn ok_reply(body: &[u8]) -> Vec<u8> {
    Reply {
        result: Some(reply::Result::Ok(body.to_vec())),
        taint: 0,
    }
    .encode_to_vec()
}

#[test]
fn a_local_gets_the_generated_table_when_allowed() {
    let (mut vm, _rx) = vm_with(&["Plugins"], vec![("Plugins", echo_local())]);
    let has: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Plugins').HasGenerated")
                .eval()
        })
        .unwrap();
    assert!(has);
}

#[test]
fn get_service_without_a_colon_or_with_a_non_string_name_is_a_bad_argument() {
    let (mut vm, _rx) = vm_with(&[], vec![("UI", echo_local())]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7.GetService('UI')").eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("h7/bad_argument: call h7:GetService with a colon"),
        "{err}"
    );
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService({})").eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(err.to_string().contains("not a table"), "{err}");
}

#[test]
fn a_cancelled_call_drops_its_decoder_and_ignores_a_late_reply() {
    let (mut vm, mut rx) = vm_with(&["Plugins"], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Plugins'):List()").exec()
    })
    .unwrap();
    let Outgoing::Call { id, .. } = next_call(&mut rx) else {
        panic!("not a call")
    };
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(bridge::awaiting(lua)))
            .unwrap(),
        1
    );
    vm.run(Entry::Event, |lua| lua.load("F:Cancel()").exec())
        .unwrap();
    let counts = vm
        .run(Entry::Event, |lua| {
            Ok((future::in_flight(lua), bridge::awaiting(lua)))
        })
        .unwrap();
    assert_eq!(counts, (0, 0), "no Future and no decoder is left behind");
    vm.run(Entry::Event, |lua| bridge::reply(lua, id, &ok_reply(b"")))
        .unwrap();
    // A reply to an id that was never sent is ignored too.
    vm.run(Entry::Event, |lua| bridge::reply(lua, 4242, &ok_reply(b"")))
        .unwrap();
    let state: String = vm
        .run(Entry::Event, |lua| lua.load("return F:State()").eval())
        .unwrap();
    assert_eq!(state, "cancelled");
}

#[test]
fn a_call_in_a_vm_without_the_bridge_state_posts_nothing() {
    use h7_services_api::luau::LuauBridge;
    // No `with_get_service`: the VM has no bridge state.
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    let (outbox, mut rx) = Outbox::channel(16);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    let info = h7_services_api::registry::method("plugins", "list").unwrap();
    let err = vm
        .run(Entry::Event, |lua| {
            bridge::Bridge.call(lua, info, Vec::new(), bytes_item)
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/internal"), "{err}");
    assert!(rx.try_recv().is_err(), "the call did not go out");
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(future::in_flight(lua)))
            .unwrap(),
        0
    );
}

#[test]
fn then_on_a_settled_future_runs_each_handler_once() {
    let (mut vm, mut rx) = vm_with(&["Plugins"], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.load("A = 0; B = 0; F = h7:GetService('Plugins'):List(); F:Then(function() A += 1 end)")
            .exec()
    })
    .unwrap();
    let Outgoing::Call { id, .. } = next_call(&mut rx) else {
        panic!("not a call")
    };
    vm.run(Entry::Event, |lua| bridge::reply(lua, id, &ok_reply(b"")))
        .unwrap();
    for _ in 0..2 {
        vm.run(Entry::Event, |lua| {
            lua.load("F:Then(function() B += 1 end)").exec()
        })
        .unwrap();
        vm.deliver();
    }
    let counts: (i64, i64) = vm
        .run(Entry::Event, |lua| lua.load("return A, B").eval())
        .unwrap();
    assert_eq!(counts, (1, 2));
}

#[test]
fn closing_a_stream_posts_one_close_and_ignores_later_chunks() {
    let (mut vm, mut rx) = vm_with(&[], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.globals().set("S", stream::open(lua, 7, bytes_item)?)?;
        lua.load("S:Close(); S:Close()").exec()?;
        bridge::chunk(lua, 7, &ok_reply(b"a"))
    })
    .unwrap();
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 7 });
    assert!(rx.try_recv().is_err(), "the second Close posts nothing");
    let done: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("local a, e = S:Next(); return a == nil and e == nil")
                .eval()
        })
        .unwrap();
    assert!(done, "the late chunk was ignored");
}

#[test]
fn a_stream_item_that_does_not_decode_ends_the_stream_with_internal() {
    fn bad(_: &mlua::Lua, _: &[u8]) -> mlua::Result<mlua::MultiValue> {
        Err(mlua::Error::runtime("nope"))
    }
    let (mut vm, _rx) = vm_with(&[], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.globals().set("S", stream::open(lua, 9, bad)?)?;
        bridge::chunk(lua, 9, &ok_reply(b"a"))
    })
    .unwrap();
    let code: String = vm
        .run(Entry::Event, |lua| {
            lua.load("local a, e = S:Next(); return e.code").eval()
        })
        .unwrap();
    assert_eq!(code, "h7/internal");
}

#[test]
fn an_addressed_call_goes_to_the_address_given_to_at() {
    // G4: a plugin acts on one thread at its own address.
    let (mut vm, mut rx) = vm_with(&["Thread"], vec![]);
    vm.run(Entry::Event, |lua| {
        lua.load("F = h7:GetService('Thread'):At('h7://you/laptop/thread/t1'):Rename('notes')")
            .exec()
    })
    .unwrap();
    let Ok(Outgoing::Call {
        service,
        method,
        at,
        request,
        ..
    }) = rx.try_recv()
    else {
        panic!("not a call, or the table subscribed to thread events")
    };
    assert_eq!((service, method), ("thread", "rename"));
    assert_eq!(at.as_deref(), Some("h7://you/laptop/thread/t1"));
    let req = h7_services_api::pb::thread::RenameRequest::decode(request.as_slice()).unwrap();
    assert_eq!(req.title, "notes");
}

#[test]
fn an_addressed_service_without_at_throws_naming_at() {
    let (mut vm, mut rx) = vm_with(&["Thread"], vec![]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Thread'):Rename('notes')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(
        err.to_string().contains("Thread:At(address):Rename"),
        "{err}"
    );
    assert!(rx.try_recv().is_err(), "nothing was sent");
}

#[test]
fn at_takes_a_non_empty_address_with_a_colon() {
    let (mut vm, _rx) = vm_with(&["Thread"], vec![]);
    for code in [
        "return h7:GetService('Thread'):At('')",
        "return h7:GetService('Thread'):At(3)",
        "return h7:GetService('Thread').At('h7://you/laptop/thread/t1')",
    ] {
        let err = vm
            .run(Entry::Event, |lua| lua.load(code).eval::<mlua::Value>())
            .unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{code}: {err}");
    }
}

#[test]
fn an_undeclared_addressed_service_throws_service_undeclared() {
    let (mut vm, _rx) = vm_with(&[], vec![]);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Thread')")
                .eval::<mlua::Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/service_undeclared"), "{err}");
}

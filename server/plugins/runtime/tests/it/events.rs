#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `Threads.Events` (plugin API v3 8.5): the runtime's half. The host's
//! filter and its reads are tested in h7-plugins-host and through the
//! plugin test harness (`h:Emit(thread, kind, body)`).

use std::collections::BTreeSet;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::events::{self, BEHIND, BUSY};
use h7_plugins_runtime::future;
use h7_plugins_runtime::outbox::{CallId, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};
use h7_services_api::pb::thread::{BackendSwappedEvent, TextEvent};
use h7_services_api::pb::threads::ThreadEvent;
use prost::Message;
use tokio::sync::mpsc::Receiver;

const THREAD: &str = "h7://you/laptop/thread/t1";

fn vm() -> (Vm, Receiver<Outgoing>) {
    let allowed: BTreeSet<String> = ["Threads".to_string()].into();
    let locals = vec![("Threads", events::threads_local())];
    let config =
        VmConfig::new(Budgets::default()).with_get_service(bridge::get_service(allowed, locals));
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, rx) = Outbox::channel(4096);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    (vm, rx)
}

fn exec(vm: &mut Vm, code: &str) {
    vm.run(Entry::Event, |lua| lua.load(code).exec()).unwrap();
}

fn eval<T: mlua::FromLuaMulti>(vm: &mut Vm, code: &str) -> T {
    vm.run(Entry::Event, |lua| lua.load(code).eval()).unwrap()
}

/// The connection ids the VM asked the host for, with their filters.
fn connects(rx: &mut Receiver<Outgoing>) -> Vec<(CallId, Vec<String>, Option<String>)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::ThreadEvents { id, kinds, thread } = o {
            out.push((id, kinds, thread));
        }
    }
    out
}

fn offs(rx: &mut Receiver<Outgoing>) -> Vec<CallId> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::ThreadEventsOff { id } = o {
            out.push(id);
        }
    }
    out
}

fn event(seq: u64, turn: Option<u64>, kind: &str, backend: &str, body: Vec<u8>) -> Vec<u8> {
    ThreadEvent {
        thread: THREAD.into(),
        seq,
        turn,
        kind: kind.into(),
        at_ms: 1_000 + seq,
        backend: Some(backend.into()),
        body,
    }
    .encode_to_vec()
}

fn text(s: &str) -> Vec<u8> {
    TextEvent {
        text: s.into(),
        origin: None,
    }
    .encode_to_vec()
}

fn deliver(vm: &mut Vm, id: CallId, bytes: Vec<u8>) {
    vm.run(Entry::Event, move |lua| events::deliver(lua, id, &bytes))
        .unwrap();
}

#[test]
fn connect_asks_the_host_for_the_kinds_and_the_thread() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        &format!(
            "C = h7:GetService('Threads').Events:Connect({{ Kinds = {{ 'text', 'thread.turn_ended', 'text' }}, Thread = '{THREAD}' }}, function() end)"
        ),
    );
    let asked = connects(&mut rx);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, ["thread.text", "thread.turn_ended"]);
    assert_eq!(asked[0].2.as_deref(), Some(THREAD));
    assert!(eval::<bool>(&mut vm, "return C.Connected"));
    // The generated calls are still there.
    assert_eq!(
        eval::<String>(&mut vm, "return type(h7:GetService('Threads').Transcript)"),
        "function"
    );
}

#[test]
fn an_unknown_kind_or_a_bad_filter_is_refused() {
    let (mut vm, _rx) = vm();
    for code in [
        "h7:GetService('Threads').Events:Connect({ Kinds = { 'no_such_kind' } }, function() end)",
        "h7:GetService('Threads').Events:Connect('text', function() end)",
        "h7:GetService('Threads').Events:Connect({}, nil)",
        "h7:GetService('Threads').Events.Connect({}, function() end)",
    ] {
        let err = vm
            .run(Entry::Event, |lua| lua.load(code).exec())
            .unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{code}: {err}");
    }
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(events::open(lua))).unwrap(),
        0
    );
}

#[test]
fn a_delivered_event_has_its_body_decoded_and_its_stamps() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "Seen = {}
        h7:GetService('Threads').Events:Connect({}, function(ev)
            table.insert(Seen, ev)
        end)",
    );
    let id = connects(&mut rx)[0].0;
    deliver(
        &mut vm,
        id,
        event(3, Some(2), "thread.text", "claude", text("hello")),
    );
    let swapped = BackendSwappedEvent {
        backend: "codex".into(),
        from: "claude".into(),
        model: None,
        mode: None,
        fresh: None,
    }
    .encode_to_vec();
    deliver(
        &mut vm,
        id,
        event(5, None, "thread.backend_swapped", "codex", swapped),
    );
    deliver(
        &mut vm,
        id,
        event(7, Some(6), "thread.text", "codex", text("again")),
    );
    assert!(vm.deliver().is_empty());
    let got: String = eval(
        &mut vm,
        "local out = {}
        for _, ev in Seen do
            local body = if ev.Kind == 'thread.text' then ev.Body.Text else ev.Body.From .. '>' .. ev.Body.Backend
            table.insert(out, string.format('%s %d %s %s %s %d %s', ev.Thread, ev.Seq, tostring(ev.Turn), ev.Kind, ev.Backend, ev.AtMs, body))
        end
        return table.concat(out, '\\n')",
    );
    assert_eq!(
        got,
        format!(
            "{THREAD} 3 2 thread.text claude 1003 hello\n{THREAD} 5 nil thread.backend_swapped codex 1005 claude>codex\n{THREAD} 7 6 thread.text codex 1007 again"
        )
    );
}

#[test]
fn a_body_that_does_not_decode_is_internal_and_runs_nothing() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "Ran = 0
        h7:GetService('Threads').Events:Connect({}, function() Ran += 1 end)",
    );
    let id = connects(&mut rx)[0].0;
    let err = vm
        .run(Entry::Event, |lua| {
            events::deliver(
                lua,
                id,
                &event(1, None, "thread.text", "x", vec![0xff, 0xff]),
            )
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/internal"), "{err}");
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return Ran"), 0);
}

#[test]
fn disconnect_tells_the_host_and_later_events_are_dropped() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "Ran = 0
        C = h7:GetService('Threads').Events:Connect({}, function() Ran += 1 end)",
    );
    let id = connects(&mut rx)[0].0;
    exec(&mut vm, "C:Disconnect(); C:Disconnect()");
    assert_eq!(offs(&mut rx), [id]);
    assert!(!eval::<bool>(&mut vm, "return C.Connected"));
    deliver(
        &mut vm,
        id,
        event(1, None, "thread.text", "x", text("late")),
    );
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return Ran"), 0);
}

#[test]
fn a_slow_subscriber_is_closed_busy_with_its_last_seq_and_can_connect_again() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "Ran = 0
        Err = nil
        local function connect()
            return h7:GetService('Threads').Events:Connect({ Kinds = { 'text' } }, function() Ran += 1 end,
                function(code, last, message) Err = { code, last, message } end)
        end
        Connect = connect
        C = connect()",
    );
    let id = connects(&mut rx)[0].0;
    // Nothing runs the handlers meanwhile: they fall behind.
    let behind = BEHIND as u64;
    for seq in 1..=behind + 5 {
        deliver(&mut vm, id, event(seq, None, "thread.text", "x", text("t")));
    }
    assert_eq!(offs(&mut rx), [id]);
    // Every event queued before the close still runs, then the error.
    for _ in 0..4 {
        vm.deliver();
    }
    assert_eq!(eval::<u64>(&mut vm, "return Ran"), behind);
    let (code, last): (String, u64) = eval(&mut vm, "return Err[1], Err[2]");
    assert_eq!(code, BUSY);
    assert_eq!(last, behind);
    assert!(eval::<String>(&mut vm, "return Err[3]").contains("Transcript"));
    assert!(!eval::<bool>(&mut vm, "return C.Connected"));
    // It may connect again.
    exec(&mut vm, "C = Connect()");
    let again = connects(&mut rx);
    assert_eq!(again.len(), 1);
    assert_ne!(again[0].0, id);
    deliver(
        &mut vm,
        again[0].0,
        event(behind + 6, None, "thread.text", "x", text("t")),
    );
    vm.deliver();
    assert_eq!(eval::<u64>(&mut vm, "return Ran"), behind + 1);
}

#[test]
fn the_host_closes_a_connection_with_the_scope_it_lacks() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "Err = nil
        C = h7:GetService('Threads').Events:Connect({}, function() end,
            function(code, last, message) Err = { code, last, message } end)",
    );
    let id = connects(&mut rx)[0].0;
    vm.run(Entry::Event, |lua| {
        events::closed(
            lua,
            id,
            "h7/tool_not_granted",
            "Threads.Events needs the threads:read scope",
        )
    })
    .unwrap();
    vm.deliver();
    let (code, last, message): (String, u64, String) =
        eval(&mut vm, "return Err[1], Err[2], Err[3]");
    assert_eq!(code, "h7/tool_not_granted");
    assert_eq!(last, 0);
    assert!(message.contains("threads:read"), "{message}");
    assert!(!eval::<bool>(&mut vm, "return C.Connected"));
}

#[test]
fn a_lost_subscription_closes_every_connection() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "Codes = {}
        for i = 1, 2 do
            h7:GetService('Threads').Events:Connect({}, function() end,
                function(code) table.insert(Codes, code) end)
        end",
    );
    let ids: Vec<CallId> = connects(&mut rx).into_iter().map(|c| c.0).collect();
    assert_eq!(ids.len(), 2);
    vm.run(Entry::Event, |lua| {
        events::closed_all(lua, BUSY, "fell behind")
    })
    .unwrap();
    vm.deliver();
    assert_eq!(
        eval::<String>(&mut vm, "return table.concat(Codes, ',')"),
        format!("{BUSY},{BUSY}")
    );
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(events::open(lua))).unwrap(),
        0
    );
}

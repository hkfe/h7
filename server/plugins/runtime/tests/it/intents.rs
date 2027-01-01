//! Intents in the VM (contract spec 5.4): what each Luau call sends, a
//! handler's reply, late and missing replies, the caller through
//! `Tasks:Spawn` and button handlers, asks, and mounts per window.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::outbox::{AnswerError, MountOut, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::ui::intent::{self, AskOutcome, Call};
use h7_plugins_runtime::ui::{self, Acted};
use h7_plugins_runtime::{future, tasks};
use h7_services_api::pb::intents as i;

type Rx = tokio::sync::mpsc::Receiver<Outgoing>;

fn vm() -> (Vm, Rx) {
    let locals: Vec<(&'static str, bridge::LocalFn)> = vec![
        ("UI", Arc::new(ui::ui_table)),
        ("Input", Arc::new(ui::input_table)),
        ("Tasks", Arc::new(tasks::tasks_table)),
    ];
    let config = VmConfig::new(Budgets::default())
        .with_get_service(bridge::get_service(Default::default(), locals));
    let mut vm = Vm::new("git", config).unwrap();
    let (outbox, rx) = Outbox::channel(64);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    load(
        &mut vm,
        r#"
        UI = h7:GetService("UI")
        Input = h7:GetService("Input")
        Tasks = h7:GetService("Tasks")
    "#,
    );
    (vm, rx)
}

fn load(vm: &mut Vm, src: &str) {
    vm.run(Entry::Load, |lua| lua.load(src).exec()).unwrap();
}

fn eval<T: mlua::FromLua + Send + 'static>(vm: &mut Vm, src: &str) -> T {
    let src = src.to_string();
    vm.run(Entry::Event, move |lua| lua.load(&src).eval())
        .unwrap()
}

fn caller(token: &str) -> i::Caller {
    i::Caller {
        kind: i::CallerKind::Window as i32,
        client: Some(client(token)),
        thread: None,
        token: token.into(),
    }
}

fn client(token: &str) -> String {
    format!("h7://you/laptop/client/{token}")
}

fn call(token: Option<&str>, request: Option<&str>) -> Call<'static> {
    Call {
        thread: None,
        caller: token.map(caller),
        request: request.map(String::from),
    }
}

fn command(vm: &mut Vm, name: &str, call: Call<'static>) -> Result<i::CommandReply, Fault> {
    let name = name.to_string();
    vm.run(Entry::Key, move |lua| ui::run_command(lua, &name, "", call))
        .map(|r| r.expect("a handler"))
}

/// Delivers until nothing is queued.
fn deliver_all(vm: &mut Vm) -> Vec<Fault> {
    let mut faults = Vec::new();
    for _ in 0..64 {
        faults.extend(vm.deliver());
        if !vm.has_work() {
            return faults;
        }
    }
    panic!("still work after 64 deliveries");
}

/// Every intent posted so far, with its target.
fn emitted(rx: &mut Rx) -> Vec<(i::Intent, i::Target)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Emit { intent, target } = o {
            out.push((*intent, target));
        }
    }
    out
}

fn kind(it: &i::Intent) -> i::IntentKind {
    it.kind()
}

fn to(token: &str) -> i::Target {
    i::Target {
        caller: Some(token.into()),
        all: false,
    }
}

fn reply_text(it: &i::Intent) -> &str {
    &it.reply.as_ref().expect("a reply").text
}

#[test]
fn each_call_in_a_handler_rides_the_reply_in_order() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("go", function(inv)
            inv:Open("status")
            inv:Focus({ Thread = "h7://you/laptop/thread/t1" })
            UI:Close({ Picker = "model" })
            inv:Notify("saved", "ok")
            UI:Notify("later", { Group = "g", TtlMs = 90000 })
            UI:Open("settings")
        end)
    "#,
    );
    let reply = command(&mut vm, "go", call(Some("t1"), Some("r1"))).unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Handled);
    assert_eq!(reply.request, "r1");
    let kinds: Vec<i::IntentKind> = reply.intents.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            i::IntentKind::Open,
            i::IntentKind::Focus,
            i::IntentKind::Close,
            i::IntentKind::Notify,
            i::IntentKind::Notify,
            i::IntentKind::Open,
        ]
    );
    let view = |n: usize| reply.intents[n].view.clone().unwrap();
    assert_eq!(view(0).kind(), i::ViewKind::Mount);
    assert_eq!(view(0).mount.as_deref(), Some("status"));
    assert_eq!(view(0).plugin, None, "the host stamps the plugin");
    assert_eq!(view(1).kind(), i::ViewKind::Thread);
    assert_eq!(view(1).thread.as_deref(), Some("h7://you/laptop/thread/t1"));
    assert_eq!(view(2).kind(), i::ViewKind::Picker);
    assert_eq!(view(2).option.as_deref(), Some("model"));
    assert_eq!(view(5).kind(), i::ViewKind::Settings);
    let note = |n: usize| reply.intents[n].note.clone().unwrap();
    assert_eq!(
        (note(3).text.as_str(), note(3).tone(), note(3).ttl_ms),
        ("saved", i::Tone::Ok, 0)
    );
    assert_eq!(note(4).group.as_deref(), Some("g"));
    assert_eq!(note(4).ttl_ms, intent::MAX_TTL_MS, "clamped");
    assert!(emitted(&mut rx).is_empty(), "nothing went out on its own");
}

#[test]
fn the_return_value_is_the_reply() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("saved", function() return "Saved" end)
        Input:Command("warn", function() return { Text = "careful", Tone = "warn" } end)
        Input:Command("quiet", function() end)
        Input:Key("toggle", function(inv) return "key " .. inv.Args .. "!" end)
    "#,
    );
    let reply = command(&mut vm, "saved", call(Some("t1"), None)).unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Handled);
    assert_eq!(reply.intents.len(), 1);
    assert_eq!(kind(&reply.intents[0]), i::IntentKind::Reply);
    assert_eq!(reply_text(&reply.intents[0]), "Saved");
    let warn = command(&mut vm, "warn", call(None, None)).unwrap();
    let r = warn.intents[0].reply.clone().unwrap();
    assert_eq!((r.text.as_str(), r.tone()), ("careful", i::Tone::Warn));
    let quiet = command(&mut vm, "quiet", call(None, Some("r2"))).unwrap();
    assert_eq!(quiet.outcome(), i::Outcome::Handled);
    assert!(quiet.intents.is_empty());
    let key = vm
        .run(Entry::Key, |lua| {
            ui::run_key(lua, "toggle", Call::default())
        })
        .unwrap()
        .unwrap();
    assert_eq!(reply_text(&key.intents[0]), "key !");
}

#[test]
fn a_late_reply_makes_the_outcome_pending_and_goes_out_with_the_request() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("slow", function(inv)
            Tasks:Spawn(function()
                inv:Reply({ Text = "done", Tone = "ok" })
            end)
        end)
    "#,
    );
    let reply = command(&mut vm, "slow", call(Some("t1"), Some("r1"))).unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Pending);
    assert_eq!(reply.request, "r1");
    assert!(reply.intents.is_empty());
    assert!(deliver_all(&mut vm).is_empty());
    let out = emitted(&mut rx);
    assert_eq!(out.len(), 1, "{out:?}");
    let (it, target) = &out[0];
    assert_eq!(kind(it), i::IntentKind::Reply);
    assert_eq!(reply_text(it), "done");
    assert_eq!(it.request.as_deref(), Some("r1"));
    assert_eq!(*target, to("t1"));
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(intent::pending_replies(lua)))
            .unwrap(),
        0
    );
}

#[test]
fn a_reply_that_never_comes_closes_with_command_unhandled() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("stuck", function(inv)
            Tasks:Sleep(1e9):Await()
            inv:Reply("too late")
        end)
    "#,
    );
    let reply = command(&mut vm, "stuck", call(Some("t1"), Some("r9"))).unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Pending);
    let expired = vm
        .run(Entry::Event, |lua| intent::expire(lua, "r9"))
        .unwrap();
    assert!(expired);
    let out = emitted(&mut rx);
    let (it, target) = out
        .iter()
        .find(|(it, _)| kind(it) == i::IntentKind::Reply)
        .expect("the closing reply");
    let r = it.reply.clone().unwrap();
    assert_eq!(r.tone(), i::Tone::Error);
    assert_eq!(r.code.as_deref(), Some("h7/plugin_command_unhandled"));
    assert_eq!(it.request.as_deref(), Some("r9"));
    assert_eq!(*target, to("t1"));
    assert!(
        !vm.run(Entry::Event, |lua| intent::expire(lua, "r9"))
            .unwrap(),
        "closed once"
    );
}

#[test]
fn with_no_request_a_late_reply_goes_out_alone() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("slow", function(inv)
            Tasks:Spawn(function() inv:Reply("done") end)
        end)
    "#,
    );
    let reply = command(&mut vm, "slow", call(Some("t1"), None)).unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Handled);
    deliver_all(&mut vm);
    let out = emitted(&mut rx);
    assert_eq!(out.len(), 1);
    assert_eq!(reply_text(&out[0].0), "done");
    assert_eq!(out[0].0.request, None);
}

#[test]
fn returning_nothing_while_a_task_runs_closes_with_no_text() {
    // dispatch and worktrees do this: the work goes on in a task and
    // nobody calls inv:Reply. That is handled, not an error (spec 5.4).
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("work", function(inv)
            Tasks:Spawn(function() Tasks:Sleep(1e9):Await() end)
        end)
    "#,
    );
    let reply = command(&mut vm, "work", call(Some("t1"), Some("r2"))).unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Pending, "the task may reply");
    assert!(
        vm.run(Entry::Event, |lua| intent::expire(lua, "r2"))
            .unwrap()
    );
    let out = emitted(&mut rx);
    let replies: Vec<_> = out
        .iter()
        .filter(|(it, _)| kind(it) == i::IntentKind::Reply)
        .collect();
    assert_eq!(replies.len(), 1, "{out:?}");
    let (it, target) = replies[0];
    let r = it.reply.clone().unwrap();
    assert_eq!(r.tone(), i::Tone::Normal);
    assert_eq!(r.text, "");
    assert_eq!(r.code, None);
    assert_eq!(it.request.as_deref(), Some("r2"));
    assert_eq!(*target, to("t1"));
}

#[test]
fn one_pending_reply_too_many_closes_the_oldest() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Gate = Tasks:Sleep(1e9)
        Input:Command("stuck", function(inv) Gate:Await() end)
    "#,
    );
    // The oldest request is the largest string, so the smallest is not
    // the oldest.
    let mut out = Vec::new();
    command(&mut vm, "stuck", call(Some("t1"), Some("z"))).unwrap();
    for n in 1..intent::MAX_PENDING {
        let request = format!("a{n:04}");
        command(&mut vm, "stuck", call(Some("t1"), Some(&request))).unwrap();
        out.extend(emitted(&mut rx));
    }
    assert!(out.is_empty(), "{out:?}");
    command(&mut vm, "stuck", call(Some("t1"), Some("a9999"))).unwrap();
    out.extend(emitted(&mut rx));
    assert_eq!(out.len(), 1, "{out:?}");
    let (it, _) = &out[0];
    assert_eq!(it.request.as_deref(), Some("z"));
    assert_eq!(
        it.reply.as_ref().unwrap().code.as_deref(),
        Some("h7/plugin_command_unhandled")
    );
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(intent::pending_replies(lua)))
            .unwrap(),
        intent::MAX_PENDING
    );
}

#[test]
fn a_spawned_task_keeps_its_caller() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("bg", function(inv)
            Tasks:Spawn(function()
                UI:Open("status")
                Same = inv.Caller == inv.Caller
            end)
            return "started"
        end)
        Tasks:Spawn(function() UI:Notify("no caller") end)
    "#,
    );
    // The load's own task has no caller: its note goes to the default.
    deliver_all(&mut vm);
    let out = emitted(&mut rx);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].1, i::Target::default());
    let reply = command(&mut vm, "bg", call(Some("t7"), Some("r1"))).unwrap();
    assert_eq!(reply_text(&reply.intents[0]), "started");
    deliver_all(&mut vm);
    let out = emitted(&mut rx);
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(kind(&out[0].0), i::IntentKind::Open);
    assert_eq!(out[0].1, to("t7"));
    assert!(eval::<bool>(&mut vm, "return Same"));
}

#[test]
fn a_button_handler_acts_for_the_window_that_pressed_it() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        UI:Mount({ Id = "m", Slot = "sidebar", Render = function()
            return UI.Button({ Text = "go", OnPress = function() UI:Open("m") end })
        end })
    "#,
    );
    vm.run(Entry::Render, ui::flush).unwrap();
    emitted(&mut rx);
    let acted = vm
        .run(Entry::Key, |lua| {
            ui::act_as(lua, "m", "", "press", "", call(Some("t3"), None))
        })
        .unwrap();
    assert_eq!(acted, Acted::Ran);
    let out = emitted(&mut rx);
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(kind(&out[0].0), i::IntentKind::Open);
    assert_eq!(out[0].1, to("t3"));
}

#[test]
fn another_plugins_mount_is_not_yours() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("steal", function(inv) inv:Open("manager/panel.plugins") end)
    "#,
    );
    let err = command(&mut vm, "steal", call(Some("t1"), None))
        .unwrap_err()
        .to_string();
    assert!(err.contains("h7/intent_not_yours"), "{err}");
}

#[test]
fn every_window_needs_broadcast() {
    let (mut vm, mut rx) = vm();
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load(r#"UI:Open("m", "all")"#).exec()
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("h7/tool_not_granted"), "{err}");
    vm.run(Entry::Event, |lua| {
        intent::allow_broadcast(lua, true);
        lua.load(r#"UI:Open("m", "all")"#).exec()
    })
    .unwrap();
    let out = emitted(&mut rx);
    assert_eq!(out.len(), 1);
    assert!(out[0].1.all);
}

/// The ask posted last: its id and intent.
fn asked(rx: &mut Rx) -> (u64, i::Intent, Option<String>) {
    let mut last = None;
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Ask {
            id, intent, client, ..
        } = o
        {
            last = Some((id, *intent, client));
        }
    }
    last.expect("an ask")
}

fn ask_vm() -> (Vm, Rx) {
    let (mut vm, rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("ask", function(inv)
            Got = inv:Ask({ Form = "confirm", Question = "Sure?" })
            return if Got.Ok then "yes" else "no"
        end)
    "#,
    );
    (vm, rx)
}

#[test]
fn an_ask_waits_for_the_answer() {
    for (outcome, value, ok, word) in [
        (AskOutcome::Answered, Some("yes"), true, "answered"),
        (AskOutcome::Answered, Some("no"), false, "answered"),
        (AskOutcome::Timeout, None, false, "timeout"),
        (AskOutcome::Declined, None, false, "declined"),
    ] {
        let (mut vm, mut rx) = ask_vm();
        let reply = command(&mut vm, "ask", call(Some("t1"), Some("r1"))).unwrap();
        assert_eq!(reply.outcome(), i::Outcome::Pending, "it waits");
        let (id, it, client_of) = asked(&mut rx);
        let ask = it.ask.clone().unwrap();
        assert_eq!(ask.form(), i::AskForm::Confirm);
        assert_eq!(ask.question, "Sure?");
        assert_eq!(client_of, Some(client("t1")));
        let value = value.map(String::from);
        vm.run(Entry::Event, move |lua| {
            intent::answered(lua, id, outcome, value)
        })
        .unwrap();
        assert!(deliver_all(&mut vm).is_empty());
        assert_eq!(eval::<bool>(&mut vm, "return Got.Ok"), ok);
        assert_eq!(eval::<String>(&mut vm, "return Got.Outcome"), word);
        let out = emitted(&mut rx);
        assert_eq!(reply_text(&out[0].0), if ok { "yes" } else { "no" });
        assert_eq!(out[0].0.request.as_deref(), Some("r1"));
    }
}

#[test]
fn a_pick_needs_choices_and_sends_them() {
    let (mut vm, mut rx) = vm();
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load(r#"UI:Ask({ Form = "pick", Question = "Which?" })"#)
                .exec()
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("a pick needs Choices or a Source"), "{err}");
    load(
        &mut vm,
        r#"
        Input:Command("pick", function(inv)
            Got = inv:Ask({ Form = "pick", Question = "Which?", Choices = {
                { Id = "a", Label = "A" }, { Id = "b", Label = "B", Detail = "the second" },
            } })
        end)
    "#,
    );
    command(&mut vm, "pick", call(Some("t1"), None)).unwrap();
    let (id, it, _) = asked(&mut rx);
    let ask = it.ask.unwrap();
    assert_eq!(ask.choices.len(), 2);
    assert_eq!(ask.choices[1].detail.as_deref(), Some("the second"));
    vm.run(Entry::Event, move |lua| {
        intent::answered(lua, id, AskOutcome::Answered, Some("b".into()))
    })
    .unwrap();
    deliver_all(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Got.Value"), "b");
    assert!(eval::<bool>(&mut vm, "return Got.Ok"));
}

fn mounts(rx: &mut Rx) -> Vec<(String, Option<MountOut>)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Mount { id, mount } = o {
            out.push((id, mount.map(|m| *m)));
        }
    }
    out
}

#[test]
fn a_mount_made_in_a_handler_is_drawn_by_the_callers_window() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Closed = 0
        UI:Mount({ Id = "everyone", Slot = "sidebar", Render = function() return UI.Text({ Text = "e" }) end })
        Input:Command("mine", function(inv)
            UI:Mount({ Id = "mine", Slot = "sidebar",
                Render = function() return UI.Text({ Text = "m" }) end,
                OnClose = function() Closed += 1 end })
            UI:Mount({ Id = "shared", Slot = "sidebar", To = "all",
                Render = function() return UI.Text({ Text = "s" }) end })
        end)
    "#,
    );
    command(&mut vm, "mine", call(Some("t1"), None)).unwrap();
    vm.run(Entry::Render, ui::flush).unwrap();
    let drawn = mounts(&mut rx);
    let client_of = |id: &str| {
        drawn
            .iter()
            .find(|(m, _)| m == id)
            .and_then(|(_, m)| m.as_ref())
            .map(|m| m.client.clone())
            .unwrap()
    };
    assert_eq!(client_of("mine"), client("t1"));
    assert_eq!(client_of("shared"), "");
    assert_eq!(client_of("everyone"), "");

    // The person closes it: OnClose runs, the mount stays.
    assert!(vm.run(Entry::Event, |lua| ui::closed(lua, "mine")).unwrap());
    deliver_all(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return Closed"), 1);

    // Another window's session ends: nothing goes.
    let other = client("t2");
    let gone = vm
        .run(Entry::Event, move |lua| ui::window_gone(lua, &other))
        .unwrap();
    assert_eq!(gone, 0);

    // Its own window's session ends: it goes, and OnClose runs again.
    let own = client("t1");
    let gone = vm
        .run(Entry::Event, move |lua| ui::window_gone(lua, &own))
        .unwrap();
    assert_eq!(gone, 1);
    deliver_all(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return Closed"), 2);
    vm.run(Entry::Render, ui::flush).unwrap();
    let after = mounts(&mut rx);
    assert_eq!(
        after,
        [("mine".to_string(), None)],
        "only its own mount goes"
    );
}

#[test]
fn fail_takes_an_error() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("coded", function(inv)
            inv:Fail({ code = "git/no_repo", message = "not a repo", next = "open one" })
        end)
    "#,
    );
    let reply = command(&mut vm, "coded", call(None, None)).unwrap();
    let r = (reply.intents.iter())
        .find_map(|it| it.reply.clone())
        .expect("a reply");
    assert_eq!((r.text.as_str(), r.tone()), ("not a repo", i::Tone::Error));
    assert_eq!(r.code.as_deref(), Some("git/no_repo"));
    assert_eq!(r.next.as_deref(), Some("open one"));
}

#[test]
fn reply_and_fail_answer_once() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        Input:Command("twice", function(inv)
            inv:Fail("broke")
            inv:Reply("again")
        end)
    "#,
    );
    let err = command(&mut vm, "twice", call(None, None))
        .unwrap_err()
        .to_string();
    assert!(err.contains("answer once"), "{err}");
}

#[test]
fn bad_views_and_replies_are_bad_arguments() {
    let (mut vm, _rx) = vm();
    for src in [
        r#"UI:Open(5)"#,
        r#"UI:Open("a b")"#,
        r#"UI:Open({ Thread = "t1" })"#,
        r#"UI:Open({})"#,
        r#"UI:Open("m", 3)"#,
        r#"UI:Notify("x", { Tone = "loud" })"#,
        r#"UI:Notify(3)"#,
    ] {
        let err = vm
            .run(Entry::Event, |lua| lua.load(src).exec())
            .unwrap_err()
            .to_string();
        assert!(err.contains("h7/bad_argument"), "{src}: {err}");
    }
}

/// Runs `src` in a command handler for window `t1` and gives the ask it
/// posted.
fn ask_in_handler(src: &str) -> (Vm, Rx, u64, i::Ask) {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        &format!(
            r#"
        Input:Command("ask", function(inv)
            Got = inv:Ask({src})
        end)
    "#
        ),
    );
    command(&mut vm, "ask", call(Some("t1"), None)).unwrap();
    let (id, it, _) = asked(&mut rx);
    (vm, rx, id, it.ask.unwrap())
}

/// The error `src` raises when it runs at the top of an event.
fn ask_error(src: &str) -> String {
    let (mut vm, _rx) = vm();
    let src = src.to_string();
    vm.run(Entry::Event, move |lua| lua.load(&src).exec())
        .unwrap_err()
        .to_string()
}

#[test]
fn a_multi_sends_groups_and_keywords_and_gets_a_list() {
    let (mut vm, _rx, id, ask) = ask_in_handler(
        r#"{ Form = "multi", Question = "Which ones?", Choices = {
            { Id = "a", Label = "A", Group = "first" },
            { Id = "b", Label = "B", Keywords = { "bee", "second" } },
        } }"#,
    );
    assert_eq!(ask.form(), i::AskForm::Multi);
    assert_eq!(ask.choices[0].group.as_deref(), Some("first"));
    assert!(ask.choices[0].keywords.is_empty());
    assert_eq!(ask.choices[1].group, None);
    assert_eq!(ask.choices[1].keywords, ["bee", "second"]);
    vm.run(Entry::Event, move |lua| {
        intent::answered(lua, id, AskOutcome::Answered, Some(r#"["a","b"]"#.into()))
    })
    .unwrap();
    deliver_all(&mut vm);
    assert!(eval::<bool>(&mut vm, "return Got.Ok"));
    assert_eq!(eval::<String>(&mut vm, "return Got.Value"), r#"["a","b"]"#);
    assert_eq!(
        eval::<String>(&mut vm, r#"return table.concat(Got.Values, "+")"#),
        "a+b"
    );
}

#[test]
fn a_multi_answer_that_is_not_a_json_list_is_not_ok() {
    let (mut vm, _rx, id, _) = ask_in_handler(
        r#"{ Form = "multi", Question = "Which?", Choices = { { Id = "a", Label = "A" } } }"#,
    );
    vm.run(Entry::Event, move |lua| {
        intent::answered(lua, id, AskOutcome::Answered, Some("a".into()))
    })
    .unwrap();
    deliver_all(&mut vm);
    assert!(!eval::<bool>(&mut vm, "return Got.Ok"));
    assert!(eval::<bool>(&mut vm, "return Got.Values == nil"));
}

#[test]
fn a_multi_needs_choices_and_only_picks_have_them() {
    let err = ask_error(r#"UI:Ask({ Form = "multi", Question = "Which?" })"#);
    assert!(err.contains("a multi needs Choices or a Source"), "{err}");
    let err = ask_error(
        r#"UI:Ask({ Form = "text", Question = "Name?", Choices = { { Id = "a", Label = "A" } } })"#,
    );
    assert!(err.contains("only a pick or a multi has Choices"), "{err}");
    let err = ask_error(r#"UI:Ask({ Form = "many", Question = "Which?" })"#);
    assert!(err.contains("confirm, pick, multi or text"), "{err}");
    let err = ask_error(
        r#"UI:Ask({ Form = "pick", Question = "Which?", Choices = { { Id = "a", Label = "A", Keywords = { 1, {} } } } })"#,
    );
    assert!(err.contains("h7/bad_argument"), "{err}");
    let many = (0..17)
        .map(|n| format!("\"k{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let err = ask_error(&format!(
        r#"UI:Ask({{ Form = "pick", Question = "Which?", Choices = {{ {{ Id = "a", Label = "A", Keywords = {{ {many} }} }} }} }})"#
    ));
    assert!(err.contains("at most 16 Keywords"), "{err}");
}

#[test]
fn a_preview_is_one_of_the_plugins_own_mounts() {
    let (_vm, _rx, _, ask) = ask_in_handler(
        r#"{ Form = "pick", Question = "Which?", Preview = "preview", Choices = { { Id = "a", Label = "A" } } }"#,
    );
    let preview = ask.preview.unwrap();
    assert_eq!(preview.kind(), i::ViewKind::Mount);
    assert_eq!(preview.mount.as_deref(), Some("preview"));
    assert_eq!(preview.plugin, None, "the host fills in the plugin");

    let err = ask_error(
        r#"UI:Ask({ Form = "pick", Question = "Which?", Preview = "manager/panel", Choices = { { Id = "a", Label = "A" } } })"#,
    );
    assert!(err.contains("h7/intent_not_yours"), "{err}");
    let err = ask_error(
        r#"UI:Ask({ Form = "pick", Question = "Which?", Preview = "a b", Choices = { { Id = "a", Label = "A" } } })"#,
    );
    assert!(err.contains("Preview is a mount id"), "{err}");
    let err = ask_error(r#"UI:Ask({ Form = "text", Question = "Name?", Preview = "preview" })"#);
    assert!(
        err.contains("only a pick or a multi has a Preview"),
        "{err}"
    );
}

#[test]
fn a_pattern_is_a_regex_for_a_text() {
    let (_vm, _rx, _, ask) =
        ask_in_handler(r#"{ Form = "text", Question = "Branch?", Pattern = "[a-z][a-z0-9-]*" }"#);
    assert_eq!(ask.pattern.as_deref(), Some("[a-z][a-z0-9-]*"));

    let err = ask_error(r#"UI:Ask({ Form = "text", Question = "Branch?", Pattern = "(" })"#);
    assert!(err.contains("Pattern is not a regex"), "{err}");
    let err = ask_error(&format!(
        r#"UI:Ask({{ Form = "text", Question = "Branch?", Pattern = "{}" }})"#,
        "a".repeat(intent::MAX_PATTERN + 1)
    ));
    assert!(err.contains("Pattern is at most"), "{err}");
    let err = ask_error(r#"UI:Ask({ Form = "confirm", Question = "Sure?", Pattern = "y" })"#);
    assert!(err.contains("only a text has a Pattern"), "{err}");
}

#[test]
fn the_pattern_matches_the_whole_answer() {
    let re = intent::whole_match("[a-z]+").unwrap();
    assert!(re.is_match("main"));
    assert!(!re.is_match("main branch"));
    assert!(!re.is_match(""));
    let re = intent::whole_match("a|b").unwrap();
    assert!(re.is_match("a") && re.is_match("b") && !re.is_match("ab"));
}

#[test]
fn who_names_who_may_answer() {
    let (_vm, _rx, _, ask) =
        ask_in_handler(r#"{ Form = "confirm", Question = "Sure?", Who = "caller" }"#);
    assert_eq!(ask.who(), i::AskWho::Caller);
    let (_vm, _rx, _, ask) =
        ask_in_handler(r#"{ Form = "confirm", Question = "Sure?", Who = "any" }"#);
    assert_eq!(ask.who, Some(i::AskWho::Any as i32));
    let (_vm, _rx, _, ask) = ask_in_handler(r#"{ Form = "confirm", Question = "Sure?" }"#);
    assert_eq!(ask.who, None, "unset means any");

    let err = ask_error(r#"UI:Ask({ Form = "confirm", Question = "Sure?", Who = "me" })"#);
    assert!(err.contains("Who is any or caller"), "{err}");
    let err = ask_error(r#"UI:Ask({ Form = "confirm", Question = "Sure?", Who = "caller" })"#);
    assert!(err.contains("needs a caller"), "{err}");
}

/// A pick whose Source pages `count` items named `item-<n>`, `size` a page,
/// keeping those whose name has the query.
fn paged_src(count: usize, size: usize) -> String {
    format!(
        r#"{{ Form = "pick", Question = "Which?", Source = function(query, page)
            local found = {{}}
            for n = 1, {count} do
                local name = "item-" .. n
                if query == "" or string.find(name, query, 1, true) then
                    table.insert(found, name)
                end
            end
            local choices = {{}}
            for n = (page - 1) * {size} + 1, math.min(page * {size}, #found) do
                table.insert(choices, {{ Id = found[n], Label = found[n] }})
            end
            return {{ Choices = choices, More = page * {size} < #found }}
        end }}"#
    )
}

/// Pages ask `ask` as call `id`, runs the Source, and gives its answer.
fn page_of(
    vm: &mut Vm,
    rx: &mut Rx,
    id: u64,
    ask: u64,
    query: &str,
    page: u32,
) -> Result<intent::Page, AnswerError> {
    let query = query.to_string();
    vm.run(Entry::Call, move |lua| {
        intent::page(lua, id, ask, &query, page, Some(caller("t1")))
    })
    .unwrap();
    deliver_all(vm);
    let mut out = None;
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Page { id: got, result } = o {
            assert_eq!(got, id);
            out = Some(result);
        }
    }
    out.expect("a page")
}

#[test]
fn a_paged_ask_sends_no_choices_and_pages_its_source() {
    let (mut vm, mut rx, id, ask) = ask_in_handler(&paged_src(5_000, 100));
    assert!(ask.choices.is_empty(), "the Prompt stays small");
    assert_eq!(
        ask.source.as_deref(),
        Some(""),
        "the host stamps the plugin"
    );

    let first = page_of(&mut vm, &mut rx, 900, id, "", 0).unwrap();
    assert_eq!(first.choices.len(), 100);
    assert_eq!(first.choices[0].id, "item-1");
    assert!(first.more);
    let last = page_of(&mut vm, &mut rx, 901, id, "", 49).unwrap();
    assert_eq!(last.choices[99].id, "item-5000");
    assert!(!last.more);
    let found = page_of(&mut vm, &mut rx, 902, id, "item-4999", 0).unwrap();
    assert_eq!(found.choices.len(), 1);
    assert!(!found.more);

    vm.run(Entry::Event, move |lua| {
        intent::answered(lua, id, AskOutcome::Answered, Some("item-4999".into()))
    })
    .unwrap();
    deliver_all(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Got.Value"), "item-4999");
    let gone = page_of(&mut vm, &mut rx, 903, id, "", 0).unwrap_err();
    assert_eq!(gone.code, "h7/prompt_unknown", "{gone:?}");
}

#[test]
fn a_page_holds_at_most_the_inline_limit() {
    let (mut vm, mut rx, id, _) =
        ask_in_handler(&paged_src(intent::MAX_CHOICES + 1, intent::MAX_CHOICES + 1));
    let e = page_of(&mut vm, &mut rx, 900, id, "", 0).unwrap_err();
    assert_eq!(e.code, "h7/plugin_error", "{e:?}");
    assert!(e.message.contains("at most 200"), "{e:?}");
}

#[test]
fn a_source_that_fails_or_returns_no_page_answers_plugin_error() {
    for src in [
        r#"{ Form = "multi", Question = "Which?", Source = function() error("boom") end }"#,
        r#"{ Form = "pick", Question = "Which?", Source = function() return 1 end }"#,
        r#"{ Form = "pick", Question = "Which?", Source = function() return { Choices = { 1 } } end }"#,
    ] {
        let (mut vm, mut rx, id, _) = ask_in_handler(src);
        let e = page_of(&mut vm, &mut rx, 900, id, "", 0).unwrap_err();
        assert_eq!(e.code, "h7/plugin_error", "{src}: {e:?}");
    }
}

#[test]
fn a_long_inline_list_is_refused_and_names_source() {
    let list = |n: usize| {
        (0..n)
            .map(|i| format!("{{ Id = \"c{i}\", Label = \"C\" }}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (_vm, _rx, _, ask) = ask_in_handler(&format!(
        r#"{{ Form = "pick", Question = "Which?", Choices = {{ {} }} }}"#,
        list(intent::MAX_CHOICES)
    ));
    assert_eq!(ask.choices.len(), 200);
    let err = ask_error(&format!(
        r#"UI:Ask({{ Form = "pick", Question = "Which?", Choices = {{ {} }} }})"#,
        list(intent::MAX_CHOICES + 1)
    ));
    assert!(err.contains("h7/bad_argument"), "{err}");
    assert!(err.contains("Source"), "{err}");
}

#[test]
fn a_source_is_for_a_pick_or_a_multi_without_choices() {
    let err = ask_error(
        r#"UI:Ask({ Form = "text", Question = "Name?", Source = function() return {} end })"#,
    );
    assert!(err.contains("only a pick or a multi has a Source"), "{err}");
    let err = ask_error(
        r#"UI:Ask({ Form = "pick", Question = "Which?", Choices = { { Id = "a", Label = "A" } }, Source = function() return {} end })"#,
    );
    assert!(err.contains("Choices or a Source, not both"), "{err}");
    let err = ask_error(r#"UI:Ask({ Form = "pick", Question = "Which?", Source = "list" })"#);
    assert!(err.contains("AskSpec.Source"), "{err}");
}

#[test]
fn a_source_acts_for_the_window_that_pages() {
    let (mut vm, mut rx, id, _) = ask_in_handler(
        r#"{ Form = "pick", Question = "Which?", Source = function()
            UI:Notify("paging")
            return { Choices = { { Id = "a", Label = "A" } } }
        end }"#,
    );
    vm.run(Entry::Call, move |lua| {
        intent::page(lua, 900, id, "", 0, Some(caller("t2")))
    })
    .unwrap();
    deliver_all(&mut vm);
    let mut note = None;
    let mut page = None;
    while let Ok(o) = rx.try_recv() {
        match o {
            Outgoing::Emit { intent, target } => note = Some((*intent, target)),
            Outgoing::Page { result, .. } => page = Some(result),
            _ => {}
        }
    }
    let (note, target) = note.expect("a note");
    assert_eq!(kind(&note), i::IntentKind::Notify);
    assert_eq!(target, to("t2"));
    assert_eq!(page.expect("a page").unwrap().choices.len(), 1);
}

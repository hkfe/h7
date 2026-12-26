#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::outbox::{Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::{future, ui};

fn vm() -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    let locals: Vec<(&'static str, bridge::LocalFn)> = vec![
        ("UI", Arc::new(ui::ui_table)),
        ("Input", Arc::new(ui::input_table)),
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
    (vm, rx)
}

fn views(rx: &mut tokio::sync::mpsc::Receiver<Outgoing>) -> Vec<Outgoing> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if matches!(o, Outgoing::View { .. }) {
            out.push(o);
        }
    }
    out
}

#[test]
fn a_surface_posts_its_tree_once_and_again_only_when_it_changes() {
    let (mut vm, mut rx) = vm();
    vm.run(Entry::Load, |lua| {
        lua.load(
            r#"
        local UI = h7:GetService("UI")
        Name = h7.Root:Value("main")
        UI:Surface({ Id = "branch", Title = "Branch", Place = "status", Order = 10,
            Render = function() return UI.Text({ Text = Name:Get() }) end })
    "#,
        )
        .exec()
    })
    .unwrap();
    assert_eq!(vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap(), 1);
    let got = views(&mut rx);
    let Outgoing::View {
        surface,
        title,
        place,
        order,
        tree,
    } = &got[0]
    else {
        panic!()
    };
    assert_eq!(
        (surface.as_str(), title.as_str(), place.as_str(), *order),
        ("branch", "Branch", "status", 10.0)
    );
    assert_eq!(tree.as_ref().unwrap()["t"], "text");
    assert_eq!(tree.as_ref().unwrap()["p"]["text"], "main");
    assert_eq!(
        vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap(),
        0,
        "nothing changed"
    );
    vm.run(Entry::Event, |lua| lua.load("Name:Set('dev')").exec())
        .unwrap();
    assert_eq!(vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap(), 1);
    let got = views(&mut rx);
    let Outgoing::View { tree, .. } = &got[0] else {
        panic!()
    };
    assert_eq!(tree.as_ref().unwrap()["p"]["text"], "dev");
}

#[test]
fn removing_a_surface_posts_none() {
    let (mut vm, mut rx) = vm();
    vm.run(Entry::Load, |lua| lua.load(r#"
        local UI = h7:GetService("UI")
        S = UI:Surface({ Id = "x", Title = "X", Place = "panel", Render = function() return UI.Text({ Text = "a" }) end })
    "#).exec()).unwrap();
    vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap();
    views(&mut rx);
    vm.run(Entry::Event, |lua| lua.load("S:Remove()").exec())
        .unwrap();
    vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap();
    let got = views(&mut rx);
    assert!(matches!(&got[0], Outgoing::View { surface, tree: None, .. } if surface == "x"));
}

#[test]
fn a_bad_surface_id_or_place_is_a_bad_argument() {
    let (mut vm, _rx) = vm();
    for spec in [
        r#"{ Id = "git/branch", Title = "t", Place = "status", Render = function() end }"#,
        r#"{ Id = "ok", Title = "t", Place = "sidebar", Render = function() end }"#,
    ] {
        let src = format!("h7:GetService('UI'):Surface({spec})");
        let err = vm
            .run(Entry::Load, |lua| lua.load(&src).exec())
            .unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    }
}

#[test]
fn an_action_runs_the_nodes_handler() {
    let (mut vm, _rx) = vm();
    vm.run(Entry::Load, |lua| {
        lua.load(
            r#"
        local UI = h7:GetService("UI")
        Clicked = 0
        UI:Surface({ Id = "b", Title = "B", Place = "panel", Render = function()
            return UI.Button({ Text = "go", OnActivate = function() Clicked += 1 end })
        end })
    "#,
        )
        .exec()
    })
    .unwrap();
    vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap();
    vm.run(Entry::Event, |lua| {
        ui::act(lua, "b", "", "activate", serde_json::Value::Null)
    })
    .unwrap();
    let n: i64 = vm
        .run(Entry::Event, |lua| lua.load("return Clicked").eval())
        .unwrap();
    assert_eq!(n, 1);
    let err = vm
        .run(Entry::Event, |lua| {
            ui::act(lua, "nope", "", "activate", serde_json::Value::Null)
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn commands_and_keys_run_their_handlers() {
    let (mut vm, _rx) = vm();
    vm.run(Entry::Load, |lua| {
        lua.load(
            r#"
        local Input = h7:GetService("Input")
        Got = nil
        Input:Command("wt", function(inv) Got = inv.Args .. "|" .. tostring(inv.Thread) end)
        Input:Key("toggle", function(inv) Got = "key" end)
    "#,
        )
        .exec()
    })
    .unwrap();
    assert!(
        vm.run(Entry::Key, |lua| ui::command(
            lua,
            "wt",
            "add x",
            Some("h7://o/n/thread/1")
        ))
        .unwrap()
    );
    let got: String = vm
        .run(Entry::Event, |lua| lua.load("return Got").eval())
        .unwrap();
    assert_eq!(got, "add x|h7://o/n/thread/1");
    assert!(
        vm.run(Entry::Key, |lua| ui::key(lua, "toggle", None))
            .unwrap()
    );
    assert!(
        !vm.run(Entry::Key, |lua| ui::command(lua, "missing", "", None))
            .unwrap()
    );
}

#[test]
fn clear_forgets_every_surface() {
    let (mut vm, _rx) = vm();
    vm.run(Entry::Load, |lua| lua.load(r#"
        local UI = h7:GetService("UI")
        UI:Surface({ Id = "a", Title = "A", Place = "panel", Render = function() return UI.Text({ Text = "a" }) end })
    "#).exec()).unwrap();
    vm.run(Entry::Render, |lua| ui::flush(lua)).unwrap();
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(ui::clear(lua))).unwrap(),
        ["a"]
    );
}

// Stage 4 review fixes (task-7-review.md): one test per behaviour.

fn vm_with(cap: usize) -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    let locals: Vec<(&'static str, bridge::LocalFn)> = vec![
        ("UI", Arc::new(ui::ui_table)),
        ("Input", Arc::new(ui::input_table)),
    ];
    let config = VmConfig::new(Budgets::default())
        .with_get_service(bridge::get_service(Default::default(), locals));
    let mut vm = Vm::new("git", config).unwrap();
    let (outbox, rx) = Outbox::channel(cap);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        future::install(lua)
    })
    .unwrap();
    (vm, rx)
}

fn load(vm: &mut Vm, src: &str) {
    vm.run(Entry::Load, |lua| lua.load(src).exec()).unwrap();
}

fn flush(vm: &mut Vm) -> Result<usize, Fault> {
    vm.run(Entry::Render, |lua| ui::flush(lua))
}

fn bad_argument(vm: &mut Vm, src: &str) {
    let err = vm.run(Entry::Load, |lua| lua.load(src).exec()).unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{src}: {err}");
}

#[test]
fn one_big_table_shared_by_many_nodes_is_counted_for_every_node() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        local UI = h7:GetService("UI")
        local big = {}
        for i = 1, 50000 do big[i] = i end
        UI:Surface({ Id = "big", Title = "Big", Place = "panel", Render = function()
            local kids = {}
            for i = 1, 10 do kids[i] = UI.Text({ Text = "x", Data = big }) end
            return UI.Column({ Children = kids })
        end })
    "#,
    );
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("h7/bad_argument"), "{err}");
    assert!(
        err.contains(&ui::VIEW_ENTRIES.to_string()),
        "names the limit: {err}"
    );
    assert!(views(&mut rx).is_empty(), "nothing went out");
}

#[test]
fn replacing_a_surface_with_a_new_place_sends_it_even_when_the_tree_is_the_same() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        UI = h7:GetService("UI")
        function R() return UI.Text({ Text = "same" }) end
        UI:Surface({ Id = "x", Title = "X", Place = "status", Render = R })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    views(&mut rx);
    load(
        &mut vm,
        r#"UI:Surface({ Id = "x", Title = "Y", Place = "panel", Order = 3, Render = R })"#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = views(&mut rx);
    assert_eq!(got.len(), 1);
    let Outgoing::View {
        surface,
        title,
        place,
        order,
        tree,
    } = &got[0]
    else {
        panic!()
    };
    assert_eq!(
        (surface.as_str(), title.as_str(), place.as_str(), *order),
        ("x", "Y", "panel", 3.0)
    );
    assert_eq!(tree.as_ref().unwrap()["p"]["text"], "same");
    assert_eq!(flush(&mut vm).unwrap(), 0, "and only once");
}

#[test]
fn titles_names_and_counts_are_capped() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        UI = h7:GetService("UI")
        Input = h7:GetService("Input")
        function R() return UI.Text({ Text = "a" }) end
    "#,
    );
    bad_argument(
        &mut vm,
        &format!(
            r#"UI:Surface({{ Id = "t", Title = string.rep("x", {}), Place = "panel", Render = R }})"#,
            ui::MAX_TITLE + 1
        ),
    );
    load(
        &mut vm,
        &format!(
            r#"UI:Surface({{ Id = "t", Title = string.rep("x", {}), Place = "panel", Render = R }})"#,
            ui::MAX_TITLE
        ),
    );
    load(
        &mut vm,
        &format!(
            r#"for i = 2, {} do UI:Surface({{ Id = "s" .. i, Title = "", Place = "panel", Render = R }}) end"#,
            ui::MAX_SURFACES
        ),
    );
    bad_argument(
        &mut vm,
        r#"UI:Surface({ Id = "one-more", Title = "", Place = "panel", Render = R })"#,
    );
    // Replacing one that is there is not one more.
    load(
        &mut vm,
        r#"UI:Surface({ Id = "s2", Title = "again", Place = "panel", Render = R })"#,
    );
    bad_argument(
        &mut vm,
        &format!(
            r#"Input:Command(string.rep("c", {}), function() end)"#,
            ui::MAX_NAME + 1
        ),
    );
    load(
        &mut vm,
        &format!(
            r#"for i = 1, {} do Input:Key("k" .. i, function() end) end"#,
            ui::MAX_HANDLERS
        ),
    );
    bad_argument(&mut vm, r#"Input:Key("one-more", function() end)"#);
    load(&mut vm, r#"Input:Command("still-fine", function() end)"#);
}

#[test]
fn an_order_that_is_not_finite_is_a_bad_argument() {
    let (mut vm, _rx) = vm();
    for order in ["0/0", "1/0", "-1/0"] {
        bad_argument(
            &mut vm,
            &format!(
                r#"h7:GetService("UI"):Surface({{ Id = "o", Title = "", Place = "panel", Order = {order}, Render = function() end }})"#
            ),
        );
    }
}

#[test]
fn a_tree_that_did_not_go_out_is_sent_whole_once_the_outbox_has_room() {
    let (mut vm, mut rx) = vm_with(1);
    load(
        &mut vm,
        r#"
        local UI = h7:GetService("UI")
        UI:Surface({ Id = "f", Title = "F", Place = "panel", Render = function()
            return UI.Text({ Text = "late" })
        end })
    "#,
    );
    // Fill the channel and the backlog: the next post is refused.
    vm.run(Entry::Event, |lua| {
        for id in 0.. {
            let out = Outgoing::Timer {
                id,
                after: std::time::Duration::ZERO,
            };
            if Outbox::post(lua, out).is_err() {
                break;
            }
        }
        Ok(())
    })
    .unwrap();
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("h7/plugin_flood"), "{err}");
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 1);
    vm.run(Entry::Event, |lua| {
        loop {
            while rx.try_recv().is_ok() {}
            if Outbox::drain(lua)? == 0 {
                break;
            }
        }
        Ok(())
    })
    .unwrap();
    while rx.try_recv().is_ok() {}
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = views(&mut rx);
    assert!(
        matches!(&got[..], [Outgoing::View { surface, tree: Some(t), .. }]
            if surface == "f" && t["p"]["text"] == "late"),
        "{got:?}"
    );
}

#[test]
fn a_removal_that_did_not_go_out_is_sent_at_the_next_flush() {
    let (mut vm, mut rx) = vm_with(1);
    load(
        &mut vm,
        r#"
        local UI = h7:GetService("UI")
        S = UI:Surface({ Id = "r", Title = "R", Place = "panel", Render = function()
            return UI.Text({ Text = "a" })
        end })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    views(&mut rx);
    load(&mut vm, "S:Remove()");
    vm.run(Entry::Event, |lua| {
        for id in 0.. {
            let out = Outgoing::Timer {
                id,
                after: std::time::Duration::ZERO,
            };
            if Outbox::post(lua, out).is_err() {
                break;
            }
        }
        Ok(())
    })
    .unwrap();
    assert!(flush(&mut vm).is_err());
    vm.run(Entry::Event, |lua| {
        loop {
            while rx.try_recv().is_ok() {}
            if Outbox::drain(lua)? == 0 {
                break;
            }
        }
        Ok(())
    })
    .unwrap();
    while rx.try_recv().is_ok() {}
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = views(&mut rx);
    assert!(
        matches!(&got[..], [Outgoing::View { surface, tree: None, .. }] if surface == "r"),
        "{got:?}"
    );
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 0);
}

#[test]
fn a_two_way_value_moves_through_act_and_a_read_only_one_is_the_clients_mistake() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        local UI = h7:GetService("UI")
        Text = h7.Root:Value("a")
        UI:Surface({ Id = "form", Title = "", Place = "panel", Render = function(scope)
            return UI.Column({ Children = {
                UI.TextField({ Value = Text }),
                UI.List({ Items = {}, Selected = scope:Computed(function() return "x" end) }),
            } })
        end })
    "#,
    );
    flush(&mut vm).unwrap();
    vm.run(Entry::Event, |lua| {
        ui::act(lua, "form", "0", "change", serde_json::json!("b"))
    })
    .unwrap();
    let text: String = vm
        .run(Entry::Event, |lua| lua.load("return Text:Get()").eval())
        .unwrap();
    assert_eq!(text, "b");
    let err = vm
        .run(Entry::Event, |lua| {
            ui::act(lua, "form", "1", "select", serde_json::json!("y"))
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn a_node_cannot_be_forged_or_given_a_component_ui_has_not() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        UI = h7:GetService("UI")
        Locked = getmetatable(UI.Text({}))
        UI:Surface({ Id = "fake", Title = "", Place = "panel", Render = function()
            return { t = "Text", p = { Text = "forged" }, c = {} }
        end })
    "#,
    );
    let locked: String = vm
        .run(Entry::Event, |lua| lua.load("return Locked").eval())
        .unwrap();
    assert_eq!(locked, "UI node");
    assert_eq!(flush(&mut vm).unwrap(), 0, "a plain table draws nothing");
    assert!(views(&mut rx).is_empty());
    load(
        &mut vm,
        r#"UI:Surface({ Id = "bogus", Title = "", Place = "panel", Render = function()
            local n = UI.Text({ Text = "x" })
            n.t = "Window"
            return n
        end })"#,
    );
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("h7/bad_argument"), "{err}");
}

#[test]
fn a_view_exactly_max_depth_deep_draws_and_one_more_is_refused() {
    let (mut vm, mut rx) = vm();
    // The root is depth 0: MAX_DEPTH + 1 levels in all is the most.
    load(
        &mut vm,
        &format!(
            r#"
        UI = h7:GetService("UI")
        function Nest(levels)
            local n = UI.Text({{ Text = "leaf" }})
            for _ = 2, levels do n = UI.Box({{ Children = {{ n }} }}) end
            return n
        end
        UI:Surface({{ Id = "deep", Title = "", Place = "panel", Render = function() return Nest({}) end }})
    "#,
            ui::MAX_DEPTH + 1
        ),
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    views(&mut rx);
    load(
        &mut vm,
        &format!(
            r#"UI:Surface({{ Id = "deeper", Title = "", Place = "panel", Render = function() return Nest({}) end }})"#,
            ui::MAX_DEPTH + 2
        ),
    );
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("h7/bad_argument"), "{err}");
}

#[test]
fn a_flush_with_no_change_renders_nothing_and_refresh_renders_again() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        local UI = h7:GetService("UI")
        Renders = 0
        S = UI:Surface({ Id = "n", Title = "", Place = "panel", Render = function()
            Renders += 1
            return UI.Text({ Text = "n" })
        end })
    "#,
    );
    let renders = |vm: &mut Vm| -> i64 {
        vm.run(Entry::Event, |lua| lua.load("return Renders").eval())
            .unwrap()
    };
    assert_eq!(flush(&mut vm).unwrap(), 1);
    assert_eq!(renders(&mut vm), 1);
    assert_eq!(flush(&mut vm).unwrap(), 0);
    assert_eq!(renders(&mut vm), 1, "no change: no render");
    load(&mut vm, "S:Refresh()");
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 1);
    assert_eq!(flush(&mut vm).unwrap(), 0, "same tree: nothing sent");
    assert_eq!(renders(&mut vm), 2);
    assert!(views(&mut rx).is_empty());
}

#[test]
fn a_failing_render_keeps_its_last_tree_while_the_others_draw() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        local UI = h7:GetService("UI")
        Fail = h7.Root:Value(false)
        Name = h7.Root:Value("a")
        UI:Surface({ Id = "a-bad", Title = "", Place = "panel", Render = function()
            if Fail:Get() then error("boom") end
            return UI.Text({ Text = Name:Get() })
        end })
        UI:Surface({ Id = "b-good", Title = "", Place = "panel", Render = function()
            return UI.Text({ Text = Name:Get() })
        end })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 2);
    views(&mut rx);
    vm.run(Entry::Event, |lua| {
        lua.load("Fail:Set(true); Name:Set('b')").exec()
    })
    .unwrap();
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("boom"), "{err}");
    let got = views(&mut rx);
    assert!(
        matches!(&got[..], [Outgoing::View { surface, tree: Some(t), .. }]
            if surface == "b-good" && t["p"]["text"] == "b"),
        "{got:?}"
    );
}

#[test]
fn a_removed_handler_no_longer_runs() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        local Input = h7:GetService("Input")
        H = Input:Command("wt", function() end)
        H:Remove()
    "#,
    );
    assert!(
        !vm.run(Entry::Key, |lua| ui::command(lua, "wt", "", None))
            .unwrap()
    );
}

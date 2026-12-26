#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::outbox::{Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};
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

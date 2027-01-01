//! Plugin UI (spec 9.6) in the VM: mounts, their trees as `UiNode`s,
//! limits, events, accents, and `Input`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::future;
use h7_plugins_runtime::outbox::{AccentOut, MountOut, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::ui::{self, Acted};
use h7_services_api::pb::plugins::{AccentKind, UiComponent, UiMotion, UiNode, UiShow, UiSlot};

type Rx = tokio::sync::mpsc::Receiver<Outgoing>;

fn vm_with(cap: usize) -> (Vm, Rx) {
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
    load(
        &mut vm,
        r#"UI = h7:GetService("UI") Input = h7:GetService("Input")"#,
    );
    (vm, rx)
}

fn vm() -> (Vm, Rx) {
    vm_with(64)
}

fn load(vm: &mut Vm, src: &str) {
    vm.run(Entry::Load, |lua| lua.load(src).exec()).unwrap();
}

fn eval<T: mlua::FromLua + Send + 'static>(vm: &mut Vm, src: &str) -> T {
    let src = src.to_string();
    vm.run(Entry::Event, move |lua| lua.load(&src).eval())
        .unwrap()
}

fn flush(vm: &mut Vm) -> Result<usize, Fault> {
    vm.run(Entry::Render, ui::flush)
}

fn bad_argument(vm: &mut Vm, src: &str) -> String {
    let err = vm
        .run(Entry::Load, |lua| lua.load(src).exec())
        .unwrap_err()
        .to_string();
    assert!(err.contains("h7/bad_argument"), "{src}: {err}");
    err
}

/// Every mount posted so far: (id, mount).
fn mounts(rx: &mut Rx) -> Vec<(String, Option<MountOut>)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Mount { id, mount } = o {
            out.push((id, mount.map(|m| *m)));
        }
    }
    out
}

/// Every accent posted so far: (id, accent).
fn accents(rx: &mut Rx) -> Vec<(String, Option<AccentOut>)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Accent { id, accent } = o {
            out.push((id, accent.map(|a| *a)));
        }
    }
    out
}

/// Mounts `render` (a Luau expression returning a node) at "m" in the
/// sidebar and returns the nodes it posted.
fn draw(vm: &mut Vm, rx: &mut Rx, render: &str) -> Vec<UiNode> {
    load(
        vm,
        &format!(
            r#"UI:Mount({{ Id = "m", Slot = "sidebar", Render = function(scope) return {render} end }})"#
        ),
    );
    flush(vm).unwrap();
    let got = mounts(rx);
    let (_, m) = got.last().expect("the mount went out");
    m.clone().expect("a tree").nodes
}

fn act(vm: &mut Vm, mount: &str, path: &str, kind: &str, value: &str) -> Acted {
    let (mount, path, kind, value) = (
        mount.to_string(),
        path.to_string(),
        kind.to_string(),
        value.to_string(),
    );
    vm.run(Entry::Event, move |lua| {
        ui::act(lua, &mount, &path, &kind, &value, None)
    })
    .unwrap()
}

#[test]
fn a_mount_posts_its_tree_once_and_again_only_when_it_changes() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Name = h7.Root:Value("main")
        UI:Mount({ Id = "branch", Slot = "status", Title = "Branch", Order = 10,
            Render = function() return UI.Text({ Text = Name:Get(), Tone = "ok" }) end })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = mounts(&mut rx);
    let (id, Some(m)) = &got[0] else {
        panic!("{got:?}")
    };
    assert_eq!(id, "branch");
    assert_eq!(
        (m.slot, m.show, m.title.as_str(), m.order),
        (UiSlot::Status, UiShow::Unspecified, "Branch", 10.0)
    );
    assert_eq!(m.nodes.len(), 1);
    assert_eq!(m.nodes[0].component, UiComponent::Text as i32);
    assert_eq!(
        (m.nodes[0].text.as_str(), m.nodes[0].tone.as_str()),
        ("main", "ok")
    );
    assert_eq!(flush(&mut vm).unwrap(), 0, "nothing changed");
    vm.run(Entry::Event, |lua| lua.load("Name:Set('dev')").exec())
        .unwrap();
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = mounts(&mut rx);
    assert_eq!(got[0].1.as_ref().unwrap().nodes[0].text, "dev");
}

#[test]
fn a_tree_goes_out_in_pre_order_with_paths_depths_and_events() {
    let (mut vm, mut rx) = vm();
    let nodes = draw(
        &mut vm,
        &mut rx,
        r#"UI.Stack({ Title = "Git", Children = {
            UI.Row({ Children = { UI.Text({ Text = "a" }), UI.Badge({ Text = "2", Tone = "warn" }) } }),
            UI.Text({ Text = "hidden", Visible = false }),
            UI.Button({ Text = "Sync", Key = "sync", Fallback = "sync", OnPress = function() end }),
        } })"#,
    );
    let shape: Vec<(&str, u32, i32)> = nodes
        .iter()
        .map(|n| (n.path.as_str(), n.depth, n.component))
        .collect();
    assert_eq!(
        shape,
        [
            ("", 0, UiComponent::Stack as i32),
            ("0", 1, UiComponent::Row as i32),
            ("0.0", 2, UiComponent::Text as i32),
            ("0.1", 2, UiComponent::Badge as i32),
            ("1", 1, UiComponent::Button as i32),
        ]
    );
    assert_eq!(nodes[0].title, "Git");
    let button = &nodes[4];
    assert_eq!(
        (
            button.key.as_str(),
            button.fallback.as_str(),
            button.events.clone()
        ),
        ("sync", "sync", vec!["press".to_string()])
    );
    assert!(nodes[2].events.is_empty(), "a text answers nothing");
}

#[test]
fn every_component_fills_its_own_fields() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"On = h7.Root:Value(true) Pick = h7.Root:Value("b") Typed = h7.Root:Value("hi")"#,
    );
    // (component, a Luau node, what its UiNode must hold)
    type Check = fn(&UiNode) -> bool;
    let cases: Vec<(UiComponent, &str, Check)> = vec![
        (
            UiComponent::Stack,
            r#"UI.Stack({ Title = "t", Children = {} })"#,
            |n| n.title == "t",
        ),
        (UiComponent::Row, r#"UI.Row({ Children = {} })"#, |_| true),
        (
            UiComponent::Split,
            r#"UI.Split({ Ratio = 0.3, Vertical = true, Children = { UI.Text({ Text = "l" }), UI.Text({ Text = "r" }) } })"#,
            |n| n.ratio == 0.3 && n.vertical,
        ),
        (
            UiComponent::Scroll,
            r#"UI.Scroll({ Children = { UI.Divider({}) } })"#,
            |_| true,
        ),
        (
            UiComponent::Tabs,
            r#"UI.Tabs({ Tabs = { { Id = "a", Label = "A" }, { Id = "b", Label = "B" } }, Selected = Pick,
                Children = { UI.Text({ Text = "" }), UI.Text({ Text = "b" }) } })"#,
            |n| {
                n.items.len() == 2
                    && n.items[1].label == "B"
                    && n.selected == "b"
                    && n.events == ["select"]
            },
        ),
        (UiComponent::Text, r#"UI.Text({ Text = 42 })"#, |n| {
            n.text == "42" && n.tone.is_empty()
        }),
        (
            UiComponent::Markdown,
            r#"UI.Markdown({ Text = "**b**" })"#,
            |n| n.text == "**b**",
        ),
        (
            UiComponent::Code,
            r#"UI.Code({ Text = "x", Language = "rust" })"#,
            |n| n.language == "rust",
        ),
        (
            UiComponent::Table,
            r#"UI.Table({ Columns = { "file", "n" }, Rows = { { "a.rs", 3 } } })"#,
            |n| n.columns == ["file", "n"] && n.rows[0].cells == ["a.rs", "3"],
        ),
        (
            UiComponent::List,
            r#"UI.List({ Items = { { Id = "a", Label = "A", Detail = "d", Tone = "dim" } }, OnActivate = function() end })"#,
            |n| n.items[0].detail == "d" && n.items[0].tone == "dim" && n.events == ["press"],
        ),
        (
            UiComponent::Tree,
            r#"UI.Tree({ Items = { { Id = "a", Label = "A", Children = { { Id = "b", Label = "B" } } }, { Id = "c", Label = "C" } } })"#,
            |n| {
                n.items
                    .iter()
                    .map(|i| (i.id.as_str(), i.depth))
                    .collect::<Vec<_>>()
                    == [("a", 0), ("b", 1), ("c", 0)]
            },
        ),
        (
            UiComponent::Progress,
            r#"UI.Progress({ Value = 0.5, Label = "copy", Detail = "3 of 6" })"#,
            |n| n.value == 0.5 && n.label == "copy" && n.detail == "3 of 6",
        ),
        (
            UiComponent::Badge,
            r#"UI.Badge({ Text = "new", Tone = "accent" })"#,
            |n| n.tone == "accent",
        ),
        (
            UiComponent::Chart,
            r#"UI.Chart({ Kind = "bar", Series = { { Label = "cpu", Values = { 1, 2.5 } } } })"#,
            |n| n.chart == "bar" && n.series[0].values == [1.0, 2.5],
        ),
        (
            UiComponent::Grid,
            r##"UI.Grid({ Cells = { "# ", " #" }, Legend = { ["#"] = "accent" }, Pixels = true })"##,
            |n| {
                n.cells == ["# ", " #"]
                    && n.legend[0].id == "#"
                    && n.legend[0].tone == "accent"
                    && n.pixels
            },
        ),
        (
            UiComponent::Divider,
            r#"UI.Divider({ Text = "more" })"#,
            |n| n.text == "more",
        ),
        (UiComponent::Button, r#"UI.Button({ Text = "go" })"#, |n| {
            n.text == "go" && n.events.is_empty()
        }),
        (
            UiComponent::Toggle,
            r#"UI.Toggle({ Label = "wrap", Value = On })"#,
            |n| n.on && n.label == "wrap" && n.events == ["toggle"],
        ),
        (
            UiComponent::Select,
            r#"UI.Select({ Label = "model", Items = { { Id = "a", Label = "A" }, { Id = "b", Label = "B" } }, Value = Pick })"#,
            |n| n.selected == "b" && n.events == ["select"],
        ),
        (
            UiComponent::Input,
            r#"UI.Input({ Label = "name", Value = Typed, Placeholder = "type", Multiline = true, OnSubmit = function() end })"#,
            |n| {
                n.text == "hi"
                    && n.placeholder == "type"
                    && n.multiline
                    && n.events == ["change", "submit"]
            },
        ),
        (
            UiComponent::Form,
            r#"UI.Form({ Options = { "git.interval" }, Submit = "Save", OnSubmit = function() end })"#,
            |n| n.options == ["git.interval"] && n.submit == "Save" && n.events == ["submit"],
        ),
    ];
    assert_eq!(cases.len(), ui::COMPONENTS.len(), "one case per component");
    for (which, src, check) in cases {
        let nodes = draw(&mut vm, &mut rx, src);
        assert_eq!(nodes[0].component, which as i32, "{src}");
        assert!(check(&nodes[0]), "{src}: {:?}", nodes[0]);
    }
}

#[test]
fn a_refused_tree_names_the_node_and_field_and_keeps_the_last_good_one() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        "function Many(n, make) local t = {} for i = 1, n do t[i] = make(i) end return t end",
    );
    draw(&mut vm, &mut rx, r#"UI.Text({ Text = "good" })"#);
    let max = ui::MAX_NODES;
    let text = ui::MAX_MOUNT_TEXT;
    let grid = ui::MAX_GRID;
    let cases: Vec<(String, &str)> = vec![
        (r#"UI.Text({ Text = "x", Color = "red" })"#.into(), "no field Color"),
        (r#"UI.Text({ Text = "x", Bold = true })"#.into(), "no field Bold"),
        (r#"UI.Stack({ Width = 3, Children = {} })"#.into(), "no field Width"),
        (r#"UI.Text({ Text = "x", Tone = "red" })"#.into(), "Tone"),
        (r#"UI.Text({})"#.into(), "needs Text"),
        (r#"UI.Text({ Text = "x", Children = {} })"#.into(), "no Children"),
        (r#"UI.Button({ Text = "x", OnPress = 3 })"#.into(), "OnPress is a function"),
        (r#"UI.Progress({ Value = 2 })"#.into(), "Value"),
        (r#"UI.Split({ Children = { UI.Divider({}) } })"#.into(), "two nodes"),
        (
            r#"UI.Stack({ Children = { UI.Text({ Text = "a" }), UI.Text({ Text = 1, Tone = "loud" }) } })"#.into(),
            "node 1",
        ),
        (
            format!(r#"UI.Stack({{ Children = Many({max}, function() return UI.Divider({{}}) end) }})"#),
            "nodes",
        ),
        (
            format!(r#"UI.Markdown({{ Text = string.rep("x", {}) }})"#, text + 1),
            "bytes of text",
        ),
        (
            format!(r##"UI.Grid({{ Cells = Many({}, function() return "#" end) }})"##, grid + 1),
            "rows",
        ),
        (
            format!(r##"UI.Grid({{ Cells = {{ string.rep("#", {}) }} }})"##, grid + 1),
            "Cells[1]",
        ),
    ];
    for (src, names) in cases {
        // The same mount again, with a Render whose tree is refused.
        load(
            &mut vm,
            &format!(
                r#"UI:Mount({{ Id = "m", Slot = "sidebar", Render = function() return {src} end }})"#
            ),
        );
        let err = flush(&mut vm).unwrap_err().to_string();
        assert!(err.contains("h7/bad_argument"), "{src}: {err}");
        assert!(err.contains(names), "{src}: {err} names {names}");
        assert!(err.contains("UI:Mount \"m\""), "{src}: {err}");
        // Clients get the last good tree again, with the problem.
        let got = mounts(&mut rx);
        let [(_, Some(m))] = got.as_slice() else {
            panic!("{src}: {got:?}")
        };
        assert_eq!(m.nodes[0].text, "good", "{src}: the last good tree stays");
        assert!(
            m.problem.starts_with("h7/bad_argument"),
            "{src}: {}",
            m.problem
        );
        assert!(m.problem.contains(names), "{src}: {}", m.problem);
    }
}

#[test]
fn a_mount_whose_first_draw_fails_goes_out_with_no_tree_and_the_problem() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"UI:Mount({ Id = "m", Slot = "sidebar", Render = function() return UI.Text({ Text = "x", Tone = "red" }) end })"#,
    );
    assert!(flush(&mut vm).is_err());
    let got = mounts(&mut rx);
    let [(_, Some(m))] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert!(m.nodes.is_empty());
    assert_eq!(m.slot, UiSlot::Sidebar);
    assert!(m.problem.contains("Tone"), "{}", m.problem);
    assert!(m.problem.len() <= ui::MAX_PROBLEM);
}

#[test]
fn the_same_problem_again_is_not_sent_and_the_next_good_draw_clears_it() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Bad = h7.Root:Value(true)
        UI:Mount({ Id = "m", Slot = "sidebar", Render = function()
            return UI.Text({ Text = "x", Tone = if Bad:Get() then "red" else "ok" })
        end })
    "#,
    );
    assert!(flush(&mut vm).is_err());
    assert_eq!(mounts(&mut rx).len(), 1);
    load(
        &mut vm,
        r#"UI:Mount({ Id = "m", Slot = "sidebar", Render = function()
            return UI.Text({ Text = "x", Tone = if Bad:Get() then "red" else "ok" })
        end })"#,
    );
    assert!(flush(&mut vm).is_err());
    assert!(
        mounts(&mut rx).is_empty(),
        "the same problem is not sent again"
    );
    vm.run(Entry::Event, |lua| lua.load("Bad:Set(false)").exec())
        .unwrap();
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = mounts(&mut rx);
    let m = got[0].1.as_ref().unwrap();
    assert_eq!((m.nodes[0].tone.as_str(), m.problem.as_str()), ("ok", ""));
}

#[test]
fn text_and_badge_take_a_motion_preset() {
    let (mut vm, mut rx) = vm();
    for (motion, want) in [
        ("spin", UiMotion::Spin),
        ("pulse", UiMotion::Pulse),
        ("sweep", UiMotion::Sweep),
        ("twinkle", UiMotion::Twinkle),
    ] {
        let nodes = draw(
            &mut vm,
            &mut rx,
            &format!(
                r#"UI.Row({{ Children = {{ UI.Text({{ Text = "a", Motion = "{motion}" }}), UI.Badge({{ Text = "b", Motion = "{motion}" }}) }} }})"#
            ),
        );
        assert_eq!(nodes[1].motion, Some(want as i32), "{motion}");
        assert_eq!(nodes[2].motion, Some(want as i32), "{motion}");
    }
    let still = draw(&mut vm, &mut rx, r#"UI.Text({ Text = "a" })"#);
    assert_eq!(still[0].motion, None);
    for src in [
        r#"UI.Text({ Text = "a", Motion = "bounce" })"#,
        r#"UI.Button({ Text = "a", Motion = "spin" })"#,
    ] {
        load(
            &mut vm,
            &format!(
                r#"UI:Mount({{ Id = "m", Slot = "sidebar", Render = function() return {src} end }})"#
            ),
        );
        let err = flush(&mut vm).unwrap_err().to_string();
        assert!(
            err.contains("h7/bad_argument") && err.contains("Motion"),
            "{src}: {err}"
        );
    }
}

#[test]
fn a_tree_exactly_max_depth_deep_draws_and_one_more_level_is_refused() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        function Nest(levels)
            local n = UI.Text({ Text = "leaf" })
            for _ = 2, levels do n = UI.Stack({ Children = { n } }) end
            return n
        end
    "#,
    );
    let nodes = draw(&mut vm, &mut rx, &format!("Nest({})", ui::MAX_DEPTH));
    assert_eq!(nodes.last().unwrap().depth as usize, ui::MAX_DEPTH - 1);
    load(
        &mut vm,
        &format!(
            r#"UI:Mount({{ Id = "deeper", Slot = "sidebar", Render = function() return Nest({}) end }})"#,
            ui::MAX_DEPTH + 1
        ),
    );
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(
        err.contains("h7/bad_argument") && err.contains("levels"),
        "{err}"
    );
}

#[test]
fn each_event_kind_runs_its_handler_or_sets_its_value() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Got = ""
        On = h7.Root:Value(false)
        Tab = h7.Root:Value("a")
        Sel = h7.Root:Value("a")
        Pick = h7.Root:Value("a")
        Text = h7.Root:Value("")
        local items = { { Id = "a", Label = "A" }, { Id = "b", Label = "B" } }
        UI:Mount({ Id = "m", Slot = "screen", Render = function()
            return UI.Stack({ Children = {
                UI.Button({ Text = "go", OnPress = function() Got = "pressed" end }),
                UI.List({ Items = items, Selected = Sel, OnActivate = function(id) Got = "open " .. id end }),
                UI.Toggle({ Label = "t", Value = On, OnChange = function(on) Got = "on " .. tostring(on) end }),
                UI.Select({ Label = "s", Items = items, Value = Pick }),
                UI.Tabs({ Tabs = items, Selected = Tab, Children = { UI.Divider({}), UI.Divider({}) } }),
                UI.Input({ Label = "i", Value = Text, OnSubmit = function(t) Got = "sent " .. t end }),
                UI.Form({ Options = { "x" }, OnSubmit = function() Got = "form" end }),
            } })
        end })
    "#,
    );
    flush(&mut vm).unwrap();
    mounts(&mut rx);
    // (path, kind, value, what the plugin holds after)
    let cases = [
        ("0", "press", "", "return Got", "pressed"),
        ("1", "press", "b", "return Got", "open b"),
        ("1", "select", "b", "return Sel:Get()", "b"),
        (
            "2",
            "toggle",
            "true",
            "return Got .. ' ' .. tostring(On:Get())",
            "on true true",
        ),
        ("3", "select", "b", "return Pick:Get()", "b"),
        ("4", "select", "b", "return Tab:Get()", "b"),
        ("5", "change", "hello", "return Text:Get()", "hello"),
        ("5", "submit", "", "return Got", "sent hello"),
        ("6", "submit", "", "return Got", "form"),
    ];
    for (path, kind, value, read, want) in cases {
        assert_eq!(
            act(&mut vm, "m", path, kind, value),
            Acted::Ran,
            "{path} {kind}"
        );
        let got: String = eval(&mut vm, read);
        assert_eq!(got, want, "{path} {kind}");
    }
    assert_eq!(flush(&mut vm).unwrap(), 1, "a handled event draws again");
}

#[test]
fn an_event_for_no_mount_node_or_handler_is_unknown_and_a_bad_value_is_bad() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, r#"Toggle = h7.Root:Value(false)"#);
    draw(
        &mut vm,
        &mut rx,
        r#"UI.Stack({ Children = {
            UI.Text({ Text = "x" }),
            UI.Toggle({ Label = "t", Value = Toggle }),
            UI.List({ Items = { { Id = "a", Label = "A" } }, Selected = scope:Computed(function() return "a" end) }),
        } })"#,
    );
    assert_eq!(act(&mut vm, "nope", "", "press", ""), Acted::Unknown);
    assert_eq!(act(&mut vm, "m", "9", "press", ""), Acted::Unknown);
    assert_eq!(
        act(&mut vm, "m", "0", "press", ""),
        Acted::Unknown,
        "a text answers nothing"
    );
    assert_eq!(
        act(&mut vm, "m", "2", "select", "a"),
        Acted::Unknown,
        "a read-only Selected answers no select"
    );
    assert!(matches!(
        act(&mut vm, "m", "1", "toggle", "maybe"),
        Acted::Bad(_)
    ));
    assert!(matches!(act(&mut vm, "m", "1", "wave", ""), Acted::Bad(_)));
}

#[test]
fn removing_or_unmounting_a_mount_posts_none() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        A = UI:Mount({ Id = "a", Slot = "sidebar", Render = function() return UI.Text({ Text = "a" }) end })
        UI:Mount({ Id = "b", Slot = "toast", Render = function() return UI.Text({ Text = "b" }) end })
    "#,
    );
    flush(&mut vm).unwrap();
    mounts(&mut rx);
    load(&mut vm, r#"A:Remove() UI:Unmount("b") UI:Unmount("never")"#);
    flush(&mut vm).unwrap();
    let got = mounts(&mut rx);
    assert_eq!(got, [("a".to_string(), None), ("b".to_string(), None)]);
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 0);
}

#[test]
fn a_mount_spec_that_does_not_fit_its_slot_is_a_bad_argument() {
    let (mut vm, _rx) = vm();
    load(&mut vm, "function R() return UI.Divider({}) end");
    for spec in [
        r#"{ Id = "git/branch", Slot = "status", Render = R }"#,
        r#"{ Id = "x", Slot = "panel", Render = R }"#,
        r#"{ Id = "x", Slot = "status", Show = "now", Render = R }"#,
        r#"{ Id = "x", Slot = "screen", Show = "later", Render = R }"#,
        r#"{ Id = "x", Slot = "card", Render = R }"#,
        r#"{ Id = "x", Slot = "card", Target = "thread/1", Render = R }"#,
        r#"{ Id = "x", Slot = "decoration", Target = "h7://you/laptop/thread/1", Render = R }"#,
        r#"{ Id = "x", Slot = "status", At = 3, Render = R }"#,
        r#"{ Id = "x", Slot = "status", Target = "thread/1", Render = R }"#,
        r#"{ Id = "x", Slot = "sidebar", Target = "h7://you/laptop/thread/1", Render = R }"#,
        r#"{ Id = "x", Slot = "status", Place = "status", Render = R }"#,
        r#"{ Id = "x", Slot = "status", Order = 0/0, Render = R }"#,
    ] {
        bad_argument(&mut vm, &format!("UI:Mount({spec})"));
    }
}

#[test]
fn a_thread_mount_carries_its_target_and_entry() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        UI:Mount({ Id = "d", Slot = "decoration", Target = "h7://you/laptop/thread/1", At = 7,
            Render = function() return UI.Badge({ Text = "+2" }) end })
        UI:Mount({ Id = "s", Slot = "screen", Show = "idle", Title = "Saver",
            Render = function() return UI.Divider({}) end })
    "#,
    );
    flush(&mut vm).unwrap();
    let got = mounts(&mut rx);
    let d = got[0].1.as_ref().unwrap();
    assert_eq!(
        (d.slot, d.target.as_str(), d.at),
        (UiSlot::Decoration, "h7://you/laptop/thread/1", 7)
    );
    let s = got[1].1.as_ref().unwrap();
    assert_eq!((s.slot, s.show), (UiSlot::Screen, UiShow::Idle));
}

#[test]
fn a_status_mount_may_name_its_thread() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        UI:Mount({ Id = "b", Slot = "status", Target = "h7://you/laptop/thread/1",
            Render = function() return UI.Badge({ Text = "main" }) end })
        UI:Mount({ Id = "all", Slot = "status",
            Render = function() return UI.Badge({ Text = "any" }) end })
    "#,
    );
    flush(&mut vm).unwrap();
    let got = mounts(&mut rx);
    let mut targets: Vec<(&str, &str)> = got
        .iter()
        .map(|(id, m)| (id.as_str(), m.as_ref().unwrap().target.as_str()))
        .collect();
    targets.sort();
    assert_eq!(targets, [("all", ""), ("b", "h7://you/laptop/thread/1")]);
}

#[test]
fn replacing_a_mount_with_a_new_slot_sends_it_even_when_the_tree_is_the_same() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        function R() return UI.Text({ Text = "same" }) end
        UI:Mount({ Id = "x", Slot = "status", Title = "X", Render = R })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    mounts(&mut rx);
    load(
        &mut vm,
        r#"UI:Mount({ Id = "x", Slot = "sidebar", Title = "Y", Order = 3, Render = R })"#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = mounts(&mut rx);
    let m = got[0].1.as_ref().unwrap();
    assert_eq!(
        (m.slot, m.title.as_str(), m.order),
        (UiSlot::Sidebar, "Y", 3.0)
    );
    assert_eq!(flush(&mut vm).unwrap(), 0, "and only once");
}

#[test]
fn titles_names_and_counts_are_capped() {
    let (mut vm, _rx) = vm();
    load(&mut vm, "function R() return UI.Divider({}) end");
    bad_argument(
        &mut vm,
        &format!(
            r#"UI:Mount({{ Id = "t", Slot = "sidebar", Title = string.rep("x", {}), Render = R }})"#,
            ui::MAX_TITLE + 1
        ),
    );
    load(
        &mut vm,
        &format!(
            r#"for i = 1, {} do UI:Mount({{ Id = "s" .. i, Slot = "sidebar", Render = R }}) end"#,
            ui::MAX_MOUNTS
        ),
    );
    bad_argument(
        &mut vm,
        r#"UI:Mount({ Id = "one-more", Slot = "sidebar", Render = R })"#,
    );
    // Replacing one that is there is not one more.
    load(
        &mut vm,
        r#"UI:Mount({ Id = "s2", Slot = "status", Title = "again", Render = R })"#,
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
fn a_palette_and_words_go_out_once_and_again_only_when_they_change() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r##"
        UI:Palette("dusk", { Label = "Dusk", Colors = { bg = "#101010", accent = "#FFAA00" } })
        UI:Palette("dusk", { Label = "Dusk", Colors = { accent = "#ffaa00", bg = "#101010" } })
        UI:Words("calm", { Label = "Calm", Words = { "breathing", "pondering" } })
    "##,
    );
    let got = accents(&mut rx);
    assert_eq!(got.len(), 2, "the same palette again is not sent: {got:?}");
    let dusk = got[0].1.as_ref().unwrap();
    assert_eq!(dusk.kind, AccentKind::Palette);
    let colors: Vec<(&str, &str)> = dusk
        .colors
        .iter()
        .map(|c| (c.tone.as_str(), c.color.as_str()))
        .collect();
    assert_eq!(
        colors,
        [("accent", "#ffaa00"), ("bg", "#101010")],
        "in tone order"
    );
    let calm = got[1].1.as_ref().unwrap();
    assert_eq!((calm.kind, calm.words.len()), (AccentKind::Words, 2));
    load(
        &mut vm,
        r#"UI:RemoveAccent("calm") UI:RemoveAccent("never")"#,
    );
    assert_eq!(accents(&mut rx), [("calm".to_string(), None)]);
}

#[test]
fn an_accent_that_does_not_fit_is_a_bad_argument() {
    let (mut vm, _rx) = vm();
    for src in [
        r##"UI:Palette("p", { Label = "P", Colors = { accent = "orange" } })"##,
        r##"UI:Palette("p", { Label = "P", Colors = { link = "#000000" } })"##,
        r##"UI:Palette("p", { Label = "P", Colors = {} })"##,
        r##"UI:Palette("a/b", { Label = "P", Colors = { ok = "#00ff00" } })"##,
        r##"UI:Words("w", { Label = "W", Words = {} })"##,
        r##"UI:Words("w", { Words = { "x" } })"##,
    ] {
        bad_argument(&mut vm, src);
    }
    load(
        &mut vm,
        &format!(
            r#"for i = 1, {} do UI:Words("w" .. i, {{ Label = "W", Words = {{ "x" }} }}) end"#,
            ui::MAX_ACCENTS
        ),
    );
    bad_argument(
        &mut vm,
        r#"UI:Words("one-more", { Label = "W", Words = { "x" } })"#,
    );
}

#[test]
fn commands_and_keys_run_their_handlers() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        Got = nil
        Input:Command("wt", function(inv) Got = inv.Args .. "|" .. tostring(inv.Thread) end)
        Input:Key("toggle", function(inv) Got = "key" end)
    "#,
    );
    assert!(
        vm.run(Entry::Key, |lua| ui::command(
            lua,
            "wt",
            "add x",
            Some("h7://o/n/thread/1")
        ))
        .unwrap()
    );
    let got: String = eval(&mut vm, "return Got");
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
fn a_removed_handler_no_longer_runs() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"
        H = Input:Command("wt", function() end)
        H:Remove()
    "#,
    );
    assert!(
        !vm.run(Entry::Key, |lua| ui::command(lua, "wt", "", None))
            .unwrap()
    );
}

#[test]
fn clear_forgets_every_mount() {
    let (mut vm, _rx) = vm();
    load(
        &mut vm,
        r#"UI:Mount({ Id = "a", Slot = "sidebar", Render = function() return UI.Text({ Text = "a" }) end })"#,
    );
    flush(&mut vm).unwrap();
    assert_eq!(
        vm.run(Entry::Event, |lua| Ok(ui::clear(lua))).unwrap(),
        ["a"]
    );
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 0);
}

#[test]
fn a_flush_with_no_change_renders_nothing_and_refresh_renders_again() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Renders = 0
        S = UI:Mount({ Id = "n", Slot = "sidebar", Render = function()
            Renders += 1
            return UI.Text({ Text = "n" })
        end })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    assert_eq!(eval::<i64>(&mut vm, "return Renders"), 1);
    assert_eq!(flush(&mut vm).unwrap(), 0);
    assert_eq!(
        eval::<i64>(&mut vm, "return Renders"),
        1,
        "no change: no render"
    );
    load(&mut vm, "S:Refresh()");
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 1);
    assert_eq!(flush(&mut vm).unwrap(), 0, "same tree: nothing sent");
    assert_eq!(eval::<i64>(&mut vm, "return Renders"), 2);
    assert_eq!(mounts(&mut rx).len(), 1, "only the first draw went out");
}

#[test]
fn a_failing_render_keeps_its_last_tree_while_the_others_draw() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Fail = h7.Root:Value(false)
        Name = h7.Root:Value("a")
        UI:Mount({ Id = "a-bad", Slot = "sidebar", Render = function()
            if Fail:Get() then error("boom") end
            return UI.Text({ Text = Name:Get() })
        end })
        UI:Mount({ Id = "b-good", Slot = "sidebar", Render = function()
            return UI.Text({ Text = Name:Get() })
        end })
    "#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 2);
    mounts(&mut rx);
    vm.run(Entry::Event, |lua| {
        lua.load("Fail:Set(true); Name:Set('b')").exec()
    })
    .unwrap();
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("boom"), "{err}");
    let got = mounts(&mut rx);
    assert_eq!(got.len(), 2, "{got:?}");
    // The failing one keeps its last tree and says why.
    let bad = got[0].1.as_ref().unwrap();
    assert_eq!(got[0].0, "a-bad");
    assert_eq!(bad.nodes[0].text, "a");
    assert!(bad.problem.contains("boom"), "{}", bad.problem);
    assert_eq!(got[1].0, "b-good");
    assert_eq!(got[1].1.as_ref().unwrap().nodes[0].text, "b");
}

/// Fills the channel and the backlog: the next post is refused.
fn fill(vm: &mut Vm) {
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
}

/// Empties the channel and the backlog.
fn drain(vm: &mut Vm, rx: &mut Rx) {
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
}

#[test]
fn a_mount_that_did_not_go_out_is_sent_once_the_outbox_has_room() {
    let (mut vm, mut rx) = vm_with(1);
    load(
        &mut vm,
        r#"UI:Mount({ Id = "f", Slot = "sidebar", Render = function() return UI.Text({ Text = "late" }) end })"#,
    );
    fill(&mut vm);
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("h7/plugin_flood"), "{err}");
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 1);
    drain(&mut vm, &mut rx);
    assert_eq!(flush(&mut vm).unwrap(), 1);
    let got = mounts(&mut rx);
    assert_eq!(got[0].1.as_ref().unwrap().nodes[0].text, "late");
}

#[test]
fn a_removal_that_did_not_go_out_is_sent_at_the_next_flush() {
    let (mut vm, mut rx) = vm_with(1);
    load(
        &mut vm,
        r#"S = UI:Mount({ Id = "r", Slot = "sidebar", Render = function() return UI.Text({ Text = "a" }) end })"#,
    );
    assert_eq!(flush(&mut vm).unwrap(), 1);
    mounts(&mut rx);
    load(&mut vm, "S:Remove()");
    fill(&mut vm);
    assert!(flush(&mut vm).is_err());
    drain(&mut vm, &mut rx);
    assert_eq!(flush(&mut vm).unwrap(), 1);
    assert_eq!(mounts(&mut rx), [("r".to_string(), None)]);
    assert_eq!(vm.run(Entry::Event, |lua| Ok(ui::pending(lua))).unwrap(), 0);
}

#[test]
fn a_node_cannot_be_forged_or_given_a_component_ui_has_not() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Locked = getmetatable(UI.Text({}))
        UI:Mount({ Id = "fake", Slot = "sidebar", Render = function()
            return { t = "Text", p = { Text = "forged" }, c = {} }
        end })
    "#,
    );
    let locked: String = eval(&mut vm, "return Locked");
    assert_eq!(locked, "UI node");
    assert_eq!(flush(&mut vm).unwrap(), 0, "a plain table draws nothing");
    assert!(mounts(&mut rx).is_empty());
    load(
        &mut vm,
        r#"UI:Mount({ Id = "bogus", Slot = "sidebar", Render = function()
            local n = UI.Text({ Text = "x" })
            n.t = "Window"
            return n
        end })"#,
    );
    let err = flush(&mut vm).unwrap_err().to_string();
    assert!(err.contains("h7/bad_argument"), "{err}");
}

#[test]
fn ui_offers_exactly_the_contract_components() {
    let (mut vm, _rx) = vm();
    for gone in [
        "Column",
        "Box",
        "Spacer",
        "KeyHint",
        "Time",
        "Spinner",
        "Diff",
        "TextField",
        "NumberField",
        "Surface",
    ] {
        let there: bool = eval(&mut vm, &format!("return UI.{gone} ~= nil"));
        assert!(!there, "UI.{gone} is gone");
    }
    for c in ui::COMPONENTS {
        let there: bool = eval(&mut vm, &format!("return UI.{c} ~= nil"));
        assert!(there, "UI.{c}");
    }
}

#[test]
fn a_picker_mount_hears_the_ask_a_window_shows_and_draws_its_rows() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Rows = h7.Root:Value({})
        Lit = h7.Root:Value("")
        Heard = {}
        UI:Mount({ Id = "picker", Slot = "sidebar",
            OnAsk = function(kind, event)
                table.insert(Heard, kind)
                if kind == "ask_shown" then
                    local items = {}
                    for _, c in event.Choices do
                        table.insert(items, { Id = c.Id, Label = string.upper(c.Label) })
                    end
                    Rows:Set(items)
                elseif kind == "ask_highlight" then
                    Lit:Set(event.Id)
                end
            end,
            Render = function()
                return UI.List({ Items = Rows:Get(), Selected = Lit:Get() })
            end })
    "#,
    );
    flush(&mut vm).unwrap();
    mounts(&mut rx);
    let shown = r#"{"Prompt":"h7://local/n/plugin/a/prompt/1","Form":"pick","Question":"Which?","Choices":[{"Id":"x","Label":"ex"},{"Id":"y","Label":"why"}]}"#;
    assert_eq!(act(&mut vm, "picker", "", "ask_shown", shown), Acted::Ran);
    assert_eq!(
        act(&mut vm, "picker", "", "ask_highlight", r#"{"Id":"y"}"#),
        Acted::Ran
    );
    flush(&mut vm).unwrap();
    let got = mounts(&mut rx);
    let nodes = &got.last().unwrap().1.as_ref().unwrap().nodes;
    let rows: Vec<(&str, &str)> = nodes[0]
        .items
        .iter()
        .map(|i| (i.id.as_str(), i.label.as_str()))
        .collect();
    assert_eq!(rows, [("x", "EX"), ("y", "WHY")]);
    assert_eq!(nodes[0].selected, "y");
    assert_eq!(
        eval::<String>(&mut vm, "return table.concat(Heard, ',')"),
        "ask_shown,ask_highlight"
    );
    // Not JSON, or not an object: the window's mistake.
    assert!(matches!(
        act(&mut vm, "picker", "", "ask_query", "nope"),
        Acted::Bad(_)
    ));
    // A mount with no OnAsk does not hear it.
    load(
        &mut vm,
        r#"UI:Mount({ Id = "plain", Slot = "sidebar", Render = function() return UI.Text({ Text = "a" }) end })"#,
    );
    assert_eq!(
        act(&mut vm, "plain", "", "ask_query", r#"{"Text":"a"}"#),
        Acted::Unknown
    );
}

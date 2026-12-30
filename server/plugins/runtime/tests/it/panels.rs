//! Plugin panels (spec 9.6): `UI:SetPanel` and `UI:RemovePanel` in the VM.
//! A panel goes out as a listed screen mount `panel.<id>`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::future;
use h7_plugins_runtime::outbox::{MountOut, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::ui::intent::Call;
use h7_plugins_runtime::ui::{self, Acted};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugins::{UiComponent, UiItem, UiNode, UiRow, UiShow, UiSlot};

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
    // Every test's plugin has the command `sync`; it keeps what it got.
    load(
        &mut vm,
        r#"
        UI = h7:GetService("UI")
        h7:GetService("Input"):Command("sync", function(inv) Got = inv end)
    "#,
    );
    (vm, rx)
}

fn load(vm: &mut Vm, src: &str) {
    vm.run(Entry::Load, |lua| lua.load(src).exec()).unwrap();
}

/// Every panel posted so far, as its mount: (panel id, mount).
fn panels(rx: &mut tokio::sync::mpsc::Receiver<Outgoing>) -> Vec<(String, Option<MountOut>)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Mount { id, mount } = o {
            let id = id.strip_prefix(ui::PANEL_PREFIX).expect("a panel's mount");
            out.push((id.to_string(), mount.map(|m| *m)));
        }
    }
    out
}

/// The element nodes of a panel's mount (the root's children).
fn elements(m: &MountOut) -> &[UiNode] {
    &m.nodes[1..]
}

/// One element of every kind, each with all its fields set.
const EVERY_KIND: &str = r#"
    UI:SetPanel("status", { Title = "Sync", Elements = {
        { Id = "t", Kind = "text", Text = "up to date", Tone = "ok" },
        { Id = "l", Kind = "list", Items = { { Label = "a", Detail = "1" }, { Label = "b" } } },
        { Id = "g", Kind = "table", Columns = { "file", "state" }, Rows = { { "x.rs", "new" } } },
        { Id = "p", Kind = "progress", Label = "copy", Value = 0.5, Detail = "3 of 6" },
        { Id = "f", Kind = "form", Options = { "sync.interval" } },
        { Id = "b", Kind = "button", Label = "Sync now", Command = "sync", Args = "--all" },
    } })
"#;

/// Element node `i` of a panel's mount.
fn node(i: usize, key: &str, component: UiComponent) -> UiNode {
    UiNode {
        path: i.to_string(),
        depth: 1,
        component: component as i32,
        key: key.into(),
        ..UiNode::default()
    }
}

#[test]
fn set_panel_sends_a_listed_screen_mount_with_every_kind_built() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    let got = panels(&mut rx);
    let item = |id: &str, label: &str, detail: &str| UiItem {
        id: id.into(),
        label: label.into(),
        detail: detail.into(),
        ..UiItem::default()
    };
    let want = MountOut {
        slot: UiSlot::Screen,
        show: UiShow::Listed,
        title: "Sync".into(),
        order: 0.0,
        target: String::new(),
        at: 0,
        client: String::new(),
        nodes: vec![
            UiNode {
                component: UiComponent::Stack as i32,
                ..UiNode::default()
            },
            UiNode {
                text: "up to date".into(),
                tone: "ok".into(),
                ..node(0, "t", UiComponent::Text)
            },
            UiNode {
                items: vec![item("1", "a", "1"), item("2", "b", "")],
                ..node(1, "l", UiComponent::List)
            },
            UiNode {
                columns: vec!["file".into(), "state".into()],
                rows: vec![UiRow {
                    cells: vec!["x.rs".into(), "new".into()],
                }],
                ..node(2, "g", UiComponent::Table)
            },
            UiNode {
                label: "copy".into(),
                value: 0.5,
                detail: "3 of 6".into(),
                ..node(3, "p", UiComponent::Progress)
            },
            UiNode {
                options: vec!["sync.interval".into()],
                ..node(4, "f", UiComponent::Form)
            },
            UiNode {
                text: "Sync now".into(),
                events: vec!["press".into()],
                ..node(5, "b", UiComponent::Button)
            },
        ],
        problem: String::new(),
    };
    assert_eq!(got, vec![("status".to_string(), Some(want))]);
}

/// Presses `path` of panel `id`'s mount from thread `thread`.
fn press(vm: &mut Vm, id: &str, path: &str, kind: &str) -> Acted {
    let mount = format!("{}{id}", ui::PANEL_PREFIX);
    let (path, kind) = (path.to_string(), kind.to_string());
    vm.run(Entry::Event, move |lua| {
        ui::act(lua, &mount, &path, &kind, "", Some("h7://local/t1"))
    })
    .unwrap()
}

#[test]
fn a_press_on_a_panel_button_runs_its_command_with_its_args_and_thread() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    panels(&mut rx);
    assert_eq!(press(&mut vm, "status", "5", "press"), Acted::Ran);
    let got: (String, String) = vm
        .run(Entry::Event, |lua| {
            lua.load("return Got.Args, Got.Thread").eval()
        })
        .unwrap();
    assert_eq!(got, ("--all".to_string(), "h7://local/t1".to_string()));
}

#[test]
fn a_panel_answers_only_a_press_on_a_button() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    panels(&mut rx);
    for (id, path, kind) in [
        ("status", "0", "press"),
        ("status", "4", "submit"),
        ("status", "5", "toggle"),
        ("status", "6", "press"),
        ("status", "05", "press"),
        ("status", "", "press"),
        ("other", "5", "press"),
    ] {
        assert_eq!(
            press(&mut vm, id, path, kind),
            Acted::Unknown,
            "{id} {path} {kind}"
        );
    }
}

#[test]
fn a_panel_button_whose_command_went_is_unknown() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    panels(&mut rx);
    vm.run(Entry::Event, |lua| Ok(ui::clear(lua))).unwrap();
    assert_eq!(press(&mut vm, "status", "5", "press"), Acted::Unknown);
}

#[test]
fn a_mount_id_that_starts_like_a_panel_is_refused() {
    let (mut vm, _rx) = vm();
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load(
                r#"UI:Mount({ Id = "panel.x", Slot = "sidebar", Render = function() return UI.Text({ Text = "x" }) end })"#,
            )
            .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn a_panel_id_too_long_for_its_mount_id_is_refused() {
    let (mut vm, mut rx) = vm();
    let id = "x".repeat(ui::MAX_PANEL_ID + 1);
    let err = vm
        .run(Entry::Load, move |lua| {
            lua.load(format!(
                r#"UI:SetPanel("{id}", {{ Title = "P", Elements = {{}} }})"#
            ))
            .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert!(panels(&mut rx).is_empty());
}

#[test]
fn a_text_element_without_a_tone_is_normal() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"UI:SetPanel("p", { Title = "P", Elements = { { Id = "t", Kind = "text", Text = "hi" } } })"#,
    );
    let got = panels(&mut rx);
    let panel = got[0].1.as_ref().unwrap();
    assert_eq!(elements(panel)[0].tone, "normal");
}

#[test]
fn the_same_panel_again_sends_nothing() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    assert_eq!(panels(&mut rx).len(), 1);
    load(&mut vm, EVERY_KIND);
    assert!(panels(&mut rx).is_empty());
}

#[test]
fn a_changed_panel_is_sent_whole() {
    let (mut vm, mut rx) = vm();
    let set = |text: &str| {
        format!(
            r#"UI:SetPanel("p", {{ Title = "P", Elements = {{ {{ Id = "a", Kind = "text", Text = "a" }}, {{ Id = "b", Kind = "text", Text = "{text}" }} }} }})"#
        )
    };
    load(&mut vm, &set("one"));
    panels(&mut rx);
    load(&mut vm, &set("two"));
    let got = panels(&mut rx);
    let panel = got[0].1.as_ref().unwrap();
    assert_eq!(elements(panel).len(), 2);
    assert_eq!(elements(panel)[1].text, "two");
}

#[test]
fn remove_panel_sends_none() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    panels(&mut rx);
    load(&mut vm, r#"UI:RemovePanel("status")"#);
    assert_eq!(panels(&mut rx), vec![("status".to_string(), None)]);
}

#[test]
fn removing_a_panel_that_is_not_shown_sends_nothing() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, r#"UI:RemovePanel("never")"#);
    assert!(panels(&mut rx).is_empty());
}

#[test]
fn a_panel_set_again_after_its_removal_is_sent() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    load(&mut vm, r#"UI:RemovePanel("status")"#);
    load(&mut vm, EVERY_KIND);
    let got = panels(&mut rx);
    assert_eq!(got.len(), 3);
    assert!(got[2].1.is_some());
}

#[test]
fn a_button_naming_a_command_the_plugin_did_not_register_is_refused() {
    let (mut vm, mut rx) = vm();
    let src = r#"UI:SetPanel("p", { Title = "P", Elements = {
        { Id = "b", Kind = "button", Label = "Go", Command = "other" } } })"#;
    let err = vm
        .run(Entry::Load, |lua| lua.load(src).exec())
        .unwrap_err()
        .to_string();
    assert!(err.contains("h7/bad_argument"), "{err}");
    assert!(err.contains("not one of this plugin's commands"), "{err}");
    assert!(panels(&mut rx).is_empty());
}

#[test]
fn refused_panels_are_bad_arguments_and_send_nothing() {
    let big = "x".repeat(ui::MAX_TEXT + 1);
    let title = "x".repeat(257);
    let many = |n: usize, each: &str| vec![each; n].join(", ");
    let elements =
        |body: &str| format!(r#"UI:SetPanel("p", {{ Title = "P", Elements = {{ {body} }} }})"#);
    let cases: Vec<(&str, String)> = vec![
        (
            "an id that is not one segment",
            r#"UI:SetPanel("a/b", { Title = "P", Elements = {} })"#.into(),
        ),
        (
            "an id of dots",
            r#"UI:SetPanel("..", { Title = "P", Elements = {} })"#.into(),
        ),
        (
            "an id that is not a string",
            r#"UI:SetPanel(3, { Title = "P", Elements = {} })"#.into(),
        ),
        ("no panel table", r#"UI:SetPanel("p", "P")"#.into()),
        ("no Title", r#"UI:SetPanel("p", { Elements = {} })"#.into()),
        ("no Elements", r#"UI:SetPanel("p", { Title = "P" })"#.into()),
        (
            "a field the panel has not",
            r#"UI:SetPanel("p", { Title = "P", Elements = {}, Place = "x" })"#.into(),
        ),
        (
            "a long title",
            format!(r#"UI:SetPanel("p", {{ Title = "{title}", Elements = {{}} }})"#),
        ),
        (
            "an unknown kind",
            elements(r#"{ Id = "a", Kind = "chart" }"#),
        ),
        ("no kind", elements(r#"{ Id = "a", Text = "x" }"#)),
        ("no id", elements(r#"{ Kind = "text", Text = "x" }"#)),
        (
            "a bad element id",
            elements(r#"{ Id = "a b", Kind = "text", Text = "x" }"#),
        ),
        (
            "a field of another kind",
            elements(r#"{ Id = "a", Kind = "text", Text = "x", Value = 1 }"#),
        ),
        (
            "an unknown field",
            elements(r#"{ Id = "a", Kind = "text", Text = "x", Color = "red" }"#),
        ),
        (
            "a text without Text",
            elements(r#"{ Id = "a", Kind = "text" }"#),
        ),
        (
            "a list without Items",
            elements(r#"{ Id = "a", Kind = "list" }"#),
        ),
        (
            "an item without Label",
            elements(r#"{ Id = "a", Kind = "list", Items = { { Detail = "d" } } }"#),
        ),
        (
            "a table without Rows",
            elements(r#"{ Id = "a", Kind = "table", Columns = { "c" } }"#),
        ),
        (
            "a row with too few cells",
            elements(r#"{ Id = "a", Kind = "table", Columns = { "c", "d" }, Rows = { { "1" } } }"#),
        ),
        (
            "a progress without Value",
            elements(r#"{ Id = "a", Kind = "progress", Label = "l" }"#),
        ),
        (
            "a form without Options",
            elements(r#"{ Id = "a", Kind = "form" }"#),
        ),
        (
            "a button without Command",
            elements(r#"{ Id = "a", Kind = "button", Label = "Go" }"#),
        ),
        (
            "a button without Label",
            elements(r#"{ Id = "a", Kind = "button", Command = "sync" }"#),
        ),
        (
            "duplicate ids",
            elements(
                r#"{ Id = "a", Kind = "text", Text = "x" }, { Id = "a", Kind = "text", Text = "y" }"#,
            ),
        ),
        (
            "an unknown tone",
            elements(r#"{ Id = "a", Kind = "text", Text = "x", Tone = "red" }"#),
        ),
        (
            "a value above 1",
            elements(r#"{ Id = "a", Kind = "progress", Value = 1.5 }"#),
        ),
        (
            "a value below 0",
            elements(r#"{ Id = "a", Kind = "progress", Value = -0.1 }"#),
        ),
        (
            "a value of NaN",
            elements(r#"{ Id = "a", Kind = "progress", Value = 0/0 }"#),
        ),
        (
            "a value that is not a number",
            elements(r#"{ Id = "a", Kind = "progress", Value = "half" }"#),
        ),
        (
            "a string that is too long",
            elements(&format!(r#"{{ Id = "a", Kind = "text", Text = "{big}" }}"#)),
        ),
        (
            "Elements that is not a list",
            elements(r#"x = { Id = "a", Kind = "text", Text = "x" }"#),
        ),
        (
            "too many elements",
            elements(
                &(0..=ui::MAX_ELEMENTS)
                    .map(|i| format!(r#"{{ Id = "e{i}", Kind = "text", Text = "x" }}"#))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ),
        (
            "too many items",
            elements(&format!(
                r#"{{ Id = "a", Kind = "list", Items = {{ {} }} }}"#,
                many(ui::MAX_ROWS + 1, r#"{ Label = "x" }"#)
            )),
        ),
        (
            "too many columns",
            elements(&format!(
                r#"{{ Id = "a", Kind = "table", Columns = {{ {} }}, Rows = {{}} }}"#,
                many(ui::MAX_COLUMNS + 1, r#""c""#)
            )),
        ),
        (
            "too many options",
            elements(&format!(
                r#"{{ Id = "a", Kind = "form", Options = {{ {} }} }}"#,
                many(ui::MAX_OPTIONS + 1, r#""o""#)
            )),
        ),
        (
            "more text than a panel holds",
            elements(
                &(0..ui::MAX_PANEL_BYTES / ui::MAX_TEXT + 1)
                    .map(|i| {
                        format!(
                            r#"{{ Id = "e{i}", Kind = "text", Text = string.rep("x", {}) }}"#,
                            ui::MAX_TEXT
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ),
    ];
    for (why, src) in cases {
        let (mut vm, mut rx) = vm();
        let err = vm
            .run(Entry::Load, |lua| lua.load(&src).exec())
            .expect_err(why)
            .to_string();
        assert!(err.contains("h7/bad_argument"), "{why}: {err}");
        assert!(panels(&mut rx).is_empty(), "{why}: nothing is sent");
    }
}

#[test]
fn a_plugin_has_at_most_max_panels() {
    let (mut vm, mut rx) = vm();
    for i in 0..ui::MAX_PANELS {
        load(
            &mut vm,
            &format!(r#"UI:SetPanel("p{i}", {{ Title = "P", Elements = {{}} }})"#),
        );
    }
    // Setting a shown panel again still works.
    load(
        &mut vm,
        r#"UI:SetPanel("p0", { Title = "Again", Elements = {} })"#,
    );
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load(r#"UI:SetPanel("one-more", { Title = "P", Elements = {} })"#)
                .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    assert_eq!(panels(&mut rx).len(), ui::MAX_PANELS + 1);
}

#[test]
fn set_panel_needs_a_colon() {
    let (mut vm, _rx) = vm();
    let err = vm
        .run(Entry::Load, |lua| {
            lua.load(r#"UI.SetPanel("p", { Title = "P", Elements = {} })"#)
                .exec()
        })
        .unwrap_err();
    assert!(err.to_string().contains("with a colon"), "{err}");
}

#[test]
fn clear_forgets_the_panels_sent() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    panels(&mut rx);
    vm.run(Entry::Event, |lua| Ok(ui::clear(lua))).unwrap();
    // The handler went with clear: register it again.
    load(
        &mut vm,
        r#"h7:GetService("Input"):Command("sync", function() end)"#,
    );
    load(&mut vm, EVERY_KIND);
    assert_eq!(panels(&mut rx).len(), 1, "sent again, not deduplicated");
}

// To, OnClose and Show (contract spec 5.7): a panel is a mount, so
// every intent that works on a mount works on a panel.

fn client(token: &str) -> String {
    format!("h7://you/laptop/client/{token}")
}

/// A call from window `token`.
fn call(token: &str) -> Call<'static> {
    Call {
        thread: None,
        caller: Some(i::Caller {
            kind: i::CallerKind::Window as i32,
            client: Some(client(token)),
            thread: None,
            token: token.into(),
        }),
        request: None,
    }
}

fn command(vm: &mut Vm, name: &str, call: Call<'static>) -> i::CommandReply {
    let name = name.to_string();
    vm.run(Entry::Key, move |lua| ui::run_command(lua, &name, "", call))
        .unwrap()
        .expect("a handler")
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

fn eval<T: mlua::FromLua + Send + 'static>(vm: &mut Vm, src: &str) -> T {
    let src = src.to_string();
    vm.run(Entry::Event, move |lua| lua.load(&src).eval())
        .unwrap()
}

/// The mount panel `id` went out as last.
fn sent(got: &[(String, Option<MountOut>)], id: &str) -> MountOut {
    got.iter()
        .rev()
        .find(|(p, _)| p == id)
        .and_then(|(_, m)| m.clone())
        .unwrap_or_else(|| panic!("panel {id} was not sent"))
}

#[test]
fn to_sets_the_window_that_draws_a_panel() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input = h7:GetService("Input")
        UI:SetPanel("everyone", { Title = "E", Elements = {} })
        Input:Command("open", function(inv)
            UI:SetPanel("mine", { Title = "M", Elements = {} })
            UI:SetPanel("shared", { Title = "S", Elements = {}, To = "all" })
            UI:SetPanel("named", { Title = "N", Elements = {}, To = inv.Caller })
        end)
    "#,
    );
    command(&mut vm, "open", call("t1"));
    let got = panels(&mut rx);
    assert_eq!(sent(&got, "everyone").client, "", "outside a handler");
    assert_eq!(sent(&got, "mine").client, client("t1"), "the caller's");
    assert_eq!(sent(&got, "shared").client, "");
    assert_eq!(sent(&got, "named").client, client("t1"));
}

#[test]
fn a_panel_moved_to_another_window_is_sent_again() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input = h7:GetService("Input")
        Input:Command("open", function(inv)
            UI:SetPanel("p", { Title = "P", Elements = {}, To = inv.Caller })
        end)
    "#,
    );
    command(&mut vm, "open", call("t1"));
    command(&mut vm, "open", call("t1"));
    assert_eq!(panels(&mut rx).len(), 1, "the same window: nothing new");
    command(&mut vm, "open", call("t2"));
    let got = panels(&mut rx);
    assert_eq!(got.len(), 1);
    assert_eq!(sent(&got, "p").client, client("t2"));
}

#[test]
fn a_set_with_no_to_keeps_the_window_a_panel_has() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input = h7:GetService("Input")
        Count = 0
        local function draw()
            UI:SetPanel("plugins", { Title = "Plugins", Elements = {
                { Id = "n", Kind = "text", Text = tostring(Count) },
            } })
        end
        draw()
        Input:Command("manager", function()
            Count += 1
            draw()
        end)
        Input:Command("mine", function()
            UI:SetPanel("mine", { Title = "M", Elements = {} })
        end)
        Input:Command("redraw", function()
            UI:SetPanel("mine", { Title = "M2", Elements = {} })
        end)
    "#,
    );
    assert_eq!(sent(&panels(&mut rx), "plugins").client, "", "set at load");

    // Redrawn from a handler with no To: it stays for every window.
    command(&mut vm, "manager", call("t1"));
    let got = panels(&mut rx);
    assert_eq!(got.len(), 1, "the count changed");
    assert_eq!(sent(&got, "plugins").client, "");

    // A new panel takes the caller's window, and keeps it when another
    // window's handler sets it again.
    command(&mut vm, "mine", call("t1"));
    assert_eq!(sent(&panels(&mut rx), "mine").client, client("t1"));
    command(&mut vm, "redraw", call("t2"));
    assert_eq!(sent(&panels(&mut rx), "mine").client, client("t1"));

    // Outside a handler too.
    load(
        &mut vm,
        r#"UI:SetPanel("mine", { Title = "M3", Elements = {} })"#,
    );
    assert_eq!(sent(&panels(&mut rx), "mine").client, client("t1"));

    // Once removed, the default applies again.
    load(&mut vm, r#"UI:RemovePanel("mine")"#);
    panels(&mut rx);
    command(&mut vm, "redraw", call("t2"));
    assert_eq!(sent(&panels(&mut rx), "mine").client, client("t2"));
}

#[test]
fn inv_open_opens_a_panel() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input = h7:GetService("Input")
        Input:Command("manager", function(inv)
            UI:SetPanel("plugins", { Title = "Plugins", Elements = {} })
            inv:Open("panel.plugins")
        end)
    "#,
    );
    let reply = command(&mut vm, "manager", call("t1"));
    assert_eq!(reply.outcome(), i::Outcome::Handled);
    assert_eq!(reply.intents.len(), 1);
    let it = &reply.intents[0];
    assert_eq!(it.kind(), i::IntentKind::Open);
    let view = it.view.as_ref().expect("a view");
    assert_eq!(view.kind(), i::ViewKind::Mount);
    assert_eq!(view.mount.as_deref(), Some("panel.plugins"));
    assert_eq!(sent(&panels(&mut rx), "plugins").client, client("t1"));
}

#[test]
fn on_close_runs_when_the_person_closes_a_panel_and_when_its_window_goes() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Input = h7:GetService("Input")
        Closed = 0
        UI:SetPanel("everyone", { Title = "E", Elements = {},
            OnClose = function() Closed += 100 end })
        Input:Command("open", function()
            UI:SetPanel("p", { Title = "P", Elements = {},
                OnClose = function() Closed += 1 end })
        end)
    "#,
    );
    command(&mut vm, "open", call("t1"));
    panels(&mut rx);

    // The person closes it: OnClose runs, the panel stays.
    let mount = format!("{}p", ui::PANEL_PREFIX);
    assert!(
        vm.run(Entry::Event, move |lua| ui::closed(lua, &mount))
            .unwrap()
    );
    assert!(deliver_all(&mut vm).is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return Closed"), 1);
    assert!(panels(&mut rx).is_empty());

    // A panel that is not there is not closed.
    let none = format!("{}never", ui::PANEL_PREFIX);
    assert!(
        !vm.run(Entry::Event, move |lua| ui::closed(lua, &none))
            .unwrap()
    );

    // Another window's session ends: nothing goes.
    let other = client("t2");
    let gone = vm
        .run(Entry::Event, move |lua| ui::window_gone(lua, &other))
        .unwrap();
    assert_eq!(gone, 0);
    assert!(panels(&mut rx).is_empty());

    // Its own window's session ends: it goes, and OnClose runs again.
    // The panel every window draws stays.
    let own = client("t1");
    let gone = vm
        .run(Entry::Event, move |lua| ui::window_gone(lua, &own))
        .unwrap();
    assert_eq!(gone, 1);
    assert_eq!(panels(&mut rx), vec![("p".to_string(), None)]);
    assert!(deliver_all(&mut vm).is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return Closed"), 2);

    // It went: set again, it is new, so a caller of the gone window gets
    // it again. Accepted, as for UI:Mount: the host has no such window.
    command(&mut vm, "open", call("t1"));
    let got = panels(&mut rx);
    assert_eq!(got.len(), 1);
    assert_eq!(sent(&got, "p").client, client("t1"));
}

#[test]
fn the_latest_on_close_is_the_one_that_runs() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        Ran = ""
        UI:SetPanel("p", { Title = "P", Elements = {}, OnClose = function() Ran = "first" end })
        UI:SetPanel("p", { Title = "P", Elements = {}, OnClose = function() Ran = "second" end })
    "#,
    );
    assert_eq!(panels(&mut rx).len(), 1, "the same panel goes out once");
    let mount = format!("{}p", ui::PANEL_PREFIX);
    assert!(
        vm.run(Entry::Event, move |lua| ui::closed(lua, &mount))
            .unwrap()
    );
    deliver_all(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Ran"), "second");
}

#[test]
fn show_overrides_listed() {
    let (mut vm, mut rx) = vm();
    load(
        &mut vm,
        r#"
        UI:SetPanel("plain", { Title = "P", Elements = {} })
        UI:SetPanel("now", { Title = "N", Elements = {}, Show = "now" })
        UI:SetPanel("idle", { Title = "I", Elements = {}, Show = "idle" })
    "#,
    );
    let got = panels(&mut rx);
    assert_eq!(sent(&got, "plain").show, UiShow::Listed);
    assert_eq!(sent(&got, "now").show, UiShow::Now);
    assert_eq!(sent(&got, "idle").show, UiShow::Idle);

    // A changed Show is a changed panel.
    load(
        &mut vm,
        r#"UI:SetPanel("plain", { Title = "P", Elements = {}, Show = "now" })"#,
    );
    let got = panels(&mut rx);
    assert_eq!(sent(&got, "plain").show, UiShow::Now);
}

#[test]
fn bad_to_on_close_and_show_are_refused() {
    let (mut vm, mut rx) = vm();
    for (src, says) in [
        (r#"Show = "later""#, "Show is one of listed, now, idle"),
        (r#"Show = 1"#, "Show is a string"),
        (
            r#"To = "everyone""#,
            "UI:SetPanel: To is a Caller or \"all\"",
        ),
        (r#"To = 5"#, "UI:SetPanel: To is a Caller or \"all\""),
        (r#"OnClose = "close""#, "OnClose is a function"),
    ] {
        let src = format!(r#"UI:SetPanel("p", {{ Title = "P", Elements = {{}}, {src} }})"#);
        let err = vm
            .run(Entry::Load, move |lua| lua.load(&src).exec())
            .unwrap_err()
            .to_string();
        assert!(err.contains("h7/bad_argument"), "{err}");
        assert!(err.contains(says), "{err}");
    }
    assert!(panels(&mut rx).is_empty());
}

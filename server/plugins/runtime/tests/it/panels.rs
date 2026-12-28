//! Plugin panels (spec 9.6): `UI:SetPanel` and `UI:RemovePanel` in the VM.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::bridge;
use h7_plugins_runtime::outbox::{Outbox, Outgoing, PanelOut};
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};
use h7_plugins_runtime::{future, ui};
use h7_services_api::pb::plugins::{PanelElement, PanelElementKind, PanelItem, PanelRow};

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
    // Every test's plugin has the command `sync`.
    load(
        &mut vm,
        r#"
        UI = h7:GetService("UI")
        h7:GetService("Input"):Command("sync", function() end)
    "#,
    );
    (vm, rx)
}

fn load(vm: &mut Vm, src: &str) {
    vm.run(Entry::Load, |lua| lua.load(src).exec()).unwrap();
}

/// Every panel item posted so far: (id, panel).
fn panels(rx: &mut tokio::sync::mpsc::Receiver<Outgoing>) -> Vec<(String, Option<PanelOut>)> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if let Outgoing::Panel { id, panel } = o {
            out.push((id, panel.map(|p| *p)));
        }
    }
    out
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

fn element(id: &str, kind: PanelElementKind) -> PanelElement {
    PanelElement {
        id: id.into(),
        kind: kind as i32,
        ..PanelElement::default()
    }
}

#[test]
fn set_panel_sends_the_panel_with_every_kind_built() {
    let (mut vm, mut rx) = vm();
    load(&mut vm, EVERY_KIND);
    let got = panels(&mut rx);
    let want = PanelOut {
        title: "Sync".into(),
        elements: vec![
            PanelElement {
                text: "up to date".into(),
                tone: "ok".into(),
                ..element("t", PanelElementKind::Text)
            },
            PanelElement {
                items: vec![
                    PanelItem {
                        label: "a".into(),
                        detail: "1".into(),
                    },
                    PanelItem {
                        label: "b".into(),
                        detail: String::new(),
                    },
                ],
                ..element("l", PanelElementKind::List)
            },
            PanelElement {
                columns: vec!["file".into(), "state".into()],
                rows: vec![PanelRow {
                    cells: vec!["x.rs".into(), "new".into()],
                }],
                ..element("g", PanelElementKind::Table)
            },
            PanelElement {
                label: "copy".into(),
                value: 0.5,
                detail: "3 of 6".into(),
                ..element("p", PanelElementKind::Progress)
            },
            PanelElement {
                options: vec!["sync.interval".into()],
                ..element("f", PanelElementKind::Form)
            },
            PanelElement {
                label: "Sync now".into(),
                command: "sync".into(),
                args: "--all".into(),
                ..element("b", PanelElementKind::Button)
            },
        ],
    };
    assert_eq!(got, vec![("status".to_string(), Some(want))]);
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
    assert_eq!(panel.elements[0].tone, "normal");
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
    assert_eq!(panel.elements.len(), 2);
    assert_eq!(panel.elements[1].text, "two");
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

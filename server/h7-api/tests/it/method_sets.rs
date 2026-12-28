//! Rust against the IDL (design spec 12.4; it generalises
//! h7-lua/tests/types.rs): for every hosted service, the methods declared in
//! apis/<key>/*.d.luau, the generated list and the live table
//! `h7:GetService` returns are the same set, in both directions.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{Fake, fails, grant_all, registry, vm};
use h7_api::{HOSTED, Host, registry as services};
use mlua::Table;

/// The members of `declare extern type <name> with` in apis/<key>/.
fn idl_methods(key: &str, name: &str) -> BTreeSet<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apis")
        .join(key);
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.to_string_lossy().ends_with(".d.luau") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let mut inside = false;
        for line in text.lines() {
            if line == format!("declare extern type {name} with") {
                inside = true;
            } else if inside && line == "end" {
                inside = false;
            } else if inside && line.starts_with('\t') && !line.starts_with("\t\t") {
                let code = line.trim();
                if code.starts_with("--") {
                    continue;
                }
                let code = code.strip_prefix("function ").unwrap_or(code);
                let code = code.strip_prefix("read ").unwrap_or(code);
                let end = code
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(code.len());
                found.insert(code[..end].to_string());
            }
        }
    }
    assert!(
        !found.is_empty(),
        "no methods for {name} in {}",
        dir.display()
    );
    found
}

fn live_methods(table: &Table) -> BTreeSet<String> {
    table
        .pairs::<String, mlua::Value>()
        .map(|pair| {
            let (name, value) = pair.unwrap();
            assert!(value.is_function(), "{name} is not a function");
            name
        })
        .collect()
}

#[test]
fn every_hosted_service_matches_its_idl_both_ways() {
    let fake = Arc::new(Fake::default());
    let registry = registry(&fake);
    let lua = vm(&registry, grant_all("probe"));
    assert_eq!(HOSTED.len(), 4);
    for name in HOSTED {
        let svc = services::service(name).unwrap();
        let idl = idl_methods(svc.key, name);
        let host = registry.host(name).unwrap();
        let generated: BTreeSet<String> = host.methods().iter().map(|m| m.to_string()).collect();
        let table: Table = lua
            .load(format!("return h7:GetService('{name}')"))
            .eval()
            .unwrap();
        let live = live_methods(&table);
        assert_eq!(
            idl,
            generated,
            "{name}: missing from the generated list: {:?}, missing from apis/: {:?}",
            idl.difference(&generated).collect::<Vec<_>>(),
            generated.difference(&idl).collect::<Vec<_>>()
        );
        assert_eq!(
            generated,
            live,
            "{name}: missing from the table: {:?}, extra in the table: {:?}",
            generated.difference(&live).collect::<Vec<_>>(),
            live.difference(&generated).collect::<Vec<_>>()
        );
    }
}

#[test]
fn every_host_names_its_service() {
    let fake = Arc::new(Fake::default());
    for host in [
        Host::Tasks(fake.clone()),
        Host::Log(fake.clone()),
        Host::Notify(fake.clone()),
        Host::Clipboard(fake),
    ] {
        assert!(HOSTED.contains(&host.name()));
    }
}

#[test]
fn get_service_returns_the_same_table_each_time() {
    let fake = Arc::new(Fake::default());
    let lua = vm(&registry(&fake), grant_all("probe"));
    lua.load(
        r#"
        assert(h7:GetService("Tasks") == h7:GetService("Tasks"))
        assert(h7:GetService("Log") ~= h7:GetService("Tasks"))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn calls_reach_the_host_with_typed_arguments() {
    let fake = Arc::new(Fake::default());
    let lua = vm(&registry(&fake), grant_all("probe"));
    lua.load(
        r#"
        local Tasks = h7:GetService("Tasks")
        local Log = h7:GetService("Log")
        local Notify = h7:GetService("Notify")
        assert(Tasks:Now() == 42)
        Tasks:Delay(250, function() end)
        assert(Tasks:Spawn(function() return "spawned" end) == "spawned")
        Log:Info("hello", { n = 1 })
        assert(Log:Problem("bad").code == "bad")
        local ok, err = Notify:Send({ Title = "t", Body = "b", Urgency = "critical" })
        assert(ok == true and err == nil)
        "#,
    )
    .exec()
    .unwrap();
    assert_eq!(
        fake.calls(),
        [
            "probe Tasks.Now",
            "probe Tasks.Delay 250",
            "probe Tasks.Spawn",
            "probe Log.Info hello {\"n\":1}",
            "probe Log.Problem bad",
            "probe Notify.Send t | b | critical",
        ]
    );
}

#[test]
fn never_returning_methods_raise() {
    let fake = Arc::new(Fake::default());
    let lua = vm(&registry(&fake), grant_all("probe"));
    let err = fails(&lua, r#"h7:GetService("Log"):Fail("broken")"#);
    assert!(err.contains("probe/broken"), "{err}");
}

#[test]
fn bad_arguments_are_refused_before_the_host() {
    let fake = Arc::new(Fake::default());
    let lua = vm(&registry(&fake), grant_all("probe"));
    let err = fails(
        &lua,
        r#"h7:GetService("Notify"):Send({ Title = "t", Body = "b", Urgency = "loud" })"#,
    );
    assert!(err.contains("h7/bad_argument: Note.Urgency: "), "{err}");
    assert!(
        err.contains(r#""loud" is not one of "low", "normal", "critical""#),
        "{err}"
    );
    let err = fails(&lua, r#"h7:GetService("Notify"):Send("hi")"#);
    assert!(
        err.contains("h7/bad_argument: Note must be a table"),
        "{err}"
    );
    let err = fails(&lua, r#"h7:GetService("Notify"):Send({ Body = "b" })"#);
    assert!(err.contains("h7/bad_argument: Note.Title: "), "{err}");
    let err = fails(
        &lua,
        r#"h7:GetService("Notify"):Send({ Title = {}, Body = "b" })"#,
    );
    assert!(err.contains("h7/bad_argument: Note.Title: "), "{err}");
    let err = fails(&lua, r#"h7.GetService("Tasks")"#);
    assert!(
        err.contains("h7/bad_argument: call h7:GetService with a colon"),
        "{err}"
    );
    let err = fails(&lua, r#"h7:GetService(7)"#);
    assert!(
        err.contains("h7/bad_argument: h7:GetService takes a service name"),
        "{err}"
    );
    let err = fails(&lua, r#"h7:GetService("Tasks").Now()"#);
    assert!(
        err.contains("h7/bad_argument: call Tasks:Now with a colon"),
        "{err}"
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[test]
fn the_table_is_read_only() {
    let fake = Arc::new(Fake::default());
    let lua = vm(&registry(&fake), grant_all("probe"));
    let err = fails(&lua, r#"h7:GetService("Tasks").Now = nil"#);
    assert!(err.contains("readonly"), "{err}");
}

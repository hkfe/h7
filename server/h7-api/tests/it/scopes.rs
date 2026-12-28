//! A plugin gets only what its manifest declared (design spec 4.1, 4.5):
//! the service, its version range and its scopes.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::common;

use std::sync::Arc;

use common::{Fake, fails, grant_all, registry, vm};
use h7_api::Grant;

#[test]
fn a_missing_scope_is_denied_and_named() {
    let mut grant = Grant::new("reader");
    grant.declare("sessions", "^2.0", &["read"]).unwrap();
    assert!(grant.require("Sessions", "read").is_ok());
    let err = grant.require("Sessions", "drive").unwrap_err().to_string();
    assert!(err.contains("h7/scope_denied"), "{err}");
    assert!(
        err.contains("reader") && err.contains("Sessions") && err.contains("drive"),
        "{err}"
    );
}

#[test]
fn a_scoped_method_checks_the_grant_before_the_host() {
    let fake = Arc::new(Fake::default());
    let registry = registry(&fake);
    let lua = vm(&registry, grant_all("copier"));
    // Copy needs no scope; Read needs read, which grant_all lacks.
    lua.load(r#"assert(h7:GetService("Clipboard"):Copy("hi") == true)"#)
        .exec()
        .unwrap();
    let err = fails(&lua, r#"h7:GetService("Clipboard"):Read({})"#);
    assert!(
        err.contains("h7/scope_denied: copier needs the read scope of Clipboard"),
        "{err}"
    );
    assert_eq!(fake.calls(), ["copier Clipboard.Copy hi"]);

    let mut grant = Grant::new("reader");
    grant.declare("clipboard", "^2.0", &["read"]).unwrap();
    let lua = vm(&registry, grant);
    lua.load(r#"assert(h7:GetService("Clipboard"):Read({}) == "copied")"#)
        .exec()
        .unwrap();
    assert_eq!(
        fake.calls(),
        ["copier Clipboard.Copy hi", "reader Clipboard.Read"]
    );
}

#[test]
fn a_dot_call_with_another_table_is_refused_before_the_host() {
    let fake = Arc::new(Fake::default());
    let registry = registry(&fake);
    let mut grant = Grant::new("reader");
    grant.declare("clipboard", "^2.0", &["read"]).unwrap();
    let lua = vm(&registry, grant);
    let err = fails(&lua, r#"h7:GetService("Clipboard").Read({})"#);
    assert!(
        err.contains("h7/bad_argument: call Clipboard:Read with a colon"),
        "{err}"
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[test]
fn a_scope_grants_what_it_implies() {
    let mut grant = Grant::new("driver");
    grant.declare("sessions", "^2.0", &["bypass"]).unwrap();
    for scope in ["bypass", "drive", "read"] {
        assert!(grant.has("Sessions", scope), "{scope}");
    }
}

#[test]
fn an_undeclared_service_is_denied() {
    let grant = Grant::new("quiet");
    let err = grant.require("Sessions", "read").unwrap_err().to_string();
    assert!(err.contains("h7/service_undeclared"), "{err}");
}

#[test]
fn a_manifest_cannot_declare_what_does_not_exist() {
    let mut grant = Grant::new("typo");
    assert!(
        grant
            .declare("nope", "^2.0", &[])
            .unwrap_err()
            .contains("nope")
    );
    assert!(
        grant
            .declare("sessions", "^2.0", &["fly"])
            .unwrap_err()
            .contains("fly")
    );
    assert!(
        grant
            .declare("sessions", "two", &[])
            .unwrap_err()
            .contains("two")
    );
}

#[test]
fn get_service_checks_the_manifest() {
    let fake = Arc::new(Fake::default());
    let mut grant = Grant::new("partial");
    grant.declare("tasks", "^2.0", &[]).unwrap();
    grant.declare("log", "^3.0", &[]).unwrap();
    grant.declare("sessions", "^2.0", &["read"]).unwrap();
    let lua = vm(&registry(&fake), grant);

    lua.load(r#"assert(h7:GetService("Tasks"):Now() == 42)"#)
        .exec()
        .unwrap();
    let err = fails(&lua, r#"h7:GetService("Notify")"#);
    assert!(
        err.contains("h7/service_undeclared: partial does not declare notify"),
        "{err}"
    );
    let err = fails(&lua, r#"h7:GetService("Nope")"#);
    assert!(
        err.contains("h7/service_undeclared: Nope is not a service"),
        "{err}"
    );
    let err = fails(&lua, r#"h7:GetService("Log")"#);
    assert!(
        err.contains("h7/service_version: partial asks for log ^3.0, but H7 has 2.0.0"),
        "{err}"
    );
    // Declared, but this build has no host for it yet.
    let err = fails(&lua, r#"h7:GetService("Sessions")"#);
    assert!(err.contains("h7/unavailable"), "{err}");
}

#[test]
fn a_hand_written_host_serves_a_declared_service_only() {
    // UI and Input have no generated host yet: h7-server hands in a
    // function that makes their table, behind the same checks.
    let fake = Arc::new(Fake::default());
    let mut registry = (*registry(&fake)).clone();
    registry.insert_with("UI", |lua, grant| {
        let table = lua.create_table()?;
        table.set("Owner", grant.plugin().to_string())?;
        Ok(table)
    });
    let registry = Arc::new(registry);
    let mut grant = Grant::new("drawer");
    grant.declare("ui", "^2.0", &[]).unwrap();
    let lua = vm(&registry, grant);
    lua.load(r#"assert(h7:GetService("UI").Owner == "drawer")"#)
        .exec()
        .unwrap();
    let lua = vm(&registry, Grant::new("plain"));
    let err = fails(&lua, r#"h7:GetService("UI")"#);
    assert!(err.contains("h7/service_undeclared"), "{err}");
    let mut grant = Grant::new("typist");
    grant.declare("input", "^2.0", &[]).unwrap();
    let lua = vm(&registry, grant);
    let err = fails(&lua, r#"h7:GetService("Input")"#);
    assert!(err.contains("h7/unavailable"), "{err}");
}

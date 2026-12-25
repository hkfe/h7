//! Edge cases the sample schema does not reach, found by mutation testing
//! (cargo-mutants): emitter branches that only one-service or
//! everything-at-once schemas leave untested.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_gen::emit::rust::{self, RustOptions};
use h7_services_gen::emit::{OutFile, dluau, ts};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::load;
use h7_services_gen::validate::validate;

fn head(name: &str, key: &str) -> String {
    format!(
        "[service]\nname = \"{name}\"\nkey = \"{key}\"\nversion = \"1.0.0\"\ndoc = \"{name}.\"\n"
    )
}

/// Lowers and validates the files; a valid schema is the emitters' contract.
fn valid_ir(files: &[(&str, String)]) -> Ir {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    let ir = ir::lower(&parsed).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(validate(&ir), vec![]);
    ir
}

fn file<'a>(files: &'a [OutFile], path: &str) -> Option<&'a str> {
    files
        .iter()
        .find(|f| f.path == path)
        .map(|f| f.contents.as_str())
}

const CALL: &str = "[calls.get]\ndoc = \"Gets.\"\nargs = { id = { n = 1, type = \"string\" } }\n";
const SERVER_EVENT: &str = "[events.changed]\ndoc = \"Changed.\"\nvisibility = \"server-only\"\nfields = { id = { n = 1, type = \"string\" } }\n";
const REPLICATED_EVENT: &str = "[events.changed]\ndoc = \"Changed.\"\nvisibility = \"replicated\"\nfields = { id = { n = 1, type = \"string\" } }\n";
const REMOTE: &str = "[remotes.ping]\ndoc = \"Ping.\"\nkind = \"event\"\ndirection = \"both\"\nargs = { nonce = { n = 1, type = \"u64\" } }\nrate = \"1/s\"\n";
const REPLICATED_NODE: &str = "[nodes.Board]\ndoc = \"A board.\"\npath = \"board/{id}\"\nvisibility = \"replicated\"\n[nodes.Board.props]\ntitle = { n = 1, type = \"string\", visibility = \"replicated\" }\n";
const SERVER_NODE: &str = "[nodes.Board]\ndoc = \"A board.\"\npath = \"board/{id}\"\nvisibility = \"server-only\"\n[nodes.Board.props]\ntitle = { n = 1, type = \"string\", visibility = \"server-only\" }\n";
const TYPE_ONLY: &str =
    "[types.Blob]\ndoc = \"Bytes.\"\nfields = { hash = { n = 1, type = \"bytes\" } }\n";

#[test]
fn global_luau_lists_every_service_plugins_can_use_once() {
    let ir = valid_ir(&[
        ("a.toml", format!("{}{CALL}", head("Alpha", "alpha"))),
        ("b.toml", format!("{}{CALL}", head("Beta", "beta"))),
        (
            "c.toml",
            format!("{}{SERVER_EVENT}", head("Gamma", "gamma")),
        ),
        ("d.toml", format!("{}{TYPE_ONLY}", head("Delta", "delta"))),
    ]);
    let files = dluau::emit(&ir);
    let global = file(&files, "luau/Global.d.luau").unwrap();
    assert!(
        global.contains(
            "declare extern type H7 with\n\t--- The service named.\n\tfunction GetService(self, name: \"Alpha\"): Alpha\n\tfunction GetService(self, name: \"Beta\"): Beta\n\tfunction GetService(self, name: \"Gamma\"): Gamma\nend\n"
        ),
        "{global}"
    );
    assert_eq!(
        global.matches("The service named.").count(),
        1,
        "the doc line comes once, before the first overload: {global}"
    );
    assert!(
        !global.contains("\"Delta\""),
        "a service with only types has no table: {global}"
    );
}

#[test]
fn plugin_events_are_every_event_of_a_valid_schema() {
    let ir = valid_ir(&[(
        "c.toml",
        format!("{}{SERVER_EVENT}", head("Gamma", "gamma")),
    )]);
    let s = &ir.services[0];
    let names: Vec<_> = dluau::plugin_events(&ir, s)
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["changed"]);
}

/// A TS client file exists only for a service a client can use: one with a
/// call, a remote, a replicated event or a replicated node.
#[test]
fn ts_clients_exist_only_for_services_clients_can_reach() {
    let cases = [
        ("call", CALL, true),
        ("remote", REMOTE, true),
        ("replicated event", REPLICATED_EVENT, true),
        ("replicated node", REPLICATED_NODE, true),
        ("server-only event", SERVER_EVENT, false),
        ("server-only node", SERVER_NODE, false),
        ("type only", TYPE_ONLY, false),
        ("empty", "", false),
    ];
    for (what, body, client) in cases {
        let ir = valid_ir(&[("t.toml", format!("{}{body}", head("Tee", "tee")))]);
        let files = ts::emit(&ir);
        let index = file(&files, "ts/index.ts").unwrap();
        assert_eq!(
            file(&files, "ts/tee.ts").is_some(),
            client,
            "{what}: {:?}",
            files.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
        assert_eq!(
            index.contains("from \"./tee.js\""),
            client,
            "{what}: {index}"
        );
    }
}

#[test]
fn ts_doc_comments_are_one_line_and_cannot_close_early() {
    let body = "[calls.get]\ndoc = \"  First line.\\n\\n  Second */ line.  \"\nargs = { id = { n = 1, type = \"string\" } }\n";
    let ir = valid_ir(&[("t.toml", format!("{}{body}", head("Tee", "tee")))]);
    let files = ts::emit(&ir);
    let tee = file(&files, "ts/tee.ts").unwrap();
    assert!(tee.contains("First line. Second * / line."), "{tee}");
    assert!(!tee.contains("Second */"), "{tee}");
}

/// prost-build writes no module for a package with no messages or enums; the
/// generator gives it an empty module instead of failing.
#[test]
fn a_service_without_messages_gets_an_empty_prost_module() {
    let ir = valid_ir(&[
        ("a.toml", head("Alpha", "alpha")),
        ("b.toml", format!("{}{TYPE_ONLY}", head("Beta", "beta"))),
    ]);
    let mods = rust::prost_modules(&ir).unwrap();
    let keys: Vec<_> = mods.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["common", "alpha", "beta"]);
    assert_eq!(mods[1].1, "", "alpha has nothing to compile");
    assert!(mods[2].1.contains("pub struct Blob"), "{}", mods[2].1);
    let src = rust::emit(&ir, &RustOptions { luau: true }).unwrap();
    assert!(src.contains("pub mod alpha {}"), "{src}");
    assert!(src.contains("pub mod beta {"), "{src}");
}

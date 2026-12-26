//! Edge cases the sample schema does not reach, found by mutation testing
//! (cargo-mutants): emitter branches that a one-schema-has-everything
//! fixture leaves untested, name-rule boundaries, the error text and the CLI.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsStr;

use h7_services_gen::emit::rust::{self, RustOptions};
use h7_services_gen::emit::{OutFile, dluau, proto, rust_luau, ts};
use h7_services_gen::error::{Diag, GenError};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::types::parse_type;
use h7_services_gen::validate::{is_pascal, is_snake, validate};
use h7_services_gen::{load, lock};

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

/// Every problem the lowering or validation reports for one file.
fn problems(text: &str) -> Vec<String> {
    let parsed = load::parse_str("t.toml", text).unwrap();
    match ir::lower(&[parsed]) {
        Err(d) => d.iter().map(ToString::to_string).collect(),
        Ok(ir) => validate(&ir).iter().map(ToString::to_string).collect(),
    }
}

fn tee(body: &str) -> Vec<String> {
    problems(&format!("{}{body}", head("Tee", "tee")))
}

#[test]
fn pascal_and_snake_case_need_every_part_of_the_rule() {
    assert!(is_pascal("FooBar") && is_pascal("Foo2"));
    for bad in ["", "Foo_bar", "fooBar", "FOO"] {
        assert!(!is_pascal(bad), "{bad:?} is not PascalCase");
    }
    assert!(is_snake("foo_bar") && is_snake("foo2"));
    for bad in ["", "fooBar", "foo-bar", "foo__bar", "foo_", "Foo", "2foo"] {
        assert!(!is_snake(bad), "{bad:?} is not snake_case");
    }
    let p = problems(&head("", "tee"));
    assert!(
        p.iter()
            .any(|p| p.contains("service.name") && p.contains("PascalCase")),
        "an empty service name is refused: {p:?}"
    );
}

#[test]
fn field_numbers_reach_the_protobuf_maximum() {
    let ok = tee("[types.A.fields]\nx = { n = 536870911, type = \"string\" }\n");
    assert_eq!(ok, Vec::<String>::new());
    let p = tee("[types.A.fields]\nx = { n = 536870912, type = \"string\" }\n");
    assert!(
        p.iter().any(|p| p.contains("outside 1..=536870911")),
        "{p:?}"
    );
}

#[test]
fn both_halves_of_a_tool_are_checked() {
    for bad in ["Bad:name", "area:Bad", "area:ok.Bad"] {
        let p = tee(&format!("[calls.c]\nrequires = {{ tool = \"{bad}\" }}\n"));
        assert!(
            p.iter().any(|p| p.contains("calls.c.requires.tool")),
            "{bad}: {p:?}"
        );
    }
    assert_eq!(
        tee("[calls.c]\nrequires = { tool = \"area:ok.fine\" }\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_node_id_may_be_a_number() {
    let body =
        "[nodes.Board]\ndoc = \"A board.\"\npath = \"board/42\"\nvisibility = \"server-only\"\n";
    assert_eq!(tee(body), Vec::<String>::new());
}

#[test]
fn half_braced_node_ids_are_not_placeholders() {
    let body = "[nodes.A]\npath = \"x/{a\"\nvisibility = \"server-only\"\n[nodes.B]\npath = \"x/{b\"\nvisibility = \"server-only\"\n";
    let p = tee(body);
    assert!(p.iter().any(|p| p.contains("kind/id pairs")), "{p:?}");
    assert!(
        !p.iter().any(|p| p.contains("matches the same addresses")),
        "`{{a` and `{{b` are different ids, not placeholders: {p:?}"
    );
}

#[test]
fn a_name_repeated_inside_one_service_is_reported_once() {
    let body = "[types.Foo]\nfields = { a = { n = 1, type = \"string\" } }\n[enums.Foo]\nvalues = { a = 1 }\n";
    let p = tee(body);
    assert!(
        p.iter()
            .any(|p| p.contains("an enum and a message share this name")),
        "{p:?}"
    );
    assert!(
        !p.iter().any(|p| p.contains("Luau type")),
        "the Luau rule is only for names across services: {p:?}"
    );
}

#[test]
fn qualified_type_names_need_two_identifiers_and_a_capital() {
    for bad in ["other.Foo-x", "9x.Foo", "other.foo", "other.", ".Foo"] {
        assert!(parse_type(bad).is_err(), "{bad:?} is not a type");
    }
    assert!(parse_type("other.Foo").is_ok());
}

#[test]
fn schema_errors_list_every_problem() {
    let e = GenError::Schema(vec![
        Diag::new("a.toml", "types.A", "first"),
        Diag::new("b.toml", "calls.c", "second"),
    ]);
    assert_eq!(
        e.to_string(),
        "the schema has 2 problem(s):\n  a.toml: types.A: first\n  b.toml: calls.c: second"
    );
}

#[test]
fn only_a_missing_lock_reads_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    let missing = lock::read(&dir.path().join("fields.lock")).unwrap();
    assert_eq!(missing, lock::Lock::default());
    // A folder cannot be read as a file: that is an error, not an empty lock.
    let e = lock::read(dir.path()).unwrap_err();
    assert!(matches!(e, GenError::Io { .. }), "{e:?}");
}

fn cli(args: &[&OsStr]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_h7-services-gen"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn the_cli_exit_codes() {
    let usage = cli(&["--help".as_ref()]);
    assert_eq!(usage.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&usage.stderr).contains("usage: h7-services-gen"));

    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
    let lock = fixtures.join("fields.lock");
    let out = tempfile::tempdir().unwrap();
    let args: [&OsStr; 6] = [
        "--schema".as_ref(),
        fixtures.as_os_str(),
        "--lock".as_ref(),
        lock.as_os_str(),
        "--out".as_ref(),
        out.path().as_os_str(),
    ];
    let wrote = cli(&args);
    assert_eq!(wrote.status.code(), Some(0), "{wrote:?}");
    assert!(String::from_utf8_lossy(&wrote.stdout).starts_with("wrote "));
    let mut check = args.to_vec();
    check.push("--check".as_ref());
    let current = cli(&check);
    assert_eq!(current.status.code(), Some(0), "{current:?}");
    assert!(String::from_utf8_lossy(&current.stdout).contains("generated files are current"));

    let missing = out.path().join("no-such-schema");
    let failed = cli(&[
        "--schema".as_ref(),
        missing.as_os_str(),
        "--lock".as_ref(),
        lock.as_os_str(),
        "--out".as_ref(),
        out.path().as_os_str(),
    ]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).starts_with("error[h7::gen::io]"));
}

/// A type from another service used only inside a list or map still needs
/// that service's `.proto` imported, or protox cannot compile the output.
#[test]
fn types_inside_lists_and_maps_import_their_service() {
    for ty in ["list<beta.Blob>", "map<string, beta.Blob>"] {
        let body = format!(
            "[types.Holder]\ndoc = \"Holds.\"\nfields = {{ blobs = {{ n = 1, type = \"{ty}\" }} }}\n"
        );
        let ir = valid_ir(&[
            ("a.toml", format!("{}{body}", head("Alpha", "alpha"))),
            ("b.toml", format!("{}{TYPE_ONLY}", head("Beta", "beta"))),
        ]);
        let files = proto::emit(&ir);
        let alpha = file(&files, "proto/h7/svc/alpha.proto").unwrap();
        assert!(
            alpha.contains("import \"h7/svc/beta.proto\";"),
            "{ty}: {alpha}"
        );
        rust::emit(&ir, &RustOptions { luau: false }).unwrap();
    }
}

/// The Rust Luau bindings give a service a table when it has a call or an
/// event, the same rule as the `.d.luau` overloads.
#[test]
fn luau_tables_exist_for_calls_or_events() {
    let ir = valid_ir(&[
        ("a.toml", format!("{}{CALL}", head("Alpha", "alpha"))),
        (
            "c.toml",
            format!("{}{SERVER_EVENT}", head("Gamma", "gamma")),
        ),
        ("d.toml", format!("{}{TYPE_ONLY}", head("Delta", "delta"))),
    ]);
    let src = rust_luau::emit(&ir);
    assert!(src.contains("\"Alpha\" => alpha_table(lua, bridge).map(Some),"));
    assert!(src.contains("\"Gamma\" => gamma_table(lua, bridge).map(Some),"));
    assert!(!src.contains("\"Delta\" =>"));
    assert!(!src.contains("fn delta_table("));
}

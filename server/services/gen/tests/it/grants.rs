//! What a plugin may be granted, from the schema (contract spec 7.2):
//! `registry::GRANTS`, `METHODS.status`, `grants.json`, `gate_policy.json`,
//! the committed service `.d.luau` files and the Permissions section of a
//! service page, and the freshness check of the committed files.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::emit::{self, OutFile, dluau, docs, rust_grants, rust_registry};
use h7_services_gen::fmt::format_rust;
use h7_services_gen::ir::Ir;
use h7_services_gen::{build, generate};

/// A wire service `T` with every kind of scope, a param, a parked call and
/// two remotes; `P`, whose call needs `t:read`; and a local `UI`.
fn schema() -> Ir {
    let t = format!(
        r#"{}
[scopes.read]
doc = "See the status."
basic = true

[scopes.write]
doc = "Change things."
implies = ["read"]
sensitive = true
eager = true
tiers = ["official"]

[scopes.remote]
doc = "Reach a remote."
grantable = false
consent = "first_use"

[params.read]
kind = "paths"
token_tiers = {{ "$home" = ["official", "verified"] }}

[calls.status]
args = {{ path = {{ n = 1, type = "string" }}, token = {{ n = 3, type = "string", secret = true }} }}
requires = {{ tool = "t:read", workspace = "read" }}
vault = true

[calls.add]
requires = {{ tool = "t:write", workspace = "write" }}

[calls.fetch]
requires = {{ tool = "t:remote" }}
status = "parked"

[remotes.nudge]
kind = "event"
direction = "client-to-server"
args = {{ why = {{ n = 2, type = "string" }} }}
rate = "1/s"
requires = {{ tool = "t:read" }}

[remotes.flash]
kind = "event"
direction = "server-to-client"
rate = "1/s"
requires = {{ tool = "t:read" }}
"#,
        common::service_head("T", "t")
    );
    let p = format!(
        "{}[calls.poke]\nrequires = {{ tool = \"t:read\" }}\n",
        common::service_head("P", "p")
    );
    let ui = "[service]\nname = \"UI\"\nkey = \"ui\"\nversion = \"3.0.0\"\ndoc = \"UI.\"\nlocal = true\n\n[scopes.broadcast]\ndoc = \"Open views in every window.\"\n".to_string();
    common::valid_ir(&[("t.toml", t), ("p.toml", p), ("local/ui.toml", ui)])
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

fn file<'a>(files: &'a [OutFile], path: &str) -> &'a str {
    &files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no {path}"))
        .contents
}

#[test]
fn a_scope_holds_every_call_that_requires_its_tool_in_any_service() {
    let ir = schema();
    assert_eq!(
        rust_grants::methods(&ir, "t", "read"),
        ["p.poke", "t.status"]
    );
    assert_eq!(rust_grants::methods(&ir, "t", "write"), ["t.add"]);
    assert_eq!(
        rust_grants::methods(&ir, "ui", "broadcast"),
        Vec::<String>::new()
    );
}

#[test]
fn grants_lists_every_service_with_its_scopes_and_params() {
    let src = rust_registry::emit(&schema());
    format_rust(&src).unwrap();
    assert!(src.contains("    pub static GRANTS: &[ServiceGrant] = &[\n"));
    assert!(src.contains(
        "            ScopeDef { name: \"read\", doc: \"See the status.\", basic: true, implies: &[], grantable: true, sensitive: false, consent: Consent::None, eager: false, tiers: &[], methods: &[\"p.poke\", \"t.status\"] },\n"
    ));
    assert!(src.contains(
        "            ScopeDef { name: \"write\", doc: \"Change things.\", basic: false, implies: &[\"read\"], grantable: true, sensitive: true, consent: Consent::Install, eager: true, tiers: &[\"official\"], methods: &[\"t.add\"] },\n"
    ));
    assert!(src.contains(
        "name: \"remote\", doc: \"Reach a remote.\", basic: false, implies: &[], grantable: false, sensitive: false, consent: Consent::FirstUse,"
    ));
    assert!(src.contains(
        "            ParamDef { name: \"read\", kind: ParamKind::Paths, required: false, values: &[], token_tiers: &[(\"$home\", &[\"official\", \"verified\"])] },\n"
    ));
    // Sorted by key; the local service is in GRANTS though not on the wire.
    let keys: Vec<usize> = ["key: \"p\"", "key: \"t\"", "key: \"ui\""]
        .iter()
        .map(|k| src.find(&format!("ServiceGrant {{ {k}, ")).unwrap())
        .collect();
    assert!(keys.windows(2).all(|w| w[0] < w[1]));
    assert!(
        src.contains("ServiceGrant { key: \"ui\", version: (3, 0, 0), local: true, scopes: &[\n")
    );
    assert!(
        !src.contains("service: \"ui\""),
        "a local service has no METHODS entry"
    );
    assert!(src.contains("    pub fn grant(key: &str) -> Option<&'static ServiceGrant> {\n"));
}

#[test]
fn methods_carry_their_status() {
    let src = rust_registry::emit(&schema());
    assert!(src.contains(
        "pub static T_FETCH: MethodInfo = MethodInfo { service: \"t\", method: \"fetch\","
    ));
    assert!(src.contains("reply: \"h7.svc.t.FetchReply\", status: Status::Parked, level: Level::Stable, internal_for: &[], since: None, deprecated: None };"));
    assert!(src.contains("reply: \"h7.svc.t.AddReply\", status: Status::Served, level: Level::Stable, internal_for: &[], since: None, deprecated: None };"));
}

#[test]
fn grants_json_holds_the_same_data() {
    let ir = schema();
    let text = rust_grants::grants_json(&ir);
    assert!(text.starts_with("{\n  \"@generated\": \"@generated by h7-services-gen"));
    assert!(text.ends_with("}\n"));
    let v = json(&text);
    let write = &v["services"]["t"]["scopes"]["write"];
    assert_eq!(write["consent"], "install");
    assert_eq!(write["implies"], serde_json::json!(["read"]));
    assert_eq!(write["sensitive"], true);
    assert_eq!(write["eager"], true);
    assert_eq!(write["tiers"], serde_json::json!(["official"]));
    assert_eq!(write["methods"], serde_json::json!(["t.add"]));
    assert_eq!(
        v["services"]["t"]["scopes"]["remote"]["consent"],
        "first_use"
    );
    assert_eq!(v["services"]["t"]["scopes"]["remote"]["grantable"], false);
    assert_eq!(
        v["services"]["t"]["scopes"]["read"]["methods"],
        serde_json::json!(["p.poke", "t.status"])
    );
    assert_eq!(v["services"]["t"]["version"], "1.0.0");
    assert_eq!(v["services"]["t"]["local"], false);
    let read = &v["services"]["t"]["params"]["read"];
    assert_eq!(read["kind"], "paths");
    assert_eq!(
        read["token_tiers"]["$home"],
        serde_json::json!(["official", "verified"])
    );
    assert_eq!(v["services"]["ui"]["local"], true);
    assert_eq!(v["services"]["ui"]["scopes"]["broadcast"]["basic"], false);
    assert_eq!(v["methods"]["t.fetch"]["status"], "parked");
    assert_eq!(v["methods"]["t.add"]["workspace"], "write");
    assert_eq!(v["methods"]["t.add"]["tool"], "t:write");
    assert_eq!(v["methods"]["p.poke"]["isolation"], "I4");
    assert_eq!(
        v["legacy_tools"],
        serde_json::json!(["logs:read", "server:stop"])
    );
}

#[test]
fn the_gate_policy_lists_what_a_client_may_send_with_field_numbers() {
    let v = json(&rust_grants::gate_policy_json(&schema()));
    let status = &v["methods"]["t.status"];
    assert_eq!(status["tool"], "t:read");
    assert_eq!(status["request"], "h7.svc.t.StatusRequest");
    assert_eq!(status["args"]["path"]["n"], 1);
    assert_eq!(status["args"]["path"]["type"], "string");
    assert_eq!(status["args"]["token"]["n"], 3);
    assert_eq!(status["args"]["token"]["secret"], true);
    assert!(v["methods"]["p.poke"].is_object());
    assert!(
        v["methods"]["t.fetch"].is_null(),
        "a parked call is not sent"
    );
    assert_eq!(v["remotes"]["t.nudge"]["args"]["why"]["n"], 2);
    assert!(
        v["remotes"]["t.flash"].is_null(),
        "only the server sends it"
    );
    let text = rust_grants::gate_policy_json(&schema());
    assert!(
        !text.contains("\"ui."),
        "a local service is not on the wire"
    );
}

#[test]
fn every_service_has_a_committed_d_luau_and_a_parked_call_is_tagged() {
    let ir = schema();
    let committed = dluau::services(&ir);
    let paths: Vec<&str> = committed.iter().map(|f| f.path.as_str()).collect();
    // One file per service, in the schema's order.
    assert_eq!(
        paths,
        [
            "devtools/docs/types/services/UI.d.luau",
            "devtools/docs/types/services/P.d.luau",
            "devtools/docs/types/services/T.d.luau"
        ]
    );
    let out = dluau::emit(&ir);
    for name in ["T", "P", "UI"] {
        assert_eq!(
            file(
                &committed,
                &format!("devtools/docs/types/services/{name}.d.luau")
            ),
            file(&out, &format!("luau/{name}.d.luau"))
        );
    }
    let t = file(&committed, "devtools/docs/types/services/T.d.luau");
    assert!(
        t.contains("\t--- @tool t:remote\n\t--- @parked\n\t--- @since 1.0\n\tfunction Fetch(self)")
    );
    assert_eq!(t.matches("@parked").count(), 1);
}

#[test]
fn committed_holds_the_code_tables_and_the_grant_files() {
    let schema = common::fixtures().join("sample");
    let ir =
        build::load_checked(&schema, &schema.join("fields.lock")).unwrap_or_else(|e| panic!("{e}"));
    let files = emit::committed(&ir);
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    for path in [
        "server/services/schema/gen/errors.json",
        "server/services/schema/gen/grants.json",
        "server/services/schema/gen/gate_policy.json",
        "devtools/docs/types/services/Errors.d.luau",
        "devtools/docs/types/services/Sample.d.luau",
        "devtools/docs/types/services/Other.d.luau",
    ] {
        assert!(paths.contains(&path), "no {path} in {paths:?}");
    }
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    assert_eq!(paths, sorted);
}

#[test]
fn a_service_page_lists_its_scopes_and_what_they_allow() {
    let pages = docs::emit(&schema());
    let t = file(&pages, "docs/t.md");
    assert!(t.contains("## Permissions\n\n"));
    assert!(
        t.contains("| `t:read` | See the status. | basic | none | - | `p.poke`, `t.status` |\n")
    );
    assert!(t.contains("| `t:write` | Change things. | when listed (tiers: official); loads the plugin at start | at install; asked again when an update adds calls | `t:read` | `t.add` |\n"));
    assert!(
        t.contains("| `t:remote` | Reach a remote. | never | on first use | - | `t.fetch` |\n")
    );
    assert!(t.contains("| `read` | paths | no | - | `$home`: official, verified |\n"));
    // The section comes before the calls.
    assert!(t.find("## Permissions").unwrap() < t.find("## Calls").unwrap());
    let ui = file(&pages, "docs/ui.md");
    assert!(ui.contains(
        "| `ui:broadcast` | Open views in every window. | when listed | none | - | - |\n"
    ));
    // A service with no scopes, params or legacy tools has no section.
    let p = file(&pages, "docs/p.md");
    assert!(!p.contains("## Permissions"));
}

#[test]
fn a_service_page_names_the_legacy_tools_its_calls_need() {
    let c = format!(
        "{}[scopes.run]\ndoc = \"Run.\"\n[calls.run]\n[calls.log]\nrequires = {{ tool = \"logs:read\" }}\n[calls.stop]\nrequires = {{ tool = \"server:stop\" }}\n",
        common::service_head("C", "c")
    );
    let pages = docs::emit(&common::valid_ir(&[("c.toml", c)]));
    assert!(file(&pages, "docs/c.md").contains(
        "Legacy tools, kept by name for paired clients and never granted to a plugin (contract spec 7.1): `logs:read` (`c.log`), `server:stop` (`c.stop`).\n"
    ));
}

#[test]
fn the_committed_check_names_stale_missing_and_left_over_files() {
    let ir = schema();
    let files = emit::committed(&ir);
    let root = tempfile::tempdir().unwrap();
    for f in &files {
        let path = root.path().join(&f.path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &f.contents).unwrap();
    }
    assert_eq!(
        generate::stale_committed(root.path(), &files).unwrap(),
        Vec::<String>::new()
    );
    std::fs::write(root.path().join(rust_grants::GRANTS_PATH), "{}\n").unwrap();
    std::fs::write(root.path().join(rust_grants::GATE_POLICY_PATH), "{}\n").unwrap();
    std::fs::remove_file(root.path().join("devtools/docs/types/services/T.d.luau")).unwrap();
    std::fs::write(
        root.path().join("devtools/docs/types/services/Gone.d.luau"),
        "--!strict\n",
    )
    .unwrap();
    assert_eq!(
        generate::stale_committed(root.path(), &files).unwrap(),
        [
            "devtools/docs/types/services/T.d.luau is missing",
            "server/services/schema/gen/gate_policy.json differs",
            "server/services/schema/gen/grants.json differs",
            "devtools/docs/types/services/Gone.d.luau is not generated any more",
        ]
    );
    assert_eq!(
        generate::leftovers(root.path(), &files).unwrap(),
        ["devtools/docs/types/services/Gone.d.luau"]
    );
}

//! Scopes, params, call status and local services (spec 7.1): every key
//! parses, each rule refuses what it should, and local services stay off
//! the wire.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::emit::rust::{self, RustOptions};
use h7_services_gen::emit::{proto, ts};
use h7_services_gen::ir::{self, Param, Scope};
use h7_services_gen::model::{CallStatus, Consent, ParamKind};
use h7_services_gen::{load, validate};

fn head(name: &str, key: &str) -> String {
    common::service_head(name, key)
}

fn local_head(name: &str, key: &str) -> String {
    format!(
        "[service]\nname = \"{name}\"\nkey = \"{key}\"\nversion = \"3.0.0\"\ndoc = \"{name}.\"\nlocal = true\n"
    )
}

/// Every problem the generator reports: the lowering's, else validation's.
fn problems(files: &[(&str, String)]) -> Vec<String> {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    match ir::lower(&parsed) {
        Err(d) => d.iter().map(ToString::to_string).collect(),
        Ok(ir) => validate::validate(&ir)
            .iter()
            .map(ToString::to_string)
            .collect(),
    }
}

/// The problems of one service `T` (key `t`) with `body` after its header.
fn one(body: &str) -> Vec<String> {
    problems(&[("t.toml", format!("{}{body}", head("T", "t")))])
}

#[track_caller]
fn has(problems: &[String], path: &str, words: &str) {
    assert!(
        problems
            .iter()
            .any(|p| p.contains(&format!(": {path}: ")) && p.contains(words)),
        "no problem at {path} saying {words:?} in {problems:#?}"
    );
}

const EVERY_KEY: &str = r#"
[scopes.read]
doc = "See the repository's status."
basic = true
tiers = ["official", "community"]

[scopes.write]
doc = "Add and remove worktrees."
implies = ["read"]
sensitive = true
eager = true

[scopes.remote]
doc = "Fetch from git remotes."
implies = ["read"]
grantable = false
consent = "first_use"

[params.read]
kind = "paths"
token_tiers = { "$home" = ["official", "verified"] }

[params.programs]
kind = "programs"

[params.hosts]
kind = "hosts"
required = true

[params.providers]
kind = "enum-list"
values = ["discord"]

[params.tools]
kind = "tool-list"

[calls.status]
requires = { tool = "t:read", workspace = "read" }

[calls.add]
requires = { tool = "t:write", workspace = "write", isolation = "I0" }

[calls.fetch]
requires = { tool = "t:remote" }
status = "parked"
"#;

#[test]
fn a_file_with_every_key_lowers_with_its_defaults_filled_in() {
    let ir = common::valid_ir(&[("t.toml", format!("{}{EVERY_KEY}", head("T", "t")))]);
    let s = ir.service("t").unwrap();
    assert!(!s.local);
    let scope = |name: &str, implies: &[&str]| Scope {
        name: name.to_string(),
        doc: String::new(),
        basic: false,
        implies: implies.iter().map(ToString::to_string).collect(),
        grantable: true,
        sensitive: false,
        consent: Consent::None,
        eager: false,
        tiers: Vec::new(),
    };
    assert_eq!(
        s.scopes,
        vec![
            Scope {
                doc: "See the repository's status.".to_string(),
                basic: true,
                tiers: vec!["official".to_string(), "community".to_string()],
                ..scope("read", &[])
            },
            Scope {
                doc: "Fetch from git remotes.".to_string(),
                grantable: false,
                consent: Consent::FirstUse,
                ..scope("remote", &["read"])
            },
            Scope {
                doc: "Add and remove worktrees.".to_string(),
                sensitive: true,
                // A sensitive scope asks at install unless it says otherwise.
                consent: Consent::Install,
                eager: true,
                ..scope("write", &["read"])
            },
        ]
    );
    let param = |name: &str, kind: ParamKind| Param {
        name: name.to_string(),
        kind,
        required: false,
        values: Vec::new(),
        token_tiers: Vec::new(),
    };
    assert_eq!(
        s.params,
        vec![
            Param {
                required: true,
                ..param("hosts", ParamKind::Hosts)
            },
            param("programs", ParamKind::Programs),
            Param {
                values: vec!["discord".to_string()],
                ..param("providers", ParamKind::EnumList)
            },
            Param {
                token_tiers: vec![(
                    "$home".to_string(),
                    vec!["official".to_string(), "verified".to_string()]
                )],
                ..param("read", ParamKind::Paths)
            },
            param("tools", ParamKind::ToolList),
        ]
    );
    let status = |call: &str| s.calls.iter().find(|c| c.name == call).unwrap().status;
    assert_eq!(status("fetch"), CallStatus::Parked);
    assert_eq!(status("status"), CallStatus::Served);
    assert_eq!(status("add"), CallStatus::Served);
}

#[test]
fn a_tool_names_a_schema_service() {
    has(
        &one("[calls.c]\nrequires = { tool = \"nope:read\" }\n"),
        "calls.c.requires.tool",
        "`nope` is not a schema service",
    );
    has(
        &one(
            "[remotes.r]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\nrequires = { tool = \"nope:read\" }\n",
        ),
        "remotes.r.requires.tool",
        "`nope` is not a schema service",
    );
}

#[test]
fn a_tool_names_a_declared_scope_once_its_service_declares_any() {
    let scoped = "[scopes.read]\ndoc = \"Read.\"\n";
    has(
        &one(&format!(
            "{scoped}[calls.c]\nrequires = {{ tool = \"t:write\" }}\n"
        )),
        "calls.c.requires.tool",
        "declares no scope `write`",
    );
    // The default tool is `<key>:<call>`, so it needs a scope named after the call.
    has(
        &one(&format!("{scoped}[calls.c]\n")),
        "calls.c.requires.tool",
        "declares no scope `c`",
    );
    assert_eq!(
        one(&format!(
            "{scoped}[calls.c]\nrequires = {{ tool = \"t:read\" }}\n"
        )),
        Vec::<String>::new()
    );
    // A service that declares no scopes yet is not checked for the scope half.
    assert_eq!(
        one("[calls.c]\nrequires = { tool = \"t:anything\" }\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_call_may_require_another_services_scope() {
    let prompt = format!(
        "{}[scopes.reply]\ndoc = \"Reply to a prompt.\"\ngrantable = false\n",
        head("Prompt", "prompt")
    );
    let plugins = |tool: &str| {
        format!(
            "{}[calls.reply]\nrequires = {{ tool = \"{tool}\" }}\n",
            head("Plugins", "plugins")
        )
    };
    assert_eq!(
        problems(&[
            ("plugins.toml", plugins("prompt:reply")),
            ("prompt.toml", prompt.clone())
        ]),
        Vec::<String>::new()
    );
    has(
        &problems(&[
            ("plugins.toml", plugins("prompt:answer")),
            ("prompt.toml", prompt),
        ]),
        "calls.reply.requires.tool",
        "declares no scope `answer`",
    );
}

#[test]
fn the_legacy_tools_are_the_only_exceptions() {
    assert_eq!(ir::LEGACY_TOOLS, ["logs:read", "server:stop"]);
    let scoped = "[scopes.run]\ndoc = \"Run.\"\n";
    assert_eq!(
        one(&format!(
            "{scoped}[calls.log]\nrequires = {{ tool = \"logs:read\" }}\n[calls.stop]\nrequires = {{ tool = \"server:stop\" }}\n"
        )),
        Vec::<String>::new()
    );
    has(
        &one("[calls.c]\nrequires = { tool = \"logs:write\" }\n"),
        "calls.c.requires.tool",
        "`logs` is not a schema service",
    );
}

#[test]
fn a_basic_scope_holds_only_calls_that_change_nothing() {
    let basic = "[scopes.s]\ndoc = \"S.\"\nbasic = true\nconsent = \"install\"\n";
    has(
        &one(&format!(
            "{basic}[calls.c]\nrequires = {{ tool = \"t:s\", workspace = \"write\" }}\n"
        )),
        "scopes.s.basic",
        "`t.c` (scope `s`) writes to the workspace",
    );
    has(
        &one(&format!(
            "{basic}[calls.c]\nrequires = {{ tool = \"t:s\", isolation = \"I3\" }}\n"
        )),
        "scopes.s.basic",
        "needs an isolation below I4",
    );
    has(
        &one(&format!(
            "{basic}[remotes.r]\nkind = \"function\"\nrate = \"1/s\"\nrequires = {{ tool = \"t:s\", isolation = \"I0\" }}\n"
        )),
        "scopes.s.basic",
        "`remote t.r`",
    );
    // What it implies is granted with it, so that is checked too.
    has(
        &one(
            "[scopes.s]\ndoc = \"S.\"\nbasic = true\nimplies = [\"w\"]\n[scopes.w]\ndoc = \"W.\"\nconsent = \"install\"\n[calls.c]\nrequires = { tool = \"t:w\", workspace = \"write\" }\n",
        ),
        "scopes.s.basic",
        "(scope `w`) writes to the workspace",
    );
    assert_eq!(
        one(
            "[scopes.s]\ndoc = \"S.\"\nbasic = true\n[calls.c]\nrequires = { tool = \"t:s\", workspace = \"read\" }\n"
        ),
        Vec::<String>::new()
    );
}

#[test]
fn a_scope_that_holds_a_write_call_asks_for_consent() {
    let call = "[calls.c]\nrequires = { tool = \"t:w\", workspace = \"write\" }\n";
    has(
        &one(&format!("[scopes.w]\ndoc = \"W.\"\n{call}")),
        "scopes.w.consent",
        "`t.c`, which writes to the workspace",
    );
    has(
        &one(&format!(
            "[scopes.w]\ndoc = \"W.\"\nconsent = \"none\"\n{call}"
        )),
        "scopes.w.consent",
        "writes to the workspace",
    );
    for ok in [
        "sensitive = true",
        "consent = \"install\"",
        "consent = \"first_use\"",
    ] {
        assert_eq!(
            one(&format!("[scopes.w]\ndoc = \"W.\"\n{ok}\n{call}")),
            Vec::<String>::new(),
            "{ok}"
        );
    }
}

#[test]
fn a_sensitive_scope_asks_for_consent() {
    has(
        &one("[scopes.s]\ndoc = \"S.\"\nsensitive = true\nconsent = \"none\"\n"),
        "scopes.s.consent",
        "a sensitive scope asks for consent",
    );
}

#[test]
fn scope_keys_are_checked() {
    has(
        &one("[scopes.Read]\ndoc = \"R.\"\n"),
        "scopes.Read",
        "snake_case",
    );
    has(&one("[scopes.r]\n"), "scopes.r.doc", "needs a doc");
    has(
        &one("[scopes.r]\ndoc = \"R.\"\nimplies = [\"nope\"]\n"),
        "scopes.r.implies",
        "`nope` is not a scope of this service",
    );
    has(
        &one("[scopes.r]\ndoc = \"R.\"\nimplies = [\"r\"]\n"),
        "scopes.r.implies",
        "does not imply itself",
    );
    has(
        &one("[scopes.r]\ndoc = \"R.\"\ntiers = [\"gold\"]\n"),
        "scopes.r.tiers",
        "`gold` is not a tier",
    );
    has(
        &one("[scopes.r]\ndoc = \"R.\"\nbasic = true\ngrantable = false\n"),
        "scopes.r.basic",
        "must be grantable",
    );
}

#[test]
fn param_keys_are_checked() {
    has(
        &one("[params.Hosts]\nkind = \"hosts\"\n"),
        "params.Hosts",
        "snake_case",
    );
    has(
        &one("[params.p]\nkind = \"enum-list\"\n"),
        "params.p.values",
        "lists its values",
    );
    has(
        &one("[params.p]\nkind = \"hosts\"\nvalues = [\"a\"]\n"),
        "params.p.values",
        "only an enum-list param",
    );
    has(
        &one("[params.p]\nkind = \"hosts\"\ntoken_tiers = { \"$home\" = [\"official\"] }\n"),
        "params.p.token_tiers",
        "only a paths param",
    );
    has(
        &one("[params.p]\nkind = \"paths\"\ntoken_tiers = { home = [\"official\"] }\n"),
        "params.p.token_tiers",
        "not a token",
    );
    has(
        &one("[params.p]\nkind = \"paths\"\ntoken_tiers = { \"$home\" = [\"gold\"] }\n"),
        "params.p.token_tiers",
        "`gold` is not a tier",
    );
}

#[test]
fn a_shared_file_holds_no_scopes_or_params() {
    let p = problems(&[(
        "shared.toml",
        "[scopes.r]\ndoc = \"R.\"\n[params.p]\nkind = \"hosts\"\n".to_string(),
    )]);
    has(&p, "scopes", "holds only [errors]");
    has(&p, "params", "holds only [errors]");
}

#[test]
fn a_local_service_is_not_on_the_wire() {
    let body = r#"
[types.T]
fields = { a = { n = 1, type = "string" } }
[enums.E]
values = { a = 1 }
[calls.c]
[events.e]
visibility = "replicated"
[remotes.r]
kind = "function"
rate = "1/s"
[nodes.N]
path = "n/{id}"
visibility = "replicated"
[actions.a]
label = "A"
[errors.e]
message = "m"
next = "n"
"#;
    let p = problems(&[("local/ui.toml", format!("{}{body}", local_head("UI", "ui")))]);
    for table in [
        "types", "enums", "calls", "events", "remotes", "nodes", "actions", "errors",
    ] {
        has(&p, table, "a local service is not on the wire");
    }
}

#[test]
fn local_services_and_the_local_folder_go_together() {
    has(
        &problems(&[("ui.toml", local_head("UI", "ui"))]),
        "service.local",
        "belongs under local/",
    );
    has(
        &problems(&[("local/ui.toml", head("UI", "ui"))]),
        "service.local",
        "set local = true",
    );
}

/// A wire service `a` and a local service `ui` with a scope.
fn with_local() -> ir::Ir {
    common::valid_ir(&[
        (
            "a.toml",
            format!(
                "{}[calls.get]\nreturns = {{ v = {{ n = 1, type = \"string\" }} }}\n",
                head("A", "a")
            ),
        ),
        (
            "local/ui.toml",
            format!(
                "{}[scopes.broadcast]\ndoc = \"Send intents to every client.\"\n[params.p]\nkind = \"hosts\"\n",
                local_head("UI", "ui")
            ),
        ),
    ])
}

#[test]
fn a_local_service_is_absent_from_the_protobuf_ts_and_rust_output() {
    let ir = with_local();
    assert!(ir.service("ui").unwrap().local);
    assert_eq!(ir.wire().services.len(), 1);
    assert_eq!(ir.capabilities(), vec!["a.v1".to_string()]);

    let protos: Vec<String> = proto::emit(&ir).into_iter().map(|f| f.path).collect();
    assert!(
        protos.contains(&"proto/h7/svc/a.proto".to_string()),
        "{protos:?}"
    );
    assert!(!protos.iter().any(|p| p.contains("ui")), "{protos:?}");

    let ts = ts::emit(&ir);
    assert!(ts.iter().any(|f| f.path == "ts/a.ts"));
    assert!(!ts.iter().any(|f| f.path.contains("ui")));
    for f in &ts {
        assert!(!f.contents.contains("ui.v3"), "{}", f.path);
        assert!(!f.contents.contains("\"UI\""), "{}", f.path);
    }

    let src = rust::emit(
        &ir,
        &RustOptions {
            luau: true,
            codes: false,
        },
    )
    .unwrap();
    assert!(src.contains("pub mod a"));
    assert!(!src.contains("pub mod ui"));
    assert!(!src.contains("h7.svc.ui"));
}

#[test]
fn load_dir_reads_the_local_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("local")).unwrap();
    std::fs::write(dir.path().join("a.toml"), head("A", "a")).unwrap();
    std::fs::write(dir.path().join("local/ui.toml"), local_head("UI", "ui")).unwrap();
    let files = load::load_dir(dir.path()).unwrap();
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["a.toml", "local/ui.toml"]);
    let ir = ir::lower(&files).unwrap();
    assert_eq!(validate::validate(&ir), vec![]);
}

#[test]
fn a_key_is_one_service_across_local_and_the_top_level() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("local")).unwrap();
    std::fs::write(dir.path().join("ui.toml"), head("Actions", "ui")).unwrap();
    std::fs::write(dir.path().join("local/ui.toml"), local_head("UI", "ui")).unwrap();
    let files = load::load_dir(dir.path()).unwrap();
    let diags = ir::lower(&files).unwrap_err();
    assert!(
        diags.iter().any(|d| d.file == "ui.toml"
            && d.path == "service.key"
            && d.message.contains("already another file's service key")),
        "{diags:?}"
    );
}

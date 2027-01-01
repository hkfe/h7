//! Levels (`level`, `internal_for`, `since`, `deprecated`, plugin API v3
//! spec 16.5) on calls, events and hook points: parsing, every validation
//! rule, and what each emitter writes for them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::emit::{OutFile, dluau, docs, rust_grants, rust_registry};
use h7_services_gen::fmt::format_rust;
use h7_services_gen::model::{Deprecation, Level};
use h7_services_gen::validate::validate;
use h7_services_gen::{ir, load};

/// A service with a plain call, an internal deprecated call, a proposed
/// call, a deprecated event and a proposed hook point.
const THREAD: &str = r#"[service]
name = "Thread"
key = "thread"
version = "1.0.0"
doc = "One thread."

[enums.HookVerdict]
doc = "What a hook answers."
values = { pass = 1, ask = 2, deny = 3 }

[types.ToolCheck]
doc = "A tool call, before it runs."
fields = { name = { n = 1, type = "string" } }

[calls.plain]
doc = "A plain call."

[calls.complete]
doc = "One completion."
level = "internal"
internal_for = ["h7-titles", "h7-memory"]
since = "3.2"
deprecated = { since = "3.4", use = "Models.Complete", removal = "4.0" }

[calls.try_it]
doc = "A new call."
level = "proposed"

[events.appended]
doc = "An entry was appended."
visibility = "replicated"
deprecated = { since = "3.1", removal = "4.0" }

[hooks.tool_check]
name = "tool.check"
doc = "Before a tool runs."
scope = "hooks:check"
input = "ToolCheck"
verdicts = ["pass", "ask", "deny"]
combine = "strictest"
deadline_ms = 250
fail = "ask"
fail_choices = ["ask", "deny"]
level = "proposed"
since = "3.1"
"#;

/// The local service that declares the hook scope.
const HOOKS: &str = r#"[service]
name = "Hooks"
key = "hooks"
version = "1.0.0"
doc = "Hook points."
local = true

[scopes.check]
doc = "See every tool call the agent makes, and stop one."
sensitive = true
eager = true
"#;

fn files(thread: &str) -> Vec<(&'static str, String)> {
    vec![
        ("thread.toml", thread.to_string()),
        ("local/hooks.toml", HOOKS.to_string()),
    ]
}

fn thread_ir() -> ir::Ir {
    common::valid_ir(&files(THREAD))
}

/// `THREAD` with `from` replaced by `to`, which must be in it.
fn thread_with(from: &str, to: &str) -> String {
    assert!(THREAD.contains(from), "the fixture has no {from:?}");
    THREAD.replacen(from, to, 1)
}

fn problems(thread: &str) -> Vec<String> {
    let parsed: Vec<_> = files(thread)
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    match ir::lower(&parsed) {
        Err(d) => d.iter().map(ToString::to_string).collect(),
        Ok(ir) => validate(&ir).iter().map(ToString::to_string).collect(),
    }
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

fn file<'a>(files: &'a [OutFile], path: &str) -> &'a str {
    &files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no {path}"))
        .contents
}

#[test]
fn the_keys_round_trip() {
    let ir = thread_ir();
    let thread = ir.service("thread").unwrap();
    let call = |name: &str| {
        &thread
            .calls
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .stability
    };
    assert_eq!(*call("plain"), ir::Stability::default());
    assert_eq!(
        *call("complete"),
        ir::Stability {
            level: Level::Internal,
            internal_for: vec!["h7-titles".into(), "h7-memory".into()],
            since: Some("3.2".into()),
            deprecated: Some(Deprecation {
                since: "3.4".into(),
                use_: Some("Models.Complete".into()),
                removal: "4.0".into(),
            }),
        }
    );
    assert_eq!(call("try_it").level, Level::Proposed);
    let event = &thread.events[0].stability;
    assert_eq!(event.level, Level::Stable);
    assert_eq!(
        event.deprecated,
        Some(Deprecation {
            since: "3.1".into(),
            use_: None,
            removal: "4.0".into(),
        })
    );
    let hook = &thread.hooks[0].stability;
    assert_eq!(hook.level, Level::Proposed);
    assert_eq!(hook.since.as_deref(), Some("3.1"));
}

#[test]
fn internal_without_internal_for_is_refused() {
    let found = problems(&thread_with(
        "internal_for = [\"h7-titles\", \"h7-memory\"]\n",
        "",
    ));
    has(
        &found,
        "calls.complete.internal_for",
        "an internal call names the plugins it is for in `internal_for`",
    );
    let found = problems(&thread_with(
        "level = \"proposed\"\nsince = \"3.1\"",
        "level = \"internal\"",
    ));
    has(
        &found,
        "hooks.tool_check.internal_for",
        "an internal hook point names the plugins it is for",
    );
}

#[test]
fn internal_for_goes_only_with_internal() {
    let found = problems(&thread_with(
        "level = \"proposed\"\n\n[events",
        "internal_for = [\"x\"]\n\n[events",
    ));
    has(
        &found,
        "calls.try_it.internal_for",
        "`internal_for` goes only with `level = \"internal\"`",
    );
}

#[test]
fn a_plugin_name_is_neither_empty_nor_repeated() {
    let found = problems(&thread_with("\"h7-memory\"]", "\"h7-titles\", \" \"]"));
    has(
        &found,
        "calls.complete.internal_for",
        "`h7-titles` is listed twice",
    );
    has(
        &found,
        "calls.complete.internal_for",
        "a plugin name is empty",
    );
}

#[test]
fn a_release_is_major_minor_or_major_minor_patch() {
    for bad in ["3", "3.x", "v3.2", "3.2.1.0", "3..2", ""] {
        let found = problems(&thread_with(
            "since = \"3.2\"",
            &format!("since = \"{bad}\""),
        ));
        has(
            &found,
            "calls.complete.since",
            &format!("`{bad}` is not a release such as 3.2"),
        );
    }
    for good in ["3.2", "3.2.0", "0.6"] {
        let found = problems(&thread_with(
            "since = \"3.2\"",
            &format!("since = \"{good}\""),
        ));
        assert_eq!(found, Vec::<String>::new(), "{good}");
    }
    let found = problems(&thread_with(
        "removal = \"4.0\" }\n\n[hooks",
        "removal = \"four\" }\n\n[hooks",
    ));
    has(
        &found,
        "events.appended.deprecated.removal",
        "`four` is not a release",
    );
}

#[test]
fn removal_comes_after_the_deprecation() {
    let found = problems(&thread_with(
        "removal = \"4.0\" }\n\n[calls",
        "removal = \"3.4\" }\n\n[calls",
    ));
    has(
        &found,
        "calls.complete.deprecated.removal",
        "`3.4` is not after `3.4`: a call is removed in a later release than the one that deprecated it",
    );
}

#[test]
fn a_deprecation_is_not_before_its_since() {
    let found = problems(&thread_with("since = \"3.4\", use", "since = \"3.1\", use"));
    has(
        &found,
        "calls.complete.deprecated.since",
        "`3.1` is before its `since`, `3.2`",
    );
}

#[test]
fn an_empty_use_is_refused() {
    let found = problems(&thread_with("use = \"Models.Complete\"", "use = \"\""));
    has(&found, "calls.complete.deprecated.use", "`use` is empty");
}

#[test]
fn an_unknown_level_or_deprecation_key_is_refused() {
    let parsed = load::parse_str(
        "thread.toml",
        &thread_with(
            "level = \"proposed\"\n\n[events",
            "level = \"beta\"\n\n[events",
        ),
    );
    assert!(parsed.is_err());
    let parsed = load::parse_str(
        "thread.toml",
        &thread_with(
            "removal = \"4.0\" }\n\n[hooks",
            "removal = \"4.0\", why = \"x\" }\n\n[hooks",
        ),
    );
    assert!(parsed.is_err());
}

#[test]
fn the_registry_carries_the_keys() {
    let src = rust_registry::emit(&thread_ir());
    format_rust(&src).unwrap();
    assert!(
        src.contains("    pub enum Level { Stable, Proposed, Internal }\n"),
        "{src}"
    );
    assert!(src.contains("reply: \"h7.svc.thread.PlainReply\", status: Status::Served, level: Level::Stable, internal_for: &[], since: None, deprecated: None };"), "{src}");
    assert!(src.contains("status: Status::Served, level: Level::Internal, internal_for: &[\"h7-titles\", \"h7-memory\"], since: Some(\"3.2\"), deprecated: Some(Deprecated { since: \"3.4\", instead: Some(\"Models.Complete\"), removal: \"4.0\" }) };"), "{src}");
    assert!(src.contains("status: Status::Served, level: Level::Proposed, internal_for: &[], since: None, deprecated: None };"), "{src}");
    assert!(src.contains("message: \"h7.svc.thread.AppendedEvent\", level: Level::Stable, internal_for: &[], since: None, deprecated: Some(Deprecated { since: \"3.1\", instead: None, removal: \"4.0\" }) };"), "{src}");
    assert!(src.contains("fail_choices: &[\"ask\", \"deny\"], level: Level::Proposed, internal_for: &[], since: Some(\"3.1\"), deprecated: None },"), "{src}");
}

#[test]
fn the_luau_tags_mark_each() {
    let files = dluau::emit(&thread_ir());
    let thread = file(&files, "luau/Thread.d.luau");
    assert!(thread.contains("\t--- A plain call.\n\t--- @tool thread:plain\n\t--- @since 1.0\n\tfunction Plain(self)"), "{thread}");
    assert!(thread.contains("\t--- @internal for h7-titles, h7-memory\n\t--- @since 3.2\n\t--- @deprecated since 3.4, use Models.Complete; removed in 4.0\n\tfunction Complete(self)"), "{thread}");
    assert!(
        thread.contains("\t--- @proposed\n\t--- @since 1.0\n\tfunction TryIt(self)"),
        "{thread}"
    );
    assert!(thread.contains("\t--- @signal\n\t--- @since 1.0\n\t--- @deprecated since 3.1; removed in 4.0\n\tAppended: Signal<()>"), "{thread}");
    assert!(thread.contains("--- What a `tool.check` handler may answer.\n--- @proposed\n--- @since 3.1\nexport type ThreadToolCheckVerdict"), "{thread}");
}

#[test]
fn the_docs_mark_each() {
    let ir = thread_ir();
    let page = file(&docs::emit(&ir), "docs/thread.md").to_string();
    assert!(page.contains("### plain\n\nA plain call.\n\n###"), "{page}");
    assert!(page.contains("### complete\n\nOne completion.\n\nInternal: only for `h7-titles`, `h7-memory`. Since 3.2. Deprecated since 3.4: use `Models.Complete` instead. Removed in 4.0.\n"), "{page}");
    assert!(page.contains("### try_it\n\nA new call.\n\nProposed: only a dev plugin may use it, and the registry refuses a plugin that does.\n"), "{page}");
    assert!(
        page.contains(
            "### appended\n\nAn entry was appended.\n\nDeprecated since 3.1. Removed in 4.0.\n"
        ),
        "{page}"
    );
    assert!(page.contains("### tool.check\n\nBefore a tool runs.\n\nProposed: only a dev plugin may use it, and the registry refuses a plugin that does. Since 3.1.\n"), "{page}");
    let reference = docs::reference(&ir);
    let reference = reference
        .iter()
        .find(|f| f.path.ends_with("/thread.md"))
        .unwrap();
    assert!(
        reference
            .contents
            .contains("### Complete\n\nOne completion.\n\nInternal: only for"),
        "{}",
        reference.contents
    );
    assert!(
        reference
            .contents
            .contains("### Appended\n\nAn entry was appended.\n\nDeprecated since 3.1."),
        "{}",
        reference.contents
    );
}

#[test]
fn grants_json_gives_a_call_each_key_only_when_set() {
    let v: serde_json::Value =
        serde_json::from_str(&rust_grants::grants_json(&thread_ir())).unwrap();
    let plain = v["methods"]["thread.plain"].as_object().unwrap();
    for key in ["level", "internal_for", "since", "deprecated"] {
        assert!(!plain.contains_key(key), "{key}");
    }
    let complete = &v["methods"]["thread.complete"];
    assert_eq!(complete["level"], "internal");
    assert_eq!(
        complete["internal_for"],
        serde_json::json!(["h7-titles", "h7-memory"])
    );
    assert_eq!(complete["since"], "3.2");
    assert_eq!(
        complete["deprecated"],
        serde_json::json!({ "since": "3.4", "use": "Models.Complete", "removal": "4.0" })
    );
    assert_eq!(v["methods"]["thread.try_it"]["level"], "proposed");
}

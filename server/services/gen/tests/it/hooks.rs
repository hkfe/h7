//! Hook points (`[hooks.<key>]`, plugin API v3 spec 8.1): parsing, every
//! validation rule, and what each emitter writes for them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::emit::{OutFile, dluau, docs, rust_registry, ts};
use h7_services_gen::fmt::format_rust;
use h7_services_gen::model::Combine;
use h7_services_gen::validate::{not_a_verdict, validate};
use h7_services_gen::{ir, load};

/// A service with two hook points, as `thread.toml` declares them.
const THREAD: &str = r#"[service]
name = "Thread"
key = "thread"
version = "1.0.0"
doc = "One thread."

[enums.HookVerdict]
doc = "What a hook answers."
values = { pass = 1, ask = 2, deny = 3, rewrite = 4, add_context = 5, block = 6, continue = 7 }

[types.ContextChip]
doc = "Context added to the next message."
fields = { id = { n = 1, type = "string" } }

[types.ToolCheck]
doc = "A tool call, before it runs."
fields = { thread = { n = 1, type = "address" }, turn = { n = 2, type = "u64" }, chips = { n = 3, type = "list<ContextChip>" } }

[types.BeforeSend]
doc = "A message, before it goes to the agent."
fields = { text = { n = 1, type = "string" } }

[hooks.tool_check]
name = "tool.check"
doc = "Before a tool runs: a plugin may stop it or make H7 ask the person first."
scope = "hooks:check"
input = "ToolCheck"
verdicts = ["pass", "ask", "deny"]
combine = "strictest"
deadline_ms = 250
fail = "ask"
fail_choices = ["ask", "deny"]

[hooks.before_send]
name = "prompt.before_send"
doc = "Before a message goes to the agent: a plugin may rewrite it, add context, or hold it back."
scope = "hooks:rewrite"
input = "BeforeSend"
verdicts = ["pass", "rewrite", "add_context", "block"]
combine = "sequence"
deadline_ms = 1000
fail = "pass"
fail_choices = ["pass", "block"]
"#;

/// The local service that declares the hook scopes.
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

[scopes.rewrite]
doc = "Change what the agent reads."
sensitive = true
eager = true
"#;

/// A backends service with a type of its own.
const BACKENDS: &str = r#"[service]
name = "Backends"
key = "backends"
version = "1.0.0"
doc = "Backends."

[types.Raw]
doc = "A backend's own message."
fields = { json = { n = 1, type = "string" } }
"#;

/// `THREAD` with `from` replaced by `to`, which must be in it.
fn thread_with(from: &str, to: &str) -> String {
    assert!(THREAD.contains(from), "the fixture has no {from:?}");
    THREAD.replacen(from, to, 1)
}

fn files(thread: &str) -> Vec<(&'static str, String)> {
    vec![
        ("thread.toml", thread.to_string()),
        ("local/hooks.toml", HOOKS.to_string()),
        ("backends.toml", BACKENDS.to_string()),
    ]
}

fn problems_in(files: &[(&str, String)]) -> Vec<String> {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    match ir::lower(&parsed) {
        Err(d) => d.iter().map(ToString::to_string).collect(),
        Ok(ir) => validate(&ir).iter().map(ToString::to_string).collect(),
    }
}

fn problems(thread: &str) -> Vec<String> {
    problems_in(&files(thread))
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

fn thread_ir() -> ir::Ir {
    common::valid_ir(&files(THREAD))
}

fn file<'a>(files: &'a [OutFile], path: &str) -> &'a str {
    &files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no {path}"))
        .contents
}

#[test]
fn a_valid_point_round_trips() {
    let ir = thread_ir();
    let thread = ir.service("thread").unwrap();
    let keys: Vec<&str> = thread.hooks.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(keys, ["before_send", "tool_check"], "sorted by key");
    let check = thread.hooks.iter().find(|h| h.key == "tool_check").unwrap();
    assert_eq!(
        *check,
        ir::Hook {
            key: "tool_check".to_string(),
            name: "tool.check".to_string(),
            doc: "Before a tool runs: a plugin may stop it or make H7 ask the person first."
                .to_string(),
            scope: "hooks:check".to_string(),
            input: "ToolCheck".to_string(),
            verdicts: vec!["pass".into(), "ask".into(), "deny".into()],
            combine: Combine::Strictest,
            deadline_ms: 250,
            fail: "ask".to_string(),
            fail_choices: vec!["ask".into(), "deny".into()],
            stability: ir::Stability::default(),
        }
    );
    assert_eq!(check.verdict_type(), "ToolCheckVerdict");
    let all: Vec<(&str, &str)> = ir
        .hooks()
        .iter()
        .map(|(s, h)| (s.key.as_str(), h.name.as_str()))
        .collect();
    assert_eq!(
        all,
        [("thread", "prompt.before_send"), ("thread", "tool.check")]
    );
}

#[test]
fn a_point_without_a_required_key_does_not_parse() {
    let text = thread_with("combine = \"strictest\"\n", "");
    let err = load::parse_str("thread.toml", &text).unwrap_err();
    assert!(err.to_string().contains("combine"), "{err}");
    let text = thread_with("deadline_ms = 250\n", "deadline_ms = 250\nwhy = \"x\"\n");
    let err = load::parse_str("thread.toml", &text).unwrap_err();
    assert!(err.to_string().contains("why"), "{err}");
}

#[test]
fn a_verdict_never_means_allow() {
    // This text must never change: no hook verdict may ever mean allow.
    assert_eq!(
        not_a_verdict("allow"),
        "`allow` may not be a hook verdict: a plugin never answers allow, approve or accept; pass leaves the decision to the gate"
    );
    for word in ["allow", "approve", "accept"] {
        let text = thread_with("continue = 7 }", &format!("continue = 7, {word} = 8 }}"));
        let found = problems(&text);
        assert!(
            found.contains(&format!(
                "thread.toml: enums.HookVerdict.values.{word}: {}",
                not_a_verdict(word)
            )),
            "{found:#?}"
        );
        let text = thread_with(
            "verdicts = [\"pass\", \"ask\", \"deny\"]",
            &format!("verdicts = [\"pass\", \"ask\", \"deny\", \"{word}\"]"),
        );
        has(
            &problems(&text),
            "hooks.tool_check.verdicts",
            &not_a_verdict(word),
        );
    }
}

#[test]
fn an_enum_no_point_uses_may_name_allow() {
    // Another enum in a file with hook points.
    let text = thread_with(
        "[types.ContextChip]",
        "[enums.Choice]\ndoc = \"A choice.\"\nvalues = { allow = 1 }\n\n[types.ContextChip]",
    );
    common::valid_ir(&files(&text));
    // A `HookVerdict` in a file with no hook point.
    let text = format!(
        "{}\n[enums.HookVerdict]\ndoc = \"A choice.\"\nvalues = {{ allow = 1 }}\n",
        common::service_head("Other", "other")
    );
    common::valid_ir(&[("other.toml", text)]);
}

#[test]
fn verdicts_come_from_the_files_hook_verdict() {
    let text = thread_with(
        "verdicts = [\"pass\", \"rewrite\", \"add_context\", \"block\"]",
        "verdicts = [\"pass\", \"rewrite\", \"add_context\", \"block\", \"maybe\"]",
    );
    has(
        &problems(&text),
        "hooks.before_send.verdicts",
        "`maybe` is not a value of `HookVerdict` in this file",
    );
    let text = thread_with("continue = 7 }", "continue = 7, defer = 8 }").replacen(
        "\"add_context\", \"block\"]",
        "\"add_context\", \"block\", \"defer\"]",
        1,
    );
    has(
        &problems(&text),
        "hooks.before_send.verdicts",
        "`defer` is not a verdict H7 runs",
    );
    let text = thread_with("[enums.HookVerdict]", "[enums.Verdict]");
    has(
        &problems(&text),
        "hooks.tool_check.verdicts",
        "declare [enums.HookVerdict]",
    );
    let text = thread_with(
        "verdicts = [\"pass\", \"ask\", \"deny\"]",
        "verdicts = [\"pass\", \"ask\", \"deny\", \"ask\"]",
    );
    has(
        &problems(&text),
        "hooks.tool_check.verdicts",
        "`ask` is listed twice",
    );
    let text = thread_with(
        "verdicts = [\"pass\", \"ask\", \"deny\"]\ncombine",
        "verdicts = []\ncombine",
    );
    has(
        &problems(&text),
        "hooks.tool_check.verdicts",
        "at least one verdict",
    );
}

#[test]
fn add_context_needs_a_context_chip() {
    let text = thread_with("[types.ContextChip]", "[types.Chip]").replacen(
        "list<ContextChip>",
        "list<Chip>",
        1,
    );
    has(
        &problems(&text),
        "hooks.before_send.verdicts",
        "add_context carries a `ContextChip`",
    );
}

#[test]
fn a_strictest_point_lists_only_pass_ask_and_deny() {
    let text = thread_with(
        "verdicts = [\"pass\", \"ask\", \"deny\"]",
        "verdicts = [\"pass\", \"ask\", \"deny\", \"block\"]",
    );
    has(
        &problems(&text),
        "hooks.tool_check.verdicts",
        "`block`: a strictest point lists only pass, ask and deny",
    );
}

#[test]
fn fail_and_fail_choices_are_verdicts_of_the_point() {
    let text = thread_with("fail = \"pass\"\n", "fail = \"deny\"\n");
    has(
        &problems(&text),
        "hooks.before_send.fail",
        "`deny` is not one of this point's verdicts",
    );
    let text = thread_with(
        "fail_choices = [\"pass\", \"block\"]",
        "fail_choices = [\"pass\", \"ask\"]",
    );
    has(
        &problems(&text),
        "hooks.before_send.fail_choices",
        "`ask` is not one of this point's verdicts",
    );
    let text = thread_with("fail_choices = [\"pass\", \"block\"]", "fail_choices = []");
    has(
        &problems(&text),
        "hooks.before_send.fail_choices",
        "at least one choice",
    );
}

#[test]
fn a_fault_on_a_strictest_point_never_counts_as_pass() {
    let text = thread_with("fail = \"ask\"\n", "fail = \"pass\"\n");
    has(
        &problems(&text),
        "hooks.tool_check.fail",
        "on a strictest point a fault, a timeout or a lost holder never counts as pass",
    );
    let text = thread_with(
        "fail_choices = [\"ask\", \"deny\"]",
        "fail_choices = [\"ask\", \"deny\", \"pass\"]",
    );
    has(
        &problems(&text),
        "hooks.tool_check.fail_choices",
        "on a strictest point a fault, a timeout or a lost holder never counts as pass",
    );
    // On a sequence point pass is a fine fault verdict: the fixture's
    // before_send uses it, and the fixture is valid.
    thread_ir();
}

#[test]
fn the_deadline_is_one_to_five_seconds() {
    for bad in ["0", "5001"] {
        let text = thread_with("deadline_ms = 250\n", &format!("deadline_ms = {bad}\n"));
        has(
            &problems(&text),
            "hooks.tool_check.deadline_ms",
            &format!("{bad} is not 1 to 5000"),
        );
    }
    let text = thread_with("deadline_ms = 250\n", "deadline_ms = 5000\n");
    common::valid_ir(&files(&text));
}

#[test]
fn the_scope_is_a_declared_scope() {
    let text = thread_with("scope = \"hooks:check\"", "scope = \"hooks:spend\"");
    has(
        &problems(&text),
        "hooks.tool_check.scope",
        "declares no scope `spend`",
    );
    let text = thread_with("scope = \"hooks:check\"", "scope = \"nope:check\"");
    has(
        &problems(&text),
        "hooks.tool_check.scope",
        "`nope` is not a schema service",
    );
    let text = thread_with("scope = \"hooks:check\"", "scope = \"check\"");
    has(
        &problems(&text),
        "hooks.tool_check.scope",
        "is not <key>:<scope>",
    );
}

#[test]
fn the_input_is_a_type_in_the_same_file() {
    let text = thread_with("input = \"ToolCheck\"", "input = \"Missing\"");
    has(
        &problems(&text),
        "hooks.tool_check.input",
        "`Missing` is not a type in this file",
    );
    let text = thread_with("input = \"ToolCheck\"", "input = \"HookVerdict\"");
    has(
        &problems(&text),
        "hooks.tool_check.input",
        "`HookVerdict` is not a type in this file",
    );
    let text = thread_with("input = \"ToolCheck\"", "input = \"backends.Raw\"");
    has(
        &problems(&text),
        "hooks.tool_check.input",
        "is not a type in this file",
    );
}

#[test]
fn the_input_holds_no_backend_type() {
    let text = thread_with(
        "chips = { n = 3, type = \"list<ContextChip>\" } }",
        "chips = { n = 3, type = \"list<ContextChip>\" }, raw = { n = 4, type = \"backends.Raw?\" } }",
    );
    has(
        &problems(&text),
        "hooks.tool_check.input",
        "`ToolCheck` holds `backends.Raw`",
    );
    // At any depth: through a type of this file, in a map.
    let text = thread_with(
        "[types.BeforeSend]",
        "[types.Wrap]\ndoc = \"w\"\nfields = { raw = { n = 1, type = \"map<string, backends.Raw>\" } }\n\n[types.BeforeSend]",
    )
    .replacen(
        "fields = { text = { n = 1, type = \"string\" } }",
        "fields = { text = { n = 1, type = \"string\" }, wrap = { n = 2, type = \"Wrap?\" } }",
        1,
    );
    has(
        &problems(&text),
        "hooks.before_send.input",
        "`BeforeSend` holds `backends.Raw`",
    );
}

#[test]
fn keys_and_names_have_their_shapes() {
    let text = thread_with("[hooks.tool_check]", "[hooks.ToolCheck]");
    has(&problems(&text), "hooks.ToolCheck", "snake_case");
    let text = thread_with("name = \"tool.check\"", "name = \"check\"");
    has(
        &problems(&text),
        "hooks.tool_check.name",
        "not a dotted name",
    );
    let text = thread_with("name = \"tool.check\"", "name = \"Tool.Check\"");
    has(
        &problems(&text),
        "hooks.tool_check.name",
        "not a dotted name",
    );
    let text = thread_with(
        "doc = \"Before a tool runs: a plugin may stop it or make H7 ask the person first.\"",
        "doc = \" \"",
    );
    has(&problems(&text), "hooks.tool_check.doc", "needs a doc");
}

#[test]
fn keys_and_names_are_unique_across_services() {
    let other = r#"[service]
name = "Turn"
key = "turn"
version = "1.0.0"
doc = "Turns."

[enums.HookVerdict]
doc = "What a hook answers."
values = { pass = 1, ask = 2, deny = 3 }

[types.Stop]
doc = "A turn that ended."
fields = { turn = { n = 1, type = "u64" } }

[hooks.tool_check]
name = "turn.on_stop"
doc = "After a turn ends."
scope = "hooks:check"
input = "Stop"
verdicts = ["pass"]
combine = "first"
deadline_ms = 2000
fail = "pass"
fail_choices = ["pass"]

[hooks.on_stop]
name = "tool.check"
doc = "After a turn ends."
scope = "hooks:check"
input = "Stop"
verdicts = ["pass"]
combine = "first"
deadline_ms = 2000
fail = "pass"
fail_choices = ["pass"]
"#;
    let mut all = files(THREAD);
    all.push(("turn.toml", other.to_string()));
    let found = problems_in(&all);
    has(
        &found,
        "hooks.tool_check",
        "`tool_check` is already a hook point of thread.toml",
    );
    has(
        &found,
        "hooks.on_stop.name",
        "`tool.check` is already the name of thread.toml hooks.tool_check",
    );
}

#[test]
fn the_verdict_type_name_is_free() {
    let text = thread_with(
        "[types.BeforeSend]",
        "[types.ToolCheckVerdict]\ndoc = \"t\"\nfields = {}\n\n[types.BeforeSend]",
    );
    has(
        &problems(&text),
        "hooks.tool_check",
        "its verdict type is `ToolCheckVerdict`",
    );
}

#[test]
fn only_a_wire_service_has_hook_points() {
    let point = "\n[hooks.x]\nname = \"a.b\"\ndoc = \"d\"\nscope = \"hooks:check\"\ninput = \"T\"\nverdicts = [\"pass\"]\ncombine = \"first\"\ndeadline_ms = 1\nfail = \"pass\"\nfail_choices = [\"pass\"]\n";
    let local = format!("{HOOKS}{point}");
    let found = problems_in(&[
        ("thread.toml", THREAD.to_string()),
        ("local/hooks.toml", local),
    ]);
    has(&found, "hooks", "a local service is not on the wire");
    let shared = format!("[errors.e]\nmessage = \"x\"\nnext = \"y\"\n{point}");
    let found = problems_in(&[("shared.toml", shared)]);
    has(
        &found,
        "hooks",
        "a file without [service] holds only [errors]",
    );
    let area = format!(
        "[area]\nname = \"demo\"\nprefix = \"demo_\"\ndoc = \"d\"\nowner = \"server/demo\"\n{point}"
    );
    let found = problems_in(&[("errors/demo.toml", area)]);
    has(&found, "hooks", "holds only [area] and [errors]");
}

#[test]
fn the_registry_lists_every_hook_point() {
    let src = rust_registry::emit(&thread_ir());
    format_rust(&src).unwrap();
    assert!(src.contains("    pub static HOOKS: &[HookInfo] = &[\n        HookInfo { key: \"before_send\", service: \"thread\", name: \"prompt.before_send\", scope: \"hooks:rewrite\", input: \"h7.svc.thread.BeforeSend\", verdicts: &[\"pass\", \"rewrite\", \"add_context\", \"block\"], combine: Combine::Sequence, deadline_ms: 1000, fail: \"pass\", fail_choices: &[\"pass\", \"block\"], level: Level::Stable, internal_for: &[], since: None, deprecated: None },\n        HookInfo { key: \"tool_check\", service: \"thread\", name: \"tool.check\", scope: \"hooks:check\", input: \"h7.svc.thread.ToolCheck\", verdicts: &[\"pass\", \"ask\", \"deny\"], combine: Combine::Strictest, deadline_ms: 250, fail: \"ask\", fail_choices: &[\"ask\", \"deny\"], level: Level::Stable, internal_for: &[], since: None, deprecated: None },\n    ];\n"), "{src}");
    assert!(src.contains("    pub fn hook(key: &str) -> Option<&'static HookInfo> {\n"));
    assert!(src.contains("    pub fn hook_named(name: &str) -> Option<&'static HookInfo> {\n"));
    assert!(src.contains("    pub enum Combine { Strictest, Sequence, First }\n"));
    // A schema without hook points still has the table, empty.
    let sample = rust_registry::emit(&common::sample_ir());
    format_rust(&sample).unwrap();
    assert!(sample.contains("    pub static HOOKS: &[HookInfo] = &[\n    ];\n"));
}

#[test]
fn each_point_has_a_luau_verdict_union() {
    let files = dluau::emit(&thread_ir());
    let thread = file(&files, "luau/Thread.d.luau");
    assert!(thread.contains("--- What a `tool.check` handler may answer.\n--- @since 1.0\nexport type ThreadToolCheckVerdict = \"pass\" | \"ask\" | { Ask: string } | { Deny: string }\n"), "{thread}");
    assert!(thread.contains("--- What a `prompt.before_send` handler may answer.\n--- @since 1.0\nexport type ThreadBeforeSendVerdict = \"pass\" | { Rewrite: string } | { AddContext: ThreadContextChip } | { Block: string }\n"), "{thread}");
    let sample = dluau::emit(&common::sample_ir());
    assert!(sample.iter().all(|f| !f.contents.contains("Verdict")));
}

#[test]
fn each_point_has_a_docs_section() {
    let ir = thread_ir();
    let files = docs::emit(&ir);
    let page = file(&files, "docs/thread.md");
    assert!(page.contains("## Hook points\n\n"), "{page}");
    assert!(page.contains("| `tool.check` | `tool_check` | `hooks:check` | `ToolCheck` | `pass`, `ask`, `deny` | strictest | 250 ms | `ask`; a plugin may pick `ask`, `deny` |\n"), "{page}");
    assert!(page.contains("- **strictest**: deny wins over ask, and ask over pass; the chain stops at the first deny.\n"));
    assert!(page.contains("- **sequence**: each hook sees the last one's output.\n"));
    assert!(page.contains("### tool.check\n\nBefore a tool runs: a plugin may stop it or make H7 ask the person first.\n"));
    let sample = docs::emit(&common::sample_ir());
    assert!(
        sample
            .iter()
            .all(|f| !f.contents.contains("## Hook points"))
    );
}

#[test]
fn the_ts_service_lists_its_hook_points() {
    let files = ts::emit(&thread_ir());
    let thread = file(&files, "ts/thread.ts");
    assert!(thread.contains("export const HOOKS = {\n  \"prompt.before_send\": { key: \"before_send\", scope: \"hooks:rewrite\", verdicts: [\"pass\", \"rewrite\", \"add_context\", \"block\"], combine: \"sequence\", deadline_ms: 1000, fail: \"pass\", fail_choices: [\"pass\", \"block\"] },\n  \"tool.check\": { key: \"tool_check\", scope: \"hooks:check\", verdicts: [\"pass\", \"ask\", \"deny\"], combine: \"strictest\", deadline_ms: 250, fail: \"ask\", fail_choices: [\"ask\", \"deny\"] },\n} as const;\n\nexport type HookPoint = keyof typeof HOOKS;\n"), "{thread}");
    let sample = ts::emit(&common::sample_ir());
    assert!(sample.iter().all(|f| !f.contents.contains("HOOKS")));
}

//! The real schema's hook points (plugin API v3 V1.1, spec 8.1 to 8.3): the
//! three points of `thread.toml`, their scopes in `local/hooks.toml`, the
//! `hooked` log event, `plugins.run_hook` and the hook codes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_errors_model::{Class, Fixer, Retry, Word};
use h7_services_gen::emit::{OutFile, dluau, docs};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::model::{Combine, Consent, Isolation, Visibility};
use h7_services_gen::{load, validate};

fn real() -> Ir {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let ir = ir::lower(&load::load_dir(&dir).unwrap()).unwrap();
    assert_eq!(validate::validate(&ir), vec![]);
    ir
}

fn file<'a>(files: &'a [OutFile], path: &str) -> &'a str {
    &files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no {path}"))
        .contents
}

#[test]
fn thread_declares_the_three_points_of_the_spec() {
    let ir = real();
    let got: Vec<_> = ir
        .hooks()
        .iter()
        .map(|(s, h)| {
            (
                s.key.as_str(),
                h.key.as_str(),
                h.name.as_str(),
                h.scope.as_str(),
                h.input.as_str(),
                h.verdicts.join(","),
                h.combine,
                h.deadline_ms,
                h.fail.as_str(),
                h.fail_choices.join(","),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                "thread",
                "before_send",
                "prompt.before_send",
                "hooks:rewrite",
                "BeforeSend",
                "pass,rewrite,add_context,block".to_string(),
                Combine::Sequence,
                1000,
                "pass",
                "pass,block".to_string(),
            ),
            (
                "thread",
                "on_stop",
                "turn.on_stop",
                "hooks:continue",
                "OnStop",
                "pass,continue".to_string(),
                Combine::First,
                2000,
                "pass",
                "pass".to_string(),
            ),
            (
                "thread",
                "tool_check",
                "tool.check",
                "hooks:check",
                "ToolCheck",
                "pass,ask,deny".to_string(),
                Combine::Strictest,
                250,
                "ask",
                "ask,deny".to_string(),
            ),
        ]
    );
}

#[test]
fn every_hook_scope_is_sensitive_asked_at_install_and_eager() {
    let ir = real();
    let hooks = ir.service("hooks").unwrap();
    assert!(hooks.local);
    let mut names: Vec<&str> = hooks.scopes.iter().map(|s| s.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["check", "continue", "rewrite"]);
    for sc in &hooks.scopes {
        assert!(sc.grantable, "hooks:{}", sc.name);
        assert!(!sc.basic, "hooks:{}", sc.name);
        assert!(sc.sensitive, "hooks:{}", sc.name);
        assert_eq!(sc.consent, Consent::Install, "hooks:{}", sc.name);
        assert!(sc.eager, "hooks:{}", sc.name);
    }
}

#[test]
fn hooked_is_a_replicated_log_event() {
    let ir = real();
    let thread = ir.service("thread").unwrap();
    let hooked = thread.events.iter().find(|e| e.name == "hooked").unwrap();
    assert_eq!(hooked.visibility, Visibility::Replicated);
    assert!(hooked.log);
}

#[test]
fn only_the_thread_actor_runs_a_chain() {
    let ir = real();
    let plugins = ir.service("plugins").unwrap();
    let run = plugins.calls.iter().find(|c| c.name == "run_hook").unwrap();
    assert_eq!(run.requires.tool, "plugins:hooks");
    assert_eq!(run.requires.isolation, Isolation::I0);
    assert!(!plugins.scope("hooks").unwrap().grantable);
}

#[test]
fn the_hook_codes_are_classified() {
    let ir = real();
    let class = |code: &str| {
        let e = ir
            .codes()
            .find(|e| e.code == code)
            .unwrap_or_else(|| panic!("{code}"));
        let c = e.class.unwrap();
        (c.class, c.fixer, c.retry)
    };
    for code in [
        "h7/plugin_hook_fault",
        "h7/plugin_hook_timeout",
        "h7/plugin_hook_bad_verdict",
    ] {
        assert_eq!(
            class(code),
            (Class::Plugin, Fixer::Author, Retry::Yes),
            "{code}"
        );
    }
    assert_eq!(
        class("h7/thread_hook_coverage"),
        (Class::Config, Fixer::Person, Retry::No)
    );
}

#[test]
fn each_point_has_its_luau_verdicts() {
    let files = dluau::emit(&real());
    let thread = file(&files, "luau/Thread.d.luau");
    for line in [
        "export type ThreadToolCheckVerdict = \"pass\" | \"ask\" | { Ask: string } | { Deny: string }\n",
        "export type ThreadBeforeSendVerdict = \"pass\" | { Rewrite: string } | { AddContext: ThreadContextChip } | { Block: string }\n",
        "export type ThreadOnStopVerdict = \"pass\" | { Continue: string }\n",
    ] {
        assert!(thread.contains(line), "{line} in {thread}");
    }
}

#[test]
fn each_point_has_a_docs_row() {
    let files = docs::emit(&real());
    let page = file(&files, "docs/thread.md");
    for row in [
        "| `tool.check` | `tool_check` | `hooks:check` | `ToolCheck` | `pass`, `ask`, `deny` | strictest | 250 ms | `ask`; a plugin may pick `ask`, `deny` |\n",
        "| `prompt.before_send` | `before_send` | `hooks:rewrite` | `BeforeSend` | `pass`, `rewrite`, `add_context`, `block` | sequence | 1000 ms | `pass`; a plugin may pick `pass`, `block` |\n",
        "| `turn.on_stop` | `on_stop` | `hooks:continue` | `OnStop` | `pass`, `continue` | first | 2000 ms | `pass`; a plugin may pick `pass` |\n",
    ] {
        assert!(page.contains(row), "{row} in {page}");
    }
}

/// Spec 8.4: a plugin declares a point as `[hooks.<key>]` and reaches the
/// service as `h7.Hooks`; a `hooks` entry under `[services]` is refused.
#[test]
fn the_hooks_pages_say_how_a_plugin_declares_a_point() {
    let ir = real();
    let pages = docs::reference(&ir);
    let page = file(&pages, "docs/plugins/api/hooks.md");
    assert!(
        page.contains("Declare each point you use as `[hooks.<key>]` instead"),
        "{page}"
    );
    assert!(page.contains("`local Hooks = h7.Hooks`"), "{page}");
    assert!(
        page.contains("declaring the point under `[hooks]`"),
        "{page}"
    );
    assert!(!page.contains("hooks = \"^"), "{page}");
    assert!(!page.contains("GetService(\"Hooks\")"), "{page}");
    let index = file(&pages, "docs/plugins/api/index.md");
    assert!(
        index.contains("Hooks is the one exception: never list it under `[services]`."),
        "{index}"
    );
    let files = docs::emit(&ir);
    let service = file(&files, "docs/hooks.md");
    assert!(service.contains("Luau: `h7.Hooks`."), "{service}");
}

/// Plugin API v3 16.4: the Hooks page has a section per point, with its
/// rules, its input as Luau sees it, its verdicts, its manifest entry and a
/// handler. tool.check is the golden.
#[test]
fn the_hooks_page_has_a_section_per_point() {
    let pages = docs::reference(&real());
    let page = file(&pages, "docs/plugins/api/hooks.md");
    assert!(page.contains("\n## Points\n"), "{page}");
    for name in [
        "### prompt.before_send\n",
        "### turn.on_stop\n",
        "### tool.check\n",
    ] {
        assert!(page.contains(name), "{name} in {page}");
    }
    let at = page.find("### tool.check\n").unwrap();
    assert_eq!(
        &page[at..],
        r#"### tool.check

Before a tool runs: a plugin may stop it or make H7 ask the person first.

| Key | Scope | Chain | Deadline | On a fault |
|---|---|---|---|---|
| `tool_check` | `hooks:check` | strictest: deny wins over ask, and ask over pass; the chain stops at the first deny | 250 ms | `ask`; a plugin may pick `ask`, `deny` |

Declared in `server/services/schema/thread.toml`. The handler gets a `ThreadToolCheck`.

A tool call before it runs, as the tool.check hook gets it. call is unset when the backend asks before it logs the call. A handler reads kind and view; input_json is for display.

| Field | Type | What it is |
|---|---|---|
| `Thread` | `string` | - |
| `Turn` | `number` | - |
| `Call` | `number?` | - |
| `Kind` | `ThreadToolKind` | - |
| `View` | `ThreadToolView?` | - |
| `Tool` | `string` | As the backend named it. Display only. |
| `InputJson` | `string` | - |
| `Backend` | `string` | Display only. |
| `Mode` | `string?` | - |

It answers a `ThreadToolCheckVerdict`: `"pass" | "ask" | { Ask: string } | { Deny: string }`.

```toml
[hooks.tool_check]
why = "What your plugin does with it. H7 shows this at install."
fail = "ask"
```

```luau-fragment
Hooks:On("tool.check", function(req: ThreadToolCheck): ThreadToolCheckVerdict
	return "pass"
end)
```

"#
    );
    let index = file(&pages, "docs/plugins/api/index.md");
    assert!(index.contains("[Hooks](hooks.md#points)"), "{index}");
}

/// Plugin API v3 16.4: the Thread events page gives the envelope, the
/// filter and every log kind with its body, and its example is a whole
/// file the snippet job type-checks.
#[test]
fn the_events_page_lists_the_envelope_and_every_kind() {
    let ir = real();
    let pages = docs::reference(&ir);
    let page = file(&pages, "docs/plugins/api/events.md");
    assert!(page.starts_with("<!-- @generated by h7-services-gen from server/services/schema/threads.toml. Do not edit. -->\n\n# Thread events\n\n"), "{page}");
    assert!(
        page.contains("```luau\n--!strict\nlocal Threads = h7:GetService(\"Threads\")\n"),
        "{page}"
    );
    for row in [
        "| `Seq` | `number` | - |\n",
        "| `Turn` | `number?` | - |\n",
        "| `Body` | `table` | The entry's own fields, by its kind: see below. |\n",
        "| `thread.turn_ended` | `Status: ThreadTurnStatus`, ",
        "| `thread.hooked` | `Point: string`, `Plugin: string`, `Verdict: ThreadHookVerdict`, ",
    ] {
        assert!(page.contains(row), "{row} in {page}");
    }
    // Every log kind Threads.Events types is a row.
    let types = file(&dluau::emit(&ir), "luau/Threads.d.luau").to_string();
    let kinds: Vec<&str> = types
        .lines()
        .filter_map(|l| l.strip_prefix("\t| ThreadsEventOf<\""))
        .filter_map(|l| l.split('"').next())
        .collect();
    assert!(kinds.len() > 20, "{types}");
    for kind in kinds {
        assert!(page.contains(&format!("| `{kind}` | ")), "{kind} in {page}");
    }
    let index = file(&pages, "docs/plugins/api/index.md");
    assert!(index.contains("[Thread events](events.md)"), "{index}");
    // No service takes a name the reference's own pages use.
    for key in [docs::EVENTS_PAGE, docs::CLASSES_PAGE] {
        assert!(ir.service(key).is_none(), "{key}");
    }
}

/// Plugin API v3 16.4: the Error classes page has a row for every class,
/// retry and fixer, by the word a plugin reads in `err.class`.
#[test]
fn the_error_classes_page_has_every_class() {
    let pages = docs::reference(&real());
    let page = file(&pages, "docs/plugins/api/error-classes.md");
    for c in Class::all() {
        assert!(
            page.contains(&format!("| `{}` | ", c.word())),
            "{c:?} in {page}"
        );
    }
    for r in Retry::all() {
        assert!(
            page.contains(&format!("| `{}` | ", r.word())),
            "{r:?} in {page}"
        );
    }
    for f in Fixer::all() {
        assert!(
            page.contains(&format!("| `{}` | ", f.word())),
            "{f:?} in {page}"
        );
    }
    assert!(
        page.contains("| `none` | Nobody: it clears by itself. |\n"),
        "{page}"
    );
}

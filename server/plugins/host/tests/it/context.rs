#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Context providers (plugin API v3 23.3): the manifest's
//! `[context.<source>]`, the scope it grants, `plugin check` on
//! `Context:Provide`, and the host's registry, which lists every source,
//! wakes a lazy provider and runs its `Search` and `Fetch` under their
//! deadlines.

use crate::support;

use std::path::{Path, PathBuf};

use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::catalog;
use h7_plugins_host::manifest::{Manifest, check_dir, parse, to_json};
use h7_services_api::errors::ContextError;
use h7_services_api::registry::GRANTS;
use h7_svc_context::Providers;
use support::start_host_dirs;

const THREAD: &str = "h7://you/laptop/thread/t1";

fn manifest(rest: &str) -> Result<Manifest, String> {
    let toml =
        format!("schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{rest}");
    parse(&toml, "plugin.toml").map_err(|problems| {
        (problems.iter())
            .map(|p| p.message.clone())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

const DECLARED: &str = "[context.tickets]\ndoc = \"Open tickets\"\n\
                        model_doc = \"Search open tickets by title or id.\"\n\
                        kinds = [\"text\"]\n";

#[test]
fn a_source_grants_context_provide_and_the_service() {
    let m = manifest(DECLARED).unwrap();
    let d = &m.context["tickets"];
    assert_eq!(d.doc, "Open tickets");
    assert_eq!(d.model_doc, "Search open tickets by title or id.");
    assert_eq!(d.kinds, ["text"]);
    let uses = catalog::uses(&m, GRANTS).unwrap();
    assert!(uses.tools.contains("context:provide"), "{:?}", uses.tools);
    // Reading other plugins' sources is its own scope.
    assert!(!uses.tools.contains("context:read"), "{:?}", uses.tools);
    assert!(uses.names.contains("Context"), "{:?}", uses.names);
    // A source does not load its plugin at start: its first search does.
    assert_eq!(uses.forced, None);
    assert_eq!(
        catalog::why_of(&m, "context:provide").as_deref(),
        Some("Open tickets")
    );
    let uses = catalog::uses(&manifest("").unwrap(), GRANTS).unwrap();
    assert!(!uses.tools.contains("context:provide"), "{:?}", uses.tools);
    // A reader lists the service for read.
    let m =
        manifest("[services]\ncontext = { version = \"^1.0\", scopes = [\"read\"] }\n").unwrap();
    let uses = catalog::uses(&m, GRANTS).unwrap();
    assert!(uses.tools.contains("context:read"), "{:?}", uses.tools);
}

#[test]
fn the_canonical_json_keeps_each_source() {
    let json = to_json(&manifest(DECLARED).unwrap());
    assert_eq!(json["context"]["tickets"]["doc"], "Open tickets");
    assert_eq!(json["context"]["tickets"]["kinds"][0], "text");
    assert!(to_json(&manifest("").unwrap()).get("context").is_none());
}

#[test]
fn check_refuses_kind_skill_and_each_bad_declaration() {
    let source = |body: &str| format!("[context.tickets]\n{body}");
    let err = manifest(&source(
        "doc = \"d\"\nmodel_doc = \"m\"\nkinds = [\"skill\"]\n",
    ))
    .unwrap_err();
    assert!(err.contains("kept for a later H7"), "{err}");
    let err = manifest(&source(
        "doc = \"d\"\nmodel_doc = \"m\"\nkinds = [\"image\"]\n",
    ))
    .unwrap_err();
    assert!(err.contains("not a kind"), "{err}");
    let err = manifest(&source("doc = \"d\"\nmodel_doc = \"m\"\nkinds = []\n")).unwrap_err();
    assert!(err.contains("kinds lists nothing"), "{err}");
    // Not a list: one problem, not two.
    let err = manifest(&source(
        "doc = \"d\"\nmodel_doc = \"m\"\nkinds = \"text\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("kinds must be a list of text"), "{err}");
    assert!(!err.contains("kinds lists nothing"), "{err}");
    let err = manifest(&source("doc = \"d\"\nmodel_doc = \"m\"\n")).unwrap_err();
    assert!(err.contains("kinds is required"), "{err}");
    let err = manifest(&source("model_doc = \"m\"\nkinds = [\"text\"]\n")).unwrap_err();
    assert!(err.contains("doc is required"), "{err}");
    let err = manifest(&source("doc = \"d\"\nkinds = [\"text\"]\n")).unwrap_err();
    assert!(err.contains("model_doc is required"), "{err}");
    let err = manifest(&source(
        "doc = \"d\"\nmodel_doc = \"m\"\nkinds = [\"text\", \"text\"]\n",
    ))
    .unwrap_err();
    assert!(err.contains("listed twice"), "{err}");
    let err = manifest(&format!("{DECLARED}limit = 5\n")).unwrap_err();
    assert!(err.contains("limit"), "{err}");
    let err = manifest("[context.Tickets]\ndoc = \"d\"\nmodel_doc = \"m\"\nkinds = [\"text\"]\n")
        .unwrap_err();
    assert!(err.contains("not a source name"), "{err}");
    let many: String = (0..17)
        .map(|n| format!("[context.s{n}]\ndoc = \"d\"\nmodel_doc = \"m\"\nkinds = [\"text\"]\n"))
        .collect();
    let err = manifest(&many).unwrap_err();
    assert!(err.contains("at most 16 context sources"), "{err}");
    // Plugin API 2 has no [context].
    let toml =
        format!("schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{DECLARED}");
    assert!(parse(&toml, "plugin.toml").is_err());
    // context:provide comes from the declarations only.
    let err = manifest(&format!(
        "{DECLARED}[services]\ncontext = {{ version = \"^1.0\", scopes = [\"provide\"] }}\n"
    ))
    .unwrap_err();
    assert!(err.contains("[context.<name>]"), "{err}");
}

#[test]
fn a_source_is_a_trigger_only_when_declared() {
    let m = manifest(&format!("{DECLARED}[load]\non = [\"context:tickets\"]\n")).unwrap();
    assert_eq!(m.load.on, ["context:tickets"]);
    let err = manifest(&format!("{DECLARED}[load]\non = [\"context:ghost\"]\n")).unwrap_err();
    assert!(err.contains("not declared in [context]"), "{err}");
}

/// A schema-4 plugin folder `name` under `root` with `extra` in its
/// manifest and `code` as its `src/init.luau`.
fn plugin(root: &Path, name: &str, extra: &str, code: &str) -> PathBuf {
    let dir = root.join(name);
    for sub in ["src", "tests", "assets"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let manifest =
        format!("schema = 4\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{extra}");
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("README.md"), format!("# {name}\n")).unwrap();
    std::fs::write(dir.join("CHANGELOG.md"), "## 0.1.0\n").unwrap();
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
    dir
}

/// The problems `plugin check` finds with `code`: `(level, code, message)`.
fn problems(extra: &str, code: &str) -> Vec<(String, String, String)> {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "demo", extra, code);
    (check_dir(&dir).into_iter())
        .map(|p| {
            (
                p.level.as_str().to_string(),
                p.code.as_str().to_string(),
                p.message,
            )
        })
        .collect()
}

fn with_code<'a>(
    found: &'a [(String, String, String)],
    code: &str,
) -> Vec<&'a (String, String, String)> {
    found.iter().filter(|(_, c, _)| c == code).collect()
}

#[test]
fn check_matches_provide_and_the_declarations_both_ways() {
    let provided = "--!strict\nlocal Context = h7:GetService(\"Context\")\n\
                    Context:Provide(\"tickets\", {\n\
                    \tSearch = function(query: string, thread: string) return {} end,\n\
                    \tFetch = function(id: string, thread: string) return { Text = id } end,\n\
                    })\n";
    let found = problems(DECLARED, provided);
    for code in [
        "h7/check_binding_undeclared",
        "h7/check_handler_missing",
        "h7/check_method_unknown",
        "h7/plugin_service_undeclared",
    ] {
        assert!(with_code(&found, code).is_empty(), "{code}: {found:?}");
    }
    // A provider for a source plugin.toml does not declare.
    let ghost = provided.replace("\"tickets\"", "\"ghost\"");
    let found = problems(DECLARED, &ghost);
    let undeclared = with_code(&found, "h7/check_binding_undeclared");
    assert_eq!(undeclared.len(), 1, "{found:?}");
    assert!(undeclared[0].2.contains("[context.ghost]"), "{found:?}");
    // And tickets, declared, has no provider.
    let missing = with_code(&found, "h7/check_handler_missing");
    assert_eq!(missing.len(), 1, "{found:?}");
    assert_eq!(missing[0].0, "error");
    assert!(missing[0].2.contains("Context:Provide"), "{found:?}");
}

/// A provider `name` of `tickets`: Search answers with the query, and
/// `slow` never answers; an `oops` query raises; Fetch of `big` gives
/// 70,000 bytes, and of `oops` raises.
fn provider(root: &Path, name: &str, load: &str) -> PathBuf {
    let code = "local Context = h7:GetService(\"Context\")\n\
        local Tasks = h7:GetService(\"Tasks\")\n\
        Context:Provide(\"tickets\", {\n\
        \tSearch = function(query, thread)\n\
        \t\tif query == \"slow\" then Tasks:Sleep(600000):Await() end\n\
        \t\tif query == \"oops\" then error(\"no index\") end\n\
        \t\tlocal out = {}\n\
        \t\tfor n = 1, 60 do\n\
        \t\t\ttable.insert(out, { Id = \"T-\" .. n, Label = query .. \" \" .. n, Detail = thread })\n\
        \t\tend\n\
        \t\treturn out\n\
        \tend,\n\
        \tFetch = function(id, thread)\n\
        \t\tif id == \"oops\" then error(\"gone\") end\n\
        \t\tif id == \"big\" then return { Title = \"Big\", Text = string.rep(\"x\", 70000) } end\n\
        \t\treturn { Text = \"ticket \" .. id }\n\
        \tend,\n\
        })\n";
    plugin(root, name, &format!("{load}{DECLARED}"), code)
}

fn log(h: &support::Host, name: &str) -> Vec<String> {
    (h.host.log(name).unwrap().into_iter())
        .map(|l| l.text)
        .collect()
}

fn status(h: &support::Host, name: &str) -> Option<String> {
    (h.host.list().into_iter())
        .find(|p| p.name == name)
        .map(|p| p.status)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_providers_are_listed_together_and_a_lazy_one_wakes_on_its_first_search() {
    let plugins = tempfile::tempdir().unwrap();
    let jira = provider(plugins.path(), "jira", "");
    let gh = provider(plugins.path(), "gh", "");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![jira, gh],
        RestartPolicy::plugin(),
    )
    .await;
    let context = h.host.context();
    // Listed from the manifests, before either loads.
    let mut ids: Vec<String> = context.sources().into_iter().map(|s| s.id).collect();
    ids.sort();
    assert_eq!(ids, ["gh.tickets", "jira.tickets"]);
    support::until("jira to wait", || {
        (status(&h, "jira").as_deref() == Some("waiting")).then_some(())
    })
    .await;

    let found = context
        .search("jira", "tickets", "login", 3, THREAD)
        .await
        .unwrap();
    let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["T-1", "T-2", "T-3"]);
    assert_eq!(found[0].label, "login 1");
    assert_eq!(found[0].detail.as_deref(), Some(THREAD));
    assert_eq!(status(&h, "jira").as_deref(), Some("running"));
    assert!(
        log(&h, "jira").contains(&"loaded by context:tickets".to_string()),
        "{:?}",
        log(&h, "jira")
    );
    // The other provider still waits: a search wakes only its own plugin.
    assert_eq!(status(&h, "gh").as_deref(), Some("waiting"));
    // At most 50, whatever the limit asked.
    let found = context
        .search("jira", "tickets", "login", 500, THREAD)
        .await
        .unwrap();
    assert_eq!(found.len(), 50);
}

#[tokio::test(flavor = "multi_thread")]
async fn search_and_fetch_answer_and_a_long_item_says_truncated() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = provider(plugins.path(), "jira", "[load]\neager = true\n");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    let context = h.host.context();
    let item = context
        .fetch("jira", "tickets", "T-7", THREAD)
        .await
        .unwrap();
    assert_eq!(item.source, "jira.tickets");
    assert_eq!((item.id.as_str(), item.title.as_str()), ("T-7", "T-7"));
    assert_eq!(
        (item.kind.as_str(), item.text.as_str()),
        ("text", "ticket T-7")
    );
    assert!(!item.truncated);
    let item = context
        .fetch("jira", "tickets", "big", THREAD)
        .await
        .unwrap();
    assert_eq!(item.title, "Big");
    assert_eq!(item.text.len(), 64 * 1024);
    assert!(item.truncated);
    // A source the plugin does not declare.
    let err = context
        .search("jira", "ghost", "", 5, THREAD)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ContextError::ContextUnknownSource { .. }),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fault_gives_no_results_and_goes_to_the_log_as_the_authors() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = provider(plugins.path(), "jira", "[load]\neager = true\n");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    let context = h.host.context();
    let found = context
        .search("jira", "tickets", "oops", 5, THREAD)
        .await
        .unwrap();
    assert!(found.is_empty());
    // Counted as the author's: the second fault is not written again.
    let found = context
        .search("jira", "tickets", "oops", 5, THREAD)
        .await
        .unwrap();
    assert!(found.is_empty());
    let lines: Vec<String> = (log(&h, "jira").into_iter())
        .filter(|l| l.starts_with("h7/context_failed: jira.tickets failed"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("no index"), "{lines:?}");
    let faults = context.faults("jira");
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(
        (
            faults[0].point.as_str(),
            faults[0].code.as_str(),
            faults[0].count
        ),
        ("tickets", "h7/context_failed", 2)
    );
    // A fetch that fails says so, with the plugin's words.
    let err = context
        .fetch("jira", "tickets", "oops", THREAD)
        .await
        .unwrap_err();
    match err {
        ContextError::ContextFailed { name, why } => {
            assert_eq!(name, "jira.tickets");
            assert!(why.contains("gone"), "{why}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_a_lazy_plugin_does_not_declare_is_unknown_and_wakes_nothing() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = provider(plugins.path(), "jira", "");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    support::until("jira to wait", || {
        (status(&h, "jira").as_deref() == Some("waiting")).then_some(())
    })
    .await;
    let context = h.host.context();
    let err = context
        .search("jira", "ghost", "", 5, THREAD)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ContextError::ContextUnknownSource { .. }),
        "{err:?}"
    );
    let err = context
        .fetch("jira", "ghost", "T-1", THREAD)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ContextError::ContextUnknownSource { .. }),
        "{err:?}"
    );
    assert_eq!(status(&h, "jira").as_deref(), Some("waiting"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_past_its_deadline_times_out_and_the_next_one_answers() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = provider(plugins.path(), "jira", "[load]\neager = true\n");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    let context = h.host.context();
    let err = context
        .search("jira", "tickets", "slow", 5, THREAD)
        .await
        .unwrap_err();
    match err {
        ContextError::ContextTimeout { name, ms } => {
            assert_eq!((name.as_str(), ms), ("jira.tickets", 1_000));
        }
        other => panic!("{other:?}"),
    }
    // The stopped handler never answers; the plugin still serves.
    let found = context
        .search("jira", "tickets", "next", 1, THREAD)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_source_with_no_provider_gives_nothing_and_says_why() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = plugin(
        plugins.path(),
        "idle",
        &format!("[load]\neager = true\n{DECLARED}"),
        "",
    );
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    let context = h.host.context();
    let found = context
        .search("idle", "tickets", "x", 5, THREAD)
        .await
        .unwrap();
    assert!(found.is_empty());
    let lines = log(&h, "idle");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("never calls Context:Provide(\"tickets\", ...)")),
        "{lines:?}"
    );
}

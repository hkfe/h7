#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Lazy loading on the host (plugin API v3 12): `folder:` and `file:`
//! triggers wait for a thread to open in a matching folder instead of
//! loading at start, triggers come from commands, keys and tools when the
//! manifest writes no `[load] on`, a tool's first call wakes its plugin,
//! a hook scope loads the plugin at start, and the plugin log says what
//! loaded it.

use crate::support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::manifest::{Manifest, parse};
use h7_plugins_host::tools::Ran;
use h7_plugins_runtime::tools::Outcome;
use support::{THREADS, start_host, start_host_dirs, until};

/// A schema-4 plugin folder `name` under `root` with `extra` in its
/// manifest and an empty `src/init.luau`.
fn plugin(root: &Path, name: &str, extra: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let manifest =
        format!("schema = 4\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{extra}");
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "").unwrap();
    dir
}

fn status(h: &support::Host, name: &str) -> Option<String> {
    (h.host.list().into_iter())
        .find(|p| p.name == name)
        .map(|p| p.status)
}

fn log(h: &support::Host, name: &str) -> Vec<String> {
    (h.host.log(name).unwrap().into_iter())
        .map(|l| l.text)
        .collect()
}

/// The lines that say a plugin fell back to loading at start.
fn fell_back(h: &support::Host, name: &str) -> Vec<String> {
    (log(h, name).into_iter())
        .filter(|t| t.contains("loads at start") || t.contains("loads now"))
        .collect()
}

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

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_plugin_stays_asleep_until_a_matching_thread_opens() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = plugin(plugins.path(), "near", "[load]\non = [\"folder:**/h7*\"]\n");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    // svc/plugins follows threads.appended for it.
    let threads: Address = THREADS.parse().unwrap();
    until("the threads subscription", || {
        (h.subs.count(&threads, "appended") == 1).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status(&h, "near").as_deref(), Some("waiting"));
    assert_eq!(fell_back(&h, "near"), Vec::<String>::new());

    assert!(h.host.opened(Path::new("/home/me/other")).await.is_empty());
    assert_eq!(status(&h, "near").as_deref(), Some("waiting"));

    assert_eq!(h.host.opened(Path::new("/home/me/h7-ui")).await, ["near"]);
    until("it started", || {
        (status(&h, "near").as_deref() == Some("running")).then_some(())
    })
    .await;
    assert!(
        log(&h, "near").contains(&"loaded by folder:**/h7*".to_string()),
        "{:?}",
        log(&h, "near")
    );
    // A running plugin is not woken again.
    assert!(h.host.opened(Path::new("/home/me/h7-ui")).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_entries_at_once_wake_the_plugin_once() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = plugin(
        plugins.path(),
        "twice",
        "[load]\non = [\"folder:**/h7*\"]\n",
    );
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    // Like thread.created and thread.session_started in the same folder.
    let folder = Path::new("/home/me/h7-ui");
    let (a, b) = tokio::join!(h.host.opened(folder), h.host.opened(folder));
    assert_eq!(a.len() + b.len(), 1, "{a:?} {b:?}");
    until("it started", || {
        (status(&h, "twice").as_deref() == Some("running")).then_some(())
    })
    .await;
    let causes: Vec<String> = (log(&h, "twice").into_iter())
        .filter(|t| t.starts_with("loaded by"))
        .collect();
    assert_eq!(causes, ["loaded by folder:**/h7*"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_plugin_wakes_when_a_thread_opens_in_a_folder_with_the_file() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = plugin(
        plugins.path(),
        "rusty",
        "[load]\non = [\"file:Cargo.toml\"]\n",
    );
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status(&h, "rusty").as_deref(), Some("waiting"));
    let empty = tempfile::tempdir().unwrap();
    assert!(h.host.opened(empty.path()).await.is_empty());
    let crate_dir = tempfile::tempdir().unwrap();
    std::fs::write(crate_dir.path().join("Cargo.toml"), "").unwrap();
    assert_eq!(h.host.opened(crate_dir.path()).await, ["rusty"]);
    assert!(log(&h, "rusty").contains(&"loaded by file:Cargo.toml".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_folder_trigger_nothing_follows_the_threads() {
    let plugins = tempfile::tempdir().unwrap();
    // Derived triggers: its command and key, no [load] table.
    let dir = plugin(
        plugins.path(),
        "derived",
        "[commands.go]\ndescription = \"Go\"\n[keys.mark]\ndescription = \"Mark\"\nkeys = [\"ctrl+k\"]\n",
    );
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status(&h, "derived").as_deref(), Some("waiting"));
    let threads: Address = THREADS.parse().unwrap();
    assert_eq!(h.subs.count(&threads, "appended"), 0);
}

/// A plugin folder `name` with a `search` and an `other` tool, `load`
/// in its manifest, and handlers that answer.
fn tool_plugin(root: &Path, name: &str, load: &str) -> PathBuf {
    let extra = format!(
        "{load}[services]\ntools = {{ version = \"^1\" }}\n\
         [tools.search]\ndescription = \"Finds notes\"\n\
         input = {{ type = \"object\", properties = {{ text = {{ type = \"string\" }} }} }}\n\
         [tools.other]\ndescription = \"Does something else\"\n"
    );
    let dir = plugin(root, name, &extra);
    let code = "local Tools = h7:GetService(\"Tools\")\n\
        Tools:Handle(\"search\", function(input)\n\treturn \"found \" .. input.text\nend)\n\
        Tools:Handle(\"other\", function()\n\treturn \"other\"\nend)\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    dir
}

fn output(text: &str) -> Ran {
    Ran::Outcome(Outcome::Output {
        text: text.into(),
        is_error: false,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lazy_tool_plugin_loads_on_its_first_call_and_answers_it() {
    let plugins = tempfile::tempdir().unwrap();
    // Derived triggers: its tools, no [load] table.
    let dir = tool_plugin(plugins.path(), "notes", "");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status(&h, "notes").as_deref(), Some("waiting"));

    let tools = h.host.tools();
    let ran = tools
        .run("notes", "search", r#"{"text":"milk"}"#.into(), None)
        .await;
    assert_eq!(ran, output("found milk"));
    assert_eq!(status(&h, "notes").as_deref(), Some("running"));
    assert!(
        log(&h, "notes").contains(&"loaded by tool:search".to_string()),
        "{:?}",
        log(&h, "notes")
    );
    // A running plugin takes its other tool's call as it is.
    let ran = tools.run("notes", "other", "{}".into(), None).await;
    assert_eq!(ran, output("other"));
    let causes = (log(&h, "notes").into_iter())
        .filter(|t| t.starts_with("loaded by"))
        .count();
    assert_eq!(causes, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_written_tool_trigger_waits_for_its_own_tool() {
    let plugins = tempfile::tempdir().unwrap();
    let dir = tool_plugin(plugins.path(), "picky", "[load]\non = [\"tool:search\"]\n");
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir],
        RestartPolicy::plugin(),
    )
    .await;
    // A written tool: trigger no longer loads it at start.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status(&h, "picky").as_deref(), Some("waiting"));
    assert_eq!(fell_back(&h, "picky"), Vec::<String>::new());

    let tools = h.host.tools();
    // Its other tool is no trigger: the call does not wake it.
    assert_eq!(
        tools.run("picky", "other", "{}".into(), None).await,
        Ran::NotRunning
    );
    assert_eq!(status(&h, "picky").as_deref(), Some("waiting"));
    // Nor does another plugin's tool of the same name.
    assert_eq!(
        tools.run("nobody", "search", "{}".into(), None).await,
        Ran::NotRunning
    );

    // Two calls at once wake it once, and both are answered.
    let (a, b) = tokio::join!(
        tools.run("picky", "search", r#"{"text":"a"}"#.into(), None),
        tools.run("picky", "search", r#"{"text":"b"}"#.into(), None),
    );
    assert_eq!((a, b), (output("found a"), output("found b")));
    let causes: Vec<String> = (log(&h, "picky").into_iter())
        .filter(|t| t.starts_with("loaded by"))
        .collect();
    assert_eq!(causes, ["loaded by tool:search"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_scope_loads_the_plugin_at_start_and_says_so() {
    // guard declares [hooks.tool_check] and writes no [load] table.
    let h = start_host(&["guard"], RestartPolicy::plugin()).await;
    until("guard started", || {
        (status(&h, "guard").as_deref() == Some("running")).then_some(())
    })
    .await;
    assert!(
        log(&h, "guard").contains(&"loaded by start (eager): it holds hooks check".to_string()),
        "{:?}",
        log(&h, "guard")
    );
}

#[test]
fn a_hook_declaration_makes_the_manifest_eager() {
    let hooked = "[hooks.tool_check]\nwhy = \"Stops git push while tests fail.\"\n";
    let m = manifest(hooked).unwrap();
    assert!(m.load.eager && !m.load.lazy);
    let err = manifest(&format!("{hooked}[load]\neager = false\n")).unwrap_err();
    assert!(
        err.contains("hooks check") && err.contains("eager = false"),
        "{err}"
    );
}

#[test]
fn eager_why_is_read_and_must_be_text() {
    let m = manifest("[load]\neager = true\neager_why = \"It draws the status bar.\"\n").unwrap();
    assert_eq!(
        m.load.eager_why.as_deref(),
        Some("It draws the status bar.")
    );
    assert!(manifest("[load]\neager = true\neager_why = 1\n").is_err());
}

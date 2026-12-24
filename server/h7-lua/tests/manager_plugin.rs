//! The manager plugin as H7 installs it: `/plugins` lists every plugin
//! with its state, `tab` shows their costs, `enter` a plugin's log, `d`
//! turns a plugin on or off, `s` composes its settings command.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{ManageAccess, PluginId, Scripts, Setup, Size, UiPiece};
use serde_json::Value;

const SIZE: Size = Size {
    columns: 100,
    rows: 30,
};

struct World {
    _temp: tempfile::TempDir,
    home: std::path::PathBuf,
    scripts: Scripts,
    /// The registry reads the manager started, by id.
    reads: Arc<std::sync::Mutex<Vec<u64>>>,
}

fn copy_plugin(name: &str, to: &Path) {
    let dir = to.join(name);
    fs::create_dir_all(&dir).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(name);
    for entry in fs::read_dir(&from).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
    }
}

/// A v1 plugin folder named git, as git 0.4 was: the real one is a plugin
/// API v2 plugin now, which this runtime leaves to the server's.
fn v1_git(to: &Path) {
    let dir = to.join("git");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        "schema = 2\nname = \"git\"\nversion = \"0.4.0\"\n\
         description = \"The folder's git branch at the top right\"\n\
         authors = [\"h7\"]\nlicense = \"MIT\"\n\
         repository = \"https://github.com/hkfe/h7\"\ndefault = true\n\n\
         [h7]\napi = \"^1.0\"\nmin = \"0.3.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("init.luau"),
        "-- The branch, as git 0.4 showed it.\n",
    )
    .unwrap();
}

/// The manager, a plugin that fails, one turned off, and git, in window 1.
fn world(config: &str) -> World {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    let scripts = home.join("scripts");
    copy_plugin("manager", &scripts);
    v1_git(&scripts);
    fs::write(scripts.join("broken.luau"), "error('no')").unwrap();
    fs::write(scripts.join("sleepy.luau"), "-- off").unwrap();
    fs::write(home.join("config.toml"), config).unwrap();
    let core = Arc::new(
        Core::new(
            home.clone(),
            temp.path().join("claude"),
            std::sync::Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap(),
    );
    let open: BTreeSet<u64> = [1].into();
    let reads: Arc<std::sync::Mutex<Vec<u64>>> = Arc::default();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![scripts],
        core: Some(core),
        disabled: vec!["sleepy".into()],
        manage: Some(ManageAccess {
            allowed: Arc::new(|p: &PluginId| p.name == "manager"),
            registry: Some(Arc::new({
                let reads = Arc::clone(&reads);
                move |id, _| reads.lock().unwrap().push(id)
            })),
        }),
        window: Some(Arc::new(move |id| open.contains(&id).then_some(None))),
        ..Setup::default()
    });
    scripts.take_output();
    World {
        _temp: temp,
        home,
        scripts,
        reads,
    }
}

/// What was shown, as JSON pieces.
fn shown(scripts: &mut Scripts) -> Vec<Value> {
    (scripts.take_output().into_iter())
        .map(|ui| serde_json::to_value(&ui.piece).unwrap())
        .collect()
}

fn list(scripts: &mut Scripts, key: &str) -> Value {
    let all = shown(scripts);
    (all.iter())
        .find(|p| p["kind"] == "list" && p["key"] == key)
        .cloned()
        .unwrap_or_else(|| panic!("no list {key}: {all:?}"))
}

fn ids(list: &Value) -> Vec<String> {
    (list["rows"].as_array().unwrap().iter())
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

fn cell(list: &Value, id: &str, key: &str) -> String {
    let row = (list["rows"].as_array().unwrap().iter())
        .find(|r| r["id"] == id)
        .unwrap();
    let cell = &row["cells"][key];
    match cell {
        Value::String(s) => s.clone(),
        Value::Array(spans) => spans
            .iter()
            .map(|s| s["text"].as_str().unwrap_or(""))
            .collect(),
        other => other.to_string(),
    }
}

#[test]
fn plugins_lists_every_plugin_problems_first() {
    let mut w = world("");
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    let list = list(&mut w.scripts, "plugins");
    let title = list["title"].as_str().unwrap();
    assert!(
        title.starts_with(
            "plugins · [Installed]  Browse  Updates  Profile  Problems · 4 installed · 1 problem"
        ),
        "{title}"
    );
    assert_eq!(ids(&list), ["broken", "git", "manager", "sleepy"]);
    assert_eq!(cell(&list, "broken", "state"), "failed");
    assert_eq!(cell(&list, "manager", "state"), "loaded");
    // Default plugins have H7's version.
    assert_eq!(cell(&list, "manager", "version"), env!("CARGO_PKG_VERSION"));
    assert!(cell(&list, "manager", "about").starts_with("/plugins:"));
    assert_eq!(cell(&list, "sleepy", "state"), "disabled");
    assert!(
        cell(&list, "git", "load").ends_with("ms"),
        "{}",
        cell(&list, "git", "load")
    );
}

#[test]
fn tab_shows_the_costs_and_enter_a_plugins_log() {
    let mut w = world("");
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    // Installed, Browse, Updates, then Profile.
    for _ in 0..2 {
        assert!(
            w.scripts
                .view_key_from(Some(1), "plugins", "tab", None, SIZE, None)
        );
        shown(&mut w.scripts);
    }
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "tab", None, SIZE, Some("git".into()))
    );
    let profile = list(&mut w.scripts, "plugins");
    assert!(profile["title"].as_str().unwrap().contains("[Profile]"));
    assert!(ids(&profile).contains(&"manager".to_string()));
    assert_eq!(profile["selected"], "git");
    assert!(profile["title"].as_str().unwrap().ends_with(" · by load"));
    // o sorts by the next measure.
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "o", None, SIZE, None)
    );
    let by_total = list(&mut w.scripts, "plugins");
    assert!(
        by_total["title"].as_str().unwrap().ends_with(" · by total"),
        "{by_total}"
    );
    assert!(w.scripts.view_key_from(
        Some(1),
        "plugins",
        "enter",
        None,
        SIZE,
        Some("manager".into())
    ));
    let log = list(&mut w.scripts, "plugins.log");
    assert_eq!(log["title"], "manager · log (newest first)");
    // Over the list (a popup would show under it).
    assert!(log["placement"].is_null(), "{log}");
}

#[test]
fn d_turns_a_plugin_off_and_on_but_never_the_manager() {
    let mut w = world("# mine\nmodel = \"opus\"\n\n[plugins]\ndisabled = [\"sleepy\"]\n");
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "d", None, SIZE, Some("git".into()))
    );
    let notes: Vec<Value> = shown(&mut w.scripts);
    assert!(
        notes.iter().any(|p| p["text"]
            == "git turned off (plugins.disabled); /plugins shows it once the plugins reload"),
        "{notes:?}"
    );
    // The plugins rebuild: the list closes rather than outlive its runtime.
    assert!(
        notes
            .iter()
            .any(|p| p["kind"] == "close" && p["key"] == "plugins"),
        "{notes:?}"
    );
    let text = fs::read_to_string(w.home.join("config.toml")).unwrap();
    assert!(
        text.starts_with("# mine") && text.contains("\"git\""),
        "{text}"
    );
    // sleepy is off: d turns it on.
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "d", None, SIZE, Some("sleepy".into()))
    );
    assert!(shown(&mut w.scripts).iter().any(|p| {
        p["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("sleepy turned on"))
    }));
    let text = fs::read_to_string(w.home.join("config.toml")).unwrap();
    assert!(
        !text.contains("sleepy") && text.contains("\"git\""),
        "{text}"
    );
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "d", None, SIZE, Some("manager".into()))
    );
    let refused = shown(&mut w.scripts);
    assert!(
        refused.iter().any(|p| p["text"]
            .as_str()
            .is_some_and(|t| t.contains("does not turn itself off"))),
        "{refused:?}"
    );
}

#[test]
fn s_composes_the_settings_command_and_esc_closes() {
    let mut w = world("");
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "s", None, SIZE, Some("git".into()))
    );
    let action = shown(&mut w.scripts);
    assert!(
        action
            .iter()
            .any(|p| p["kind"] == "action" && p["arg"] == "/plugin settings git"),
        "{action:?}"
    );
    // The list closes so the input shows.
    assert!(
        action
            .iter()
            .any(|p| p["kind"] == "close" && p["key"] == "plugins"),
        "{action:?}"
    );
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "esc", None, SIZE, None)
    );
    let closed = shown(&mut w.scripts);
    assert!(
        closed
            .iter()
            .any(|p| p["kind"] == "close" && p["key"] == "plugins"),
        "{closed:?}"
    );
    // Nothing of it is left to show.
    let _ = UiPiece::Close { key: String::new() };
}

#[test]
fn h_shows_a_plugins_health_in_its_window() {
    let mut w = world("");
    assert!(w.scripts.run_command_from(Some(1), "plugins", "", None));
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "h", None, SIZE, Some("broken".into()))
    );
    // Asked: the answer comes between entry points.
    assert!(w.scripts.health_asked());
    w.scripts.answer_health();
    let health = list(&mut w.scripts, "plugins.health");
    assert_eq!(health["title"], "broken · health");
    assert!(health["placement"].is_null(), "{health}");
    let rows = health["rows"].as_array().unwrap();
    assert!(!rows.is_empty(), "{health}");
    // A failed plugin: its problem comes first.
    assert_eq!(rows[0]["glyph"]["style"]["fg"], "err", "{health}");
}

#[test]
fn problems_lists_only_what_is_wrong() {
    let mut w = world("");
    assert!(
        w.scripts
            .run_command_from(Some(1), "plugins", "problems", None)
    );
    let problems = list(&mut w.scripts, "plugins");
    assert!(
        problems["title"].as_str().unwrap().contains("[Problems]"),
        "{problems}"
    );
    // broken failed to load; sleepy is turned off by the user, not a problem.
    assert_eq!(ids(&problems), ["broken"]);
    // shift+tab goes back to Profile, tab round to Installed.
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "shift+tab", None, SIZE, None)
    );
    assert!(
        list(&mut w.scripts, "plugins")["title"]
            .as_str()
            .unwrap()
            .contains("[Profile]")
    );
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "tab", None, SIZE, None)
    );
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "tab", None, SIZE, None)
    );
    assert!(
        list(&mut w.scripts, "plugins")["title"]
            .as_str()
            .unwrap()
            .contains("[Installed]")
    );
}

const CATALOG: &[&str] = &[
    r#"{"name":"git","version":"0.4.0","description":"The branch","default":true,"requires":[],"installed":"0.3.0","edited":false,"source":"registry","update":true,"notes":"- Shows the upstream too.\n- Faster."}"#,
    r#"{"name":"shiny","version":"1.0.0","description":"Shiny things","default":false,"requires":[]}"#,
    r#"{"name":"manager","version":"0.3.0","description":"/plugins","default":true,"requires":[],"installed":"0.3.0","edited":false}"#,
    // A default with other files: it updates with H7, never here.
    r#"{"name":"motion","version":"0.3.1","description":"Motion","default":true,"requires":[],"installed":"0.3.0","edited":false,"source":"default","update":false}"#,
];

fn answer_registry(w: &mut World) {
    let id = *w.reads.lock().unwrap().last().expect("a registry read");
    let lines = CATALOG.iter().map(|l| l.to_string()).collect();
    assert!(w.scripts.registry_read(id, Ok(lines)));
}

#[test]
fn browse_reads_the_registry_and_enter_composes_the_install() {
    let mut w = world("");
    assert!(
        w.scripts
            .run_command_from(Some(1), "plugins", "browse", None)
    );
    let reading = list(&mut w.scripts, "plugins");
    assert_eq!(reading["empty"], "reading the registry…");
    answer_registry(&mut w);
    let browse = list(&mut w.scripts, "plugins");
    assert!(
        browse["title"].as_str().unwrap().contains("[Browse]"),
        "{browse}"
    );
    assert_eq!(ids(&browse), ["git", "shiny", "manager", "motion"]);
    assert_eq!(cell(&browse, "motion", "mark"), "installed");
    assert_eq!(cell(&browse, "git", "mark"), "update");
    assert_eq!(cell(&browse, "manager", "mark"), "installed");
    assert_eq!(cell(&browse, "shiny", "mark"), "");
    assert!(w.scripts.view_key_from(
        Some(1),
        "plugins",
        "enter",
        None,
        SIZE,
        Some("shiny".into())
    ));
    let out = shown(&mut w.scripts);
    assert!(
        out.iter()
            .any(|p| p["kind"] == "action" && p["arg"] == "/plugin install shiny"),
        "{out:?}"
    );
}

#[test]
fn updates_shows_what_is_newer_with_its_notes() {
    let mut w = world("");
    assert!(
        w.scripts
            .run_command_from(Some(1), "plugins", "updates", None)
    );
    shown(&mut w.scripts);
    answer_registry(&mut w);
    let updates = list(&mut w.scripts, "plugins");
    assert_eq!(ids(&updates), ["git"]);
    assert_eq!(cell(&updates, "git", "change"), "0.3.0 → 0.4.0");
    assert_eq!(cell(&updates, "git", "notes"), "Shows the upstream too.");
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "enter", None, SIZE, Some("git".into()))
    );
    let notes = list(&mut w.scripts, "plugins.notes");
    assert_eq!(notes["title"], "git 0.4.0 · notes");
    assert_eq!(notes["rows"].as_array().unwrap().len(), 2);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins.notes", "u", None, SIZE, None)
    );
    let out = shown(&mut w.scripts);
    assert!(
        out.iter()
            .any(|p| p["kind"] == "action" && p["arg"] == "/plugin update git"),
        "{out:?}"
    );
    // r reads the registry again; an error says why.
    assert!(
        w.scripts
            .run_command_from(Some(1), "plugins", "updates", None)
    );
    shown(&mut w.scripts);
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "r", None, SIZE, None)
    );
    shown(&mut w.scripts);
    let id = *w.reads.lock().unwrap().last().unwrap();
    assert!(w.scripts.registry_read(id, Err("no Python".into())));
    let failed = list(&mut w.scripts, "plugins");
    assert_eq!(failed["empty"], "the registry: no Python");
}

#[test]
fn words_after_plugins_find_the_plugins_that_have_them() {
    let mut w = world("");
    // In any case, by name or what a plugin says it does.
    assert!(w.scripts.run_command_from(Some(1), "plugins", "GIT", None));
    let found = list(&mut w.scripts, "plugins");
    assert_eq!(ids(&found), ["git"]);
    assert!(
        found["title"].as_str().unwrap().contains("\"GIT\""),
        "{found}"
    );
    // A view first, then the words; every word must be there.
    assert!(
        w.scripts
            .run_command_from(Some(1), "plugins", "profile manager", None)
    );
    let found = list(&mut w.scripts, "plugins");
    assert!(
        found["title"].as_str().unwrap().contains("[Profile]"),
        "{found}"
    );
    assert!(ids(&found).iter().all(|id| id == "manager"), "{found}");
    assert!(
        w.scripts
            .run_command_from(Some(1), "plugins", "git nothing-like-this", None)
    );
    let found = list(&mut w.scripts, "plugins");
    assert!(ids(&found).is_empty());
    assert_eq!(found["empty"], "nothing matches \"git nothing-like-this\"");
    // / puts the view and the words on the command line.
    assert!(
        w.scripts
            .view_key_from(Some(1), "plugins", "/", None, SIZE, None)
    );
    let action = shown(&mut w.scripts);
    assert!(
        action.iter().any(
            |p| p["kind"] == "action" && p["arg"] == "/plugins installed git nothing-like-this"
        ),
        "{action:?}"
    );
}

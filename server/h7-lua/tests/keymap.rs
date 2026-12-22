//! The key map over the v1 runtime: each `h7.key` is an action
//! `<plugin>.<name>`, `config.toml [keys]` moves or unbinds it, and the
//! keys published to clients are the resolved ones.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use h7_core::Core;
use h7_lua::{KeyBinding, Scripts, SettingsPoll, Setup, Size, UiPiece};

const AGENTS: &str = r#"h7.key("ctrl+b", "threads", function(ctx) ctx.notify("threads") end)
h7.key("ctrl+o", "fine", function(ctx) ctx.notify("fine") end)
h7.key("idle", "screensaver", function(ctx) end, {after_ms = 300000})"#;

/// The agents script, loaded with `config` as the home's config.toml.
fn load(config: &str) -> (tempfile::TempDir, Scripts) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("config.toml"), config).unwrap();
    let core = Core::new(
        home,
        temp.path().join("claude"),
        Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let scripts = Scripts::load_with(Setup {
        bundled: vec![("agents.luau", AGENTS)],
        core: Some(Arc::new(core)),
        ..Setup::default()
    });
    (temp, scripts)
}

fn keys(scripts: &Scripts) -> Vec<KeyBinding> {
    (scripts.lasting().into_iter())
        .find_map(|ui| match ui.piece {
            UiPiece::Keys { bindings } => Some(bindings),
            _ => None,
        })
        .unwrap()
}

fn size() -> Size {
    Size {
        columns: 80,
        rows: 24,
    }
}

fn said(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn each_key_is_published_with_its_action_id() {
    let (_temp, mut scripts) = load("");
    assert_eq!(
        keys(&scripts),
        [
            KeyBinding {
                key: "ctrl+b".into(),
                description: "threads".into(),
                after_ms: None,
                action: Some("agents.threads".into()),
            },
            KeyBinding {
                key: "idle".into(),
                description: "screensaver".into(),
                after_ms: Some(300000),
                action: None,
            },
        ],
        "ctrl+o is H7's, so it is not published"
    );
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["threads"]);
    // As before, a reserved key a script bound still runs when sent.
    assert!(scripts.key("ctrl+o", None, size()));
    assert_eq!(said(&mut scripts), ["fine"]);
}

#[test]
fn the_user_moves_an_action_to_a_leader_chord() {
    let (_temp, mut scripts) = load("[keys]\n\"agents.threads\" = [\"<leader>t\"]\n");
    let published: Vec<_> = keys(&scripts)
        .into_iter()
        .filter(|b| b.action.is_some())
        .map(|b| b.key)
        .collect();
    assert_eq!(published, ["ctrl+space t"]);
    assert!(scripts.binds("ctrl+space t"));
    assert!(!scripts.binds("ctrl+b"));
    assert!(scripts.key("ctrl+space t", None, size()));
    assert_eq!(said(&mut scripts), ["threads"]);
    // The old key no longer runs it.
    assert!(!scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), Vec::<String>::new());
}

#[test]
fn the_user_moves_the_leader_and_unbinds() {
    let (_temp, mut scripts) =
        load("[keys]\nleader = \"alt+k\"\n\"agents.threads\" = [\"ctrl+b\", \"<leader>t\"]\n");
    let published: Vec<_> = keys(&scripts).into_iter().map(|b| b.key).collect();
    assert_eq!(published, ["ctrl+b", "alt+k t", "idle"]);
    assert!(scripts.key("alt+k t", None, size()));
    assert_eq!(said(&mut scripts), ["threads"]);

    let (_temp, mut scripts) = load("[keys]\n\"agents.threads\" = []\n");
    assert!(keys(&scripts).iter().all(|b| b.action.is_none()));
    assert!(!scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), Vec::<String>::new());
}

#[test]
fn a_bad_keys_table_is_a_problem_and_the_defaults_stay() {
    let (_temp, mut scripts) = load("[keys]\n\"agents.threads\" = 4\n");
    let published: Vec<_> = keys(&scripts).into_iter().map(|b| b.key).collect();
    assert_eq!(published, ["ctrl+b", "idle"]);
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["threads"]);
    let problems = scripts.keymap_problems();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("agents.threads"), "{problems:?}");
}

#[test]
fn a_lazy_plugins_action_id_stays_when_it_loads() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    let plugins = temp.path().join("plugins");
    let plugin = plugins.join("keyed");
    fs::create_dir_all(&plugin).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("config.toml"),
        "[keys]\n\"keyed.go-there\" = [\"<leader>g\"]\n",
    )
    .unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "schema = 2\nname = \"keyed\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[load]\nlazy = true\n\n[keys.\"ctrl+g\"]\ndescription = \"Go there\"\n\n[keys.\"ctrl+t\"]\ndescription = \"Open\"\n",
    )
    .unwrap();
    // h7.key's description is not the manifest's.
    fs::write(
        plugin.join("init.luau"),
        "h7.key(\"ctrl+g\", \"go now\", function(ctx) ctx.notify(\"went\") end)\n\
         h7.key(\"ctrl+t\", \"open\", function() end)\n\
         h7.key(\"alt+a\", \"open\", function() end)",
    )
    .unwrap();
    let core = Core::new(
        home,
        temp.path().join("claude"),
        Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![plugins],
        core: Some(Arc::new(core)),
        ..Setup::default()
    });
    let actions = |scripts: &Scripts| -> Vec<(String, String)> {
        let mut held: Vec<(String, String)> = (keys(scripts).into_iter())
            .filter_map(|b| Some((b.action?, b.key)))
            .collect();
        held.sort();
        held
    };
    let pair = |a: &str, k: &str| (a.to_string(), k.to_string());
    // alt+a only comes with loading and sorts before ctrl+t, but the
    // manifest's ctrl+t keeps keyed.open.
    let before = vec![
        pair("keyed.go-there", "ctrl+space g"),
        pair("keyed.open", "ctrl+t"),
    ];
    assert_eq!(actions(&scripts), before, "before it loads");
    assert!(scripts.key("ctrl+space g", None, size()));
    assert_eq!(said(&mut scripts), ["went"]);
    assert!(scripts.lazy().is_empty(), "it loaded");
    let after = vec![
        pair("keyed.go-there", "ctrl+space g"),
        pair("keyed.open", "ctrl+t"),
        pair("keyed.open-2", "alt+a"),
    ];
    assert_eq!(actions(&scripts), after, "after it loads");
    let problems = scripts.keymap_problems();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("Go there"), "{problems:?}");
}

/// Writes the home's config.toml with a later change time.
fn edit_config(temp: &tempfile::TempDir, text: &str) {
    let path = temp.path().join("h7").join("config.toml");
    let before = fs::metadata(&path).and_then(|m| m.modified()).ok();
    fs::write(&path, text).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    let later = before.unwrap_or(SystemTime::now()) + Duration::from_secs(2);
    file.set_modified(later).unwrap();
}

fn action_keys(scripts: &Scripts) -> Vec<String> {
    (keys(scripts).into_iter())
        .filter(|b| b.action.is_some())
        .map(|b| b.key)
        .collect()
}

#[test]
fn editing_keys_while_running_moves_published_keys_and_key_together() {
    let (temp, mut scripts) = load("");
    // No plugin has settings, yet an edit to [keys] is seen.
    edit_config(&temp, "[keys]\n\"agents.threads\" = [\"ctrl+g\"]\n");
    // Until it is read, what runs is what clients were sent.
    assert_eq!(action_keys(&scripts), ["ctrl+b"]);
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["threads"]);

    assert!(scripts.settings_pending());
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Rebound);
    assert_eq!(action_keys(&scripts), ["ctrl+g"]);
    assert!(scripts.key("ctrl+g", None, size()));
    assert_eq!(said(&mut scripts), ["threads"]);
    assert!(!scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), Vec::<String>::new());

    // Another edit that leaves [keys] as it was: nothing to send.
    edit_config(
        &temp,
        "# moved\n[keys]\n\"agents.threads\" = [\"ctrl+g\"]\n",
    );
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Same);
}

#[test]
fn an_id_in_either_runtime_is_not_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("config.toml"),
        "[keys]\n\"agents.threads\" = [\"ctrl+g\"]\n\"repo.build\" = [\"<leader>b\"]\n\"nobody.here\" = []\n",
    )
    .unwrap();
    let core = Arc::new(
        Core::new(
            home,
            temp.path().join("claude"),
            Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap(),
    );
    let home_runtime = Scripts::load_with(Setup {
        bundled: vec![("agents.luau", AGENTS)],
        core: Some(Arc::clone(&core)),
        ..Setup::default()
    });
    let folder_runtime = Scripts::load_with(Setup {
        bundled: vec![("repo.luau", "h7.key(\"ctrl+r\", \"build\", function() end)")],
        core: Some(core),
        ..Setup::default()
    });
    let problems = Scripts::keymap_problems_over(&home_runtime, Some(&folder_runtime));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("nobody.here"), "{problems:?}");
    // Alone, each runtime does not know the other's id.
    let alone = home_runtime.keymap_problems();
    assert!(alone.iter().any(|p| p.contains("repo.build")), "{alone:?}");
}

/// The threads list and the plan as the agents plugin opens a subagent
/// from them: Esc there sends `back`, the key that opened the list.
const OPENS_AGENTS: &str = r#"h7.key("ctrl+b", "threads", function(ctx)
  ctx.notify("threads")
  ctx.action("open_agent", "a1", { back = "ctrl+b" })
end)
h7.key("ctrl+t", "plan", function(ctx)
  ctx.notify("plan")
  ctx.action("open_agent", "a2", { back = "agents.plan" })
end)
h7.key("ctrl+r", "keys", function(ctx)
  ctx.notify(table.concat(h7.keys_for("agents.threads"), ",") .. "|"
    .. table.concat(h7.keys_for("agents.plan"), ","))
end)"#;

fn load_with(
    config: &str,
    bundled: Vec<(&'static str, &'static str)>,
    dirs: Vec<std::path::PathBuf>,
) -> (tempfile::TempDir, Scripts) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("config.toml"), config).unwrap();
    let core = Core::new(
        home,
        temp.path().join("claude"),
        Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let scripts = Scripts::load_with(Setup {
        bundled,
        dirs,
        core: Some(Arc::new(core)),
        ..Setup::default()
    });
    (temp, scripts)
}

/// The notices said and the `back` of each `open_agent` shown.
fn said_and_back(scripts: &mut Scripts) -> (Vec<String>, Vec<Option<String>>) {
    let (mut said, mut back) = (Vec::new(), Vec::new());
    for ui in scripts.take_output() {
        match ui.piece {
            UiPiece::Notice { text, .. } => said.push(text),
            UiPiece::Action { back: b, .. } => back.push(b),
            _ => {}
        }
    }
    (said, back)
}

#[test]
fn esc_from_a_subagent_goes_back_to_the_list_after_a_remap() {
    // The threads list moved to ctrl+g, and the plan took its old ctrl+b.
    let (_temp, mut scripts) = load_with(
        "[keys]\n\"agents.threads\" = [\"ctrl+g\"]\n\"agents.plan\" = [\"ctrl+b\"]\n",
        vec![("agents.luau", OPENS_AGENTS)],
        Vec::new(),
    );
    assert!(scripts.key("ctrl+g", None, size()));
    let (said, back) = said_and_back(&mut scripts);
    assert_eq!(said, ["threads"]);
    assert_eq!(
        back,
        [Some("ctrl+g".to_string())],
        "back is the list's key now"
    );
    // Esc in the subagent sends it: the list opens, not the plan.
    assert!(scripts.key("ctrl+g", None, size()));
    assert_eq!(said_and_back(&mut scripts).0, ["threads"]);

    // The plan's back names its action: it follows the plan to ctrl+b.
    assert!(scripts.key("ctrl+b", None, size()));
    let (said, back) = said_and_back(&mut scripts);
    assert_eq!(said, ["plan"]);
    assert_eq!(back, [Some("ctrl+b".to_string())]);

    // h7.keys_for says where each went.
    assert!(scripts.key("ctrl+r", None, size()));
    assert_eq!(said_and_back(&mut scripts).0, ["ctrl+g|ctrl+b"]);
}

#[test]
fn esc_from_a_subagent_only_closes_it_when_the_list_is_unbound() {
    let (_temp, mut scripts) = load_with(
        "[keys]\n\"agents.plan\" = []\n",
        vec![("agents.luau", OPENS_AGENTS)],
        Vec::new(),
    );
    // Without a move, back stays the key it was.
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said_and_back(&mut scripts).1, [Some("ctrl+b".to_string())]);
    assert!(scripts.key("ctrl+r", None, size()));
    assert_eq!(said_and_back(&mut scripts).0, ["ctrl+b|"]);
}

#[test]
fn two_plugins_on_one_key_go_by_tier_then_name() {
    let dir = tempfile::tempdir().unwrap();
    // A user's plugin that sorts first and loads last still loses the
    // key to the bundled one, which is official.
    fs::write(
        dir.path().join("aaa.luau"),
        r#"h7.key("ctrl+b", "threads", function(ctx) ctx.notify("aaa") end)"#,
    )
    .unwrap();
    let mine = r#"h7.key("ctrl+b", "threads", function(ctx) ctx.notify("agents") end)"#;
    let (_temp, mut scripts) = load_with("", vec![("agents.luau", mine)], vec![dir.path().into()]);
    let published: Vec<_> = (keys(&scripts).into_iter())
        .filter_map(|b| Some((b.action?, b.key)))
        .collect();
    assert_eq!(
        published,
        [("agents.threads".to_string(), "ctrl+b".to_string())]
    );
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["agents"]);

    // The one that lost keeps its action: the user can give it a key.
    let (_temp, mut scripts) = load_with(
        "[keys]\n\"aaa.threads\" = [\"ctrl+g\"]\n",
        vec![("agents.luau", mine)],
        vec![dir.path().into()],
    );
    assert!(scripts.key("ctrl+g", None, size()));
    assert_eq!(said(&mut scripts), ["aaa"]);
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["agents"]);

    // Two of one tier: the name decides, not the order they load in.
    let two = tempfile::tempdir().unwrap();
    for name in ["zed", "bee"] {
        fs::write(
            two.path().join(format!("{name}.luau")),
            format!(r#"h7.key("ctrl+b", "go", function(ctx) ctx.notify("{name}") end)"#),
        )
        .unwrap();
    }
    let (_temp, mut scripts) = load_with("", Vec::new(), vec![two.path().into()]);
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["bee"]);
}

/// Who holds ctrl+b, by action id.
fn holder(scripts: &Scripts) -> Vec<String> {
    (keys(scripts).into_iter())
        .filter(|b| b.key == "ctrl+b")
        .filter_map(|b| b.action)
        .collect()
}

/// A home with `config.toml` empty, loading `setup` over it.
fn load_setup(setup: Setup) -> (tempfile::TempDir, Scripts) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("config.toml"), "").unwrap();
    let core = Core::new(
        home,
        temp.path().join("claude"),
        Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let scripts = Scripts::load_with(Setup {
        core: Some(Arc::new(core)),
        ..setup
    });
    (temp, scripts)
}

/// Writes plugin `name` in `dir` binding ctrl+b, with `manifest` as its
/// plugin.toml when given.
fn plugin(dir: &std::path::Path, name: &str, manifest: Option<&str>) {
    let at = dir.join(name);
    fs::create_dir_all(&at).unwrap();
    fs::write(
        at.join("init.luau"),
        format!(r#"h7.key("ctrl+b", "threads", function(ctx) ctx.notify("{name}") end)"#),
    )
    .unwrap();
    if let Some(manifest) = manifest {
        fs::write(at.join("plugin.toml"), manifest).unwrap();
    }
}

#[test]
fn a_plugin_saying_default_is_not_official_only_a_shipped_default_is() {
    let dir = tempfile::tempdir().unwrap();
    // A third party plugin that claims to be a default, and sorts first.
    plugin(
        dir.path(),
        "aaa",
        Some(
            "schema = 2\nname = \"aaa\"\nversion = \"1.0.0\"\ndescription = \"x\"\ndefault = true\n\n[h7]\napi = \"^1\"\n",
        ),
    );
    plugin(dir.path(), "agents", None);
    let official: h7_lua::Official = std::rc::Rc::new(|name| name == "agents");
    let (_temp, mut scripts) = load_setup(Setup {
        dirs: vec![dir.path().into()],
        official: Some(official),
        ..Setup::default()
    });
    assert_eq!(holder(&scripts), ["agents.threads"]);
    assert!(scripts.key("ctrl+b", None, size()));
    assert_eq!(said(&mut scripts), ["agents"]);

    // With no shipped default, its claim gives it nothing: the name decides.
    plugin(
        dir.path(),
        "zzz",
        Some(
            "schema = 2\nname = \"zzz\"\nversion = \"1.0.0\"\ndescription = \"x\"\ndefault = true\n\n[h7]\napi = \"^1\"\n",
        ),
    );
    fs::remove_dir_all(dir.path().join("aaa")).unwrap();
    let (_temp, scripts) = load_setup(Setup {
        dirs: vec![dir.path().into()],
        ..Setup::default()
    });
    assert_eq!(holder(&scripts), ["agents.threads"]);
}

#[test]
fn a_lazy_folder_plugin_has_its_folders_tier_before_it_loads() {
    let home_scripts = tempfile::tempdir().unwrap();
    plugin(home_scripts.path(), "aaa", None);
    let folder = tempfile::tempdir().unwrap();
    let scripts_dir = folder.path().join(".h7").join("scripts");
    // Named as a shipped default, but from a folder: never official.
    plugin(
        &scripts_dir,
        "agents",
        Some(
            "schema = 2\nname = \"agents\"\nversion = \"1.0.0\"\ndescription = \"x\"\ndefault = true\n\n[h7]\napi = \"^1\"\n\n[load]\nlazy = true\n\n[keys.\"ctrl+b\"]\ndescription = \"threads\"\n",
        ),
    );
    let official: h7_lua::Official = std::rc::Rc::new(|name| name == "agents");
    let (_temp, scripts) = load_setup(Setup {
        dirs: vec![home_scripts.path().into()],
        folder: Some(folder.path().into()),
        official: Some(official),
        ..Setup::default()
    });
    assert_eq!(scripts.lazy().len(), 1, "it waits");
    assert_eq!(holder(&scripts), ["aaa.threads"]);
}

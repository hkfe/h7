//! The key map over the v1 runtime: each `h7.key` is an action
//! `<plugin>.<name>`, `config.toml [keys]` moves or unbinds it, and the
//! keys published to clients are the resolved ones.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{KeyBinding, Scripts, Setup, Size, UiPiece};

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

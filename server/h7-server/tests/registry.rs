//! Every plugin in `plugin-registry/` loads, the defaults among them,
//! every Luau file in it loads, and its commands run without an error; and
//! the server seeds exactly the `default = true` ones, as the index has
//! them. (`scripts/registry.py check` checks the index, names and
//! dependencies.)

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use h7_lua::{Level, Scripts, Setup, UiPiece};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn errors(scripts: &mut Scripts) -> Vec<String> {
    scripts
        .take_output()
        .into_iter()
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice {
                text,
                level: Level::Error,
            } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn every_registry_plugin_loads() {
    let temp = tempfile::tempdir().unwrap();
    let scripts_dir = temp.path().join("scripts");
    // Every registry plugin (the defaults too), and a probe that requires each of their
    // modules, so files that `init.luau` does not load are checked too.
    let mut plugins = Vec::new();
    let mut probe = String::new();
    for entry in fs::read_dir(repo().join("plugin-registry")).unwrap() {
        let dir = entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        copy_dir(&dir, &scripts_dir.join(&name));
        for file in fs::read_dir(&dir).unwrap() {
            let file = file.unwrap().path();
            let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
            if file.extension().is_some_and(|e| e == "luau") && stem != "init" {
                probe.push_str(&format!("h7.require(\"{name}/{stem}\")\n"));
            }
        }
        plugins.push(name);
    }
    assert!(!plugins.is_empty(), "plugin-registry/ has no plugins");
    fs::write(scripts_dir.join("zz_probe.luau"), probe).unwrap();

    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![scripts_dir.clone()],
        ..Setup::default()
    });
    assert_eq!(errors(&mut scripts), Vec::<String>::new());

    // Every command a registry plugin adds runs without an error.
    let commands: Vec<_> = scripts
        .commands()
        .into_iter()
        .filter(|c| {
            plugins
                .iter()
                .any(|p| c.script.starts_with(&format!("{p}/")))
        })
        .collect();
    for command in &commands {
        assert!(scripts.run_command(&command.name, "", None));
        assert_eq!(
            errors(&mut scripts),
            Vec::<String>::new(),
            "/{}",
            command.name
        );
    }

    // The example: /celebrate shows its popup, built on sparkle and motion.
    scripts.run_command("celebrate", "a release", None);
    let shown = scripts.take_output();
    assert!(
        shown
            .iter()
            .any(|ui| matches!(&ui.piece, UiPiece::Popup { key, .. } if key == "celebrate")),
        "{shown:?}"
    );
}

/// The registry plugins whose `plugin.toml` says `default = true`.
fn defaults_in_registry() -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(repo().join("plugin-registry")).unwrap() {
        let dir = entry.unwrap().path();
        let Ok(manifest) = fs::read_to_string(dir.join("plugin.toml")) else {
            continue;
        };
        // The top-level key: a setting's `default = true` is not it.
        let table: toml::Table = toml::from_str(&manifest).unwrap();
        if table.get("default").and_then(|v| v.as_bool()) == Some(true) {
            names.push(dir.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    names.sort();
    names
}

#[test]
fn the_server_seeds_exactly_the_registry_defaults_as_the_index_has_them() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("seed")
        .env("H7_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let lock: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("scripts/lock.json")).unwrap()).unwrap();
    let index: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo().join("plugin-registry/index.json")).unwrap(),
    )
    .unwrap();
    let seeded: Vec<String> = lock["plugins"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let defaults = defaults_in_registry();
    assert!(!defaults.is_empty());
    assert_eq!(
        seeded, defaults,
        "seeded vs default = true in plugin-registry/"
    );
    let v2: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo().join("plugin-registry/index.v2.json")).unwrap(),
    )
    .unwrap();
    for name in &defaults {
        let seeded = &lock["plugins"][name];
        // A schema-1 plugin is in index.json too, as it is in the tree.
        let entry = &index["plugins"][name];
        if !entry.is_null() {
            assert_eq!(entry["default"], true, "{name} in index.json");
            assert_eq!(seeded["hash"], entry["hash"], "{name}");
            assert_eq!(seeded["version"], entry["version"], "{name}");
        }
        // Every one is in index.v2.json: its latest version's build of the
        // tree as it is (commit null) is what H7 seeded.
        let plugin = &v2["plugins"][name];
        assert_eq!(plugin["default"], true, "{name} in index.v2.json");
        assert_eq!(seeded["version"], plugin["latest"], "{name}");
        let version = plugin["latest"].as_str().unwrap();
        let builds = plugin["versions"][version]["builds"].as_array().unwrap();
        let tree = (builds.iter())
            .find(|b| b["commit"].is_null())
            .or(builds.last())
            .unwrap();
        assert_eq!(seeded["hash"], tree["hash"], "{name} in index.v2.json");
    }
}

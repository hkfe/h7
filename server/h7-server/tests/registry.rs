//! Every v1 plugin in `plugins/` loads, the defaults among them, every Luau
//! file in it loads, and its commands run without an error (a v2 plugin's
//! own specs check it); and the server seeds exactly the ones
//! `plugins/registry.toml` marks `default = true`, as their folders have
//! them. (`scripts/registry.py check` checks names
//! and dependencies; `devtools/registry/build_index.py check` checks
//! registry.toml.)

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
    for entry in fs::read_dir(repo().join("plugins")).unwrap() {
        let dir = entry.unwrap().path();
        // A ported (schema 3) plugin runs in the v2 harness instead:
        // CI's plugin specs step runs `h7-server plugin-test` on it.
        if !dir.is_dir() || h7_lua::harness::is_v2(&dir) {
            continue;
        }
        // A plugin ported to v2 (plan M8) runs in the v2 harness, with its
        // own specs (the luau job), not in this v1 runtime.
        if h7_lua::harness::is_v2(&dir) {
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
    assert!(!plugins.is_empty(), "plugins/ has no plugins");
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

/// The plugins `plugins/registry.toml` marks `default = true`.
fn defaults_in_registry() -> Vec<String> {
    let text = fs::read_to_string(repo().join("plugins/registry.toml")).unwrap();
    let table: toml::Table = toml::from_str(&text).unwrap();
    let mut names: Vec<String> = table["plugins"]
        .as_table()
        .unwrap()
        .iter()
        .filter(|(_, entry)| entry.get("default").and_then(|v| v.as_bool()) == Some(true))
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names
}

#[test]
fn the_server_seeds_exactly_the_registry_defaults_as_their_folders_have_them() {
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
        "seeded vs default = true in plugins/registry.toml"
    );
    for name in &defaults {
        let dir = repo().join("plugins").join(name);
        let manifest: toml::Table =
            toml::from_str(&fs::read_to_string(dir.join("plugin.toml")).unwrap()).unwrap();
        assert_eq!(
            lock["plugins"][name]["version"].as_str(),
            manifest["version"].as_str(),
            "{name}"
        );
        // The seeded copy is the folder, file for file.
        let home_dir = home.join("scripts").join(name);
        for file in fs::read_dir(&dir).unwrap() {
            let file = file.unwrap();
            if file.file_type().unwrap().is_file() {
                assert_eq!(
                    fs::read(file.path()).unwrap(),
                    fs::read(home_dir.join(file.file_name())).unwrap(),
                    "{name}/{}",
                    file.file_name().to_string_lossy()
                );
            }
        }
    }
}

/// A Python with `tomllib` (3.11+), which `build_index.py` needs. On
/// Windows `python3` can be the Store's stand-in, which opens a window.
fn python() -> Option<&'static str> {
    let names: &[&str] = if cfg!(windows) {
        &["python"]
    } else {
        &["python3", "python"]
    };
    names.iter().copied().find(|name| {
        std::process::Command::new(name)
            .args(["-c", "import tomllib"])
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

/// The index 0.5 installs from (`build_index.py build`) lists each default
/// with the hash the server seeds it with, so an installed default and a
/// seeded one are the same plugin.
#[test]
fn the_built_index_has_the_seeded_hash_of_every_default() {
    let Some(python) = python() else {
        // CI has Python, so a skip there would hide a lost runner tool.
        assert!(
            std::env::var_os("CI").is_none(),
            "no Python 3.11 on CI; this test needs it"
        );
        eprintln!("skipped: no Python 3.11 here");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    let index_path = temp.path().join("index.json");
    let out = std::process::Command::new(python)
        .arg(repo().join("devtools/registry/build_index.py"))
        .args(["build", "--out"])
        .arg(&index_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let index: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&index_path).unwrap()).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("seed")
        .env("H7_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let lock: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("scripts/lock.json")).unwrap()).unwrap();
    let defaults = defaults_in_registry();
    assert!(!defaults.is_empty());
    for name in &defaults {
        let seeded = lock["plugins"][name]["hash"].as_str();
        assert!(seeded.is_some(), "{name}: no hash in lock.json");
        let plugin = &index["plugins"][name];
        let latest = plugin["latest"].as_str().unwrap_or_default();
        assert_eq!(
            seeded,
            plugin["versions"][latest]["hash"].as_str(),
            "{name}: seeded vs built index"
        );
    }
}

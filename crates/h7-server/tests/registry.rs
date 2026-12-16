//! Every plugin in `registry/` loads next to the default plugins, every
//! Luau file in it loads, and its commands run without an error.
//! (`scripts/registry.py check` checks the index, names and dependencies.)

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
fn every_registry_plugin_loads_with_the_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let scripts_dir = temp.path().join("scripts");
    // The defaults, as the seed installs them.
    let defaults = repo().join("crates/h7-server/src/plugins");
    for entry in fs::read_dir(&defaults).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        fs::create_dir_all(scripts_dir.join(&name)).unwrap();
        fs::copy(&path, scripts_dir.join(&name).join("init.luau")).unwrap();
    }
    // Every registry plugin, and a probe that requires each of their
    // modules, so files that `init.luau` does not load are checked too.
    let mut plugins = Vec::new();
    let mut probe = String::new();
    for entry in fs::read_dir(repo().join("registry")).unwrap() {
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
    assert!(!plugins.is_empty(), "registry/ has no plugins");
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

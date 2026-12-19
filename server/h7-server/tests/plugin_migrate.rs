//! `h7-server plugin-migrate` (`h7 plugin migrate`) on every v1 plugin of
//! the registry: the result has the v2 layout, its Luau parses, its
//! manifest is schema 3, two runs write the same bytes, and the number of
//! TODOs left per plugin is the one in `plugin_migrate_todos.txt`.
//!
//! When the codemod changes on purpose, rewrite that file with
//! `H7_UPDATE_MIGRATE_TODOS=1` and review the diff.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The 24 v1 plugins: the 20 kept defaults, sparkle, and the three cut ones.
const V1: [&str; 24] = [
    "agents",
    "approvals",
    "autotitle",
    "celebrate",
    "chats",
    "discord",
    "dispatch",
    "fork",
    "git",
    "groups",
    "manager",
    "models",
    "motion",
    "notifications",
    "saver",
    "search",
    "sparkle",
    "status",
    "themes",
    "thinking",
    "timeline",
    "usage",
    "working",
    "worktrees",
];

const TODOS: &str = "tests/plugin_migrate_todos.txt";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn migrate(cwd: &Path, args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("plugin-migrate")
        .args(args)
        .current_dir(cwd)
        .env("H7_HOME", cwd.join("home"))
        .output()
        .unwrap()
}

/// Every file under `dir`, relative, with its bytes.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// Parses Luau on a big stack, as the codemod does.
fn parses(src: String) -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let result = full_moon::parse_fallible(&src, full_moon::LuaVersion::luau());
            match result.errors().first() {
                Some(e) => Err(e.to_string()),
                None => Ok(()),
            }
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn every_v1_plugin_migrates_to_code_that_parses_with_stable_todo_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let mut counts = BTreeMap::new();
    for name in V1 {
        let source = root().join("plugin-registry").join(name);
        assert!(
            source.join("init.luau").is_file(),
            "the v1 source of {name} is gone: keep a copy for this test"
        );
        let before = files(&source);
        let first = tmp.path().join("a").join(name);
        let second = tmp.path().join("b").join(name);
        for out in [&first, &second] {
            let done = migrate(tmp.path(), &[Path::new("--out"), out, &source]);
            assert!(
                done.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&done.stderr)
            );
        }
        assert_eq!(
            files(&source),
            before,
            "{name}: --out left the v1 folder alone"
        );
        let out = files(&first);
        assert_eq!(out, files(&second), "{name}: two runs wrote the same");

        assert!(
            !out.contains_key("init.luau"),
            "{name}: the root init.luau moved"
        );
        for file in [
            "src/init.luau",
            "plugin.toml",
            "README.md",
            "CHANGELOG.md",
            "tests/basic.spec.luau",
        ] {
            assert!(out.contains_key(file), "{name}: {file}");
        }
        let manifest: toml::Table = String::from_utf8_lossy(&out["plugin.toml"])
            .parse()
            .unwrap();
        assert_eq!(manifest["schema"].as_integer(), Some(3), "{name}");
        assert_eq!(manifest["name"].as_str(), Some(name));
        let mut todos = 0;
        for (file, bytes) in &out {
            let text = String::from_utf8(bytes.clone()).unwrap();
            todos += text.matches("TODO(migrate):").count();
            if file.ends_with(".luau") {
                assert!(text.starts_with("--!strict\n"), "{name}/{file}");
                if let Err(e) = parses(text) {
                    panic!("{name}/{file} does not parse: {e}");
                }
            }
        }
        counts.insert(name, todos);
    }

    let table: String = counts.iter().map(|(n, c)| format!("{n} {c}\n")).collect();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(TODOS);
    if std::env::var_os("H7_UPDATE_MIGRATE_TODOS").is_some() {
        fs::write(&path, &table).unwrap();
    }
    let expected = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
    assert_eq!(table, expected, "TODO counts changed: see {TODOS}");
}

#[test]
fn in_place_moves_the_root_layout_and_prints_the_todos() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("demo");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        "name = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"me\"\n",
    )
    .unwrap();
    fs::write(dir.join("init.luau"), "local x = \"#123456\"\n").unwrap();

    let done = migrate(&dir, &[]);
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let stdout = String::from_utf8_lossy(&done.stdout);
    assert!(
        stdout.contains("src/init.luau:2: raw colour \"#123456\": use a Theme token"),
        "{stdout}"
    );
    assert!(
        stdout.contains("TODO(migrate) to finish by hand"),
        "{stdout}"
    );
    assert!(!dir.join("init.luau").exists());
    assert!(dir.join("src/init.luau").is_file());
    assert!(
        fs::read_to_string(dir.join("plugin.toml"))
            .unwrap()
            .starts_with("schema = 3\n")
    );

    // A v2 plugin is not migrated again.
    let again = migrate(&dir, &[]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already a v2 plugin"));
}

#[test]
fn code_that_does_not_parse_is_refused_and_nothing_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bad");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        "name = \"bad\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"me\"\n",
    )
    .unwrap();
    fs::write(dir.join("init.luau"), "local x = \n").unwrap();
    let done = migrate(&dir, &[]);
    assert!(!done.status.success());
    assert!(String::from_utf8_lossy(&done.stderr).contains("init.luau"));
    assert!(dir.join("init.luau").is_file());
    assert!(!dir.join("src").exists());
}

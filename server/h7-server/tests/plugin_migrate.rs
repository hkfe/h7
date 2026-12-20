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

/// A v1 plugin folder `name` under `root` with an init.luau.
fn v1_plugin(root: &Path, name: &str, init: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!("name = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\nauthor = \"me\"\n"),
    )
    .unwrap();
    fs::write(dir.join(init), "local x = 1\n").unwrap();
    dir
}

#[test]
fn out_keeps_nested_luau_files_and_existing_tests() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = v1_plugin(tmp.path(), "demo", "init.luau");
    fs::create_dir_all(dir.join("tests")).unwrap();
    fs::write(dir.join("tests/a.spec.luau"), "-- spec\n").unwrap();
    fs::create_dir_all(dir.join("lib")).unwrap();
    fs::write(dir.join("lib/plugin.toml"), "x = 1\n").unwrap();
    let out = tmp.path().join("out");
    let done = migrate(tmp.path(), &[Path::new("--out"), &out, &dir]);
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let files = files(&out);
    assert!(files.contains_key("tests/a.spec.luau"), "{files:?}");
    assert!(files.contains_key("lib/plugin.toml"));
    assert!(!files.contains_key("tests/basic.spec.luau"));
    assert!(files.contains_key("src/init.luau"));
}

#[test]
fn out_inside_the_plugin_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = v1_plugin(tmp.path(), "demo", "init.luau");
    let done = migrate(tmp.path(), &[Path::new("--out"), &dir.join("v2"), &dir]);
    assert!(!done.status.success());
    assert!(String::from_utf8_lossy(&done.stderr).contains("is inside"));
    assert!(!dir.join("v2").exists());
}

#[test]
#[allow(clippy::permissions_set_readonly_false)]
fn a_failed_in_place_migration_puts_everything_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = v1_plugin(tmp.path(), "demo", "init.luau");
    let before = files(&dir);
    // plugin.toml is written last; read-only, it fails.
    let manifest = dir.join("plugin.toml");
    let mut perms = fs::metadata(&manifest).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&manifest, perms.clone()).unwrap();
    if fs::OpenOptions::new().append(true).open(&manifest).is_ok() {
        // Root writes read-only files: nothing to show here.
        return;
    }
    let done = migrate(&dir, &[]);
    assert!(!done.status.success());
    perms.set_readonly(false);
    fs::set_permissions(&manifest, perms).unwrap();
    assert_eq!(files(&dir), before, "the folder is as it was");

    let again = migrate(&dir, &[]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
}

#[test]
fn docs_that_are_not_utf8_are_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = v1_plugin(tmp.path(), "demo", "init.luau");
    let bytes = [0xff, 0xfe, b'x'];
    fs::write(dir.join("README.md"), bytes).unwrap();
    fs::write(dir.join("CHANGELOG.md"), bytes).unwrap();
    let done = migrate(&dir, &[]);
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert_eq!(fs::read(dir.join("README.md")).unwrap(), bytes);
    assert_eq!(fs::read(dir.join("CHANGELOG.md")).unwrap(), bytes);
    assert!(String::from_utf8_lossy(&done.stdout).contains("CHANGELOG.md:1: cannot read it"));
}

#[test]
fn an_upper_case_extension_is_migrated() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = v1_plugin(tmp.path(), "demo", "init.LUAU");
    let done = migrate(&dir, &[]);
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(dir.join("src/init.luau").is_file());
    assert!(!dir.join("init.LUAU").exists());
}

/// The migrated text of a registry plugin's files, by relative path.
fn migrated(tmp: &Path, name: &str) -> BTreeMap<String, String> {
    let out = tmp.join(name);
    let source = root().join("plugin-registry").join(name);
    let done = migrate(tmp, &[Path::new("--out"), &out, &source]);
    assert!(
        done.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    files(&out)
        .into_iter()
        .map(|(k, v)| (k, String::from_utf8(v).unwrap()))
        .collect()
}

#[test]
fn registry_plugins_keep_their_meaning() {
    let tmp = tempfile::tempdir().unwrap();

    // An optional list setting is never nil in v2.
    let working = migrated(tmp.path(), "working");
    assert!(
        working["src/init.luau"].contains("\"words\" is optional: v1 read nil"),
        "working"
    );

    // An aliased store still declares Storage and the default store.
    let usage = migrated(tmp.path(), "usage");
    assert!(usage["src/turns.luau"].contains("local store = defaultStore"));
    assert!(usage["src/turns.luau"].contains("local Storage = h7:GetService(\"Storage\")"));
    assert!(usage["plugin.toml"].contains("[storage.stores.default]"));
    assert!(usage["plugin.toml"].contains("storage = \"^2.0\""));
    // Window numbers stay numbers.
    assert!(
        !usage["src/init.luau"].contains("inv.Window or 0"),
        "usage: ctx.window is a number"
    );

    // A popup skeleton needs the UI service.
    let celebrate = migrated(tmp.path(), "celebrate");
    assert!(
        celebrate["plugin.toml"].contains("ui = \"^2.0\""),
        "celebrate"
    );

    // Timer and Session methods on locals get a TODO.
    let search = migrated(tmp.path(), "search");
    assert!(search["src/init.luau"].contains(":cancel is gone: a v2 Timer has :Remove()"));
    let models = migrated(tmp.path(), "models");
    assert!(models["src/init.luau"].contains(":set_model is gone: v2 has :SetModel(model)"));
    assert!(models["src/init.luau"].contains(":status is gone: v2 has live fields"));
}

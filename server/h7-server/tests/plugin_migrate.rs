//! `h7-server plugin-migrate` (`h7 plugin migrate`) on every v1 plugin of
//! the registry (a frozen copy in `tests/fixtures/migrate-v1`): the result
//! has the v2 layout, its Luau compiles, its manifest is schema 3, two
//! runs write the same bytes, and the number of TODOs left per plugin is
//! the one in `plugin_migrate_todos.txt`.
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

/// The v1 source of a registry plugin, as it was before the port.
fn v1_source(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/migrate-v1")
        .join(name)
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

/// What schema 3 (h7-manifest's parse/v3.rs) refuses in a migrated
/// manifest, for the parts the codemod writes or carries over. `text` is
/// the manifest as written: a bare `fs` (refused by v3.rs) must have a
/// TODO above it.
fn schema_3_problems(m: &toml::Table, text: &str) -> Vec<String> {
    const TOP: &[&str] = &[
        "schema",
        "name",
        "version",
        "description",
        "authors",
        "license",
        "repository",
        "keywords",
        "categories",
        "changelog",
        "default",
        "h7",
        "dependencies",
        "conflicts",
        "services",
        "load",
        "commands",
        "keys",
        "tools",
        "settings",
        "errors",
        "exports",
        "storage",
    ];
    let mut out = Vec::new();
    for k in m.keys() {
        if !TOP.contains(&k.as_str()) && !k.starts_with("x-") {
            out.push(format!("unknown key {k}"));
        }
    }
    // Required (h7-manifest's parse/v2.rs header): authors is not.
    for k in ["name", "version", "description"] {
        if m.get(k).and_then(toml::Value::as_str).is_none() {
            out.push(format!("no {k}"));
        }
    }
    for kind in ["commands", "keys"] {
        let all = m.get(kind).and_then(toml::Value::as_table);
        for (name, decl) in all.into_iter().flatten() {
            if decl
                .get("description")
                .and_then(toml::Value::as_str)
                .is_none()
            {
                out.push(format!("[{kind}.{name}] has no description"));
            }
        }
    }
    let table = |k: &str| m.get(k).and_then(toml::Value::as_table);
    if table("h7").is_some_and(|t| t.contains_key("api")) {
        out.push("[h7] api".into());
    }
    if let Some(load) = table("load") {
        for k in ["lazy", "events", "files"] {
            if load.contains_key(k) {
                out.push(format!("[load] {k}"));
            }
        }
        let on = load.get("on").and_then(toml::Value::as_array);
        for t in on.into_iter().flatten().filter_map(toml::Value::as_str) {
            if let Some(f) = t.strip_prefix("file:")
                && (f.contains(['/', '\\']) || f.contains("**"))
            {
                out.push(format!("trigger {t}"));
            }
        }
    }
    if let Some(storage) = table("storage") {
        for k in storage
            .keys()
            .filter(|k| !matches!(k.as_str(), "quota" | "stores"))
        {
            out.push(format!("[storage] {k}"));
        }
        let stores = storage.get("stores").and_then(toml::Value::as_table);
        for (name, s) in stores.into_iter().flatten() {
            for k in ["scope", "version", "schema"] {
                if s.get(k).is_none() {
                    out.push(format!("store {name} has no {k}"));
                }
            }
        }
    }
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "fs = \"^2.0\""
            && !(i > 0 && lines[i - 1].starts_with("# TODO(migrate): fs:"))
        {
            out.push("a bare fs with no TODO".into());
        }
    }
    let services = table("services");
    for (name, decl) in services.into_iter().flatten() {
        let has = |k: &str| decl.get(k).is_some();
        if name == "fs" && decl.is_table() && !has("read") && !has("write") {
            out.push("fs with neither read nor write".into());
        }
        if name == "approvals"
            && !table("load")
                .is_some_and(|l| l.get("eager").and_then(toml::Value::as_bool) == Some(true))
        {
            out.push("approvals.narrow without eager = true".into());
        }
    }
    if let Some(exports) = table("exports")
        && exports.keys().any(|k| k != "version")
    {
        out.push("[exports] keys other than version".into());
    }
    out
}

/// Parses Luau on a big stack, as the codemod does, then compiles it with
/// the Luau compiler (which also refuses what parses but cannot run, such
/// as `...` outside a vararg function).
fn compiles(src: String) -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let result = full_moon::parse_fallible(&src, full_moon::LuaVersion::luau());
            if let Some(e) = result.errors().first() {
                return Err(e.to_string());
            }
            let lua = mlua::Lua::new();
            lua.load(&src)
                .into_function()
                .map(drop)
                .map_err(|e| e.to_string())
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
        let source = v1_source(name);
        assert!(source.join("init.luau").is_file(), "{name}");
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
        let text = String::from_utf8_lossy(&out["plugin.toml"]);
        let problems = schema_3_problems(&manifest, &text);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        let mut todos = 0;
        for (file, bytes) in &out {
            let text = String::from_utf8(bytes.clone()).unwrap();
            todos += text.matches("TODO(migrate):").count();
            if file.ends_with(".luau") {
                assert!(text.starts_with("--!strict\n"), "{name}/{file}");
                if let Err(e) = compiles(text) {
                    panic!("{name}/{file} does not compile: {e}");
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

/// `h7-server plugin-test` (`h7 plugin test`) on the plugin in `dir`.
fn plugin_test(dir: &Path, home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("plugin-test")
        .arg(dir)
        .current_dir(home)
        .env("H7_HOME", home)
        .output()
        .unwrap()
}

#[test]
fn the_stub_spec_starts_the_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let good = v1_plugin(tmp.path(), "good", "init.luau");
    let bad = v1_plugin(tmp.path(), "bad", "init.luau");
    // Code that fails at load, as a v1 call left in it does.
    fs::write(bad.join("init.luau"), "error(\"broken at load\")\n").unwrap();
    for dir in [&good, &bad] {
        let done = migrate(dir, &[]);
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let stub = fs::read_to_string(dir.join("tests/basic.spec.luau")).unwrap();
        assert!(
            stub.contains("H7Test.new()") && stub.contains("h:Start()"),
            "{stub}"
        );
    }
    let passed = plugin_test(&good, &home);
    assert!(passed.status.success(), "{passed:?}");
    let failed = plugin_test(&bad, &home);
    assert!(!failed.status.success(), "{failed:?}");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&failed.stdout),
        String::from_utf8_lossy(&failed.stderr)
    );
    assert!(text.contains("broken at load"), "{text}");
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
    fs::write(dir.join("CHANGELOG.md"), "# demo\n").unwrap();
    // A file named tests: the spec stub cannot be written.
    fs::write(dir.join("tests"), "x").unwrap();
    let before = files(&dir);
    let done = migrate(&dir, &[]);
    assert!(!done.status.success());
    assert_eq!(files(&dir), before, "the folder is as it was");
    assert!(!dir.join("src").exists());
    fs::remove_file(dir.join("tests")).unwrap();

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
    let source = v1_source(name);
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
    // Settings keep the v1 file order: it is the order of the settings form.
    let manifest = &working["plugin.toml"];
    let at = |s: &str| {
        manifest
            .find(s)
            .unwrap_or_else(|| panic!("{s}: {manifest}"))
    };
    assert!(
        at("[settings.words]") < at("[settings.extra_words]"),
        "{manifest}"
    );
    assert!(
        at("[settings.extra_words]") < at("[settings.every_s]"),
        "{manifest}"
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

    // The idle key keeps its delay.
    let saver = migrated(tmp.path(), "saver");
    assert!(
        saver["src/init.luau"].contains("Input:Idle({ AfterMs = 300000, Run = function(inv)"),
        "saver"
    );
    assert!(!saver["src/init.luau"].contains("Input:Map"), "saver");

    // Palettes and motion need Theme's define scope.
    for name in ["themes", "motion"] {
        let out = migrated(tmp.path(), name);
        assert!(
            out["plugin.toml"].contains("theme = { version = \"^2.0\", scopes = [\"define\"] }"),
            "{name}: {}",
            out["plugin.toml"]
        );
    }

    // Calls into another plugin return Futures in v2.
    let agents = migrated(tmp.path(), "agents");
    assert!(agents["src/init.luau"].contains("motion's exported functions run in its VM"));

    // Header permissions are carried over: no false TODO.
    let worktrees = migrated(tmp.path(), "worktrees");
    assert!(!worktrees["plugin.toml"].contains("not carried over"));

    // What init.luau returned is the plugin's exports.
    let again = tempfile::tempdir().unwrap();
    let motion = migrated(again.path(), "motion");
    assert!(
        motion["plugin.toml"].contains("\n[exports]\n"),
        "{}",
        motion["plugin.toml"]
    );
    assert!(motion["src/init.luau"].contains("Plugins:Export(value)"));

    // Each signal passes its own values: ToolFinished the call, then the
    // result; Closed the session only.
    let timeline = migrated(tmp.path(), "timeline");
    assert!(
        timeline["src/init.luau"]
            .contains("Sessions.ToolFinished:Connect(function(session, call, event)"),
        "timeline"
    );
    assert!(
        timeline["src/init.luau"].contains("`event` is now the ToolResult"),
        "timeline"
    );

    // Join and Parent alone still declare fs, with a TODO for schema 3.
    let fs_only = tmp.path().join("fs-only");
    fs::create_dir_all(&fs_only).unwrap();
    fs::write(
        fs_only.join("plugin.toml"),
        "name = \"fs-only\"\nversion = \"0.1.0\"\ndescription = \"d\"\n",
    )
    .unwrap();
    fs::write(
        fs_only.join("init.luau"),
        "print(h7.fs.join(\"a\", \"b\"))\n",
    )
    .unwrap();
    assert!(migrate(&fs_only, &[]).status.success());
    let text = fs::read_to_string(fs_only.join("plugin.toml")).unwrap();
    assert!(
        schema_3_problems(&text.parse().unwrap(), &text).is_empty(),
        "{text}"
    );
    assert!(text.contains("# TODO(migrate): fs:"), "{text}");

    // The approvals hook is a narrower, with its service and scope.
    let approvals = migrated(tmp.path(), "approvals");
    assert!(approvals["src/init.luau"].contains("Approvals:Narrow(decide)"));
    assert!(
        approvals["plugin.toml"]
            .contains("approvals = { version = \"^2.0\", scopes = [\"narrow\"] }"),
        "{}",
        approvals["plugin.toml"]
    );
    assert!(
        approvals["plugin.toml"].contains("\neager = true\n"),
        "{}",
        approvals["plugin.toml"]
    );
}

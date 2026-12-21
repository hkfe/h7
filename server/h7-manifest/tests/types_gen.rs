//! Per-plugin type generation (spec 8.1, 8.2, 12.2): the generated files of
//! the three samples and of a provider/consumer pair in
//! `tests/fixtures/types/`, compared with each case's `expected/` folder.
//! After a deliberate change, run with `H7_UPDATE_TYPES=1` and review the
//! diff.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_manifest::types_gen::{self, TypesInput};

fn cases() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("types")
}

/// A dependency's folder, as a sibling case.
fn sibling(name: &str) -> Option<PathBuf> {
    Some(cases().join(name)).filter(|p| p.is_dir())
}

fn expected_files(dir: &Path) -> BTreeMap<String, String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return BTreeMap::new();
    };
    entries
        .map(|e| e.unwrap().path())
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
            (p.file_name().unwrap().to_string_lossy().into_owned(), text)
        })
        .collect()
}

#[test]
fn samples_types_snapshot() {
    let update = std::env::var_os("H7_UPDATE_TYPES").is_some();
    let mut failures = Vec::new();
    for case in ["agents-cards", "autotitle", "git", "groups", "group-tabs"] {
        let dir = cases().join(case);
        let text = std::fs::read_to_string(dir.join("plugin.toml")).unwrap();
        let input = TypesInput::from_toml(&text, "plugin.toml").unwrap();
        assert_eq!(input.name, case);
        let (files, _) = types_gen::generate_with(&input, &sibling);
        let got: BTreeMap<String, String> = files
            .iter()
            .map(|f| (f.name.to_string(), f.text.clone()))
            .collect();
        let expected_dir = dir.join("expected");
        if update {
            let _ = std::fs::remove_dir_all(&expected_dir);
            if !got.is_empty() {
                std::fs::create_dir_all(&expected_dir).unwrap();
            }
            for (name, text) in &got {
                std::fs::write(expected_dir.join(name), text).unwrap();
            }
            continue;
        }
        let want = expected_files(&expected_dir);
        if got != want {
            failures.push(format!(
                "{case}: generated {:?}, expected {:?}\n{got:#?}",
                got.keys().collect::<Vec<_>>(),
                want.keys().collect::<Vec<_>>()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "run with H7_UPDATE_TYPES=1 and review the diff:\n{}",
        failures.join("\n")
    );
}

#[test]
fn a_dependency_without_exports_is_a_warning_not_a_type() {
    let text = std::fs::read_to_string(cases().join("group-tabs").join("plugin.toml")).unwrap();
    let input = TypesInput::from_toml(&text, "plugin.toml").unwrap();
    let (files, problems) = types_gen::generate_with(&input, &sibling);
    let deps = files.iter().find(|f| f.name == "deps.d.luau").unwrap();
    assert!(deps.text.contains("export type Exports_groups = {"));
    assert!(!deps.text.contains("Exports_agents_cards"));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].code.as_str(), "h7/exports_types");
    assert_eq!(problems[0].level, h7_manifest::Level::Warn);
    assert!(problems[0].message.contains("agents-cards"), "{problems:?}");
}

#[test]
fn exports_rename_types_but_not_names_strings_or_qualified_types() {
    let src = r#"--!strict
export type Item = { Item: string, Kind: "Item", Other: Mod.Item }
export type Exports = { Get: (Item: Item) -> Item?, Make: <Item>(x: Item) -> () }
"#;
    let text = types_gen::exports_types("my-dep", src).unwrap();
    assert!(!text.contains("--!strict"), "{text}");
    assert!(
        text.contains(
            "export type Exports_my_dep_Item = { Item: string, Kind: \"Item\", Other: Mod.Item }"
        ),
        "{text}"
    );
    assert!(
        text.contains("export type Exports_my_dep = { Get: (Item: Exports_my_dep_Item) -> Exports_my_dep_Item?"),
        "{text}"
    );
}

#[test]
fn exports_with_code_or_without_exports_are_refused() {
    let code = "export type Exports = { A: number }\nlocal x = 1\n";
    let err = types_gen::exports_types("dep", code).unwrap_err();
    assert!(err.contains("only types"), "{err}");

    let value = "export type Exports = { A: typeof(x) }\n";
    let err = types_gen::exports_types("dep", value).unwrap_err();
    assert!(err.contains("typeof"), "{err}");

    let none = "export type Api = { A: number }\n";
    let err = types_gen::exports_types("dep", none).unwrap_err();
    assert!(err.contains("export type Exports"), "{err}");

    let crlf = "export type Exports = {\r\n\tA: number,\r\n}\r\n";
    assert_eq!(
        types_gen::exports_types("dep", crlf).unwrap(),
        "export type Exports_dep = {\n\tA: number,\n}\n"
    );

    // Comments and strings may hold anything.
    let fine = "-- local x = 1\n--[[ return typeof(y) ]]\nexport type Exports = { A: \"local\" }\n";
    assert!(types_gen::exports_types("dep", fine).is_ok());
}

#[test]
fn write_replaces_the_plugins_generated_files() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("types").join("plugins").join("git");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("stores.d.luau"), "-- stale").unwrap();
    std::fs::write(dir.join("notes.txt"), "kept").unwrap();

    let text = std::fs::read_to_string(cases().join("git").join("plugin.toml")).unwrap();
    let input = TypesInput::from_toml(&text, "plugin.toml").unwrap();
    let (files, _) = types_gen::generate_with(&input, &sibling);
    let written = types_gen::write(home.path(), "git", &files).unwrap();

    assert_eq!(written, dir);
    assert!(dir.join("settings.d.luau").is_file());
    assert!(!dir.join("stores.d.luau").exists(), "a stale file stays");
    assert!(dir.join("notes.txt").is_file(), "only generated files go");
}

#[test]
fn a_plugin_folder_is_read_generated_and_written() {
    let home = tempfile::tempdir().unwrap();
    let (dir, problems) =
        types_gen::generate_dir(home.path(), &cases().join("group-tabs"), &sibling).unwrap();
    assert_eq!(dir, home.path().join("types/plugins/group-tabs"));
    assert_eq!(problems.len(), 1);
    let deps = std::fs::read_to_string(dir.join("deps.d.luau")).unwrap();
    assert!(deps.contains("Exports_groups"));
}

#[test]
fn settings_keys_by_getter() {
    let text = r#"
schema = 3
name = "demo"
version = "0.1.0"

[settings.on]
type = "bool"
default = true

[settings.size]
type = "int"
default = 2

[settings.model]
type = "model"
default = "haiku"

[settings.note]
type = "path"
optional = true

[settings.tags]
type = "list"
item = { type = "enum", values = ["a", "b"] }
default = []
"#;
    let input = TypesInput::from_toml(text, "plugin.toml").unwrap();
    let (files, problems) = types_gen::generate_with(&input, &|_| None);
    assert!(problems.is_empty());
    let settings = &files
        .iter()
        .find(|f| f.name == "settings.d.luau")
        .unwrap()
        .text;
    for line in [
        "export type BoolSettingKey = \"on\"",
        "export type NumberSettingKey = \"size\"",
        "export type StringSettingKey = \"model\"",
        "export type MaybeStringSettingKey = \"note\"",
        "export type ListSettingKey = \"tags\"",
        "\tnote: string?,",
        "\ttags: { \"a\" | \"b\" },",
    ] {
        assert!(settings.contains(line), "{line:?} not in\n{settings}");
    }
    assert!(files.iter().all(|f| f.name == "settings.d.luau"));
}

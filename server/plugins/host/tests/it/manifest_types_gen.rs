//! Per-plugin type generation (spec 8.1, 8.2, 12.2): the generated files of
//! the three samples and of a provider/consumer pair in
//! `tests/manifest/fixtures/types/`, compared with each case's `expected/` folder.
//! After a deliberate change, run with `H7_UPDATE_TYPES=1` and review the
//! diff.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest::types_gen::{self, TypesInput};

fn cases() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("manifest")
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
    for case in [
        "agents-cards",
        "autotitle",
        "git",
        "groups",
        "group-tabs",
        "stores",
    ] {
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
fn a_dependency_without_exports_gets_no_type_and_no_warning() {
    let text = std::fs::read_to_string(cases().join("group-tabs").join("plugin.toml")).unwrap();
    let input = TypesInput::from_toml(&text, "plugin.toml").unwrap();
    let (files, problems) = types_gen::generate_with(&input, &sibling);
    let deps = files.iter().find(|f| f.name == "deps.d.luau").unwrap();
    assert!(deps.text.contains("export type Exports_groups = {"));
    assert!(!deps.text.contains("Exports_agents_cards"));
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_missing_dependency_is_a_warning_unless_optional() {
    let text = std::fs::read_to_string(cases().join("group-tabs").join("plugin.toml")).unwrap();
    let input = TypesInput::from_toml(&text, "plugin.toml").unwrap();
    let (files, problems) = types_gen::generate_with(&input, &|_| None);
    assert!(files.iter().all(|f| f.name != "deps.d.luau"));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].code.as_str(), "h7/check_exports_types");
    assert_eq!(problems[0].level, h7_plugins_host::manifest::Severity::Warn);
    assert!(
        problems[0].message.contains("groups is not installed"),
        "{problems:?}"
    );
}

fn two_deps(a: &str, b: &str) -> TypesInput {
    let text = format!(
        "schema = 3\nname = \"user\"\n[dependencies]\n{a:?} = \"^1.0\"\n{b:?} = \"^1.0\"\n"
    );
    TypesInput::from_toml(&text, "plugin.toml").unwrap()
}

#[test]
fn an_unclosed_file_never_swallows_the_next_dependency() {
    let input = two_deps("a", "b");
    let (files, problems) = types_gen::generate(&input, &|dep| {
        Ok(Some(match dep {
            "a" => "export type Exports = {}\n--[[ note\n".to_string(),
            _ => "export type Exports = { B: number }\n".to_string(),
        }))
    });
    let deps = &files.iter().find(|f| f.name == "deps.d.luau").unwrap().text;
    assert!(!deps.contains("Exports_a"), "{deps}");
    assert!(
        deps.contains("export type Exports_b = { B: number }"),
        "{deps}"
    );
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].message.contains("not closed"), "{problems:?}");

    for src in [
        "export type Exports = { A: number\n",
        "export type Exports = { A: \"x }\n",
        "export type Exports = { A: [[x }\n",
        "export type Exports = { A: number } }\n",
    ] {
        assert!(types_gen::exports_types("dep", src).is_err(), "{src:?}");
    }
}

#[test]
fn clashing_type_names_are_left_out() {
    let input = two_deps("a", "a-b");
    let (files, problems) = types_gen::generate(&input, &|dep| {
        Ok(Some(
            match dep {
                "a" => "export type b_Item = number\nexport type Exports = { I: b_Item }\n",
                _ => "export type Item = string\nexport type Exports = { I: Item }\n",
            }
            .to_string(),
        ))
    });
    let deps = &files.iter().find(|f| f.name == "deps.d.luau").unwrap().text;
    assert!(deps.contains("Exports_a_b_Item = number"), "{deps}");
    assert!(!deps.contains("= string"), "{deps}");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].message.contains("Exports_a_b_Item"),
        "{problems:?}"
    );
}

#[test]
fn store_names_must_be_names_and_give_distinct_types() {
    let head = "schema = 3\nname = \"demo\"\n";
    for (stores, want) in [
        (
            "[storage.stores.\"my.store\"]\nschema = \"any\"\n",
            "not a store name",
        ),
        (
            "[storage.stores.a-b]\nschema = \"any\"\n[storage.stores.a_b]\nschema = \"any\"\n",
            "both give the type Store_a_b",
        ),
        (
            "[storage.stores.s]\nschema = { a = \"str\" }\n",
            "\"str\" is not a store type",
        ),
        (
            "[storage.stores.s]\nschema = \"Foo[]?\"\n",
            "\"Foo[]?\" is not a store type",
        ),
    ] {
        let err = TypesInput::from_toml(&format!("{head}{stores}"), "plugin.toml").unwrap_err();
        assert!(err.contains(want), "{stores}: {err}");
    }
}

#[test]
fn exports_rename_types_but_not_names_strings_or_qualified_types() {
    let src = r#"--!strict
export type Item = { Item: string, Kind: "Item", Other: Mod.Item }
export type Exports = { Get: (Item: Item) -> Item?, Make: <Item>(x: Item) -> (), All: (...Item) -> ...Item }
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
    assert!(
        text.contains("All: (...Exports_my_dep_Item) -> ...Exports_my_dep_Item }"),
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

    // Only type aliases at the top level: calls and assignments are code.
    for code in [
        "export type Exports = { A: number }\nPlugins:Export({ A = 1 })\n",
        "export type Exports = { A: number }\nprint(x)\n",
        "export type Exports = \"a\" | \"b\"\nx = 1\n",
        "print(x)\nexport type Exports = { A: number }\n",
        "export type Exports = { A: number }\n(print)(x)\n",
        "export x = 1\nexport type Exports = { A: number }\n",
        "type(\"x\")\nexport type Exports = { A: number }\n",
        "type = 1\nexport type Exports = { A: number }\n",
        "export type Exports = { A: number }\nexport type(x)\n",
    ] {
        let err = types_gen::exports_types("dep", code).unwrap_err();
        assert!(err.contains("only types"), "{code:?}: {err}");
    }
    let types = "type F = <T>(x: T) -> T?\ntype G = Mod.T<number>; type H = \"x\"\nexport type Exports = { F: F, G: G, H: H }\n";
    assert!(types_gen::exports_types("dep", types).is_ok());

    // A definition file gives only its `export type` aliases.
    let local = "type Exports = { A: number }\n";
    let err = types_gen::exports_types("dep", local).unwrap_err();
    assert!(err.contains("export type Exports"), "{err}");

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
fn a_name_that_is_a_path_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let plugins = home.path().join("types").join("plugins");
    for name in ["../evil", "/abs", "a/b", "..", "Caps"] {
        let text = format!("schema = 3\nname = {name:?}\n[settings.on]\ntype = \"bool\"\n");
        let err = TypesInput::from_toml(&text, "plugin.toml").unwrap_err();
        assert!(err.contains("not a plugin name"), "{name}: {err}");
        let err = types_gen::write(home.path(), name, &[]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{name}");
    }
    assert!(!home.path().join("types").join("evil").exists());
    assert!(!plugins.exists(), "nothing is written");

    let dep = "schema = 3\nname = \"ok\"\n[dependencies]\n\"../x\" = \"^1.0\"\n";
    let err = TypesInput::from_toml(dep, "plugin.toml").unwrap_err();
    assert!(err.contains("dependency \"../x\""), "{err}");
}

#[test]
fn store_fields_that_are_not_luau_names_are_quoted() {
    let text = r#"
schema = 3
name = "demo"

[storage.stores.runs]
schema = { last-run = "number", 2fa = "boolean", end = "string", ok_1 = "string" }
"#;
    let input = TypesInput::from_toml(text, "plugin.toml").unwrap();
    let (files, _) = types_gen::generate_with(&input, &|_| None);
    let stores = &files
        .iter()
        .find(|f| f.name == "stores.d.luau")
        .unwrap()
        .text;
    for line in [
        "\t[\"last-run\"]: number,",
        "\t[\"2fa\"]: boolean,",
        "\t[\"end\"]: string,",
        "\tok_1: string,",
    ] {
        assert!(stores.contains(line), "{line:?} not in\n{stores}");
    }
}

#[test]
fn a_plugin_folder_is_read_generated_and_written() {
    let home = tempfile::tempdir().unwrap();
    let (dir, problems) =
        types_gen::generate_dir(home.path(), &cases().join("group-tabs"), &sibling).unwrap();
    assert_eq!(dir, home.path().join("types/plugins/group-tabs"));
    assert!(problems.is_empty(), "{problems:?}");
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

[settings.loud]
type = "bool"
optional = true

[settings.tags]
type = "list"
item = { type = "enum", values = ["a", "b"] }
default = []

[settings.api_key]
type = "string"
secret = true
optional = true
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
        // An optional setting with no default is read only with Maybe;
        // a Maybe getter reads every key of its kind.
        "export type BoolSettingKey = \"on\"\n",
        "export type MaybeBoolSettingKey = \"on\" | \"loud\"",
        "export type NumberSettingKey = \"size\"",
        "export type MaybeNumberSettingKey = \"size\"",
        "export type StringSettingKey = \"model\"",
        "export type MaybeStringSettingKey = \"model\" | \"note\"",
        "export type ListSettingKey = \"tags\"",
        "export type MaybeListSettingKey = \"tags\"",
        // Only those can read nil; the rest give their value or default.
        "\tnote: string?,",
        "\tloud: boolean?,",
        "\ttags: { string },",
    ] {
        assert!(settings.contains(line), "{line:?} not in\n{settings}");
    }
    // A secret is read with Secrets:Get, never a Settings getter.
    assert!(!settings.contains("api_key"), "{settings}");
    assert!(files.iter().all(|f| f.name == "settings.d.luau"));
}

/// `h7 plugin types` (plugin API v3 16.2): the one file, with settings,
/// a store, a dependency's exports, hook points and error codes, is
/// `plugin-file/expected/plugin.d.luau`. CI's luau job loads it with the
/// real plugin API types: uses.luau passes and each marked line of
/// wrong.luau (a wrong argument to a dependency export, an undeclared
/// error code, a verdict the point does not take) is a type error.
#[test]
fn the_plugin_file_has_every_part() {
    let dir = cases().join("plugin-file");
    let text = std::fs::read_to_string(dir.join("plugin.toml")).unwrap();
    let input = TypesInput::from_toml(&text, "plugin.toml").unwrap();
    let (got, problems) = types_gen::plugin_file_with(&input, &sibling);
    assert!(problems.is_empty(), "{problems:?}");
    let path = dir.join("expected").join("plugin.d.luau");
    if std::env::var_os("H7_UPDATE_TYPES").is_some() {
        std::fs::write(&path, &got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        got == want,
        "run with H7_UPDATE_TYPES=1 and review the diff; generated:\n{got}"
    );
}

/// `h7 plugin types` and `check` read a parsed manifest: it gives the
/// same file as the plain TOML does.
#[test]
fn a_parsed_manifest_gives_the_same_file() {
    let dir = cases().join("plugin-file");
    let text = std::fs::read_to_string(dir.join("plugin.toml")).unwrap();
    let m = h7_plugins_host::manifest::parse(&text, "plugin.toml").unwrap();
    let parsed = TypesInput::from_manifest(&m);
    let plain = TypesInput::from_toml(&text, "plugin.toml").unwrap();
    assert_eq!(parsed.hooks, ["on_stop", "tool_check"]);
    assert_eq!(parsed.errors, ["busy", "not_ready"]);
    assert_eq!(
        types_gen::plugin_file_with(&parsed, &sibling).0,
        types_gen::plugin_file_with(&plain, &sibling).0
    );
}

#[test]
fn with_no_error_codes_h7_error_takes_none() {
    let input = TypesInput::from_toml("schema = 4\nname = \"bare\"\n", "plugin.toml").unwrap();
    let (text, problems) = types_gen::plugin_file_with(&input, &|_| None);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(
        text.contains("export type PluginErrorCode = never\n"),
        "{text}"
    );
    assert!(text.contains("declare h7: PluginH7\n"), "{text}");
    // No settings, stores, dependencies or hooks: no types for them.
    for absent in ["SettingValues", "Store_", "Exports_", "PluginHookPoint"] {
        assert!(!text.contains(absent), "{absent} in\n{text}");
    }
}

#[test]
fn the_plugin_file_goes_into_the_folder_and_never_through_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let path = types_gen::write_plugin_file(dir.path(), "-- one\n").unwrap();
    assert_eq!(path, dir.path().join("types").join("plugin.d.luau"));
    types_gen::write_plugin_file(dir.path(), "-- two\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "-- two\n");

    let file = tempfile::tempdir().unwrap();
    std::fs::write(file.path().join("types"), "not a folder").unwrap();
    let err = types_gen::write_plugin_file(file.path(), "-- x\n").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn a_linked_plugin_file_is_not_written_through() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("demo");
    std::fs::create_dir_all(dir.join("types")).unwrap();
    let outside = root.path().join("outside.txt");
    std::fs::write(&outside, "keep\n").unwrap();
    let link = dir.join("types").join("plugin.d.luau");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&outside, &link).is_ok();
    if !made {
        // Windows without the right to make links.
        return;
    }
    let err = types_gen::write_plugin_file(&dir, "-- x\n").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep\n");
    assert_eq!(
        types_gen::refuse_link(&link).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert!(types_gen::refuse_link(&dir.join("types").join("none.luau")).is_ok());
}

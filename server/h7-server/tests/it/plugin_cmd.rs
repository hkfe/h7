#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `h7-server plugin ...`: what the plugin author's commands decide.

use std::fs;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest::Severity;
use h7_server::args::{Command, parse};
use h7_server::plugin_cmd::{
    PluginCommand, VERBS, VERBS_BEGIN, VERBS_END, check_dirs, create, is_gone, migrate, pack_dir,
    this_h7, verbs_markdown, write_types,
};

fn p(args: &[&str]) -> Result<Command, String> {
    parse(args.iter().map(|s| s.to_string())).map_err(|e| e.to_string())
}

/// A plugin folder of `schema` (4 is plugin API 3) that asks for
/// `services` (TOML lines).
fn plugin(parent: &Path, name: &str, schema: u32, services: &str) -> PathBuf {
    let dir = parent.join(name);
    let write = |rel: &str, text: &str| {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "plugin.toml",
        &format!(
            "schema = {schema}\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"a test plugin\"\n\
             [services]\n{services}\n[load]\neager = true\n"
        ),
    );
    write("src/init.luau", "--!strict\nreturn nil\n");
    write("tests/init.spec.luau", "--!strict\n");
    write("README.md", "# hello\n");
    write("CHANGELOG.md", "## 1.0.0\n");
    dir
}

#[test]
fn the_plugin_commands_parse() {
    assert_eq!(
        p(&["plugin", "check", "--json", "a", "b"]),
        Ok(Command::Plugin(PluginCommand::Check {
            dirs: vec![PathBuf::from("a"), PathBuf::from("b")],
            json: true,
            strict: false,
        }))
    );
    assert_eq!(
        p(&["plugin", "check", "--strict"]),
        Ok(Command::Plugin(PluginCommand::Check {
            dirs: vec![PathBuf::from(".")],
            json: false,
            strict: true,
        }))
    );
    assert_eq!(
        p(&["plugin", "publish", "plugins/x/", "--dry-run", "--out", "o"]),
        Ok(Command::Plugin(PluginCommand::Publish {
            dir: PathBuf::from("plugins/x/"),
            out: Some(PathBuf::from("o")),
        }))
    );
    assert_eq!(
        p(&["plugin", "new", "hi", "--dir", "d"]),
        Ok(Command::Plugin(PluginCommand::New {
            name: "hi".into(),
            parent: PathBuf::from("d"),
        }))
    );
    assert_eq!(
        p(&["plugin", "test", "plugins/x", "--json", "-k", "usage >"]),
        Ok(Command::Plugin(PluginCommand::Test {
            dir: PathBuf::from("plugins/x"),
            json: true,
            filter: Some("usage >".into()),
        }))
    );
    assert_eq!(
        p(&["plugin", "test"]),
        Ok(Command::Plugin(PluginCommand::Test {
            dir: PathBuf::from("."),
            json: false,
            filter: None,
        }))
    );
    assert_eq!(
        p(&["plugin", "types", "plugins/x"]),
        Ok(Command::Plugin(PluginCommand::Types {
            dir: PathBuf::from("plugins/x"),
        }))
    );
    assert_eq!(
        p(&["plugin", "types"]),
        Ok(Command::Plugin(PluginCommand::Types {
            dir: PathBuf::from("."),
        }))
    );
    assert!(p(&["plugin", "types", "--json"]).is_err());
}

#[test]
fn a_real_publish_and_the_0_5_commands_are_usage_errors_that_say_what_to_do() {
    let publish = p(&["plugin", "publish", "x"]).unwrap_err();
    assert!(publish.contains("--dry-run"), "{publish}");
    let update = p(&["plugin", "test", "--update"]).unwrap_err();
    assert!(update.contains("snapshots"), "{update}");
    for old in ["plugin-check", "plugin-test", "plugin-migrate", "seed"] {
        let err = parse([old.to_string()]).unwrap_err();
        assert_eq!(h7_errors::Coded::code(&err), "h7/server_usage", "{old}");
        assert!(err.to_string().contains("H7 0.5"), "{old}: {err}");
    }
}

#[test]
fn every_gone_command_says_what_to_do_instead() {
    for v in VERBS.iter().filter(|v| v.gone) {
        let err = if v.top {
            p(&[v.name])
        } else {
            p(&["plugin", v.name])
        }
        .unwrap_err();
        assert!(err.contains(v.doc), "{}: {err}", v.name);
    }
    assert!(p(&["plugin", "dev"]).unwrap_err().contains("[plugins] dev"));
    for v in VERBS.iter().filter(|v| !v.gone) {
        assert!(!is_gone(v.name, false), "{}", v.name);
    }
}

/// The plugin guide's table of commands is [`verbs_markdown`], between
/// its two marker lines.
#[test]
fn the_plugin_guide_lists_the_commands_of_the_one_table() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/plugins/guide/first-plugin.md");
    let text = fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let start = text
        .find(VERBS_BEGIN)
        .expect("first-plugin.md has no table of commands")
        + VERBS_BEGIN.len();
    let len = text[start..]
        .find(VERBS_END)
        .expect("first-plugin.md's table of commands has no end line");
    let want = format!("\n\n{}\n", verbs_markdown());
    assert!(
        text[start..start + len] == want,
        "docs/plugins/guide/first-plugin.md: put this between the marker lines:{want}"
    );
    assert!(want.contains("| `h7-server plugin check [--json] [--strict] [dir...]` |"));
    assert!(want.contains("| `h7-server plugin-check` | use h7-server plugin check |"));
}

#[test]
fn a_new_plugin_checks_clean_starts_on_this_h7_and_packs() {
    let temp = tempfile::tempdir().unwrap();
    let dir = create("hello-there", temp.path()).unwrap();
    let checked = check_dirs(std::slice::from_ref(&dir), true, &this_h7());
    assert!(checked[0].problems.is_empty(), "{:?}", checked[0].problems);
    assert_eq!(pack_dir(&dir).unwrap().name, "hello-there");
    // A second one in the same place is refused, and nothing is written over.
    let again = create("hello-there", temp.path()).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&again), "h7/plugin_folder");
}

/// The scaffold sets an editor up (plugin API v3 16.2): `.luaurc`,
/// luau-lsp settings that load `types/h7.d.luau` and
/// `types/plugin.d.luau`, and the plugin's types, which `check --strict`
/// and `pack` leave alone.
#[test]
fn a_new_plugin_has_editor_settings_and_its_types() {
    let temp = tempfile::tempdir().unwrap();
    let dir = create("typed", temp.path()).unwrap();
    assert!(dir.join(".luaurc").is_file());
    let settings: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join(".vscode/settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        settings["luau-lsp.types.definitionFiles"],
        serde_json::json!(["types/h7.d.luau", "types/plugin.d.luau"])
    );
    let types = fs::read_to_string(dir.join("types/plugin.d.luau")).unwrap();
    assert!(types.contains("declare h7: PluginH7\n"), "{types}");
    assert!(
        fs::read_to_string(dir.join(".gitignore"))
            .unwrap()
            .contains("/types/")
    );
    let checked = check_dirs(std::slice::from_ref(&dir), true, &this_h7());
    assert!(checked[0].problems.is_empty(), "{:?}", checked[0].problems);
    let packed = pack_dir(&dir).unwrap();
    assert!(
        packed.files.iter().all(|(f, _)| !f.starts_with("types/")),
        "{:?}",
        packed.files.iter().map(|(f, _)| f).collect::<Vec<_>>()
    );
}

/// `plugin types` writes the plugin's file and copies the shipped types
/// when it is given them.
#[test]
fn plugin_types_writes_the_file_and_copies_the_shipped_types() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "typed", 4, "plugins = \"^1.0\"");
    let m = h7_plugins_host::manifest::parse_dir(&dir).unwrap();
    let shipped = temp.path().join("share");
    fs::create_dir_all(&shipped).unwrap();
    fs::write(shipped.join("h7.d.luau"), "-- the plugin API\n").unwrap();
    let written = write_types(&dir, &m, Some(&shipped)).unwrap();
    assert_eq!(written.plugin, dir.join("types").join("plugin.d.luau"));
    assert_eq!(written.api, Some(dir.join("types").join("h7.d.luau")));
    assert_eq!(
        fs::read_to_string(dir.join("types/h7.d.luau")).unwrap(),
        "-- the plugin API\n"
    );
    let none = write_types(&dir, &m, None).unwrap();
    assert_eq!(none.api, None);
    assert!(fs::read_to_string(&none.plugin).unwrap().contains("typed"));
}

#[test]
fn a_new_plugin_passes_its_own_tests() {
    let temp = tempfile::tempdir().unwrap();
    let dir = create("hello-tests", temp.path()).unwrap();
    let report = h7_server::plugin_test::run(&dir, None).unwrap();
    assert_eq!((report.passed, report.failed), (2, 0), "{}", report.text());
}

#[test]
fn a_plugin_this_h7_cannot_start_is_a_warning_unless_strict() {
    let temp = tempfile::tempdir().unwrap();
    // `sessions` was a 0.5 service; 0.6 has none by that name. Schema 3
    // still reads it.
    let dir = plugin(temp.path(), "old", 3, "sessions = \"^2.0\"");
    let lax = &check_dirs(std::slice::from_ref(&dir), false, &this_h7())[0];
    assert!(!lax.failed(), "{:?}", lax.problems);
    let unknown: Vec<_> = (lax.problems.iter())
        .filter(|p| p.code.as_str() == "h7/plugin_service_unknown")
        .collect();
    assert_eq!(unknown.len(), 1, "{:?}", lax.problems);
    assert_eq!(unknown[0].level, Severity::Warn);
    let strict = &check_dirs(std::slice::from_ref(&dir), true, &this_h7())[0];
    assert!(strict.failed(), "{:?}", strict.problems);
}

#[test]
fn a_plugin_that_fits_this_h7_has_no_fit_problem() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "fits", 4, "plugins = \"^1.0\"");
    let checked = &check_dirs(std::slice::from_ref(&dir), true, &this_h7())[0];
    assert!(!checked.failed(), "{:?}", checked.problems);
}

#[test]
fn defaults_reset_takes_names_and_a_home() {
    assert!(matches!(
        p(&["plugin", "defaults", "--reset", "--home", "h", "motion"]),
        Ok(Command::Plugin(PluginCommand::ResetDefaults { home: Some(h), names }))
            if h == Path::new("h") && names == ["motion"]
    ));
    assert!(matches!(
        p(&["plugin", "defaults", "--reset"]),
        Ok(Command::Plugin(PluginCommand::ResetDefaults { home: None, names })) if names.is_empty()
    ));
    assert!(p(&["plugin", "defaults", "--reset", "--force"]).is_err());
}

#[test]
fn a_plugin_api_2_folder_is_refused_with_the_migrate_step() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "two", 3, "plugins = \"^1.0\"");
    let strict = &check_dirs(std::slice::from_ref(&dir), true, &this_h7())[0];
    let old: Vec<_> = (strict.problems.iter())
        .filter(|p| p.code.as_str() == "h7/plugin_api_old")
        .collect();
    assert_eq!(old.len(), 1, "{:?}", strict.problems);
    assert_eq!(old[0].level, Severity::Error);
    assert!(
        old[0].message.contains("h7-server plugin migrate"),
        "{}",
        old[0].message
    );
}

#[test]
fn migrate_parses() {
    assert_eq!(
        p(&["plugin", "migrate", "plugins/x", "--json"]),
        Ok(Command::Plugin(PluginCommand::Migrate {
            dir: PathBuf::from("plugins/x"),
            json: true,
        }))
    );
    assert_eq!(
        p(&["plugin", "migrate"]),
        Ok(Command::Plugin(PluginCommand::Migrate {
            dir: PathBuf::from("."),
            json: false,
        }))
    );
    assert!(p(&["plugin", "migrate", "--nope"]).is_err());
}

#[test]
fn dry_run_parses() {
    assert_eq!(
        p(&["plugin", "dry-run", "x", "--json"]),
        Ok(Command::Plugin(PluginCommand::DryRun {
            dir: PathBuf::from("x"),
            json: true,
        }))
    );
    assert_eq!(
        p(&["plugin", "dry-run"]),
        Ok(Command::Plugin(PluginCommand::DryRun {
            dir: PathBuf::from("."),
            json: false,
        }))
    );
    let err = p(&["plugin", "dry-run", "--nope"]).unwrap_err();
    assert!(err.contains("plugin dry-run: unknown flag --nope"), "{err}");
}

/// What `plugin new` makes, written back as plugin API 2 (0.5 ranges, no
/// floor, no scopes): the shape `migrate` takes.
fn api_2_plugin(parent: &Path, name: &str) -> PathBuf {
    let dir = create(name, parent).unwrap();
    let old = format!(
        "schema = 3\nname = \"{name}\"\nversion = \"0.1.0\"\n\
         description = \"Says hello: a plugin made by h7-server plugin new\"\n\n\
         [services]\n# the command\ninput = \"^2.0\"\n\
         notices = {{ version = \"^1.0\", why = \"says hello in a notice\" }}\n\n\
         [load]\non = [\"command:{name}\"]\n\n\
         [commands.{name}]\ndescription = \"Says hello\"\n"
    );
    fs::write(dir.join("plugin.toml"), old).unwrap();
    dir
}

#[test]
fn a_migrated_plugin_api_2_folder_passes_the_strict_check() {
    let temp = tempfile::tempdir().unwrap();
    let dir = api_2_plugin(temp.path(), "greeter");
    let before = &check_dirs(std::slice::from_ref(&dir), true, &this_h7())[0];
    assert!(before.failed(), "{:?}", before.problems);

    let done = migrate(&dir).unwrap();
    assert!(done.todo.is_empty(), "{:?}", done.todo);
    let text = fs::read_to_string(dir.join("plugin.toml")).unwrap();
    assert!(text.starts_with("schema = 4\n"), "{text}");
    assert!(text.contains("[h7]\nmin = \"0.6.0\"\n"), "{text}");
    assert!(text.contains("# the command\ninput = \"^3.0\"\n"), "{text}");
    // Notices:Raise needs the raise scope, which is not basic.
    assert!(
        text.contains(
            "notices = { version = \"^1.0\", scopes = [\"raise\"], why = \"says hello in a notice\" }"
        ),
        "{text}"
    );
    let after = &check_dirs(std::slice::from_ref(&dir), true, &this_h7())[0];
    assert!(!after.failed(), "{:?}", after.problems);

    // A second run changes nothing.
    let again = migrate(&dir).unwrap();
    assert!(again.changed.is_empty(), "{:?}", again.changed);
    assert_eq!(fs::read_to_string(dir.join("plugin.toml")).unwrap(), text);
}

#[test]
fn migrate_lists_a_0_5_service_it_cannot_move() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "old", 3, "sessions = \"^2.0\"");
    let done = migrate(&dir).unwrap();
    assert!(
        done.todo
            .iter()
            .any(|t| t.starts_with("sessions: a 0.5 service")),
        "{:?}",
        done.todo
    );
    let text = fs::read_to_string(dir.join("plugin.toml")).unwrap();
    assert!(text.contains("schema = 4\n"), "{text}");
    assert!(text.contains("sessions = \"^2.0\""), "{text}");
}

#[test]
fn migrate_refuses_what_is_not_plugin_api_2() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("one");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plugin.toml"), "name = \"one\"\n").unwrap();
    let err = migrate(&dir).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/plugin_problems");
    assert!(err.to_string().contains("schema 1"), "{err}");
}

#[test]
fn fork_parses_a_name_a_folder_and_a_home() {
    use h7_server::plugin_cmd::PluginCommand::Fork;
    assert_eq!(
        p(&["plugin", "fork", "git"]),
        Ok(Command::Plugin(Fork {
            name: "git".into(),
            dir: None,
            home: None,
        }))
    );
    assert_eq!(
        p(&["plugin", "fork", "git", "mine", "--home", "h"]),
        Ok(Command::Plugin(Fork {
            name: "git".into(),
            dir: Some(PathBuf::from("mine")),
            home: Some(PathBuf::from("h")),
        }))
    );
    assert!(
        p(&["plugin", "fork"])
            .unwrap_err()
            .contains("installed plugin")
    );
    assert!(p(&["plugin", "fork", "a", "b", "c"]).is_err());
    assert!(p(&["plugin", "fork", "a", "--json"]).is_err());
}

/// A home with `name` installed as `h7-server plugin new` makes it, at
/// `version` in the lock when one is given.
fn installed(name: &str, version: Option<&str>) -> tempfile::TempDir {
    use h7_plugins_host::packages::lockfile;
    let home = tempfile::tempdir().unwrap();
    let plugins = lockfile::plugins_dir(home.path());
    fs::create_dir_all(&plugins).unwrap();
    let dir = create(name, &plugins).unwrap();
    let manifest = fs::read_to_string(dir.join("plugin.toml")).unwrap();
    let manifest = manifest.replacen(
        "description =",
        "repository = \"https://github.com/someone/hello\"\ndescription =",
        1,
    );
    fs::write(dir.join("plugin.toml"), manifest).unwrap();
    if let Some(version) = version {
        let mut lock = lockfile::read(home.path()).unwrap();
        lock.record(
            name.into(),
            lockfile::Entry {
                version: version.into(),
                hash: String::new(),
                source: "registry".into(),
                requires: Vec::new(),
                other: Default::default(),
            },
        );
        lockfile::write(home.path(), &lock).unwrap();
    }
    home
}

#[test]
fn fork_copies_the_installed_build_and_records_its_upstream() {
    use h7_server::plugin_cmd::{FORK_FILE, Upstream, fork, upstream};
    let home = installed("hello", Some("1.4.0"));
    let work = tempfile::tempdir().unwrap();
    // The check wants the folder named as the plugin.
    let target = work.path().join("hello");
    let done = fork(home.path(), "hello", &target).unwrap();
    let want = Upstream {
        name: "hello".into(),
        version: "1.4.0".into(),
        repository: Some("https://github.com/someone/hello".into()),
    };
    assert_eq!(done.upstream, want);
    assert_eq!(done.dir, target);
    assert_eq!(upstream(&target).unwrap(), Some(want));
    let installed = home.path().join("plugins").join("hello");
    for rel in [
        "plugin.toml",
        "src/init.luau",
        "src/greet.luau",
        "README.md",
    ] {
        assert_eq!(
            fs::read(target.join(rel)).unwrap(),
            fs::read(installed.join(rel)).unwrap(),
            "{rel}"
        );
    }
    // The check and the pack skip the upstream file.
    let checked = &check_dirs(std::slice::from_ref(&target), true, &this_h7())[0];
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    let packed = pack_dir(&target).unwrap();
    assert!(packed.files.iter().all(|(p, _)| p != FORK_FILE));
    // The installed copy is left as it was.
    assert!(!installed.join(FORK_FILE).exists());
}

#[test]
fn fork_takes_the_manifests_version_when_the_lock_does_not_name_it() {
    use h7_server::plugin_cmd::fork;
    let home = installed("hello", None);
    let work = tempfile::tempdir().unwrap();
    let done = fork(home.path(), "hello", &work.path().join("f")).unwrap();
    assert_eq!(done.upstream.version, "0.1.0");
}

#[test]
fn fork_refuses_a_plugin_that_is_not_installed_and_a_folder_in_use() {
    use h7_server::plugin_cmd::{fork, upstream};
    let home = installed("hello", Some("1.0.0"));
    let work = tempfile::tempdir().unwrap();
    let missing = fork(home.path(), "nope", &work.path().join("nope")).unwrap_err();
    assert!(
        missing.to_string().contains("nope is not installed"),
        "{missing}"
    );
    assert_eq!(h7_errors::Coded::code(&missing), "h7/plugin_folder");
    assert!(!work.path().join("nope").exists());
    let bad = fork(home.path(), "Not A Name", &work.path().join("x")).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&bad), "h7/plugin_folder");
    // A folder with something in it is never written over.
    let used = work.path().join("used");
    fs::create_dir_all(&used).unwrap();
    fs::write(used.join("notes.txt"), "mine").unwrap();
    let taken = fork(home.path(), "hello", &used).unwrap_err();
    assert!(taken.to_string().contains("not an empty folder"), "{taken}");
    assert_eq!(fs::read_to_string(used.join("notes.txt")).unwrap(), "mine");
    assert_eq!(upstream(&used).unwrap(), None);
    // An empty one is fine.
    let empty = work.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    fork(home.path(), "hello", &empty).unwrap();
}

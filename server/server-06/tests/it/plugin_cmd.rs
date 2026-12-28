#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `h7-server plugin ...`: what the plugin author's commands decide.

use std::fs;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest::Level;
use h7_server_06::args::{Command, parse};
use h7_server_06::plugin_cmd::{PluginCommand, check_dirs, create, pack_dir, this_h7};

fn p(args: &[&str]) -> Result<Command, String> {
    parse(args.iter().map(|s| s.to_string())).map_err(|e| e.to_string())
}

/// A schema-3 plugin folder that asks for `services` (TOML lines).
fn plugin(parent: &Path, name: &str, services: &str) -> PathBuf {
    let dir = parent.join(name);
    let write = |rel: &str, text: &str| {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "plugin.toml",
        &format!(
            "schema = 3\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"a test plugin\"\n\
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

#[test]
fn a_new_plugin_passes_its_own_tests() {
    let temp = tempfile::tempdir().unwrap();
    let dir = create("hello-tests", temp.path()).unwrap();
    let report = h7_server_06::plugin_test::run(&dir, None).unwrap();
    assert_eq!((report.passed, report.failed), (2, 0), "{}", report.text());
}

#[test]
fn a_plugin_this_h7_cannot_start_is_a_warning_unless_strict() {
    let temp = tempfile::tempdir().unwrap();
    // `sessions` was a 0.5 service; 0.6 has none by that name.
    let dir = plugin(temp.path(), "old", "sessions = \"^2.0\"");
    let lax = &check_dirs(std::slice::from_ref(&dir), false, &this_h7())[0];
    assert!(!lax.failed(), "{:?}", lax.problems);
    let unknown: Vec<_> = (lax.problems.iter())
        .filter(|p| p.code.as_str() == "h7/service_unknown")
        .collect();
    assert_eq!(unknown.len(), 1, "{:?}", lax.problems);
    assert_eq!(unknown[0].level, Level::Warn);
    let strict = &check_dirs(std::slice::from_ref(&dir), true, &this_h7())[0];
    assert!(strict.failed(), "{:?}", strict.problems);
}

#[test]
fn a_plugin_that_fits_this_h7_has_no_fit_problem() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "fits", "plugins = \"^1.0\"");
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

//! The plugins of a runtime, checked together from their manifests: the
//! plugin API and H7 they need, what they need of each other, conflicts,
//! and the order they load in.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::{About, Scripts, Setup, UiPiece};

/// A schema-2 plugin `name` with `extra` manifest lines, whose code
/// registers command `name` at load.
fn plugin(dir: &Path, name: &str, extra: &str) {
    let plugin = dir.join(name);
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        format!(
            "schema = 2\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n{extra}\n"
        ),
    )
    .unwrap();
    fs::write(
        plugin.join("init.luau"),
        format!("h7.command(\"{name}\", \"x\", function() end)"),
    )
    .unwrap();
}

fn load(dir: &Path) -> (Scripts, Vec<String>) {
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        about: Some(About {
            version: "0.2.1".into(),
            git_ref: "staging".into(),
            home: dir.to_path_buf(),
        }),
        ..Setup::default()
    });
    let said = (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    (scripts, said)
}

fn commands(scripts: &Scripts) -> Vec<String> {
    scripts.commands().into_iter().map(|c| c.name).collect()
}

#[test]
fn a_plugin_loads_after_what_it_needs() {
    let dir = tempfile::tempdir().unwrap();
    // By name, alpha would load first.
    plugin(dir.path(), "alpha", "[dependencies]\nzulu = \"^1\"");
    plugin(dir.path(), "zulu", "");
    let (scripts, said) = load(dir.path());
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(commands(&scripts), ["zulu", "alpha"]);
}

#[test]
fn a_plugin_for_another_api_does_not_load() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "future", "");
    let toml = dir.path().join("future").join("plugin.toml");
    let text = fs::read_to_string(&toml).unwrap().replace("^1", "^2");
    fs::write(&toml, text).unwrap();
    let (scripts, said) = load(dir.path());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("h7/api_mismatch"), "{said:?}");
    assert!(said[0].ends_with("(not loaded)"), "{said:?}");
    assert!(commands(&scripts).is_empty());
}

#[test]
fn a_missing_dependency_blocks_the_plugin_and_what_needs_it() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "middle", "[dependencies]\ngone = \"^1\"");
    plugin(dir.path(), "top", "[dependencies]\nmiddle = \"^1\"");
    plugin(dir.path(), "free", "");
    let (scripts, said) = load(dir.path());
    assert!(
        said.iter().any(|t| t.contains("h7/dep_missing")),
        "{said:?}"
    );
    assert!(
        said.iter().any(|t| t.contains("h7/dep_blocked")),
        "{said:?}"
    );
    assert_eq!(commands(&scripts), ["free"]);
}

#[test]
fn of_two_conflicting_plugins_one_loads() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "one",
        "[conflicts]\ntwo = { version = \"*\", reason = \"both draw the bar\" }",
    );
    plugin(dir.path(), "two", "");
    let (scripts, said) = load(dir.path());
    assert!(said.iter().any(|t| t.contains("h7/conflict")), "{said:?}");
    assert_eq!(commands(&scripts).len(), 1);
}

#[test]
fn an_old_plugin_loads_as_it_always_has() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    fs::create_dir_all(&old).unwrap();
    fs::write(
        old.join("plugin.toml"),
        "name = \"old\"\nversion = \"0.1.0\"\ndescription = \"x\"\nrequires = [\"gone\"]\nmin_h7 = \"99.0.0\"\n",
    )
    .unwrap();
    fs::write(
        old.join("init.luau"),
        "h7.command(\"old\", \"x\", function() end)",
    )
    .unwrap();
    let (scripts, said) = load(dir.path());
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(commands(&scripts), ["old"]);
}

#[test]
fn about_gives_the_plugin_api() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("who.luau"),
        "h7.command(\"who\", \"x\", function(args, ctx) ctx.notify(h7.about().api) end)",
    )
    .unwrap();
    let (mut scripts, _) = load(dir.path());
    assert!(scripts.run_command("who", "", None));
    let out = scripts.take_output();
    assert!(
        matches!(&out[0].piece, UiPiece::Notice { text, .. } if text == h7_lua::API_VERSION),
        "{out:?}"
    );
}

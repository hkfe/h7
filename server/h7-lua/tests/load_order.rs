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
    plugin_with(
        dir,
        name,
        extra,
        &format!("h7.command(\"{name}\", \"x\", function() end)"),
    );
}

/// An old plugin `name` (a schema-1 `plugin.toml` with `extra`), whose
/// code registers command `name` at load.
fn old(dir: &Path, name: &str, extra: &str) {
    let plugin = dir.join(name);
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        format!("name = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"x\"\n{extra}\n"),
    )
    .unwrap();
    fs::write(
        plugin.join("init.luau"),
        format!("h7.command(\"{name}\", \"x\", function() end)"),
    )
    .unwrap();
}

fn plugin_with(dir: &Path, name: &str, extra: &str, code: &str) {
    let plugin = dir.join(name);
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        format!(
            "schema = 2\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n{extra}\n"
        ),
    )
    .unwrap();
    fs::write(plugin.join("init.luau"), code).unwrap();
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
    assert!(said[0].contains("(at h7.api)"), "{said:?}");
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
    // The one whose name sorts later gives way.
    assert_eq!(commands(&scripts), ["one"]);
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

#[test]
fn what_a_plugin_requires_at_load_gets_what_it_needs_first() {
    let dir = tempfile::tempdir().unwrap();
    plugin_with(
        dir.path(),
        "a",
        "",
        "h7.require(\"b\")\nh7.command(\"a\", \"x\", function() end)",
    );
    plugin(dir.path(), "b", "[dependencies]\nc = \"^1\"");
    plugin(dir.path(), "c", "");
    let (scripts, said) = load(dir.path());
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(commands(&scripts), ["c", "b", "a"]);
}

#[test]
fn a_plugin_whose_dependency_fails_does_not_load() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "alpha", "[dependencies]\nzulu = \"^1\"");
    plugin_with(dir.path(), "zulu", "", "error(\"broken\")");
    let (scripts, said) = load(dir.path());
    assert!(said.iter().any(|t| t.contains("broken")), "{said:?}");
    assert!(
        said.iter()
            .any(|t| t.contains("alpha") && t.contains("needs the zulu plugin")),
        "{said:?}"
    );
    assert!(commands(&scripts).is_empty());
}

#[test]
fn a_conflict_with_an_old_plugin_blocks_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "alpha",
        "[conflicts]\nzulu = { version = \"*\", reason = \"both draw the bar\" }",
    );
    old(dir.path(), "zulu", "");
    let (scripts, said) = load(dir.path());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("h7/conflict") && said[0].contains("both draw the bar"),
        "{said:?}"
    );
    assert_eq!(commands(&scripts), ["zulu"]);
}

#[test]
fn a_plugin_can_need_one_without_a_manifest() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "alpha", "[dependencies]\nzulu = \"*\"");
    let zulu = dir.path().join("zulu");
    fs::create_dir_all(&zulu).unwrap();
    fs::write(
        zulu.join("init.luau"),
        "h7.command(\"zulu\", \"x\", function() end)",
    )
    .unwrap();
    let (scripts, said) = load(dir.path());
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(commands(&scripts), ["zulu", "alpha"]);
}

#[test]
fn old_plugins_keep_their_order() {
    let dir = tempfile::tempdir().unwrap();
    // An old manifest's requires does not reorder anything.
    old(dir.path(), "aaa", "requires = [\"zzz\"]");
    old(dir.path(), "zzz", "");
    let (scripts, said) = load(dir.path());
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(commands(&scripts), ["aaa", "zzz"]);
}

#[test]
fn a_folders_copy_keeps_the_order_of_what_it_needs() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    plugin(home.path(), "alpha", "");
    let theirs = project.path().join(".h7").join("scripts");
    plugin(&theirs, "alpha", "[dependencies]\nzulu = \"^1\"");
    plugin(&theirs, "zulu", "");
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.path().to_path_buf()],
        folder: Some(project.path().to_path_buf()),
        folder_only: true,
        ..Setup::default()
    });
    let said: Vec<_> = scripts.take_output();
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(commands(&scripts), ["zulu", "alpha"]);
}

#[test]
fn an_optional_dependency_that_is_refused_does_not_block_its_dependent() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "older",
        "[dependencies]\nnewer = { version = \"^1\", optional = true }",
    );
    // A schema-3 plugin outside the range: this runtime refuses it on the
    // API, so its version does not matter.
    schema_3(dir.path(), "newer", "2.0.0");
    let (scripts, said) = load(dir.path());
    // Schema 3 has no [h7] api: the problem points at its schema.
    assert!(
        said.iter().any(|t| t.contains("newer")
            && t.contains("h7/api_mismatch")
            && t.contains("(at schema)")),
        "{said:?}"
    );
    assert!(
        !said.iter().any(|t| t.contains("h7/dep_version")),
        "{said:?}"
    );
    assert!(!said.iter().any(|t| t.contains("did not load")), "{said:?}");
    assert_eq!(commands(&scripts), ["older"]);
}

#[test]
fn a_required_dependency_refused_on_the_api_blocks_its_dependent() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "older", "[dependencies]\nnewer = \"^2\"");
    schema_3(dir.path(), "newer", "2.0.0");
    let (scripts, said) = load(dir.path());
    assert!(
        said.iter()
            .any(|t| t.contains("older") && t.contains("h7/dep_blocked")),
        "{said:?}"
    );
    assert!(
        !said.iter().any(|t| t.contains("h7/dep_missing")),
        "{said:?}"
    );
    assert!(commands(&scripts).is_empty(), "{:?}", commands(&scripts));
}

#[test]
fn a_plugin_refused_for_a_conflict_with_an_old_one_blocks_its_dependent() {
    let dir = tempfile::tempdir().unwrap();
    old(dir.path(), "legacy", "");
    plugin(
        dir.path(),
        "mid",
        "[conflicts]\nlegacy = { version = \"*\" }",
    );
    plugin(dir.path(), "top", "[dependencies]\nmid = \"^1\"");
    let (scripts, said) = load(dir.path());
    assert!(
        said.iter()
            .any(|t| t.contains("top") && t.contains("h7/dep_blocked")),
        "{said:?}"
    );
    assert!(
        !said.iter().any(|t| t.contains("h7/dep_missing")),
        "{said:?}"
    );
    assert_eq!(commands(&scripts), ["legacy"]);
}

/// A schema-3 plugin `name` at `version`, laid out as schema 3 has it
/// (`src/init.luau`), whose code registers command `name` at load.
fn schema_3(dir: &Path, name: &str, version: &str) {
    let plugin = dir.join(name);
    fs::create_dir_all(plugin.join("src")).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        format!("schema = 3\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"x\"\n"),
    )
    .unwrap();
    fs::write(
        plugin.join("src").join("init.luau"),
        format!("h7.command(\"{name}\", \"x\", function() end)"),
    )
    .unwrap();
}

/// A plugin `name` with its code in src/ and `manifest` as its
/// `plugin.toml`, whose code registers command `name` at load.
fn src_layout(dir: &Path, name: &str, manifest: &str) {
    let plugin = dir.join(name);
    fs::create_dir_all(plugin.join("src")).unwrap();
    fs::write(plugin.join("plugin.toml"), manifest).unwrap();
    fs::write(
        plugin.join("src").join("init.luau"),
        format!("h7.command(\"{name}\", \"x\", function() end)"),
    )
    .unwrap();
}

#[test]
fn code_in_src_loads_only_with_a_schema_3_manifest() {
    let dir = tempfile::tempdir().unwrap();
    src_layout(
        dir.path(),
        "one",
        "name = \"one\"\nversion = \"0.1.0\"\ndescription = \"x\"\n",
    );
    src_layout(
        dir.path(),
        "two",
        "schema = 2\nname = \"two\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n",
    );
    src_layout(dir.path(), "broken", "schema = 2\nname = ");
    // A schema-3 manifest in src/ does not count: the folder's own is
    // the manifest.
    src_layout(
        dir.path(),
        "nested",
        "schema = 2\nname = \"nested\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n",
    );
    fs::write(
        dir.path().join("nested").join("src").join("plugin.toml"),
        "schema = 3\nname = \"nested\"\nversion = \"1.0.0\"\ndescription = \"x\"\n",
    )
    .unwrap();
    plugin(dir.path(), "fine", "");
    let (scripts, said) = load(dir.path());
    assert_eq!(commands(&scripts), ["fine"]);
    for name in ["one", "two", "nested"] {
        assert!(
            said.iter()
                .any(|t| t.contains(&format!("{name}/src/init.luau"))
                    && t.contains("needs schema = 3")
                    && t.contains("(not loaded)")),
            "{name}: {said:?}"
        );
    }
    assert!(
        said.iter().any(|t| t.contains("broken/src/init.luau")
            && t.contains("not valid TOML")
            && t.contains("(not loaded)")),
        "{said:?}"
    );
}

#[test]
fn code_in_src_with_an_unreadable_manifest_does_not_load() {
    let dir = tempfile::tempdir().unwrap();
    src_layout(dir.path(), "wide", "");
    // UTF-16, with its byte-order mark: not UTF-8, so it cannot be read.
    let text = "schema = 3\nname = \"wide\"\nversion = \"1.0.0\"\ndescription = \"x\"\n";
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(dir.path().join("wide").join("plugin.toml"), bytes).unwrap();
    plugin(dir.path(), "fine", "");
    let (scripts, said) = load(dir.path());
    assert_eq!(commands(&scripts), ["fine"]);
    assert!(
        said.iter().any(|t| t.contains("wide/src/init.luau")
            && t.contains("cannot be read")
            && t.contains("(not loaded)")),
        "{said:?}"
    );
}

#[test]
fn a_dependency_with_an_invalid_manifest_blocks_its_dependent() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "top", "[dependencies]\nbad = \"^1\"");
    plugin(dir.path(), "bad", "[settings.x]\ntype = \"nope\"");
    let (scripts, said) = load(dir.path());
    assert!(
        said.iter()
            .any(|t| t.contains("bad/init.luau") && t.contains("(not loaded)")),
        "{said:?}"
    );
    assert!(
        said.iter()
            .any(|t| t.contains("top") && t.contains("h7/dep_blocked")),
        "{said:?}"
    );
    assert!(
        !said.iter().any(|t| t.contains("h7/dep_missing")),
        "{said:?}"
    );
    assert!(commands(&scripts).is_empty(), "{:?}", commands(&scripts));
}

#[test]
fn an_optional_dependency_that_closes_a_cycle_is_not_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    // alpha needs beta; beta only may use alpha.
    plugin(dir.path(), "alpha", "[dependencies]\nbeta = \"^1\"");
    plugin(
        dir.path(),
        "beta",
        "[dependencies]\nalpha = { version = \"^1\", optional = true }",
    );
    let (scripts, said) = load(dir.path());
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(commands(&scripts), ["beta", "alpha"]);
}

/// A v1 plugin whose dependency is a v2 plugin (v1 cannot require one)
/// gets the bridge module h7-server gives in its place, by `requires`
/// and by `h7.require`. A plugin v1 runs itself wins over the bridge.
#[test]
fn a_bridge_stands_in_for_a_plugin_v1_does_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let user = dir.join("user");
    fs::create_dir_all(&user).unwrap();
    fs::write(
        user.join("plugin.toml"),
        "name = \"user\"\nversion = \"0.1.0\"\ndescription = \"x\"\nrequires = [\"motion\"]\n",
    )
    .unwrap();
    fs::write(
        user.join("init.luau"),
        r#"local motion = h7.require("motion")
           h7.command("probe", "x", function(_, ctx) ctx.notify("probe " .. motion.who) end)"#,
    )
    .unwrap();
    let bridged = |bridges: Vec<(&'static str, &'static str)>| {
        let mut scripts = Scripts::load_with(Setup {
            dirs: vec![dir.to_path_buf()],
            bridges,
            ..Setup::default()
        });
        let notices: Vec<String> = (scripts.take_output().into_iter())
            .filter_map(|o| match o.piece {
                UiPiece::Notice { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert!(scripts.run_command("probe", "", None), "{notices:?}");
        match &scripts.take_output()[0].piece {
            UiPiece::Notice { text, .. } => text.clone(),
            other => panic!("{other:?}"),
        }
    };
    let bridge = vec![("motion", "return { who = \"bridge\" }")];
    assert_eq!(bridged(bridge.clone()), "probe bridge");
    // v1 runs a motion of its own: that one, not the bridge.
    fs::write(dir.join("motion.luau"), "return { who = \"own\" }").unwrap();
    assert_eq!(bridged(bridge), "probe own");
}

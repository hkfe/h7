//! A schema-2 plugin's permissions come from its `plugin.toml`: the
//! prompt shows why it asks, its `--!` lines are only checked against the
//! manifest, and a project folder's plugin never gets `manage`. A
//! schema-1 plugin's `--!` names outside the service registry are left out.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_lua::{PresenceAccess, Scripts, Setup, UiPiece};

#[derive(Default)]
struct FakePresence {
    allowed: Mutex<Vec<String>>,
}

impl FakePresence {
    fn access(self: &Arc<Self>) -> PresenceAccess {
        let (a, b) = (self.clone(), self.clone());
        PresenceAccess {
            allowed: Arc::new(move |p: &h7_lua::PluginId| {
                a.allowed.lock().unwrap().contains(&p.name)
            }),
            allow: Arc::new(move |p: &h7_lua::PluginId| {
                b.allowed.lock().unwrap().push(p.name.clone())
            }),
            set: Arc::new(|_| {}),
            status: Arc::new(|| ("waiting".into(), String::new())),
            check_app_id: Arc::new(|_: &str| Ok::<(), String>(())),
        }
    }
}

const CODE: &str = r#"h7.command("show", "Show", function(args, ctx)
  h7.presence.set({ details = "x" })
end)"#;

fn manifest(permissions: &str) -> String {
    format!(
        "schema = 2\nname = \"shower\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\n{permissions}\n"
    )
}

fn plugin(dir: &Path, manifest: &str, code: &str) {
    let plugin = dir.join("shower");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("plugin.toml"), manifest).unwrap();
    fs::write(plugin.join("init.luau"), code).unwrap();
}

fn load(setup: Setup) -> (Scripts, Arc<FakePresence>) {
    let presence = Arc::new(FakePresence::default());
    let scripts = Scripts::load_with(Setup {
        presence: Some(presence.access()),
        ..setup
    });
    (scripts, presence)
}

fn pieces(scripts: &mut Scripts) -> Vec<UiPiece> {
    scripts.take_output().into_iter().map(|u| u.piece).collect()
}

fn asked(scripts: &mut Scripts) -> String {
    assert!(scripts.run_command("show", "", None));
    let shown = pieces(scripts);
    match &shown[..] {
        [UiPiece::Pick { title, .. }] => title.clone(),
        _ => panic!("{shown:?}"),
    }
}

#[test]
fn the_prompt_says_why_the_manifest_asks() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        &manifest("presence = \"shows what you do on Discord\""),
        CODE,
    );
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    assert_eq!(pieces(&mut scripts), []);
    let title = asked(&mut scripts);
    assert!(
        title.ends_with(" (why: shows what you do on Discord)"),
        "{title}"
    );
}

#[test]
fn a_permission_without_a_reason_says_so() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), &manifest("presence = true"), CODE);
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    assert!(asked(&mut scripts).ends_with(" (no reason given)"));
}

#[test]
fn the_manifest_wins_over_the_header_which_is_said_to_disagree() {
    let dir = tempfile::tempdir().unwrap();
    // The header asks for presence, the manifest for model only.
    plugin(
        dir.path(),
        &manifest("model = \"names chats\""),
        &format!("--! permissions: presence\n{CODE}"),
    );
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    let shown = pieces(&mut scripts);
    let [UiPiece::Notice { text, .. }] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert!(text.starts_with("h7/header_mismatch: shower:"), "{text}");
    assert!(scripts.run_command("show", "", None));
    let shown = pieces(&mut scripts);
    let [UiPiece::Notice { text, .. }] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert!(
        text.contains(
            "h7.presence is only for plugins that ask for it: add `presence = \"<why>\"` to [permissions] in shower/plugin.toml"
        ),
        "{text}"
    );
}

#[test]
fn a_header_that_matches_is_fine() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        &manifest("presence = \"why not\""),
        &format!("--! permissions: presence\n{CODE}"),
    );
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    assert_eq!(pieces(&mut scripts), []);
}

#[test]
fn an_old_plugin_keeps_its_header_and_its_plain_prompt() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("shower.luau"),
        format!("--! permissions: presence\n{CODE}"),
    )
    .unwrap();
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    let title = asked(&mut scripts);
    assert!(
        !title.contains("why") && !title.contains("reason"),
        "{title}"
    );
}

#[test]
fn a_project_folders_plugin_never_gets_manage() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let scripts_dir = project.path().join(".h7").join("scripts");
    plugin(
        &scripts_dir,
        &manifest("manage = \"installs things\"\npresence = true"),
        CODE,
    );
    let (mut scripts, _) = load(Setup {
        dirs: vec![home.path().to_path_buf()],
        folder: Some(project.path().to_path_buf()),
        folder_only: true,
        ..Setup::default()
    });
    let shown = pieces(&mut scripts);
    let [UiPiece::Notice { text, .. }] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert!(
        text.contains("asks for manage, which a project folder's plugin never gets"),
        "{text}"
    );
    // Its other permissions stand.
    assert!(asked(&mut scripts).ends_with(" (no reason given)"));
}

// `h7 plugin dev` on a folder that has the name of an installed plugin:
// it loads as a dev plugin, not as the home one. It never gets `manage`
// (even when plugin.toml gains it after `plugin dev` checked the folder),
// and the host is asked about its other permissions as the dev folder's
// (which never shares the home plugin's trust or grants).
#[test]
fn a_dev_folder_never_gets_manage_and_asks_as_itself() {
    let home = tempfile::tempdir().unwrap();
    plugin(home.path(), &manifest("presence = true"), CODE);
    let code = tempfile::tempdir().unwrap();
    plugin(
        code.path(),
        &manifest("manage = \"installs things\"\npresence = true"),
        CODE,
    );
    let dev = code.path().join("shower");
    let seen: Arc<Mutex<Vec<h7_lua::PluginId>>> = Arc::default();
    let presence = Arc::new(FakePresence::default());
    let mut access = presence.access();
    let (log, inner) = (seen.clone(), access.allowed.clone());
    access.allowed = Arc::new(move |p: &h7_lua::PluginId| {
        log.lock().unwrap().push(p.clone());
        inner(p)
    });
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.path().to_path_buf()],
        dev: vec![dev.clone()],
        presence: Some(access),
        ..Setup::default()
    });
    let shown = pieces(&mut scripts);
    let [UiPiece::Notice { text, .. }] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert!(
        text.contains("asks for manage, which a dev plugin never gets"),
        "{text}"
    );
    assert!(scripts.run_command("show", "", None));
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty());
    assert!(
        (seen.iter()).all(|p| p.origin == h7_lua::Origin::Dev(dev.clone())),
        "{seen:?}"
    );
}

#[test]
fn a_long_reason_is_cut_to_one_short_line() {
    let dir = tempfile::tempdir().unwrap();
    let long = "a".repeat(200);
    plugin(
        dir.path(),
        &manifest(&format!("presence = \"\"\"{long}\nsecond line\"\"\"")),
        CODE,
    );
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    let title = asked(&mut scripts);
    assert!(!title.contains('\n'), "{title}");
    assert!(
        title.ends_with(&format!("(why: {}...)", "a".repeat(80))),
        "{title}"
    );
}

/// Loads `dir` and returns the notices it showed and the plugin's
/// permissions line in its health checks.
fn schema_1(dir: &Path, name: &str) -> (Vec<String>, Vec<String>) {
    let (mut scripts, _) = load(Setup {
        dirs: vec![dir.to_path_buf()],
        ..Setup::default()
    });
    let notices = (pieces(&mut scripts).into_iter())
        .filter_map(|p| match p {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    let permissions = (scripts.health(name).unwrap().iter())
        .map(h7_lua::Check::line)
        .filter(|l| l.contains("permissions:"))
        .collect();
    (notices, permissions)
}

fn left_out(notices: &[String]) {
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(
        notices
            .iter()
            .any(|n| n.starts_with("prober: index is not a permission")),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|n| n.starts_with("prober: network needs a schema-2 plugin.toml")),
        "{notices:?}"
    );
}

const PROBER: &str = "--! permissions: presence, index, network\nreturn {}\n";

#[test]
fn a_loose_scripts_unknown_permissions_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("prober.luau"), PROBER).unwrap();
    let (notices, permissions) = schema_1(dir.path(), "prober");
    left_out(&notices);
    assert_eq!(permissions, ["ok    permissions: presence"]);
}

#[test]
fn a_schema_1_folders_unknown_permissions_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("prober");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "name = \"prober\"\nversion = \"0.1.0\"\ndescription = \"x\"\nauthor = \"x\"\nrequires = []\nmin_h7 = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(plugin.join("init.luau"), PROBER).unwrap();
    let (notices, permissions) = schema_1(dir.path(), "prober");
    left_out(&notices);
    assert_eq!(permissions, ["ok    permissions: presence"]);
}

// The compare dropped names that are not programs, so `git, -helper`
// matched a manifest's `git` and nothing was said.
#[test]
fn a_bad_program_on_the_header_is_a_disagreement() {
    let run = "run = { programs = [\"git\"], why = \"x\" }";
    for (header, said) in [("git", false), ("git, -helper", true)] {
        let dir = tempfile::tempdir().unwrap();
        plugin(
            dir.path(),
            &manifest(run),
            &format!("--! permissions: run\n--! run: {header}\n{CODE}"),
        );
        let (mut scripts, _) = load(Setup {
            dirs: vec![dir.path().to_path_buf()],
            ..Setup::default()
        });
        let shown = pieces(&mut scripts);
        let mismatch = shown.iter().any(|p| {
            matches!(p, UiPiece::Notice { text, .. } if text.starts_with("h7/header_mismatch:"))
        });
        assert_eq!(mismatch, said, "{header}: {shown:?}");
    }
}

/// A schema-1 header of 300 names H7 does not have.
fn many_bad() -> String {
    let names: Vec<String> = (0..300).map(|i| format!("bad{i}")).collect();
    format!(
        "--! permissions: presence, {}\nreturn {{}}\n",
        names.join(", ")
    )
}

fn capped(notices: &[String]) {
    assert_eq!(notices.len(), 6, "{notices:?}");
    assert!(
        notices[..5].iter().all(|n| n.ends_with("(left out)")),
        "{notices:?}"
    );
    assert_eq!(notices[5], "prober: 295 more --! names left out");
}

#[test]
fn a_loose_scripts_left_out_notices_are_capped() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("prober.luau"), many_bad()).unwrap();
    let (notices, permissions) = schema_1(dir.path(), "prober");
    capped(&notices);
    assert_eq!(permissions, ["ok    permissions: presence"]);
}

#[test]
fn a_schema_1_folders_left_out_notices_are_capped() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("prober");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "name = \"prober\"\nversion = \"0.1.0\"\ndescription = \"x\"\nauthor = \"x\"\nrequires = []\nmin_h7 = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(plugin.join("init.luau"), many_bad()).unwrap();
    let (notices, permissions) = schema_1(dir.path(), "prober");
    capped(&notices);
    assert_eq!(permissions, ["ok    permissions: presence"]);
}

/// The `--!` header cases h7-manifest and scripts/registry.py check too.
#[test]
fn header_words_match_the_manifest_reader() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/fixtures/header-words.json");
    let cases: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    for case in cases["cases"].as_array().unwrap() {
        let rest = case[0].as_str().unwrap();
        let words: std::collections::BTreeSet<String> = (case[1].as_array().unwrap().iter())
            .map(|w| w.as_str().unwrap().to_string())
            .collect();
        let permissions = h7_lua::declared(&format!("--! permissions:{rest}\nreturn {{}}\n"));
        assert_eq!(permissions, words, "{rest:?}");
        let runs = h7_lua::declared_runs(&format!("--! run:{rest}\nreturn {{}}\n"));
        let programs = (words.iter())
            .filter(|w| h7_manifest::program_name(w))
            .cloned()
            .collect();
        assert_eq!(runs, programs, "{rest:?}");
    }
}

/// A schema-1 folder whose two files repeat the same bad names.
fn two_modules(dir: &Path, header: &str) {
    let plugin = dir.join("prober");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("init.luau"),
        format!("{header}local words = h7.require(\"prober/words\")\nreturn {{}}\n"),
    )
    .unwrap();
    fs::write(plugin.join("words.luau"), format!("{header}return {{}}\n")).unwrap();
}

#[test]
fn left_out_notices_are_said_once_per_plugin() {
    let dir = tempfile::tempdir().unwrap();
    two_modules(dir.path(), "--! permissions: presence, index, network\n");
    let (notices, permissions) = schema_1(dir.path(), "prober");
    left_out(&notices);
    assert_eq!(permissions, ["ok    permissions: presence"]);
}

#[test]
fn left_out_notices_are_capped_per_plugin() {
    let dir = tempfile::tempdir().unwrap();
    two_modules(dir.path(), &many_bad().replace("return {}\n", ""));
    let (notices, _) = schema_1(dir.path(), "prober");
    capped(&notices);
}

// `-helper` was taken before: now it is left out, and said so.
#[test]
fn a_run_name_that_is_not_a_program_is_left_out_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("prober.luau"),
        "--! permissions: run\n--! run: git, -helper\nreturn {}\n",
    )
    .unwrap();
    let (notices, _) = schema_1(dir.path(), "prober");
    assert_eq!(
        notices,
        [
            "prober: run: \"-helper\" is not a program name: a bare name that starts with a letter, digit or _ (left out)"
        ]
    );
}

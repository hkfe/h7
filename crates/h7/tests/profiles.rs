#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Profiles and registries end to end: the real `h7` binary, local bare git
//! repositories as registries, plugin sources and profile remotes. No network.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use h7_profile::index::IndexEntry;
use h7_profile::test_support::{Repo, entry_for, git_envs, have_git, plugin_repo, registry_repo};
use h7_protocol::plugin::PermissionSet;

/// The binary under `home`, with isolated git and no terminal.
fn h7(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7"));
    command
        .env("H7_HOME", home)
        .env_remove("H7_SERVER_EXE")
        .env_remove("H7_GIT")
        .stdin(Stdio::null());
    for (key, value) in git_envs() {
        command.env(key, value);
    }
    command
}

struct ServerGuard<'a>(&'a Path);

impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        let _ = h7(self.0).args(["server", "stop"]).output();
    }
}

fn run(home: &Path, args: &[&str]) -> Output {
    h7(home).args(args).output().unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn ok(home: &Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(output.status.success(), "h7 {args:?}\n{}", text(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

const INIT: &str = "h7.command({ name = \"hello\", description = \"says hello\" }, function(_, ctx) ctx.notice(\"hello\") end)\n";
const MANIFEST: &str =
    "[plugin]\ndescription = \"Says hello\"\n\n[permissions]\nexec = [\"git\"]\n";

/// A plugin source and a registry listing it.
fn fixtures() -> (Repo, Repo, IndexEntry) {
    let (source, commit) = plugin_repo("", INIT, Some(MANIFEST));
    let perms = PermissionSet {
        exec: vec!["git".into()],
        ..Default::default()
    };
    let entry = entry_for("hello", &source, "", "1.0.0", &commit, perms);
    let registry = registry_repo(std::slice::from_ref(&entry));
    (source, registry, entry)
}

#[test]
fn install_from_a_local_registry_then_approve() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (_source, registry, _entry) = fixtures();
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _server = ServerGuard(home);

    ok(home, &["registry", "remove", "default"]);
    ok(
        home,
        &[
            "registry",
            "add",
            "local",
            &registry.url(),
            "--path",
            "h7-plugins",
        ],
    );
    let found = ok(home, &["plugin", "search", "hello"]);
    assert!(found.contains("local/hello  1.0.0"), "{found}");
    assert!(found.contains("asks to: run git"), "{found}");

    let installed = ok(home, &["plugin", "install", "hello"]);
    assert!(installed.contains("installed hello 1.0.0"), "{installed}");
    assert!(installed.contains("h7 plugin approve hello"), "{installed}");
    let list = ok(home, &["plugin", "list"]);
    assert!(list.contains("needs_approval"), "{list}");

    ok(home, &["plugin", "approve", "hello", "--yes"]);
    let list = ok(home, &["plugin", "list"]);
    assert!(
        list.lines()
            .any(|l| l.starts_with("hello") && l.contains("loaded")),
        "{list}"
    );
    assert!(
        home.join("plugins")
            .join("hello")
            .join(".h7-installed")
            .is_file()
    );
    let lock = std::fs::read_to_string(home.join("plugins.lock")).unwrap();
    assert!(lock.contains("[plugins.hello]"), "{lock}");
}

#[test]
fn a_tampered_index_installs_nothing() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (_source, _registry, mut entry) = fixtures();
    entry.versions[0].sha256 = "0".repeat(64);
    let registry = registry_repo(&[entry]);
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ok(home, &["registry", "remove", "default"]);
    ok(
        home,
        &[
            "registry",
            "add",
            "local",
            &registry.url(),
            "--path",
            "h7-plugins",
        ],
    );
    let output = run(home, &["plugin", "install", "hello"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(
        text(&output).contains("checksum mismatch"),
        "{}",
        text(&output)
    );
    assert!(!home.join("plugins").join("hello").exists());
}

#[test]
fn registry_entry_prints_a_valid_entry() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (source, _registry, entry) = fixtures();
    let home = tempfile::tempdir().unwrap();
    let commit = entry.versions[0].commit.clone();
    let printed = ok(
        home.path(),
        &[
            "registry",
            "entry",
            "hello",
            &source.url(),
            &commit,
            "--version",
            "1.0.0",
        ],
    );
    let parsed: IndexEntry = toml::from_str(&printed).unwrap();
    assert_eq!(parsed.versions[0].sha256, entry.versions[0].sha256);
    assert_eq!(
        parsed.versions[0].permissions,
        entry.versions[0].permissions
    );
    assert_eq!(parsed.description, "Says hello", "from plugin.toml");
}

#[test]
fn update_asks_again_for_new_permissions_and_remove_forgets_the_approval() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let source = Repo::new();
    source.write("init.luau", INIT);
    let c1 = source.commit("1.0.0");
    source.write("plugin.toml", MANIFEST);
    let c2 = source.commit("1.1.0");
    let mut entry = entry_for("hello", &source, "", "1.0.0", &c1, PermissionSet::default());
    let perms = PermissionSet {
        exec: vec!["git".into()],
        ..Default::default()
    };
    let newer = entry_for("hello", &source, "", "1.1.0", &c2, perms);
    let v1_only = registry_repo(std::slice::from_ref(&entry));
    entry.versions.push(newer.versions[0].clone());

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _server = ServerGuard(home);
    ok(home, &["registry", "remove", "default"]);
    ok(
        home,
        &[
            "registry",
            "add",
            "local",
            &v1_only.url(),
            "--path",
            "h7-plugins",
        ],
    );
    ok(home, &["plugin", "install", "hello"]);
    assert!(
        ok(home, &["plugin", "list"]).contains("loaded"),
        "1.0.0 asks for nothing"
    );

    // The registry gains 1.1.0; nothing changes until the user fetches and updates.
    v1_only.write(
        "h7-plugins/plugins/hello.toml",
        &toml::to_string(&entry).unwrap(),
    );
    v1_only.commit("1.1.0");
    assert!(ok(home, &["plugin", "update"]).contains("up to date"));
    ok(home, &["registry", "update"]);
    let updated = ok(home, &["plugin", "update"]);
    assert!(updated.contains("hello: 1.0.0 -> 1.1.0"), "{updated}");
    assert!(updated.contains("now asks to: run git"), "{updated}");
    assert!(ok(home, &["plugin", "list"]).contains("needs_approval"));
    ok(home, &["plugin", "approve", "hello", "--yes"]);

    let removed = ok(home, &["plugin", "remove", "hello"]);
    assert!(removed.contains("removed hello"), "{removed}");
    assert!(!home.join("plugins").join("hello").exists());
    let approvals = std::fs::read_to_string(home.join("plugins.json")).unwrap();
    assert!(
        !approvals.contains("\"hello\":"),
        "approval forgotten: {approvals}"
    );
}

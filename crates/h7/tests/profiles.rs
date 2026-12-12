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

/// The milestone's proof: one profile, two machines, approvals never shared.
#[test]
fn a_profile_moves_to_a_second_home_and_permissions_are_asked_again() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (_source, registry, entry) = fixtures();
    let (_remote_dir, remote) = h7_profile::test_support::bare_repo();
    let remote_url = h7_profile::test_support::file_url(&remote);

    // Machine A: registry, profile, install, approve, push.
    let a_dir = tempfile::tempdir().unwrap();
    let a = a_dir.path();
    let _server_a = ServerGuard(a);
    ok(a, &["registry", "remove", "default"]);
    ok(
        a,
        &[
            "registry",
            "add",
            "local",
            &registry.url(),
            "--path",
            "h7-plugins",
        ],
    );
    ok(a, &["profile", "init"]);
    assert!(
        a.join("profile").join("registries.toml").is_file(),
        "migrated"
    );
    ok(a, &["plugin", "install", "hello"]);
    ok(a, &["plugin", "approve", "hello", "--yes"]);
    assert!(a.join("plugins.json").is_file());
    let a_profile = a.join("profile");
    let git = h7_profile::test_support::git();
    git.run(
        Some(&a_profile),
        ["remote", "add", "origin", remote_url.as_str()],
    )
    .unwrap();
    ok(a, &["profile", "push", "-m", "first"]);
    let committed = git
        .run_text(Some(&remote), ["ls-tree", "-r", "--name-only", "main"])
        .unwrap();
    assert!(
        committed.lines().any(|l| l == "plugins.lock"),
        "{committed}"
    );
    assert!(committed.lines().any(|l| l == ".gitignore"), "{committed}");
    assert!(
        !committed.contains("plugins/hello/"),
        "installed code is fetched, not committed: {committed}"
    );
    assert!(
        !committed.contains("plugins.json"),
        "approvals never travel: {committed}"
    );

    // Machine B: clone, sync, approve again.
    let b_dir = tempfile::tempdir().unwrap();
    let b = b_dir.path();
    let _server_b = ServerGuard(b);
    let cloned = ok(b, &["profile", "clone", &remote_url]);
    assert!(cloned.contains("h7 plugin sync"), "{cloned}");
    let synced = ok(b, &["plugin", "sync"]);
    assert!(synced.contains("installed hello 1.0.0"), "{synced}");
    assert!(synced.contains("h7 plugin approve hello"), "{synced}");
    let installed = b.join("profile").join("plugins").join("hello");
    let marker = std::fs::read_to_string(installed.join(".h7-installed")).unwrap();
    assert_eq!(marker.trim(), entry.versions[0].sha256);
    assert!(
        ok(b, &["plugin", "list"]).contains("needs_approval"),
        "not approved on B yet"
    );
    let b_approvals = std::fs::read_to_string(b.join("plugins.json")).unwrap_or_default();
    assert!(!b_approvals.contains("\"hello\":"), "{b_approvals}");
    ok(b, &["plugin", "approve", "hello", "--yes"]);
    let list = ok(b, &["plugin", "list"]);
    assert!(
        list.lines()
            .any(|l| l.starts_with("hello") && l.contains("loaded")),
        "{list}"
    );
    let status = ok(b, &["profile", "status"]);
    assert!(status.contains("hello 1.0.0  installed"), "{status}");
    assert!(status.contains("0 ahead, 0 behind"), "{status}");

    // A removes it; B pulls, syncs, and the folder goes.
    ok(a, &["plugin", "remove", "hello"]);
    ok(a, &["profile", "push"]);
    let pulled = ok(b, &["profile", "pull"]);
    assert!(pulled.contains("removed hello"), "{pulled}");
    let push = run(b, &["profile", "push"]);
    assert!(
        !push.status.success(),
        "unlisted folder would be committed: {}",
        text(&push)
    );
    let synced = ok(b, &["plugin", "sync"]);
    assert!(synced.contains("removed hello"), "{synced}");
    assert!(!installed.exists());
}

#[test]
fn without_git_the_error_says_what_to_install() {
    let home = tempfile::tempdir().unwrap();
    let output = h7(home.path())
        .env("H7_GIT", "h7-no-such-git-program")
        .args(["profile", "init"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("install git"), "{err}");
    assert!(!home.path().join("profile").exists());
}

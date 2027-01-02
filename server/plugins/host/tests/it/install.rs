#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use h7_errors::Coded;
use h7_plugins_host::consent::{self, Ask, Asked, BoxFuture, CHOICES, Consent};
use h7_plugins_host::packages::Folder;
use h7_plugins_host::packages::install::{InstallError, Installer, Updated};
use h7_plugins_host::packages::keys::Keys;
use h7_plugins_host::packages::{builds, lockfile};
use h7_plugins_host::trust_card::{Checks, SANDBOXED, TrustCard};
use semver::{Version, VersionReq};

use crate::registry;

struct Yes(AtomicUsize, bool);

impl Consent for Yes {
    fn ask<'a>(&'a self, ask: Ask) -> BoxFuture<'a, bool> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert!(
            ask.question()
                .starts_with(&format!("Install {} {}", ask.name, ask.version))
        );
        let answer = self.1;
        Box::pin(async move { answer })
    }
}

fn yes() -> Yes {
    Yes(AtomicUsize::new(0), true)
}

/// The names an update moved.
fn names(done: Vec<Updated>) -> Vec<String> {
    done.into_iter().map(|u| u.name).collect()
}

/// Answers no to any question.
struct No;

impl Consent for No {
    fn ask<'a>(&'a self, _ask: Ask) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
}

/// Answers yes and keeps every question.
#[derive(Default)]
struct Record(Mutex<Vec<Ask>>);

impl Consent for Record {
    fn ask<'a>(&'a self, ask: Ask) -> BoxFuture<'a, bool> {
        self.0.lock().unwrap().push(ask);
        Box::pin(async { true })
    }
}

/// Answers yes after making a folder of the person's own at `.0`, as if
/// they made it while the prompt was open.
struct Squat(PathBuf);

impl Consent for Squat {
    fn ask<'a>(&'a self, _ask: Ask) -> BoxFuture<'a, bool> {
        std::fs::create_dir_all(&self.0).unwrap();
        std::fs::write(self.0.join("plugin.toml"), "mine").unwrap();
        Box::pin(async { true })
    }
}

fn plugin_toml(name: &str, version: &str, deps: &str) -> String {
    format!(
        "schema = 4\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"d\"\n[dependencies]\n{deps}"
    )
}

fn files(name: &str, deps: &str) -> [(&'static str, String); 2] {
    files_at(name, "1.0.0", deps)
}

fn files_at(name: &str, version: &str, deps: &str) -> [(&'static str, String); 2] {
    [
        ("plugin.toml", plugin_toml(name, version, deps)),
        ("src/init.luau", String::new()),
    ]
}

/// A lock that names `git` 1.0.0 from the registry.
fn lock_naming_git(home: &Path) {
    let mut lock = lockfile::read(home).unwrap();
    lock.plugins.insert(
        "git".into(),
        lockfile::Entry {
            version: "1.0.0".into(),
            hash: String::new(),
            source: "registry".into(),
            requires: Vec::new(),
            other: Default::default(),
        },
    );
    lockfile::write(home, &lock).unwrap();
}

fn installer(reg: &Path, home: &Path, keys: Keys) -> Installer {
    Installer::new(
        home,
        Arc::new(Folder::new(reg)),
        keys,
        Version::new(0, 6, 0),
    )
}

fn git_and_manager_registry(reg: &Path) -> registry::Registry {
    registry::Registry::new(reg)
        .add("git", "1.0.0", &[], &files("git", ""))
        .add(
            "manager",
            "1.0.0",
            &[("git", "^1")],
            &files("manager", "git = \"^1\""),
        )
}

fn git_and_manager(reg: &Path) -> Keys {
    git_and_manager_registry(reg).write()
}

#[tokio::test]
async fn install_fetches_verifies_asks_once_and_installs_dependencies_first() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    let yes = yes();
    let done = inst
        .install("manager", &VersionReq::STAR, &yes)
        .await
        .unwrap();
    assert_eq!(
        done,
        [
            ("git".to_string(), Version::new(1, 0, 0)),
            ("manager".to_string(), Version::new(1, 0, 0))
        ]
    );
    assert_eq!(yes.0.load(Ordering::SeqCst), 1);
    assert!(home.path().join("plugins/manager/plugin.toml").is_file());
    assert!(home.path().join("plugins/git/src/init.luau").is_file());
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["manager"].other["explicit"], true);
    assert_eq!(lock.plugins["git"].other["explicit"], false);
    assert_eq!(lock.plugins["git"].other["tier"], "community");
    assert_eq!(lock.plugins["manager"].requires, ["git".to_string()]);
    assert!(!home.path().join("plugins/.staging").exists());
}

#[tokio::test]
async fn a_registry_with_only_the_old_index_name_still_installs() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = git_and_manager(reg.path());
    for (new, old) in [
        ("marketplace.json", "index.json"),
        ("marketplace.json.sig", "index.json.sig"),
    ] {
        std::fs::rename(reg.path().join(new), reg.path().join(old)).unwrap();
    }
    let inst = installer(reg.path(), home.path(), keys);
    let done = inst
        .install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    assert_eq!(done, [("git".to_string(), Version::new(1, 0, 0))]);
    assert!(home.path().join("plugins/git/plugin.toml").is_file());
}

#[tokio::test]
async fn a_declined_install_writes_nothing() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add("git", "1.0.0", &[], &files("git", ""))
        .write();
    let no = Yes(AtomicUsize::new(0), false);
    let err = installer(reg.path(), home.path(), keys)
        .install("git", &VersionReq::STAR, &no)
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::Declined { .. }), "{err}");
    assert_eq!(err.code(), "h7/plugin_declined");
    assert!(err.next_step().is_some());
    assert_eq!(no.0.load(Ordering::SeqCst), 1);
    assert!(!home.path().join("plugins/git").exists());
    assert!(!home.path().join("plugins/lock.json").exists());
}

#[tokio::test]
async fn a_tampered_build_is_refused_and_nothing_is_written() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add("git", "1.0.0", &[], &files("git", ""))
        .write();
    registry::tamper(reg.path(), "git", "1.0.0");
    let yes = yes();
    let err = installer(reg.path(), home.path(), keys)
        .install("git", &VersionReq::STAR, &yes)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/plugin_install");
    assert!(
        err.to_string().contains("h7/registry_signature") || err.to_string().contains("sha256"),
        "{err}"
    );
    assert_eq!(yes.0.load(Ordering::SeqCst), 0, "refused before asking");
    assert!(!home.path().join("plugins/git").exists());
}

#[tokio::test]
async fn remove_refuses_a_required_plugin_and_removes_a_leaf() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    inst.install("manager", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let err = inst.remove("git").unwrap_err();
    assert!(err.to_string().contains("manager"), "{err}");
    assert_eq!(err.code(), "h7/plugin_install");
    assert!(home.path().join("plugins/git").is_dir());
    inst.remove("manager").unwrap();
    assert!(!home.path().join("plugins/manager").exists());
    assert!(!inst.installed().unwrap().plugins.contains_key("manager"));
    let err = inst.remove("nope").unwrap_err();
    assert!(matches!(err, InstallError::Unknown { .. }), "{err}");
    assert_eq!(err.code(), "h7/plugin_unknown");
}

#[tokio::test]
async fn an_interrupted_swap_is_finished_by_new() {
    let home = tempfile::tempdir().unwrap();
    let trash = home.path().join("plugins/.trash/git");
    std::fs::create_dir_all(&trash).unwrap();
    std::fs::write(trash.join("plugin.toml"), "x").unwrap();
    std::fs::create_dir_all(home.path().join("plugins/.staging/git")).unwrap();
    // An update that crashed before it wrote the lock: git is still named.
    lock_naming_git(home.path());
    let reg = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path()).write();
    let _ = installer(reg.path(), home.path(), keys);
    assert!(
        home.path().join("plugins/git/plugin.toml").is_file(),
        "the old folder is put back"
    );
    assert!(!home.path().join("plugins/.staging").exists());
    assert!(!home.path().join("plugins/.trash").exists());
}

#[tokio::test]
async fn a_remove_that_crashed_after_writing_the_lock_stays_removed() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    // remove: the folder moved aside and the lock written, then a crash.
    let trash = home.path().join("plugins/.trash/git");
    std::fs::create_dir_all(trash.parent().unwrap()).unwrap();
    std::fs::rename(home.path().join("plugins/git"), &trash).unwrap();
    let mut lock = inst.installed().unwrap();
    lock.plugins.remove("git");
    lockfile::write(home.path(), &lock).unwrap();
    drop(inst);
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    assert!(
        !home.path().join("plugins/git").exists(),
        "not brought back as a plugin of your own"
    );
    assert!(!home.path().join("plugins/.trash").exists());
    // So it installs again from the registry.
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    assert!(inst.installed().unwrap().plugins.contains_key("git"));
}

#[tokio::test]
async fn installing_a_name_the_registry_lacks_is_unknown_and_asks_nothing() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    let yes = yes();
    let err = inst
        .install("nope", &VersionReq::STAR, &yes)
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::Unknown { .. }), "{err}");
    assert_eq!(err.code(), "h7/plugin_unknown");
    assert_eq!(yes.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn installing_an_incompatible_plugin_gives_the_registry_reason_and_asks_nothing() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = git_and_manager_registry(reg.path())
        .incompatible("git", "0.6.0", "uses the 0.5 sessions API")
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let asked = yes();
    let err = inst
        .install("git", &VersionReq::STAR, &asked)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, InstallError::Incompatible { name, why }
            if name == "git" && why == "uses the 0.5 sessions API"),
        "{err}"
    );
    assert_eq!(err.code().as_str(), "h7/plugin_incompatible");
    assert_eq!(
        err.to_string(),
        "git does not start on this H7: uses the 0.5 sessions API"
    );
    assert_eq!(asked.0.load(Ordering::SeqCst), 0);
    assert!(!home.path().join("plugins/git").exists());
    // A plugin that needs it cannot bring it in either.
    let err = inst
        .install("manager", &VersionReq::STAR, &asked)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("uses the 0.5 sessions API"),
        "{err}"
    );
    assert_eq!(asked.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn update_passes_over_an_incompatible_plugin_and_naming_it_says_why() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let r = git_and_manager_registry(reg.path());
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    r.add("git", "1.1.0", &[], &files_at("git", "1.1.0", ""))
        .incompatible("git", "0.6.0", "replaced by the threads list in clients")
        .write();
    let asked = yes();
    assert!(inst.update(None, &asked).await.unwrap().is_empty());
    assert_eq!(asked.0.load(Ordering::SeqCst), 0);
    let err = inst.update(Some("git"), &asked).await.unwrap_err();
    assert!(
        matches!(&err, InstallError::Incompatible { why, .. }
            if why == "replaced by the threads list in clients"),
        "{err}"
    );
    assert_eq!(inst.installed().unwrap().plugins["git"].version, "1.0.0");
}

#[tokio::test]
async fn the_question_gives_each_dependency_its_tier() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    let record = Record::default();
    inst.install("manager", &VersionReq::STAR, &record)
        .await
        .unwrap();
    let asks = record.0.lock().unwrap();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].name, "manager");
    assert_eq!(asks[0].dependencies, ["git 1.0.0 (community)".to_string()]);
}

#[tokio::test]
async fn a_failure_after_a_dependency_was_placed_says_what_stayed() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    let squat = Squat(home.path().join("plugins/manager"));
    let err = inst
        .install("manager", &VersionReq::STAR, &squat)
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::Partial { .. }), "{err}");
    assert_eq!(err.code(), "h7/plugin_install");
    let next = err.next_step().unwrap();
    assert!(next.contains("git 1.0.0"), "{next}");
    assert!(!next.contains("nothing was changed"), "{next}");
    assert!(inst.installed().unwrap().plugins.contains_key("git"));
    assert!(!inst.installed().unwrap().plugins.contains_key("manager"));
}

#[tokio::test]
async fn update_replaces_the_folder_and_keeps_explicit() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let r = git_and_manager_registry(reg.path());
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("manager", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let r = r.add(
        "manager",
        "1.1.0",
        &[("git", "^1")],
        &files_at("manager", "1.1.0", "git = \"^1\""),
    );
    r.write();
    let done = names(inst.update(None, &yes()).await.unwrap());
    assert!(done.contains(&"manager".to_string()), "{done:?}");
    let toml = std::fs::read_to_string(home.path().join("plugins/manager/plugin.toml")).unwrap();
    assert!(toml.contains("version = \"1.1.0\""), "{toml}");
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["manager"].version, "1.1.0");
    assert_eq!(lock.plugins["manager"].other["explicit"], true);
    assert_eq!(lock.plugins["git"].other["explicit"], false);
    assert!(!home.path().join("plugins/.trash").exists());
    assert!(!home.path().join("plugins/.staging").exists());
}

#[tokio::test]
async fn updating_a_dependency_by_name_keeps_it_a_dependency() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let r = git_and_manager_registry(reg.path());
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("manager", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let r = r.add("git", "1.1.0", &[], &files_at("git", "1.1.0", ""));
    r.write();
    assert_eq!(
        names(inst.update(Some("git"), &yes()).await.unwrap()),
        ["git".to_string()]
    );
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["git"].version, "1.1.0");
    assert_eq!(lock.plugins["git"].other["explicit"], false);
}

#[tokio::test]
async fn update_of_everything_leaves_a_pinned_plugin_alone() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let r = git_and_manager_registry(reg.path());
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let mut lock = inst.installed().unwrap();
    let git = lock.plugins.get_mut("git").unwrap();
    git.set_pin(Some("1.0.0"));
    lockfile::write(home.path(), &lock).unwrap();
    let r = r.add("git", "1.1.0", &[], &files_at("git", "1.1.0", ""));
    r.write();
    let again = yes();
    assert!(inst.update(None, &again).await.unwrap().is_empty());
    assert_eq!(again.0.load(Ordering::SeqCst), 0);
    assert_eq!(inst.installed().unwrap().plugins["git"].version, "1.0.0");
}

#[tokio::test]
async fn a_pin_holds_a_plugin_until_it_is_unpinned() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let r = git_and_manager_registry(reg.path());
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    assert_eq!(inst.pin("git", None).unwrap(), "1.0.0");
    assert_eq!(
        inst.installed().unwrap().plugins["git"].pinned(),
        Some("1.0.0")
    );
    let r = r.add("git", "1.1.0", &[], &files_at("git", "1.1.0", ""));
    r.write();
    // Neither updating everything nor naming it moves it.
    assert!(inst.update(None, &yes()).await.unwrap().is_empty());
    assert!(inst.update(Some("git"), &yes()).await.unwrap().is_empty());
    assert_eq!(inst.installed().unwrap().plugins["git"].version, "1.0.0");
    inst.unpin("git").unwrap();
    assert_eq!(inst.installed().unwrap().plugins["git"].pinned(), None);
    // Unpinning again changes nothing.
    inst.unpin("git").unwrap();
    assert_eq!(names(inst.update(None, &yes()).await.unwrap()), ["git"]);
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["git"].version, "1.1.0");
    assert_eq!(lock.plugins["git"].pinned(), None);
}

#[tokio::test]
async fn a_pin_names_the_installed_version_or_is_refused() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let err = inst.pin("git", Some("2.0.0")).unwrap_err();
    assert!(matches!(err, InstallError::NotThatVersion { .. }), "{err}");
    assert_eq!(err.code(), "h7/bad_argument");
    assert_eq!(err.to_string(), "git 1.0.0 is installed, not 2.0.0");
    assert_eq!(inst.installed().unwrap().plugins["git"].pinned(), None);
    assert_eq!(inst.pin("git", Some("v1.0.0")).unwrap(), "1.0.0");
    let err = inst.pin("nope", None).unwrap_err();
    assert!(matches!(err, InstallError::Unknown { .. }), "{err}");
    let err = inst.unpin("nope").unwrap_err();
    assert!(matches!(err, InstallError::Unknown { .. }), "{err}");
    // A default follows this H7's own version: it is never pinned.
    let mut lock = inst.installed().unwrap();
    let git = lock.plugins.get_mut("git").unwrap();
    git.source = lockfile::FROM_DEFAULTS.into();
    git.set_pin(None);
    lockfile::write(home.path(), &lock).unwrap();
    let err = inst.pin("git", None).unwrap_err();
    assert!(matches!(err, InstallError::NotPinnable { .. }), "{err}");
    assert_eq!(err.code(), "h7/bad_argument");
    assert_eq!(inst.installed().unwrap().plugins["git"].pinned(), None);
}

#[tokio::test]
async fn installing_a_pinned_plugin_keeps_the_pin_true() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let r = git_and_manager_registry(reg.path());
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    inst.pin("git", None).unwrap();
    let r = r.add("git", "1.1.0", &[], &files_at("git", "1.1.0", ""));
    r.write();
    // With no version, an install passes over a pinned plugin, as update
    // does.
    assert!(
        (inst.install("git", &VersionReq::STAR, &yes()).await)
            .unwrap()
            .is_empty()
    );
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["git"].version, "1.0.0");
    assert_eq!(lock.plugins["git"].pinned(), Some("1.0.0"));
    // Asked for by version, it moves and is held where it went. A file
    // replace alone keeps the old pin (the lockfile tests cover that).
    let req = VersionReq::parse("=1.1.0").unwrap();
    inst.install("git", &req, &yes()).await.unwrap();
    let lock = inst.installed().unwrap();
    assert_eq!(lock.version, lockfile::LOCK_VERSION);
    assert_eq!(lock.plugins["git"].version, "1.1.0");
    assert_eq!(lock.plugins["git"].pinned(), Some("1.1.0"));
    let text = std::fs::read_to_string(home.path().join("plugins/lock.json")).unwrap();
    assert!(text.contains(r#""pinned": "1.1.0""#), "{text}");
}

#[tokio::test]
async fn update_of_current_plugins_asks_nothing_and_an_unknown_name_is_refused() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    inst.install("manager", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let again = yes();
    assert!(inst.update(None, &again).await.unwrap().is_empty());
    assert_eq!(again.0.load(Ordering::SeqCst), 0);
    let err = inst.update(Some("nope"), &again).await.unwrap_err();
    assert!(matches!(err, InstallError::Unknown { .. }), "{err}");
}

#[tokio::test]
async fn a_folder_of_your_own_is_never_replaced() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add("git", "1.0.0", &[], &files("git", ""))
        .write();
    let mine = home.path().join("plugins/git");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("plugin.toml"), "mine").unwrap();
    let err = installer(reg.path(), home.path(), keys)
        .install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/plugin_install");
    assert_eq!(
        std::fs::read_to_string(mine.join("plugin.toml")).unwrap(),
        "mine"
    );
}

#[test]
fn the_question_names_the_tier_the_tools_and_the_dependencies() {
    let mut ask = Ask {
        name: "manager".into(),
        version: Version::new(1, 2, 0),
        tier: "community".into(),
        tools: vec!["plugins:read".into(), "threads:write".into()],
        dependencies: vec!["git 1.0.0".into()],
        scopes: Vec::new(),
        presets: Vec::new(),
        updates: Vec::new(),
        card: None,
    };
    assert_eq!(
        ask.question(),
        "Install manager 1.2.0 (community)? It may use: plugins:read, threads:write. \
         It also installs: git 1.0.0."
    );
    ask.tools.clear();
    ask.dependencies.clear();
    assert_eq!(
        ask.question(),
        "Install manager 1.2.0 (community)? It uses no services."
    );
    // The trust card adds what the question does not say yet (plugin
    // API v3 17.3).
    ask.card = Some(TrustCard {
        authors: vec!["Ann".into()],
        verified: true,
        checks: Checks {
            scan: Some("passed".into()),
            ..Checks::default()
        },
        labels: vec![SANDBOXED.into()],
        ..TrustCard::default()
    });
    assert_eq!(
        ask.question(),
        "Install manager 1.2.0 (community)? It uses no services. \
         Author: Ann, verified. Checks: scan passed. Labels: sandboxed."
    );
    assert_eq!(CHOICES, ["install", "cancel"]);
}

#[tokio::test]
async fn the_install_question_carries_the_plugins_trust_card() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let inst = installer(reg.path(), home.path(), git_and_manager(reg.path()));
    let record = Record::default();
    inst.install("manager", &VersionReq::STAR, &record)
        .await
        .unwrap();
    let asks = record.0.lock().unwrap();
    let card = asks[0].card.as_ref().expect("a card");
    assert_eq!(
        (card.name.as_str(), card.version.as_str()),
        ("manager", "1.0.0")
    );
    assert_eq!(card.labels, [SANDBOXED]);
    assert!(!card.verified, "a community build");
    assert!(card.since.is_empty(), "an install has no diff");
    assert!(asks[0].question().ends_with(" Labels: sandboxed."));
    // The test registry checks nothing, so the lock keeps no checks.
    let lock = inst.installed().unwrap();
    assert!(!lock.plugins["manager"].other.contains_key(Checks::KEY));
}

fn asked(plugin: &str, tool: &str, why: Option<&str>) -> Asked {
    Asked {
        plugin: plugin.into(),
        tool: tool.into(),
        doc: consent::scope(tool).unwrap().def.doc.into(),
        why: why.map(str::to_string),
    }
}

#[test]
fn the_question_shows_each_install_scopes_doc_and_reason() {
    let mut ask = Ask {
        name: "dispatch".into(),
        version: Version::new(1, 0, 0),
        tier: "official".into(),
        tools: vec!["threads:create".into()],
        dependencies: Vec::new(),
        scopes: vec![asked(
            "dispatch",
            "threads:create",
            Some("a thread per task"),
        )],
        presets: Vec::new(),
        updates: Vec::new(),
        card: None,
    };
    let doc = consent::scope("threads:create").unwrap().def.doc;
    assert_eq!(
        ask.question(),
        format!(
            "Install dispatch 1.0.0 (official)? It may use: threads:create. \
             It asks for threads:create: {doc} Its reason: a thread per task."
        )
    );
    // A dependency's scope names the dependency.
    ask.scopes = vec![asked("worktrees", "git:write", None)];
    let doc = consent::scope("git:write").unwrap().def.doc;
    assert!(
        ask.question()
            .ends_with(&format!(" worktrees asks for git:write: {doc}")),
        "{}",
        ask.question()
    );
}

fn with_services(name: &str, services: &str) -> [(&'static str, String); 2] {
    [
        (
            "plugin.toml",
            format!(
                "schema = 4\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
            ),
        ),
        ("src/init.luau", String::new()),
    ]
}

/// The scopes each question asked for, as tools.
fn tools_asked(r: &Record) -> Vec<Vec<String>> {
    (r.0.lock().unwrap().iter())
        .map(|a| a.scopes.iter().map(|s| s.tool.clone()).collect())
        .collect()
}

/// A scope's calls, as the lock records them.
fn calls_of(tool: &str) -> serde_json::Value {
    consent::scope(tool).unwrap().def.methods.to_vec().into()
}

#[tokio::test]
async fn consent_to_a_plugin_that_writes_is_recorded_in_the_lock_and_can_be_taken_back() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add(
            "writer",
            "1.0.0",
            &[],
            &with_services(
                "writer",
                "files = { version = \"^1\", scopes = [\"write\"] }\n",
            ),
        )
        .add(
            "reader",
            "1.0.0",
            &[],
            &with_services(
                "reader",
                "git = { version = \"^1\", scopes = [\"read\"] }\n",
            ),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let asked = Record::default();
    inst.install("writer", &VersionReq::STAR, &asked)
        .await
        .unwrap();
    inst.install("reader", &VersionReq::STAR, &asked)
        .await
        .unwrap();
    assert_eq!(
        tools_asked(&asked),
        [vec!["files:write".to_string()], Vec::new()]
    );
    let lock = inst.installed().unwrap();
    assert_eq!(
        lock.plugins["writer"].other["consented"]["files:write"],
        calls_of("files:write")
    );
    assert!(!lock.plugins["reader"].other.contains_key("consented"));

    inst.read_only("writer").unwrap();
    let lock = inst.installed().unwrap();
    assert!(lock.plugins["writer"].consented().is_empty());
    let unknown = inst.read_only("nobody").unwrap_err();
    assert_eq!(unknown.code(), "h7/plugin_unknown");
}

#[tokio::test]
async fn install_asks_for_install_scopes_and_leaves_first_use_ones_for_later() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add(
            "runner",
            "1.0.0",
            &[],
            &with_services(
                "runner",
                "exec = { version = \"^1\", scopes = [\"run\"], programs = [\"npm\"] }\n\
                 git = { version = \"^1\", scopes = [\"read\", \"write\"] }\n",
            ),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let asked = Record::default();
    inst.install("runner", &VersionReq::STAR, &asked)
        .await
        .unwrap();
    // `git:remote` (which `write` brings) is asked on first use.
    assert_eq!(
        tools_asked(&asked),
        [vec!["exec:run".to_string(), "git:write".to_string()]]
    );
    let lock = inst.installed().unwrap();
    let consented = lock.plugins["runner"].consented();
    assert_eq!(
        consented.keys().map(String::as_str).collect::<Vec<_>>(),
        ["exec:run", "git:write"]
    );

    inst.read_only("runner").unwrap();
    let lock = inst.installed().unwrap();
    let other = &lock.plugins["runner"].other;
    assert!(!other.contains_key("consented") && !other.contains_key("refused"));
}

#[tokio::test]
async fn a_plugin_that_runs_nothing_is_not_asked_to() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add(
            "reader",
            "1.0.0",
            &[],
            &with_services(
                "reader",
                "git = { version = \"^1\", scopes = [\"read\"] }\n",
            ),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let asked = Record::default();
    inst.install("reader", &VersionReq::STAR, &asked)
        .await
        .unwrap();
    assert_eq!(tools_asked(&asked), [Vec::<String>::new()]);
    let lock = inst.installed().unwrap();
    assert!(lock.plugins["reader"].consented().is_empty());
}

/// A lock with one default plugin, `dispatch`.
fn with_a_default(home: &std::path::Path) {
    let mut lock = lockfile::read(home).unwrap();
    std::fs::create_dir_all(home.join("plugins").join("dispatch")).unwrap();
    lock.plugins.insert(
        "dispatch".into(),
        lockfile::Entry {
            version: "1.0.0".into(),
            hash: String::new(),
            source: lockfile::FROM_DEFAULTS.into(),
            requires: Vec::new(),
            other: Default::default(),
        },
    );
    lockfile::write(home, &lock).unwrap();
}

#[test]
fn a_yes_at_first_use_is_recorded_as_an_install_consent() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_a_default(home.path());
    let inst = installer(reg.path(), home.path(), Keys::default());
    let run = consent::scope("exec:run").unwrap();
    inst.first_use("dispatch", &run, true).unwrap();
    let entry = &inst.installed().unwrap().plugins["dispatch"];
    assert_eq!(entry.other["consented"]["exec:run"], calls_of("exec:run"));
    assert!(entry.refused().is_empty());
}

#[test]
fn a_no_at_first_use_is_recorded_as_a_refusal() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_a_default(home.path());
    let inst = installer(reg.path(), home.path(), Keys::default());
    let remote = consent::scope("git:remote").unwrap();
    inst.first_use("dispatch", &remote, false).unwrap();
    let entry = &inst.installed().unwrap().plugins["dispatch"];
    assert_eq!(entry.other["refused"], serde_json::json!(["git:remote"]));
    assert!(entry.consented().is_empty());
    // A later yes takes the no back.
    inst.first_use("dispatch", &remote, true).unwrap();
    let entry = &inst.installed().unwrap().plugins["dispatch"];
    assert!(entry.refused().is_empty());
    assert!(entry.consented().contains_key("git:remote"));
}

#[test]
fn a_removed_default_is_listed_as_removed_and_a_registry_plugin_is_not() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut lock = lockfile::read(home.path()).unwrap();
    for (name, source) in [("themes", lockfile::FROM_DEFAULTS), ("git", "registry")] {
        std::fs::create_dir_all(home.path().join("plugins").join(name)).unwrap();
        lock.plugins.insert(
            name.into(),
            lockfile::Entry {
                version: "1.0.0".into(),
                hash: String::new(),
                source: source.into(),
                requires: Vec::new(),
                other: Default::default(),
            },
        );
    }
    lockfile::write(home.path(), &lock).unwrap();
    let inst = installer(reg.path(), home.path(), Keys::default());
    inst.remove("themes").unwrap();
    inst.remove("git").unwrap();
    let after = inst.installed().unwrap();
    assert!(after.plugins.is_empty());
    assert_eq!(after.removed, ["themes"]);
}

/// A `name` build at `version` with this manifest body after the top keys.
fn plugin_at(name: &str, version: &str, body: &str) -> [(&'static str, String); 2] {
    [
        (
            "plugin.toml",
            format!(
                "schema = 4\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"d\"\n{body}"
            ),
        ),
        ("src/init.luau", String::new()),
    ]
}

/// A `hello` build at `version` with this manifest body after the top keys.
fn hello_at(version: &str, body: &str) -> [(&'static str, String); 2] {
    plugin_at("hello", version, body)
}

/// Installs `hello` 1.0.0 with `old`, then offers 1.1.0 with `new`.
async fn hello_update(reg: &Path, home: &Path, old: &str, new: &str) -> Installer {
    let r = registry::Registry::new(reg).add("hello", "1.0.0", &[], &hello_at("1.0.0", old));
    let inst = installer(reg, home, r.write());
    inst.install("hello", &VersionReq::STAR, &Record::default())
        .await
        .unwrap();
    r.add("hello", "1.1.0", &[], &hello_at("1.1.0", new))
        .write();
    inst
}

const NET_A: &str =
    "[services]\nnet = { version = \"^1\", scopes = [\"request\"], hosts = [\"a.example\"] }\n";
const NET_AB: &str = "[services]\nnet = { version = \"^1\", scopes = [\"request\"], \
                      hosts = [\"a.example\", \"api.github.com\"] }\n";
const GIT: &str = "[services]\ngit = { version = \"^1\" }\n";

#[tokio::test]
async fn an_update_that_adds_nothing_sensitive_asks_nothing_and_lists_the_change() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let new = "[services]\ngit = { version = \"^1\" }\n\
               storage = { version = \"^1\", scopes = [\"write\"] }\n";
    let inst = hello_update(reg.path(), home.path(), GIT, new).await;
    let asked = Record::default();
    let done = inst.update(Some("hello"), &asked).await.unwrap();
    assert!(asked.0.lock().unwrap().is_empty(), "no prompt");
    assert_eq!(done.len(), 1);
    let diff = done[0].diff.as_ref().unwrap();
    assert_eq!(diff.added_scopes, ["storage:read", "storage:write"]);
    assert!(!diff.sensitive);
    let notice = done[0].notice().unwrap();
    assert!(
        notice.starts_with("updated to 1.1.0; it adds: "),
        "{notice}"
    );
    assert_eq!(inst.installed().unwrap().plugins["hello"].version, "1.1.0");
}

#[tokio::test]
async fn a_host_only_addition_asks_with_only_the_addition() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = hello_update(reg.path(), home.path(), NET_A, NET_AB).await;
    let asked = Record::default();
    inst.update(Some("hello"), &asked).await.unwrap();
    let asks = asked.0.lock().unwrap();
    assert_eq!(asks.len(), 1);
    assert_eq!(
        asks[0].question(),
        "Update hello 1.0.0 to 1.1.0 (community)? It adds: send requests to api.github.com. \
         Labels: sandboxed."
    );
    assert!(
        asks[0].scopes.is_empty(),
        "net:request was agreed to before"
    );
    assert_eq!(asks[0].updates[0].diff.added_hosts, ["api.github.com"]);
}

#[tokio::test]
async fn a_declined_update_keeps_the_installed_build() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = hello_update(reg.path(), home.path(), NET_A, NET_AB).await;
    let err = inst.update(Some("hello"), &No).await.unwrap_err();
    assert!(matches!(err, InstallError::Declined { .. }), "{err}");
    assert_eq!(inst.installed().unwrap().plugins["hello"].version, "1.0.0");
    let toml = std::fs::read_to_string(home.path().join("plugins/hello/plugin.toml")).unwrap();
    assert!(toml.contains("version = \"1.0.0\""), "{toml}");
}

#[tokio::test]
async fn adding_a_hook_point_asks_and_records_its_consent() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let new = "[services]\ngit = { version = \"^1\" }\n\
               [hooks.tool_check]\nwhy = \"Stops git push while tests fail.\"\n";
    let inst = hello_update(reg.path(), home.path(), GIT, new).await;
    let asked = Record::default();
    inst.update(Some("hello"), &asked).await.unwrap();
    assert_eq!(tools_asked(&asked), [vec!["hooks:check".to_string()]]);
    let asks = asked.0.lock().unwrap();
    let doc = consent::scope("hooks:check").unwrap().def.doc;
    assert!(
        asks[0]
            .question()
            .starts_with("Update hello 1.0.0 to 1.1.0 (community)? It adds: "),
        "{}",
        asks[0].question()
    );
    assert!(
        (asks[0].question()).contains(doc.trim_end_matches('.').get(1..).unwrap()),
        "in the scope's words: {}",
        asks[0].question()
    );
    assert!(
        (asks[0].question()).contains("Its reason: Stops git push while tests fail."),
        "with the hook point's why: {}",
        asks[0].question()
    );
    let lock = inst.installed().unwrap();
    assert!(
        lock.plugins["hello"]
            .consented()
            .contains_key("hooks:check")
    );
}

#[tokio::test]
async fn a_removed_scope_does_not_ask() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let old = "[services]\ngit = { version = \"^1\", scopes = [\"write\"] }\n";
    let inst = hello_update(reg.path(), home.path(), old, GIT).await;
    let asked = Record::default();
    let done = inst.update(Some("hello"), &asked).await.unwrap();
    assert!(
        asked.0.lock().unwrap().is_empty(),
        "a removal is never asked"
    );
    let diff = done[0].diff.as_ref().unwrap();
    assert_eq!(diff.removed_scopes, ["git:write"]);
    assert!(done[0].notice().unwrap().contains("drops: "));
}

#[tokio::test]
async fn an_update_of_a_build_that_cannot_be_read_asks_as_an_install() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = hello_update(reg.path(), home.path(), GIT, GIT).await;
    std::fs::write(home.path().join("plugins/hello/plugin.toml"), "not toml [").unwrap();
    let asked = Record::default();
    let done = inst.update(Some("hello"), &asked).await.unwrap();
    let asks = asked.0.lock().unwrap();
    assert_eq!(asks.len(), 1);
    assert!(
        asks[0].question().starts_with("Install hello 1.1.0"),
        "{}",
        asks[0].question()
    );
    assert_eq!(done[0].diff, None);
}

#[tokio::test]
async fn updating_two_plugins_words_each_as_an_update_and_leads_with_the_sensitive_one() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = registry::Registry::new(reg.path())
        .add("alpha", "1.0.0", &[], &plugin_at("alpha", "1.0.0", GIT))
        .add("beta", "1.0.0", &[], &plugin_at("beta", "1.0.0", NET_A));
    let inst = installer(reg.path(), home.path(), r.write());
    for name in ["alpha", "beta"] {
        inst.install(name, &VersionReq::STAR, &Record::default())
            .await
            .unwrap();
    }
    let alpha = "[services]\ngit = { version = \"^1\" }\n\
                 storage = { version = \"^1\", scopes = [\"write\"] }\n";
    r.add("alpha", "1.1.0", &[], &plugin_at("alpha", "1.1.0", alpha))
        .add("beta", "2.0.0", &[], &plugin_at("beta", "2.0.0", NET_AB))
        .write();
    let asked = Record::default();
    let mut done = names(inst.update(None, &asked).await.unwrap());
    done.sort();
    assert_eq!(done, ["alpha", "beta"]);
    let asks = asked.0.lock().unwrap();
    assert_eq!(asks.len(), 1);
    let q = asks[0].question();
    assert_eq!(asks[0].name, "beta", "{q}");
    assert!(
        q.starts_with("Update beta 1.0.0 to 2.0.0 (community)?"),
        "{q}"
    );
    assert!(
        q.contains("It adds: send requests to api.github.com."),
        "{q}"
    );
    assert!(
        q.contains(" alpha 1.0.0 to 1.1.0 (community) adds: "),
        "{q}"
    );
    assert!(!q.contains("It also installs"), "{q}");
    assert!(
        asks[0].dependencies.is_empty(),
        "{:?}",
        asks[0].dependencies
    );
}

#[tokio::test]
async fn a_declined_update_of_two_plugins_names_the_one_that_asked() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = registry::Registry::new(reg.path())
        .add("alpha", "1.0.0", &[], &plugin_at("alpha", "1.0.0", GIT))
        .add("beta", "1.0.0", &[], &plugin_at("beta", "1.0.0", NET_A));
    let inst = installer(reg.path(), home.path(), r.write());
    for name in ["alpha", "beta"] {
        inst.install(name, &VersionReq::STAR, &Record::default())
            .await
            .unwrap();
    }
    r.add("alpha", "1.1.0", &[], &plugin_at("alpha", "1.1.0", GIT))
        .add("beta", "2.0.0", &[], &plugin_at("beta", "2.0.0", NET_AB))
        .write();
    let err = inst.update(None, &No).await.unwrap_err();
    assert!(
        matches!(&err, InstallError::Declined { name } if name == "beta"),
        "{err}"
    );
}

/// A plugin that ships the preset `kiro`, running `program` with `args`.
fn with_preset(version: &str, program: &str, args: &str) -> Vec<(&'static str, String)> {
    vec![
        (
            "plugin.toml",
            format!(
                "schema = 4\nname = \"kiro\"\nversion = \"{version}\"\ndescription = \"d\"\n\
                 [services]\nbackends = {{ version = \"^1\", scopes = [\"preset\"] }}\n"
            ),
        ),
        ("src/init.luau", String::new()),
        (
            "backends/kiro.toml",
            format!(
                "[backend]\nid = \"kiro\"\nname = \"Kiro\"\nkind = \"cli\"\nprotocol = \"acp\"\n\
                 [install]\nprogram = \"{program}\"\nargs = {args}\n"
            ),
        ),
        (
            "models/kiro.toml",
            "[[models]]\nid = \"k1\"\nname = \"K1\"\ncontext = 1000\nmax_output = 100\n".into(),
        ),
    ]
}

#[tokio::test]
async fn a_preset_is_asked_with_its_program_and_asked_again_when_it_changes() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let keys = registry::Registry::new(reg.path())
        .add(
            "kiro",
            "1.0.0",
            &[],
            &with_preset("1.0.0", "kiro-cli", "[\"acp\"]"),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let asked = Record::default();
    inst.install("kiro", &VersionReq::STAR, &asked)
        .await
        .unwrap();
    {
        let questions = asked.0.lock().unwrap();
        let ask = &questions[0];
        assert_eq!(ask.presets.len(), 1);
        assert!(!ask.presets[0].changed);
        assert!(
            ask.question()
                .contains("kiro adds the agent Kiro (kiro), which runs `kiro-cli acp`."),
            "{}",
            ask.question()
        );
        assert!(
            ask.scopes.iter().any(|s| s.tool == "backends:preset"),
            "the scope is asked at install"
        );
    }
    let lock = inst.installed().unwrap();
    let recorded = lock.plugins["kiro"].presets();
    let hash = h7_plugins_host::backends::run_hash("kiro-cli", &["acp".to_string()]);
    assert_eq!(recorded.get("kiro"), Some(&hash));

    // The same program and arguments in a new build: not asked again.
    let keys = registry::Registry::new(reg.path())
        .add(
            "kiro",
            "1.0.0",
            &[],
            &with_preset("1.0.0", "kiro-cli", "[\"acp\"]"),
        )
        .add(
            "kiro",
            "1.1.0",
            &[],
            &with_preset("1.1.0", "kiro-cli", "[\"acp\"]"),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let again = Record::default();
    inst.update(Some("kiro"), &again).await.unwrap();
    assert!(
        again.0.lock().unwrap().is_empty(),
        "nothing new to agree to"
    );

    // Another argument asks again, and the yes records the new hash.
    let keys = registry::Registry::new(reg.path())
        .add(
            "kiro",
            "1.1.0",
            &[],
            &with_preset("1.1.0", "kiro-cli", "[\"acp\"]"),
        )
        .add(
            "kiro",
            "1.2.0",
            &[],
            &with_preset("1.2.0", "kiro-cli", "[\"acp\", \"--yolo\"]"),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let changed = Record::default();
    inst.update(Some("kiro"), &changed).await.unwrap();
    {
        let questions = changed.0.lock().unwrap();
        assert_eq!(questions.len(), 1);
        assert!(questions[0].presets[0].changed);
        // The update's diff says what now runs outside the sandbox.
        let diff = &questions[0].updates[0].diff;
        assert_eq!(diff.outside_sandbox, ["kiro-cli acp --yolo"]);
        assert!(diff.sensitive);
        assert!(
            diff.text()
                .contains("run kiro-cli acp --yolo outside the sandbox"),
            "{}",
            diff.text()
        );
        assert!(
            questions[0]
                .question()
                .contains("kiro changed the agent Kiro (kiro): it now runs `kiro-cli acp --yolo`."),
            "{}",
            questions[0].question()
        );
    }
    let lock = inst.installed().unwrap();
    let hash =
        h7_plugins_host::backends::run_hash("kiro-cli", &["acp".to_string(), "--yolo".to_string()]);
    assert_eq!(lock.plugins["kiro"].presets().get("kiro"), Some(&hash));

    // A no keeps the build it had, and its agreed hash.
    let keys = registry::Registry::new(reg.path())
        .add(
            "kiro",
            "1.2.0",
            &[],
            &with_preset("1.2.0", "kiro-cli", "[\"acp\", \"--yolo\"]"),
        )
        .add(
            "kiro",
            "1.3.0",
            &[],
            &with_preset("1.3.0", "/tmp/other", "[]"),
        )
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    assert!(inst.update(Some("kiro"), &No).await.is_err());
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["kiro"].version, "1.2.0");
    assert_eq!(lock.plugins["kiro"].presets().get("kiro"), Some(&hash));

    // Taking consent back forgets the presets too.
    inst.read_only("kiro").unwrap();
    assert!(
        inst.installed().unwrap().plugins["kiro"]
            .presets()
            .is_empty()
    );
}

#[tokio::test]
async fn a_preset_without_its_scope_is_not_installed() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut files = with_preset("1.0.0", "kiro-cli", "[]");
    files[0].1 = "schema = 4\nname = \"kiro\"\nversion = \"1.0.0\"\ndescription = \"d\"\n".into();
    let keys = registry::Registry::new(reg.path())
        .add("kiro", "1.0.0", &[], &files)
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let err = inst
        .install("kiro", &VersionReq::STAR, &yes())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("backends:preset")
            || format!("{err:?}").contains("backends:preset"),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_model_list_alone_installs_with_no_question_about_presets() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut files = with_preset("1.0.0", "kiro-cli", "[]");
    files[0].1 = "schema = 4\nname = \"kiro\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
                  [services]\nbackends = { version = \"^1\" }\n"
        .into();
    files.retain(|(path, _)| *path != "backends/kiro.toml");
    let keys = registry::Registry::new(reg.path())
        .add("kiro", "1.0.0", &[], &files)
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let asked = Record::default();
    inst.install("kiro", &VersionReq::STAR, &asked)
        .await
        .unwrap();
    let questions = asked.0.lock().unwrap();
    assert!(questions[0].presets.is_empty() && questions[0].scopes.is_empty());
    assert!(
        inst.installed().unwrap().plugins["kiro"]
            .presets()
            .is_empty()
    );
}

#[tokio::test]
async fn a_model_list_without_the_backends_service_is_not_installed() {
    let reg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut files = with_preset("1.0.0", "kiro-cli", "[]");
    files[0].1 = "schema = 4\nname = \"kiro\"\nversion = \"1.0.0\"\ndescription = \"d\"\n".into();
    files.retain(|(path, _)| *path != "backends/kiro.toml");
    let keys = registry::Registry::new(reg.path())
        .add("kiro", "1.0.0", &[], &files)
        .write();
    let inst = installer(reg.path(), home.path(), keys);
    let err = inst
        .install("kiro", &VersionReq::STAR, &yes())
        .await
        .unwrap_err();
    assert!(
        format!("{err} {err:?}").contains("backends service"),
        "{err:?}"
    );
}

// Kept builds and rollback (plugin API v3 17.1).

/// Installs `git` 1.0.0, then updates it to each of `versions` in turn.
async fn git_through(reg: &Path, home: &Path, versions: &[&str]) -> Installer {
    let mut r = registry::Registry::new(reg).add("git", "1.0.0", &[], &files("git", ""));
    let inst = installer(reg, home, r.write());
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    for v in versions {
        r = r.add("git", v, &[], &files_at("git", v, ""));
        r.write();
        assert_eq!(
            names(inst.update(Some("git"), &yes()).await.unwrap()),
            ["git"]
        );
    }
    inst
}

/// The version in the installed `git` folder's plugin.toml.
fn git_on_disk(home: &Path) -> String {
    let toml = std::fs::read_to_string(home.join("plugins/git/plugin.toml")).unwrap();
    let line = toml.lines().find(|l| l.starts_with("version")).unwrap();
    line.trim_start_matches("version = ")
        .trim_matches('"')
        .to_string()
}

fn kept_versions(home: &Path) -> Vec<String> {
    (builds::list(home, "git").into_iter())
        .map(|k| k.version)
        .collect()
}

#[tokio::test]
async fn rollback_by_hand_moves_back_one_kept_build_at_a_time() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = git_through(reg.path(), home.path(), &["1.1.0", "1.2.0", "1.3.0"]).await;
    // The last three builds are kept; 1.0.0 was pruned.
    assert_eq!(kept_versions(home.path()), ["1.1.0", "1.2.0", "1.3.0"]);
    let mut lock = inst.installed().unwrap();
    let git = lock.plugins.get_mut("git").unwrap();
    git.other.insert("note".into(), "mine".into());
    lockfile::write(home.path(), &lock).unwrap();
    let rolled = inst.rollback("git").unwrap();
    assert_eq!(
        (rolled.from.as_str(), rolled.to.as_str()),
        ("1.3.0", "1.2.0")
    );
    assert!(!rolled.pinned);
    assert_eq!(git_on_disk(home.path()), "1.2.0");
    let lock = inst.installed().unwrap();
    let git = &lock.plugins["git"];
    assert_eq!(git.version, "1.2.0");
    assert_eq!(git.other["explicit"], true);
    assert_eq!(git.other["note"], "mine");
    let kept = builds::list(home.path(), "git");
    assert_eq!(git.sha256(), Some(kept[1].sha256.as_str()));
    // Again goes back again, not forward.
    assert_eq!(inst.rollback("git").unwrap().to, "1.1.0");
    assert_eq!(git_on_disk(home.path()), "1.1.0");
    let err = inst.rollback("git").unwrap_err();
    assert!(matches!(err, InstallError::NoOlderBuild { .. }), "{err}");
    assert_eq!(err.code(), "h7/bad_argument");
    assert_eq!(git_on_disk(home.path()), "1.1.0");
    let err = inst.rollback("nope").unwrap_err();
    assert!(matches!(err, InstallError::Unknown { .. }), "{err}");
    // Only a rollback moved it back: an update moves it forward again.
    assert_eq!(
        names(inst.update(Some("git"), &yes()).await.unwrap()),
        ["git"]
    );
    assert_eq!(git_on_disk(home.path()), "1.3.0");
}

#[tokio::test]
async fn a_pinned_plugin_rolled_back_by_hand_is_held_where_it_went() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = git_through(reg.path(), home.path(), &["1.1.0"]).await;
    inst.pin("git", None).unwrap();
    inst.rollback("git").unwrap();
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["git"].version, "1.0.0");
    assert_eq!(lock.plugins["git"].pinned(), Some("1.0.0"));
}

#[tokio::test]
async fn a_rollback_puts_back_the_presets_agreed_to_for_the_old_build() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = registry::Registry::new(reg.path()).add(
        "kiro",
        "1.0.0",
        &[],
        &with_preset("1.0.0", "kiro-cli", "[\"acp\"]"),
    );
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("kiro", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    let r = r.add(
        "kiro",
        "1.1.0",
        &[],
        &with_preset("1.1.0", "kiro-cli", "[\"acp\", \"--yolo\"]"),
    );
    r.write();
    // The changed preset asks an update question, not an install one.
    inst.update(Some("kiro"), &Record::default()).await.unwrap();
    let new =
        h7_plugins_host::backends::run_hash("kiro-cli", &["acp".to_string(), "--yolo".to_string()]);
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["kiro"].presets().get("kiro"), Some(&new));
    assert_eq!(inst.rollback("kiro").unwrap().to, "1.0.0");
    let old = h7_plugins_host::backends::run_hash("kiro-cli", &["acp".to_string()]);
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["kiro"].version, "1.0.0");
    assert_eq!(lock.plugins["kiro"].presets().get("kiro"), Some(&old));
}

#[tokio::test]
async fn a_failed_update_rolls_back_and_a_second_failure_pins_the_old_version() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = git_through(reg.path(), home.path(), &["1.1.0"]).await;
    let rolled = inst.roll_back_failed("git", "1.1.0").unwrap();
    assert_eq!(
        (rolled.from.as_str(), rolled.to.as_str()),
        ("1.1.0", "1.0.0")
    );
    assert!(!rolled.pinned);
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["git"].version, "1.0.0");
    assert_eq!(lock.plugins["git"].pinned(), None);
    assert!(lock.plugins["git"].rolled_back().contains("1.1.0"));
    // Once is not a pattern: the next update tries 1.1.0 again.
    assert_eq!(names(inst.update(None, &yes()).await.unwrap()), ["git"]);
    // A failure of a version it is no longer at is refused.
    let err = inst.roll_back_failed("git", "1.0.0").unwrap_err();
    assert!(matches!(err, InstallError::Failed { .. }), "{err}");
    assert_eq!(git_on_disk(home.path()), "1.1.0");
    // The second failure of 1.1.0 pins 1.0.0, and the pin survives the
    // rollback's file replace.
    let rolled = inst.roll_back_failed("git", "1.1.0").unwrap();
    assert!(rolled.pinned);
    assert_eq!(git_on_disk(home.path()), "1.0.0");
    let lock = inst.installed().unwrap();
    assert_eq!(lock.plugins["git"].version, "1.0.0");
    assert_eq!(lock.plugins["git"].pinned(), Some("1.0.0"));
    let text = std::fs::read_to_string(home.path().join("plugins/lock.json")).unwrap();
    assert!(text.contains(r#""pinned": "1.0.0""#), "{text}");
    assert!(inst.update(None, &yes()).await.unwrap().is_empty());
    assert_eq!(git_on_disk(home.path()), "1.0.0");
    // Until the person unpins.
    inst.unpin("git").unwrap();
    assert_eq!(names(inst.update(None, &yes()).await.unwrap()), ["git"]);
}

#[tokio::test]
async fn a_build_installed_before_builds_were_kept_is_kept_when_it_is_replaced() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = registry::Registry::new(reg.path()).add("git", "1.0.0", &[], &files("git", ""));
    let inst = installer(reg.path(), home.path(), r.write());
    inst.install("git", &VersionReq::STAR, &yes())
        .await
        .unwrap();
    std::fs::remove_dir_all(builds::builds_dir(home.path())).unwrap();
    assert!(!inst.can_roll_back("git"));
    r.add("git", "1.1.0", &[], &files_at("git", "1.1.0", ""))
        .write();
    inst.update(None, &yes()).await.unwrap();
    assert_eq!(kept_versions(home.path()), ["1.0.0", "1.1.0"]);
    assert!(inst.can_roll_back("git"));
    assert_eq!(inst.rollback("git").unwrap().to, "1.0.0");
    assert_eq!(git_on_disk(home.path()), "1.0.0");
    assert!(!inst.can_roll_back("git"));
}

#[tokio::test]
async fn an_install_by_version_moves_back_and_remove_forgets_the_builds() {
    let (reg, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let inst = git_through(reg.path(), home.path(), &["1.1.0"]).await;
    // With no version, nothing moves back.
    assert!(
        (inst.install("git", &VersionReq::STAR, &yes()).await)
            .unwrap()
            .is_empty()
    );
    let req = VersionReq::parse("=1.0.0").unwrap();
    let done = inst.install("git", &req, &yes()).await.unwrap();
    assert_eq!(done, [("git".to_string(), Version::new(1, 0, 0))]);
    assert_eq!(git_on_disk(home.path()), "1.0.0");
    inst.remove("git").unwrap();
    assert!(!builds::builds_dir(home.path()).join("git").exists());
}

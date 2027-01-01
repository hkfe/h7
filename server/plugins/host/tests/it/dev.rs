#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `plugins.dev_add` and `plugins.dev_remove` (plugin API v3 16.1): `h7
//! plugin dev` loads a folder for the life of the server, it reloads on
//! change, and the folder goes when the command ends.

use crate::support;

use std::path::Path;
use std::time::Duration;

use h7_kernel::Presence;
use h7_kernel::budget::RestartPolicy;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugins::{DevAddReply, DevAddRequest, DevRemoveReply, DevRemoveRequest};
use prost::Message;
use support::{addr, fixture, start_host_dirs, until};

const SVC: &str = "h7://you/laptop/svc/plugins";

/// Copies `from` into `to`, folders and files.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let at = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &at);
        } else {
            std::fs::copy(entry.path(), at).unwrap();
        }
    }
}

fn starts(h: &support::Host, name: &str) -> usize {
    h.store
        .kinds(&addr(name))
        .iter()
        .filter(|k| *k == "plugins.started")
        .count()
}

fn method(m: &str, args: Vec<u8>) -> Call {
    Call {
        target: Some(Target::Method(m.into())),
        args,
    }
}

fn answer(reply: Reply) -> Result<Vec<u8>, String> {
    match reply.result {
        Some(reply::Result::Ok(ok)) => Ok(ok),
        Some(reply::Result::Error(e)) => Err(e.code),
        None => panic!("no result"),
    }
}

/// The plugin's name, and whether this call added the folder.
async fn add(h: &support::Host, dir: &Path) -> Result<(String, bool), String> {
    let r = DevAddRequest {
        dir: dir.display().to_string(),
    };
    let reply = support::call(&h.kernel, SVC, method("dev_add", r.encode_to_vec())).await;
    answer(reply).map(|b| {
        let r = DevAddReply::decode(b.as_slice()).unwrap();
        (r.name, r.added)
    })
}

fn hello(added: bool) -> (String, bool) {
    ("hello".into(), added)
}

async fn remove(h: &support::Host, dir: &Path) -> Result<String, String> {
    let r = DevRemoveRequest {
        dir: dir.display().to_string(),
    };
    let reply = support::call(&h.kernel, SVC, method("dev_remove", r.encode_to_vec())).await;
    answer(reply).map(|b| DevRemoveReply::decode(b.as_slice()).unwrap().name)
}

fn origin(h: &support::Host, name: &str) -> Option<String> {
    (h.host.list().into_iter())
        .find(|p| p.name == name)
        .map(|p| p.origin)
}

fn log_has(h: &support::Host, name: &str, text: &str) -> bool {
    (h.host.log(name).unwrap().iter()).any(|l| l.text.contains(text))
}

/// A host with no dev folders, and a copy of the `hello` fixture.
async fn empty() -> (support::Host, tempfile::TempDir, std::path::PathBuf) {
    let dev = tempfile::tempdir().unwrap();
    let dir = dev.path().join("hello");
    copy(&fixture("hello"), &dir);
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        Vec::new(),
        RestartPolicy::plugin(),
    )
    .await;
    (h, dev, dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_added_folder_loads_and_a_change_reloads_it() {
    let (h, _dev, dir) = empty().await;
    assert_eq!(origin(&h, "hello"), None);
    assert_eq!(add(&h, &dir).await.unwrap(), hello(true));
    until("started", || (starts(&h, "hello") == 1).then_some(())).await;
    assert_eq!(origin(&h, "hello").as_deref(), Some("dev"));
    assert!(log_has(&h, "hello", "loaded from the dev folder"));
    // Adding it again changes nothing, and says so.
    assert_eq!(add(&h, &dir).await.unwrap(), hello(false));
    // The watcher has taken its first look.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let init = dir.join("src").join("init.luau");
    let mut code = std::fs::read_to_string(&init).unwrap();
    code.push_str("\n-- changed\n");
    std::fs::write(&init, code).unwrap();
    until("a second start", || {
        (starts(&h, "hello") == 2).then_some(())
    })
    .await;
    assert!(log_has(&h, "hello", "a file changed in"));
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_folder_stops_its_plugin_and_stops_watching() {
    let (h, _dev, dir) = empty().await;
    add(&h, &dir).await.unwrap();
    until("started", || (starts(&h, "hello") == 1).then_some(())).await;
    assert_eq!(remove(&h, &dir).await.unwrap(), "hello");
    assert_eq!(origin(&h, "hello"), None, "it is not listed any more");
    assert!(!matches!(h.kernel.presence(&addr("hello")), Presence::Live));
    // A change after the remove reloads nothing.
    std::fs::write(dir.join("src").join("init.luau"), "-- changed\n").unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(starts(&h, "hello"), 1);
    // It is gone: removing it again is refused.
    assert_eq!(remove(&h, &dir).await.unwrap_err(), "h7/bad_argument");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_not_an_absolute_folder_is_refused() {
    let (h, dev, _dir) = empty().await;
    assert_eq!(
        add(&h, Path::new("relative/hello")).await.unwrap_err(),
        "h7/bad_argument"
    );
    assert_eq!(
        add(&h, &dev.path().join("missing")).await.unwrap_err(),
        "h7/bad_argument"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_folder_with_the_same_plugin_is_refused() {
    let (h, dev, dir) = empty().await;
    add(&h, &dir).await.unwrap();
    let other = dev.path().join("copy");
    copy(&dir, &other);
    assert_eq!(add(&h, &other).await.unwrap_err(), "h7/bad_argument");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_folder_is_listed_broken_with_its_check_in_the_log() {
    let (h, _dev, dir) = empty().await;
    std::fs::write(
        dir.join("plugin.toml"),
        "schema = 4\nname = \"hello\"\nversion = \n",
    )
    .unwrap();
    assert_eq!(add(&h, &dir).await.unwrap(), hello(true));
    let broken = (h.host.list().into_iter())
        .find(|p| p.name == "hello")
        .unwrap();
    assert_eq!(
        (broken.status.as_str(), broken.code.as_str()),
        ("broken", "h7/manifest_invalid")
    );
    assert!(log_has(&h, "hello", "check: "));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_folder_added_again_stays_loaded_after_the_remove() {
    let dev = tempfile::tempdir().unwrap();
    let dir = dev.path().join("hello");
    copy(&fixture("hello"), &dir);
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir.clone()],
        RestartPolicy::plugin(),
    )
    .await;
    until("started", || (starts(&h, "hello") == 1).then_some(())).await;
    assert_eq!(add(&h, &dir).await.unwrap(), hello(false));
    assert_eq!(remove(&h, &dir).await.unwrap(), "hello");
    assert_eq!(origin(&h, "hello").as_deref(), Some("dev"));
    assert_eq!(starts(&h, "hello"), 1, "neither call restarted it");
}

/// `h7 plugin fork` (plugin API v3 16.1): a copy of an installed plugin,
/// added as a dev folder, stands in front of the installed copy, which
/// stops. The fork runs as dev: trust `dev`, and nothing the person
/// agreed to for the installed copy. Unlike another dev folder, it is
/// asked again for each grant it needs, and the answers are not written
/// to the installed copy's lock entry. A change reloads it. Taking it out
/// starts the installed copy again, with its consents.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_stops_the_installed_copy_until_it_is_taken_out() {
    use h7_plugins_host::actor::Origin;
    use h7_plugins_host::consent;
    use h7_plugins_host::host::trust_of;
    use h7_plugins_host::packages::install::consents_of;
    use h7_plugins_host::packages::lockfile;
    use h7_plugins_host::workspaces::Consents;
    use h7_services_api::pb::plugins::Trust;

    let home = tempfile::tempdir().unwrap();
    let installed = home.path().join("plugins").join("hello");
    copy(&fixture("hello"), &installed);
    let mut agreed = Consents::default();
    agreed.allow(&consent::scope("thread:send").unwrap());
    let mut entry = lockfile::Entry {
        version: "1.0.0".into(),
        hash: String::new(),
        source: "registry".into(),
        requires: Vec::new(),
        other: Default::default(),
    };
    entry.other.insert("tier".into(), "official".into());
    entry.set_consents(&agreed.scopes, &agreed.refused);
    let mut lock = lockfile::read(home.path()).unwrap();
    lock.plugins.insert("hello".into(), entry);
    lockfile::write(home.path(), &lock).unwrap();
    let h = start_host_dirs(home, Vec::new(), RestartPolicy::plugin()).await;
    until("started", || (starts(&h, "hello") == 1).then_some(())).await;
    let spec = h.host.spec("hello").unwrap();
    assert_eq!(trust_of(spec.origin, spec.tier), Some(Trust::Official));
    assert_eq!(spec.consents.scopes, agreed.scopes);

    // The fork: the installed build and its upstream file, as the
    // command writes them.
    let dev = tempfile::tempdir().unwrap();
    let fork = dev.path().join("my-hello");
    copy(&installed, &fork);
    std::fs::write(
        fork.join(".h7-fork.toml"),
        "name = \"hello\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    assert_eq!(add(&h, &fork).await.unwrap(), hello(true));
    // The installed copy stopped, and the fork started in its place.
    until("the fork started", || {
        (starts(&h, "hello") == 2).then_some(())
    })
    .await;
    let spec = h.host.spec("hello").unwrap();
    assert_eq!(
        (spec.origin, spec.dir.as_path()),
        (Origin::Dev, fork.as_path())
    );
    assert_eq!(trust_of(spec.origin, spec.tier), Some(Trust::Dev));
    let asks = Consents {
        may_ask: true,
        ..Consents::default()
    };
    assert_eq!(spec.consents, asks, "nothing carried over");
    // Its first use of a scope asks the person, where another dev
    // folder is never asked.
    let send = consent::scope("thread:send").unwrap();
    assert!(spec.consents.may_ask(&send));
    assert!(!Consents::dev().may_ask(&send));
    assert!(
        !(h.host.log("hello").unwrap().iter()).any(|l| l.text.contains(".h7-fork.toml")),
        "the check skips the upstream file"
    );

    // Edit, reload.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let init = fork.join("src").join("init.luau");
    let mut code = std::fs::read_to_string(&init).unwrap();
    code.push_str("\n-- changed\n");
    std::fs::write(&init, code).unwrap();
    until("the fork reloaded", || {
        (starts(&h, "hello") == 3).then_some(())
    })
    .await;
    assert!(log_has(&h, "hello", "a file changed in"));
    assert_eq!(h.host.spec("hello").unwrap().consents, asks);
    // The installed copy is untouched.
    assert!(!installed.join(".h7-fork.toml").exists());
    assert!(
        !std::fs::read_to_string(installed.join("src").join("init.luau"))
            .unwrap()
            .contains("-- changed")
    );

    // Taking the fork out starts the installed copy again.
    assert_eq!(remove(&h, &fork).await.unwrap(), "hello");
    until("the installed copy started again", || {
        (starts(&h, "hello") == 4).then_some(())
    })
    .await;
    let spec = h.host.spec("hello").unwrap();
    assert_eq!(spec.origin, Origin::Registry);
    assert_eq!(trust_of(spec.origin, spec.tier), Some(Trust::Official));
    assert_eq!(spec.consents.scopes, agreed.scopes);
    let lock = lockfile::read(home.path()).unwrap();
    assert_eq!(consents_of(&lock.plugins["hello"]).scopes, agreed.scopes);
}

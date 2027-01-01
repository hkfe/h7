#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The plugin host (Plan 10 Task 16): start, broken manifests, holds,
//! reload, log and the restarter.

use crate::support;

use std::path::Path;

use h7_errors::once::Seen;
use h7_kernel::Presence;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::actor::Origin;
use h7_plugins_host::consent;
use h7_plugins_host::host::{HostError, trust_of};
use h7_plugins_host::packages::lockfile;
use h7_plugins_host::workspaces::Consents;
use h7_services_api::pb::plugins::Trust;
use support::{addr, fixture, quick_policy, start_host, start_host_in, until};

fn stops(h: &support::Host, name: &str) -> usize {
    h.store
        .kinds(&addr(name))
        .iter()
        .filter(|k| *k == "plugins.stopped")
        .count()
}

/// Waits until the kernel holds `name` (past the moment the dying
/// incarnation still answers `Live`).
async fn held(h: &support::Host, name: &str) {
    until("held", || {
        matches!(h.kernel.presence(&addr(name)), Presence::Cold { .. }).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn start_runs_eager_dev_plugins_and_lists_them() {
    let h = start_host(&["hello"], RestartPolicy::plugin()).await;
    until("started", || {
        h.store.last(&addr("hello"), "plugins.started")
    })
    .await;
    let list = h.host.list();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(
        (
            list[0].name.as_str(),
            list[0].status.as_str(),
            list[0].origin.as_str()
        ),
        ("hello", "running", "dev")
    );
    assert_eq!(h.host.node_address(), &support::node());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_manifest_is_listed_with_its_code_and_does_not_stop_the_others() {
    let h = start_host(&["hello", "broken"], RestartPolicy::plugin()).await;
    until("started", || {
        h.store.last(&addr("hello"), "plugins.started")
    })
    .await;
    let broken = h
        .host
        .list()
        .into_iter()
        .find(|p| p.status == "broken")
        .unwrap();
    assert_eq!(
        (broken.name.as_str(), broken.code.as_str()),
        ("broken", "h7/manifest_invalid")
    );
    assert!(!broken.message.is_empty());
    assert!(
        h.notices
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.code == "h7/manifest_invalid"),
        "a broken plugin raises a notice"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_plugin_lists_its_hold_and_next_step() {
    let h = start_host(&["crash"], RestartPolicy::plugin()).await;
    until("stopped", || {
        h.store.last(&addr("crash"), "plugins.stopped")
    })
    .await;
    let p = until("the hold", || {
        h.host.list().into_iter().find(|p| p.status == "stopped")
    })
    .await;
    assert!(
        p.retry_ms.is_some_and(|ms| ms <= 30_000 && ms > 25_000),
        "{p:?}"
    );
    assert!(p.next.starts_with("it restarts in 30 s"), "{}", p.next);
    assert_eq!((p.code.as_str(), p.restarts), ("h7/plugin_error", 1));
    // The envelope beside the old strings, from the plugin.
    let problem = p.problem.expect("a stopped plugin carries problem");
    assert_eq!(
        (problem.code.as_str(), problem.from.as_str()),
        ("h7/plugin_error", "plugin:crash")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_has_recovered_once_it_started_and_not_when_it_fails() {
    let h = start_host(&["hello", "crash"], RestartPolicy::plugin()).await;
    until("both", || {
        h.store.last(&addr("crash"), "plugins.stopped")?;
        h.store.last(&addr("hello"), "plugins.started")
    })
    .await;
    let recovered = until("the start told", || {
        let all = h.notices.1.lock().unwrap().clone();
        (!all.is_empty()).then_some(all)
    })
    .await;
    assert_eq!(recovered, [addr("hello")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_revives_a_stopped_plugin_and_its_hold_starts_over() {
    let h = start_host(&["crash"], RestartPolicy::plugin()).await;
    until("stopped", || {
        h.store.last(&addr("crash"), "plugins.stopped")
    })
    .await;
    held(&h, "crash").await;
    h.host.reload("crash").await.unwrap();
    // It fails again at load, and the notice names the first hold again.
    until("a second stop", || (stops(&h, "crash") == 2).then_some(())).await;
    let notices = until("two notices", || {
        let n: Vec<_> = (h.notices.0.lock().unwrap().iter())
            .filter(|n| n.code == "h7/plugin_error")
            .cloned()
            .collect();
        (n.len() == 2).then_some(n)
    })
    .await;
    assert!(
        notices[1].detail.contains("it restarts in 30 s"),
        "{}",
        notices[1].detail
    );
    assert!(matches!(
        h.host.reload("nope").await,
        Err(HostError::Unknown(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_problem_is_heard_again_after_a_reload_and_for_a_new_version() {
    let h = start_host(&["hello"], RestartPolicy::plugin()).await;
    until("started", || {
        h.store.last(&addr("hello"), "plugins.started")
    })
    .await;
    let refuse = || {
        h.books.with("hello", |b| {
            b.refused("git:read", "h7/tool_not_granted", "declare git", 0)
        })
    };
    assert_eq!(refuse(), Seen::First);
    assert_eq!(refuse(), Seen::Counted, "loud once");
    h.host.reload("hello").await.unwrap();
    assert_eq!(refuse(), Seen::First, "a reload revives it: heard again");
    let heads = (h.books.log("hello").into_iter())
        .filter(|l| {
            l.text
                .starts_with("h7/plugin_refused hello was refused git:read")
        })
        .count();
    assert_eq!(heads, 2);
    // The version is in the key: another version's first is heard.
    h.books.with("hello", |b| b.refusals_of("1.1.0"));
    assert_eq!(refuse(), Seen::First);
}

#[tokio::test(flavor = "multi_thread")]
async fn log_shows_the_lines_and_revives() {
    let h = start_host(&["crash"], RestartPolicy::plugin()).await;
    until("stopped", || {
        h.store.last(&addr("crash"), "plugins.stopped")
    })
    .await;
    held(&h, "crash").await;
    let lines = h.host.log("crash").unwrap();
    assert!(
        lines.iter().any(|l| l.text.contains("src/init.luau:4")),
        "{lines:?}"
    );
    // No await since `log`: the restarter has not woken it yet.
    assert!(
        !matches!(h.kernel.presence(&addr("crash")), Presence::Cold { .. }),
        "log revives it"
    );
    assert!(matches!(h.host.log("nope"), Err(HostError::Unknown(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn peek_log_shows_the_lines_and_leaves_a_held_plugin_held() {
    // `h7 plugin dev` reads a plugin that keeps failing this way.
    let h = start_host(&["crash"], RestartPolicy::plugin()).await;
    until("stopped", || {
        h.store.last(&addr("crash"), "plugins.stopped")
    })
    .await;
    held(&h, "crash").await;
    let lines = h.host.peek_log("crash").unwrap();
    assert!(
        lines.iter().any(|l| l.text.contains("src/init.luau:4")),
        "{lines:?}"
    );
    assert!(
        matches!(h.kernel.presence(&addr("crash")), Presence::Cold { .. }),
        "peek_log does not revive it"
    );
    assert!(matches!(
        h.host.peek_log("nope"),
        Err(HostError::Unknown(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_restarter_wakes_an_eager_plugin_after_its_hold() {
    // Real time with 400 ms holds (review I4), clamped to the kernel's
    // 1 s minimum: the kernel's hold and the book both use
    // std::time::Instant, which paused tokio time does not move.
    let h = start_host(&["crash"], quick_policy()).await;
    until("first stop", || (stops(&h, "crash") >= 1).then_some(())).await;
    until("a stop after the hold", || {
        (stops(&h, "crash") >= 2).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_its_set_refuses_is_listed_broken_with_dep_missing() {
    // user needs lib ^1, and lib is not there: check_set refuses it.
    let h = start_host(&["user"], RestartPolicy::plugin()).await;
    let user = h
        .host
        .list()
        .into_iter()
        .find(|p| p.name == "user")
        .unwrap();
    assert_eq!(
        (user.status.as_str(), user.code.as_str()),
        ("broken", "h7/dep_missing")
    );
    // A renamed code: the old name in `code`, the new in `problem.code`.
    let problem = user.problem.expect("a broken plugin carries problem");
    assert_eq!(
        (problem.code.as_str(), problem.from.as_str()),
        ("h7/plugin_dep_missing", "plugin:user")
    );
    assert!(h.store.last(&addr("user"), "plugins.started").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn log_on_a_held_eager_plugin_lets_the_restarter_start_it_again() {
    // Review M11: the restarter's Parked-plus-halted rule. The 30 s hold
    // is far off; only the revive from log lets it start before that.
    let h = start_host(&["crash"], RestartPolicy::plugin()).await;
    until("stopped", || {
        h.store.last(&addr("crash"), "plugins.stopped")
    })
    .await;
    held(&h, "crash").await;
    h.host.log("crash").unwrap();
    until("a second stop, no reload", || {
        (stops(&h, "crash") == 2).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn print_and_warn_reach_the_plugin_log_redacted() {
    use h7_plugins_runtime::faults::Level;

    let h = start_host(&["printer"], RestartPolicy::plugin()).await;
    let lines = until("printed", || {
        let lines = h.host.log("printer").unwrap();
        (lines.iter().any(|l| l.text.starts_with("pushing"))).then_some(lines)
    })
    .await;
    let said = |start: &str| lines.iter().find(|l| l.text.starts_with(start)).unwrap();
    let hello = said("hello from printer");
    assert_eq!(
        (hello.level, hello.text.as_str()),
        (Level::Info, "hello from printer 42"),
        "the tab between arguments shows as a space"
    );
    let warned = said("pushing");
    assert_eq!(warned.level, Level::Warn);
    assert!(!warned.text.contains("ghp_"), "{lines:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_value_a_plugin_prints_is_stored_as_secret() {
    use h7_plugins_runtime::faults::Level;

    let home = tempfile::tempdir().unwrap();
    h7_store::atomic::write(
        &home.path().join("secrets.toml"),
        b"[secrets]\nVAULT = \"fake-vault-value-1\"\n[plugins.other]\nkey = \"fake-plugin-key-2\"\n",
    )
    .unwrap();
    let h = start_host_in(home, &["vaultprint"], RestartPolicy::plugin()).await;
    let lines = until("logged", || {
        let lines = h.host.log("vaultprint").unwrap();
        (lines.iter().any(|l| l.text.starts_with("plugin key"))).then_some(lines)
    })
    .await;
    let said = |start: &str| lines.iter().find(|l| l.text.starts_with(start)).unwrap();
    let printed = said("vault");
    assert_eq!(
        (printed.level, printed.text.as_str()),
        (Level::Info, "vault [secret] here")
    );
    let logged = said("plugin key");
    assert_eq!(
        (logged.level, logged.text.as_str()),
        (
            Level::Error,
            r#"plugin key [secret] failed {"step":"send"}"#
        )
    );
}

/// A home whose `secrets.toml` holds the values the vault fixtures raise.
fn vault_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    h7_store::atomic::write(
        &home.path().join("secrets.toml"),
        b"[secrets]\nA = \"fake-vault-value-3\"\nB = \"fake-vault-value-4\"\n",
    )
    .unwrap();
    home
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raised_error_keeps_its_message_and_traceback_with_vault_values_hidden() {
    use h7_plugins_runtime::faults::Level;

    let h = start_host_in(vault_home(), &["vaultraise"], RestartPolicy::plugin()).await;
    let lines = until("raised", || {
        let lines = h.host.log("vaultraise").unwrap();
        (lines.iter().any(|l| l.text.starts_with("error:"))).then_some(lines)
    })
    .await;
    let raised = lines.iter().find(|l| l.text.starts_with("error:")).unwrap();
    assert_eq!(raised.level, Level::Error);
    assert!(
        raised
            .text
            .starts_with("error: src/init.luau:5 send failed with [secret]"),
        "{lines:?}"
    );
    assert!(raised.text.contains("stack traceback:"), "{lines:?}");
    assert!(
        lines.iter().all(|l| !l.text.contains("fake-vault-value")),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_load_error_hides_vault_values_in_the_log_and_the_stop_cause() {
    use h7_services_api::pb::plugins::StoppedEvent;
    use prost::Message;

    let h = start_host_in(vault_home(), &["vaultload"], RestartPolicy::plugin()).await;
    let stopped = until("stopped", || {
        h.store.last(&addr("vaultload"), "plugins.stopped")
    })
    .await;
    let cause = StoppedEvent::decode(stopped.as_slice()).unwrap().cause;
    assert!(cause.contains("connect failed with [secret]"), "{cause}");
    let lines = h.host.log("vaultload").unwrap();
    let load = lines
        .iter()
        .find(|l| l.text.starts_with("load error:"))
        .unwrap();
    assert!(
        load.text.contains("connect failed with [secret]")
            && load.text.contains("stack traceback:"),
        "{lines:?}"
    );
    assert!(
        lines.iter().all(|l| !l.text.contains("fake-vault-value")),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_load_error_is_redacted_in_the_log_and_the_stop_cause() {
    use h7_services_api::pb::plugins::StoppedEvent;
    use prost::Message;

    let h = start_host(&["leaky"], RestartPolicy::plugin()).await;
    let stopped = until("stopped", || {
        h.store.last(&addr("leaky"), "plugins.stopped")
    })
    .await;
    let cause = StoppedEvent::decode(stopped.as_slice()).unwrap().cause;
    assert!(cause.contains("push failed with token=<"), "{cause}");
    assert!(!cause.contains("ghp_"), "{cause}");
    let lines = h.host.log("leaky").unwrap();
    let load = lines.iter().find(|l| l.text.starts_with("load error:"));
    assert!(load.is_some(), "{lines:?}");
    assert!(lines.iter().all(|l| !l.text.contains("ghp_")), "{lines:?}");
}

#[test]
fn trust_goes_by_the_install_source_and_the_index_tier() {
    assert_eq!(trust_of(Origin::Dev, "official"), Some(Trust::Dev));
    assert_eq!(trust_of(Origin::Dev, "unverified"), Some(Trust::Dev));
    assert_eq!(
        trust_of(Origin::Registry, "official"),
        Some(Trust::Official)
    );
    assert_eq!(
        trust_of(Origin::Registry, "verified"),
        Some(Trust::Community)
    );
    assert_eq!(
        trust_of(Origin::Registry, "community"),
        Some(Trust::Community)
    );
    assert_eq!(trust_of(Origin::Registry, "unverified"), None);
}

/// Copies the fixture `name` into `<home>/plugins/<folder>`, with no lock
/// entry.
fn installed_folder(home: &Path, folder: &str, name: &str) {
    let dir = home.join("plugins").join(folder);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for file in ["plugin.toml", "src/init.luau"] {
        std::fs::copy(fixture(name).join(file), dir.join(file)).unwrap();
    }
}

/// Nothing agreed to, and nowhere to keep an answer: a call under any
/// consent scope is refused `h7/consent_needed` without asking.
fn agreed_to_nothing(c: &Consents) {
    assert_eq!(c, &Consents::default());
    let send = consent::scope("thread:send").unwrap();
    assert!(!c.has(&send, "thread.send"));
    assert!(!c.may_ask(&send));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installed_folder_the_lock_does_not_name_agreed_to_nothing() {
    let home = tempfile::tempdir().unwrap();
    installed_folder(home.path(), "hello", "hello");
    let h = start_host_in(home, &[], RestartPolicy::plugin()).await;
    let spec = h.host.spec("hello").expect("hello is listed");
    assert_eq!(spec.origin, Origin::Registry);
    agreed_to_nothing(&spec.consents);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_dev_folder_is_not_an_installed_plugin() {
    // The agent's dev plugins live in `plugins/dev`; that folder has no
    // plugin.toml and must not list as a broken plugin named `dev`.
    let home = tempfile::tempdir().unwrap();
    installed_folder(home.path(), "hello", "hello");
    let x = home.path().join("plugins/dev/agent/x");
    std::fs::create_dir_all(&x).unwrap();
    std::fs::copy(fixture("hello").join("plugin.toml"), x.join("plugin.toml")).unwrap();
    let h = start_host_in(home, &[], RestartPolicy::plugin()).await;
    assert!(h.host.spec("hello").is_some(), "hello is listed");
    let list = h.host.list();
    assert!(list.iter().all(|p| p.name != "dev"), "no plugin named dev");
    assert!(list.iter().all(|p| p.status != "broken"), "nothing broken");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_whose_manifest_names_another_plugin_agreed_to_nothing() {
    // The lock names the folder `renamed` and agreed to `thread:send` for
    // it; the manifest inside names `hello`.
    let home = tempfile::tempdir().unwrap();
    installed_folder(home.path(), "renamed", "hello");
    let mut entry = lockfile::Entry {
        version: "1.0.0".into(),
        hash: String::new(),
        source: lockfile::FROM_DEFAULTS.into(),
        requires: Vec::new(),
        other: Default::default(),
    };
    let mut agreed = Consents::default();
    agreed.allow(&consent::scope("thread:send").unwrap());
    entry.set_consents(&agreed.scopes, &agreed.refused);
    let mut lock = lockfile::read(home.path()).unwrap();
    lock.plugins.insert("renamed".into(), entry);
    lockfile::write(home.path(), &lock).unwrap();
    let h = start_host_in(home, &[], RestartPolicy::plugin()).await;
    let spec = h.host.spec("hello").expect("hello is listed");
    agreed_to_nothing(&spec.consents);
}

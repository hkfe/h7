#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Agent-written plugins on probation (plugin API v3 17.5): the request
//! the host draws, an answer only a window gives, only the switches the
//! person turned on, agent edits that wait for a new request, `keep`, and
//! hand edits that reload.

use crate::support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::probation::{self, Answered, DRY_RUN, DryRun, INSTALL};
use h7_plugins_host::testing::{FakeIntentSink, fake_intent_sink};
use h7_plugins_host::watch::{POLL, QUIET};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugins::RemoveRequest;
use h7_services_api::pb::prompt::ReplyRequest;
use prost::Message;
use serde_json::json;
use support::addr;

const NAME: &str = "scribe";
const SVC: &str = "h7://you/laptop/svc/plugins";
/// Numbers the prompt desk's addresses: a test client's address takes
/// one reply per kernel, so each answer comes from a new one.
static DESKS: AtomicUsize = AtomicUsize::new(0);

/// The prompt desk: the node's gateway, for a window.
fn desk() -> String {
    let n = DESKS.fetch_add(1, Ordering::Relaxed);
    format!("h7://you/laptop/gateway/desk-{n}")
}

const MANIFEST: &str = r#"schema = 4
name = "scribe"
version = "0.1.0"
description = "test"
[services]
git = { version = "^1", scopes = ["read", "write", "remote"] }
[load]
eager = true
"#;

/// Writes the agent's plugin in `<home>/plugins/dev/agent/scribe`.
fn write_agent(home: &Path) -> PathBuf {
    let dir = probation::source_dir(home, NAME);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("plugin.toml"), MANIFEST).unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "-- scribe\n").unwrap();
    dir
}

fn init(home: &Path) -> PathBuf {
    probation::source_dir(home, NAME)
        .join("src")
        .join("init.luau")
}

fn append(file: &Path, text: &str) {
    let mut now = std::fs::read_to_string(file).unwrap();
    now.push_str(text);
    std::fs::write(file, now).unwrap();
}

fn starts(h: &support::Host) -> usize {
    h.store
        .kinds(&addr(NAME))
        .iter()
        .filter(|k| *k == "plugins.started")
        .count()
}

async fn host() -> (support::Host, Arc<FakeIntentSink>) {
    let h =
        support::start_host_in(tempfile::tempdir().unwrap(), &[], RestartPolicy::plugin()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    write_agent(&h.home);
    (h, sink)
}

/// The hash of the agent's files as they are now.
fn hash_now(home: &Path) -> String {
    let files = probation::read_files(&probation::source_dir(home, NAME)).unwrap();
    probation::hash_of(&files)
}

/// Starts a request, with a dry run `trace` of the files as they are
/// now; its answer comes when someone answers the ask.
fn request(
    h: &support::Host,
    trace: Option<&str>,
) -> tokio::task::JoinHandle<Result<Answered, h7_plugins_host::host::HostError>> {
    let dry = trace.map(|t| DryRun {
        trace: t.to_string(),
        hash: hash_now(&h.home),
    });
    let host = h.host.clone();
    tokio::spawn(async move { host.request_install(NAME, dry).await })
}

/// The `n`th agent install request sent, counting from 1.
async fn asked(sink: &FakeIntentSink, n: usize) -> i::Ask {
    sink.until(|sent| {
        (sent.iter())
            .filter_map(|(it, _)| it.ask.clone())
            .filter(|a| a.prompt.contains("/prompt/agent-"))
            .nth(n - 1)
    })
    .await
}

fn ids(ask: &i::Ask) -> Vec<&str> {
    ask.choices.iter().map(|c| c.id.as_str()).collect()
}

fn answer(prompt: &str, ticked: &[&str]) -> Call {
    let r = ReplyRequest {
        prompt: prompt.to_string(),
        answer: Some(json!(ticked).to_string()),
        by: None,
        timed_out: false,
    };
    Call {
        target: Some(Target::Method("reply".into())),
        args: r.encode_to_vec(),
    }
}

async fn answer_from_window(h: &support::Host, ask: &i::Ask, ticked: &[&str]) {
    support::call_from(&h.kernel, &desk(), SVC, answer(&ask.prompt, ticked)).await;
}

/// Installs the agent's plugin with `git:write` switched on, once it ran.
async fn installed(h: &support::Host, sink: &FakeIntentSink) {
    let req = request(h, Some("0 calls held back"));
    let ask = asked(sink, 1).await;
    answer_from_window(h, &ask, &[INSTALL, "git:write"]).await;
    let got = req.await.unwrap().unwrap();
    assert!(matches!(got, Answered::Installed { .. }), "{got:?}");
    support::until("started", || (starts(h) == 1).then_some(())).await;
    // The source watcher has taken its first look.
    tokio::time::sleep(POLL * 4).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_installs_with_only_the_switches_turned_on() {
    let (h, sink) = host().await;
    let req = request(&h, Some("0 calls held back on thread/dry-run"));
    let ask = asked(&sink, 1).await;
    assert_eq!(ask.form, i::AskForm::Multi as i32);
    // Every risky scope is a switch; a dry run ran, so none is offered.
    let choices = ids(&ask);
    assert_eq!(choices.first(), Some(&INSTALL));
    assert!(
        choices.contains(&"git:remote") && choices.contains(&"git:write"),
        "{choices:?}"
    );
    assert!(
        !choices.contains(&"git:read"),
        "a basic scope is no switch: {choices:?}"
    );
    assert!(!choices.contains(&DRY_RUN));
    let q = &ask.question;
    assert!(q.contains("agent-written"), "the card's label: {q}");
    assert!(q.contains("--- plugin.toml"), "the source: {q}");
    assert!(
        q.contains("0 calls held back on thread/dry-run"),
        "the trace: {q}"
    );

    answer_from_window(&h, &ask, &[INSTALL, "git:write"]).await;
    let got = req.await.unwrap().unwrap();
    assert_eq!(
        got,
        Answered::Installed {
            version: "0.1.0".into(),
            on: vec!["git:write".into()],
        }
    );
    support::until("started", || (starts(&h) == 1).then_some(())).await;

    let spec = h.host.spec(NAME).unwrap();
    let agent = spec.agent.unwrap();
    assert_eq!(agent.on.iter().collect::<Vec<_>>(), ["git:write"]);
    assert!(!agent.kept);
    assert!(!spec.consents.scopes.contains_key("git:remote"));
    // It runs from its copy, not from the agent's folder.
    assert!(spec.dir.starts_with(probation::builds_root(&h.home)));
    let record = h.host.agent_book().plugins[NAME].clone();
    assert!(!record.edited);

    // The card says who wrote it.
    let listed = h.host.list();
    let card = (listed.iter().find(|p| p.name == NAME))
        .and_then(|p| p.card.clone())
        .unwrap();
    assert!(card.labels.iter().any(|l| l == "agent-written"), "{card:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_window_answers_a_request() {
    let (h, sink) = host().await;
    let req = request(&h, Some("trace"));
    let ask = asked(&sink, 1).await;
    // A client that is not the prompt desk, and a plugin, cannot answer.
    let all = [INSTALL, "git:write", "git:remote"];
    let client = "h7://you/laptop/client/tui";
    support::call_from(&h.kernel, client, SVC, answer(&ask.prompt, &all)).await;
    // Below plugin/hello, so the plugin route does not take the reply.
    let plugin = "h7://you/laptop/plugin/hello/task/1";
    support::call_from(&h.kernel, plugin, SVC, answer(&ask.prompt, &all)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!req.is_finished(), "nobody but a window answered");
    assert!(h.host.spec(NAME).is_none());

    answer_from_window(&h, &ask, &[]).await;
    assert_eq!(req.await.unwrap().unwrap(), Answered::Refused);
    assert!(h.host.spec(NAME).is_none(), "a no installs nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_edit_waits_for_a_new_request_with_the_code_diff() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    let build = h.host.agent_book().plugins[NAME].build.clone();

    // The agent's edit, marked before it runs; the grant is the same.
    let file = init(&h.home);
    let input = json!({"file_path": file.to_string_lossy(), "old_string": "a", "new_string": "b"});
    h.host.agent_wrote("Edit", &input);
    append(&file, "-- changed by the agent\n");
    tokio::time::sleep(QUIET + POLL * 8).await;
    assert_eq!(starts(&h), 1, "the running build stays");
    let record = h.host.agent_book().plugins[NAME].clone();
    assert!(record.edited);
    assert_eq!(record.build, build);

    let req = request(&h, Some("trace two"));
    let ask = asked(&sink, 2).await;
    let q = &ask.question;
    assert!(q.contains("Code diff"), "{q}");
    assert!(q.contains("+-- changed by the agent"), "{q}");
    assert!(
        q.contains("What it asks for, against the running copy\nno change"),
        "{q}"
    );
    assert!(
        q.contains("Switches on in the running copy: git:write"),
        "{q}"
    );
    assert!(q.contains("trace two"), "{q}");
    assert!(!ids(&ask).contains(&DRY_RUN));
    answer_from_window(&h, &ask, &[INSTALL, "git:write"]).await;
    assert!(matches!(
        req.await.unwrap().unwrap(),
        Answered::Installed { .. }
    ));
    support::until("the new build", || (starts(&h) == 2).then_some(())).await;
    let record = h.host.agent_book().plugins[NAME].clone();
    assert!(!record.edited);
    assert_ne!(record.build, build);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_keep_a_request_offers_the_dry_run_and_still_asks() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    h.host.keep(NAME).await.unwrap();
    assert!(h.host.agent_kept(NAME));
    assert!(h.host.spec(NAME).unwrap().agent.unwrap().kept);

    let file = init(&h.home);
    h.host
        .agent_wrote("Write", &json!({"file_path": file.to_string_lossy()}));
    append(&file, "-- kept, then changed\n");
    tokio::time::sleep(QUIET + POLL * 8).await;
    assert_eq!(starts(&h), 1, "a kept plugin's agent edit still waits");

    // No trace ran first: the request offers it.
    let req = request(&h, None);
    let ask = asked(&sink, 2).await;
    assert!(ids(&ask).contains(&DRY_RUN));
    assert!(ask.question.contains("+-- kept, then changed"));
    assert!(ask.question.contains("not run yet"));
    answer_from_window(&h, &ask, &[DRY_RUN]).await;
    assert_eq!(req.await.unwrap().unwrap(), Answered::DryRun);
    assert_eq!(starts(&h), 1);

    let req = request(&h, Some("trace after keep"));
    let ask = asked(&sink, 3).await;
    assert!(!ids(&ask).contains(&DRY_RUN));
    answer_from_window(&h, &ask, &[INSTALL]).await;
    let got = req.await.unwrap().unwrap();
    assert_eq!(
        got,
        Answered::Installed {
            version: "0.1.0".into(),
            on: Vec::new(),
        }
    );
    support::until("the new build", || (starts(&h) == 2).then_some(())).await;
    assert!(h.host.agent_kept(NAME), "an install keeps the keep");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_edit_reloads_as_a_dev_plugin_does() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    let build = h.host.agent_book().plugins[NAME].build.clone();
    append(&init(&h.home), "-- changed by hand\n");
    support::until("a reload", || (starts(&h) == 2).then_some(())).await;
    let record = h.host.agent_book().plugins[NAME].clone();
    assert_ne!(record.build, build);
    assert!(!record.edited);
    assert_eq!(record.on.iter().collect::<Vec<_>>(), ["git:write"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_is_only_for_agent_plugins() {
    let (h, _sink) = host().await;
    let e = h.host.keep("hello").await.unwrap_err();
    assert!(
        e.to_string().contains("not a plugin the agent wrote"),
        "{e}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_of_other_files_asks_nothing() {
    let (h, sink) = host().await;
    let dry = DryRun {
        trace: "a trace of files since changed".into(),
        hash: "not these files".into(),
    };
    let got = h.host.request_install(NAME, Some(dry)).await.unwrap();
    assert_eq!(got, Answered::Changed);
    let asks = (sink.sent().iter())
        .filter(|(it, _)| it.ask.is_some())
        .count();
    assert_eq!(asks, 0, "nothing was asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keep_or_a_mark_made_while_the_person_reads_stays() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    let req = request(&h, Some("trace two"));
    let ask = asked(&sink, 2).await;
    // While the request is open: the person keeps it, and the agent's
    // call marks it (its write may land after the install reads).
    h.host.keep(NAME).await.unwrap();
    let file = init(&h.home);
    h.host
        .agent_wrote("Edit", &json!({"file_path": file.to_string_lossy()}));
    answer_from_window(&h, &ask, &[INSTALL]).await;
    assert!(matches!(
        req.await.unwrap().unwrap(),
        Answered::Installed { .. }
    ));
    let record = h.host.agent_book().plugins[NAME].clone();
    assert!(record.kept, "the keep stays");
    assert!(record.edited, "the mark stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_clears_the_mark_and_the_refused_files_never_run() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    let file = init(&h.home);
    h.host
        .agent_wrote("Edit", &json!({"file_path": file.to_string_lossy()}));
    append(&file, "-- refused change\n");
    tokio::time::sleep(QUIET + POLL * 8).await;
    let req = request(&h, Some("trace two"));
    let ask = asked(&sink, 2).await;
    answer_from_window(&h, &ask, &[]).await;
    assert_eq!(req.await.unwrap().unwrap(), Answered::Refused);
    let record = h.host.agent_book().plugins[NAME].clone();
    assert!(!record.edited, "a no is an answer: the mark clears");
    assert_eq!(record.refused, Some(hash_now(&h.home)));

    // The same files touched again still do not run.
    let same = std::fs::read(&file).unwrap();
    std::fs::write(&file, same).unwrap();
    tokio::time::sleep(QUIET + POLL * 8).await;
    assert_eq!(starts(&h), 1, "the refused files never run");

    // The person's own edit reloads.
    append(&file, "-- changed by hand\n");
    support::until("a reload", || (starts(&h) == 2).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_takes_an_agent_plugin_out() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    let remove = Call {
        target: Some(Target::Method("remove".into())),
        args: RemoveRequest { name: NAME.into() }.encode_to_vec(),
    };
    match support::call(&h.kernel, SVC, remove).await {
        Reply {
            result: Some(reply::Result::Ok(_)),
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    assert!(h.host.spec(NAME).is_none());
    assert!(!h.host.agent_book().plugins.contains_key(NAME));
    assert!(!probation::Book::load(&h.home).plugins.contains_key(NAME));
    assert!(!probation::builds_root(&h.home).join(NAME).exists());
    // The agent's own folder stays.
    assert!(
        probation::source_dir(&h.home, NAME)
            .join("plugin.toml")
            .is_file()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dev_folder_cannot_take_an_agent_plugins_name() {
    let (h, sink) = host().await;
    installed(&h, &sink).await;
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(other.path().join("src")).unwrap();
    std::fs::write(other.path().join("plugin.toml"), MANIFEST).unwrap();
    std::fs::write(other.path().join("src").join("init.luau"), "-- other\n").unwrap();
    let e = h.host.dev_add(other.path()).await.unwrap_err();
    assert!(e.to_string().contains("a plugin the agent wrote"), "{e}");
    assert!((h.host.spec(NAME).unwrap().dir).starts_with(probation::builds_root(&h.home)));
}

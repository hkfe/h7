#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A scope asked for the first time a plugin needs it (owner decision,
//! 28 Dec; contract spec 7.4): the call is held while the person is asked;
//! yes lets it go with a grant that shows the consent, no refuses it
//! `h7/consent_needed` and is not asked again. A call a sensitive scope
//! gained since the person agreed is asked for the same way.

use crate::support;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::support::{Check, OneWorkspace, addr, limits_of, start_asking, until};
use h7_kernel::{Body, Envelope, Kind, Letter};
use h7_plugins_host::consent::{self, BoxFuture, Scope};
use h7_plugins_host::first_use::{Answer, FirstUse, question};
use h7_plugins_host::grant::GRANT_LIFETIME;
use h7_plugins_host::workspaces::Consents;
use h7_services_api::pb;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{CommandRequest, InvokeReply, InvokeRequest};
use prost::Message;

/// Answers every ask with `.0` and keeps each (plugin, scope) asked.
struct FakeFirstUse(Answer, Mutex<Vec<(String, String)>>);

impl FirstUse for FakeFirstUse {
    fn ask<'a>(&'a self, plugin: &'a str, scope: Scope) -> BoxFuture<'a, Answer> {
        self.1
            .lock()
            .unwrap()
            .push((plugin.to_string(), scope.tool()));
        let answer = self.0;
        Box::pin(async move { answer })
    }
}

fn fake_first_use(answer: Answer) -> Arc<FakeFirstUse> {
    Arc::new(FakeFirstUse(answer, Mutex::default()))
}

fn asked(f: &FakeFirstUse) -> Vec<(String, String)> {
    f.1.lock().unwrap().clone()
}

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "C:\\proj" } else { "/proj" })
}

/// Nothing agreed to yet; the person may be asked (a plugin with a lock
/// entry).
fn askable() -> Consents {
    Consents {
        may_ask: true,
        ..Consents::default()
    }
}

fn start(plugin: &str, first_use: Arc<FakeFirstUse>, consents: Consents) -> support::Fx {
    start_asking(
        &[plugin],
        Check::AllowAll,
        GRANT_LIFETIME,
        Arc::new(OneWorkspace(root())),
        consents,
        first_use,
    )
}

fn client_call(to: &str, method: &str, args: Vec<u8>) -> Letter {
    let call = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/tui".parse().unwrap(),
        addr(to),
        Body::wire(call.encode_to_vec()),
    )
}

fn command(to: &str, name: &str) -> Letter {
    let req = CommandRequest {
        name: name.into(),
        args: root().display().to_string(),
        thread: None,
        caller: None,
        request: None,
    };
    client_call(to, "command", req.encode_to_vec())
}

fn fetch() -> Letter {
    command("fetcher", "fetch")
}

/// What the plugin's `State()` export returns.
async fn state(fx: &support::Fx, plugin: &str) -> Option<String> {
    let req = InvokeRequest {
        function: "State".into(),
        args: "[]".into(),
        depth: 0,
    };
    let mut letter = client_call(plugin, "invoke", req.encode_to_vec());
    letter.from = support::PROBE.parse().unwrap();
    let id = letter.id;
    fx.kernel.router().send(letter).ok()?;
    let b = until("the state", || {
        fx.replies
            .lock()
            .unwrap()
            .iter()
            .find(|(c, _)| *c == Some(id))
            .map(|(_, b)| b.clone())
    })
    .await;
    let Some(reply::Result::Ok(ok)) = Reply::decode(b.as_slice()).ok()?.result else {
        return None;
    };
    serde_json::from_str::<String>(&InvokeReply::decode(ok.as_slice()).ok()?.result).ok()
}

async fn state_is(fx: &support::Fx, plugin: &str, want: &str) {
    for _ in 0..100 {
        if state(fx, plugin).await.as_deref() == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the plugin never said {want}");
}

fn remote() -> Scope {
    consent::scope("git:remote").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_yes_the_held_call_goes_with_a_grant_that_names_the_consent() {
    let asker = fake_first_use(Answer::Yes);
    let fx = start("fetcher", Arc::clone(&asker), askable());
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/git",
        pb::git::FetchReply { fetched: true }.encode_to_vec(),
    );
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    let (_, grant) = until("the call", || seen.lock().unwrap().first().cloned()).await;
    let limits = limits_of(&fx, &grant);
    assert!(limits.tools.allows(h7_identity::CONSENT_GIT));
    assert!(!limits.workspace.expect("a workspace").read_only);
    assert_eq!(
        asked(&asker),
        [("fetcher".to_string(), "git:remote".to_string())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_no_the_call_is_refused_consent_needed() {
    let fx = start("fetcher", fake_first_use(Answer::No), askable());
    let seen = support::record_grants(&fx.kernel, "h7://you/laptop/svc/git", Vec::new());
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "fetcher", "failed h7/consent_needed").await;
    assert!(seen.lock().unwrap().is_empty(), "nothing left the plugin");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_no_the_person_is_not_asked_again() {
    let asker = fake_first_use(Answer::No);
    let fx = start("fetcher", Arc::clone(&asker), askable());
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "fetcher", "failed h7/consent_needed").await;
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "fetcher", "failed h7/consent_needed").await;
    assert_eq!(asked(&asker).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_may_not_be_asked_is_refused_without_asking() {
    let asker = fake_first_use(Answer::Yes);
    let fx = start("fetcher", Arc::clone(&asker), Consents::default());
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "fetcher", "failed h7/consent_needed").await;
    assert!(asked(&asker).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_prompt_refuses_the_call() {
    let fx = start("fetcher", fake_first_use(Answer::Unanswered), askable());
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "fetcher", "failed h7/consent_needed").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_agreed_to_goes_without_asking() {
    let asker = fake_first_use(Answer::No);
    let mut consents = askable();
    consents.allow(&remote());
    let fx = start("fetcher", Arc::clone(&asker), consents);
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/git",
        pb::git::FetchReply { fetched: true }.encode_to_vec(),
    );
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    until("the call", || seen.lock().unwrap().first().cloned()).await;
    assert!(asked(&asker).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_a_sensitive_scope_gained_since_the_yes_is_asked_for() {
    // The lock agreed to `git:remote` when it held no calls: this H7's
    // schema added `git.fetch` to it since.
    let asker = fake_first_use(Answer::Yes);
    let mut consents = askable();
    consents.scopes.insert("git:remote".into(), BTreeSet::new());
    let fx = start("fetcher", Arc::clone(&asker), consents);
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/git",
        pb::git::FetchReply { fetched: true }.encode_to_vec(),
    );
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    until("the call", || seen.lock().unwrap().first().cloned()).await;
    assert_eq!(
        asked(&asker),
        [("fetcher".to_string(), "git:remote".to_string())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_a_plugin_update_brought_is_asked_for() {
    // The person agreed to `git:write` for the build before; this one
    // also holds `git:remote`.
    let asker = fake_first_use(Answer::No);
    let mut consents = askable();
    consents.allow(&consent::scope("git:write").unwrap());
    let fx = start("fetcher", Arc::clone(&asker), consents);
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "fetcher", "failed h7/consent_needed").await;
    assert_eq!(
        asked(&asker),
        [("fetcher".to_string(), "git:remote".to_string())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_plugin_is_asked_an_install_scope_before_its_first_write() {
    // A default plugin was never asked at install: `threads:create` is
    // asked on first use, before the call leaves the plugin.
    let asker = fake_first_use(Answer::Yes);
    let fx = start("ws", Arc::clone(&asker), askable());
    let reply = pb::threads::CreateReply {
        thread: "h7://you/laptop/thread/t1".into(),
    };
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/threads",
        reply.encode_to_vec(),
    );
    fx.kernel.ensure(&addr("ws")).await.unwrap();
    fx.kernel.router().send(command("ws", "create")).unwrap();
    let (_, grant) = until("the call", || seen.lock().unwrap().first().cloned()).await;
    assert_eq!(
        asked(&asker),
        [("ws".to_string(), "threads:create".to_string())]
    );
    assert!(
        !limits_of(&fx, &grant)
            .workspace
            .expect("a workspace")
            .read_only
    );
    state_is(&fx, "ws", "answered").await;
}

#[test]
fn the_question_shows_the_scopes_doc_the_reason_and_what_is_new() {
    let scope = remote();
    let q = question("worktrees", &scope, None, &[]);
    assert_eq!(
        q,
        format!(
            "worktrees asks for your permission to use git:remote: {}",
            scope.def.doc
        )
    );
    let q = question(
        "worktrees",
        &scope,
        Some("to fetch before a new worktree"),
        &["git.fetch"],
    );
    assert!(
        q.ends_with(" It now also covers: git.fetch. Its reason: to fetch before a new worktree."),
        "{q}"
    );
}

#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A default plugin's consent, asked the first time it needs it (owner
//! decision, 28 Dec): the call is held while the person is asked; yes lets
//! it go with a grant that names the consent, no refuses it
//! `h7/consent_needed` and is not asked again.

use crate::support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::support::{Check, OneWorkspace, addr, limits_of, start_asking, until};
use h7_kernel::{Body, Envelope, Kind, Letter};
use h7_plugins_host::consent::BoxFuture;
use h7_plugins_host::first_use::{Answer, FirstUse, question};
use h7_plugins_host::grant::GRANT_LIFETIME;
use h7_plugins_host::workspaces::{AskFirst, Leave};
use h7_services_api::pb;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{CommandRequest, InvokeReply, InvokeRequest};
use prost::Message;

/// Answers every ask with `.0` and counts the asks.
struct FakeFirstUse(Answer, Mutex<Vec<(String, Leave)>>);

impl FirstUse for FakeFirstUse {
    fn ask<'a>(&'a self, plugin: &'a str, leave: Leave) -> BoxFuture<'a, Answer> {
        self.1.lock().unwrap().push((plugin.to_string(), leave));
        let answer = self.0;
        Box::pin(async move { answer })
    }
}

fn fake_first_use(answer: Answer) -> Arc<FakeFirstUse> {
    Arc::new(FakeFirstUse(answer, Mutex::default()))
}

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "C:\\proj" } else { "/proj" })
}

const ASK_GIT: AskFirst = AskFirst {
    exec: false,
    git: true,
};

fn start(first_use: Arc<FakeFirstUse>, ask_first: AskFirst) -> support::Fx {
    start_asking(
        &["fetcher"],
        Check::AllowAll,
        GRANT_LIFETIME,
        Arc::new(OneWorkspace(root())),
        false,
        first_use,
        ask_first,
    )
}

fn client_call(method: &str, args: Vec<u8>) -> Letter {
    let call = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/tui".parse().unwrap(),
        addr("fetcher"),
        Body::wire(call.encode_to_vec()),
    )
}

fn fetch() -> Letter {
    let req = CommandRequest {
        name: "fetch".into(),
        args: root().display().to_string(),
        thread: None,
        caller: None,
        request: None,
    };
    client_call("command", req.encode_to_vec())
}

/// What the plugin's `State()` export returns.
async fn state(fx: &support::Fx) -> Option<String> {
    let req = InvokeRequest {
        function: "State".into(),
        args: "[]".into(),
        depth: 0,
    };
    let mut letter = client_call("invoke", req.encode_to_vec());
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

async fn state_is(fx: &support::Fx, want: &str) {
    for _ in 0..100 {
        if state(fx).await.as_deref() == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the plugin never said {want}");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_yes_the_held_call_goes_with_a_grant_that_names_the_consent() {
    let asker = fake_first_use(Answer::Yes);
    let fx = start(Arc::clone(&asker), ASK_GIT);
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
        *asker.1.lock().unwrap(),
        [("fetcher".to_string(), Leave::Git)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_no_the_call_is_refused_consent_needed() {
    let fx = start(fake_first_use(Answer::No), ASK_GIT);
    let seen = support::record_grants(&fx.kernel, "h7://you/laptop/svc/git", Vec::new());
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "failed h7/consent_needed").await;
    assert!(seen.lock().unwrap().is_empty(), "nothing left the plugin");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_no_the_person_is_not_asked_again() {
    let asker = fake_first_use(Answer::No);
    let fx = start(Arc::clone(&asker), ASK_GIT);
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "failed h7/consent_needed").await;
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "failed h7/consent_needed").await;
    assert_eq!(asker.1.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_may_not_be_asked_is_refused_without_asking() {
    let asker = fake_first_use(Answer::Yes);
    let fx = start(Arc::clone(&asker), AskFirst::default());
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "failed h7/consent_needed").await;
    assert!(asker.1.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_prompt_refuses_the_call() {
    let fx = start(fake_first_use(Answer::Unanswered), ASK_GIT);
    fx.kernel.ensure(&addr("fetcher")).await.unwrap();
    fx.kernel.router().send(fetch()).unwrap();
    state_is(&fx, "failed h7/consent_needed").await;
}

#[test]
fn the_question_uses_the_install_prompts_words() {
    assert_eq!(
        question("worktrees", Leave::Git, true),
        "worktrees, a default plugin, asks for your permission. \
         It may fetch from git remotes and add worktrees."
    );
    assert!(
        question("dispatch", Leave::Exec, false).ends_with(
            "It may run commands on your machine. It may change files in your workspaces."
        )
    );
}

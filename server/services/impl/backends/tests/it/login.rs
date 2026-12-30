//! Which login a helper call runs on.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_kernel::Address;
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::backends as b;
use h7_services_api::rt;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_backends::{Backends, Helper, Login, Logins, StaticCatalog};
use prost::Message;

const WORK: &str = "claude.k7fm2q9x";
const LAB: &str = "codex.a1b2c3d4";

const NO_HELPER: &str = "h7/backends_no_helper";
const BAD: &str = "h7/bad_argument";
const UNREADABLE: &str = "h7/account_list_unreadable";

/// Answers for `claude` only, and keeps what each call ran on.
#[derive(Default)]
struct Ran(Mutex<Vec<(String, Option<String>)>>);
impl Helper for Ran {
    fn default_backend(&self) -> &str {
        "claude"
    }
    fn answers(&self, backend: &str) -> bool {
        backend == "claude"
    }
    fn complete<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        login: &'a Login,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        assert_eq!(login.is_main(), login.id() == login.backend());
        let ran = (login.id().to_owned(), req.backend);
        self.0.lock().unwrap().push(ran);
        Box::pin(async { Ok(b::CompleteReply::default()) })
    }
}

struct Fixed {
    on: BTreeMap<String, &'static str>,
    /// `None`: the list cannot be read.
    added: Option<bool>,
}
impl Logins for Fixed {
    fn login_of<'a>(
        &'a self,
        thread: &'a Address,
    ) -> rt::BoxFuture<'a, Result<Option<String>, rt::ServiceError>> {
        let on = self.on.get(&thread.to_string());
        Box::pin(async move { Ok(on.map(|on| (*on).to_owned())) })
    }
    fn any_added(&self) -> rt::BoxFuture<'_, Result<bool, rt::ServiceError>> {
        let unreadable = || rt::ServiceError::new(UNREADABLE, "line 12", "fix the file");
        Box::pin(async move { self.added.ok_or_else(unreadable) })
    }
}

/// What a call of `caller` that names `thread` and `backend` runs on, or
/// the code it is refused with.
async fn runs(
    added: Option<bool>,
    caller: &str,
    thread: Option<&str>,
    backend: Option<&str>,
) -> Result<String, String> {
    let env = TestEnv::new();
    let on = [
        ("thread/main", "claude"),
        ("thread/work", WORK),
        ("thread/work/agent/a", WORK),
        ("thread/codex", "codex"),
        ("thread/lab", LAB),
        ("thread/odd", "claude.not an id"),
    ];
    let logins = Fixed {
        on: on
            .map(|(thread, on)| (env.addr(thread).to_string(), on))
            .into(),
        added,
    };
    let info = |id: &str| b::BackendInfo {
        id: id.into(),
        ..Default::default()
    };
    let catalog = StaticCatalog(vec![info("claude"), info("codex")]);
    let ran = Arc::new(Ran::default());
    let svc = Backends::new(
        Arc::new(catalog),
        Some((ran.clone() as Arc<dyn Helper>, Arc::new(logins))),
    );
    let limits = env.limits(h7_identity::Level::I1, &["backends:complete"], false);
    let ctx = env.ctx(caller, limits);
    let req = b::CompleteRequest {
        prompt: "a title for: the secret of this thread".into(),
        backend: backend.map(str::to_owned),
        thread: thread.map(|t| match t.contains('/') {
            true => env.addr(t).to_string(),
            false => t.to_owned(),
        }),
        ..Default::default()
    };
    let done = unary(svc.dispatch(&ctx, "complete", &req.encode_to_vec())).await;
    let mut ran = std::mem::take(&mut *ran.0.lock().unwrap());
    match done {
        Err(e) => {
            assert!(ran.is_empty(), "refused, and yet it ran");
            assert!(!e.next.is_empty(), "{e:?}");
            Err(e.code)
        }
        Ok(_) => {
            assert_eq!(ran.len(), 1);
            let (login, backend) = ran.remove(0);
            assert_eq!(backend.as_deref(), login.split('.').next());
            Ok(login)
        }
    }
}

type Case = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Result<&'static str, &'static str>,
);

async fn check(added: Option<bool>, cases: &[Case]) {
    for (caller, thread, backend, want) in cases {
        let got = runs(added, caller, *thread, *backend).await;
        let got = got.as_deref().map_err(String::as_str);
        assert_eq!(&got, want, "{caller} {thread:?} {backend:?}");
    }
}

#[tokio::test]
async fn with_accounts_a_call_runs_on_the_login_of_its_thread_or_not_at_all() {
    let notes = "plugin/notes";
    check(
        Some(true),
        &[
            (notes, Some("thread/work"), None, Ok(WORK)),
            (notes, Some("thread/work"), Some("claude"), Ok(WORK)),
            (notes, Some("thread/main"), None, Ok("claude")),
            (notes, Some("thread/main"), Some("claude"), Ok("claude")),
            // A thread's own call needs no name, a subagent's neither.
            ("thread/work", None, None, Ok(WORK)),
            ("thread/work", Some("thread/work"), None, Ok(WORK)),
            ("thread/work/agent/a", None, None, Ok(WORK)),
            // Nobody says whose text it is.
            (notes, None, None, Err(NO_HELPER)),
            (notes, None, Some("claude"), Err(NO_HELPER)),
            // It would leave the login the thread is on.
            (notes, Some("thread/work"), Some("codex"), Err(NO_HELPER)),
            (notes, Some("thread/lab"), None, Err(NO_HELPER)),
            (notes, Some("thread/lab"), Some("claude"), Err(NO_HELPER)),
            (notes, Some("thread/codex"), None, Err(NO_HELPER)),
            ("thread/work", Some("thread/main"), None, Err(BAD)),
            ("thread/work/agent/a", Some("thread/work"), None, Err(BAD)),
            // An account is no backend.
            (
                notes,
                Some("thread/work"),
                Some(WORK),
                Err("h7/backends_unknown"),
            ),
            (notes, Some("thread/gone"), None, Err(BAD)),
            (notes, Some("thread/odd"), None, Err(NO_HELPER)),
            (notes, Some("plugin/notes"), None, Err(BAD)),
            (notes, Some("nonsense"), None, Err(BAD)),
        ],
    )
    .await;
}

#[tokio::test]
async fn without_accounts_a_call_runs_as_before() {
    let notes = "plugin/notes";
    check(
        Some(false),
        &[
            (notes, None, None, Ok("claude")),
            (notes, None, Some("codex"), Ok("codex")),
            (notes, Some("thread/main"), None, Ok("claude")),
            (notes, Some("thread/codex"), None, Ok("claude")),
            (notes, Some("thread/codex"), Some("codex"), Ok("codex")),
            // The list was deleted, and the thread still holds that text.
            (notes, Some("thread/lab"), None, Err(NO_HELPER)),
            (notes, Some("thread/work"), Some("codex"), Err(NO_HELPER)),
        ],
    )
    .await;
}

#[tokio::test]
async fn a_list_that_cannot_be_read_does_not_count_as_no_accounts() {
    let notes = "plugin/notes";
    check(
        None,
        &[
            (notes, Some("thread/main"), None, Ok("claude")),
            (notes, None, None, Err(UNREADABLE)),
            (notes, Some("thread/codex"), None, Err(UNREADABLE)),
        ],
    )
    .await;
}

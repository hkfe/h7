#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use h7_kernel::Address;
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::backends as b;
use h7_services_api::rt;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_backends::{Backends, Catalog, Helper, Login, Logins, StaticCatalog};
use prost::Message;

fn model(id: &str, name: &str) -> b::ModelInfo {
    b::ModelInfo {
        id: id.into(),
        name: name.into(),
        default: true,
        ..Default::default()
    }
}

fn catalog() -> Arc<StaticCatalog> {
    Arc::new(StaticCatalog(vec![b::BackendInfo {
        id: "claude".into(),
        name: "Claude Code".into(),
        kind: "cli".into(),
        models: vec![model("opus", "Opus")],
        ..Default::default()
    }]))
}

/// Two backends: `rich` with a named, a blank-named and a hidden model,
/// and `bare` with nothing.
fn two() -> Arc<StaticCatalog> {
    let secret = b::ModelInfo {
        hidden: true,
        default: false,
        ..model("secret", "Secret")
    };
    let rich = b::BackendInfo {
        id: "rich".into(),
        name: "Rich".into(),
        kind: "api".into(),
        models: vec![
            model("big", "Big"),
            b::ModelInfo {
                default: false,
                ..model("small", "")
            },
            secret,
        ],
        modes: vec![b::ModeInfo {
            id: "plan".into(),
            name: "Plan".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let bare = b::BackendInfo {
        id: "bare".into(),
        name: "Bare".into(),
        kind: "cli".into(),
        ..Default::default()
    };
    Arc::new(StaticCatalog(vec![rich, bare]))
}

fn ask(prompt: &str) -> b::CompleteRequest {
    b::CompleteRequest {
        backend: None,
        model: None,
        system: None,
        prompt: prompt.into(),
        max_tokens: None,
        thread: None,
    }
}

/// Every thread is on Main of `rich`, and nobody added an account.
struct OneLogin;
impl Logins for OneLogin {
    fn login_of<'a>(
        &'a self,
        _thread: &'a Address,
    ) -> rt::BoxFuture<'a, Result<Option<String>, rt::ServiceError>> {
        Box::pin(async { Ok(Some("rich".to_owned())) })
    }
    fn any_added(&self) -> rt::BoxFuture<'_, Result<bool, rt::ServiceError>> {
        Box::pin(async { Ok(false) })
    }
}

fn with(catalog: Arc<StaticCatalog>, helper: Arc<dyn Helper>) -> Backends {
    Backends::new(catalog, Some((helper, Arc::new(OneLogin))))
}

struct Echo;
impl Helper for Echo {
    fn default_backend(&self) -> &str {
        "rich"
    }
    fn answers(&self, backend: &str) -> bool {
        backend == "rich"
    }
    fn complete<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _login: &'a Login,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            Ok(b::CompleteReply {
                text: format!("{}: {}", ctx.caller(), req.prompt),
                input_tokens: 1,
                output_tokens: 2,
            })
        })
    }
}

/// Counts the completions that reach it.
#[derive(Default)]
struct Counting(AtomicUsize);
impl Helper for Counting {
    fn default_backend(&self) -> &str {
        "rich"
    }
    fn answers(&self, backend: &str) -> bool {
        backend == "rich"
    }
    fn complete<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _login: &'a Login,
        _req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(b::CompleteReply::default())
        })
    }
}

/// Keeps every request that reaches it.
#[derive(Default)]
struct Capturing(Mutex<Vec<b::CompleteRequest>>);
impl Helper for Capturing {
    fn default_backend(&self) -> &str {
        "rich"
    }
    fn answers(&self, backend: &str) -> bool {
        backend == "rich"
    }
    fn complete<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _login: &'a Login,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(req);
            Ok(b::CompleteReply::default())
        })
    }
}

/// A catalog that shortens Claude ids itself, as Task 26's will.
struct Shortening(StaticCatalog);
impl Catalog for Shortening {
    fn backends(&self) -> Vec<b::BackendInfo> {
        self.0.backends()
    }
    fn model_label(&self, backend: &str, model: &str) -> Option<String> {
        match (backend, model) {
            ("rich", "claude-opus-5-5[1m]") => Some("opus 5.5".into()),
            ("rich", "big") => Some("Big override".into()),
            ("rich", "blank") => Some("  ".into()),
            _ => None,
        }
    }
}

/// Fails every completion with the error it holds.
struct Failing(fn() -> BackendsError);
impl Helper for Failing {
    fn default_backend(&self) -> &str {
        "rich"
    }
    fn answers(&self, backend: &str) -> bool {
        backend == "rich"
    }
    fn complete<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _login: &'a Login,
        _req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move { Err((self.0)()) })
    }
}

async fn label(svc: &Backends, env: &TestEnv, backend: &str, model: &str) -> String {
    let ctx = env.i1(&["backends:read"]);
    let req = b::ModelLabelRequest {
        backend: backend.into(),
        model: model.into(),
    }
    .encode_to_vec();
    let out = unary(svc.dispatch(&ctx, "model_label", &req))
        .await
        .unwrap();
    b::ModelLabelReply::decode(out.as_slice()).unwrap().label
}

async fn complete(
    svc: &Backends,
    env: &TestEnv,
    req: &b::CompleteRequest,
) -> Result<b::CompleteReply, rt::ServiceError> {
    let ctx = env.i1(&["backends:complete"]);
    let out = unary(svc.dispatch(&ctx, "complete", &req.encode_to_vec())).await?;
    Ok(b::CompleteReply::decode(out.as_slice()).unwrap())
}

#[tokio::test]
async fn catalog_calls() {
    let env = TestEnv::new();
    let svc = Backends::new(catalog(), None);
    let ctx = env.i1(&["backends:read", "backends:complete"]);
    let list = b::ListReply::decode(
        unary(svc.dispatch(&ctx, "list", &b::ListRequest {}.encode_to_vec()))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert_eq!(list.backends[0].id, "claude");
    let get = b::GetReply::decode(
        unary(svc.dispatch(
            &ctx,
            "get",
            &b::GetRequest { id: "codex".into() }.encode_to_vec(),
        ))
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert!(get.backend.is_none());
    assert_eq!(label(&svc, &env, "claude", "opus").await, "Opus");
    assert_eq!(label(&svc, &env, "claude", "x-1").await, "x-1");
    let req = ask("hi");
    assert_eq!(
        unary(svc.dispatch(&ctx, "complete", &req.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/backends_no_helper"
    );
}

#[tokio::test]
async fn completions_go_to_the_helper() {
    let env = TestEnv::new();
    let svc = with(catalog(), Arc::new(Echo));
    let req = b::CompleteRequest {
        backend: Some("claude".into()),
        ..ask("hi")
    };
    let r = complete(&svc, &env, &req).await.unwrap();
    assert_eq!(r.text, "h7://you/laptop/thread/t1: hi");
    assert_eq!((r.input_tokens, r.output_tokens), (1, 2));
    let unknown = b::CompleteRequest {
        backend: Some("nope".into()),
        ..req
    };
    assert_eq!(
        complete(&svc, &env, &unknown).await.unwrap_err().code,
        "h7/backends_unknown"
    );
}

#[tokio::test]
async fn model_labels_follow_the_catalog() {
    let env = TestEnv::new();
    let svc = Backends::new(two(), None);
    assert_eq!(label(&svc, &env, "rich", "big").await, "Big");
    // A blank name falls back to the id.
    assert_eq!(label(&svc, &env, "rich", "small").await, "small");
    // So does a name of only spaces.
    let spaces = Backends::new(
        Arc::new(StaticCatalog(vec![b::BackendInfo {
            id: "rich".into(),
            models: vec![model("sp", "  ")],
            ..Default::default()
        }])),
        None,
    );
    assert_eq!(label(&spaces, &env, "rich", "sp").await, "sp");
    // Hidden models are still labelled.
    assert_eq!(label(&svc, &env, "rich", "secret").await, "Secret");
    // A model the backend does not list loses its `[...]` suffix.
    assert_eq!(label(&svc, &env, "rich", "other[1m]").await, "other");
    // An account has the models of its provider.
    assert_eq!(label(&svc, &env, "rich.k7fm2q9x", "big").await, "Big");
    // An unknown backend leaves the model as it is.
    assert_eq!(label(&svc, &env, "nope", "x[1m]").await, "x[1m]");
}

#[tokio::test]
async fn the_catalog_labels_models_first() {
    let env = TestEnv::new();
    let svc = Backends::new(Arc::new(Shortening(StaticCatalog(two().0.clone()))), None);
    // The catalog's own rule wins over the id and over the listed name.
    assert_eq!(
        label(&svc, &env, "rich", "claude-opus-5-5[1m]").await,
        "opus 5.5"
    );
    assert_eq!(label(&svc, &env, "rich", "big").await, "Big override");
    // A blank label from the catalog falls back to the usual rules.
    assert_eq!(label(&svc, &env, "rich", "blank").await, "blank");
    // `None` falls back too.
    assert_eq!(label(&svc, &env, "rich", "secret").await, "Secret");
    assert_eq!(label(&svc, &env, "rich", "other[1m]").await, "other");
}

#[tokio::test]
async fn a_blank_system_prompt_is_dropped() {
    let env = TestEnv::new();
    let helper = Arc::new(Capturing::default());
    let svc = with(two(), helper.clone());
    for system in [Some(""), Some("   "), None, Some("be brief")] {
        let req = b::CompleteRequest {
            system: system.map(str::to_owned),
            ..ask("hi")
        };
        complete(&svc, &env, &req).await.unwrap();
    }
    let seen: Vec<Option<String>> = helper
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.system.clone())
        .collect();
    assert_eq!(seen, [None, None, None, Some("be brief".to_owned())]);
}

#[tokio::test]
async fn an_unknown_backend_wins_over_no_helper() {
    let env = TestEnv::new();
    let svc = Backends::new(two(), None);
    let req = b::CompleteRequest {
        backend: Some("nope".into()),
        ..ask("hi")
    };
    assert_eq!(
        complete(&svc, &env, &req).await.unwrap_err().code,
        "h7/backends_unknown"
    );
}

#[tokio::test]
async fn list_keeps_order_and_hidden_models() {
    let env = TestEnv::new();
    let svc = Backends::new(two(), None);
    let ctx = env.i1(&["backends:read"]);
    let list = b::ListReply::decode(
        unary(svc.dispatch(&ctx, "list", &b::ListRequest {}.encode_to_vec()))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    let ids: Vec<&str> = list.backends.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["rich", "bare"]);
    let secret = list.backends[0]
        .models
        .iter()
        .find(|m| m.id == "secret")
        .unwrap();
    assert!(secret.hidden);
    assert_eq!(list.backends[0].modes[0].id, "plan");
    assert!(list.backends[1].models.is_empty() && list.backends[1].modes.is_empty());
    let get = b::GetReply::decode(
        unary(svc.dispatch(
            &ctx,
            "get",
            &b::GetRequest { id: "bare".into() }.encode_to_vec(),
        ))
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(get.backend.as_ref(), Some(&list.backends[1]));
}

#[tokio::test]
async fn a_bad_completion_is_refused_before_the_helper() {
    let env = TestEnv::new();
    let helper = Arc::new(Counting::default());
    let svc = with(two(), helper.clone());
    let bad = [
        ask("  "),
        b::CompleteRequest {
            backend: Some(String::new()),
            ..ask("hi")
        },
        b::CompleteRequest {
            backend: Some(" ".into()),
            ..ask("hi")
        },
        b::CompleteRequest {
            model: Some("-rf".into()),
            ..ask("hi")
        },
        b::CompleteRequest {
            model: Some("a model".into()),
            ..ask("hi")
        },
        b::CompleteRequest {
            model: Some(String::new()),
            ..ask("hi")
        },
        b::CompleteRequest {
            model: Some("m".repeat(65)),
            ..ask("hi")
        },
        b::CompleteRequest {
            max_tokens: Some(0),
            ..ask("hi")
        },
        b::CompleteRequest {
            max_tokens: Some(64_001),
            ..ask("hi")
        },
    ];
    for req in &bad {
        let err = complete(&svc, &env, req).await.unwrap_err();
        assert_eq!(err.code, "h7/bad_argument", "{req:?}");
    }
    assert_eq!(helper.0.load(Ordering::SeqCst), 0);
    let ok = b::CompleteRequest {
        backend: Some("rich".into()),
        model: Some("claude-opus-5-5[1m]".into()),
        max_tokens: Some(64_000),
        ..ask("hi")
    };
    complete(&svc, &env, &ok).await.unwrap();
    let longest = b::CompleteRequest {
        model: Some("m".repeat(64)),
        ..ask("hi")
    };
    complete(&svc, &env, &longest).await.unwrap();
    let least = b::CompleteRequest {
        max_tokens: Some(1),
        ..ask("hi")
    };
    complete(&svc, &env, &least).await.unwrap();
    assert_eq!(helper.0.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn an_unknown_method_is_unknown() {
    let env = TestEnv::new();
    let svc = Backends::new(two(), None);
    assert_eq!(svc.key(), "backends");
    let ctx = env.i1(&["backends:read"]);
    assert_eq!(
        unary(svc.dispatch(&ctx, "nope", &[]))
            .await
            .unwrap_err()
            .code,
        "h7/unknown_method"
    );
}

#[tokio::test]
async fn a_helper_error_comes_back_unchanged() {
    let env = TestEnv::new();
    let closed = with(
        two(),
        Arc::new(Failing(|| BackendsError::BackendsNoHelper {
            why: "queue closed".into(),
        })),
    );
    let err = complete(&closed, &env, &ask("hi")).await.unwrap_err();
    assert_eq!(err.code, "h7/backends_no_helper");
    assert!(err.message.contains("queue closed"), "{}", err.message);
    let slow = with(
        two(),
        Arc::new(Failing(|| {
            BackendsError::Other(rt::ServiceError::new(
                "h7/svc_call_timeout",
                "the helper took too long",
                "try again",
            ))
        })),
    );
    assert_eq!(
        complete(&slow, &env, &ask("hi")).await.unwrap_err().code,
        "h7/svc_call_timeout"
    );
}

#[tokio::test]
async fn an_accounts_id_gives_its_provider_and_is_in_no_list() {
    let env = TestEnv::new();
    let svc = Backends::new(two(), None);
    let ctx = env.i1(&["backends:read"]);
    let rows = [
        ("rich", Some("rich")),
        ("rich.k7fm2q9x", Some("rich")),
        // Not the shape of an account's id.
        ("rich.x", None),
        ("nope.k7fm2q9x", None),
    ];
    for (id, want) in rows {
        let req = b::GetRequest { id: id.into() }.encode_to_vec();
        let out = unary(svc.dispatch(&ctx, "get", &req)).await.unwrap();
        let got = b::GetReply::decode(out.as_slice()).unwrap().backend;
        assert_eq!(got.map(|b| b.id).as_deref(), want, "{id}");
    }
    let req = b::ListRequest {}.encode_to_vec();
    let out = unary(svc.dispatch(&ctx, "list", &req)).await.unwrap();
    let list = b::ListReply::decode(out.as_slice()).unwrap().backends;
    assert!(list.iter().all(|b| !b.id.contains('.')));
}

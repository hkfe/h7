//! The backends service: the backend catalog (built from each backend.toml
//! on the backend side) and helper completions through a port.
//!
//! The service keeps no state. It reads the catalog on every call, so a
//! catalog that learns models while the server runs needs no change here,
//! and it hands completions to a [`Helper`] (Plan 9's helper queue, spec
//! 10.1), which owns defaults, limits, the per-plugin ledger and timeouts.
//! Which login a completion runs on is decided here (`login.rs`), before the
//! helper sees it.

use std::sync::Arc;

use h7_accounts::backend_of;
use h7_services_api::backends::{self, BackendsService};
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::backends as b;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument};

mod login;

pub use login::{Login, Logins};

/// The most tokens one helper completion may ask for (0.5 `MOST_TOKENS`).
/// A larger ask is refused, never cut.
pub const MOST_TOKENS: u32 = 64_000;

/// The longest model name a completion may name.
const MODEL_MAX: usize = 64;

/// Which backends exist, in the order clients show them.
pub trait Catalog: Send + Sync + 'static {
    fn backends(&self) -> Vec<b::BackendInfo>;

    /// A short label for `model` on `backend` (for example Claude's
    /// `claude-opus-5-5[1m]` -> `opus 5.5`), asked before the catalog's
    /// model names. The backend side knows its own id rules; this crate
    /// does not import any backend crate (spec 15). `None` (the default)
    /// falls back to the listed name, then the id without its `[...]`.
    fn model_label(&self, _backend: &str, _model: &str) -> Option<String> {
        None
    }
}

/// A catalog fixed when the server starts.
pub struct StaticCatalog(pub Vec<b::BackendInfo>);

impl Catalog for StaticCatalog {
    fn backends(&self) -> Vec<b::BackendInfo> {
        self.0.clone()
    }
}

/// Runs one helper completion for the caller of `ctx` (its address, and
/// its grant, whose token budget the completion is charged to).
pub trait Helper: Send + Sync + 'static {
    /// The backend of a call that names none and belongs to no thread whose
    /// own backend answers.
    fn default_backend(&self) -> &str;

    /// Whether `backend` answers helper calls.
    fn answers(&self, backend: &str) -> bool;

    /// `login` is the only login this call may start a process on, with that
    /// login's environment. `req.backend` is its backend.
    fn complete<'a>(
        &'a self,
        ctx: &'a CallCtx,
        login: &'a Login,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>>;
}

/// The service, key `backends`.
pub struct Backends {
    catalog: Arc<dyn Catalog>,
    helper: Option<(Arc<dyn Helper>, Arc<dyn Logins>)>,
}

impl Backends {
    /// A helper comes with what says which login a thread is on.
    pub fn new(
        catalog: Arc<dyn Catalog>,
        helper: Option<(Arc<dyn Helper>, Arc<dyn Logins>)>,
    ) -> Backends {
        Backends { catalog, helper }
    }

    /// The backend of a thread's `backend`, which can be an account's id:
    /// every account has its provider's models and abilities.
    fn of_login(&self, id: &str) -> Option<b::BackendInfo> {
        self.find(backend_of(id).unwrap_or(id))
    }

    fn find(&self, id: &str) -> Option<b::BackendInfo> {
        self.catalog.backends().into_iter().find(|x| x.id == id)
    }
}

/// What people call `model` on `backend`, a backend's or an account's id.
pub fn model_name(catalog: &dyn Catalog, backend: &str, model: &str) -> String {
    let backend = backend_of(backend).unwrap_or(backend);
    if let Some(label) = catalog
        .model_label(backend, model)
        .filter(|l| !l.trim().is_empty())
    {
        return label;
    }
    let Some(info) = catalog.backends().into_iter().find(|b| b.id == backend) else {
        return model.to_owned();
    };
    match info.models.into_iter().find(|m| m.id == model) {
        Some(m) if !m.name.trim().is_empty() => m.name,
        _ => without_suffix(model).to_owned(),
    }
}

/// `opus[1m]` -> `opus`: a trailing `[...]` is a variant, not part of the
/// name.
fn without_suffix(model: &str) -> &str {
    match model.strip_suffix(']').and_then(|m| m.rfind('[')) {
        Some(at) if at > 0 => &model[..at],
        _ => model,
    }
}

/// A model name goes to a CLI as an argument: letters, digits and `._-[]:`
/// only, never starting with `-`.
fn is_model_name(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= MODEL_MAX
        && !model.starts_with('-')
        && model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-[]:".contains(&c))
}

/// The checks on the request itself, before anything runs.
fn check(req: &b::CompleteRequest) -> Result<(), BackendsError> {
    let bad = |why: &str| Err(BackendsError::Other(bad_argument(why)));
    if req.prompt.trim().is_empty() {
        return bad("backends.complete needs a prompt");
    }
    if req
        .backend
        .as_deref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return bad("backends.complete got a blank backend id; leave it unset for the default");
    }
    if req.model.as_deref().is_some_and(|m| !is_model_name(m)) {
        return bad("backends.complete got a model name with characters a model name cannot have");
    }
    if let Some(n) = req.max_tokens
        && (n == 0 || n > MOST_TOKENS)
    {
        return Err(BackendsError::Other(bad_argument(format!(
            "backends.complete max_tokens must be from 1 to {MOST_TOKENS}, not {n}"
        ))));
    }
    Ok(())
}

impl BackendsService<CallCtx> for Backends {
    fn list<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: b::ListRequest,
    ) -> rt::BoxFuture<'a, Result<b::ListReply, BackendsError>> {
        Box::pin(async move {
            Ok(b::ListReply {
                backends: self.catalog.backends(),
            })
        })
    }

    fn get<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: b::GetRequest,
    ) -> rt::BoxFuture<'a, Result<b::GetReply, BackendsError>> {
        Box::pin(async move {
            Ok(b::GetReply {
                backend: self.of_login(&req.id),
            })
        })
    }

    fn model_label<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: b::ModelLabelRequest,
    ) -> rt::BoxFuture<'a, Result<b::ModelLabelReply, BackendsError>> {
        Box::pin(async move {
            Ok(b::ModelLabelReply {
                label: model_name(self.catalog.as_ref(), &req.backend, &req.model),
            })
        })
    }

    fn complete<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            check(&req)?;
            if let Some(id) = req.backend.as_deref()
                && self.find(id).is_none()
            {
                return Err(BackendsError::BackendsUnknown { id: id.to_owned() });
            }
            let Some((helper, logins)) = self.helper.as_ref() else {
                return Err(BackendsError::BackendsNoHelper {
                    why: "no helper backend is set up".into(),
                });
            };
            let mut req = req;
            // A blank system prompt is no system prompt (0.5 `model.rs`), so
            // a CLI-backed helper never passes an empty flag.
            req.system = req.system.filter(|s| !s.trim().is_empty());
            let login = login::pick(ctx, &req, helper.as_ref(), logins.as_ref()).await?;
            req.backend = Some(login.backend().to_owned());
            helper.complete(ctx, &login, req).await
        })
    }
}

impl Hosted for Backends {
    fn key(&self) -> &'static str {
        "backends"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        backends::dispatch(self, ctx, method, args)
    }
}

#[cfg(test)]
mod tests {
    use super::{is_model_name, without_suffix};

    #[test]
    fn suffixes_come_off() {
        assert_eq!(without_suffix("opus[1m]"), "opus");
        assert_eq!(without_suffix("opus"), "opus");
        assert_eq!(without_suffix("[1m]"), "[1m]");
        assert_eq!(without_suffix("a[b]c"), "a[b]c");
    }

    #[test]
    fn model_names() {
        assert!(is_model_name("claude-opus-5-5[1m]"));
        assert!(is_model_name("gpt-6.3:latest"));
        assert!(!is_model_name("-rf"));
        assert!(!is_model_name("a b"));
        assert!(!is_model_name("a;b"));
        assert!(!is_model_name(""));
        assert!(!is_model_name(&"m".repeat(65)));
    }
}

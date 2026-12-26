//! The notify service: OS notifications through the 0.5 `h7-notify` crate,
//! unchanged (spec 15). The note's `plugin` is the calling plugin's name,
//! and `show` runs in `spawn_blocking` because the OS toast APIs block.
//! Nothing here opens a window or a browser.

use std::sync::Arc;

use h7_notify::{Note, Notifier, Urgency};
use h7_services_api::errors::NotifyError;
use h7_services_api::notify::{self, NotifyService};
use h7_services_api::pb::notify as n;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted};

/// The `notify` service over one [`Notifier`].
pub struct Notify {
    notifier: Arc<dyn Notifier>,
}

impl Notify {
    pub fn new(notifier: Arc<dyn Notifier>) -> Notify {
        Notify { notifier }
    }

    /// The notifier `H7_NOTIFY` / `H7_NOTIFY_SINK` choose (h7-notify's rules).
    pub fn from_env() -> Notify {
        Notify {
            notifier: Arc::from(h7_notify::from_env()),
        }
    }
}

/// No urgency is `normal`; any word but `low`, `normal` or `critical` is
/// refused (0.5's mapping).
fn urgency(word: Option<&str>) -> Result<Urgency, NotifyError> {
    match word {
        None => Ok(Urgency::Normal),
        Some(word) => Urgency::parse(word).ok_or_else(|| NotifyError::NotifyBadUrgency {
            urgency: word.to_owned(),
        }),
    }
}

impl NotifyService<CallCtx> for Notify {
    fn send<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: n::SendRequest,
    ) -> rt::BoxFuture<'a, Result<n::SendReply, NotifyError>> {
        Box::pin(async move {
            let urgency = urgency(req.urgency.as_deref())?;
            let note = Note {
                title: req.title,
                body: req.body,
                tag: req.tag.filter(|t| !t.is_empty()),
                urgency,
                plugin: ctx.plugin_name().map(str::to_owned),
            }
            .tidy();
            let notifier = Arc::clone(&self.notifier);
            tokio::task::spawn_blocking(move || notifier.show(&note))
                .await
                .map_err(|e| NotifyError::NotifyFailed { why: e.to_string() })?
                .map_err(|why| NotifyError::NotifyFailed { why })?;
            Ok(n::SendReply { shown: true })
        })
    }
}

impl Hosted for Notify {
    fn key(&self) -> &'static str {
        "notify"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        notify::dispatch(self, ctx, method, args)
    }
}

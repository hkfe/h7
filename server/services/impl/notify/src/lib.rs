//! The notify service: OS notifications through the 0.5 `h7-notify` crate,
//! unchanged (spec 15). The note's `plugin` is the calling plugin's name,
//! and `show` runs in `spawn_blocking` because the OS toast APIs block.
//! At most [`MAX_WAITING`] notes are being shown at once: a hung notifier
//! (a stuck D-Bus, say) cannot fill tokio's blocking pool, which the host's
//! store writes share; a note past the limit is `h7/notify_failed`.
//! Nothing here opens a window or a browser.

use std::sync::Arc;

use h7_notify::{Note, Notifier, Urgency};
use h7_services_api::errors::NotifyError;
use h7_services_api::notify::{self, NotifyService};
use h7_services_api::pb::notify as n;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted};
use tokio::sync::Semaphore;

/// How many notes may be in the notifier at once (0.5 had one worker and a
/// queue of 32; a blocking `show` cannot be cancelled, so this bounds the
/// threads a hung notifier can hold).
pub const MAX_WAITING: usize = 4;

/// The longest tag kept, in characters; a longer one is cut.
pub const MAX_TAG: usize = 64;

/// The `notify` service over one [`Notifier`].
pub struct Notify {
    notifier: Arc<dyn Notifier>,
    slots: Arc<Semaphore>,
}

impl Notify {
    pub fn new(notifier: Arc<dyn Notifier>) -> Notify {
        Notify {
            notifier,
            slots: Arc::new(Semaphore::new(MAX_WAITING)),
        }
    }

    /// The notifier `H7_NOTIFY` / `H7_NOTIFY_SINK` choose (h7-notify's rules).
    pub fn from_env() -> Notify {
        Notify::new(Arc::from(h7_notify::from_env()))
    }
}

/// The tag trimmed, without control characters and cut to [`MAX_TAG`]
/// characters; a blank tag is no tag.
fn tag(tag: Option<String>) -> Option<String> {
    let kept: String = tag?.chars().filter(|c| !c.is_control()).collect();
    let kept: String = kept.trim().chars().take(MAX_TAG).collect();
    let kept = kept.trim_end();
    (!kept.is_empty()).then(|| kept.to_owned())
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
                tag: tag(req.tag),
                urgency,
                plugin: ctx.plugin_name().map(str::to_owned),
            }
            .tidy();
            let permit = Arc::clone(&self.slots).try_acquire_owned().map_err(|_| {
                NotifyError::NotifyFailed {
                    why: "too many notifications waiting".into(),
                }
            })?;
            let notifier = Arc::clone(&self.notifier);
            // The permit moves into the closure: it is held until `show`
            // returns, even when the caller has given up waiting.
            tokio::task::spawn_blocking(move || {
                let shown = notifier.show(&note);
                drop(permit);
                shown
            })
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

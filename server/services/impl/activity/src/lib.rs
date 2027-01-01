//! The activity service (0.5 Presence): Discord Rich Presence through the
//! 0.5 `h7-discord` crate, unchanged (spec 15), behind a sink port.
//! Nothing here opens a window or a browser.

use std::sync::Arc;

use h7_services_api::activity::{self, ActivityService as Service};
use h7_services_api::errors::ActivityError;
use h7_services_api::pb::activity as a;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted};

/// Where presence updates go: Discord in the server, a fake in tests.
pub trait ActivitySink: Send + Sync + 'static {
    /// Shows `activity` under `app_id` (`None`: H7's own app).
    fn set(&self, app_id: Option<&str>, activity: h7_discord::Activity);
    fn clear(&self);
    /// `(word, sentence)`: the status word and a line for people. With
    /// [`DiscordSink`] the word is one of `unused` (nothing shown yet),
    /// `no_client_id`, `waiting` (Discord not running), `connected`,
    /// `refused` (Discord refused the app id) or `stopped` (cleared).
    fn status(&self) -> (String, String);
}

/// The [`ActivitySink`] over one [`h7_discord::Presence`].
///
/// Dropping it stops the presence thread and waits up to one second for
/// it, so drop it at shutdown or off the async workers.
pub struct DiscordSink {
    presence: h7_discord::Presence,
}

impl DiscordSink {
    /// Starts the presence thread; it stays idle until the first `set`.
    pub fn start(options: h7_discord::Options) -> DiscordSink {
        DiscordSink {
            presence: h7_discord::Presence::start(options),
        }
    }

    /// [`start`](Self::start) with Discord's own endpoints and H7's app id:
    /// what the server hosts.
    pub fn start_h7() -> DiscordSink {
        DiscordSink::start(h7_discord::Options::new(Arc::new(|| {
            h7_discord::client_id(None)
        })))
    }
}

impl ActivitySink for DiscordSink {
    fn set(&self, app_id: Option<&str>, activity: h7_discord::Activity) {
        self.presence.set_as(app_id, activity);
    }

    fn clear(&self) {
        self.presence.clear();
    }

    fn status(&self) -> (String, String) {
        (
            self.presence.status().word().to_owned(),
            self.presence.describe(),
        )
    }
}

/// The schema's activity as `h7-discord`'s.
pub fn to_discord(x: a::ActivityInfo) -> h7_discord::Activity {
    h7_discord::Activity {
        details: x.details,
        state: x.state,
        start: x.start,
        large_image: x.large_image,
        large_text: x.large_text,
        small_image: x.small_image,
        small_text: x.small_text,
        buttons: x
            .buttons
            .into_iter()
            .map(|b| h7_discord::Button {
                label: b.label,
                url: b.url,
            })
            .collect(),
    }
}

/// The `activity` service over one [`ActivitySink`].
pub struct ActivityService {
    sink: Arc<dyn ActivitySink>,
}

impl ActivityService {
    pub fn new(sink: Arc<dyn ActivitySink>) -> ActivityService {
        ActivityService { sink }
    }
}

/// A blank app id means H7's default, as `Presence::set_as` reads it; any
/// other id must be 1 to 20 digits, or the call is refused (where 0.5's
/// Presence dropped the update silently).
fn app_id(id: Option<&str>) -> Result<Option<&str>, ActivityError> {
    match id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(trimmed) if !h7_discord::valid_app_id(trimmed) => {
            Err(ActivityError::ActivityBadAppId {
                app_id: id.unwrap_or_default().to_owned(),
            })
        }
        ok => Ok(ok),
    }
}

impl Service<CallCtx> for ActivityService {
    fn set<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: a::SetRequest,
    ) -> rt::BoxFuture<'a, Result<a::SetReply, ActivityError>> {
        Box::pin(async move {
            let id = app_id(req.app_id.as_deref())?;
            self.sink
                .set(id, to_discord(req.activity.unwrap_or_default()));
            Ok(a::SetReply {})
        })
    }

    fn clear<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: a::ClearRequest,
    ) -> rt::BoxFuture<'a, Result<a::ClearReply, ActivityError>> {
        Box::pin(async move {
            self.sink.clear();
            Ok(a::ClearReply {})
        })
    }

    fn status<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: a::StatusRequest,
    ) -> rt::BoxFuture<'a, Result<a::StatusReply, ActivityError>> {
        Box::pin(async move {
            let (status, describe) = self.sink.status();
            Ok(a::StatusReply { status, describe })
        })
    }
}

impl Hosted for ActivityService {
    fn key(&self) -> &'static str {
        "activity"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        activity::dispatch(self, ctx, method, args)
    }
}

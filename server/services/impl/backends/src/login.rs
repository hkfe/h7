//! Which login a helper call runs on. Its prompt holds text of a thread, and
//! that text goes to the login the thread is on, or nowhere: a call never
//! falls back to a main login because it does not know better.

use h7_accounts::{backend_of, is_main};
use h7_kernel::Address;
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::backends as b;
use h7_services_api::rt;
use h7_services_host::{CallCtx, bad_argument};

use crate::Helper;

const NO_HELPER: &str = h7_errors::codes::BACKENDS_NO_HELPER.as_str();

/// What the rule asks the server.
pub trait Logins: Send + Sync + 'static {
    /// The login `thread` is on now: a backend's id, or an added account's.
    /// `None` when there is no such thread. Never an older answer: the
    /// thread may have moved a moment ago.
    fn login_of<'a>(
        &'a self,
        thread: &'a Address,
    ) -> rt::BoxFuture<'a, Result<Option<String>, rt::ServiceError>>;

    /// Whether an account was ever added, of any provider. A removed one
    /// counts: threads still hold its text. A list that cannot be read is an
    /// error, not "no".
    fn any_added(&self) -> rt::BoxFuture<'_, Result<bool, rt::ServiceError>>;
}

/// The one login a helper call may start a process on. Only the `backends`
/// service makes one, so a [`Helper`] cannot run a call the rule refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    id: String,
    thread: Option<Address>,
}

impl Login {
    /// The thread the login was taken from. The call may wait before it
    /// runs: whether the thread is still on the login, and its text may
    /// still go there, is asked again then.
    pub fn thread(&self) -> Option<&Address> {
        self.thread.as_ref()
    }

    /// The backend's id (its main login), or an added account's.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The backend's id, whichever login it is.
    pub fn backend(&self) -> &str {
        backend_of(&self.id).unwrap_or(&self.id)
    }

    pub fn is_main(&self) -> bool {
        is_main(&self.id)
    }
}

fn refused(message: &str, next: &str) -> BackendsError {
    BackendsError::Other(rt::ServiceError::new(
        NO_HELPER,
        format!("helper completions are not available: {message}"),
        next,
    ))
}

fn is_thread(addr: &Address) -> bool {
    matches!(addr.kind(), Some("thread" | "agent" | "workflow"))
}

/// The thread whose text the call holds: the one it names, or the caller. A
/// thread can only speak for itself: its text would go to the other's login.
fn whose(ctx: &CallCtx, named: Option<&str>) -> Result<Option<Address>, BackendsError> {
    let bad = |why: String| BackendsError::Other(bad_argument(why));
    let named = named
        .map(str::parse::<Address>)
        .transpose()
        .map_err(|e| bad(format!("thread: {e}")))?;
    if let Some(thread) = &named
        && !is_thread(thread)
    {
        return Err(bad(format!("{thread} is not a thread")));
    }
    let caller = Some(ctx.caller()).filter(|c| is_thread(c));
    match (named, caller) {
        (Some(thread), Some(me)) if thread != *me => Err(bad(
            "a thread can name only itself in backends.complete".to_owned(),
        )),
        (named, caller) => Ok(named.or_else(|| caller.cloned())),
    }
}

/// The login `req` runs on:
///
/// - the login of its thread, unless the call names another backend, or that
///   backend answers no helper calls;
/// - else a main login, but only while nobody ever added an account.
pub(crate) async fn pick(
    ctx: &CallCtx,
    req: &b::CompleteRequest,
    helper: &dyn Helper,
    logins: &dyn Logins,
) -> Result<Login, BackendsError> {
    let asked = req.backend.as_deref();
    let thread = whose(ctx, req.thread.as_deref())?;
    let mut added = false;
    if let Some(thread) = &thread {
        let on = logins.login_of(thread).await;
        let on = on.map_err(BackendsError::Other)?.ok_or_else(|| {
            BackendsError::Other(bad_argument(format!("there is no thread {thread}")))
        })?;
        let own = backend_of(&on).ok_or_else(|| {
            refused(
                "the thread is on a login this H7 does not know",
                "update H7, then try again",
            )
        })?;
        if asked.map_or_else(|| helper.answers(own), |asked| asked == own) {
            return Ok(Login {
                id: on,
                thread: Some(thread.clone()),
            });
        }
        // Also when the list says there are none: somebody deleted it.
        added = !is_main(&on);
    }
    if added || logins.any_added().await.map_err(BackendsError::Other)? {
        return Err(match thread {
            None => refused(
                "this computer has several accounts, and the call does not say which thread its \
                 text is from",
                "name the thread the text is from",
            ),
            Some(_) => refused(
                "this computer has several accounts, and a thread's text goes only to the account \
                 the thread is on",
                "use a thread on a backend that answers helper calls, and name no other backend",
            ),
        });
    }
    Ok(Login {
        id: asked.unwrap_or_else(|| helper.default_backend()).to_owned(),
        thread: None,
    })
}

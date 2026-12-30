//! Asking for a default plugin's consent the first time it needs it
//! (owner decision, 28 Dec). A default plugin (dispatch, worktrees, git)
//! is never installed through a prompt, so it starts without leave to run
//! commands or reach git remotes. The first time it makes such a call the
//! pump holds the call and asks the person through the prompt desk, with
//! the install prompt's words. Yes is recorded in `lock.json` as an
//! install consent is (and `plugins.read_only` takes it back); no is
//! recorded as a refusal, so it does not ask again until the plugin is
//! reset: `plugins.read_only` clears its consents and refusals alike.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use tokio::sync::oneshot;

use crate::consent::BoxFuture;
use crate::host::HostState;
use crate::workspaces::Leave;

/// What the person said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// Nobody answered in time, or nobody could be asked: nothing is
    /// recorded, so the next call asks again.
    Unanswered,
}

/// Who asks the person for a default plugin's consent, and records it.
pub trait FirstUse: Send + Sync {
    /// Asks whether `plugin` may have `leave`; a yes or a no is recorded
    /// before the answer comes back.
    fn ask<'a>(&'a self, plugin: &'a str, leave: Leave) -> BoxFuture<'a, Answer>;
}

/// Asks nobody: every call that needs a consent is refused.
pub struct NoFirstUse;

impl FirstUse for NoFirstUse {
    fn ask<'a>(&'a self, _: &'a str, _: Leave) -> BoxFuture<'a, Answer> {
        Box::pin(async { Answer::Unanswered })
    }
}

/// The question the person is asked.
pub fn question(plugin: &str, leave: Leave, writes: bool) -> String {
    let mut q = format!(
        "{plugin}, a default plugin, asks for your permission. {}",
        leave.sentence()
    );
    if !writes {
        q.push_str(" It may change files in your workspaces.");
    }
    q
}

/// The prompt's answers, yes first.
pub const CHOICES: [&str; 2] = ["allow", "deny"];

type Waiters = HashMap<(String, Leave), Vec<oneshot::Sender<Answer>>>;

/// The host's [`FirstUse`]: one prompt per plugin and consent at a time
/// (a second call waits on the first one's answer), through `svc/plugins`'
/// prompt desk.
#[derive(Default)]
pub(crate) struct FirstUseDesk {
    state: OnceLock<Weak<HostState>>,
    open: Mutex<Waiters>,
}

impl FirstUseDesk {
    /// The host it asks for, once the host exists.
    pub(crate) fn attach(&self, state: &Arc<HostState>) {
        let _ = self.state.set(Arc::downgrade(state));
    }

    fn waiters(&self) -> std::sync::MutexGuard<'_, Waiters> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn settle(&self, plugin: &str, leave: Leave) -> Answer {
        let Some(state) = self.state.get().and_then(Weak::upgrade) else {
            return Answer::Unanswered;
        };
        let answer = crate::service::ask_first_use(&state, plugin, leave).await;
        if answer != Answer::Unanswered
            && let Err(e) = crate::host::record_first_use(&state, plugin, leave, answer).await
        {
            tracing::warn!(plugin, error = %e, "a consent answer was not recorded");
            return Answer::Unanswered;
        }
        answer
    }
}

/// The ask the others wait on. Dropped before it settles (the plugin
/// that asked stopped), its waiters hear `Unanswered` and the next call
/// asks again.
struct Asking<'a> {
    desk: &'a FirstUseDesk,
    key: (String, Leave),
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        for tx in self.desk.waiters().remove(&self.key).unwrap_or_default() {
            let _ = tx.send(Answer::Unanswered);
        }
    }
}

impl FirstUse for FirstUseDesk {
    fn ask<'a>(&'a self, plugin: &'a str, leave: Leave) -> BoxFuture<'a, Answer> {
        Box::pin(async move {
            let key = (plugin.to_string(), leave);
            let waiting = {
                let mut open = self.waiters();
                match open.get_mut(&key) {
                    Some(waiters) => {
                        let (tx, rx) = oneshot::channel();
                        waiters.push(tx);
                        Some(rx)
                    }
                    None => {
                        open.insert(key.clone(), Vec::new());
                        None
                    }
                }
            };
            if let Some(rx) = waiting {
                return rx.await.unwrap_or(Answer::Unanswered);
            }
            let asking = Asking { desk: self, key };
            let answer = self.settle(plugin, leave).await;
            for tx in self.waiters().remove(&asking.key).unwrap_or_default() {
                let _ = tx.send(answer);
            }
            answer
        })
    }
}

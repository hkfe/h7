//! Asking for a scope the first time a plugin needs it (owner decision,
//! 28 Dec; contract spec 7.4). What is asked comes from the schema: a
//! `consent = "first_use"` scope is asked here for every plugin, and a
//! default plugin (dispatch, worktrees, git), never installed through a
//! prompt, is asked its `install` scopes here too. A call a sensitive
//! scope gained since the person agreed (a plugin or H7 update) is asked
//! here as well. The pump holds the call and asks the person through the
//! prompt desk, with the scope's `doc` and the plugin's reason. Yes is
//! recorded in `lock.json` as an install consent is, with the calls the
//! scope holds now (and `plugins.read_only` takes it back); no is recorded
//! as a refusal, so it does not ask again until the plugin is reset:
//! `plugins.read_only` clears its consents and refusals alike. A fork
//! (`h7 plugin fork`) is asked too, and its answers are kept in memory
//! only: the lock entry of its name is the installed copy's.
//!
//! The plugin test harness answers for the person instead
//! ([`install`]): every plugin of its node is asked there, and a dev
//! plugin there has agreed to nothing, so it is asked each consent it
//! needs, as a default plugin is. A server never installs one.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError, RwLock, Weak};

use h7_kernel::Address;
use tokio::sync::oneshot;

use crate::consent::{BoxFuture, Scope, reason};
use crate::host::HostState;

/// What the person said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// Nobody answered in time, or nobody could be asked: nothing is
    /// recorded, so the next call asks again.
    Unanswered,
}

/// Who asks the person for a scope on first use, and records it.
pub trait FirstUse: Send + Sync {
    /// Asks whether `plugin` may use `scope`; a yes or a no is recorded
    /// before the answer comes back.
    fn ask<'a>(&'a self, plugin: &'a str, scope: Scope) -> BoxFuture<'a, Answer>;
}

/// Asks nobody: every call that needs a consent is refused.
pub struct NoFirstUse;

impl FirstUse for NoFirstUse {
    fn ask<'a>(&'a self, _: &'a str, _: Scope) -> BoxFuture<'a, Answer> {
        Box::pin(async { Answer::Unanswered })
    }
}

/// The question the person is asked: the scope's `doc`, the plugin's
/// reason (its `[services]` entry's `why`), and the calls a scope the
/// person agreed to before has gained.
pub fn question(plugin: &str, scope: &Scope, why: Option<&str>, new: &[&str]) -> String {
    let mut q = format!(
        "{plugin} asks for your permission to use {}: {}",
        scope.tool(),
        scope.def.doc
    );
    if !new.is_empty() {
        q.push_str(&format!(" It now also covers: {}.", new.join(", ")));
    }
    q.push_str(&reason(why));
    q
}

/// The prompt's answers, yes first.
pub const CHOICES: [&str; 2] = ["allow", "deny"];

type Waiters = HashMap<(String, String), Vec<oneshot::Sender<Answer>>>;

/// The host's [`FirstUse`]: one prompt per plugin and scope at a time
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

    async fn settle(&self, plugin: &str, scope: Scope) -> Answer {
        let Some(state) = self.state.get().and_then(Weak::upgrade) else {
            return Answer::Unanswered;
        };
        let answer = crate::service::ask_first_use(&state, plugin, scope).await;
        if answer != Answer::Unanswered
            && let Err(e) = crate::host::record_first_use(&state, plugin, scope, answer).await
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
    key: (String, String),
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        for tx in self.desk.waiters().remove(&self.key).unwrap_or_default() {
            let _ = tx.send(Answer::Unanswered);
        }
    }
}

impl FirstUse for FirstUseDesk {
    fn ask<'a>(&'a self, plugin: &'a str, scope: Scope) -> BoxFuture<'a, Answer> {
        Box::pin(async move {
            let key = (plugin.to_string(), scope.tool());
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
            let answer = self.settle(plugin, scope).await;
            for tx in self.waiters().remove(&asking.key).unwrap_or_default() {
                let _ = tx.send(answer);
            }
            answer
        })
    }
}

static ANSWERERS: LazyLock<RwLock<HashMap<String, Arc<dyn FirstUse>>>> =
    LazyLock::new(RwLock::default);

/// Asks `answers` instead of the person for every plugin of `node` until
/// the guard drops (`h7-server plugin test`). Kept by node address, as
/// `crate::clock` keeps a test clock, so the host's configuration stays
/// as it is. Plugins read it when they start.
#[must_use = "the answers are removed when the guard drops"]
pub fn install(node: &Address, answers: Arc<dyn FirstUse>) -> FirstUseGuard {
    let key = node.node_address().to_string();
    ANSWERERS
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone(), answers);
    FirstUseGuard(key)
}

/// Who answers for the person on the node `addr` is on, if a test
/// installed one.
pub fn of(addr: &Address) -> Option<Arc<dyn FirstUse>> {
    let answerers = ANSWERERS.read().unwrap_or_else(PoisonError::into_inner);
    if answerers.is_empty() {
        return None;
    }
    answerers.get(&addr.node_address().to_string()).cloned()
}

/// Removes its node's answers when dropped.
pub struct FirstUseGuard(String);

impl Drop for FirstUseGuard {
    fn drop(&mut self) {
        ANSWERERS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

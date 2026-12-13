//! Input-box hooks: completion items, mention providers and the pre-send chain (Task 13).
//!
//! The server owns the mechanism, and the plugin host (Task 14) owns the hooks. Every message a user
//! sends with `session.send`, and the prompt of `session.create`, passes [`prepare`] before it is
//! recorded. Relays, `ctx.send`, `h7.sessions.send` and commands (`command.run`, the built-in
//! `/help`, `/model`, `/mode`) never do. The text that comes out enters the bus as before (rule 3).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use h7_protocol::event::NoticeLevel;
use h7_protocol::input::{
    CompletionItem, MentionCompleteParams, MentionCompleteResult, MentionInfo, MentionItem,
    MentionRef, MessageRefused,
};
use h7_protocol::methods::{capability, method};
use h7_protocol::rpc::{RpcError, code};
use serde_json::Value;
use tokio::sync::watch;

use crate::handlers::{parse, session_error, to_value};
use crate::state::{ClientHandle, ServerState};

/// What the pre-send chain made of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome {
    Keep(String),
    /// `by`: the plugins that changed it, in chain order.
    Rewritten {
        text: String,
        by: Vec<String>,
    },
    Refused {
        plugin: String,
        reason: String,
    },
}

/// What the plugin host does for the input box. Implemented by the plugin manager (Task 14).
#[async_trait::async_trait]
pub trait InputHooks: Send + Sync {
    /// The `@` providers, in plugin order; a name an earlier plugin holds is left out.
    fn mentions(&self) -> Vec<MentionInfo>;
    /// Items for `@query`, merged in plugin order.
    async fn mention_complete(&self, session_id: &str, query: &str) -> Vec<MentionItem>;
    /// Rich candidates for a `string` or `rest` argument of a plugin command (M5's `complete`).
    async fn complete_items(
        &self,
        session_id: &str,
        command: &str,
        arg: &str,
        prefix: &str,
    ) -> Vec<CompletionItem>;
    /// The pre-send chain. `session_id` is `None` for the prompt of a session being created.
    async fn on_submit(&self, session_id: Option<&str>, text: String) -> SubmitOutcome;
    /// The context accepted mentions add: (plugin, text), in the order of `mentions`.
    async fn expand(&self, session_id: &str, mentions: &[MentionRef]) -> Vec<(String, String)>;
}

pub(crate) fn hooks(state: &ServerState) -> Option<Arc<dyn InputHooks>> {
    state.plugins().and_then(|host| host.input_hooks())
}

/// Capabilities this module adds to `hello`.
pub(crate) fn capabilities(state: &ServerState) -> Vec<&'static str> {
    if hooks(state).is_some() {
        vec![capability::INPUT_HOOKS]
    } else {
        Vec::new()
    }
}

/// `Some` for a method this module owns.
pub(crate) async fn dispatch(
    state: &ServerState,
    _client: &ClientHandle,
    name: &str,
    params: Value,
) -> Option<Result<Value, RpcError>> {
    if name != method::MENTION_COMPLETE {
        return None;
    }
    Some(mention_complete(state, params).await)
}

async fn mention_complete(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let Some(hooks) = hooks(state) else {
        return Err(RpcError::new(
            code::METHOD_NOT_FOUND,
            "unknown method: this server has no input hooks",
        ));
    };
    let params: MentionCompleteParams = parse(params)?;
    state
        .sessions()
        .backend_info(&params.session_id)
        .map_err(session_error)?;
    let query: String = params
        .query
        .chars()
        .take(h7_protocol::input::MAX_MENTION_QUERY_CHARS)
        .collect();
    let items = hooks.mention_complete(&params.session_id, &query).await;
    to_value(MentionCompleteResult { items })
}

/// A user's message after the chain.
pub(crate) struct Prepared {
    pub(crate) text: String,
    pub(crate) rewritten_by: Option<String>,
}

/// Runs the pre-send chain; a refusal is the `MESSAGE_REFUSED` error to answer with.
pub(crate) async fn prepare(
    state: &ServerState,
    session_id: Option<&str>,
    text: String,
) -> Result<Prepared, RpcError> {
    let Some(hooks) = hooks(state) else {
        return Ok(Prepared {
            text,
            rewritten_by: None,
        });
    };
    match hooks.on_submit(session_id, text).await {
        SubmitOutcome::Keep(text) => Ok(Prepared {
            text,
            rewritten_by: None,
        }),
        SubmitOutcome::Rewritten { text, by } => Ok(Prepared {
            text,
            rewritten_by: Some(by.join(", ")),
        }),
        SubmitOutcome::Refused { plugin, reason } => Err(refused(plugin, reason)),
    }
}

pub(crate) fn refused(plugin: String, reason: String) -> RpcError {
    let mut error = RpcError::new(
        code::MESSAGE_REFUSED,
        format!("refused by {plugin}: {reason}"),
    );
    error.data = serde_json::to_value(MessageRefused { plugin, reason }).ok();
    error
}

/// Tells every window that plugins changed what the user typed.
pub(crate) fn note_rewrite(state: &ServerState, session_id: &str, by: &str) {
    let text = format!("message rewritten by {by}");
    if let Err(error) = state.sessions().notice(session_id, NoticeLevel::Info, text) {
        tracing::warn!(session_id, %error, "cannot record the rewrite notice");
    }
}

/// Attaches the context of the accepted mentions to the session's next message.
pub(crate) async fn attach_mentions(
    state: &ServerState,
    session_id: &str,
    mentions: &[MentionRef],
) {
    if mentions.is_empty() {
        return;
    }
    let Some(hooks) = hooks(state) else {
        return;
    };
    for (plugin, text) in hooks.expand(session_id, mentions).await {
        if let Err(error) = state.sessions().attach(session_id, &plugin, text) {
            tracing::warn!(session_id, plugin, %error, "a mention's context was not attached");
        }
    }
}

/// Keeps the `session.send` requests of one connection in the order they arrived, now that each
/// runs in a task of its own (so that a slow hook never holds the connection: an interrupt read
/// after it is answered at once). The read loop takes a ticket for each send as it reads it; the
/// send waits for its turn, and its ticket hands the turn on when dropped (also on failure).
pub(crate) struct SendOrder {
    taken: AtomicU64,
    served: watch::Sender<u64>,
}

impl SendOrder {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(SendOrder {
            taken: AtomicU64::new(0),
            served: watch::Sender::new(0),
        })
    }

    pub(crate) fn ticket(self: &Arc<Self>) -> Ticket {
        Ticket {
            order: Arc::clone(self),
            number: self.taken.fetch_add(1, Ordering::Relaxed),
        }
    }
}

pub(crate) struct Ticket {
    order: Arc<SendOrder>,
    number: u64,
}

impl Ticket {
    /// Returns once every earlier send of the connection is done.
    pub(crate) async fn wait(&self) {
        let mut served = self.order.served.subscribe();
        // An error means the sender is gone, which cannot happen while `self` holds it.
        let _ = served.wait_for(|next| *next >= self.number).await;
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let number = self.number;
        self.order
            .served
            .send_modify(|next| *next = (*next).max(number + 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn tickets_are_served_in_the_order_they_were_taken() {
        let order = SendOrder::new();
        let first = order.ticket();
        let second = order.ticket();
        let waiting = tokio::spawn(async move {
            second.wait().await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !waiting.is_finished(),
            "the second ran before the first was done"
        );
        first.wait().await;
        drop(first);
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
    }
}

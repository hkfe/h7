//! Opens a chat an agent CLI stored itself as a thread (`history.open`).
//! The log is what the 0.5 import writes for a thread whose chat only the
//! CLI has: the conversation, then the chat's id, so the thread's first
//! message goes on with it. The CLI's own file is only read.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use h7_kernel::{AddrPattern, Address};
use h7_services_api::rt::BoxFuture;
use h7_statetree::Value;
use h7_statetree::replicator::Replicator;
use h7_statetree::tree::View;
use h7_store::error::StoreError;
use h7_store::store::Store;
use h7_svc_catalog::AppendHook;
use h7_svc_history::{ChatOpener, OpenChat, SourceError};

use crate::import05::old::OldThread;
use crate::import05::thread::{Ctx, cli_items, write};
use crate::import05::{ImportError, now_ms};

/// The id of a stored chat's thread starts with this, then the backend and
/// the chat's own id: the same each time, so a chat has one such thread.
pub const ID_PREFIX: &str = "cli-";

// h7-lint: allow(agent-name) the one CLI whose stored chats are read
/// The backend whose chats are in `claude_dir`.
const BACKEND: &str = "claude";

/// Makes the threads, from the chats in `claude_dir`.
pub struct StoredChats {
    store: Arc<Store>,
    claude_dir: PathBuf,
    /// Told of a new thread's log, so it is in the state tree at once: no
    /// actor runs for the thread until its first message.
    wrote: AppendHook,
    /// The state tree, which knows the chat each thread goes on with; set
    /// once the spine made it, before any call is served.
    tree: Arc<OnceLock<Replicator>>,
}

impl StoredChats {
    pub fn new(
        store: Arc<Store>,
        claude_dir: PathBuf,
        wrote: AppendHook,
        tree: Arc<OnceLock<Replicator>>,
    ) -> StoredChats {
        StoredChats {
            store,
            claude_dir,
            wrote,
            tree,
        }
    }

    /// The thread of `node` that goes on with `chat` already: one made in
    /// H7, or one the 0.5 import made. A second one would write to the
    /// CLI's same file.
    async fn thread_with(
        &self,
        node: &Address,
        chat: &str,
    ) -> Result<Option<Address>, SourceError> {
        let Some(tree) = self.tree.get() else {
            return Ok(None);
        };
        // Takes in what was logged a moment ago. A log that cannot be read
        // has its own notice, and stops no other chat from opening.
        let _ = tree.drain().await;
        let threads: AddrPattern = format!("{node}/thread/*").parse().map_err(why)?;
        let mut found = None;
        tree.read().visit(&threads, View::Server, &mut |thread| {
            if found.is_none() && thread.get("session_id").and_then(Value::as_str) == Some(chat) {
                found = Some(thread.addr.clone());
            }
        });
        Ok(found)
    }
}

fn why(e: impl ToString) -> SourceError {
    SourceError::from(e.to_string())
}

impl ChatOpener for StoredChats {
    fn open(&self, open: OpenChat) -> BoxFuture<'_, Result<Address, SourceError>> {
        Box::pin(async move {
            let OpenChat {
                chat,
                cwd,
                node,
                mut limits,
            } = open;
            if chat.backend != BACKEND {
                return Err(why(format!("only {BACKEND} chats can be opened")));
            }
            let id = format!("{ID_PREFIX}{}-{}", chat.backend, chat.id);
            let me = node.child("thread", &id).map_err(why)?;
            if self.store.logs().head(&me).await.map_err(why)?.0 != 0 {
                return Ok(me);
            }
            if let Some(thread) = self.thread_with(&node, &chat.id).await? {
                return Ok(thread);
            }
            let now = now_ms();
            // As for a thread `threads.create` makes: it outlives the caller's grant.
            limits.expires_at = h7_threads::grants::root_expiry(now / 1000);
            let old = OldThread {
                backend: chat.backend,
                chat_id: chat.id.clone(),
                title: Some(chat.title),
                cwd,
                ..OldThread::default()
            };
            let dir = self.claude_dir.clone();
            let at = me.clone();
            // A long chat is a file of many megabytes.
            let built = tokio::task::spawn_blocking(move || {
                let items = cli_items(&dir, &old.chat_id)?
                    .ok_or(ImportError::ChatMissing { chat: chat.id })?;
                let ctx = Ctx {
                    backup: &dir,
                    claude_dir: None,
                    limits: &limits,
                    now_ms: now,
                };
                write(&at, &old, None, &items, Vec::new(), &ctx)
            })
            .await
            .map_err(why)?
            .map_err(why)?;
            match self.store.logs().import_thread(&me, built.entries).await {
                Ok(_) => {
                    (self.wrote)(&me);
                    Ok(me)
                }
                // Another call was first.
                Err(StoreError::NotEmpty { .. }) => Ok(me),
                Err(e) => Err(why(e)),
            }
        })
    }
}

//! Opens a chat an agent CLI stored itself as a thread (`history.open`).
//! The log is what the 0.5 import writes for a thread whose chat only the
//! CLI has: the conversation, then the chat's id, so the thread's first
//! message goes on with it. The CLI's own file is only read.

use std::path::PathBuf;
use std::sync::Arc;

use h7_kernel::Address;
use h7_services_api::rt::BoxFuture;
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

/// Makes the threads, from the chats in `claude_dir`.
pub struct StoredChats {
    store: Arc<Store>,
    claude_dir: PathBuf,
    /// Told of a new thread's log, so it is in the state tree at once: no
    /// actor runs for the thread until its first message.
    wrote: AppendHook,
}

impl StoredChats {
    pub fn new(store: Arc<Store>, claude_dir: PathBuf, wrote: AppendHook) -> StoredChats {
        StoredChats {
            store,
            claude_dir,
            wrote,
        }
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
            let id = format!("{ID_PREFIX}{}-{}", chat.backend, chat.id);
            let me = node.child("thread", &id).map_err(why)?;
            if self.store.logs().head(&me).await.map_err(why)?.0 != 0 {
                return Ok(me);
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

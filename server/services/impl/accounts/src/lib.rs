//! The accounts service: the logins in `accounts.toml` as clients see them,
//! the default for new threads, and what the user agreed may move from one
//! account to another. It never chooses an account and never adds, renames,
//! removes or signs in to one; `h7 account` does that on this computer.
//!
//! - A login's folder is never returned, and an error names a path only to
//!   a caller that may use accounts.
//! - `list` starts no program. `check` asks each provider's program through
//!   [`AskLogin`], once a minute per login at most, for all callers.
//! - [`Accounts::watch`] tells clients of every change of the file, whoever
//!   made it: an agent with a shell can edit it.

mod states;
mod watch;

use std::sync::Arc;

use h7_accounts::{Accounts as Book, AccountsError, AccountsFile, is_main};
use h7_services_api::accounts::{self, AccountsService};
use h7_services_api::errors::AccountsError as Refusal;
use h7_services_api::pb::accounts as a;
use h7_services_api::rt::{self, ServiceError};
use h7_services_host::{CallCtx, Hosted};
use tokio::time::Instant;

pub use states::{
    ASK_LIMIT, AT_ONCE, Answer, AskLogin, Billing, CHECK_LIMIT, FRESH, LOOK_LIMIT, State,
};
pub use watch::{Change, EVERY, Seen};

use states::{Known, States};

/// The schema key.
pub const KEY: &str = "accounts";
/// Which accounts there are.
pub const READ: &str = "accounts:read";
/// Choosing one, for a thread or for new threads. Never part of `*`.
pub const USE: &str = "accounts:use";

/// The `accounts` service over one home's `accounts.toml`.
pub struct Accounts {
    file: AccountsFile,
    /// The backends that can have several logins, in the order shown.
    backends: Vec<String>,
    states: States,
    pub(crate) poke: Arc<tokio::sync::Notify>,
}

impl Accounts {
    pub fn new(file: AccountsFile, backends: Vec<String>, ask: Arc<dyn AskLogin>) -> Accounts {
        Accounts {
            file,
            backends,
            states: States::new(ask),
            poke: Arc::default(),
        }
    }

    async fn read(&self, ctx: &CallCtx) -> Result<Book, Refusal> {
        let file = self.file.clone();
        blocking(move || file.read())
            .await?
            .map_err(|e| refusal(ctx, &e))
    }

    async fn change(
        &self,
        ctx: &CallCtx,
        f: impl FnOnce(&mut Book) -> Result<(), AccountsError> + Send + 'static,
    ) -> Result<(), Refusal> {
        let file = self.file.clone();
        blocking(move || file.update(f))
            .await?
            .map_err(|e| refusal(ctx, &e))?;
        self.poke.notify_one();
        Ok(())
    }

    /// Every login of `book` that `backend` asks for, main ones first.
    async fn infos(&self, book: Book, backend: Option<&str>, ask: bool) -> Vec<a::AccountInfo> {
        let book = Arc::new(book);
        let mut backends: Vec<&str> = self.backends.iter().map(String::as_str).collect();
        for account in book.all() {
            // An account of a backend this build does not have.
            if !backends.contains(&account.backend()) {
                backends.push(account.backend());
            }
        }
        let mut infos = Vec::new();
        for b in backends
            .into_iter()
            .filter(|b| backend.is_none_or(|x| x == *b))
        {
            let default = book.default_for(b);
            infos.push(info(b, b, book.name_of(b).unwrap_or(b), default, false));
            for account in book.all().iter().filter(|x| x.backend() == b) {
                let id = account.id.as_str();
                infos.push(info(id, b, &account.name, default, account.removed));
            }
        }
        let until = ask.then(|| Instant::now() + CHECK_LIMIT);
        let known = infos.iter().map(|i| {
            let can_ask = self.backends.contains(&i.backend);
            let until = until.filter(|_| can_ask);
            self.states.of(book.clone(), &i.id, until)
        });
        let known: Vec<Known> = futures::future::join_all(known).await;
        let mut changed = false;
        for (info, known) in infos.iter_mut().zip(known) {
            info.state = known.answer.state.word().to_owned();
            info.billing = known.answer.billing.word().to_owned();
            changed |= known.changed;
        }
        if changed {
            self.states.mark();
            self.poke.notify_one();
        }
        infos
    }
}

fn info(id: &str, backend: &str, name: &str, default: &str, removed: bool) -> a::AccountInfo {
    a::AccountInfo {
        id: id.to_owned(),
        backend: backend.to_owned(),
        name: name.to_owned(),
        is_default: id == default,
        removed,
        ..a::AccountInfo::default()
    }
}

/// The file's own error. Only a caller that may use accounts sees a path.
fn refusal(ctx: &CallCtx, e: &AccountsError) -> Refusal {
    let message = if ctx.allows(USE) {
        e.to_string()
    } else {
        e.without_paths()
    };
    Refusal::Other(ServiceError::new(e.code(), message, e.next_step()))
}

/// Runs `f` where it may block.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(f).await.map_err(|_| {
        Refusal::Other(ServiceError::new(
            h7_errors::codes::ACCOUNT_LIST_UNREADABLE.as_str(),
            "reading the accounts failed",
            "try again",
        ))
    })
}

impl AccountsService<CallCtx> for Accounts {
    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::ListRequest,
    ) -> rt::BoxFuture<'a, Result<a::ListReply, Refusal>> {
        Box::pin(async move {
            let book = self.read(ctx).await?;
            let accounts = self.infos(book, req.backend.as_deref(), false).await;
            Ok(a::ListReply { accounts })
        })
    }

    fn check<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::CheckRequest,
    ) -> rt::BoxFuture<'a, Result<a::CheckReply, Refusal>> {
        Box::pin(async move {
            let book = self.read(ctx).await?;
            let accounts = self.infos(book, req.backend.as_deref(), true).await;
            Ok(a::CheckReply { accounts })
        })
    }

    fn set_default<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::SetDefaultRequest,
    ) -> rt::BoxFuture<'a, Result<a::SetDefaultReply, Refusal>> {
        Box::pin(async move {
            let known = self.backends.contains(&req.account) || req.account.contains('.');
            if !known {
                return Err(refusal(ctx, &AccountsError::UnknownId(req.account)));
            }
            self.change(ctx, move |b| {
                if !is_main(&req.account) {
                    // Every new thread would be refused.
                    b.usable(&req.account)?;
                }
                b.set_default(&req.account)
            })
            .await?;
            Ok(a::SetDefaultReply {})
        })
    }

    fn agree<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::AgreeRequest,
    ) -> rt::BoxFuture<'a, Result<a::AgreeReply, Refusal>> {
        Box::pin(async move {
            let a::AgreeRequest { from, to, on } = req;
            self.change(ctx, move |b| {
                if on {
                    b.agree(&from, &to)
                } else {
                    b.disagree(&from, &to);
                    Ok(())
                }
            })
            .await?;
            Ok(a::AgreeReply {})
        })
    }
}

impl Hosted for Accounts {
    fn key(&self) -> &'static str {
        KEY
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, ServiceError> {
        accounts::dispatch(self, ctx, method, args)
    }
}

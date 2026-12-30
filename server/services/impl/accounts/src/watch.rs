//! Changes of the accounts, whoever makes them.

use std::sync::Arc;
use std::time::Duration;

use h7_accounts::{Accounts as Book, backend_of};
use tokio::time::Instant;

use crate::Accounts;
use crate::states::ASK_LIMIT;

/// How often the file is looked at.
pub const EVERY: Duration = Duration::from_secs(2);

/// What the user is told of. No text names an account: notices reach the
/// log and paired devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    Accounts,
    Default,
    Agreements,
    Payers,
}

impl Change {
    pub fn text(self) -> &'static str {
        match self {
            Change::Accounts => "An account was added, removed or changed.",
            Change::Default => "The account that new threads start on was changed.",
            Change::Payers => "A key in a settings file was accepted for one of your accounts.",
            Change::Agreements => "Which accounts a conversation may move between was changed.",
        }
    }
}

/// One look at the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// The list as it was last readable.
    book: Option<Book>,
    readable: bool,
}

impl Seen {
    /// What changed since `old`, for the user. Signing in again is their
    /// own doing and is not among it.
    fn since(&self, old: &Seen) -> Vec<Change> {
        let (Some(new), Some(old)) = (&self.book, &old.book) else {
            return Vec::new();
        };
        let accounts = |b: &Book| -> Vec<_> {
            b.all()
                .iter()
                .map(|a| {
                    (
                        a.id.to_string(),
                        a.name.clone(),
                        a.folder.clone(),
                        a.removed,
                    )
                })
                .collect()
        };
        let defaults = |b: &Book| -> Vec<_> {
            let mut backends: Vec<_> = new.all().iter().map(|a| a.backend()).collect();
            backends.dedup();
            backends
                .into_iter()
                .map(|x| b.default_for(x).to_owned())
                .collect()
        };
        [
            (Change::Accounts, accounts(new) != accounts(old)),
            (Change::Default, defaults(new) != defaults(old)),
            (Change::Agreements, new.agreed() != old.agreed()),
            (
                Change::Payers,
                new.paid_by().iter().any(|p| !old.paid_by().contains(p)),
            ),
        ]
        .into_iter()
        .filter_map(|(what, is)| is.then_some(what))
        .collect()
    }
}

impl Accounts {
    /// Looks at the file now. Blocks.
    pub fn seen(&self, before: Option<&Seen>) -> Seen {
        match self.file.read() {
            Ok(book) => Seen {
                book: Some(book),
                readable: true,
            },
            Err(_) => Seen {
                book: before.and_then(|b| b.book.clone()),
                readable: false,
            },
        }
    }

    /// Looks at the file every [`EVERY`] and after every call that wrote it.
    /// `changed` runs for whatever clients should read again, with what to
    /// tell the user, which may be nothing. `first` is what the server
    /// started with. Never ends.
    pub async fn watch(self: Arc<Self>, first: Seen, changed: impl Fn(&[Change])) {
        let mut last = first;
        loop {
            tokio::select! {
                () = self.poke.notified() => {}
                () = tokio::time::sleep(EVERY) => {}
            }
            let (me, before) = (self.clone(), last.clone());
            let look = tokio::task::spawn_blocking(move || me.seen(Some(&before)));
            let Ok(now) = look.await else { continue };
            let told = now.since(&last);
            if self.states.take_mark() || now != last {
                changed(&told);
            }
            last = now;
            self.answer_command().await;
        }
    }

    /// Answers an `h7 account login` that asks whether this server can read
    /// the login too.
    async fn answer_command(&self) {
        let file = self.file.clone();
        let look = move || Some((file.asked()?, file.read().ok()?));
        let Ok(Some((id, book))) = tokio::task::spawn_blocking(look).await else {
            return;
        };
        if !self
            .backends
            .iter()
            .any(|b| Some(b.as_str()) == backend_of(&id))
        {
            return;
        }
        let until = Instant::now() + ASK_LIMIT;
        let known = self.states.of(Arc::new(book), &id, Some(until)).await;
        if known.changed {
            self.states.mark();
        }
        let file = self.file.clone();
        let word = known.answer.state.word();
        // Nobody reads it if it fails: the command stops waiting.
        let _ = tokio::task::spawn_blocking(move || file.answer(&id, word)).await;
    }
}

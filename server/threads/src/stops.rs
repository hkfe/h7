//! What the stops of this server's backend processes left open: a process
//! that is not known to be gone, and the end of a conversation that could
//! not be saved. Kept beside the thread actors, which are rebuilt after a
//! fault: a thread never starts a second process beside one that runs, and
//! never moves with a part of its conversation missing unsaid.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_backend_runtime::Life;
use h7_kernel::Address;

/// Why the last stop of a thread is not settled.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LeftOpen {
    #[error("the old {backend} process has not ended yet; try again, or restart H7")]
    NotEnded { backend: String },
    #[error(
        "{backend} was signed in again, and something still runs on the login before; wait for it, or stop it"
    )]
    OldLogin { backend: String },
    #[error("The end of this conversation could not be saved: {why}.")]
    Unsaved { why: String },
}

#[derive(Default)]
struct Left {
    /// The last process of the thread; `None` once it is known to be gone.
    life: Option<Life>,
    /// Why the end of its conversation could not be saved.
    unsaved: Option<String>,
}

impl Left {
    fn over(&self) -> bool {
        self.life.as_ref().is_none_or(Life::over)
    }
}

/// By thread, in memory: a restart of the server ends the processes too.
#[derive(Default)]
pub struct Stops(Mutex<HashMap<Address, Left>>);

impl Stops {
    fn lock(&self) -> MutexGuard<'_, HashMap<Address, Left>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `thread` has a new process.
    pub(crate) fn started(&self, thread: &Address, life: Option<Life>) {
        let mut left = self.lock();
        left.retain(|_, l| !l.over() || l.unsaved.is_some());
        left.entry(thread.clone()).or_default().life = life;
    }

    /// Whether the last process of `thread` is gone, after waiting for it
    /// at most `limit`.
    pub(crate) async fn over(&self, thread: &Address, limit: Duration) -> bool {
        let life = self.lock().get(thread).and_then(|l| l.life.clone());
        match life {
            Some(life) => life.wait_over(limit).await,
            None => true,
        }
    }

    pub(crate) fn set_unsaved(&self, thread: &Address, why: String) {
        self.lock().entry(thread.clone()).or_default().unsaved = Some(why);
    }

    pub(crate) fn unsaved(&self, thread: &Address) -> Option<String> {
        self.lock().get(thread)?.unsaved.clone()
    }

    pub(crate) fn saved(&self, thread: &Address) {
        if let Some(left) = self.lock().get_mut(thread) {
            left.unsaved = None;
        }
    }
}

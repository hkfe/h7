//! Whose text a thread holds, for a fork whose log does not say it: one
//! that was made before there were accounts. Its parent's log has it.

use std::collections::BTreeSet;

use h7_kernel::{Address, genesis_hash};
use h7_store::catchup::CatchUp;
use h7_store::store::Store;

use crate::ThreadError;
use crate::facts::RecordFacts;
use crate::state::ThreadState;

/// What the log of `thread` folds to at its entry `last`; `None` when there
/// is no such log.
pub async fn state_at(
    store: &Store,
    facts: &dyn RecordFacts,
    thread: &Address,
    last: u64,
) -> Result<Option<ThreadState>, ThreadError> {
    let mut state = ThreadState::new(thread);
    let (mut seq, mut hash) = (0, genesis_hash(thread));
    while seq < last {
        let got = store.logs().catch_up(thread, seq, hash, 512).await;
        let got = got.map_err(|e| ThreadError::State {
            addr: thread.clone(),
            source: ThreadError::source_of(e),
        })?;
        let CatchUp::Entries { entries, more } = got else {
            return Ok(None);
        };
        for stored in entries.iter().take_while(|e| e.entry.seq <= last) {
            state.apply(thread, &stored.entry, stored.hash, facts);
        }
        let Some(end) = entries.last() else { break };
        (seq, hash) = (end.entry.seq, end.hash);
        if !more {
            break;
        }
    }
    Ok((seq > 0).then_some(state))
}

/// The logins whose text `state` holds, with those that only the logs of the
/// threads it was forked from name.
pub async fn seen_by(
    store: &Store,
    facts: &dyn RecordFacts,
    state: &ThreadState,
) -> Result<BTreeSet<String>, ThreadError> {
    let mut seen = state.seen.clone();
    let before = |s: &ThreadState| s.created.as_ref().and_then(|c| c.seen_in.clone());
    let mut from = before(state);
    while let Some((thread, last)) = from {
        // A fork is newer than its parent, so this ends.
        let Some(parent) = state_at(store, facts, &thread, last).await? else {
            break;
        };
        seen.insert(parent.backend().to_owned());
        from = before(&parent);
        seen.extend(parent.seen);
    }
    Ok(seen)
}

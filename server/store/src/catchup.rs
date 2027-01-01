//! Catch-up (spec 6): "I have up to #N with hash h" returns only the missing
//! entries, or says the caller's copy forked or is ahead of ours.
//!
//! "I have nothing" is `(0, genesis_hash(thread))`. Paging: call again with
//! the last returned entry's `seq` and `hash`. Each page reads only what it
//! returns: file reads start at the latest sidecar checkpoint at or before
//! #N (falling back to the first frame if the sidecar does not verify), go
//! through a buffer and stop after `max` entries, so a page costs its
//! entries plus at most `checkpoint_every` skipped ones (spec 1.2).
//!
//! A damaged log is an `Err`, never a `Fork`: every hash compared against
//! the caller's comes from memory, from a verified frame, or from a
//! checkpoint confirmed by the frame after it. Each [`StoredEntry`] carries
//! its stored bytes; check the chain with `frame::verify_stored`, never by
//! re-encoding.

use std::path::PathBuf;

use crate::error::StoreError;
use crate::frame::{self, ChainStart};
use crate::kernel::{Address, Hash};
use crate::log::LogStore;

pub use crate::frame::StoredEntry;

/// The answer to "I have up to #N with hash h".
#[derive(Clone, Debug, PartialEq)]
pub enum CatchUp {
    /// Entries after the caller's #N, oldest first, at most `max`; `more` if there are others.
    Entries {
        entries: Vec<StoredEntry>,
        more: bool,
    },
    /// The caller's hash for #`seq` is not ours: its copy forked. `ours` is our hash of #`seq`.
    Fork { seq: u64, ours: Hash },
    /// The caller claims entries we do not have.
    Ahead { head: u64 },
}

/// The durable part of a thread's log, as a view saw it.
struct Durable {
    path: PathBuf,
    idx: PathBuf,
    /// Where frames start (header length).
    first_at: u64,
    /// Byte just past the last durable frame.
    end: u64,
    /// The last durable entry.
    head: ChainStart,
    /// The chain start before #1.
    genesis: ChainStart,
}

/// Reads at most `limit` durable entries after `have_seq`: from the best
/// checkpoint at or before `have_seq`, or from the first frame if there is
/// none or the sidecar record does not verify (the scan fails, is torn, or
/// stops short of the durable head without hitting `limit`).
///
/// A scan that fails past the checkpoint's own frame is real damage, not a
/// bad record: that frame chained onto the record and confirmed it, so the
/// error is returned without reading the log again from the first frame.
/// The second value is true when the sidecar could not be read or a record
/// was rejected (the caller counts it in `idx_errors`).
fn read_after(d: &Durable, have_seq: u64, limit: usize) -> Result<(frame::Scan, bool), StoreError> {
    let scan_from = |from: u64, start: ChainStart| {
        frame::scan_file(&d.path, from, Some(d.end), start, Some(have_seq), limit)
    };
    let (cps, mut idx_error) = match frame::read_checkpoints(&d.idx) {
        Ok(cps) => (cps, false),
        Err(_) => (Vec::new(), true),
    };
    if let Some(cp) = frame::best_checkpoint(&cps, have_seq, d.end)
        && cp.end > d.first_at
    {
        match scan_from(cp.end, cp.start()) {
            Ok(scan)
                if !scan.torn && (scan.limited || (scan.head == d.head && scan.end == d.end)) =>
            {
                return Ok((scan, idx_error));
            }
            Err(e) if confirmed_before(&e, &cp) => return Err(e),
            _ => idx_error = true,
        }
    }
    Ok((scan_from(d.first_at, d.genesis)?, idx_error))
}

/// Whether a scan from `cp` failed after at least one frame verified
/// against it (so the record is right and the log itself is damaged).
fn confirmed_before(e: &StoreError, cp: &frame::Checkpoint) -> bool {
    match e {
        StoreError::HashMismatch { seq } => *seq > cp.seq.saturating_add(1),
        StoreError::Corrupt { offset, .. } => *offset > cp.end,
        _ => false,
    }
}

impl LogStore {
    /// "I have up to #`have_seq` with hash `have_hash`": the entries after
    /// it (at most `max`), or `Fork` / `Ahead`. See the module docs.
    ///
    /// `max` is not clamped here: a page holds up to `max` entries in one
    /// `Vec`, so callers serving remote peers must clamp it to their own page
    /// limit first.
    pub async fn catch_up(
        &self,
        thread: &Address,
        have_seq: u64,
        have_hash: Hash,
        max: usize,
    ) -> Result<CatchUp, StoreError> {
        let genesis = ChainStart::genesis(thread);
        let Some(view) = self.view(thread, have_seq, max).await? else {
            return Ok(if have_seq > 0 {
                CatchUp::Ahead { head: 0 }
            } else if have_hash != genesis.hash {
                CatchUp::Fork {
                    seq: 0,
                    ours: genesis.hash,
                }
            } else {
                CatchUp::Entries {
                    entries: Vec::new(),
                    more: false,
                }
            });
        };
        if have_seq > view.head.seq {
            return Ok(CatchUp::Ahead {
                head: view.head.seq,
            });
        }
        let mut out = Vec::new();
        let mut limited = false;
        let ours = if have_seq == view.durable.seq {
            Some(view.durable.hash)
        } else if have_seq < view.durable.seq {
            let d = Durable {
                path: view.path.clone(),
                idx: view.idx.clone(),
                first_at: view.first,
                end: view.durable_end,
                head: view.durable,
                genesis,
            };
            // At least one entry is read, so the checkpoint used (and
            // #have_seq's hash) is confirmed by a frame.
            let limit = max.max(1);
            let (scan, idx_error) =
                tokio::task::spawn_blocking(move || read_after(&d, have_seq, limit))
                    .await
                    .map_err(StoreError::from_task)??;
            if idx_error {
                self.note_idx_error();
            }
            if !scan.limited && (scan.head != view.durable || scan.end != view.durable_end) {
                return Err(StoreError::Corrupt {
                    path: view.path,
                    offset: scan.end,
                });
            }
            limited = scan.limited;
            out.extend(scan.entries);
            scan.mark
        } else {
            view.mark
        };
        let Some(ours) = ours else {
            return Err(StoreError::Corrupt {
                path: view.path,
                offset: view.durable_end,
            });
        };
        if ours != have_hash {
            return Ok(CatchUp::Fork {
                seq: have_seq,
                ours,
            });
        }
        if !limited {
            out.extend(view.tail);
        }
        let more = limited || out.len() > max;
        out.truncate(max);
        Ok(CatchUp::Entries { entries: out, more })
    }
}

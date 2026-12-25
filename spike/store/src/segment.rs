//! On-disk format: one append-only file per thread, a run of frames
//! `[u32 LE len][len bytes: encoded pb::LogEntry][32 bytes: blake3 of those bytes]`.
//!
//! The trailer is the entry's own hash (equal to the next entry's
//! `prev_hash` and to `spike_core::entry_hash`). It makes a flipped byte
//! in the last entry detectable too, which `prev_hash` alone cannot.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

use prost::Message;
use spike_core::{Hash, pb};

use crate::StoreError;

/// Largest entry accepted; a flipped length cannot cause a huge allocation.
pub(crate) const MAX_ENTRY: usize = 16 << 20;
const LEN: usize = 4;
const TRAILER: usize = 32;

/// Encodes `entry` as one frame; returns the frame and the entry's hash.
pub(crate) fn encode_frame(entry: &pb::LogEntry) -> (Vec<u8>, Hash) {
    let body = entry.encode_to_vec();
    let hash: Hash = blake3::hash(&body).into();
    let mut frame = Vec::with_capacity(LEN + body.len() + TRAILER);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    frame.extend_from_slice(&hash);
    (frame, hash)
}

/// What a verified scan of a log file found.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub head_seq: u64,
    pub head_hash: Hash,
    /// Length of the verified prefix (everything but a torn tail).
    pub bytes: u64,
    /// A short final frame was found (crash between write and fsync).
    pub torn: bool,
    /// Every entry with its hash, when asked for.
    pub entries: Vec<(pb::LogEntry, Hash)>,
}

/// Reads and verifies the file at `path`, at most its first `limit` bytes.
/// A missing file is an empty log.
pub(crate) fn scan_file(
    path: &Path,
    limit: Option<u64>,
    collect: bool,
) -> Result<Scan, anyhow::Error> {
    let mut data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    if let Some(limit) = limit {
        let limit = limit as usize;
        if data.len() < limit {
            // Someone cut the file below what we know is durable.
            return Err(StoreError::Corrupt {
                path: path.to_path_buf(),
                offset: data.len() as u64,
            }
            .into());
        }
        data.truncate(limit);
    }
    Ok(scan_bytes(path, &data, collect)?)
}

/// Verifies every frame: trailer == blake3(body), seqs run 1, 2, 3...,
/// each `prev_hash` is the previous trailer (zero for #1).
pub(crate) fn scan_bytes(path: &Path, data: &[u8], collect: bool) -> Result<Scan, StoreError> {
    let corrupt = |offset: usize| StoreError::Corrupt {
        path: path.to_path_buf(),
        offset: offset as u64,
    };
    let mut scan = Scan::default();
    let mut off = 0usize;
    while off < data.len() {
        let rest = &data[off..];
        let Some((len, rest)) = rest.split_first_chunk::<LEN>() else {
            scan.torn = true;
            break;
        };
        let len = u32::from_le_bytes(*len) as usize;
        if len > MAX_ENTRY {
            return Err(corrupt(off));
        }
        if rest.len() < len + TRAILER {
            scan.torn = true;
            break;
        }
        let (body, rest) = rest.split_at(len);
        let trailer: Hash = rest[..TRAILER].try_into().expect("32 bytes");
        let seq = scan.head_seq + 1;
        if <Hash>::from(blake3::hash(body)) != trailer {
            return Err(StoreError::HashMismatch { seq });
        }
        let entry = pb::LogEntry::decode(body).map_err(|_| corrupt(off))?;
        if entry.seq != seq {
            return Err(corrupt(off));
        }
        if entry.prev_hash.as_slice() != scan.head_hash.as_slice() {
            return Err(StoreError::HashMismatch { seq });
        }
        scan.head_seq = seq;
        scan.head_hash = trailer;
        if collect {
            scan.entries.push((entry, trailer));
        }
        off += LEN + len + TRAILER;
    }
    scan.bytes = off as u64;
    Ok(scan)
}

/// Writes `frames` at byte `start` of the file (cutting a torn tail past
/// `start`), then `sync_data`. Returns the number of fsyncs done: 1, or 2
/// when the file is new and the directory was synced too (unix).
pub(crate) fn write_frames(path: &Path, start: u64, frames: &[u8]) -> io::Result<u64> {
    let existed = path.exists();
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let len = f.metadata()?.len();
    if len < start {
        return Err(io::Error::other(format!(
            "{} is {len} bytes, expected at least {start}",
            path.display()
        )));
    }
    if len > start {
        f.set_len(start)?;
    }
    f.seek(SeekFrom::Start(start))?;
    f.write_all(frames)?;
    f.sync_data()?;
    let mut syncs = 1;
    if !existed
        && cfg!(unix)
        && let Some(dir) = path.parent()
    {
        File::open(dir)?.sync_all()?;
        syncs += 1;
    }
    Ok(syncs)
}

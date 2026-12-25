//! On-disk format: one append-only file per thread, a run of frames
//! `[u32 LE len][u32 check][len bytes: encoded pb::LogEntry][32 bytes: blake3 of those bytes]`.
//!
//! `check` is the first 4 bytes of blake3 of the 4 `len` bytes, so a
//! flipped length reads as corrupt instead of as a torn tail (which would
//! silently drop every later frame). Only a header shorter than 8 bytes, a
//! valid header with a short body, or an all-zero tail (a crash that grew
//! the file but never wrote it) is a torn tail.
//!
//! The trailer is the entry's own hash (equal to the next entry's
//! `prev_hash` and to `spike_core::entry_hash`). It makes a flipped byte
//! in the last entry detectable too, which `prev_hash` alone cannot.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use prost::Message;
use spike_core::{Hash, pb};

use crate::StoreError;

/// Largest entry accepted; a flipped length cannot cause a huge allocation.
pub(crate) const MAX_ENTRY: usize = 16 << 20;
const LEN: usize = 4;
const HEADER: usize = 8;
const TRAILER: usize = 32;

/// The header check for a length: first 4 bytes of blake3 of its LE bytes.
fn len_check(len: [u8; LEN]) -> [u8; 4] {
    let h = blake3::hash(&len);
    let mut out = [0; 4];
    out.copy_from_slice(&h.as_bytes()[..4]);
    out
}

/// Encodes `entry` as one frame; returns the frame and the entry's hash.
pub(crate) fn encode_frame(entry: &pb::LogEntry) -> (Vec<u8>, Hash) {
    let body = entry.encode_to_vec();
    let hash: Hash = blake3::hash(&body).into();
    let mut frame = Vec::with_capacity(HEADER + body.len() + TRAILER);
    let len = (body.len() as u32).to_le_bytes();
    frame.extend_from_slice(&len);
    frame.extend_from_slice(&len_check(len));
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
    /// Entries with seq > `after`, with their hashes, when asked for.
    pub entries: Vec<(pb::LogEntry, Hash)>,
    /// Hash of entry #`after` (zero for 0), when asked for and present.
    pub mark: Option<Hash>,
}

/// Reads and verifies the file at `path`, at most its first `limit` bytes.
/// A missing file is an empty log. `collect_after`: keep the entries after
/// that seq (and the hash of that seq in `mark`); `None` keeps nothing.
pub(crate) fn scan_file(
    path: &Path,
    limit: Option<u64>,
    collect_after: Option<u64>,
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
    Ok(scan_bytes(path, &data, collect_after)?)
}

/// Verifies every frame: trailer == blake3(body), seqs run 1, 2, 3...,
/// each `prev_hash` is the previous trailer (zero for #1).
pub(crate) fn scan_bytes(
    path: &Path,
    data: &[u8],
    collect_after: Option<u64>,
) -> Result<Scan, StoreError> {
    let corrupt = |offset: usize| StoreError::Corrupt {
        path: path.to_path_buf(),
        offset: offset as u64,
    };
    let mut scan = Scan {
        mark: (collect_after == Some(0)).then_some([0; 32]),
        ..Scan::default()
    };
    let mut off = 0usize;
    while off < data.len() {
        let rest = &data[off..];
        let Some((header, rest)) = rest.split_first_chunk::<HEADER>() else {
            scan.torn = true;
            break;
        };
        let (len, check) = header.split_at(LEN);
        let len: [u8; LEN] = len.try_into().expect("4 bytes");
        if check != len_check(len) {
            if data[off..].iter().all(|&b| b == 0) {
                scan.torn = true;
                break;
            }
            return Err(corrupt(off));
        }
        let len = u32::from_le_bytes(len) as usize;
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
        if let Some(after) = collect_after {
            if seq == after {
                scan.mark = Some(trailer);
            } else if seq > after {
                scan.entries.push((entry, trailer));
            }
        }
        off += HEADER + len + TRAILER;
    }
    scan.bytes = off as u64;
    Ok(scan)
}

/// Writes `frames` at byte `start` of the file, then `sync_data`. Bytes
/// past `start` (a torn tail) are first copied to `<file>.torn-<start>`, so
/// cutting them never destroys data for good. Returns the number of fsyncs
/// done: 1, plus 1 when the directory was synced for a new file (unix),
/// plus 1 when a torn tail was kept.
pub(crate) fn write_frames(path: &Path, start: u64, frames: &[u8]) -> io::Result<u64> {
    let existed = path.exists();
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let len = f.metadata()?.len();
    let mut syncs = 0;
    if len < start {
        return Err(io::Error::other(format!(
            "{} is {len} bytes, expected at least {start}",
            path.display()
        )));
    }
    if len > start {
        let mut cut = Vec::with_capacity((len - start) as usize);
        let mut r = File::open(path)?;
        r.seek(SeekFrom::Start(start))?;
        r.read_to_end(&mut cut)?;
        let mut keep = path.as_os_str().to_owned();
        keep.push(format!(".torn-{start}"));
        let mut k = File::create(&keep)?;
        k.write_all(&cut)?;
        k.sync_data()?;
        syncs += 1;
        f.set_len(start)?;
    }
    f.seek(SeekFrom::Start(start))?;
    f.write_all(frames)?;
    f.sync_data()?;
    syncs += 1;
    if !existed
        && cfg!(unix)
        && let Some(dir) = path.parent()
    {
        File::open(dir)?.sync_all()?;
        syncs += 1;
    }
    Ok(syncs)
}

//! On-disk log format. One append-only file per thread:
//!
//! - a header `[magic "H7LG"][version u16 LE][address len u16 LE][address UTF-8][check 4]`
//!   (`check` = first 4 bytes of blake3 of the bytes before it). It names the
//!   thread, so the thread index can be rebuilt from the logs alone, and
//!   versions the format (version 1, frozen in 0.6.0);
//! - then frames `[u32 LE len][u32 check][len bytes: encoded LogEntry][32 bytes: blake3 of those bytes]`.
//!
//! A frame's `check` is the first 4 bytes of blake3 of the 4 `len` bytes, so a
//! flipped length reads as corrupt instead of as a torn tail. A torn tail is a
//! header shorter than 8 bytes, a valid header with a short body, an all-zero
//! tail (which may start inside a frame header: a sector or page boundary
//! can fall there, so a header that fails its check is torn when it ends in
//! zero and every byte after it is zero), or a frame whose trailer does not
//! match its body with no frame that passes its own checks after it. The
//! last case is a crash before fsync that
//! flushed a frame's header page but not its body page; the scan cannot tell
//! it from a flipped byte in the very last frame, so both read as torn, and
//! `write_frames` moves those bytes aside instead of dropping them. A bad
//! trailer with a good frame after it is a `HashMismatch`. The trailer is the
//! entry's hash (the next entry's `prev_hash`).
//!
//! Hash rule: an entry's hash is blake3 of its stored bytes (the frame body).
//! Stored chains are checked against those bytes (`verify_stored`), never
//! against a re-encoding, so entries with fields this version does not know
//! still verify.
//!
//! Checkpoint sidecar (`<id>.idx`): an 8-byte header `[magic "H7IX"][version u32 LE]`,
//! then 48-byte records `[seq u64 LE][end u64 LE][hash 32]` meaning "entry
//! #seq ends at byte `end` and hashes to `hash`". It is a cache: never synced,
//! verified on use (a scan from `end` must chain to `hash`), and dropped when
//! it does not match the log.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::{FsError, StoreError};
use crate::kernel::{Address, Bytes, Hash, LogEntry, entry_hash, genesis_hash, hash_entry};

/// Largest encoded entry; a flipped length cannot cause a huge allocation.
pub const MAX_ENTRY: usize = 16 << 20;
const LEN: usize = 4;
const HEADER: usize = 8;
const TRAILER: usize = 32;
/// Bytes a frame adds to the encoded entry.
pub const FRAME_OVERHEAD: usize = HEADER + TRAILER;
/// Size of one checkpoint record.
pub const CHECKPOINT_LEN: usize = 48;
pub const LOG_MAGIC: [u8; 4] = *b"H7LG";
pub const LOG_VERSION: u16 = 1;
pub const IDX_MAGIC: [u8; 4] = *b"H7IX";
pub const IDX_VERSION: u32 = 1;
pub const IDX_HEADER_LEN: usize = 8;
/// Read buffer for file scans.
const CHUNK: usize = 256 << 10;
/// Log header bytes besides the address: magic, version, length, check.
const LOG_HEADER_FIXED: usize = 4 + 2 + 2 + 4;
/// Buffer for checking that a tail is all zero.
const ZERO_CHUNK: usize = 64 << 10;

fn check4(bytes: &[u8]) -> [u8; 4] {
    let h = blake3::hash(bytes);
    let mut out = [0; 4];
    out.copy_from_slice(&h.as_bytes()[..4]);
    out
}

/// What a log file's header says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogHeader {
    pub version: u16,
    /// The thread's address, as text.
    pub address: String,
    /// Header length: the first frame starts here.
    pub len: u64,
}

/// The header that starts the log of `address`.
pub fn encode_header(address: &str) -> Result<Vec<u8>, StoreError> {
    let len = u16::try_from(address.len()).map_err(|_| StoreError::TooLarge {
        size: address.len(),
        max: usize::from(u16::MAX),
    })?;
    let mut b = Vec::with_capacity(LOG_HEADER_FIXED + address.len());
    b.extend_from_slice(&LOG_MAGIC);
    b.extend_from_slice(&LOG_VERSION.to_le_bytes());
    b.extend_from_slice(&len.to_le_bytes());
    b.extend_from_slice(address.as_bytes());
    let check = check4(&b);
    b.extend_from_slice(&check);
    Ok(b)
}

/// Where the first frame of `address`'s log starts.
pub fn header_len(address: &str) -> u64 {
    (LOG_HEADER_FIXED + address.len()) as u64
}

/// Reads a log's header. `None` when the file is missing or holds only a torn
/// first write (shorter than its header, or zero-filled); `Corrupt` at offset
/// 0 for a wrong magic, an unknown version or a failed check.
pub fn read_header(path: &Path) -> Result<Option<LogHeader>, StoreError> {
    let corrupt = || StoreError::Corrupt {
        path: path.to_path_buf(),
        offset: 0,
    };
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut head = Vec::with_capacity(8);
    Read::by_ref(&mut f).take(8).read_to_end(&mut head)?;
    if head.len() < 8 || head.iter().all(|&b| b == 0) {
        return Ok(None);
    }
    if head[..4] != LOG_MAGIC || head[4..6] != LOG_VERSION.to_le_bytes() {
        return Err(corrupt());
    }
    let addr_len = usize::from(u16::from_le_bytes([head[6], head[7]]));
    let mut rest = Vec::with_capacity(addr_len + 4);
    f.take((addr_len + 4) as u64).read_to_end(&mut rest)?;
    if rest.len() < addr_len + 4 {
        return Ok(None);
    }
    head.extend_from_slice(&rest[..addr_len]);
    if check4(&head) != rest[addr_len..] {
        return Err(corrupt());
    }
    let address = String::from_utf8(rest[..addr_len].to_vec()).map_err(|_| corrupt())?;
    Ok(Some(LogHeader {
        version: LOG_VERSION,
        address,
        len: (LOG_HEADER_FIXED + addr_len) as u64,
    }))
}

/// One entry as stored: decoded, its hash, and the bytes the hash is over.
/// [`verify_stored`] checks that all three agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEntry {
    /// `LogEntry::decode(&raw)`.
    pub entry: LogEntry,
    /// blake3 of `raw`.
    pub hash: Hash,
    /// The stored encoding (the frame body).
    pub raw: Bytes,
}

/// A point in a chain: entry #`seq` hashes to `hash` (#0 is the genesis hash).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainStart {
    pub seq: u64,
    pub hash: Hash,
}

impl ChainStart {
    /// Before a thread's first entry: seq 0, `genesis_hash(thread)`.
    pub fn genesis(thread: &Address) -> ChainStart {
        ChainStart {
            seq: 0,
            hash: genesis_hash(thread),
        }
    }
}

/// Checks that `entries`, built by this version, continue the chain at
/// `start`; returns the new head. It hashes a re-encoding, so use
/// [`verify_stored`] for entries read back from a log.
pub fn verify_chain(start: ChainStart, entries: &[LogEntry]) -> Result<ChainStart, StoreError> {
    let mut at = start;
    for e in entries {
        let next = next_seq(at)?;
        if e.seq != next || e.prev_hash != at.hash {
            return Err(StoreError::BadChain { seq: next });
        }
        at = ChainStart {
            seq: e.seq,
            hash: hash_entry(e),
        };
    }
    Ok(at)
}

/// The seq after `at`; `BadChain` when `at` is already `u64::MAX` (a start
/// from an untrusted source, such as a garbage checkpoint).
fn next_seq(at: ChainStart) -> Result<u64, StoreError> {
    at.seq
        .checked_add(1)
        .ok_or(StoreError::BadChain { seq: at.seq })
}

/// Checks that stored entries continue the chain at `start`, hashing their
/// raw bytes; returns the new head. Each `entry` must be what its `raw`
/// decodes to, so the decoded entry callers read is the one the chain vouches
/// for.
pub fn verify_stored(start: ChainStart, entries: &[StoredEntry]) -> Result<ChainStart, StoreError> {
    let mut at = start;
    for s in entries {
        let next = next_seq(at)?;
        if s.entry.seq != next
            || s.entry.prev_hash != at.hash
            || entry_hash(&s.raw) != s.hash
            || LogEntry::decode(&s.raw).ok().as_ref() != Some(&s.entry)
        {
            return Err(StoreError::BadChain { seq: next });
        }
        at = ChainStart {
            seq: s.entry.seq,
            hash: s.hash,
        };
    }
    Ok(at)
}

fn len_check(len: [u8; LEN]) -> [u8; 4] {
    check4(&len)
}

/// Frames already-encoded entry bytes; returns the frame and their hash.
pub fn frame_raw(raw: &[u8]) -> Result<(Vec<u8>, Hash), StoreError> {
    if raw.len() > MAX_ENTRY {
        return Err(StoreError::TooLarge {
            size: raw.len(),
            max: MAX_ENTRY,
        });
    }
    let hash = entry_hash(raw);
    let mut frame = Vec::with_capacity(FRAME_OVERHEAD + raw.len());
    let len = (raw.len() as u32).to_le_bytes();
    frame.extend_from_slice(&len);
    frame.extend_from_slice(&len_check(len));
    frame.extend_from_slice(raw);
    frame.extend_from_slice(hash.as_bytes());
    Ok((frame, hash))
}

/// Encodes `entry` as one frame; returns the frame and the entry's hash.
pub fn encode_frame(entry: &LogEntry) -> Result<(Vec<u8>, Hash), StoreError> {
    frame_raw(&entry.encode_to_vec())
}

/// The encoded entry inside a frame (no copy). `frame` should come from
/// [`frame_raw`] or [`encode_frame`]; anything shorter than `FRAME_OVERHEAD`
/// is not a frame and gives empty bytes (never a panic).
pub fn body_of(frame: &Bytes) -> Bytes {
    if frame.len() < FRAME_OVERHEAD {
        return Bytes::new();
    }
    frame.slice(HEADER..frame.len() - TRAILER)
}

/// What a verified scan found.
#[derive(Debug, Default)]
pub struct Scan {
    /// The last verified entry (or the start, if none).
    pub head: ChainStart,
    /// Absolute offset just past the last verified frame.
    pub end: u64,
    /// A short, zero-filled or half-flushed final frame was found (crash
    /// before fsync); see the module docs for the exact rule.
    pub torn: bool,
    /// Entries with seq > `collect_after`.
    pub entries: Vec<StoredEntry>,
    /// Hash of entry #`collect_after`, when it was in range (or is the start).
    pub mark: Option<Hash>,
    /// The scan stopped at `limit` collected entries with bytes left to read.
    pub limited: bool,
}

/// Verifies `data`, the bytes of `path` from absolute offset `base`, which
/// must continue the chain at `start`: trailer == blake3(body), seqs run on
/// from `start.seq`, each `prev_hash` is the previous hash.
pub fn scan_bytes(
    path: &Path,
    data: &[u8],
    base: u64,
    start: ChainStart,
    collect_after: Option<u64>,
) -> Result<Scan, StoreError> {
    let mut r = data;
    scan_reader(
        path,
        &mut r,
        data.len() as u64,
        base,
        start,
        collect_after,
        usize::MAX,
    )
}

/// [`scan_bytes`] over `path` from byte `from` to `to` (end of file when
/// `None`), read through a buffer, stopping once `limit` entries are collected.
pub fn scan_file(
    path: &Path,
    from: u64,
    to: Option<u64>,
    start: ChainStart,
    collect_after: Option<u64>,
    limit: usize,
) -> Result<Scan, StoreError> {
    let corrupt = |offset| StoreError::Corrupt {
        path: path.to_path_buf(),
        offset,
    };
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return if from == 0 && to.is_none_or(|t| t == 0) {
                scan_bytes(path, &[], 0, start, collect_after)
            } else {
                Err(corrupt(0))
            };
        }
        Err(e) => return Err(e.into()),
    };
    let len = f.metadata()?.len();
    let to = match to {
        Some(t) if t > len => return Err(corrupt(len)),
        Some(t) => t,
        None => len,
    };
    if from > to {
        return Err(corrupt(from));
    }
    f.seek(SeekFrom::Start(from))?;
    let mut r = BufReader::with_capacity(CHUNK, f);
    scan_reader(path, &mut r, to - from, from, start, collect_after, limit)
}

fn scan_reader<R: Read>(
    path: &Path,
    r: &mut R,
    avail: u64,
    base: u64,
    start: ChainStart,
    collect_after: Option<u64>,
    limit: usize,
) -> Result<Scan, StoreError> {
    let corrupt = |off: u64| StoreError::Corrupt {
        path: path.to_path_buf(),
        offset: base + off,
    };
    let mut scan = Scan {
        head: start,
        end: base,
        mark: (collect_after == Some(start.seq)).then_some(start.hash),
        ..Scan::default()
    };
    let mut off = 0u64;
    while off < avail {
        let seq = scan.head.seq.checked_add(1).ok_or_else(|| corrupt(off))?;
        if collect_after.is_some_and(|after| seq > after) && scan.entries.len() >= limit {
            scan.limited = true;
            break;
        }
        let left = avail - off;
        if left < HEADER as u64 {
            scan.torn = true;
            break;
        }
        let mut header = [0u8; HEADER];
        r.read_exact(&mut header)?;
        let mut len = [0u8; LEN];
        len.copy_from_slice(&header[..LEN]);
        if header[LEN..] != len_check(len) {
            // Zeros from inside this header to the end of the file: the
            // write stopped at a sector or page boundary inside the header.
            if header[HEADER - 1] == 0 && rest_is_zero(r, left - HEADER as u64)? {
                scan.torn = true;
                break;
            }
            return Err(corrupt(off));
        }
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_ENTRY {
            return Err(corrupt(off));
        }
        if left < (HEADER + len + TRAILER) as u64 {
            scan.torn = true;
            break;
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)?;
        let mut trailer = [0u8; TRAILER];
        r.read_exact(&mut trailer)?;
        let trailer = Hash(trailer);
        if entry_hash(&body) != trailer {
            // Half flushed before a crash, unless a good frame follows.
            let after = left - (HEADER + len + TRAILER) as u64;
            if !good_frame_follows(r, after)? {
                scan.torn = true;
                break;
            }
            return Err(StoreError::HashMismatch { seq });
        }
        let entry = LogEntry::decode(&body).map_err(|_| corrupt(off))?;
        if entry.seq != seq {
            return Err(corrupt(off));
        }
        if entry.prev_hash != scan.head.hash {
            return Err(StoreError::HashMismatch { seq });
        }
        scan.head = ChainStart { seq, hash: trailer };
        if let Some(after) = collect_after {
            if seq == after {
                scan.mark = Some(trailer);
            } else if seq > after {
                scan.entries.push(StoredEntry {
                    entry,
                    hash: trailer,
                    raw: Bytes::from(body),
                });
            }
        }
        off += (HEADER + len + TRAILER) as u64;
        scan.end = base + off;
    }
    Ok(scan)
}

/// Whether the next `n` bytes of `r` are all zero. Reads through a fixed
/// buffer and stops at the first non-zero byte, so a bad length check on a
/// large file never loads the rest of it.
fn rest_is_zero<R: Read>(r: &mut R, n: u64) -> io::Result<bool> {
    let mut buf = [0u8; ZERO_CHUNK];
    let mut left = n;
    while left > 0 {
        let want = usize::try_from(left).map_or(ZERO_CHUNK, |l| l.min(ZERO_CHUNK));
        r.read_exact(&mut buf[..want])?;
        if buf[..want].iter().any(|&b| b != 0) {
            return Ok(false);
        }
        left -= want as u64;
    }
    Ok(true)
}

/// Whether a frame that passes its own checks (length check, trailer ==
/// blake3(body)) starts at one of the frame boundaries in the next `n` bytes
/// of `r`. Walks by each frame's length and gives up at the first header that
/// fails its check or the first frame that runs past `n`.
fn good_frame_follows<R: Read>(r: &mut R, mut n: u64) -> io::Result<bool> {
    let mut body = Vec::new();
    while n >= FRAME_OVERHEAD as u64 {
        let mut header = [0u8; HEADER];
        r.read_exact(&mut header)?;
        let mut len = [0u8; LEN];
        len.copy_from_slice(&header[..LEN]);
        if header[LEN..] != len_check(len) {
            return Ok(false);
        }
        let len = u32::from_le_bytes(len) as usize;
        let extent = (HEADER + len + TRAILER) as u64;
        if len > MAX_ENTRY || extent > n {
            return Ok(false);
        }
        body.resize(len, 0);
        r.read_exact(&mut body)?;
        let mut trailer = [0u8; TRAILER];
        r.read_exact(&mut trailer)?;
        if entry_hash(&body) == Hash(trailer) {
            return Ok(true);
        }
        n -= extent;
    }
    Ok(false)
}

/// Bytes `[from, to)` of `path` (`to` = end of file when `None`). A missing
/// file is empty when nothing is asked of it; a file shorter than `to` (cut
/// below what is known durable) is corrupt. It holds the whole range in
/// memory: for short ranges and tests, not for reading a whole log (use
/// [`scan_file`]).
pub fn read_range(path: &Path, from: u64, to: Option<u64>) -> Result<Vec<u8>, StoreError> {
    let corrupt = |offset| StoreError::Corrupt {
        path: path.to_path_buf(),
        offset,
    };
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return if from == 0 && to.is_none_or(|t| t == 0) {
                Ok(Vec::new())
            } else {
                Err(corrupt(0))
            };
        }
        Err(e) => return Err(e.into()),
    };
    let len = f.metadata()?.len();
    let to = match to {
        Some(t) if t > len => return Err(corrupt(len)),
        Some(t) => t,
        None => len,
    };
    if from > to {
        return Err(corrupt(from));
    }
    f.seek(SeekFrom::Start(from))?;
    let mut buf = vec![0; (to - from) as usize];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// A new file for bytes cut at `start`: `<file>.torn-<start>`, or
/// `<file>.torn-<start>-<n>` when that exists. Never overwrites a kept copy.
fn torn_file(path: &Path, start: u64) -> io::Result<(PathBuf, File)> {
    let mut n = 0u32;
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push(if n == 0 {
            format!(".torn-{start}")
        } else {
            format!(".torn-{start}-{n}")
        });
        match OpenOptions::new().write(true).create_new(true).open(&name) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 10_000 => n += 1,
            other => return other.map(|f| (PathBuf::from(name), f)),
        }
    }
}

/// Writes `frames` at byte `start`, then `sync_data`. Bytes past `start` (a
/// torn tail) are first copied to a new `<file>.torn-<start>[-n]` and synced,
/// so cutting them never destroys data; a copy that fails is removed (the
/// log still holds those bytes). Bytes past `start` that are the start of
/// `frames` (what an earlier failed write of the same frames left, say on a
/// full disk) are written over in place, so a retried write leaves no copy
/// per try. The folder is fsynced so the file's name survives a power cut
/// when the file is new, when this is its first write (`start` 0: a writer
/// killed before its first write never synced the folder for it), and when
/// an earlier try of these frames may have made it; the torn-copy path
/// already syncs it. Returns the number of fsyncs done.
pub fn write_frames(path: &Path, start: u64, frames: &[u8]) -> io::Result<u64> {
    let existed = path.exists();
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let len = f.metadata()?.len();
    let mut syncs = 0;
    if len < start {
        return Err(io::Error::other(FsError::ShortFile {
            path: path.to_path_buf(),
            len,
            start,
        }));
    }
    // Whether the folder still needs an fsync for this file's name.
    let mut name_unsynced = !existed || start == 0;
    if len > start && starts_frames(path, start, len, frames)? {
        // An earlier try of these frames may have made the file.
        name_unsynced = true;
    } else if len > start {
        let mut r = File::open(path)?;
        r.seek(SeekFrom::Start(start))?;
        let (name, mut k) = torn_file(path, start)?;
        if let Err(e) = io::copy(&mut r, &mut k).and_then(|_| k.sync_data()) {
            drop(k);
            let _ = std::fs::remove_file(name);
            return Err(e);
        }
        syncs += 1;
        // The kept copy is a new file: make its name durable before the cut.
        syncs += sync_parent(path)?;
        name_unsynced = false;
        f.set_len(start)?;
    }
    f.seek(SeekFrom::Start(start))?;
    f.write_all(frames)?;
    f.sync_data()?;
    syncs += 1;
    if name_unsynced {
        syncs += sync_parent(path)?;
    }
    Ok(syncs)
}

/// Whether bytes `[start, len)` of `path` are the first bytes of `frames`.
fn starts_frames(path: &Path, start: u64, len: u64, frames: &[u8]) -> io::Result<bool> {
    let Some(want) = usize::try_from(len - start)
        .ok()
        .and_then(|n| frames.get(..n))
    else {
        return Ok(false);
    };
    let mut r = File::open(path)?;
    r.seek(SeekFrom::Start(start))?;
    let mut found = vec![0; want.len()];
    r.read_exact(&mut found)?;
    Ok(found == want)
}

/// On unix, fsyncs the folder holding `path` so a newly created file's name
/// survives a power cut; returns the number of fsyncs done (0 elsewhere).
fn sync_parent(path: &Path) -> io::Result<u64> {
    if !cfg!(unix) {
        return Ok(0);
    }
    let Some(dir) = path.parent() else {
        return Ok(0);
    };
    // A bare file name has an empty parent: the current directory.
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    File::open(dir)?.sync_all()?;
    Ok(1)
}

/// "Entry #`seq` ends at byte `end` and hashes to `hash`."
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub seq: u64,
    pub end: u64,
    pub hash: Hash,
}

impl Checkpoint {
    pub fn encode(&self) -> [u8; CHECKPOINT_LEN] {
        let mut b = [0u8; CHECKPOINT_LEN];
        b[..8].copy_from_slice(&self.seq.to_le_bytes());
        b[8..16].copy_from_slice(&self.end.to_le_bytes());
        b[16..].copy_from_slice(self.hash.as_bytes());
        b
    }

    pub fn decode(b: &[u8; CHECKPOINT_LEN]) -> Self {
        let mut seq = [0u8; 8];
        let mut end = [0u8; 8];
        let mut hash = [0u8; 32];
        seq.copy_from_slice(&b[..8]);
        end.copy_from_slice(&b[8..16]);
        hash.copy_from_slice(&b[16..]);
        Self {
            seq: u64::from_le_bytes(seq),
            end: u64::from_le_bytes(end),
            hash: Hash(hash),
        }
    }

    pub fn start(&self) -> ChainStart {
        ChainStart {
            seq: self.seq,
            hash: self.hash,
        }
    }
}

fn idx_header() -> [u8; IDX_HEADER_LEN] {
    let mut h = [0u8; IDX_HEADER_LEN];
    h[..4].copy_from_slice(&IDX_MAGIC);
    h[4..].copy_from_slice(&IDX_VERSION.to_le_bytes());
    h
}

/// The valid prefix of a checkpoint file: whole records with strictly rising
/// seq and end. A missing file, or one without this version's header, has none.
pub fn read_checkpoints(path: &Path) -> io::Result<Vec<Checkpoint>> {
    Ok(checkpoint_prefix(&read_idx(path)?).unwrap_or_default())
}

/// The sidecar's bytes; empty when it is missing.
fn read_idx(path: &Path) -> io::Result<Vec<u8>> {
    match std::fs::read(path) {
        Ok(d) => Ok(d),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The valid records of sidecar bytes; `None` without this version's header.
fn checkpoint_prefix(data: &[u8]) -> Option<Vec<Checkpoint>> {
    if data.len() < IDX_HEADER_LEN || data[..IDX_HEADER_LEN] != idx_header() {
        return None;
    }
    let mut out: Vec<Checkpoint> = Vec::new();
    // A half-written last record is left out.
    let (records, _) = data[IDX_HEADER_LEN..].as_chunks::<CHECKPOINT_LEN>();
    for b in records {
        let cp = Checkpoint::decode(b);
        if out
            .last()
            .is_some_and(|l| cp.seq <= l.seq || cp.end <= l.end)
        {
            break;
        }
        out.push(cp);
    }
    Some(out)
}

/// Appends records (no fsync: the sidecar is a cache). A missing file, or one
/// without this version's header, is started over with the header. Bytes
/// past the valid prefix (a torn or zero-filled record after a crash, or
/// records that do not rise) are cut first, so they never hide later records;
/// records that do not rise past the last kept one are skipped.
pub fn append_checkpoints(path: &Path, cps: &[Checkpoint]) -> io::Result<()> {
    if cps.is_empty() {
        return Ok(());
    }
    let data = read_idx(path)?;
    let kept = checkpoint_prefix(&data);
    let mut last = kept.as_ref().and_then(|k| k.last().copied());
    let mut recs = Vec::with_capacity(cps.len() * CHECKPOINT_LEN);
    for cp in cps {
        if last.is_none_or(|l| cp.seq > l.seq && cp.end > l.end) {
            recs.extend_from_slice(&cp.encode());
            last = Some(*cp);
        }
    }
    match kept {
        Some(k) => {
            let clean = (IDX_HEADER_LEN + k.len() * CHECKPOINT_LEN) as u64;
            if data.len() as u64 == clean && recs.is_empty() {
                return Ok(());
            }
            let mut f = OpenOptions::new().write(true).open(path)?;
            if data.len() as u64 != clean {
                f.set_len(clean)?;
            }
            f.seek(SeekFrom::Start(clean))?;
            f.write_all(&recs)
        }
        None => {
            let mut buf = Vec::with_capacity(IDX_HEADER_LEN + recs.len());
            buf.extend_from_slice(&idx_header());
            buf.extend_from_slice(&recs);
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(path)?
                .write_all(&buf)
        }
    }
}

/// The latest checkpoint with `seq <= max_seq` and `end <= max_end`; `None`
/// when there is none (callers then scan from the log's first frame,
/// `header_len`, with `ChainStart::genesis`).
pub fn best_checkpoint(cps: &[Checkpoint], max_seq: u64, max_end: u64) -> Option<Checkpoint> {
    cps.iter()
        .rev()
        .find(|cp| cp.seq <= max_seq && cp.end <= max_end)
        .copied()
}

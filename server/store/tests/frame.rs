#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_store::StoreError;
use h7_store::frame::*;
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, MsgId, hash_entry};

fn genesis() -> ChainStart {
    ChainStart::genesis(&"h7://you/laptop/thread/1".parse::<Address>().unwrap())
}

pub fn chain(payloads: &[&[u8]]) -> Vec<LogEntry> {
    let mut prev = genesis().hash;
    let mut out = Vec::new();
    for (i, p) in payloads.iter().enumerate() {
        let e = LogEntry {
            seq: i as u64 + 1,
            prev_hash: prev,
            time_ms: 7,
            cause: Some(MsgId::from_bytes([1; 16])),
            actor: "h7://you/laptop/thread/1".parse().unwrap(),
            kind: "user".into(),
            taint: 0,
            payload: Bytes::copy_from_slice(p),
        };
        prev = hash_entry(&e);
        out.push(e);
    }
    out
}

fn bytes_of(entries: &[LogEntry]) -> (Vec<u8>, Vec<u64>) {
    let (mut data, mut ends) = (Vec::new(), Vec::new());
    for e in entries {
        data.extend_from_slice(&encode_frame(e).unwrap().0);
        ends.push(data.len() as u64);
    }
    (data, ends)
}

fn seqs(scan: &Scan) -> Vec<u64> {
    scan.entries.iter().map(|s| s.entry.seq).collect()
}

const P: &str = "x.log";

#[test]
fn scan_reads_back_every_entry_its_hash_and_its_raw_bytes() {
    let entries = chain(&[b"a", b"bb", b"ccc"]);
    let (data, ends) = bytes_of(&entries);
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), Some(0)).unwrap();
    assert_eq!(
        scan.head,
        ChainStart {
            seq: 3,
            hash: hash_entry(&entries[2])
        }
    );
    assert_eq!(scan.end, *ends.last().unwrap());
    assert!(!scan.torn && !scan.limited);
    assert_eq!(scan.mark, Some(genesis().hash));
    let got: Vec<LogEntry> = scan.entries.iter().map(|s| s.entry.clone()).collect();
    assert_eq!(got, entries);
    assert_eq!(
        scan.entries[1].raw.as_ref(),
        entries[1].encode_to_vec().as_slice()
    );
    assert_eq!(scan.entries[1].hash, Hash::of(&scan.entries[1].raw));
    assert_eq!(
        encode_frame(&entries[0]).unwrap().0.len(),
        FRAME_OVERHEAD + entries[0].encode_to_vec().len()
    );
    let frame = Bytes::from(encode_frame(&entries[0]).unwrap().0);
    assert_eq!(
        body_of(&frame).as_ref(),
        entries[0].encode_to_vec().as_slice()
    );
}

#[test]
fn collect_after_keeps_later_entries_and_marks_the_hash_of_that_seq() {
    let entries = chain(&[b"a", b"b", b"c", b"d"]);
    let (data, _) = bytes_of(&entries);
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), Some(2)).unwrap();
    assert_eq!(scan.mark, Some(hash_entry(&entries[1])));
    assert_eq!(seqs(&scan), [3, 4]);
}

#[test]
fn scan_can_start_mid_file_from_a_checkpoint() {
    let entries = chain(&[b"a", b"b", b"c"]);
    let (data, ends) = bytes_of(&entries);
    let start = ChainStart {
        seq: 1,
        hash: hash_entry(&entries[0]),
    };
    let scan = scan_bytes(
        Path::new(P),
        &data[ends[0] as usize..],
        ends[0],
        start,
        None,
    )
    .unwrap();
    assert_eq!(scan.head.seq, 3);
    assert_eq!(scan.end, ends[2]);
    let wrong = ChainStart {
        seq: 1,
        hash: Hash([9; 32]),
    };
    assert!(matches!(
        scan_bytes(
            Path::new(P),
            &data[ends[0] as usize..],
            ends[0],
            wrong,
            None
        ),
        Err(StoreError::HashMismatch { seq: 2 })
    ));
}

#[test]
fn short_tail_and_zero_tail_are_torn_not_errors() {
    let entries = chain(&[b"a", b"b"]);
    let (mut data, ends) = bytes_of(&entries);
    data.truncate(data.len() - 3);
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), None).unwrap();
    assert!(scan.torn);
    assert_eq!((scan.head.seq, scan.end), (1, ends[0]));
    let (mut data, ends) = bytes_of(&entries);
    data.extend_from_slice(&[0; 20]);
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), None).unwrap();
    assert!(scan.torn);
    assert_eq!((scan.head.seq, scan.end), (2, ends[1]));
}

#[test]
fn verify_chain_accepts_a_chain_and_names_the_first_break() {
    let entries = chain(&[b"a", b"b", b"c"]);
    let head = verify_chain(genesis(), &entries).unwrap();
    assert_eq!(
        head,
        ChainStart {
            seq: 3,
            hash: hash_entry(&entries[2])
        }
    );
    let mut bad = entries.clone();
    bad[0].payload = Bytes::from_static(b"z");
    assert!(matches!(
        verify_chain(genesis(), &bad),
        Err(StoreError::BadChain { seq: 2 })
    ));
    assert!(matches!(
        verify_chain(genesis(), &entries[1..]),
        Err(StoreError::BadChain { seq: 1 })
    ));
}

/// An entry from a newer version carries a field this version does not know.
/// Its hash is over the stored bytes, so the chain still verifies by `raw`;
/// a re-encoding (which drops the field) would not.
#[test]
fn stored_entries_verify_by_their_raw_bytes_even_with_unknown_fields() {
    let mut first = chain(&[b"a"]).remove(0);
    let mut raw1 = first.encode_to_vec();
    raw1.extend_from_slice(&[0xF8, 0x07, 0x01]); // field 127, varint 1: unknown to this LogEntry
    first = LogEntry::decode(&raw1).unwrap();
    let second = LogEntry {
        seq: 2,
        prev_hash: Hash::of(&raw1),
        ..chain(&[b"b"]).remove(0)
    };
    let mut data = frame_raw(&raw1).unwrap().0;
    data.extend_from_slice(&encode_frame(&second).unwrap().0);
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), Some(0)).unwrap();
    assert_eq!(scan.head.seq, 2);
    assert_eq!(scan.entries[0].hash, Hash::of(&raw1));
    assert_ne!(scan.entries[0].hash, hash_entry(&first));
    assert_eq!(
        verify_stored(genesis(), &scan.entries).unwrap().hash,
        hash_entry(&second)
    );
    let decoded: Vec<LogEntry> = scan.entries.iter().map(|s| s.entry.clone()).collect();
    assert!(verify_chain(genesis(), &decoded).is_err());
    let mut tampered = scan.entries.clone();
    tampered[0].raw = Bytes::from_static(b"x");
    assert!(matches!(
        verify_stored(genesis(), &tampered),
        Err(StoreError::BadChain { seq: 1 })
    ));
}

#[test]
fn too_large_entry_is_refused() {
    let mut e = chain(&[b"a"]).remove(0);
    e.payload = Bytes::from(vec![1u8; MAX_ENTRY + 1]);
    assert!(matches!(encode_frame(&e), Err(StoreError::TooLarge { .. })));
}

#[test]
fn write_frames_appends_and_keeps_every_torn_tail_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    let entries = chain(&[b"a", b"b"]);
    let (data, ends) = bytes_of(&entries);
    write_frames(&path, 0, &data[..ends[0] as usize]).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all_garbage();
    write_frames(
        &path,
        ends[0],
        &data[ends[0] as usize..ends[0] as usize + 5],
    )
    .unwrap();
    // A second torn tail at the same offset never overwrites the first copy.
    let cut = |at: u64| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(at)
            .unwrap()
    };
    cut(ends[0]);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all_garbage();
    write_frames(
        &path,
        ends[0],
        &data[ends[0] as usize..ends[0] as usize + 5],
    )
    .unwrap();
    // Bytes that start the frames being written (what a failed write of the
    // same frames left) are written over in place, not copied.
    cut(ends[0] + 3);
    write_frames(&path, ends[0], &data[ends[0] as usize..]).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), data);
    let torn = |name: String| std::fs::read(dir.path().join(name)).unwrap();
    assert_eq!(torn(format!("t.log.torn-{}", ends[0])), [7, 7, 7]);
    assert_eq!(torn(format!("t.log.torn-{}-1", ends[0])), [7, 7, 7]);
    assert!(
        !dir.path()
            .join(format!("t.log.torn-{}-2", ends[0]))
            .exists()
    );
    assert_eq!(
        read_range(&path, ends[0], None).unwrap(),
        &data[ends[0] as usize..]
    );
    assert_eq!(
        read_range(&path, 0, Some(ends[0])).unwrap(),
        &data[..ends[0] as usize]
    );
    assert!(matches!(
        read_range(&path, 0, Some(ends[1] + 1)),
        Err(StoreError::Corrupt { .. })
    ));
    assert!(
        read_range(&dir.path().join("none.log"), 0, None)
            .unwrap()
            .is_empty()
    );
}

trait Garbage {
    fn write_all_garbage(self);
}
impl Garbage for std::fs::File {
    fn write_all_garbage(mut self) {
        use std::io::Write;
        self.write_all(&[7, 7, 7]).unwrap();
    }
}

/// A write that failed part way (a full disk, a size limit) and is retried
/// with the same frames finds its own bytes past `start`: they are written
/// over in place, with no `.torn` copy, wherever the first try stopped.
#[test]
fn a_write_frames_retry_over_its_own_prefix_leaves_no_torn_copy() {
    let entries = chain(&[b"a", b"bb", b"ccc"]);
    let (data, ends) = bytes_of(&entries);
    let e0 = ends[0] as usize;
    // (start, bytes the failed try left past start)
    let rows = [
        (0, 0),
        (0, 1),
        (0, e0),
        (0, data.len() - 1),
        (e0, 1),
        (e0, 9),
        (e0, data.len() - e0 - 1),
    ];
    for (start, left) in rows {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.log");
        std::fs::write(&path, &data[..start + left]).unwrap();
        write_frames(&path, start as u64, &data[start..]).unwrap();
        let what = format!("start {start}, {left} bytes left by the failed try");
        assert_eq!(std::fs::read(&path).unwrap(), data, "{what}");
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["t.log"], "{what}");
    }
}

#[test]
fn scan_file_pages_with_a_limit_and_matches_a_full_scan() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    let entries = chain(&[b"a", b"b", b"c", b"d", b"e"]);
    let (data, ends) = bytes_of(&entries);
    std::fs::write(&path, &data).unwrap();
    let full = scan_file(&path, 0, None, genesis(), Some(0), usize::MAX).unwrap();
    assert_eq!(
        (seqs(&full), full.end, full.limited),
        (vec![1, 2, 3, 4, 5], ends[4], false)
    );
    let page = scan_file(&path, 0, None, genesis(), Some(1), 2).unwrap();
    assert_eq!(
        (seqs(&page), page.limited, page.end),
        (vec![2, 3], true, ends[2])
    );
    assert_eq!(page.mark, Some(hash_entry(&entries[0])));
    let none = scan_file(&path, 0, Some(ends[3]), genesis(), Some(4), 0).unwrap();
    assert_eq!(
        (seqs(&none), none.limited, none.mark),
        (vec![], false, Some(hash_entry(&entries[3])))
    );
    assert!(matches!(
        scan_file(&path, 0, Some(ends[4] + 1), genesis(), None, 9),
        Err(StoreError::Corrupt { .. })
    ));
}

#[test]
fn log_headers_round_trip_and_a_torn_or_foreign_header_is_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    let a = "h7://you/laptop/thread/1";
    let h = encode_header(a).unwrap();
    assert_eq!(h.len() as u64, header_len(a));
    assert_eq!(&h[..4], &LOG_MAGIC);
    assert!(read_header(&path).unwrap().is_none());
    std::fs::write(&path, &h[..h.len() - 2]).unwrap();
    assert!(read_header(&path).unwrap().is_none(), "torn first write");
    std::fs::write(&path, [0u8; 40]).unwrap();
    assert!(
        read_header(&path).unwrap().is_none(),
        "zero-filled first write"
    );
    std::fs::write(&path, &h).unwrap();
    assert_eq!(
        read_header(&path).unwrap(),
        Some(LogHeader {
            version: LOG_VERSION,
            address: a.into(),
            len: header_len(a)
        })
    );
    let mut bad = h.clone();
    bad[10] ^= 1; // a byte of the address: the check fails
    std::fs::write(&path, &bad).unwrap();
    assert!(matches!(
        read_header(&path),
        Err(StoreError::Corrupt { offset: 0, .. })
    ));
    let mut newer = h;
    newer[4] = 9; // an unknown version
    std::fs::write(&path, &newer).unwrap();
    assert!(matches!(
        read_header(&path),
        Err(StoreError::Corrupt { offset: 0, .. })
    ));
}

#[test]
fn checkpoints_round_trip_and_pick_the_best_start() {
    let dir = tempfile::tempdir().unwrap();
    let idx = dir.path().join("t.idx");
    assert!(read_checkpoints(&idx).unwrap().is_empty());
    let a = Checkpoint {
        seq: 4,
        end: 400,
        hash: Hash([4; 32]),
    };
    let b = Checkpoint {
        seq: 8,
        end: 800,
        hash: Hash([8; 32]),
    };
    assert_eq!(Checkpoint::decode(&a.encode()), a);
    append_checkpoints(&idx, &[a]).unwrap();
    append_checkpoints(&idx, &[b]).unwrap();
    let raw = std::fs::read(&idx).unwrap();
    assert_eq!(
        (raw.len(), &raw[..4]),
        (IDX_HEADER_LEN + 2 * CHECKPOINT_LEN, &IDX_MAGIC[..])
    );
    // A half-written record and an out-of-order record are ignored.
    append_checkpoints(
        &idx,
        &[Checkpoint {
            seq: 2,
            end: 100,
            hash: Hash([2; 32]),
        }],
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&idx)
        .unwrap()
        .write_all_garbage();
    let cps = read_checkpoints(&idx).unwrap();
    assert_eq!(cps, [a, b]);
    assert_eq!(best_checkpoint(&cps, u64::MAX, 1000), Some(b));
    assert_eq!(best_checkpoint(&cps, 7, 1000), Some(a));
    assert_eq!(best_checkpoint(&cps, u64::MAX, 799), Some(a));
    assert_eq!(best_checkpoint(&cps, 3, 1000), None);
    // A sidecar of another version reads as empty and is rewritten on the next append.
    let mut other = std::fs::read(&idx).unwrap();
    other[4] = 9;
    std::fs::write(&idx, other).unwrap();
    assert!(read_checkpoints(&idx).unwrap().is_empty());
    append_checkpoints(&idx, &[a]).unwrap();
    assert_eq!(read_checkpoints(&idx).unwrap(), [a]);
}

/// A crash before fsync can stop the disk at any sector or page boundary,
/// inside a frame header included, and the unwritten bytes read as zeros.
/// A zero fill from any byte of the final frames to the end of the file is
/// torn at the last whole frame before it. A damaged frame with a good frame
/// after it is never torn: it stays a `HashMismatch` or `Corrupt`.
#[test]
fn half_flushed_final_frames_are_torn_but_a_bad_frame_before_a_good_one_is_not() {
    let entries = chain(&[b"a", b"bb", b"ccc"]);
    let (data, ends) = bytes_of(&entries);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    // Every zero-fill start inside frames #2 and #3 (a two-frame batch).
    for from in ends[0]..ends[2] {
        let mut cut = data.clone();
        cut[from as usize..].fill(0);
        if cut == data {
            continue; // the bytes were zero already: nothing torn
        }
        let kept = ends.iter().filter(|&&e| e <= from).count();
        let want = (kept as u64, ends[kept - 1]);
        let scan = scan_bytes(Path::new(P), &cut, 0, genesis(), None).unwrap();
        assert!(scan.torn, "zeros from byte {from}");
        assert_eq!((scan.head.seq, scan.end), want, "zeros from byte {from}");
        std::fs::write(&path, &cut).unwrap();
        let scan = scan_file(&path, 0, None, genesis(), None, usize::MAX).unwrap();
        assert!(scan.torn, "zeros from byte {from}, through a file");
        assert_eq!((scan.head.seq, scan.end), want, "zeros from byte {from}");
    }
    // Last frame: body zero, trailer kept.
    let mut body = data.clone();
    body[ends[1] as usize + 8..ends[2] as usize - 32].fill(0);
    let scan = scan_bytes(Path::new(P), &body, 0, genesis(), None).unwrap();
    assert!(scan.torn);
    assert_eq!((scan.head.seq, scan.end), (2, ends[1]));

    // Damage to frame #2, with a good frame #3 after it.
    enum Damage {
        Flip(usize),
        Zero(std::ops::Range<usize>),
    }
    let (f2, t2) = (ends[0] as usize, ends[1] as usize - 32);
    enum Want {
        Mismatch,
        Corrupt,
    }
    let rows = [
        ("a flipped body byte", Damage::Flip(f2 + 9), Want::Mismatch),
        (
            "a flipped trailer byte",
            Damage::Flip(t2 + 31),
            Want::Mismatch,
        ),
        ("a zeroed body", Damage::Zero(f2 + 8..t2), Want::Mismatch),
        ("a flipped length byte", Damage::Flip(f2), Want::Corrupt),
        ("a flipped check byte", Damage::Flip(f2 + 5), Want::Corrupt),
        ("a zeroed header", Damage::Zero(f2..f2 + 8), Want::Corrupt),
        (
            "zeros from inside the header",
            Damage::Zero(f2 + 3..f2 + 8),
            Want::Corrupt,
        ),
    ];
    for (what, damage, want) in rows {
        let mut bad = data.clone();
        match damage {
            Damage::Flip(at) => bad[at] ^= 0x01,
            Damage::Zero(r) => bad[r].fill(0),
        }
        let got = scan_bytes(Path::new(P), &bad, 0, genesis(), None);
        let ok = match want {
            Want::Mismatch => matches!(got, Err(StoreError::HashMismatch { seq: 2 })),
            Want::Corrupt => {
                matches!(got, Err(StoreError::Corrupt { offset, .. }) if offset == ends[0])
            }
        };
        assert!(ok, "{what}: {got:?}");
    }
}

/// `verify_stored` vouches for the decoded entry, not only for `raw`.
#[test]
fn verify_stored_rejects_an_entry_that_is_not_what_its_raw_bytes_decode_to() {
    let entries = chain(&[b"a", b"b"]);
    let (data, _) = bytes_of(&entries);
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), Some(0)).unwrap();
    assert!(verify_stored(genesis(), &scan.entries).is_ok());
    let mut forged = scan.entries.clone();
    forged[0].entry.payload = Bytes::from_static(b"forged");
    forged[0].entry.kind = "tool".into();
    assert!(matches!(
        verify_stored(genesis(), &forged),
        Err(StoreError::BadChain { seq: 1 })
    ));
    let mut forged = scan.entries.clone();
    forged[1].entry.time_ms = 8;
    assert!(matches!(
        verify_stored(genesis(), &forged),
        Err(StoreError::BadChain { seq: 2 })
    ));
}

/// A torn or zero-filled sidecar record (the sidecar is never synced) is cut
/// on the next append, so later checkpoints are kept.
#[test]
fn a_torn_sidecar_record_never_hides_later_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let idx = dir.path().join("t.idx");
    let cp = |n: u64| Checkpoint {
        seq: n,
        end: n * 100,
        hash: Hash([n as u8; 32]),
    };
    append_checkpoints(&idx, &[cp(1)]).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&idx)
        .unwrap()
        .write_all_garbage();
    append_checkpoints(&idx, &[cp(2)]).unwrap();
    // A whole zero-filled record (power loss) does not rise either.
    let mut zeros = std::fs::read(&idx).unwrap();
    zeros.extend_from_slice(&[0; CHECKPOINT_LEN + 20]);
    std::fs::write(&idx, zeros).unwrap();
    append_checkpoints(&idx, &[cp(3), cp(3), cp(2), cp(4)]).unwrap();
    assert_eq!(
        read_checkpoints(&idx).unwrap(),
        [cp(1), cp(2), cp(3), cp(4)]
    );
    assert_eq!(
        std::fs::metadata(&idx).unwrap().len(),
        (IDX_HEADER_LEN + 4 * CHECKPOINT_LEN) as u64
    );
    // Nothing new to add still cuts a bad tail.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&idx)
        .unwrap()
        .write_all_garbage();
    append_checkpoints(&idx, &[cp(4)]).unwrap();
    assert_eq!(
        std::fs::metadata(&idx).unwrap().len(),
        (IDX_HEADER_LEN + 4 * CHECKPOINT_LEN) as u64
    );
}

/// A start from an untrusted cache can be `u64::MAX`; that is an error, never
/// an overflow.
#[test]
fn a_start_at_the_last_seq_is_an_error_not_an_overflow() {
    let entries = chain(&[b"a"]);
    let (data, _) = bytes_of(&entries);
    let max = ChainStart {
        seq: u64::MAX,
        hash: genesis().hash,
    };
    assert!(matches!(
        verify_chain(max, &entries),
        Err(StoreError::BadChain { seq: u64::MAX })
    ));
    let scan = scan_bytes(Path::new(P), &data, 0, genesis(), Some(0)).unwrap();
    assert!(matches!(
        verify_stored(max, &scan.entries),
        Err(StoreError::BadChain { seq: u64::MAX })
    ));
    assert!(matches!(
        scan_bytes(Path::new(P), &data, 0, max, None),
        Err(StoreError::Corrupt { offset: 0, .. })
    ));
}

#[test]
fn body_of_a_short_buffer_is_empty_not_a_panic() {
    assert!(body_of(&Bytes::from_static(b"short")).is_empty());
    let (frame, _) = frame_raw(b"abc").unwrap();
    assert_eq!(&body_of(&Bytes::from(frame))[..], b"abc");
}

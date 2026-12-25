// server/store/tests/coverage_edges.rs
//! Edge cases of the store's files: zero-length payloads, the frame size
//! limit, a last frame cut short, empty logs reopened, and the small
//! branches of atomic writes, blobs, frames and the index. No crash or kill
//! tests here (the store-crash track has those).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use h7_store::StoreError;
use h7_store::atomic;
use h7_store::blob::{BlobSpace, BlobStore, workspace_key};
use h7_store::frame::{
    self, CHECKPOINT_LEN, ChainStart, Checkpoint, FRAME_OVERHEAD, IDX_HEADER_LEN, MAX_ENTRY,
    append_checkpoints, best_checkpoint, body_of, encode_frame, encode_header, frame_raw,
    header_len, read_checkpoints, read_header, read_range, scan_bytes, scan_file, write_frames,
};
use h7_store::index::{Index, Snapshot, ThreadRow};
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, genesis_hash, hash_entry};
use h7_store::log::{LogOptions, LogStore, NewEntry};

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn opts() -> LogOptions {
    LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 4 << 20,
        checkpoint_every: 2,
    }
}

fn entry(seq: u64, prev: Hash, payload: Vec<u8>) -> LogEntry {
    LogEntry {
        seq,
        prev_hash: prev,
        time_ms: 1,
        cause: None,
        actor: actor(),
        kind: "user".into(),
        taint: 0,
        payload: Bytes::from(payload),
    }
}

fn chain(thread: &Address, n: u64) -> Vec<LogEntry> {
    let mut out = Vec::new();
    let mut prev = genesis_hash(thread);
    for seq in 1..=n {
        let e = entry(seq, prev, vec![seq as u8; seq as usize]);
        prev = hash_entry(&e);
        out.push(e);
    }
    out
}

fn frames_of(entries: &[LogEntry]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|e| encode_frame(e).unwrap().0)
        .collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut n: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    n.sort();
    n
}

fn space() -> BlobSpace {
    BlobSpace::Workspace("ws://o/n/w".parse().unwrap())
}

// ---- log: zero-length payloads and empty logs ----

#[tokio::test]
async fn zero_length_payloads_round_trip_through_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(1);
    let head = {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        for _ in 0..5 {
            s.append(&a, NewEntry::new(actor(), "", Bytes::new()))
                .await
                .unwrap();
        }
        s.flush_all().await.unwrap();
        s.head(&a).await.unwrap()
    };
    let s = LogStore::open(dir.path(), opts()).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), head);
    assert_eq!(s.verify(&a).await.unwrap(), head);
    // Loaded from the checkpoint at #4 (every 2), confirmed by #5.
    assert_eq!(s.checkpoint_loads(), 1);
    let path = s.path_for(&a);
    let h = read_header(&path).unwrap().unwrap();
    let scan = scan_file(
        &path,
        h.len,
        None,
        ChainStart::genesis(&a),
        Some(0),
        usize::MAX,
    )
    .unwrap();
    assert_eq!(scan.entries.len(), 5);
    assert!(scan.entries.iter().all(|e| e.entry.payload.is_empty()));
}

#[tokio::test]
async fn a_store_that_never_wrote_reopens_empty() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(2);
    {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        assert_eq!(s.head(&a).await.unwrap(), (0, genesis_hash(&a)));
        s.flush(&a).await.unwrap();
        s.flush_all().await.unwrap();
        assert_eq!(s.verify(&a).await.unwrap(), (0, genesis_hash(&a)));
        assert!(!s.evict(&a), "never loaded");
        assert!(s.durable_heads().await.unwrap().is_empty());
    }
    let s = LogStore::open(dir.path(), opts()).unwrap();
    assert!(s.disk_heads().unwrap().is_empty());
    assert_eq!(s.loaded_threads(), 0);
    assert_eq!(names(dir.path()), ["LOCK"]);
}

#[tokio::test]
async fn a_log_of_only_a_header_is_an_empty_thread_that_can_grow() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(3);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let path = s.path_for(&a);
    fs::write(&path, encode_header(&a.to_string()).unwrap()).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), (0, genesis_hash(&a)));
    assert_eq!(s.verify(&a).await.unwrap(), (0, genesis_hash(&a)));
    assert!(s.disk_heads().unwrap().is_empty(), "no entries, no head");
    assert_eq!(s.torn_tails(), 0);
    let one = s
        .append(&a, NewEntry::new(actor(), "k", Bytes::new()))
        .await
        .unwrap();
    s.flush(&a).await.unwrap();
    assert_eq!(s.verify(&a).await.unwrap(), (1, one.hash));
    // The header was not written twice.
    assert_eq!(
        read_header(&path).unwrap().unwrap().len,
        header_len(&a.to_string())
    );
    let h = read_header(&path).unwrap().unwrap();
    let scan = scan_file(
        &path,
        h.len,
        None,
        ChainStart::genesis(&a),
        None,
        usize::MAX,
    )
    .unwrap();
    assert_eq!((scan.head.seq, scan.torn), (1, false));
}

#[tokio::test]
async fn an_empty_or_zero_filled_log_file_is_an_empty_thread() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (addr(4), addr(5));
    let s = LogStore::open(dir.path(), opts()).unwrap();
    fs::write(s.path_for(&a), b"").unwrap();
    fs::write(s.path_for(&b), vec![0u8; 100]).unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 0);
    assert_eq!(s.torn_tails(), 0, "an empty file is not torn");
    assert_eq!(s.head(&b).await.unwrap().0, 0);
    assert_eq!(
        s.torn_tails(),
        1,
        "a zero-filled file is a torn first write"
    );
    assert!(s.disk_heads().unwrap().is_empty());
    for t in [&a, &b] {
        s.append(t, NewEntry::new(actor(), "k", &b"x"[..]))
            .await
            .unwrap();
    }
    s.flush_all().await.unwrap();
    assert_eq!(s.verify(&a).await.unwrap().0, 1);
    assert_eq!(s.verify(&b).await.unwrap().0, 1);
    // The zero bytes were kept aside, not dropped.
    let mut aside = s.path_for(&b).into_os_string();
    aside.push(".torn-0");
    assert_eq!(fs::read(aside).unwrap(), vec![0u8; 100]);
    assert_eq!(s.disk_heads().unwrap().len(), 2);
}

#[tokio::test]
async fn a_last_frame_cut_short_is_dropped_on_reopen_and_the_log_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(6);
    let path = {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        for i in 0..3u8 {
            s.append(&a, NewEntry::new(actor(), "k", vec![i; 50]))
                .await
                .unwrap();
        }
        s.flush(&a).await.unwrap();
        s.path_for(&a)
    };
    let full = fs::read(&path).unwrap();
    // Remove the sidecar so the load scans the whole file.
    let _ = fs::remove_file(path.with_extension("idx"));
    fs::write(&path, &full[..full.len() - 10]).unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 2);
    assert_eq!(s.torn_tails(), 1);
    assert_eq!(
        s.append(&a, NewEntry::new(actor(), "k", &b"new"[..]))
            .await
            .unwrap()
            .seq,
        3
    );
    s.flush(&a).await.unwrap();
    assert_eq!(s.verify(&a).await.unwrap().0, 3);
}

#[tokio::test]
async fn loaded_idle_threads_evict_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(7);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    s.append(&a, NewEntry::new(actor(), "k", Bytes::new()))
        .await
        .unwrap();
    assert!(!s.evict(&a), "pending tail");
    s.flush(&a).await.unwrap();
    assert!(s.evict(&a));
    assert_eq!(s.loaded_threads(), 0);
    assert_eq!(s.head(&a).await.unwrap().0, 1);
    assert_eq!(s.loaded_threads(), 1);
}

#[tokio::test]
async fn files_that_are_not_logs_are_ignored_by_disk_heads() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(8);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    s.append(&a, NewEntry::new(actor(), "k", Bytes::new()))
        .await
        .unwrap();
    s.flush(&a).await.unwrap();
    fs::write(dir.path().join("notes.txt"), "x").unwrap();
    fs::write(dir.path().join("noext"), "x").unwrap();
    // A .log whose header does not parse as an address.
    fs::write(
        dir.path().join("bad.log"),
        encode_header("not an address").unwrap(),
    )
    .unwrap();
    // A torn-header .log: no head, not an error.
    fs::write(dir.path().join("torn.log"), b"H7L").unwrap();
    let heads = s.disk_heads().unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].address, a);
    assert_eq!(s.bad_logs(), 1);
    assert!(s.last_bad_log().unwrap().contains("bad.log"));
}

// ---- frame: boundaries ----

#[test]
fn the_frame_limit_is_inclusive() {
    let (f, h) = frame_raw(&vec![7u8; MAX_ENTRY]).unwrap();
    assert_eq!(f.len(), MAX_ENTRY + FRAME_OVERHEAD);
    assert_eq!(h, Hash::of(&vec![7u8; MAX_ENTRY]));
    assert_eq!(body_of(&Bytes::from(f)).len(), MAX_ENTRY);
    assert!(matches!(
        frame_raw(&vec![7u8; MAX_ENTRY + 1]),
        Err(StoreError::TooLarge { .. })
    ));
}

#[test]
fn an_empty_frame_body_is_well_framed_but_corrupt() {
    let a = addr(9);
    let (f, _) = frame_raw(&[]).unwrap();
    assert_eq!(f.len(), FRAME_OVERHEAD);
    assert!(body_of(&Bytes::from(f.clone())).is_empty());
    let e = scan_bytes(Path::new("x.log"), &f, 40, ChainStart::genesis(&a), None).unwrap_err();
    assert!(matches!(e, StoreError::Corrupt { offset: 40, .. }), "{e:?}");
}

#[test]
fn a_length_over_the_limit_with_a_valid_check_is_corrupt() {
    let a = addr(10);
    let len = ((MAX_ENTRY + 1) as u32).to_le_bytes();
    let check = blake3::hash(&len);
    let mut data = len.to_vec();
    data.extend_from_slice(&check.as_bytes()[..4]);
    data.extend_from_slice(&[1u8; 64]);
    let good = frames_of(&chain(&a, 1));
    let mut all = good.clone();
    all.extend_from_slice(&data);
    let e = scan_bytes(Path::new("x.log"), &all, 0, ChainStart::genesis(&a), None).unwrap_err();
    assert!(
        matches!(e, StoreError::Corrupt { offset, .. } if offset == good.len() as u64),
        "{e:?}"
    );
}

#[test]
fn a_frame_with_the_wrong_seq_is_corrupt() {
    let a = addr(11);
    let g = genesis_hash(&a);
    // A well-framed #2 where #1 should be.
    let data = frames_of(&[entry(2, g, vec![])]);
    let e = scan_bytes(Path::new("x.log"), &data, 0, ChainStart::genesis(&a), None).unwrap_err();
    assert!(matches!(e, StoreError::Corrupt { offset: 0, .. }), "{e:?}");
}

#[test]
fn every_cut_inside_the_last_frame_is_torn_at_the_frame_before() {
    let a = addr(12);
    let es = chain(&a, 3);
    let data = frames_of(&es);
    let two = frames_of(&es[..2]).len();
    for cut in two + 1..data.len() {
        let s = scan_bytes(
            Path::new("x.log"),
            &data[..cut],
            0,
            ChainStart::genesis(&a),
            Some(0),
        )
        .unwrap();
        assert!(s.torn, "cut at {cut}");
        assert_eq!((s.head.seq, s.end), (2, two as u64), "cut at {cut}");
        assert_eq!(s.entries.len(), 2);
    }
    let s = scan_bytes(
        Path::new("x.log"),
        &data[..two],
        0,
        ChainStart::genesis(&a),
        None,
    )
    .unwrap();
    assert!(!s.torn);
    assert_eq!(s.head.seq, 2);
}

#[test]
fn an_empty_scan_keeps_its_start_and_marks_it() {
    let a = addr(13);
    let g = ChainStart::genesis(&a);
    let s = scan_bytes(Path::new("x.log"), &[], 9, g, Some(0)).unwrap();
    assert_eq!((s.head, s.end, s.torn, s.limited), (g, 9, false, false));
    assert_eq!(s.mark, Some(g.hash));
    assert!(s.entries.is_empty());
}

#[test]
fn scans_and_reads_of_missing_or_short_files() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(14);
    let g = ChainStart::genesis(&a);
    let missing = dir.path().join("missing.log");
    // Nothing asked of a missing file: empty.
    assert_eq!(
        scan_file(&missing, 0, None, g, None, usize::MAX)
            .unwrap()
            .head,
        g
    );
    assert_eq!(
        scan_file(&missing, 0, Some(0), g, None, usize::MAX)
            .unwrap()
            .end,
        0
    );
    assert!(read_range(&missing, 0, None).unwrap().is_empty());
    assert!(read_range(&missing, 0, Some(0)).unwrap().is_empty());
    // Something asked of it: corrupt at 0.
    for e in [
        scan_file(&missing, 5, None, g, None, usize::MAX).unwrap_err(),
        scan_file(&missing, 0, Some(5), g, None, usize::MAX).unwrap_err(),
        read_range(&missing, 5, None).unwrap_err(),
        read_range(&missing, 0, Some(5)).unwrap_err(),
    ] {
        assert!(matches!(e, StoreError::Corrupt { offset: 0, .. }), "{e:?}");
    }
    let path = dir.path().join("short.log");
    fs::write(&path, [1u8; 10]).unwrap();
    // Past the end, and from after to.
    for (e, at) in [
        (
            scan_file(&path, 0, Some(11), g, None, usize::MAX).unwrap_err(),
            10,
        ),
        (
            scan_file(&path, 6, Some(5), g, None, usize::MAX).unwrap_err(),
            6,
        ),
        (read_range(&path, 0, Some(11)).unwrap_err(), 10),
        (read_range(&path, 6, Some(5)).unwrap_err(), 6),
    ] {
        assert!(
            matches!(e, StoreError::Corrupt { offset, .. } if offset == at),
            "{e:?}"
        );
    }
    assert_eq!(read_range(&path, 2, Some(4)).unwrap(), [1, 1]);
    assert_eq!(read_range(&path, 10, None).unwrap(), Vec::<u8>::new());
    // A range of nothing scans to nothing.
    assert_eq!(
        scan_file(&path, 4, Some(4), g, None, usize::MAX)
            .unwrap()
            .end,
        4
    );
}

#[test]
fn write_frames_refuses_a_start_past_the_end_and_needs_no_cut_at_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    fs::write(&path, b"abc").unwrap();
    let e = write_frames(&path, 4, b"x").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Other);
    assert_eq!(fs::read(&path).unwrap(), b"abc");
    write_frames(&path, 3, b"").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"abc");
    assert_eq!(names(dir.path()), ["t.log"], "no torn copy for a clean end");
    // A new file at 0.
    let fresh = dir.path().join("new.log");
    write_frames(&fresh, 0, b"xyz").unwrap();
    assert_eq!(fs::read(&fresh).unwrap(), b"xyz");
}

#[test]
fn torn_copies_of_one_offset_get_numbered_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    for tail in [b"11".as_slice(), b"22", b"33"] {
        let mut b = b"head".to_vec();
        b.extend_from_slice(tail);
        fs::write(&path, b).unwrap();
        write_frames(&path, 4, b"").unwrap();
    }
    assert_eq!(
        names(dir.path()),
        ["t.log", "t.log.torn-4", "t.log.torn-4-1", "t.log.torn-4-2"]
    );
    assert_eq!(fs::read(dir.path().join("t.log.torn-4-2")).unwrap(), b"33");
}

#[test]
fn headers_of_odd_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("h.log");
    let good = encode_header("h7://o/n/thread/1").unwrap();
    // An empty address still makes a header.
    let empty = encode_header("").unwrap();
    assert_eq!(empty.len() as u64, header_len(""));
    fs::write(&p, &empty).unwrap();
    assert_eq!(read_header(&p).unwrap().unwrap().address, "");
    // Cut inside the address: torn, not corrupt.
    fs::write(&p, &good[..good.len() - 1]).unwrap();
    assert_eq!(read_header(&p).unwrap(), None);
    // Another version.
    let mut v2 = good.clone();
    v2[4] = 2;
    fs::write(&p, &v2).unwrap();
    assert!(matches!(
        read_header(&p),
        Err(StoreError::Corrupt { offset: 0, .. })
    ));
    // A bad check.
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    fs::write(&p, &bad).unwrap();
    assert!(matches!(
        read_header(&p),
        Err(StoreError::Corrupt { offset: 0, .. })
    ));
    // An address that is not UTF-8 but whose check matches.
    let mut raw = b"H7LG".to_vec();
    raw.extend_from_slice(&1u16.to_le_bytes());
    raw.extend_from_slice(&2u16.to_le_bytes());
    raw.extend_from_slice(&[0xff, 0xfe]);
    let check = blake3::hash(&raw);
    raw.extend_from_slice(&check.as_bytes()[..4]);
    fs::write(&p, &raw).unwrap();
    assert!(matches!(
        read_header(&p),
        Err(StoreError::Corrupt { offset: 0, .. })
    ));
    // A folder in the way is an io error.
    let d = dir.path().join("dir.log");
    fs::create_dir(&d).unwrap();
    assert!(matches!(read_header(&d), Err(StoreError::Io(_))));
}

#[test]
fn checkpoint_sidecars_at_their_edges() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("t.idx");
    let cp = |seq, end| Checkpoint {
        seq,
        end,
        hash: Hash([seq as u8; 32]),
    };
    // Nothing to add: no file made.
    append_checkpoints(&p, &[]).unwrap();
    assert!(!p.exists());
    assert!(read_checkpoints(&p).unwrap().is_empty());
    append_checkpoints(&p, &[cp(2, 100), cp(4, 200)]).unwrap();
    let len = fs::metadata(&p).unwrap().len();
    assert_eq!(len, (IDX_HEADER_LEN + 2 * CHECKPOINT_LEN) as u64);
    // Records that do not rise are skipped, and the file is left alone.
    append_checkpoints(&p, &[cp(4, 200), cp(3, 300), cp(5, 150)]).unwrap();
    assert_eq!(fs::metadata(&p).unwrap().len(), len);
    // A file of another version is started over.
    fs::write(&p, b"H7IX\x02\x00\x00\x00").unwrap();
    assert!(read_checkpoints(&p).unwrap().is_empty());
    append_checkpoints(&p, &[cp(6, 600)]).unwrap();
    assert_eq!(read_checkpoints(&p).unwrap(), [cp(6, 600)]);
    // A header shorter than its 8 bytes has no records.
    fs::write(&p, b"H7I").unwrap();
    assert!(read_checkpoints(&p).unwrap().is_empty());
    // Picking: none fits, the last that fits, and a record round trip.
    let cps = [cp(2, 100), cp(4, 200), cp(6, 300)];
    assert_eq!(best_checkpoint(&cps, 1, u64::MAX), None);
    assert_eq!(best_checkpoint(&cps, 5, u64::MAX), Some(cp(4, 200)));
    assert_eq!(best_checkpoint(&cps, u64::MAX, 250), Some(cp(4, 200)));
    assert_eq!(best_checkpoint(&[], u64::MAX, u64::MAX), None);
    assert_eq!(Checkpoint::decode(&cp(9, 9).encode()), cp(9, 9));
    assert_eq!(
        cp(9, 9).start(),
        ChainStart {
            seq: 9,
            hash: Hash([9; 32])
        }
    );
    // A sidecar path that is a folder is an io error to read.
    let d = dir.path().join("d.idx");
    fs::create_dir(&d).unwrap();
    assert!(read_checkpoints(&d).is_err());
    assert!(append_checkpoints(&d, &[cp(1, 1)]).is_err());
}

#[test]
fn frame_constants_hold_together() {
    let a = addr(15);
    let e = entry(1, genesis_hash(&a), vec![]);
    let (f, h) = encode_frame(&e).unwrap();
    assert_eq!(f.len(), e.encode_to_vec().len() + FRAME_OVERHEAD);
    assert_eq!(h, hash_entry(&e));
    assert_eq!(frame::LOG_MAGIC, *b"H7LG");
    assert_eq!(frame::IDX_MAGIC, *b"H7IX");
}

// ---- atomic ----

#[test]
fn atomic_writes_of_nothing_and_of_new_files() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("empty");
    atomic::write(&p, b"").unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"");
    atomic::write_checked(&p, b"checked", || Ok(())).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"checked");
    atomic::write_keeping_mode(&p, b"", || Ok(())).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"");
    atomic::write_unsynced_keeping_mode(&dir.path().join("fresh"), b"f").unwrap();
    assert_eq!(names(dir.path()), ["empty", "fresh"]);
    // A refusal before the rename keeps the old file.
    let e = atomic::write_keeping_mode(&p, b"no", || Err(io::Error::other("refused"))).unwrap_err();
    assert_eq!(e.to_string(), "refused");
    assert_eq!(fs::read(&p).unwrap(), b"");
    assert_eq!(names(dir.path()), ["empty", "fresh"]);
}

#[test]
fn atomic_writes_into_a_missing_folder_fail_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("no").join("such").join("file");
    let e = atomic::write(&p, b"x").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    assert!(!atomic::is_disk_full(&e));
    assert_eq!(names(dir.path()), Vec::<String>::new());
    // Cleaning temps of a missing folder is a quiet no-op.
    atomic::remove_temps(&dir.path().join("missing"), |_| true);
    atomic::sync_dir(dir.path()).unwrap();
}

#[test]
fn temp_names_map_back_to_their_files() {
    assert_eq!(atomic::temp_of("a.1-2.tmp"), Some("a"));
    assert_eq!(atomic::temp_of("a.b.1-2.tmp"), Some("a.b"));
    for not in [
        "",
        ".tmp",
        "a.tmp",
        "a.1-2",
        "a.1-x.tmp",
        "a.x-1.tmp",
        "a.-.tmp",
        "a.12.tmp",
    ] {
        assert_eq!(atomic::temp_of(not), None, "{not:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    for n in ["a.1-2.tmp", "b.1-2.tmp", "a", "a.tmp"] {
        fs::write(dir.path().join(n), "").unwrap();
    }
    atomic::remove_temps(dir.path(), |name| name == "a");
    assert_eq!(names(dir.path()), ["a", "a.tmp", "b.1-2.tmp"]);
}

#[test]
fn disk_full_is_told_from_other_errors() {
    assert!(atomic::is_disk_full(&io::ErrorKind::StorageFull.into()));
    assert!(atomic::is_disk_full(&io::ErrorKind::QuotaExceeded.into()));
    #[cfg(not(windows))]
    assert!(atomic::is_disk_full(&io::Error::from_raw_os_error(28)));
    #[cfg(windows)]
    assert!(atomic::is_disk_full(&io::Error::from_raw_os_error(39)));
    assert!(!atomic::is_disk_full(&io::Error::from_raw_os_error(2)));
    assert!(!atomic::is_disk_full(&io::Error::other("full?")));
}

#[test]
fn replace_moves_a_file_and_fails_on_a_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    fs::write(&a, "1").unwrap();
    fs::write(&b, "2").unwrap();
    atomic::replace(&a, &b).unwrap();
    assert_eq!(fs::read_to_string(&b).unwrap(), "1");
    assert!(!a.exists());
    assert_eq!(
        atomic::replace(&a, &b).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

// ---- blob ----

#[test]
fn empty_blobs_are_stored_read_and_deduped() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &space()).unwrap();
    let h = b.put(b"").unwrap();
    assert_eq!(h, Hash::of(b""));
    assert!(b.has(&h));
    assert_eq!(b.get(&h).unwrap().unwrap(), Vec::<u8>::new());
    let src = dir.path().join("empty-src");
    fs::write(&src, b"").unwrap();
    assert_eq!(b.put_file(&src).unwrap(), h);
    assert_eq!(b.put(b"").unwrap(), h);
    assert!(fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
}

#[test]
fn put_file_of_a_blob_that_exists_keeps_it_and_leaves_no_temp() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &space()).unwrap();
    let h = b.put(b"same").unwrap();
    let src = dir.path().join("src");
    fs::write(&src, b"same").unwrap();
    assert_eq!(b.put_file(&src).unwrap(), h);
    // A truncated blob is written again by put_file too.
    fs::write(b.path_of(&h), b"sa").unwrap();
    assert_eq!(b.put_file(&src).unwrap(), h);
    assert_eq!(b.get(&h).unwrap().unwrap(), b"same");
    assert!(fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
    assert!(!b.has(&Hash([0; 32])));
}

#[test]
fn imported_spaces_are_keyed_by_path_text() {
    let a = BlobSpace::Imported("/a/b".into());
    let a2 = BlobSpace::Imported("/a/b/".into());
    assert_eq!(a.key_text(), "import:/a/b");
    assert_eq!(workspace_key(&a).len(), 32);
    assert_ne!(workspace_key(&a), workspace_key(&a2));
    let ws: BlobSpace = BlobSpace::Workspace("ws://o/n/w@rev1".parse().unwrap());
    assert!(!ws.key_text().contains("rev1"), "{}", ws.key_text());
    let dir = tempfile::tempdir().unwrap();
    let ba = BlobStore::open(dir.path(), &a).unwrap();
    let ba2 = BlobStore::open(dir.path(), &a2).unwrap();
    assert_ne!(ba.root(), ba2.root());
    assert_eq!(
        fs::read_to_string(ba.root().join("WORKSPACE")).unwrap(),
        "import:/a/b"
    );
}

#[test]
fn reopening_a_space_clears_stale_temps_but_keeps_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let h = {
        let b = BlobStore::open(dir.path(), &space()).unwrap();
        fs::write(b.root().join("tmp").join("1-1.tmp"), b"half").unwrap();
        fs::write(b.root().join("WORKSPACE.1-1.tmp"), b"half").unwrap();
        fs::write(b.root().join("other.1-1.tmp"), b"keep").unwrap();
        b.put(b"kept").unwrap()
    };
    let b = BlobStore::open(dir.path(), &space()).unwrap();
    assert!(fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
    assert!(!b.root().join("WORKSPACE.1-1.tmp").exists());
    assert!(b.root().join("other.1-1.tmp").exists());
    assert_eq!(b.get(&h).unwrap().unwrap(), b"kept");
}

// ---- index ----

#[test]
fn index_calls_with_nothing_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let ix = Index::open(&dir.path().join("index.redb")).unwrap();
    assert!(ix.was_created());
    ix.set_heads(&[]).unwrap();
    assert!(ix.threads_under("h7://o/", 0).unwrap().is_empty());
    assert!(ix.threads_under("", 10).unwrap().is_empty());
    assert_eq!(ix.thread("h7://o/n/thread/1").unwrap(), None);
    assert_eq!(ix.latest_snapshot("h7://o/n/thread/1").unwrap(), None);
    assert!(ix.snapshot_seqs("h7://o/n/thread/1").unwrap().is_empty());
    assert_eq!(ix.state("tree").unwrap(), None);
}

#[test]
fn empty_values_and_a_keep_of_zero() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.redb");
    let t = "h7://o/n/thread/1";
    {
        let ix = Index::open(&path).unwrap();
        ix.put_state("tree", b"").unwrap();
        assert_eq!(ix.state("tree").unwrap(), Some(Vec::new()));
        for seq in 1..=3 {
            let snap = Snapshot {
                seq,
                hash: Hash([seq as u8; 32]),
                state: Vec::new(),
            };
            // keep 0 is read as keep 1.
            ix.put_snapshot(t, &snap, 0).unwrap();
        }
        assert_eq!(ix.snapshot_seqs(t).unwrap(), [3]);
        let last = ix.latest_snapshot(t).unwrap().unwrap();
        assert_eq!((last.seq, last.state.len()), (3, 0));
        ix.set_heads(&[ThreadRow {
            address: t.into(),
            head_seq: 0,
            head_hash: Hash([0; 32]),
            updated_ms: 0,
        }])
        .unwrap();
    }
    let ix = Index::open(&path).unwrap();
    assert!(!ix.was_created(), "a stored head, even #0");
    assert_eq!(ix.thread(t).unwrap().unwrap().head_seq, 0);
    assert_eq!(ix.threads_under(t, 5).unwrap().len(), 1);
    assert_eq!(ix.state("tree").unwrap(), Some(Vec::new()));
}

#[test]
fn threads_under_stops_at_the_limit_and_at_the_prefix_end() {
    let dir = tempfile::tempdir().unwrap();
    let ix = Index::open(&dir.path().join("index.redb")).unwrap();
    let row = |a: &str| ThreadRow {
        address: a.into(),
        head_seq: 1,
        head_hash: Hash([1; 32]),
        updated_ms: 1,
    };
    ix.set_heads(&[
        row("h7://o/n/thread/1"),
        row("h7://o/n/thread/1/agent/a"),
        row("h7://o/n/thread/1/agent/b"),
        row("h7://o/n/thread/10"),
        row("h7://p/n/thread/1"),
    ])
    .unwrap();
    let got = |p: &str, n| {
        ix.threads_under(p, n)
            .unwrap()
            .into_iter()
            .map(|r| r.address)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        got("h7://o/n/thread/1", 2),
        ["h7://o/n/thread/1", "h7://o/n/thread/1/agent/a"]
    );
    assert_eq!(got("h7://o/n/thread/1", 1), ["h7://o/n/thread/1"]);
    assert_eq!(got("h7://o/", 10).len(), 4);
    assert_eq!(got("h7://o/n/thread/2", 10), Vec::<String>::new());
    assert_eq!(got("h7://o/n/thread/1/agent/", 10).len(), 2);
}

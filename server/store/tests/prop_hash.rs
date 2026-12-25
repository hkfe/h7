#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_store::frame::*;
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, hash_entry};
use proptest::prelude::*;

fn genesis() -> ChainStart {
    ChainStart::genesis(&"h7://o/n/thread/1".parse::<Address>().unwrap())
}

fn chain(payloads: &[Vec<u8>]) -> Vec<LogEntry> {
    let mut prev = genesis().hash;
    payloads
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let e = LogEntry {
                seq: i as u64 + 1,
                prev_hash: prev,
                time_ms: i as u64,
                cause: None,
                actor: "h7://o/n/thread/1".parse().unwrap(),
                kind: "k".into(),
                taint: (i % 2) as u32,
                payload: Bytes::from(p.clone()),
            };
            prev = hash_entry(&e);
            e
        })
        .collect()
}

fn bytes_of(entries: &[LogEntry]) -> (Vec<u8>, Vec<u64>) {
    let (mut data, mut ends) = (Vec::new(), Vec::new());
    for e in entries {
        data.extend_from_slice(&encode_frame(e).unwrap().0);
        ends.push(data.len() as u64);
    }
    (data, ends)
}

fn payloads() -> impl Strategy<Value = Vec<Vec<u8>>> {
    prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 1..20)
}

proptest! {
    #[test]
    fn round_trip(ps in payloads()) {
        let entries = chain(&ps);
        let (data, _) = bytes_of(&entries);
        let scan = scan_bytes(Path::new("p"), &data, 0, genesis(), Some(0)).unwrap();
        prop_assert_eq!(scan.head.seq, entries.len() as u64);
        prop_assert_eq!(scan.head.hash, hash_entry(entries.last().unwrap()));
        prop_assert_eq!(scan.end, data.len() as u64);
        prop_assert!(!scan.torn);
        prop_assert_eq!(verify_stored(genesis(), &scan.entries).unwrap(), scan.head);
        let got: Vec<LogEntry> = scan.entries.into_iter().map(|s| s.entry).collect();
        prop_assert_eq!(got, entries);
    }

    #[test]
    fn any_flipped_byte_is_never_read_as_the_full_log(ps in payloads(), at in any::<prop::sample::Index>(), x in 1u8..=255) {
        let entries = chain(&ps);
        let (mut data, _) = bytes_of(&entries);
        let i = at.index(data.len());
        data[i] ^= x;
        match scan_bytes(Path::new("p"), &data, 0, genesis(), None) {
            Err(_) => {}
            Ok(scan) => prop_assert!(scan.head.seq < entries.len() as u64),
        }
    }

    #[test]
    fn truncation_keeps_whole_frames_only(ps in payloads(), at in any::<prop::sample::Index>()) {
        let entries = chain(&ps);
        let (data, ends) = bytes_of(&entries);
        let cut = at.index(data.len() + 1);
        let scan = scan_bytes(Path::new("p"), &data[..cut], 0, genesis(), None).unwrap();
        let whole = ends.iter().filter(|&&e| e as usize <= cut).count() as u64;
        prop_assert_eq!(scan.head.seq, whole);
        prop_assert_eq!(scan.torn, cut != 0 && !ends.contains(&(cut as u64)));
    }

    #[test]
    fn verify_chain_catches_any_change_but_the_last_payload(ps in payloads(), at in any::<prop::sample::Index>(), x in 1u8..=255) {
        let entries = chain(&ps);
        prop_assert!(verify_chain(genesis(), &entries).is_ok());
        prop_assume!(entries.len() >= 2);
        let k = at.index(entries.len() - 1);
        let mut bad = entries.clone();
        let mut changed = bad[k].payload.to_vec();
        changed.push(x);
        bad[k].payload = Bytes::from(changed);
        prop_assert!(verify_chain(genesis(), &bad).is_err());
    }

    #[test]
    fn scanning_from_any_frame_boundary_agrees_with_a_full_scan(ps in payloads(), at in any::<prop::sample::Index>()) {
        let entries = chain(&ps);
        let (data, ends) = bytes_of(&entries);
        let full = scan_bytes(Path::new("p"), &data, 0, genesis(), None).unwrap();
        let k = at.index(ends.len());
        let start = ChainStart { seq: k as u64 + 1, hash: hash_entry(&entries[k]) };
        let from = ends[k];
        let part = scan_bytes(Path::new("p"), &data[from as usize..], from, start, None).unwrap();
        prop_assert_eq!(part.head, full.head);
        prop_assert_eq!(part.end, full.end);
    }

    #[test]
    fn checkpoint_records_round_trip(seq in any::<u64>(), end in any::<u64>(), hash in any::<[u8; 32]>()) {
        let cp = Checkpoint { seq, end, hash: Hash(hash) };
        prop_assert_eq!(Checkpoint::decode(&cp.encode()), cp);
    }

    #[test]
    fn a_half_flushed_tail_is_torn_at_the_frame_it_starts_in(ps in payloads(), at in any::<prop::sample::Index>()) {
        let entries = chain(&ps);
        let (mut data, ends) = bytes_of(&entries);
        let k = at.index(entries.len());
        let start = if k == 0 { 0 } else { ends[k - 1] as usize };
        data[start + 8..].fill(0);
        let scan = scan_bytes(Path::new("p"), &data, 0, genesis(), None).unwrap();
        prop_assert!(scan.torn);
        prop_assert_eq!((scan.head.seq, scan.end), (k as u64, start as u64));
    }
}

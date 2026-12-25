//! Thread logs (Task 7).

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::kernel::hash_entry;

    fn entry(seq: u64, prev: Hash) -> LogEntry {
        LogEntry {
            seq,
            prev_hash: prev,
            time_ms: 5,
            cause: None,
            actor: "h7://o/n/user/1".parse().unwrap(),
            kind: "k".into(),
            taint: 0,
            payload: Bytes::from(vec![seq as u8]),
        }
    }

    #[tokio::test]
    async fn a_new_log_is_written_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let o = LogOptions { sync_window: Duration::from_secs(3600), max_tail_bytes: 1 << 20, checkpoint_every: 2 };
        let s = LogStore::open(dir.path(), o).unwrap();
        let a: Address = "h7://o/n/thread/1".parse().unwrap();
        let g = genesis_hash(&a);
        assert!(matches!(s.write_new_log(&a, vec![entry(2, g)]).await, Err(StoreError::BadChain { seq: 1 })));
        assert!(matches!(s.write_new_log(&a, vec![entry(1, Hash([0; 32]))]).await, Err(StoreError::BadChain { seq: 1 })));
        assert!(!s.path_for(&a).exists());
        assert_eq!(s.write_new_log(&a, vec![]).await.unwrap(), Appended { seq: 0, hash: g });
        let e1 = entry(1, g);
        let e2 = entry(2, hash_entry(&e1));
        let e3 = entry(3, hash_entry(&e2));
        let got = s.write_new_log(&a, vec![e1.clone(), e2, e3.clone()]).await.unwrap();
        assert_eq!(got, Appended { seq: 3, hash: hash_entry(&e3) });
        assert!(matches!(s.write_new_log(&a, vec![e1]).await, Err(StoreError::NotEmpty { .. })));
        assert_eq!(s.durable_head(&a).await.unwrap(), (3, hash_entry(&e3)));
        assert_eq!(s.append(&a, NewEntry::new(a.clone(), "k", Bytes::new())).await.unwrap().seq, 4);
        let v = s.view(&a, 2).await.unwrap().unwrap();
        assert_eq!(v.tail.iter().map(|e| e.entry.seq).collect::<Vec<_>>(), [4]);
        assert_eq!(v.tail[0].hash, Hash::of(&v.tail[0].raw));
        assert_eq!(v.mark, None, "#2 is in the file, not the tail");
        assert_eq!((v.head.seq, v.durable.seq, v.first), (4, 3, frame::header_len(&a.to_string())));
        assert_eq!(frame::read_checkpoints(&v.idx).unwrap().len(), 1, "#2");
        s.flush(&a).await.unwrap();
        assert_eq!(s.verify(&a).await.unwrap().0, 4);
        assert!(s.view(&"h7://o/n/thread/2".parse().unwrap(), 0).await.unwrap().is_none());
        let names: Vec<String> =
            std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    }
}

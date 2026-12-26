#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_gateway::logsub::{LogFilter, LogSub, check_marks};
use h7_kernel::{Address, Hash, LogEntry};
use h7_statetree::image::Mark;
use h7_statetree::source::MemSource;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

const T1: &str = "h7://you/laptop/thread/1";

fn kinds(page: &h7_gateway::logsub::LogPage) -> Vec<String> {
    page.entries
        .iter()
        .map(|b| LogEntry::decode(b).unwrap().kind)
        .collect()
}

#[tokio::test]
async fn pages_from_the_start_and_then_waits() {
    let src = MemSource::new();
    for i in 0..5u64 {
        src.append(&a(T1), "said", format!("{i}"), i);
    }
    let mut sub = LogSub::new(a(T1), None, Arc::new(LogFilter::new(&[])), src.clone(), 2);
    let p1 = sub.next().await.unwrap().unwrap();
    assert_eq!(
        (p1.entries.len(), p1.head.seq, p1.live, p1.reset),
        (2, 2, false, false)
    );
    let p2 = sub.next().await.unwrap().unwrap();
    let p3 = sub.next().await.unwrap().unwrap();
    assert_eq!((p2.head.seq, p3.head.seq, p3.live), (4, 5, true));
    assert_eq!(sub.next().await.unwrap(), None);
    src.append(&a(T1), "said", "more", 9);
    assert_eq!(sub.next().await.unwrap().unwrap().head.seq, 6);
}

#[tokio::test]
async fn server_only_kinds_are_skipped_but_the_head_moves() {
    let src = MemSource::new();
    src.append(&a(T1), "said", "hi", 1);
    src.append(&a(T1), "vault.key_rotated", "secret-ish", 2);
    let last = src.append(&a(T1), "said", "bye", 3);
    let mut sub = LogSub::new(
        a(T1),
        None,
        Arc::new(LogFilter::new(&["vault.key_rotated"])),
        src.clone(),
        10,
    );
    let p = sub.next().await.unwrap().unwrap();
    assert_eq!(kinds(&p), vec!["said", "said"]);
    assert_eq!(p.head, last);
    assert_eq!(sub.have(), last);
}

#[tokio::test]
async fn resuming_from_a_mark_sends_only_the_rest_and_a_bad_mark_resets() {
    let src = MemSource::new();
    let m1 = src.append(&a(T1), "said", "a", 1);
    src.append(&a(T1), "said", "b", 2);
    let mut sub = LogSub::new(
        a(T1),
        Some(m1),
        Arc::new(LogFilter::new(&[])),
        src.clone(),
        10,
    );
    assert_eq!(sub.next().await.unwrap().unwrap().entries.len(), 1);
    let bad = Mark {
        seq: 1,
        hash: Hash([9; 32]),
    };
    let mut sub = LogSub::new(
        a(T1),
        Some(bad),
        Arc::new(LogFilter::new(&[])),
        src.clone(),
        10,
    );
    let reset = sub.next().await.unwrap().unwrap();
    assert!(reset.reset && reset.entries.is_empty());
    assert_eq!(
        sub.next().await.unwrap().unwrap().entries.len(),
        2,
        "again from #1"
    );
}

#[tokio::test]
async fn check_marks_keeps_only_marks_on_the_chain() {
    let src = MemSource::new();
    let m1 = src.append(&a(T1), "said", "a", 1);
    let t2 = a("h7://you/laptop/thread/2");
    let marks = vec![
        (a(T1), m1),
        (
            a(T1),
            Mark {
                seq: 1,
                hash: Hash([1; 32]),
            },
        ),
        (
            t2.clone(),
            Mark {
                seq: 4,
                hash: Hash([4; 32]),
            },
        ),
        (t2.clone(), Mark::genesis(&t2)),
    ];
    let ok = check_marks(&*src, &marks).await;
    assert!(ok.contains(&(a(T1), m1)) && ok.contains(&(t2.clone(), Mark::genesis(&t2))));
    assert!(
        !ok.contains(&(
            a(T1),
            Mark {
                seq: 1,
                hash: Hash([1; 32])
            }
        )),
        "same seq, wrong hash"
    );
    assert_eq!(ok.len(), 2);
}

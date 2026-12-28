#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_gateway::GatewayError;
use h7_gateway::logsub::{LogFilter, LogSub, MAX_MARKS, check_marks};
use h7_kernel::{Address, Hash, LogEntry};
use h7_statetree::TreeError;
use h7_statetree::image::Mark;
use h7_statetree::source::{EntrySource, Page};
use h7_statetree::testing::fake_entry_source;
use h7_statetree::traits::BoxFuture;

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

fn seqs(page: &h7_gateway::logsub::LogPage) -> Vec<u64> {
    page.entries
        .iter()
        .map(|b| LogEntry::decode(b).unwrap().seq)
        .collect()
}

/// A source whose every read fails with text that names a server path.
struct Broken;

const LEAK: &str = "corrupt frame in /home/someone/.h7/store/t1.log";

impl EntrySource for Broken {
    fn catch_up<'a>(
        &'a self,
        _thread: &'a Address,
        _have: Mark,
        _max: usize,
    ) -> BoxFuture<'a, Result<Page, TreeError>> {
        Box::pin(async { Err(TreeError::Source(LEAK.to_owned())) })
    }

    fn head<'a>(&'a self, _thread: &'a Address) -> BoxFuture<'a, Result<Mark, TreeError>> {
        Box::pin(async { Err(TreeError::Source(LEAK.to_owned())) })
    }
}

#[tokio::test]
async fn pages_from_the_start_and_then_waits() {
    let src = fake_entry_source();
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
    assert_eq!(
        (seqs(&p1), seqs(&p2), seqs(&p3)),
        (vec![1, 2], vec![3, 4], vec![5])
    );
    assert_eq!(sub.next().await.unwrap(), None);
    src.append(&a(T1), "said", "more", 9);
    assert_eq!(sub.next().await.unwrap().unwrap().head.seq, 6);
}

#[tokio::test]
async fn server_only_kinds_are_skipped_but_the_head_moves() {
    let src = fake_entry_source();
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
    let src = fake_entry_source();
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
    assert!(!reset.live, "Task 17 re-dirties the sub only on !live");
    assert_eq!(reset.head, Mark::genesis(&a(T1)));
    assert_eq!(sub.have(), Mark::genesis(&a(T1)));
    let again = sub.next().await.unwrap().unwrap();
    assert_eq!(seqs(&again), vec![1, 2], "again from #1");
    assert!(again.live && !again.reset);
}

#[tokio::test]
async fn a_mark_past_the_head_resets() {
    let src = fake_entry_source();
    src.append(&a(T1), "said", "a", 1);
    src.append(&a(T1), "said", "b", 2);
    let ahead = Mark {
        seq: 9,
        hash: Hash([9; 32]),
    };
    let mut sub = LogSub::new(
        a(T1),
        Some(ahead),
        Arc::new(LogFilter::new(&[])),
        src.clone(),
        10,
    );
    let reset = sub.next().await.unwrap().unwrap();
    assert!(reset.reset && !reset.live && reset.entries.is_empty());
    assert_eq!(sub.have(), Mark::genesis(&a(T1)));
    assert_eq!(seqs(&sub.next().await.unwrap().unwrap()), vec![1, 2]);
}

#[tokio::test]
async fn a_page_of_only_server_only_entries_is_empty_but_moves_the_head() {
    let src = fake_entry_source();
    src.append(&a(T1), "said", "hi", 1);
    src.append(&a(T1), "vault.key_rotated", "x", 2);
    let last = src.append(&a(T1), "vault.key_rotated", "y", 3);
    let mut sub = LogSub::new(
        a(T1),
        None,
        Arc::new(LogFilter::new(&["vault.key_rotated"])),
        src.clone(),
        1,
    );
    assert_eq!(seqs(&sub.next().await.unwrap().unwrap()), vec![1]);
    let p2 = sub.next().await.unwrap().unwrap();
    assert!(p2.entries.is_empty() && !p2.reset && !p2.live);
    assert_eq!(p2.head.seq, 2);
    let p3 = sub.next().await.unwrap().unwrap();
    assert!(p3.entries.is_empty() && p3.live);
    assert_eq!((p3.head, sub.have()), (last, last));
    assert_eq!(sub.next().await.unwrap(), None);
}

#[tokio::test]
async fn a_page_size_of_zero_reads_one_entry() {
    let src = fake_entry_source();
    src.append(&a(T1), "said", "a", 1);
    src.append(&a(T1), "said", "b", 2);
    let mut sub = LogSub::new(a(T1), None, Arc::new(LogFilter::new(&[])), src.clone(), 0);
    let p1 = sub.next().await.unwrap().unwrap();
    assert_eq!((seqs(&p1), p1.live), (vec![1], false));
    let p2 = sub.next().await.unwrap().unwrap();
    assert_eq!((seqs(&p2), p2.live), (vec![2], true));
}

#[tokio::test]
async fn a_store_error_is_session_failed_without_the_store_text() {
    let mut sub = LogSub::new(
        a(T1),
        None,
        Arc::new(LogFilter::new(&[])),
        Arc::new(Broken),
        10,
    );
    let err = sub.next().await.unwrap_err();
    let GatewayError::SessionFailed(msg) = &err else {
        panic!("want SessionFailed, got {err:?}");
    };
    assert!(msg.contains(T1), "names the thread: {msg}");
    assert!(
        !err.to_string().contains("/home/") && !msg.contains("corrupt"),
        "no store text to clients: {err}"
    );
    assert_eq!(sub.have(), Mark::genesis(&a(T1)), "have is unchanged");
}

#[tokio::test]
async fn check_marks_keeps_only_marks_on_the_chain() {
    let src = fake_entry_source();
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

#[tokio::test]
async fn check_marks_drops_marks_when_the_store_fails() {
    let marks = vec![(a(T1), Mark::genesis(&a(T1)))];
    assert!(check_marks(&Broken, &marks).await.is_empty());
}

#[tokio::test]
async fn check_marks_reads_at_most_max_marks() {
    let src = fake_entry_source();
    let m1 = src.append(&a(T1), "said", "a", 1);
    let mut marks = vec![(a(T1), Mark::genesis(&a(T1))); MAX_MARKS];
    marks.push((a(T1), m1));
    let ok = check_marks(&*src, &marks).await;
    assert!(ok.contains(&(a(T1), Mark::genesis(&a(T1)))));
    assert!(!ok.contains(&(a(T1), m1)), "marks past the cap reset");
}

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_store::search::*;

const HEAP: usize = 15_000_000;

fn doc(thread: &str, seq: u64, text: &str) -> SearchDoc {
    SearchDoc {
        thread: thread.into(),
        seq,
        kind: "user".into(),
        text: text.into(),
    }
}

#[test]
fn committed_docs_are_found_and_uncommitted_are_not() {
    let s = TantivySearch::in_memory(HEAP).unwrap();
    s.add(&[
        doc("h7://o/n/thread/1", 1, "the quick brown fox"),
        doc("h7://o/n/thread/2", 4, "lazy dog"),
    ])
    .unwrap();
    assert!(s.search("fox", None, 10).unwrap().is_empty());
    s.commit().unwrap();
    let hits = s.search("fox", None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].thread.as_str(), hits[0].seq, hits[0].kind.as_str()),
        ("h7://o/n/thread/1", 1, "user")
    );
    assert!(hits[0].score > 0.0);
}

#[test]
fn thread_filter_limit_and_odd_queries() {
    let s = TantivySearch::in_memory(HEAP).unwrap();
    s.add(&[
        doc("a", 1, "build failed"),
        doc("b", 2, "build passed"),
        doc("a", 3, "build again"),
    ])
    .unwrap();
    s.commit().unwrap();
    assert_eq!(s.search("build", None, 10).unwrap().len(), 3);
    assert_eq!(s.search("build", Some("a"), 10).unwrap().len(), 2);
    assert_eq!(s.search("build", None, 1).unwrap().len(), 1);
    assert!(s.search("build", None, 0).unwrap().is_empty());
    assert!(s.search("   ", None, 10).unwrap().is_empty());
    s.search("build AND (\"unclosed", None, 10).unwrap();
}

#[test]
fn delete_thread_removes_its_docs() {
    let s = TantivySearch::in_memory(HEAP).unwrap();
    s.add(&[doc("a", 1, "alpha"), doc("b", 1, "alpha")])
        .unwrap();
    s.commit().unwrap();
    s.delete_thread("a").unwrap();
    s.commit().unwrap();
    let hits = s.search("alpha", None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].thread, "b");
}

#[test]
fn on_disk_index_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    {
        let s = TantivySearch::open(&dir.path().join("search"), HEAP).unwrap();
        s.add(&[doc("a", 9, "persisted words")]).unwrap();
        s.commit().unwrap();
    }
    let s = TantivySearch::open(&dir.path().join("search"), HEAP).unwrap();
    assert_eq!(s.search("persisted", None, 10).unwrap()[0].seq, 9);
}

#[test]
fn null_search_accepts_everything_and_finds_nothing() {
    let s: &dyn SearchIndex = &NullSearch;
    s.add(&[doc("a", 1, "x")]).unwrap();
    s.commit().unwrap();
    s.delete_thread("a").unwrap();
    assert!(s.search("x", None, 10).unwrap().is_empty());
}

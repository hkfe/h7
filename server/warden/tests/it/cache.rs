#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_warden::SenderCache;

type Cache<V> = SenderCache<(u8, &'static str), V>;

#[test]
fn a_sender_finds_what_it_presented() {
    let c: Cache<u32> = SenderCache::new(4, 4);
    assert!(c.insert(&(0, "a"), 1, Arc::new(10)));
    assert_eq!(c.get(&(0, "a"), 1).as_deref(), Some(&10));
    assert!(c.get(&(0, "a"), 2).is_none());
}

#[test]
fn another_sender_or_another_link_cannot_use_it() {
    let c: Cache<u32> = SenderCache::new(4, 4);
    c.insert(&(0, "a"), 1, Arc::new(10));
    assert!(c.get(&(0, "b"), 1).is_none());
    assert!(
        c.get(&(1, "a"), 1).is_none(),
        "same address on another link"
    );
}

#[test]
fn each_sender_keeps_its_newest_entries() {
    let c: Cache<u8> = SenderCache::new(4, 2);
    for k in 1..=3u8 {
        c.insert(&(0, "a"), u64::from(k), Arc::new(k));
    }
    assert!(c.get(&(0, "a"), 1).is_none());
    assert!(c.get(&(0, "a"), 2).is_some() && c.get(&(0, "a"), 3).is_some());
    assert_eq!(c.len(), 2);
}

#[test]
fn the_least_recently_used_sender_is_dropped() {
    let c: Cache<u8> = SenderCache::new(2, 4);
    c.insert(&(0, "a"), 1, Arc::new(1));
    c.insert(&(0, "b"), 1, Arc::new(2));
    assert!(c.get(&(0, "a"), 1).is_some());
    c.insert(&(0, "c"), 1, Arc::new(3));
    assert!(c.get(&(0, "b"), 1).is_none(), "b was least recently used");
    assert!(c.get(&(0, "a"), 1).is_some() && c.get(&(0, "c"), 1).is_some());
}

#[test]
fn forgetting_a_sender_or_a_link_drops_its_entries() {
    let c: Cache<u8> = SenderCache::new(4, 4);
    c.insert(&(0, "a"), 1, Arc::new(1));
    c.insert(&(1, "a"), 1, Arc::new(1));
    c.insert(&(1, "b"), 1, Arc::new(1));
    c.forget_sender(&(0, "a"));
    assert_eq!(c.len(), 2);
    c.retain_senders(|(link, _)| *link != 1);
    assert!(c.is_empty());
}

#[test]
fn a_colliding_key_keeps_the_first_value() {
    let c: Cache<u8> = SenderCache::new(4, 4);
    assert!(c.insert(&(0, "a"), 1, Arc::new(1)));
    assert!(!c.insert(&(0, "a"), 1, Arc::new(2)));
    assert_eq!(c.len(), 1);
    assert_eq!(c.get(&(0, "a"), 1).as_deref(), Some(&1));
}

#[test]
fn zero_bounds_clamp_to_one() {
    let c: Cache<u8> = SenderCache::new(0, 0);
    assert!(c.insert(&(0, "a"), 1, Arc::new(1)));
    assert_eq!(c.get(&(0, "a"), 1).as_deref(), Some(&1));
    c.insert(&(0, "a"), 2, Arc::new(2));
    assert!(c.get(&(0, "a"), 1).is_none(), "one entry per sender");
    c.insert(&(0, "b"), 1, Arc::new(3));
    assert!(c.get(&(0, "a"), 2).is_none(), "one sender");
    assert_eq!(c.len(), 1);
}

#[test]
fn a_miss_never_creates_a_slot() {
    let c: Cache<u8> = SenderCache::new(1, 4);
    c.insert(&(0, "a"), 1, Arc::new(1));
    assert!(c.get(&(0, "b"), 1).is_none());
    assert!(
        c.get(&(0, "a"), 1).is_some(),
        "a miss by another sender must not evict a"
    );
}

#[test]
fn the_cache_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SenderCache<(u8, String), u64>>();
}

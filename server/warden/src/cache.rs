//! Verified grants cached per sender: a grant reference only works for
//! the sender (address on one link) that presented the full token.
//! Bounded in senders and in entries per sender, least recently used out
//! first (`lru`).

use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lru::LruCache;

/// Bounded map from sender to its cached values, keyed by a u64 grant
/// reference. No `Debug`: the values are verified grants.
pub struct SenderCache<S: Eq + Hash, V> {
    per_sender: NonZeroUsize,
    inner: Mutex<LruCache<S, LruCache<u64, Arc<V>>>>,
}

fn at_least_one(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap_or(NonZeroUsize::MIN)
}

impl<S: Eq + Hash + Clone, V> SenderCache<S, V> {
    pub fn new(senders: usize, per_sender: usize) -> SenderCache<S, V> {
        SenderCache {
            per_sender: at_least_one(per_sender),
            inner: Mutex::new(LruCache::new(at_least_one(senders))),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LruCache<S, LruCache<u64, Arc<V>>>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, sender: &S, key: u64) -> Option<Arc<V>> {
        self.lock().get_mut(sender)?.get(&key).cloned()
    }

    /// Keeps the first value when `key` is already there (a reference collision
    /// among one sender's tokens); returns false then.
    pub fn insert(&self, sender: &S, key: u64, value: Arc<V>) -> bool {
        let per_sender = self.per_sender;
        let mut inner = self.lock();
        let slot = inner.get_or_insert_mut(sender.clone(), || LruCache::new(per_sender));
        if slot.contains(&key) {
            slot.promote(&key);
            return false;
        }
        slot.put(key, value);
        true
    }

    pub fn forget_sender(&self, sender: &S) {
        self.lock().pop(sender);
    }

    /// Drops every sender for which `keep` returns false (all senders of
    /// a closed link). `keep` runs under the cache lock, so it must not
    /// use this cache.
    pub fn retain_senders(&self, mut keep: impl FnMut(&S) -> bool) {
        let mut inner = self.lock();
        let gone: Vec<S> = inner
            .iter()
            .map(|(s, _)| s)
            .filter(|s| !keep(s))
            .cloned()
            .collect();
        for s in gone {
            inner.pop(&s);
        }
    }

    pub fn len(&self) -> usize {
        self.lock().iter().map(|(_, slot)| slot.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

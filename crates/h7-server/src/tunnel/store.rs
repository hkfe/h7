//! Plugin and mailbox inboxes (`plugin:<name>`, `box:<scope>/<name>/<to>`),
//! persisted to `<home>/tunnel/inboxes.json` so they outlive a reload and a
//! restart. Writes are atomic (a temporary file renamed over the old one) and
//! coalesced: at most one every [`WRITE_DELAY`].
//!
//! Waiting for a message needs no polling: [`TunnelStore::changes`] moves
//! whenever any inbox gets a message.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_protocol::tunnel::{Envelope, INBOX_MESSAGES, StoredEnvelope};
use tokio::sync::watch;
use tracing::instrument::WithSubscriber;

use super::TunnelError;

/// The longest a change waits before it is written.
pub const WRITE_DELAY: Duration = Duration::from_millis(200);

type Inboxes = BTreeMap<String, Vec<StoredEnvelope>>;

#[derive(Clone)]
pub struct TunnelStore {
    inner: Arc<Inner>,
}

struct Inner {
    /// `None`: kept in memory only.
    path: Option<PathBuf>,
    inboxes: Mutex<Inboxes>,
    /// Bumped on every new message.
    changes: watch::Sender<u64>,
    /// A write is scheduled.
    scheduled: AtomicBool,
}

impl TunnelStore {
    /// The store at `path`, with what an earlier run left there.
    pub fn open(path: Option<PathBuf>) -> Self {
        let inboxes = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| match serde_json::from_slice::<Inboxes>(&bytes) {
                Ok(inboxes) => Some(inboxes),
                Err(error) => {
                    tracing::warn!(%error, "tunnel inboxes file unreadable; starting empty");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Inner {
                path,
                inboxes: Mutex::new(inboxes),
                changes: watch::channel(0).0,
                scheduled: AtomicBool::new(false),
            }),
        }
    }

    /// A store that is never written.
    pub fn in_memory() -> Self {
        Self::open(None)
    }

    fn lock(&self) -> MutexGuard<'_, Inboxes> {
        self.inner
            .inboxes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves whenever an inbox gets a message.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }

    /// Adds `envelope` to the inbox of `address`. A full inbox drops its
    /// oldest read message; full of unread ones it refuses.
    pub fn push(&self, address: &str, envelope: Envelope) -> Result<(), TunnelError> {
        {
            let mut inboxes = self.lock();
            let inbox = inboxes.entry(address.to_owned()).or_default();
            make_room(inbox, address)?;
            inbox.push(StoredEnvelope {
                envelope,
                read: false,
                answered: false,
            });
        }
        self.inner.changes.send_modify(|n| *n = n.wrapping_add(1));
        self.schedule_write();
        Ok(())
    }

    /// Up to `limit` messages of `address`, oldest first (unread only if
    /// `unread_only`), marked read unless `mark_read` is false. Each is
    /// returned as it was before this call.
    pub fn list(
        &self,
        address: &str,
        unread_only: bool,
        limit: usize,
        mark_read: bool,
    ) -> Vec<StoredEnvelope> {
        let mut changed = false;
        let found = {
            let mut inboxes = self.lock();
            let Some(inbox) = inboxes.get_mut(address) else {
                return Vec::new();
            };
            let mut found = Vec::new();
            for stored in inbox.iter_mut().filter(|s| !unread_only || !s.read) {
                if found.len() >= limit {
                    break;
                }
                found.push(stored.clone());
                if mark_read && !stored.read {
                    stored.read = true;
                    changed = true;
                }
            }
            found
        };
        if changed {
            self.schedule_write();
        }
        found
    }

    /// The oldest unread message of `address` that `pick` selects, marked read.
    pub fn next_unread(
        &self,
        address: &str,
        mut pick: impl FnMut(&Envelope) -> bool,
    ) -> Option<Envelope> {
        let found = {
            let mut inboxes = self.lock();
            let stored = inboxes
                .get_mut(address)?
                .iter_mut()
                .find(|s| !s.read && pick(&s.envelope))?;
            stored.read = true;
            stored.envelope.clone()
        };
        self.schedule_write();
        Some(found)
    }

    /// Removes and returns the messages of `address` that `pick` selects, oldest first.
    pub fn take(
        &self,
        address: &str,
        mut pick: impl FnMut(&StoredEnvelope) -> bool,
    ) -> Vec<StoredEnvelope> {
        let taken = {
            let mut inboxes = self.lock();
            let Some(inbox) = inboxes.get_mut(address) else {
                return Vec::new();
            };
            let mut taken = Vec::new();
            inbox.retain(|stored| {
                if pick(stored) {
                    taken.push(stored.clone());
                    false
                } else {
                    true
                }
            });
            if inbox.is_empty() {
                inboxes.remove(address);
            }
            taken
        };
        if !taken.is_empty() {
            self.schedule_write();
        }
        taken
    }

    pub fn count(&self, address: &str, unread_only: bool) -> usize {
        self.lock().get(address).map_or(0, |inbox| {
            inbox.iter().filter(|s| !unread_only || !s.read).count()
        })
    }

    pub fn find(&self, address: &str, id: &str) -> Option<Envelope> {
        self.lock()
            .get(address)?
            .iter()
            .find(|s| s.envelope.id == id)
            .map(|s| s.envelope.clone())
    }

    pub fn mark_answered(&self, address: &str, id: &str) {
        let changed = {
            let mut inboxes = self.lock();
            match inboxes
                .get_mut(address)
                .and_then(|inbox| inbox.iter_mut().find(|s| s.envelope.id == id))
            {
                Some(stored) => {
                    stored.answered = true;
                    true
                }
                None => false,
            }
        };
        if changed {
            self.schedule_write();
        }
    }

    /// Writes soon, once, whatever else changes meanwhile. Without a runtime
    /// (a synchronous caller) it writes now.
    fn schedule_write(&self) {
        if self.inner.path.is_none() || self.inner.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let store = self.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(
                    async move {
                        tokio::time::sleep(WRITE_DELAY).await;
                        store.inner.scheduled.store(false, Ordering::Release);
                        let snapshot = store.serialized();
                        if let Some(path) = store.inner.path.clone() {
                            let written =
                                tokio::task::spawn_blocking(move || write_atomic(&path, &snapshot))
                                    .await;
                            if let Ok(Err(error)) = written {
                                tracing::warn!(%error, "cannot write the tunnel inboxes");
                            }
                        }
                    }
                    .with_current_subscriber(),
                );
            }
            Err(_) => {
                self.inner.scheduled.store(false, Ordering::Release);
                self.flush();
            }
        }
    }

    fn serialized(&self) -> Vec<u8> {
        serde_json::to_vec(&*self.lock()).unwrap_or_default()
    }

    /// Writes now.
    pub fn flush(&self) {
        if let Some(path) = &self.inner.path
            && let Err(error) = write_atomic(path, &self.serialized())
        {
            tracing::warn!(%error, "cannot write the tunnel inboxes");
        }
    }
}

fn make_room(inbox: &mut Vec<StoredEnvelope>, address: &str) -> Result<(), TunnelError> {
    while inbox.len() >= INBOX_MESSAGES {
        match inbox.iter().position(|s| s.read) {
            Some(index) => {
                inbox.remove(index);
            }
            None => {
                return Err(TunnelError::Limit(format!(
                    "the inbox of {address} is full ({INBOX_MESSAGES} unread messages)"
                )));
            }
        }
    }
    Ok(())
}

/// Shared with the session inboxes.
pub(crate) fn make_room_in(
    inbox: &mut Vec<StoredEnvelope>,
    address: &str,
) -> Result<(), TunnelError> {
    make_room(inbox, address)
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::tunnel::MessageKind;

    fn envelope(id: &str) -> Envelope {
        Envelope {
            id: id.into(),
            from: "user".into(),
            to: "plugin:p".into(),
            kind: MessageKind::Tell,
            reply_to: None,
            correlation: id.into(),
            hop: 0,
            subject: None,
            body: "b".into(),
            data: None,
            auto: false,
            sent_at_ms: 0,
        }
    }

    #[test]
    fn messages_are_listed_oldest_first_and_marked_read() {
        let store = TunnelStore::in_memory();
        store.push("plugin:p", envelope("m1")).unwrap();
        store.push("plugin:p", envelope("m2")).unwrap();
        let peek = store.list("plugin:p", true, 10, false);
        assert_eq!(peek.len(), 2);
        let read = store.list("plugin:p", true, 1, true);
        assert_eq!(read[0].envelope.id, "m1");
        assert!(!read[0].read, "returned as it was");
        assert_eq!(store.count("plugin:p", true), 1);
    }

    #[test]
    fn a_full_inbox_drops_read_messages_then_refuses() {
        let store = TunnelStore::in_memory();
        for n in 0..INBOX_MESSAGES {
            store.push("box:a/b/c", envelope(&format!("m{n}"))).unwrap();
        }
        assert!(matches!(
            store.push("box:a/b/c", envelope("x")),
            Err(TunnelError::Limit(_))
        ));
        store.list("box:a/b/c", true, 1, true);
        store.push("box:a/b/c", envelope("x")).unwrap();
        assert_eq!(store.count("box:a/b/c", false), INBOX_MESSAGES);
        assert!(store.find("box:a/b/c", "m0").is_none());
    }

    #[test]
    fn the_store_outlives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tunnel").join("inboxes.json");
        let store = TunnelStore::open(Some(path.clone()));
        store.push("plugin:p", envelope("m1")).unwrap();
        store.flush();
        let again = TunnelStore::open(Some(path));
        assert_eq!(again.find("plugin:p", "m1").unwrap().id, "m1");
    }

    #[test]
    fn take_removes_what_it_returns() {
        let store = TunnelStore::in_memory();
        store.push("plugin:p", envelope("m1")).unwrap();
        store.push("plugin:p", envelope("m2")).unwrap();
        let taken = store.take("plugin:p", |s| s.envelope.id == "m2");
        assert_eq!(taken.len(), 1);
        assert_eq!(store.count("plugin:p", false), 1);
    }
}

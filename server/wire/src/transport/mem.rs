//! In-process transport: named endpoints in one process, envelopes moved
//! as values (spec 5: "in-process (value, no encoding)").

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

// Model tests swap in shuttle's lock and counter so every lock and
// fetch_add is a scheduling point: RUSTFLAGS="--cfg shuttle"
// (see tests/shuttle_models.rs). Normal builds use std.
#[cfg(shuttle)]
use shuttle::sync::{Mutex, atomic::AtomicU64};
#[cfg(not(shuttle))]
use std::sync::{Mutex, atomic::AtomicU64};

use tokio::sync::mpsc;

use crate::transport::{Conn, Listener, Transport};
use crate::{BoxFut, WireError};

/// Conns a listener holds before `accept`; a dial waits while it is full.
const ACCEPT_BACKLOG: usize = 64;

type Registry = Arc<Mutex<HashMap<String, mpsc::Sender<Conn>>>>;

/// Named in-process endpoints; envelopes move as values, never encoded.
/// Clones share one registry, so give every node of a process (or test)
/// a clone of the same `MemTransport`.
#[derive(Clone)]
pub struct MemTransport {
    registry: Registry,
    buffer: usize,
    /// Numbers inbound conns so logs can tell them apart (`mem:dialer-N`).
    next_dialer: Arc<AtomicU64>,
}

/// An empty name would advertise `mem:`, which no endpoint parser accepts.
fn check_name(name: &str) -> Result<(), WireError> {
    if name.is_empty() {
        return Err(WireError::BadEndpoint {
            endpoint: "mem:".to_owned(),
        });
    }
    Ok(())
}

impl MemTransport {
    /// `buffer` is the per-direction envelope queue of each conn (at least 1).
    pub fn new(buffer: usize) -> MemTransport {
        MemTransport {
            registry: Arc::new(Mutex::new(HashMap::new())),
            buffer: buffer.max(1),
            next_dialer: Arc::new(AtomicU64::new(0)),
        }
    }
}

struct MemListener {
    name: String,
    registry: Registry,
    incoming: mpsc::Receiver<Conn>,
}

impl Drop for MemListener {
    fn drop(&mut self) {
        // A name has at most one live listener, and this one registered it.
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.name);
    }
}

impl Listener for MemListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move { self.incoming.recv().await.ok_or(WireError::Closed) })
    }

    fn local_endpoint(&self) -> String {
        format!("mem:{}", self.name)
    }
}

impl Transport for MemTransport {
    fn scheme(&self) -> &'static str {
        "mem"
    }

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let target = target.to_owned();
        Box::pin(async move {
            check_name(&target)?;
            let no_route = || WireError::NoRoute {
                to: format!("mem:{target}"),
            };
            // The guard is a temporary: dropped before the await below.
            let tx = self
                .registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&target)
                .cloned()
                .ok_or_else(no_route)?;
            let (mut ours, mut theirs) = Conn::pair(self.buffer);
            ours.info.remote = format!("mem:{target}");
            let n = self.next_dialer.fetch_add(1, Ordering::Relaxed);
            theirs.info.remote = format!("mem:dialer-{n}");
            // A listener dropped since the lookup also means no route.
            tx.send(theirs).await.map_err(|_| no_route())?;
            Ok(ours)
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let name = at.to_owned();
        Box::pin(async move {
            check_name(&name)?;
            let mut reg = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
            if reg.contains_key(&name) {
                return Err(WireError::BadEndpoint {
                    endpoint: format!("mem:{name} (in use)"),
                });
            }
            let (tx, incoming) = mpsc::channel(ACCEPT_BACKLOG);
            reg.insert(name.clone(), tx);
            drop(reg);
            Ok(Box::new(MemListener {
                name,
                registry: self.registry.clone(),
                incoming,
            }) as Box<dyn Listener>)
        })
    }
}

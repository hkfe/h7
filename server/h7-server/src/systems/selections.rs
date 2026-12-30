//! Keeps the catalog's selection of a thread right when the thread moves to
//! another backend or account (`thread.backend_swapped`): what was picked
//! for the old one does not run on the new one, and the model that the new
//! one reports is the one to show, until a person chooses another
//! (`thread.set_model`, `catalog.select`). A log follower, so no move is
//! missed by a restart.

use std::sync::Arc;

use h7_kernel::Address;
use h7_services_api::pb::thread as t;
use h7_services_api::rt::{self, ServiceError};
use h7_services_host::follow::{FollowError, FollowSink};
use h7_store::frame::StoredEntry;
use h7_svc_backends::{Catalog as Backends, model_name};
use h7_svc_catalog::Catalog;
use prost::Message;

pub struct Selections {
    catalog: Arc<Catalog>,
    backends: Arc<dyn Backends>,
}

fn failed(e: ServiceError) -> FollowError {
    FollowError::Sink {
        code: h7_errors::codes::INTERNAL.as_str(),
        message: format!("the thread's selection was not written: {}", e.message),
    }
}

impl Selections {
    pub fn new(catalog: Arc<Catalog>, backends: Arc<dyn Backends>) -> Arc<Selections> {
        Arc::new(Selections { catalog, backends })
    }

    async fn entry(&self, thread: &Address, e: &StoredEntry) -> Result<(), ServiceError> {
        let (seq, payload) = (e.entry.seq, e.entry.payload.as_ref());
        let label = |provider: &str, m: &str| model_name(self.backends.as_ref(), provider, m);
        // An undecodable payload is skipped: a bad entry must not stall the
        // follower.
        let model = match e.entry.kind.as_str() {
            "thread.backend_swapped" => {
                let Ok(ev) = t::BackendSwappedEvent::decode(payload) else {
                    return Ok(());
                };
                // A new session on the same login keeps its model, unless
                // one was chosen for it.
                if ev.from == ev.backend {
                    let model = ev.model.unwrap_or_default();
                    return self.catalog.chosen(thread, seq, &model, label).await;
                }
                let (time, model) = (e.entry.time_ms, ev.model.as_deref());
                let moved = self
                    .catalog
                    .moved(thread, seq, time, &ev.backend, model, label);
                return moved.await;
            }
            "thread.session_started" => t::SessionStartedEvent::decode(payload).map(|e| e.model),
            "thread.model_changed" => {
                let Ok(ev) = t::ModelChangedEvent::decode(payload) else {
                    return Ok(());
                };
                if ev.asked.unwrap_or(false) {
                    return self.catalog.chosen(thread, seq, &ev.model, label).await;
                }
                Ok(ev.model)
            }
            _ => return Ok(()),
        };
        let Ok(model) = model else { return Ok(()) };
        self.catalog.reported(thread, seq, &model, label).await
    }
}

impl FollowSink for Selections {
    fn name(&self) -> &'static str {
        "selections"
    }

    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            for e in entries {
                self.entry(thread, e).await.map_err(failed)?;
            }
            Ok(())
        })
    }

    /// Nothing is kept here; the catalog skips what it has already.
    fn reset<'a>(&'a self, _thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async { Ok(()) })
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async { Ok(()) })
    }
}

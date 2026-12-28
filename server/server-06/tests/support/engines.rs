//! A fake backend for the server's tests: `fake_engine_factory` starts no
//! process; it plays a fixed script of session events.
#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_backend_contract::BackendManifest;
use h7_backend_runtime::{
    BoxFuture, Engine, EngineError, Input, NoTaint, RunEnd, SessionEvent, SessionStart, TaintPolicy,
};
use h7_server_06::systems::threads::engines;
use h7_threads::ThreadError;
use h7_threads::host::EngineFactory;
use h7_threads::pool::Prestarted;
use tokio::sync::mpsc;

/// The real manifest of one of this build's backends.
pub fn manifest(id: &str) -> BackendManifest {
    engines(Arc::new(h7_warden::Vault::new()), None)
        .unwrap()
        .iter()
        .find(|e| e.manifest().backend.id == id)
        .unwrap()
        .manifest()
        .clone()
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Missing(String);

pub enum Script {
    /// `start` fails with this message.
    Fails(String),
    /// These events, then the channel stays open (`true`) or closes.
    Says(Vec<SessionEvent>, bool),
}

pub struct FakeFactory {
    manifest: BackendManifest,
    script: Script,
    pub stopped: Arc<AtomicBool>,
}

pub fn fake_engine_factory(id: &str, script: Script) -> Arc<FakeFactory> {
    Arc::new(FakeFactory {
        manifest: manifest(id),
        script,
        stopped: Arc::new(AtomicBool::new(false)),
    })
}

struct FakeEngine {
    stopped: Arc<AtomicBool>,
    _open: Option<mpsc::Sender<SessionEvent>>,
}

impl Engine for FakeEngine {
    fn send(&self, _input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(self: Box<Self>, _grace: std::time::Duration) -> BoxFuture<'static, RunEnd> {
        self.stopped.store(true, Ordering::SeqCst);
        Box::pin(async { RunEnd::default() })
    }
}

impl EngineFactory for FakeFactory {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }

    fn start(&self, _start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let out = match &self.script {
            Script::Fails(why) => Err(ThreadError::Session {
                addr: "h7://h7/host".parse().unwrap(),
                code: "h7/backend_missing",
                source: ThreadError::source_of(Missing(why.clone())),
            }),
            Script::Says(events, open) => {
                let (tx, rx) = mpsc::channel(events.len().max(1));
                for e in events {
                    tx.try_send(e.clone()).unwrap();
                }
                Ok(Prestarted {
                    engine: Box::new(FakeEngine {
                        stopped: self.stopped.clone(),
                        _open: open.then_some(tx),
                    }),
                    events: rx,
                    pid: None,
                })
            }
        };
        Box::pin(async move { out })
    }
}

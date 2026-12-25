//! The spike's actor runtime on ractor. Stub: tests first.

use spike_core::{Address, BoxFut, Msg, Runtime, RuntimeConfig, SendError};

pub struct RactorRuntime;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeStats {
    pub slots: usize,
    pub preds: usize,
    pub by_id: usize,
    pub restarts: u64,
}

impl RactorRuntime {
    pub fn new(_cfg: RuntimeConfig) -> Self {
        RactorRuntime
    }

    pub fn stats(&self) -> RuntimeStats {
        todo!()
    }
}

impl Runtime for RactorRuntime {
    fn ensure(&self, _addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        todo!()
    }

    fn send(&self, _addr: &Address, _msg: Msg) -> Result<(), SendError> {
        todo!()
    }

    fn park(&self, _addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        todo!()
    }

    fn live(&self) -> usize {
        todo!()
    }
}

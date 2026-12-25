//! The spike's thread actor runtime on kameo (stub: tests first).

use spike_core::{Address, BoxFut, Msg, Runtime, RuntimeConfig, SendError};

pub struct KameoRuntime {
    _cfg: RuntimeConfig,
}

impl KameoRuntime {
    pub fn new(cfg: RuntimeConfig) -> Self {
        Self { _cfg: cfg }
    }
}

impl Runtime for KameoRuntime {
    fn ensure(&self, _addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { anyhow::bail!("not implemented") })
    }

    fn send(&self, _addr: &Address, _msg: Msg) -> Result<(), SendError> {
        Err(SendError::Gone)
    }

    fn park(&self, _addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { anyhow::bail!("not implemented") })
    }

    fn live(&self) -> usize {
        usize::MAX
    }
}

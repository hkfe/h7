//! Bare replicating gateway (spike, Task 5): stub for the failing tests.

pub mod client;
mod tree;

use std::net::SocketAddr;
use std::sync::Arc;

use spike_core::{Address, LogStore, pb};

pub use tree::{Delta, StateTree};

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    pub session_queue: usize,
    pub max_sessions: usize,
    pub control_queue: usize,
    pub ws_write_buffer: usize,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        GatewayConfig {
            session_queue: 1024,
            max_sessions: 1024,
            control_queue: 64,
            ws_write_buffer: 16 * 1024,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GatewayStats {
    pub sessions: usize,
    pub published: u64,
    pub deltas: u64,
    pub queue_high_water: usize,
    pub coalesced: u64,
    pub resyncs: u64,
    pub busy: u64,
}

#[derive(Clone)]
pub struct Gateway(Arc<()>);

impl Gateway {
    pub fn new(store: Arc<dyn LogStore>) -> Self {
        Self::with_config(store, GatewayConfig::default())
    }
    pub fn with_config(_store: Arc<dyn LogStore>, _cfg: GatewayConfig) -> Self {
        todo!()
    }
    pub fn publish(&self, _thread: &Address, _e: &pb::LogEntry) {
        todo!()
    }
    pub async fn hydrate(&self, _thread: &Address) -> anyhow::Result<u64> {
        todo!()
    }
    pub fn snapshot(&self, _pattern: &str) -> Vec<Delta> {
        todo!()
    }
    pub fn version(&self) -> u64 {
        todo!()
    }
    pub fn stats(&self) -> GatewayStats {
        todo!()
    }
    pub async fn serve_ws(&self, _addr: SocketAddr) -> anyhow::Result<()> {
        todo!()
    }
    pub async fn serve_ws_listener(&self, _l: tokio::net::TcpListener) -> anyhow::Result<()> {
        todo!()
    }
    pub async fn serve_pipe(&self, _name: &str) -> anyhow::Result<()> {
        todo!()
    }
}

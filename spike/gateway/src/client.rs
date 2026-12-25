//! Stub.
use std::net::SocketAddr;

use spike_core::pb;

use crate::Delta;

pub struct SubReply {
    pub seq: u64,
    pub count: u64,
}

pub struct Client;

impl Client {
    pub async fn connect_ws(_addr: SocketAddr) -> anyhow::Result<Self> {
        todo!()
    }
    pub async fn ws_over(_tcp: tokio::net::TcpStream) -> anyhow::Result<Self> {
        todo!()
    }
    pub async fn connect_pipe(_name: &str) -> anyhow::Result<Self> {
        todo!()
    }
    pub async fn subscribe(&mut self, _pattern: &str, _last_seq: u64) -> anyhow::Result<SubReply> {
        todo!()
    }
    pub async fn recv(&mut self) -> anyhow::Result<pb::Envelope> {
        todo!()
    }
    pub async fn next_delta(&mut self) -> anyhow::Result<Delta> {
        todo!()
    }
}

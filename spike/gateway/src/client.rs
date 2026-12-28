//! A small gateway client over WebSocket or the pipe, for tests and the
//! Task 7 bench.

use std::net::SocketAddr;

use futures_util::{SinkExt, StreamExt};
use interprocess::local_socket::tokio::Stream as LocalStream;
use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::{GenericNamespaced, ToNsName};
use prost::Message as _;
use serde_json::{Value, json};
use spike_core::pb;

use crate::{Delta, FrameSink, FrameStream, encode, new_id, pipe_transport, ws_transport};

/// The address clients put in `from` (the spike does not check it).
pub const CLIENT_ADDR: &str = "h7://local/local/client/0";

/// The answer to a subscribe: the gateway version at subscribe time, the
/// gateway lifetime it belongs to, and how many snapshot deltas follow.
#[derive(Clone, Debug, PartialEq)]
pub struct SubReply {
    pub seq: u64,
    pub epoch: u64,
    pub count: u64,
}

pub struct Client {
    sink: FrameSink,
    stream: FrameStream,
}

impl Client {
    pub async fn connect_ws(addr: SocketAddr) -> anyhow::Result<Self> {
        Self::ws_over(tokio::net::TcpStream::connect(addr).await?).await
    }

    /// WebSocket over a socket the caller set up (e.g. a small receive
    /// buffer, to play a slow client).
    pub async fn ws_over(tcp: tokio::net::TcpStream) -> anyhow::Result<Self> {
        let _ = tcp.set_nodelay(true);
        let url = format!("ws://{}/", tcp.peer_addr()?);
        let (ws, _) = tokio_tungstenite::client_async(url, tcp).await?;
        let (sink, stream) = ws_transport(ws);
        Ok(Client { sink, stream })
    }

    /// A client over any byte stream framed like the pipe (e.g. one end
    /// of `tokio::io::duplex` whose other end is `Gateway::serve_io`).
    pub fn over_io<T>(io: T) -> Self
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
    {
        let (sink, stream) = pipe_transport(io);
        Client { sink, stream }
    }

    pub async fn connect_pipe(name: &str) -> anyhow::Result<Self> {
        let name = name.to_ns_name::<GenericNamespaced>()?;
        let conn = LocalStream::connect(name).await?;
        let (sink, stream) = pipe_transport(conn);
        Ok(Client { sink, stream })
    }

    /// Sends a `CALL`; returns its id.
    pub async fn send_call(&mut self, payload: &Value) -> anyhow::Result<Vec<u8>> {
        let id = new_id();
        let env = pb::Envelope {
            ver: 1,
            kind: pb::Kind::Call as i32,
            id: id.clone(),
            from: CLIENT_ADDR.to_owned(),
            to: crate::GATEWAY_ADDR.to_owned(),
            grant: Vec::new(),
            cause: Vec::new(),
            payload: serde_json::to_vec(payload)?,
        };
        self.sink.send(encode(&env)).await?;
        Ok(id)
    }

    /// The next envelope from the gateway.
    pub async fn recv(&mut self) -> anyhow::Result<pb::Envelope> {
        let frame = self
            .stream
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("gateway closed the connection"))??;
        Ok(pb::Envelope::decode(frame)?)
    }

    /// Sends a `CALL` and waits for its `REPLY` (skipping events); an
    /// `{"error": ..}` reply is an `Err`.
    pub async fn call(&mut self, payload: &Value) -> anyhow::Result<Value> {
        let id = self.send_call(payload).await?;
        loop {
            let env = self.recv().await?;
            if env.kind == pb::Kind::Busy as i32 {
                anyhow::bail!("busy");
            }
            if env.kind == pb::Kind::Reply as i32 && env.cause == id {
                let v: Value = serde_json::from_slice(&env.payload)?;
                if let Some(err) = v.get("error") {
                    anyhow::bail!("gateway: {err}");
                }
                return Ok(v);
            }
        }
    }

    /// Subscribes to `pattern`, asking for props changed after `last_seq`
    /// of gateway lifetime `epoch` (both from an earlier `SubReply` and
    /// the deltas since; 0 and 0 for a first subscribe). A different
    /// epoch gets the full snapshot. The snapshot deltas follow as the
    /// next `count` events.
    pub async fn subscribe(
        &mut self,
        pattern: &str,
        last_seq: u64,
        epoch: u64,
    ) -> anyhow::Result<SubReply> {
        let v = self
            .call(&json!({ "subscribe": pattern, "last_seq": last_seq, "epoch": epoch }))
            .await?;
        Ok(SubReply {
            seq: v["seq"].as_u64().unwrap_or(0),
            epoch: v["epoch"].as_u64().unwrap_or(0),
            count: v["count"].as_u64().unwrap_or(0),
        })
    }

    /// The next delta, skipping anything that is not an `EVENT`.
    pub async fn next_delta(&mut self) -> anyhow::Result<Delta> {
        loop {
            let env = self.recv().await?;
            if env.kind == pb::Kind::Event as i32 {
                return Ok(serde_json::from_slice(&env.payload)?);
            }
        }
    }
}

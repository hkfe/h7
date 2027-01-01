//! The transport seam. A `Conn` is an ordered pipe of envelopes; the
//! in-process pair moves values, every other transport moves frames.

pub mod mem;
pub mod pipe;
pub mod quic;
pub mod ws;

use std::pin::Pin;

use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use h7_kernel::Envelope;
use tokio::sync::mpsc;

use crate::{BoxFut, WireError, codec};

pub trait EnvelopeTx: Send + 'static {
    /// Writes one envelope, in order with every earlier one. Not cancel
    /// safe: a send dropped before it completes may still deliver its
    /// envelope (byte transports may flush it with the next send). After
    /// `close` it fails with `WireError::Closed` on every transport.
    fn send(&mut self, env: Envelope) -> BoxFut<'_, Result<(), WireError>>;
    /// Flushes and closes the sending half; the peer's `recv` then gives `Ok(None)`.
    fn close(&mut self) -> BoxFut<'_, Result<(), WireError>>;
}

pub trait EnvelopeRx: Send + 'static {
    /// The next envelope; `Ok(None)` when the peer closed, or when it went
    /// away without closing (its sender dropped, or end of stream). A clean
    /// close and a crashed peer look the same here; the link layer tells
    /// them apart (unacked envelopes). Cancel safe.
    fn recv(&mut self) -> BoxFut<'_, Result<Option<Envelope>, WireError>>;
}

#[derive(Clone, Debug)]
pub struct ConnInfo {
    /// The transport's scheme.
    pub transport: &'static str,
    /// The far end, for logs.
    pub remote: String,
    /// The peer's ed25519 key from TLS (QUIC only); the handshake checks it.
    pub tls_peer_key: Option<[u8; 32]>,
    /// A TLS exporter value both ends compute (QUIC only); the handshake
    /// proofs sign it, so a handshake cannot be relayed onto another session.
    pub channel_binding: Option<[u8; 32]>,
}

pub struct Conn {
    pub tx: Box<dyn EnvelopeTx>,
    pub rx: Box<dyn EnvelopeRx>,
    pub info: ConnInfo,
    /// Keeps transport resources alive as long as the connection (QUIC connection and endpoint).
    pub guard: Option<Box<dyn std::any::Any + Send>>,
}

struct ChanTx(Option<mpsc::Sender<Envelope>>);
struct ChanRx(mpsc::Receiver<Envelope>);

impl EnvelopeTx for ChanTx {
    fn send(&mut self, env: Envelope) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(async move {
            let tx = self.0.as_ref().ok_or(WireError::Closed)?;
            tx.send(env).await.map_err(|_| WireError::Closed)
        })
    }

    fn close(&mut self) -> BoxFut<'_, Result<(), WireError>> {
        self.0 = None;
        Box::pin(async { Ok(()) })
    }
}

impl EnvelopeRx for ChanRx {
    fn recv(&mut self) -> BoxFut<'_, Result<Option<Envelope>, WireError>> {
        Box::pin(async move { Ok(self.0.recv().await) })
    }
}

impl Conn {
    /// Two connected in-process ends; envelopes move as values (no encoding).
    pub fn pair(buffer: usize) -> (Conn, Conn) {
        let (a_tx, b_rx) = mpsc::channel(buffer.max(1));
        let (b_tx, a_rx) = mpsc::channel(buffer.max(1));
        let info = |remote: &str| ConnInfo {
            transport: "mem",
            remote: remote.into(),
            tls_peer_key: None,
            channel_binding: None,
        };
        (
            Conn {
                tx: Box::new(ChanTx(Some(a_tx))),
                rx: Box::new(ChanRx(a_rx)),
                info: info("pair:b"),
                guard: None,
            },
            Conn {
                tx: Box::new(ChanTx(Some(b_tx))),
                rx: Box::new(ChanRx(b_rx)),
                info: info("pair:a"),
                guard: None,
            },
        )
    }
}

pub trait Listener: Send + 'static {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>>;
    /// Where peers dial, as `scheme:addr` (the real port when bound to port 0).
    fn local_endpoint(&self) -> String;
}

pub trait Transport: Send + Sync + 'static {
    fn scheme(&self) -> &'static str;
    /// `target` is the endpoint without its `scheme:` prefix.
    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>>;
    /// `at` is the endpoint without its `scheme:` prefix.
    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>>;
}

/// `"quic:127.0.0.1:4433"` -> `("quic", "127.0.0.1:4433")`.
pub fn split_endpoint(endpoint: &str) -> Result<(&str, &str), WireError> {
    endpoint
        .split_once(':')
        .filter(|(s, a)| !s.is_empty() && !a.is_empty())
        .ok_or_else(|| WireError::BadEndpoint {
            endpoint: endpoint.to_owned(),
        })
}

type FrameSink = Pin<Box<dyn Sink<Bytes, Error = WireError> + Send>>;
type FrameStream = Pin<Box<dyn Stream<Item = Result<Bytes, WireError>> + Send>>;

/// `closed` makes `send` after `close` give `Closed`, as `ChanTx` does,
/// not whatever I/O error the closed sink returns.
struct BytesTx {
    sink: FrameSink,
    closed: bool,
}
struct BytesRx(FrameStream);

impl EnvelopeTx for BytesTx {
    fn send(&mut self, env: Envelope) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(async move {
            if self.closed {
                return Err(WireError::Closed);
            }
            self.sink.send(codec::encode(&env)).await
        })
    }

    fn close(&mut self) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(async move {
            self.closed = true;
            self.sink.close().await
        })
    }
}

impl EnvelopeRx for BytesRx {
    fn recv(&mut self) -> BoxFut<'_, Result<Option<Envelope>, WireError>> {
        Box::pin(async move {
            match self.0.next().await {
                None => Ok(None),
                Some(frame) => codec::decode(&frame?).map(Some),
            }
        })
    }
}

/// A `Conn` over any frame sink and stream (one frame = one encoded envelope).
pub fn byte_conn<S, R>(sink: S, stream: R, info: ConnInfo) -> Conn
where
    S: Sink<Bytes, Error = WireError> + Send + 'static,
    R: Stream<Item = Result<Bytes, WireError>> + Send + 'static,
{
    Conn {
        tx: Box::new(BytesTx {
            sink: Box::pin(sink),
            closed: false,
        }),
        rx: Box::new(BytesRx(Box::pin(stream))),
        info,
        guard: None,
    }
}

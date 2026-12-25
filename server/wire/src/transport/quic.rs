//! QUIC transport (quinn). One bidirectional stream per connection, so
//! frames stay ordered like on the pipe.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::ready;
use h7_identity::Keypair;
use h7_kernel::Envelope;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio_util::codec::Framed;

use super::{Conn, ConnInfo, EnvelopeTx, Listener, Transport, byte_conn};
use crate::frame::FrameCodec;
use crate::tls;
use crate::{BoxFut, WireError};

/// How long a close waits for the peer to read to the end and close.
const CLOSE_LINGER: Duration = Duration::from_secs(2);
/// Incoming connections still in their TLS or stream setup, per listener.
const MAX_PENDING: usize = 256;
/// Accepted connections waiting for `Listener::accept`.
const READY_QUEUE: usize = 64;

/// The QUIC sending half: on close, finish the stream, then wait for the
/// peer to close, because dropping the last quinn handle closes the
/// connection at once and can discard unsent data (a `Refusal`).
struct QuicTx {
    inner: Box<dyn EnvelopeTx>,
    connection: Connection,
}

impl EnvelopeTx for QuicTx {
    fn send(&mut self, env: Envelope) -> BoxFut<'_, Result<(), WireError>> {
        self.inner.send(env)
    }

    fn close(&mut self) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(async move {
            let r = self.inner.close().await;
            let _ = tokio::time::timeout(CLOSE_LINGER, self.connection.closed()).await;
            r
        })
    }
}

fn binding(connection: &Connection) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    connection
        .export_keying_material(&mut out, tls::EXPORTER_LABEL, b"")
        .ok()
        .map(|()| out)
}

/// A read error that means the peer went away (connection lost or closed,
/// stream reset). `EnvelopeRx::recv` reports that as `Ok(None)`, like a
/// pipe whose peer died; the link layer tells a crash from a close.
fn peer_gone(e: &WireError) -> bool {
    matches!(e, WireError::Io(io) if matches!(io.kind(), ErrorKind::NotConnected | ErrorKind::ConnectionReset))
}

/// QUIC (quinn): one bidirectional stream per connection carries
/// varint-length-delimited frames. The acceptor sees a connection once the
/// dialer writes its first frame (the handshake hello does). `ConnInfo`
/// carries the TLS peer key and a 32-byte TLS exporter value; closing the
/// sending half finishes the stream and waits up to 2 s for the peer to close.
pub struct QuicTransport {
    server: quinn::ServerConfig,
    client: quinn::ClientConfig,
    max_frame: usize,
    /// Client endpoints, one per address family (`true` = IPv6), made on
    /// first dial and reused for every later one.
    endpoints: Mutex<HashMap<bool, Endpoint>>,
}

impl QuicTransport {
    pub fn new(key: &Keypair, max_frame: usize) -> Result<QuicTransport, WireError> {
        Ok(QuicTransport {
            server: tls::server_config(key)?,
            client: tls::client_config(key)?,
            max_frame,
            endpoints: Mutex::new(HashMap::new()),
        })
    }

    fn client_endpoint(&self, v6: bool) -> Result<Endpoint, WireError> {
        let mut map = self
            .endpoints
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(ep) = map.get(&v6) {
            return Ok(ep.clone());
        }
        let bind = if v6 { "[::]:0" } else { "0.0.0.0:0" };
        let ep = Endpoint::client(parse(bind)?)?;
        map.insert(v6, ep.clone());
        Ok(ep)
    }
}

fn conn_of(
    connection: Connection,
    send: SendStream,
    recv: RecvStream,
    endpoint: Endpoint,
    max_frame: usize,
) -> Conn {
    let info = ConnInfo {
        transport: "quic",
        remote: format!("quic:{}", connection.remote_address()),
        tls_peer_key: tls::peer_key(&connection),
        channel_binding: binding(&connection),
    };
    let io = tokio::io::join(recv, send);
    let (sink, stream) = Framed::new(io, FrameCodec::new(max_frame)).split();
    let stream = stream.scan((), |_, item| {
        ready(match item {
            Err(e) if peer_gone(&e) => None,
            other => Some(other),
        })
    });
    let Conn { tx, rx, info, .. } = byte_conn(sink, stream, info);
    Conn {
        tx: Box::new(QuicTx {
            inner: tx,
            connection: connection.clone(),
        }),
        rx,
        info,
        guard: Some(Box::new((connection, endpoint))),
    }
}

fn parse(at: &str) -> Result<SocketAddr, WireError> {
    at.parse().map_err(|_| WireError::BadEndpoint {
        endpoint: format!("quic:{at}"),
    })
}

struct QuicListener {
    endpoint: Endpoint,
    local: SocketAddr,
    ready: mpsc::Receiver<Conn>,
    task: JoinHandle<()>,
}

impl Drop for QuicListener {
    fn drop(&mut self) {
        self.task.abort();
        // Refuse new connections; accepted ones keep the endpoint alive.
        self.endpoint.set_server_config(None);
    }
}

impl Listener for QuicListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move { self.ready.recv().await.ok_or(WireError::Closed) })
    }

    fn local_endpoint(&self) -> String {
        format!("quic:{}", self.local)
    }
}

impl Transport for QuicTransport {
    fn scheme(&self) -> &'static str {
        "quic"
    }

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let target = target.to_owned();
        Box::pin(async move {
            let addr = parse(&target)?;
            let endpoint = self.client_endpoint(addr.is_ipv6())?;
            let connection = endpoint
                .connect_with(self.client.clone(), addr, tls::SERVER_NAME)?
                .await?;
            let (send, recv) = connection.open_bi().await?;
            Ok(conn_of(connection, send, recv, endpoint, self.max_frame))
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        Box::pin(async move {
            let endpoint = Endpoint::server(self.server.clone(), parse(&at)?)?;
            let local = endpoint.local_addr()?;
            let (tx, ready) = mpsc::channel(READY_QUEUE);
            let max_frame = self.max_frame;
            let ep = endpoint.clone();
            let pending = Arc::new(Semaphore::new(MAX_PENDING));
            let task = tokio::spawn(async move {
                while let Some(incoming) = ep.accept().await {
                    // Bound the connections still setting up; the rest wait in quinn.
                    let Ok(permit) = pending.clone().acquire_owned().await else {
                        return;
                    };
                    let (tx, ep) = (tx.clone(), ep.clone());
                    tokio::spawn(async move {
                        let _permit = permit;
                        let connection = match incoming.await {
                            Ok(c) => c,
                            Err(e) => {
                                tracing::debug!(error = %e, "QUIC connection attempt failed");
                                return;
                            }
                        };
                        match connection.accept_bi().await {
                            Ok((send, recv)) => {
                                let _ = tx
                                    .send(conn_of(connection, send, recv, ep, max_frame))
                                    .await;
                            }
                            Err(e) => tracing::debug!(error = %e, "QUIC peer opened no stream"),
                        }
                    });
                }
            });
            Ok(Box::new(QuicListener {
                endpoint,
                local,
                ready,
                task,
            }) as Box<dyn Listener>)
        })
    }
}

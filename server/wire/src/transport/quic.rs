//! QUIC transport (quinn). One bidirectional stream per connection, so
//! frames stay ordered like on the pipe.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::ready;
use h7_identity::Keypair;
use h7_kernel::Envelope;
use quinn::{Connection, Endpoint, Incoming, RecvStream, SendStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, timeout_at};
use tokio_util::codec::Framed;

use super::{Conn, ConnInfo, EnvelopeTx, Listener, Transport, byte_conn};
use crate::frame::FrameCodec;
use crate::tls;
use crate::{BoxFut, WireError};

/// How long a close waits for the peer to read to the end and close.
const CLOSE_LINGER: Duration = Duration::from_secs(2);
/// Incoming connections still in their TLS or stream setup, per listener.
/// More are refused (the dialer sees a coded error, not a stall).
const MAX_PENDING: usize = 256;
/// How long an incoming connection may take to finish TLS and open its
/// stream. Keep-alives stop the idle timeout from ever ending a peer that
/// connects and stays silent, so without this one could hold a setup slot
/// forever.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// Accepted connections waiting for `Listener::accept`.
const READY_QUEUE: usize = 64;

/// The QUIC sending half: on close, finish the stream, then wait for the
/// peer to close, because dropping the last quinn handle closes the
/// connection at once and can discard unsent data (a `Refusal`).
struct QuicTx {
    inner: Box<dyn EnvelopeTx>,
    connection: Connection,
    linger: Duration,
    /// Set by the first `close`: quinn refuses a second finish, but a
    /// second close is not an error on any transport.
    closed: bool,
}

impl EnvelopeTx for QuicTx {
    fn send(&mut self, env: Envelope) -> BoxFut<'_, Result<(), WireError>> {
        self.inner.send(env)
    }

    fn close(&mut self) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(async move {
            if std::mem::replace(&mut self.closed, true) {
                return Ok(());
            }
            let r = self.inner.close().await;
            let _ = tokio::time::timeout(self.linger, self.connection.closed()).await;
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
    setup_timeout: Duration,
    max_pending: usize,
    close_linger: Duration,
    /// Client endpoints, one per address family (`true` = IPv6), made on
    /// first dial and reused for every later one.
    endpoints: Mutex<HashMap<bool, Endpoint>>,
}

impl QuicTransport {
    pub fn new(key: &Keypair, max_frame: usize) -> Result<QuicTransport, WireError> {
        let mut server = tls::server_config(key)?;
        let mut client = tls::client_config(key)?;
        // A stream window that fits one whole frame, so a sender never waits
        // on the reader in the middle of a frame.
        server.transport_config(tls::transport(max_frame));
        client.transport_config(tls::transport(max_frame));
        Ok(QuicTransport {
            server,
            client,
            max_frame,
            setup_timeout: SETUP_TIMEOUT,
            max_pending: MAX_PENDING,
            close_linger: CLOSE_LINGER,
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
    linger: Duration,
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
            linger,
            closed: false,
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
        // The accept task owns the setup tasks, so this ends them too.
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
            Ok(conn_of(
                connection,
                send,
                recv,
                endpoint,
                self.max_frame,
                self.close_linger,
            ))
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        Box::pin(async move {
            let endpoint = Endpoint::server(self.server.clone(), parse(&at)?)?;
            let local = endpoint.local_addr()?;
            let (tx, ready) = mpsc::channel(READY_QUEUE);
            let (max_frame, linger) = (self.max_frame, self.close_linger);
            let ep = endpoint.clone();
            let (limit, max_pending) = (self.setup_timeout, self.max_pending);
            let task = tokio::spawn(async move {
                let mut setups = JoinSet::new();
                loop {
                    tokio::select! {
                        incoming = ep.accept() => {
                            let Some(incoming) = incoming else { return };
                            if setups.len() >= max_pending {
                                tracing::debug!("QUIC listener busy; refusing a connection");
                                incoming.refuse();
                                continue;
                            }
                            setups.spawn(setup(incoming, tx.clone(), ep.clone(), max_frame, limit, linger));
                        }
                        Some(_) = setups.join_next(), if !setups.is_empty() => {}
                    }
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

/// Finish TLS and take the dialer's stream within `limit`, then hand the
/// connection to `Listener::accept`.
async fn setup(
    incoming: Incoming,
    tx: mpsc::Sender<Conn>,
    ep: Endpoint,
    max_frame: usize,
    limit: Duration,
    linger: Duration,
) {
    let deadline = Instant::now() + limit;
    let connection = match timeout_at(deadline, incoming).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "QUIC connection attempt failed");
            return;
        }
        Err(_) => {
            tracing::debug!("QUIC handshake timed out");
            return;
        }
    };
    match timeout_at(deadline, connection.accept_bi()).await {
        Ok(Ok((send, recv))) => {
            let _ = tx
                .send(conn_of(connection, send, recv, ep, max_frame, linger))
                .await;
        }
        Ok(Err(e)) => tracing::debug!(error = %e, "QUIC peer opened no stream"),
        Err(_) => {
            tracing::debug!("QUIC peer opened no stream in time");
            connection.close(0u32.into(), b"setup timeout");
        }
    }
}

#[cfg(any(test, feature = "testing"))]
impl QuicTransport {
    /// How long `close` waits for the peer to close (2 s by default). The
    /// transport contract sets zero: it holds both conns to the end, so
    /// nothing unsent is dropped, and no test waits on a real clock.
    pub fn with_close_linger(mut self, linger: Duration) -> QuicTransport {
        self.close_linger = linger;
        self
    }
}

#[cfg(test)]
impl QuicTransport {
    fn with_setup_timeout(mut self, limit: Duration) -> QuicTransport {
        self.setup_timeout = limit;
        self
    }

    fn with_max_pending(mut self, n: usize) -> QuicTransport {
        self.max_pending = n;
        self
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::transport::split_endpoint;
    use h7_identity::KeyKind;

    fn node() -> Keypair {
        Keypair::generate(KeyKind::Node).unwrap()
    }

    async fn listen(t: &QuicTransport) -> (Box<dyn Listener>, String) {
        let l = t.listen("127.0.0.1:0").await.unwrap();
        let target = split_endpoint(&l.local_endpoint()).unwrap().1.to_owned();
        (l, target)
    }

    /// A raw quinn peer that finishes TLS and never opens a stream.
    async fn silent_peer(target: &str) -> (Endpoint, Connection) {
        let ep = Endpoint::client(parse("127.0.0.1:0").unwrap()).unwrap();
        let c = ep
            .connect_with(
                tls::client_config(&node()).unwrap(),
                parse(target).unwrap(),
                tls::SERVER_NAME,
            )
            .unwrap()
            .await
            .unwrap();
        (ep, c)
    }

    async fn dial_and_accept(target: &str, listener: &mut Box<dyn Listener>) {
        let t = QuicTransport::new(&node(), 1 << 20).unwrap();
        let dial = async {
            let mut c = t.dial(target).await.unwrap();
            c.tx.send(h7_kernel::Envelope::new(
                h7_kernel::Kind::Event,
                "h7://o/a/thread/1".parse().unwrap(),
                "h7://o/b/thread/1".parse().unwrap(),
                bytes::Bytes::from_static(b"hi"),
            ))
            .await
            .unwrap();
            c
        };
        let (_d, a) = tokio::join!(dial, listener.accept());
        a.unwrap();
    }

    // Real sleeps and a real setup deadline: nightly.
    #[tokio::test]
    #[ignore = "nightly"]
    async fn a_peer_that_opens_no_stream_is_closed_at_the_deadline() {
        let t = QuicTransport::new(&node(), 1 << 20)
            .unwrap()
            .with_setup_timeout(Duration::from_millis(500))
            .with_max_pending(1);
        let (mut listener, target) = listen(&t).await;
        let (_ep, silent) = silent_peer(&target).await;
        let reason = silent.closed().await;
        assert!(
            matches!(reason, quinn::ConnectionError::ApplicationClosed(_)),
            "{reason:?}"
        );
        // Its slot is free again: the only one there is.
        dial_and_accept(&target, &mut listener).await;
    }

    // Real sleeps and a real setup deadline: nightly.
    #[tokio::test]
    #[ignore = "nightly"]
    async fn a_full_listener_refuses_rather_than_stalls() {
        let t = QuicTransport::new(&node(), 1 << 20)
            .unwrap()
            .with_max_pending(1);
        let (_listener, target) = listen(&t).await;
        let (_ep, _silent) = silent_peer(&target).await;
        // Let the listener register the silent peer's setup.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let other = QuicTransport::new(&node(), 1 << 20).unwrap();
        assert!(other.dial(&target).await.is_err(), "a refusal, not a stall");
    }

    // Real sleeps and a real setup deadline: nightly.
    #[tokio::test]
    #[ignore = "nightly"]
    async fn dropping_the_listener_ends_connections_still_setting_up() {
        let t = QuicTransport::new(&node(), 1 << 20).unwrap();
        let (listener, target) = listen(&t).await;
        let (_ep, silent) = silent_peer(&target).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(listener);
        // The setup task is gone and its connection closed.
        silent.closed().await;
    }
}

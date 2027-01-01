//! WebSocket bridge transport (Plan 3 Task 7), on `tokio-tungstenite`, for
//! browsers. One binary message carries one encoded envelope (no length
//! prefix); text messages are refused with `h7/wire_text_frame`.
//!
//! Plain `ws://` would carry grant tokens in clear, so `listen` takes
//! loopback IP literals only (`h7/wire_public_listen`); TLS comes from the
//! gateway in front (Decision 16), which serves ProtoWire on a WebSocket it
//! accepted itself through [`ws_conn`]. `dial` is loopback only for the same
//! reason.
//!
//! `max_frame` is enforced both ways: sending an envelope over it fails with
//! `h7/wire_frame_too_large` and leaves the link up, as the pipe and QUIC
//! frame codec do; receiving one ends the link with the same code.
//!
//! `listen` does no browser `Origin` check: any web page can open a socket
//! to it (the handshake and admission still stop unadmitted keys).
//! Browser-facing listeners go through the gateway, which checks `Origin`.
//! `accept` upgrades one client at a time, each capped at
//! [`UPGRADE_TIMEOUT`]; `dial` waits as long for the listener's answer.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, Stream, StreamExt, future};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::error::{CapacityError, ProtocolError};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::transport::{Conn, ConnInfo, Listener, Transport, byte_conn};
use crate::{BoxFut, WireError};

/// How long `accept` waits for a connected client's HTTP upgrade, so one
/// silent client cannot hold the accept loop for good, and how long `dial`
/// waits for the listener to answer its upgrade, so a listener whose accept
/// loop is gone (its socket still open) cannot hold the dialer for good.
pub const UPGRADE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct WsTransport {
    max_frame: usize,
}

impl WsTransport {
    /// `max_frame` caps every WebSocket message and frame (`WireConfig::max_frame`).
    pub fn new(max_frame: usize) -> WsTransport {
        WsTransport { max_frame }
    }

    fn config(&self) -> WebSocketConfig {
        WebSocketConfig::default()
            .max_message_size(Some(self.max_frame))
            .max_frame_size(Some(self.max_frame))
    }
}

/// A ProtoWire `Conn` over an already open WebSocket.
///
/// Reading ends with `Ok(None)` at the peer's Close (once it is answered),
/// whichever end closed first and while both ends keep their `Conn`, and
/// also when the peer went away without one (reset, end of stream), as the
/// `EnvelopeRx` contract asks. Sending once either end closed gives
/// `WireError::Closed`.
/// An envelope over the socket's `max_message_size` is refused on send with
/// `WireError::FrameTooLarge`, and the link stays usable.
pub fn ws_conn<S>(ws: WebSocketStream<S>, remote: String) -> Conn
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let max = ws.get_config().max_message_size;
    let ws = Arc::new(Mutex::new(ws));
    let sink = BinarySink {
        ws: ws.clone(),
        max,
    };
    let stream = UntilClose {
        ws,
        state: CloseState::Open,
    };
    let stream = stream.filter_map(|m| {
        future::ready(match m {
            Ok(Message::Binary(b)) => Some(Ok(b)),
            Ok(Message::Text(_)) => Some(Err(WireError::TextFrame)),
            // tungstenite answers pings and the closing handshake itself.
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Close(_) | Message::Frame(_)) => None,
            // The stream is fused after an error, so skipping one ends it.
            Err(e) if peer_gone(&e) => None,
            Err(WsError::Capacity(CapacityError::MessageTooLong { size, max_size })) => {
                Some(Err(WireError::FrameTooLarge {
                    len: size as u64,
                    max: max_size,
                }))
            }
            Err(e) => Some(Err(WireError::from(e))),
        })
    });
    byte_conn(
        sink,
        stream,
        ConnInfo {
            transport: "ws",
            remote,
            tls_peer_key: None,
            channel_binding: None,
        },
    )
}

/// The socket both halves of a `ws_conn` use, one poll at a time (what
/// `StreamExt::split` does too), so the reading half can flush.
type Shared<S> = Arc<Mutex<WebSocketStream<S>>>;

fn lock<S>(ws: &Shared<S>) -> MutexGuard<'_, WebSocketStream<S>> {
    ws.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends a WebSocket's message stream at the peer's Close, once
/// tungstenite's answer to it is flushed. A server's stream ends there by
/// itself, but a client's goes on until the server drops the TCP
/// connection (RFC 6455: the server closes first), which ours does only
/// when its `Conn` is dropped: a dialer's `recv` after the acceptor's
/// `close` (or after its own, answered) used to wait for good.
struct UntilClose<S> {
    ws: Shared<S>,
    state: CloseState,
}

enum CloseState {
    Open,
    /// A Close arrived: flushing sends tungstenite's queued answer.
    Answer,
    Done,
}

impl<S> Stream for UntilClose<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    type Item = Result<Message, WsError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match self.state {
                CloseState::Done => return Poll::Ready(None),
                CloseState::Answer => {
                    // The stream ends whether the answer goes out or fails.
                    let flushed = Sink::<Message>::poll_flush(Pin::new(&mut *lock(&self.ws)), cx);
                    ready!(flushed).ok();
                    self.state = CloseState::Done;
                }
                CloseState::Open => {
                    let next = Pin::new(&mut *lock(&self.ws)).poll_next(cx);
                    match ready!(next) {
                        Some(Ok(Message::Close(_))) => self.state = CloseState::Answer,
                        other => return Poll::Ready(other),
                    }
                }
            }
        }
    }
}

/// Sends each frame as one binary message, refusing frames over `max`
/// before they reach the socket. (`SinkExt::with` cannot do this: an error
/// from its closure leaves it unusable.)
struct BinarySink<S> {
    ws: Shared<S>,
    max: Option<usize>,
}

impl<S> Sink<Bytes> for BinarySink<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    type Error = WireError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        Sink::<Message>::poll_ready(Pin::new(&mut *lock(&self.ws)), cx).map_err(send_error)
    }

    fn start_send(self: Pin<&mut Self>, item: Bytes) -> Result<(), WireError> {
        if let Some(max) = self.max.filter(|max| item.len() > *max) {
            return Err(WireError::FrameTooLarge {
                len: item.len() as u64,
                max,
            });
        }
        Pin::new(&mut *lock(&self.ws))
            .start_send(Message::Binary(item))
            .map_err(send_error)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        Sink::<Message>::poll_flush(Pin::new(&mut *lock(&self.ws)), cx).map_err(send_error)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        Sink::<Message>::poll_close(Pin::new(&mut *lock(&self.ws)), cx).map_err(send_error)
    }
}

/// The peer closed, or went away without closing.
fn peer_gone(e: &WsError) -> bool {
    match e {
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => true,
        WsError::Io(io) => matches!(
            io.kind(),
            io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof
        ),
        _ => false,
    }
}

fn send_error(e: WsError) -> WireError {
    match e {
        // `SendAfterClosing`: the peer's Close came first.
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::SendAfterClosing) => WireError::Closed,
        e => WireError::from(e),
    }
}

struct WsListener {
    inner: TcpListener,
    local: SocketAddr,
    config: WebSocketConfig,
}

impl Listener for WsListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move {
            let (tcp, peer) = self.inner.accept().await?;
            let _ = tcp.set_nodelay(true);
            let upgrade = tokio_tungstenite::accept_async_with_config(tcp, Some(self.config));
            let ws = tokio::time::timeout(UPGRADE_TIMEOUT, upgrade)
                .await
                .map_err(|_| WireError::Timeout {
                    after: UPGRADE_TIMEOUT,
                    during: "websocket upgrade",
                })??;
            Ok(ws_conn::<TcpStream>(ws, format!("ws:{peer}")))
        })
    }

    fn local_endpoint(&self) -> String {
        format!("ws:{}", self.local)
    }
}

impl Transport for WsTransport {
    fn scheme(&self) -> &'static str {
        "ws"
    }

    /// `target` is a loopback IP literal and port, like `listen` takes:
    /// plain `ws://` would carry grant tokens in clear across the network.
    /// Host names are refused with `h7/wire_endpoint`, public IPs with
    /// `h7/wire_public_listen` (before anything is dialed).
    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let target = target.to_owned();
        let config = self.config();
        Box::pin(async move {
            let addr = loopback_addr(&target)?;
            let url = format!("ws://{addr}/h7");
            let remote = format!("ws:{addr}");
            let upgrade = tokio_tungstenite::connect_async_with_config(url, Some(config), true);
            let (ws, _resp) = tokio::time::timeout(UPGRADE_TIMEOUT, upgrade)
                .await
                .map_err(|_| WireError::Timeout {
                    after: UPGRADE_TIMEOUT,
                    during: "websocket upgrade",
                })??;
            Ok(ws_conn::<MaybeTlsStream<TcpStream>>(ws, remote))
        })
    }

    /// `at` is an IP literal and port (`127.0.0.1:0`, `[::1]:0`); host
    /// names are refused with `h7/wire_endpoint`, public IPs with
    /// `h7/wire_public_listen` (before anything is bound).
    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        let config = self.config();
        Box::pin(async move {
            let addr = loopback_addr(&at)?;
            let inner = TcpListener::bind(addr).await?;
            let local = inner.local_addr()?;
            let listener: Box<dyn Listener> = Box::new(WsListener {
                inner,
                local,
                config,
            });
            Ok(listener)
        })
    }
}

/// Parses `at` as an IP literal and port and refuses non-loopback IPs.
fn loopback_addr(at: &str) -> Result<SocketAddr, WireError> {
    let addr: SocketAddr = at.parse().map_err(|_| WireError::BadEndpoint {
        endpoint: format!("ws:{at}"),
    })?;
    if !addr.ip().is_loopback() {
        return Err(WireError::PublicListen {
            endpoint: format!("ws:{at}"),
        });
    }
    Ok(addr)
}

//! WebSocket bridge transport (Plan 3 Task 7), on `tokio-tungstenite`, for
//! browsers. One binary message carries one encoded envelope (no length
//! prefix); text messages are refused with `h7/wire_text_frame`.
//!
//! Plain `ws://` would carry grant tokens in clear, so `listen` takes
//! loopback IP literals only (`h7/wire_public_listen`); TLS comes from the
//! gateway in front (Decision 16), which serves ProtoWire on a WebSocket it
//! accepted itself through [`ws_conn`].

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt, future};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::transport::{Conn, ConnInfo, Listener, Transport, byte_conn};
use crate::{BoxFut, WireError};

/// How long `accept` waits for a connected client's HTTP upgrade, so one
/// silent client cannot hold the accept loop for good.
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
/// Reading ends with `Ok(None)` on a closing handshake and also when the
/// peer went away without one (reset, end of stream), as the `EnvelopeRx`
/// contract asks. Sending once the socket is closed gives `WireError::Closed`.
pub fn ws_conn<S>(ws: WebSocketStream<S>, remote: String) -> Conn
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sink, stream) = ws.split();
    let sink = sink
        .sink_map_err(send_error)
        .with(|b: Bytes| future::ready(Ok::<Message, WireError>(Message::Binary(b))));
    let stream = stream.filter_map(|m| {
        future::ready(match m {
            Ok(Message::Binary(b)) => Some(Ok(b)),
            Ok(Message::Text(_)) => Some(Err(WireError::TextFrame)),
            // tungstenite answers pings and the closing handshake itself.
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Close(_) | Message::Frame(_)) => None,
            // The stream is fused after an error, so skipping one ends it.
            Err(e) if peer_gone(&e) => None,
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
        WsError::ConnectionClosed | WsError::AlreadyClosed => WireError::Closed,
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

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let url = format!("ws://{target}/h7");
        let remote = format!("ws:{target}");
        let config = self.config();
        Box::pin(async move {
            let (ws, _resp) =
                tokio_tungstenite::connect_async_with_config(url, Some(config), true).await?;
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
            let addr: SocketAddr = at.parse().map_err(|_| WireError::BadEndpoint {
                endpoint: format!("ws:{at}"),
            })?;
            if !addr.ip().is_loopback() {
                return Err(WireError::PublicListen {
                    endpoint: format!("ws:{at}"),
                });
            }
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

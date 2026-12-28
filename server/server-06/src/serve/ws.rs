//! The WebSocket listener with the browser check (Plan 8 Task 19): loopback
//! only (Plan 3 decision 16) unless the server was started with `--public`,
//! and a browser's `Origin` must be listed in `clients.toml`
//! `[websocket] origins`; native clients send none.
//!
//! `--public` is for a container, whose loopback the host cannot reach: the
//! listener may then bind any address. Only paired client keys link either
//! way (the handshake and admission), but plain `ws://` carries grant tokens
//! in clear, so publish the port on the host's loopback or put TLS in front.
//!
//! It keeps Plan 3's listener limits: every message and frame is capped at
//! `max_frame`, and an upgrade that does not finish within
//! [`UPGRADE_TIMEOUT`] is dropped, so one silent TCP client cannot hold the
//! accept loop.

use std::net::SocketAddr;
use std::sync::Arc;

use h7_gateway::admit::ClientAdmission;
use h7_wire::transport::ws::{UPGRADE_TIMEOUT, WsTransport, ws_conn};
use h7_wire::{BoxFut, Conn, Listener, Transport, WireError};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

pub struct OriginWs {
    admission: Arc<ClientAdmission>,
    max_frame: usize,
    dial: WsTransport,
    /// `serve --public`: listen on non-loopback addresses too.
    public: bool,
}

impl OriginWs {
    /// `max_frame` caps every WebSocket message and frame (`WireConfig::max_frame`).
    pub fn new(admission: Arc<ClientAdmission>, max_frame: usize) -> OriginWs {
        OriginWs {
            admission,
            max_frame,
            dial: WsTransport::new(max_frame),
            public: false,
        }
    }

    /// Lets `listen` bind a non-loopback address (`serve --public`).
    pub fn public(mut self, public: bool) -> OriginWs {
        self.public = public;
        self
    }

    fn config(&self) -> WebSocketConfig {
        WebSocketConfig::default()
            .max_message_size(Some(self.max_frame))
            .max_frame_size(Some(self.max_frame))
    }
}

struct OriginListener {
    tcp: TcpListener,
    admission: Arc<ClientAdmission>,
    config: WebSocketConfig,
    local: String,
}

fn forbidden(why: String) -> ErrorResponse {
    let mut resp = ErrorResponse::new(Some(why));
    *resp.status_mut() = StatusCode::FORBIDDEN;
    resp
}

/// An IP literal and port; loopback only unless `public` (`ws.rs`'s helper
/// is private).
pub fn listen_addr(at: &str, public: bool) -> Result<SocketAddr, WireError> {
    let addr: SocketAddr = at.parse().map_err(|_| WireError::BadEndpoint {
        endpoint: format!("ws:{at}"),
    })?;
    if !public && !addr.ip().is_loopback() {
        return Err(WireError::PublicListen {
            endpoint: format!("ws:{at}"),
        });
    }
    Ok(addr)
}

impl Listener for OriginListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move {
            loop {
                let (tcp, peer) = self.tcp.accept().await?;
                let _ = tcp.set_nodelay(true);
                let adm = self.admission.clone();
                let check = move |req: &Request, resp: Response| {
                    let origin = req.headers().get("origin").and_then(|v| v.to_str().ok());
                    match adm.check_origin(origin) {
                        Ok(()) => Ok(resp),
                        Err(e) => Err(forbidden(format!("{}: {e}", e.code()))),
                    }
                };
                let upgrade =
                    tokio_tungstenite::accept_hdr_async_with_config(tcp, check, Some(self.config));
                // A refused browser, a broken or a silent upgrade never stops the listener.
                match tokio::time::timeout(UPGRADE_TIMEOUT, upgrade).await {
                    Ok(Ok(ws)) => return Ok(ws_conn::<TcpStream>(ws, format!("ws:{peer}"))),
                    Ok(Err(e)) => tracing::info!(peer = %peer, "websocket upgrade refused: {e}"),
                    Err(_) => {
                        tracing::info!(peer = %peer, "websocket upgrade timed out after {UPGRADE_TIMEOUT:?}")
                    }
                }
            }
        })
    }

    fn local_endpoint(&self) -> String {
        self.local.clone()
    }
}

impl Transport for OriginWs {
    fn scheme(&self) -> &'static str {
        "ws"
    }

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        self.dial.dial(target)
    }

    /// Refuses a public address before binding (`h7/wire_public_listen`),
    /// unless the server was started with `--public`.
    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_string();
        let config = self.config();
        Box::pin(async move {
            let addr = listen_addr(&at, self.public)?;
            let tcp = TcpListener::bind(addr).await?;
            let local = format!("ws:{}", tcp.local_addr()?);
            Ok(Box::new(OriginListener {
                tcp,
                admission: self.admission.clone(),
                config,
                local,
            }) as Box<dyn Listener>)
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::listen_addr;

    #[test]
    fn a_public_address_listens_only_with_public() {
        let refused = listen_addr("0.0.0.0:7457", false).unwrap_err();
        assert_eq!(refused.code(), "h7/wire_public_listen");
        assert!(listen_addr("127.0.0.1:7457", false).is_ok());
        assert!(listen_addr("0.0.0.0:7457", true).is_ok());
        assert!(listen_addr("[::]:7457", true).is_ok());
    }
}

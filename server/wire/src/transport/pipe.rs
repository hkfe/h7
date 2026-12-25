//! Local pipe / Unix socket transport (`interprocess`): Windows named
//! pipes; Unix domain sockets at a file path, never the Linux abstract
//! namespace (which any local user can reach). The listener creates a
//! missing parent directory with mode 0700, so only this user can connect.
//!
//! End of stream: `close` writes one zero-length frame (the byte `0x00`)
//! and the receiver ends its stream there. interprocess's flush and
//! shutdown are no-ops and Windows named pipes cannot half-close, so the
//! OS alone cannot tell the peer that this side is done while the
//! connection stays open. An encoded envelope is never empty, so the marker
//! cannot collide with data. A peer that just goes away still ends the
//! stream (OS end of file).

use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use futures_util::{Sink, StreamExt, future};
use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::tokio::{Listener as IpcListener, Stream as IpcStream};
use interprocess::local_socket::{ListenerOptions, Name};
use tokio_util::codec::Framed;

use crate::frame::FrameCodec;
use crate::transport::{Conn, ConnInfo, Listener, Transport, byte_conn};
use crate::{BoxFut, WireError};

/// Local sockets via `interprocess`: Windows named pipes (`pipe:name`),
/// Unix domain sockets at a file path (`pipe:/path/to/h7.sock`, parent
/// directory created 0700); frames are varint-length-delimited Protobuf.
pub struct PipeTransport {
    max_frame: usize,
}

impl PipeTransport {
    /// A pipe transport whose receivers refuse frames over `max_frame` bytes.
    pub fn new(max_frame: usize) -> PipeTransport {
        PipeTransport { max_frame }
    }
}

/// Writes the zero-length end-of-stream frame before closing the inner sink.
struct EndMarkSink<S> {
    inner: S,
    marked: bool,
}

impl<S> Sink<Bytes> for EndMarkSink<S>
where
    S: Sink<Bytes, Error = WireError> + Unpin,
{
    type Error = WireError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        Pin::new(&mut self.inner).poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, item: Bytes) -> Result<(), WireError> {
        Pin::new(&mut self.inner).start_send(item)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        if !self.marked {
            ready!(Pin::new(&mut self.inner).poll_ready(cx))?;
            Pin::new(&mut self.inner).start_send(Bytes::new())?;
            self.marked = true;
        }
        Pin::new(&mut self.inner).poll_close(cx)
    }
}

fn conn(io: IpcStream, name: &str, max_frame: usize) -> Conn {
    let (sink, stream) = Framed::new(io, FrameCodec::new(max_frame)).split();
    let sink = EndMarkSink {
        inner: sink,
        marked: false,
    };
    // `take_while` ends (and fuses) the stream at the end-of-stream frame.
    let stream = stream.take_while(|f| future::ready(!matches!(f, Ok(b) if b.is_empty())));
    let info = ConnInfo {
        transport: "pipe",
        remote: format!("pipe:{name}"),
        tls_peer_key: None,
        channel_binding: None,
    };
    byte_conn(sink, stream, info)
}

#[cfg(unix)]
fn name_of(at: &str) -> std::io::Result<Name<'_>> {
    use interprocess::local_socket::GenericFilePath;
    at.to_fs_name::<GenericFilePath>()
}

#[cfg(windows)]
fn name_of(at: &str) -> std::io::Result<Name<'_>> {
    use interprocess::local_socket::GenericNamespaced;
    at.to_ns_name::<GenericNamespaced>()
}

/// Unix: make the socket's directory private before binding in it. An
/// existing directory is left as it is.
#[cfg(unix)]
fn private_parent(at: &str) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(dir) = std::path::Path::new(at).parent()
        && !dir.as_os_str().is_empty()
        && !dir.exists()
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    Ok(())
}

#[cfg(windows)]
fn private_parent(_at: &str) -> std::io::Result<()> {
    Ok(())
}

struct PipeListener {
    name: String,
    inner: IpcListener,
    max_frame: usize,
}

impl Listener for PipeListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move {
            let io = self.inner.accept().await?;
            Ok(conn(io, &self.name, self.max_frame))
        })
    }

    fn local_endpoint(&self) -> String {
        format!("pipe:{}", self.name)
    }
}

impl Transport for PipeTransport {
    fn scheme(&self) -> &'static str {
        "pipe"
    }

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let target = target.to_owned();
        Box::pin(async move {
            let io = IpcStream::connect(name_of(&target)?).await?;
            Ok(conn(io, &target, self.max_frame))
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        Box::pin(async move {
            private_parent(&at)?;
            let inner = ListenerOptions::new().name(name_of(&at)?).create_tokio()?;
            Ok(Box::new(PipeListener {
                name: at,
                inner,
                max_frame: self.max_frame,
            }) as Box<dyn Listener>)
        })
    }
}

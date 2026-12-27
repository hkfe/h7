//! Local pipe / Unix socket transport (`interprocess`): Windows named
//! pipes; Unix domain sockets at a file path, never the Linux abstract
//! namespace (which any local user can reach).
//!
//! Endpoints: a bare name (no `/`, such as `pipe:h7`) is portable. On
//! Windows it is the named pipe `\\.\pipe\h7`; on Unix it is the socket
//! `<run dir>/h7.sock`, where the run dir is `$XDG_RUNTIME_DIR/h7` if that
//! variable is set, else `<temp dir>/h7-<uid>`. On Unix a name with a `/`
//! is used as a socket path as given.
//!
//! Unix access: `listen` creates the socket's directory with mode 0700 if
//! it is missing, and refuses (`h7/wire_io`) a directory that is not owned
//! by this user or that group or other can access, so only this user can
//! connect. A socket file left by a crashed server (nobody accepts on it)
//! is removed and bound again; a live server's socket is never taken.
//!
//! Windows access: the pipe gets the default named-pipe security
//! descriptor, which lets other local accounts open it for reading. The
//! node-key handshake still authenticates every peer; an owner-only
//! descriptor is a later hardening step.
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

/// Local sockets via `interprocess`: `pipe:name` (a Windows named pipe, or
/// a Unix socket in this user's private run dir) or, on Unix,
/// `pipe:/path/to/h7.sock`; frames are varint-length-delimited Protobuf.
/// See the module docs for where sockets live and who can connect.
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
    // `remote` is the pipe endpoint as given, on both sides: a local
    // socket has no distinct far-end address (logs only).
    let info = ConnInfo {
        transport: "pipe",
        remote: format!("pipe:{name}"),
        tls_peer_key: None,
        channel_binding: None,
    };
    byte_conn(sink, stream, info)
}

/// Where an endpoint lives: a socket path on Unix, a pipe name on Windows.
#[cfg(unix)]
type Place = std::path::PathBuf;
#[cfg(windows)]
type Place = String;

/// Why a pipe endpoint was refused, carried inside the `io::Error` the
/// socket calls return (spec 10.2: no plain-string errors).
#[cfg(unix)]
#[derive(Debug, thiserror::Error)]
enum PipeRefusal {
    #[error("empty pipe endpoint")]
    EmptyEndpoint,
    #[error(
        "socket directory {} must be a directory owned by uid {uid} with no group or other access (mode 0700)",
        dir.display()
    )]
    SharedDirectory { dir: std::path::PathBuf, uid: u32 },
}

#[cfg(unix)]
fn place(at: &str) -> std::io::Result<Place> {
    use std::path::PathBuf;
    if at.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            PipeRefusal::EmptyEndpoint,
        ));
    }
    if at.contains('/') {
        Ok(PathBuf::from(at))
    } else {
        Ok(run_dir().join(format!("{at}.sock")))
    }
}

#[cfg(windows)]
fn place(at: &str) -> std::io::Result<Place> {
    Ok(at.to_owned())
}

/// This user's private directory for bare-name sockets.
#[cfg(unix)]
fn run_dir() -> std::path::PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) if !d.is_empty() => std::path::PathBuf::from(d).join("h7"),
        _ => std::env::temp_dir().join(format!("h7-{}", euid())),
    }
}

#[cfg(unix)]
fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
fn name_of(at: &Place) -> std::io::Result<Name<'_>> {
    use interprocess::local_socket::GenericFilePath;
    at.as_path().to_fs_name::<GenericFilePath>()
}

#[cfg(windows)]
fn name_of(at: &Place) -> std::io::Result<Name<'_>> {
    use interprocess::local_socket::GenericNamespaced;
    at.as_str().to_ns_name::<GenericNamespaced>()
}

/// Unix: make sure the socket's directory is private to this user before
/// binding in it: create it 0700 if missing, then check whatever is there
/// (no exists-then-create race; an existing directory must pass too).
#[cfg(unix)]
fn private_parent(at: &Place) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let Some(dir) = at.parent().filter(|d| !d.as_os_str().is_empty()) else {
        return Ok(());
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = std::fs::metadata(dir)?;
    let uid = euid();
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            PipeRefusal::SharedDirectory {
                dir: dir.to_path_buf(),
                uid,
            },
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn private_parent(_at: &Place) -> std::io::Result<()> {
    Ok(())
}

fn bind(at: &Place) -> std::io::Result<IpcListener> {
    ListenerOptions::new().name(name_of(at)?).create_tokio()
}

/// Binds, reclaiming a Unix socket file that a dead server left behind:
/// on `AddrInUse`, probe it; if nobody accepts (`ConnectionRefused`),
/// remove it and bind once more. A live server keeps its socket.
#[cfg(unix)]
async fn bind_reclaiming(at: &Place) -> std::io::Result<IpcListener> {
    match bind(at) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            match IpcStream::connect(name_of(at)?).await {
                Err(probe) if probe.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(at)?;
                    bind(at)
                }
                _ => Err(e),
            }
        }
        other => other,
    }
}

#[cfg(windows)]
async fn bind_reclaiming(at: &Place) -> std::io::Result<IpcListener> {
    bind(at)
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
            let io = IpcStream::connect(name_of(&place(&target)?)?).await?;
            Ok(conn(io, &target, self.max_frame))
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        Box::pin(async move {
            let place = place(&at)?;
            private_parent(&place)?;
            let inner = bind_reclaiming(&place).await?;
            Ok(Box::new(PipeListener {
                name: at,
                inner,
                max_frame: self.max_frame,
            }) as Box<dyn Listener>)
        })
    }
}

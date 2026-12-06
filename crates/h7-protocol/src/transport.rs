//! Local-socket transport: a named pipe on Windows, a Unix socket elsewhere.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

#[cfg(unix)]
use interprocess::local_socket::GenericFilePath;
#[cfg(windows)]
use interprocess::local_socket::GenericNamespaced;
use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

type RawStream = interprocess::local_socket::tokio::Stream;
type RawListener = interprocess::local_socket::tokio::Listener;

/// A connected local socket. Reads and writes go straight to the underlying
/// `interprocess` stream; the wrapper exists for what happens on drop.
///
/// On Windows, `interprocess` marks a named-pipe stream "needs flush" on every
/// write, and its `poll_flush` here is a no-op, so the mark is never cleared.
/// Dropping a marked stream hands it to a process-wide "linger" queue whose
/// thread calls `FlushFileBuffers` (which blocks until the peer has read
/// everything or closed) before closing the handle, one stream at a time
/// (extra threads start only past a 64-entry backlog). If the peer
/// never reads, or its own close is queued behind on that same thread, the
/// thread blocks for good and no pipe dropped later in the process is ever
/// closed: peers stop seeing end of stream. `Drop` below opts out of that.
#[derive(Debug)]
pub struct Stream(RawStream);

impl Drop for Stream {
    fn drop(&mut self) {
        // Closing a named-pipe handle does not discard what has already been
        // written into the pipe: the peer can still read it before it sees end
        // of stream (mio, under tokio, also lets a write still in flight
        // complete rather than cancelling it). So the linger only bought
        // waiting for the peer to read, which we neither need nor can afford.
        // `assume_flushed` clears the mark so the handle closes right here.
        #[cfg(windows)]
        {
            let RawStream::NamedPipe(pipe) = &self.0;
            pipe.inner().assume_flushed();
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// Listens for local-socket connections; see [`bind`].
#[derive(Debug)]
pub struct Listener(RawListener);

impl Listener {
    pub async fn accept(&self) -> io::Result<Stream> {
        self.0.accept().await.map(Stream)
    }
}

/// FNV-1a, 64 bit.
#[cfg(any(windows, test))]
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Pipe name without the `\.\pipe\` prefix: `h7-<username>`, plus a hash of
/// `H7_HOME` when it is set so every test home gets its own pipe.
#[cfg(any(windows, test))]
fn pipe_name(username: &str, h7_home: Option<&std::ffi::OsStr>) -> String {
    let user: String = username
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    match h7_home {
        None => format!("h7-{user}"),
        Some(home) => format!(
            "h7-{user}-{:016x}",
            fnv1a(home.to_string_lossy().as_bytes())
        ),
    }
}

#[cfg(windows)]
fn socket_name() -> io::Result<Name<'static>> {
    let username = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
    let name = pipe_name(&username, std::env::var_os("H7_HOME").as_deref());
    name.to_ns_name::<GenericNamespaced>()
}

#[cfg(unix)]
fn socket_path() -> std::path::PathBuf {
    crate::paths::home_dir().join("h7.sock")
}

#[cfg(unix)]
fn socket_name() -> io::Result<Name<'static>> {
    socket_path().to_fs_name::<GenericFilePath>()
}

/// Creates the home directory if needed and starts listening.
///
/// Fails with `ErrorKind::AddrInUse` if a live server already owns the name.
pub fn bind() -> io::Result<Listener> {
    std::fs::create_dir_all(crate::paths::home_dir())?;
    #[cfg(unix)]
    restrict_home_permissions()?;
    #[cfg(unix)]
    remove_stale_socket()?;
    let listener = ListenerOptions::new()
        .name(socket_name()?)
        .create_tokio()
        .map_err(map_bind_error)?;
    #[cfg(unix)]
    restrict_socket_permissions()?;
    Ok(Listener(listener))
}

/// Windows reports a second listener on a live pipe name as `ERROR_ACCESS_DENIED`
/// (the first instance was created with `FILE_FLAG_FIRST_PIPE_INSTANCE`); report
/// it as `AddrInUse` like Unix does.
fn map_bind_error(err: io::Error) -> io::Error {
    #[cfg(windows)]
    if err.raw_os_error() == Some(5) {
        return io::Error::new(
            io::ErrorKind::AddrInUse,
            "an H7 server is already listening",
        );
    }
    err
}

/// Home directory is owner-only so no other user can reach the socket inside it,
/// whatever the umask was when the socket was created.
#[cfg(unix)]
fn restrict_home_permissions() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        crate::paths::home_dir(),
        std::fs::Permissions::from_mode(0o700),
    )
}

/// Probes the socket path with a connect:
/// - success: a live server owns it (`AddrInUse`);
/// - `ConnectionRefused`: the file is stale (or not a socket) and is deleted;
/// - `NotFound`: nothing to remove;
/// - anything else (`EACCES`, `WouldBlock` on a full backlog, `EINTR`, ...)
///   says nothing about staleness, so it is returned and nothing is deleted.
///
/// This check-delete-bind sequence is not race-free between two servers
/// starting at once. Callers must hold the `server.lock` file lock (see
/// `paths::lock_file`) around `bind`; the client auto-start code does.
#[cfg(unix)]
fn remove_stale_socket() -> io::Result<()> {
    use interprocess::local_socket::traits::Stream as _;

    match interprocess::local_socket::Stream::connect(socket_name()?) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "an H7 server is already listening",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            match std::fs::remove_file(socket_path()) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
        Err(e) => Err(e),
    }
}

/// Owner-only access. Done with `chmod` after `bind` rather than
/// `ListenerOptionsExt::mode`, which returns `Unsupported` on macOS.
#[cfg(unix)]
fn restrict_socket_permissions() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(socket_path(), std::fs::Permissions::from_mode(0o600))
}

pub async fn connect() -> io::Result<Stream> {
    RawStream::connect(socket_name()?).await.map(Stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{MessageReader, write_message};
    use crate::rpc::{Message, Request};
    use crate::test_support::TempHome;
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn echo_round_trip() {
        let _home = TempHome::new();
        let listener = bind().unwrap();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (r, mut w) = tokio::io::split(stream);
            let mut reader = MessageReader::new(r);
            let msg = reader.next().await.unwrap().unwrap();
            write_message(&mut w, &msg).await.unwrap();
        });

        let stream = connect().await.unwrap();
        let (r, mut w) = tokio::io::split(stream);
        let mut reader = MessageReader::new(r);
        let sent = Message::Request(Request::new(1, "ping", json!({"a": 1})));
        write_message(&mut w, &sent).await.unwrap();
        assert_eq!(reader.next().await.unwrap(), Some(sent));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn second_bind_is_addr_in_use() {
        let _home = TempHome::new();
        let _first = bind().unwrap();
        let err = bind().expect_err("second bind must fail");
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse, "{err:?}");
    }

    #[tokio::test]
    async fn connect_without_listener_fails_fast() {
        let _home = TempHome::new();
        let result = tokio::time::timeout(Duration::from_secs(1), connect())
            .await
            .expect("connect must not hang");
        let err = result.expect_err("no listener, so connect must fail");
        assert_ne!(err.kind(), io::ErrorKind::Unsupported, "{err:?}");
    }

    /// Regression: on Windows, dropping a pipe end whose peer still had unread
    /// data used to block `interprocess`'s process-wide close thread, so no
    /// pipe dropped later in the process ever closed its handle.
    #[tokio::test]
    async fn dropping_a_stream_with_unread_data_does_not_wedge_later_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const LIMIT: Duration = Duration::from_secs(2);
        let _home = TempHome::new();
        let listener = bind().unwrap();

        let (a, server_a) =
            tokio::time::timeout(LIMIT, async { tokio::join!(connect(), listener.accept()) })
                .await
                .expect("connect A timed out");
        let (mut a, mut server_a) = (a.unwrap(), server_a.unwrap());
        // Both ends write, so both have something to flush when dropped. The
        // server side offers more than A's background read (64 KiB in mio) and
        // the pipe buffer can absorb, so A really has unread data. One `write`,
        // not `write_all`: a Unix socket takes only what fits in its buffer.
        a.write_all(b"from a\n").await.unwrap();
        let unread = vec![b'x'; 1 << 20];
        let written = tokio::time::timeout(LIMIT, server_a.write(&unread))
            .await
            .expect("write to A timed out")
            .unwrap();
        assert!(written > 0);
        let mut buf = [0u8; 7];
        tokio::time::timeout(LIMIT, server_a.read_exact(&mut buf))
            .await
            .expect("read from A timed out")
            .unwrap();
        // The server side goes first while A, still open, has unread data.
        drop(server_a);
        drop(a);

        let (b, server_b) =
            tokio::time::timeout(LIMIT, async { tokio::join!(connect(), listener.accept()) })
                .await
                .expect("connect B timed out");
        let (mut b, mut server_b) = (b.unwrap(), server_b.unwrap());
        b.write_all(b"from b\n").await.unwrap();
        tokio::time::timeout(LIMIT, server_b.read_exact(&mut buf))
            .await
            .expect("read from B timed out")
            .unwrap();
        drop(b);
        let n = tokio::time::timeout(LIMIT, server_b.read(&mut buf))
            .await
            .expect("the server side of B never saw end of stream")
            .unwrap();
        assert_eq!(n, 0, "expected end of stream");
    }

    #[test]
    fn pipe_name_is_stable_and_distinct_per_home() {
        use std::ffi::OsStr;
        assert_eq!(pipe_name("al ice", None), "h7-al_ice");
        let a = pipe_name("u", Some(OsStr::new("/tmp/a")));
        assert_eq!(a, pipe_name("u", Some(OsStr::new("/tmp/a"))));
        assert_ne!(a, pipe_name("u", Some(OsStr::new("/tmp/b"))));
        assert_eq!(a.len(), "h7-u-".len() + 16);
        // Known FNV-1a vector: hash of "a".
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_socket_file_is_replaced_and_mode_is_0600() {
        use std::os::unix::fs::PermissionsExt;
        let home = TempHome::new();
        let path = home.path().join("h7.sock");
        std::fs::write(&path, b"stale").unwrap();
        let _listener = bind().unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let home_mode = std::fs::metadata(home.path()).unwrap().permissions().mode();
        assert_eq!(home_mode & 0o777, 0o700);
        connect().await.unwrap();
    }
}

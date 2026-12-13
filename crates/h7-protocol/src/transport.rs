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

/// Pipe name without the `\.\pipe\` prefix: `h7-<username>-<hash>`, plus a
/// hash of the home when `H7_HOME` is set so every home gets its own pipe.
///
/// `<username>` is only there to be readable: it has every character other
/// than an ASCII letter or digit replaced, so two user names can look the
/// same in it (`j.smith` and `j_smith`). `<hash>` is of the exact user name
/// and keeps their pipes apart.
///
/// Client and server must derive the same name. Builds from before the user
/// name hash was added used `h7-<username>` (and hashed `H7_HOME` as written,
/// not made absolute), so a server started by such a build is not found by a
/// newer client, and the other way round: stop the old server with the old
/// build.
#[cfg(any(windows, test))]
fn pipe_name(username: &str, h7_home: Option<&std::ffi::OsStr>) -> String {
    let user: String = username
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let user_hash = fnv1a(username.as_bytes());
    match h7_home {
        None => format!("h7-{user}-{user_hash:016x}"),
        Some(home) => format!(
            "h7-{user}-{user_hash:016x}-{:016x}",
            fnv1a(home.to_string_lossy().as_bytes())
        ),
    }
}

#[cfg(windows)]
fn socket_name() -> io::Result<Name<'static>> {
    let username = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
    // The absolute home, as in `paths::home_dir`: the auto-started server is
    // handed it in that form, and a relative one means a different home in
    // each working directory. `H7_HOME` set to the default home counts as
    // unset: sessions' bridges are always handed it, also by a server that
    // runs on the default home without it.
    let home = crate::paths::non_default_home();
    let name = pipe_name(&username, home.as_deref().map(std::path::Path::as_os_str));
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

/// Who may use the server's named pipe: the user the server runs as, and
/// nobody else.
///
/// The server creates the pipe owned by its user, with an access list that
/// names only that user ([`owner_only`]); without one, Windows lets every
/// user on the machine read from it. A client checks who owns the pipe it
/// has connected to before it sends anything ([`verify_owner`]): a pipe of
/// this name that another user created first would otherwise be taken for
/// the server.
#[cfg(windows)]
mod pipe_security {
    use std::io;
    use std::os::windows::io::{AsRawHandle, BorrowedHandle};

    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use widestring::{U16CStr, U16CString};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// A security identifier: a user, here.
    pub(super) struct Sid {
        /// Holds the SID. `u64`s rather than bytes, so that it is aligned
        /// for the `TOKEN_USER` Windows writes in front of a token's SID.
        buffer: Vec<u64>,
        /// Where in `buffer` the SID starts, in bytes.
        offset: usize,
    }

    impl Sid {
        /// The user this process runs as.
        pub(super) fn current_user() -> io::Result<Sid> {
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: the pseudo-handle of the current process is always
            // valid, and `token` is a valid place for the handle.
            if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let user = Sid::of_token(token);
            // SAFETY: `token` was opened above and is closed nowhere else.
            unsafe { CloseHandle(token) };
            user
        }

        fn of_token(token: HANDLE) -> io::Result<Sid> {
            let mut needed = 0u32;
            // SAFETY: no buffer and a length of 0 are allowed: the call
            // fails and stores the size it needs in `needed`.
            if unsafe {
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed)
            } == 0
            {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER.cast_signed()) {
                    return Err(error);
                }
            }
            let words = usize::try_from(needed)
                .map_err(io::Error::other)?
                .div_ceil(size_of::<u64>());
            let mut buffer = vec![0u64; words];
            let bytes = std::mem::size_of_val(buffer.as_slice());
            if bytes < size_of::<TOKEN_USER>() {
                return Err(io::Error::other("no user in the process token"));
            }
            // SAFETY: `buffer` is writable for `bytes` bytes, which is what
            // the call is told (`bytes` came from a `u32`, rounded up by
            // less than 8).
            let filled = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    u32::try_from(bytes).map_err(io::Error::other)?,
                    &mut needed,
                )
            };
            if filled == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the call succeeded, so `buffer` starts with a
            // `TOKEN_USER`; it is large enough (checked above) and aligned
            // for one (it is a `u64` buffer).
            let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
            // The SID follows the `TOKEN_USER` in the same buffer.
            let offset = (sid as usize)
                .checked_sub(buffer.as_ptr() as usize)
                .filter(|offset| *offset < bytes)
                .ok_or_else(|| io::Error::other("the token's user SID is outside its buffer"))?;
            Ok(Sid { buffer, offset })
        }

        fn as_ptr(&self) -> PSID {
            // Within `buffer`: `offset` was checked when it was computed.
            self.buffer
                .as_ptr()
                .cast::<u8>()
                .wrapping_add(self.offset)
                .cast_mut()
                .cast()
        }

        /// The SID as text, `S-1-5-21-...`.
        pub(super) fn string(&self) -> io::Result<String> {
            let mut text: *mut u16 = std::ptr::null_mut();
            // SAFETY: `as_ptr` points to a valid SID, and `text` is a valid
            // place for the pointer to the result.
            if unsafe { ConvertSidToStringSidW(self.as_ptr(), &mut text) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: on success `text` points to a NUL-terminated string,
            // which stays allocated until the `LocalFree` below.
            let string = unsafe { U16CStr::from_ptr_str(text) }.to_string_lossy();
            // SAFETY: the string was allocated for us with `LocalAlloc` and
            // is not used after this.
            unsafe { LocalFree(text.cast()) };
            Ok(string)
        }
    }

    /// A security descriptor for the pipe: owned by `user`, and open to
    /// `user` alone.
    pub(super) fn owner_only(user: &Sid) -> io::Result<SecurityDescriptor> {
        let sid = user.string()?;
        // `O:` the owner. `D:` the access list: `P`, protected, so that it
        // is exactly what is written here, and one entry that allows (`A`)
        // all access (`GA`) to the user. Whoever has no entry has no access.
        let sddl = format!("O:{sid}D:P(A;;GA;;;{sid})");
        let sddl = U16CString::from_str(&sddl)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        SecurityDescriptor::deserialize(&sddl)
    }

    /// Fails with `PermissionDenied` unless the pipe behind `pipe` (either
    /// end of it) is owned by `expected`.
    ///
    /// The owner of a pipe is the user who created its first instance, or
    /// the owner that user named, and a user can name only itself (or, as an
    /// administrator, anyone: but an administrator can reach the server's
    /// memory anyway). So a pipe owned by us was created by us.
    pub(super) fn verify_owner(pipe: BorrowedHandle<'_>, expected: &Sid) -> io::Result<()> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `pipe` is an open handle for as long as it is borrowed;
        // `owner` and `descriptor` are valid places for the results, and the
        // parts not asked for may be null.
        let status = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status.cast_signed()));
        }
        // SAFETY: on success `owner` is null or points to a valid SID inside
        // `descriptor`, which is still allocated; `expected` is a valid SID.
        let ours = !owner.is_null() && unsafe { EqualSid(owner, expected.as_ptr()) } != 0;
        // SAFETY: `descriptor` was allocated for us with `LocalAlloc`;
        // neither it nor `owner`, which points into it, is used after this.
        unsafe { LocalFree(descriptor) };
        if ours {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the H7 pipe is owned by another user; not talking to it",
            ))
        }
    }

    #[cfg(test)]
    impl Sid {
        /// The local system account: a user that is never the one running
        /// the tests' client.
        pub(super) fn local_system() -> Sid {
            use windows_sys::Win32::Security::{
                CreateWellKnownSid, SECURITY_MAX_SID_SIZE, WinLocalSystemSid,
            };
            let mut buffer = vec![0u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(8)];
            let mut size = SECURITY_MAX_SID_SIZE;
            // SAFETY: `buffer` is writable for `size` bytes.
            let made = unsafe {
                CreateWellKnownSid(
                    WinLocalSystemSid,
                    std::ptr::null_mut(),
                    buffer.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            assert_ne!(made, 0, "{}", io::Error::last_os_error());
            Sid { buffer, offset: 0 }
        }
    }
}

/// Creates the home directory if needed and starts listening.
///
/// Only the current user can connect: on Unix the socket and the home
/// directory around it are owner-only; on Windows the pipe is created with a
/// security descriptor that names the user alone (see `pipe_security`).
///
/// Fails with `ErrorKind::AddrInUse` if a live server already owns the name.
pub fn bind() -> io::Result<Listener> {
    std::fs::create_dir_all(crate::paths::home_dir())?;
    #[cfg(unix)]
    restrict_home_permissions()?;
    #[cfg(unix)]
    remove_stale_socket()?;
    let options = ListenerOptions::new().name(socket_name()?);
    // Without this, every user of the machine could read from the pipe.
    #[cfg(windows)]
    let options = {
        use interprocess::os::windows::local_socket::ListenerOptionsExt as _;
        let user = pipe_security::Sid::current_user()?;
        options.security_descriptor(pipe_security::owner_only(&user)?)
    };
    let listener = options.create_tokio().map_err(map_bind_error)?;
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

/// Clears the socket path for `bind`:
/// - nothing there: nothing to remove;
/// - something that is not a socket (say a regular file): removed without
///   probing, because `connect` to it fails with an errno that varies by
///   platform (`ECONNREFUSED` on Linux, `ENOTSOCK` on macOS/BSD). A
///   directory is not removed: `remove_file` fails and the error is returned;
/// - a socket: probed with a connect. Success means a live server owns it
///   (`AddrInUse`) and it is never removed; `ConnectionRefused` means it is
///   stale and is deleted; anything else (`EACCES`, `WouldBlock` on a full
///   backlog, `EINTR`, ...) says nothing about staleness, so it is returned
///   and nothing is deleted.
///
/// This check-delete-bind sequence is not race-free by itself between two
/// servers starting at once: the callers serialise it with the `server.lock`
/// file lock (see `paths::lock_file`). The server holds it while it binds,
/// and a client that auto-starts a server holds it, for that server, from
/// before it spawns it until it accepts connections.
#[cfg(unix)]
fn remove_stale_socket() -> io::Result<()> {
    remove_stale_socket_at(&socket_path())
}

#[cfg(unix)]
fn remove_stale_socket_at(path: &std::path::Path) -> io::Result<()> {
    use interprocess::local_socket::traits::Stream as _;
    use std::os::unix::fs::FileTypeExt;

    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !metadata.file_type().is_socket() {
        return remove_if_present(path);
    }
    let name = path.to_fs_name::<GenericFilePath>()?;
    match interprocess::local_socket::Stream::connect(name).map_err(map_connect_error) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "an H7 server is already listening",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => remove_if_present(path),
        Err(e) => Err(e),
    }
}

/// Deletes `path`; already gone counts as success.
#[cfg(unix)]
fn remove_if_present(path: &std::path::Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// `ENOTSOCK` from `connect` means the socket path holds something that is
/// not a socket, so no server can be listening there: report it as
/// `ConnectionRefused`, which is what Linux returns in that case and what
/// callers treat as "not running". `std` has no `ErrorKind` for it and its
/// value differs by platform (and by Linux architecture), so it comes from
/// `libc`.
#[cfg(unix)]
fn map_connect_error(err: io::Error) -> io::Error {
    if err.raw_os_error() == Some(libc::ENOTSOCK) {
        return io::Error::new(io::ErrorKind::ConnectionRefused, err);
    }
    err
}

/// Owner-only access. Done with `chmod` after `bind` rather than
/// `ListenerOptionsExt::mode`, which returns `Unsupported` on macOS.
#[cfg(unix)]
fn restrict_socket_permissions() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(socket_path(), std::fs::Permissions::from_mode(0o600))
}

/// Connects to the server of this home.
///
/// On Windows, fails with `ErrorKind::PermissionDenied` if the pipe was not
/// created by the current user (see `pipe_security`). On Unix the socket is
/// trusted for where it is: inside the home directory, which only its owner
/// can enter.
pub async fn connect() -> io::Result<Stream> {
    let result = RawStream::connect(socket_name()?).await;
    #[cfg(unix)]
    let result = result.map_err(map_connect_error);
    let stream = result.map(Stream)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        let RawStream::NamedPipe(pipe) = &stream.0;
        let user = pipe_security::Sid::current_user()?;
        pipe_security::verify_owner(pipe.as_handle(), &user)?;
    }
    Ok(stream)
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

    /// "Fast" means it fails instead of waiting for a server to appear (as a
    /// named-pipe wait would). The bound is generous so a loaded CI machine
    /// does not trip it; a hang would still blow through it.
    #[tokio::test]
    async fn connect_without_listener_fails_fast() {
        let _home = TempHome::new();
        let result = tokio::time::timeout(Duration::from_secs(5), connect())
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

    /// What `pipe`'s security descriptor says about its owner and who may
    /// use it, in the security descriptor string format.
    #[cfg(windows)]
    fn owner_and_access(pipe: std::os::windows::io::BorrowedHandle<'_>) -> String {
        use interprocess::os::windows::security_descriptor::{
            AsSecurityDescriptorExt, BorrowedSecurityDescriptor,
        };
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

        let parts = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `pipe` is open while borrowed; only the descriptor is
        // asked for, and `descriptor` is a valid place for it.
        let status = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                parts,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, 0, "GetSecurityInfo failed");
        // SAFETY: `descriptor` is a valid security descriptor until the
        // `LocalFree` below, and the borrow ends before it.
        let text = unsafe { BorrowedSecurityDescriptor::from_ptr(descriptor) }
            .serialize(parts, |text| text.to_string_lossy())
            .unwrap();
        // SAFETY: allocated for us with `LocalAlloc`, not used after this.
        unsafe { LocalFree(descriptor) };
        text
    }

    /// "Owned by `user`, all access for `user` and nobody else", written the
    /// way Windows writes it back: for a well-known account it prints an
    /// alias (`LA` for the built-in Administrator, as on CI machines) where
    /// the identifier was given.
    #[cfg(windows)]
    fn owner_only_as_windows_writes_it(user: &str) -> String {
        use interprocess::os::windows::security_descriptor::{
            AsSecurityDescriptorExt, SecurityDescriptor,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

        // `FA`, all access to a file, is what the `GA` asked for means for a pipe.
        let sddl =
            widestring::U16CString::from_str(format!("O:{user}D:P(A;;FA;;;{user})")).unwrap();
        SecurityDescriptor::deserialize(&sddl)
            .unwrap()
            .serialize(
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                |text| text.to_string_lossy(),
            )
            .unwrap()
    }
    /// The pipe is owned by the user who runs the server and lets that user
    /// in and nobody else, and that user's client connects to it.
    ///
    /// Not tested, for want of a second account on the test machine: that
    /// another user is in fact refused by Windows, and that a client refuses
    /// a pipe another user really created (the next test covers the check
    /// with a made-up expectation instead).
    #[cfg(windows)]
    #[tokio::test]
    async fn the_pipe_is_owned_by_and_open_to_the_current_user_only() {
        use std::os::windows::io::AsHandle;
        const LIMIT: Duration = Duration::from_secs(5);
        let _home = TempHome::new();
        let listener = bind().unwrap();
        let (client, server) =
            tokio::time::timeout(LIMIT, async { tokio::join!(connect(), listener.accept()) })
                .await
                .expect("connect timed out");
        let (client, _server) = (
            client.expect("a same-user client must connect"),
            server.unwrap(),
        );

        let user = pipe_security::Sid::current_user()
            .unwrap()
            .string()
            .unwrap();
        assert!(user.starts_with("S-1-"), "{user}");
        let RawStream::NamedPipe(pipe) = &client.0;
        assert_eq!(
            owner_and_access(pipe.as_handle()),
            owner_only_as_windows_writes_it(&user)
        );

        // Every later instance of the pipe is as closed as the first.
        let (second, server) =
            tokio::time::timeout(LIMIT, async { tokio::join!(connect(), listener.accept()) })
                .await
                .expect("the second connect timed out");
        let (second, _server) = (second.unwrap(), server.unwrap());
        let RawStream::NamedPipe(pipe) = &second.0;
        assert_eq!(
            owner_and_access(pipe.as_handle()),
            owner_only_as_windows_writes_it(&user)
        );
    }

    /// The client's check of the pipe's owner: it passes for the user who
    /// created the pipe and fails for any other.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_owner_check_passes_for_us_and_fails_for_another_user() {
        use std::os::windows::io::AsHandle;
        let _home = TempHome::new();
        let listener = bind().unwrap();
        let (client, server) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                RawStream::connect(socket_name().unwrap()),
                listener.accept()
            )
        })
        .await
        .expect("connect timed out");
        let (client, _server) = (Stream(client.unwrap()), server.unwrap());
        let RawStream::NamedPipe(pipe) = &client.0;

        let us = pipe_security::Sid::current_user().unwrap();
        pipe_security::verify_owner(pipe.as_handle(), &us).unwrap();
        let someone_else = pipe_security::Sid::local_system();
        let err = pipe_security::verify_owner(pipe.as_handle(), &someone_else)
            .expect_err("the pipe is not owned by the system account");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err:?}");
    }

    #[test]
    fn pipe_name_is_stable_and_distinct_per_home() {
        use std::ffi::OsStr;
        assert_eq!(
            pipe_name("al ice", None),
            format!("h7-al_ice-{:016x}", fnv1a(b"al ice"))
        );
        let a = pipe_name("u", Some(OsStr::new("/tmp/a")));
        assert_eq!(a, pipe_name("u", Some(OsStr::new("/tmp/a"))));
        assert_ne!(a, pipe_name("u", Some(OsStr::new("/tmp/b"))));
        assert_eq!(a.len(), "h7-u-".len() + 16 + 1 + 16);
        // Known FNV-1a vector: hash of "a".
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    /// User names that differ only in characters the pipe name cannot carry
    /// must not share a pipe.
    #[test]
    fn pipe_names_differ_for_users_that_sanitise_alike() {
        use std::ffi::OsStr;
        assert_ne!(pipe_name("j.smith", None), pipe_name("j_smith", None));
        assert_ne!(pipe_name("j smith", None), pipe_name("j-smith", None));
        let home = Some(OsStr::new("/tmp/a"));
        assert_ne!(pipe_name("j.smith", home), pipe_name("j_smith", home));
        assert_eq!(pipe_name("j.smith", None), pipe_name("j.smith", None));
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

    /// Covers the "not a socket" branch directly: the file goes without a
    /// connect probe, whatever errno this kernel would have given.
    #[cfg(unix)]
    #[test]
    fn a_regular_file_at_the_socket_path_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h7.sock");
        std::fs::write(&path, b"stale").unwrap();
        remove_stale_socket_at(&path).unwrap();
        assert!(!path.exists(), "the regular file was left in place");
        // Nothing there is fine too.
        remove_stale_socket_at(&path).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_socket_is_never_removed() {
        let home = TempHome::new();
        let _listener = bind().unwrap();
        let path = home.path().join("h7.sock");
        let err = remove_stale_socket_at(&path).expect_err("a live socket must not be cleared");
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse, "{err:?}");
        assert!(path.exists(), "the live socket was removed");
    }

    #[cfg(unix)]
    #[test]
    fn enotsock_from_connect_means_refused() {
        let err = map_connect_error(io::Error::from_raw_os_error(libc::ENOTSOCK));
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused, "{err:?}");
        let other = map_connect_error(io::Error::from_raw_os_error(libc::EACCES));
        assert_eq!(other.kind(), io::ErrorKind::PermissionDenied, "{other:?}");
    }
}

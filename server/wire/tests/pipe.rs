//! Unix socket rules of the pipe transport: where sockets live and who can
//! reach them. What every pipe conn does (Windows named pipes included) is
//! the transport contract, in tests/transport_contract.rs.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU32, Ordering};

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::Transport;
use h7_wire::transport::pipe::PipeTransport;

/// A fresh bare endpoint name: a socket in this user's private run dir
/// (reclaimed when the listener drops).
fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "h7-wire-test-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

#[tokio::test]
async fn the_unix_socket_lives_in_a_private_directory() {
    use std::os::unix::fs::PermissionsExt;
    let t = PipeTransport::new(1 << 20);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("run");
    let path = dir.join("s.sock").to_string_lossy().into_owned();
    let _listener = t.listen(&path).await.unwrap();
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

/// A 0700 directory inside `tmp` (temp dirs themselves may be 0755).
fn private_dir(tmp: &tempfile::TempDir) -> std::path::PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let dir = tmp.path().join("run");
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    dir
}

/// This user's uid, from a file this process just created.
fn my_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    tempfile::tempfile().unwrap().metadata().unwrap().uid()
}

/// A bare name resolves to an absolute socket path in this user's private
/// run dir, so a server and a client started from different directories
/// meet. (Absolute means no current directory is involved.)
#[tokio::test]
async fn a_bare_name_lives_in_the_private_run_dir_whatever_the_cwd() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let t = PipeTransport::new(1 << 20);
    let name = unique("bare");
    let mut listener = t.listen(&name).await.unwrap();
    assert_eq!(listener.local_endpoint(), format!("pipe:{name}"));
    let run = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) if !d.is_empty() => std::path::PathBuf::from(d).join("h7"),
        _ => std::env::temp_dir().join(format!("h7-{}", my_uid())),
    };
    let sock = run.join(format!("{name}.sock"));
    assert!(sock.is_absolute(), "{}", sock.display());
    assert!(sock.exists(), "{}", sock.display());
    let meta = std::fs::metadata(&run).unwrap();
    assert_eq!(meta.permissions().mode() & 0o077, 0);
    assert_eq!(meta.uid(), my_uid());
    let (dialed, accepted) = tokio::join!(t.dial(&name), listener.accept());
    let (mut d, mut a) = (dialed.unwrap(), accepted.unwrap());
    // `remote` is the endpoint as given, on both ends (for logs).
    assert_eq!(d.info.remote, format!("pipe:{name}"));
    assert_eq!(a.info.remote, format!("pipe:{name}"));
    let e = env(b"by bare name".to_vec());
    d.tx.send(e.clone()).await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), Some(e));
}

/// Endpoints that name no socket are refused with an I/O error: empty (for
/// listen and dial) and the root path, which has no parent to make private.
#[tokio::test]
async fn unix_endpoints_that_name_no_socket_are_io_errors() {
    let t = PipeTransport::new(1 << 20);
    for (what, err) in [
        ("listen on empty", t.listen("").await.err()),
        ("dial empty", t.dial("").await.err()),
        ("listen on /", t.listen("/").await.err()),
    ] {
        let err = err.expect(what);
        assert_eq!(err.code(), "h7/wire_io", "{what}: {err:?}");
    }
}

#[tokio::test]
async fn a_socket_directory_others_can_reach_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let t = PipeTransport::new(1 << 20);
    let tmp = tempfile::tempdir().unwrap();
    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = tmp.path().join("s.sock").to_string_lossy().into_owned();
    let err = t
        .listen(&path)
        .await
        .err()
        .expect("an open directory is refused");
    assert_eq!(err.code(), "h7/wire_io");
    assert!(!tmp.path().join("s.sock").exists());
}

#[tokio::test]
async fn a_stale_socket_left_by_a_dead_server_is_reclaimed() {
    let t = PipeTransport::new(1 << 20);
    let tmp = tempfile::tempdir().unwrap();
    let run = private_dir(&tmp);
    let sock = run.join("s.sock");
    // std's listener leaves its socket file behind, like a crashed server.
    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
    assert!(sock.exists());
    let path = sock.to_string_lossy().into_owned();
    let mut listener = t.listen(&path).await.unwrap();
    let (dialed, accepted) = tokio::join!(t.dial(&path), listener.accept());
    assert!(dialed.is_ok() && accepted.is_ok());
}

#[tokio::test]
async fn a_live_servers_socket_is_not_taken() {
    let t = PipeTransport::new(1 << 20);
    let tmp = tempfile::tempdir().unwrap();
    let path = private_dir(&tmp)
        .join("s.sock")
        .to_string_lossy()
        .into_owned();
    let mut first = t.listen(&path).await.unwrap();
    // The probe connection lands on the first listener; take it.
    let (second, probe) = tokio::join!(t.listen(&path), first.accept());
    assert_eq!(
        second.err().expect("a live socket is kept").code(),
        "h7/wire_io"
    );
    drop(probe);
    // The first server still serves.
    let (dialed, accepted) = tokio::join!(t.dial(&path), first.accept());
    assert!(dialed.is_ok() && accepted.is_ok());
}

fn env(payload: Vec<u8>) -> Envelope {
    let a: Address = "h7://o/a/client/tui-1".parse().unwrap();
    let b: Address = "h7://o/b/gateway/0".parse().unwrap();
    Envelope::new(Kind::Call, a, b, Bytes::from(payload))
}

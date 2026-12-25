#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::{Conn, Transport};

/// A fresh bare endpoint name: a named pipe on Windows, a socket in this
/// user's private run dir on Unix (reclaimed when the listener drops).
fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "h7-wire-test-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// Fails a test that would otherwise hang (a close that never reaches the peer).
async fn soon<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), f)
        .await
        .expect("timed out")
}

#[cfg(unix)]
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
#[cfg(unix)]
fn private_dir(tmp: &tempfile::TempDir) -> std::path::PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let dir = tmp.path().join("run");
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    dir
}

/// This user's uid, from a file this process just created.
#[cfg(unix)]
fn my_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    tempfile::tempfile().unwrap().metadata().unwrap().uid()
}

#[cfg(unix)]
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
    assert!(run.join(format!("{name}.sock")).exists());
    let meta = std::fs::metadata(&run).unwrap();
    assert_eq!(meta.permissions().mode() & 0o077, 0);
    assert_eq!(meta.uid(), my_uid());
    // A client started from another directory still meets the server.
    let elsewhere = tempfile::tempdir().unwrap();
    std::env::set_current_dir(elsewhere.path()).unwrap();
    let (dialed, accepted) = tokio::join!(t.dial(&name), listener.accept());
    let (mut d, mut a) = (dialed.unwrap(), accepted.unwrap());
    let e = env(b"from elsewhere".to_vec());
    d.tx.send(e.clone()).await.unwrap();
    assert_eq!(soon(a.rx.recv()).await.unwrap(), Some(e));
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

/// A dialed and an accepted end of one fresh pipe.
async fn connected(t: &PipeTransport, tag: &str) -> (Conn, Conn) {
    let name = unique(tag);
    let mut listener = t.listen(&name).await.unwrap();
    let (dialed, accepted) = tokio::join!(t.dial(&name), listener.accept());
    (dialed.unwrap(), accepted.unwrap())
}

#[tokio::test]
async fn round_trips_envelopes_both_ways() {
    let t = PipeTransport::new(1 << 20);
    let name = unique("rt");
    let mut listener = t.listen(&name).await.unwrap();
    assert_eq!(listener.local_endpoint(), format!("pipe:{name}"));
    assert_eq!(t.scheme(), "pipe");
    let (dialed, accepted) = tokio::join!(t.dial(&name), listener.accept());
    let (mut d, mut a) = (dialed.unwrap(), accepted.unwrap());
    assert_eq!(d.info.transport, "pipe");
    assert_eq!(d.info.remote, format!("pipe:{name}"));
    let e = env(b"hello".to_vec());
    d.tx.send(e.clone()).await.unwrap();
    assert_eq!(soon(a.rx.recv()).await.unwrap(), Some(e));
    // A frame larger than the socket buffer (8 KiB on macOS) only finishes
    // sending while the peer reads, so send and receive together.
    let r = env(vec![7; 100_000]);
    let (sent, got) = soon(async { tokio::join!(a.tx.send(r.clone()), d.rx.recv()) }).await;
    sent.unwrap();
    assert_eq!(got.unwrap(), Some(r));
    d.tx.close().await.unwrap();
    assert_eq!(soon(a.rx.recv()).await.unwrap(), None);
}

#[tokio::test]
async fn oversized_frames_are_refused_by_the_receiver() {
    let small = PipeTransport::new(64);
    let big = PipeTransport::new(1 << 20);
    let name = unique("big");
    let mut listener = small.listen(&name).await.unwrap();
    let (dialed, accepted) = tokio::join!(big.dial(&name), listener.accept());
    let (mut d, mut a) = (dialed.unwrap(), accepted.unwrap());
    d.tx.send(env(vec![1; 1000])).await.unwrap();
    assert_eq!(
        soon(a.rx.recv()).await.unwrap_err().code(),
        "h7/wire_frame_too_large"
    );
}

#[tokio::test]
async fn dialing_nothing_is_an_io_error() {
    let t = PipeTransport::new(1 << 20);
    assert_eq!(
        // `Conn` is not `Debug`, so no `unwrap_err`.
        t.dial(&unique("none"))
            .await
            .err()
            .expect("dialing nothing fails")
            .code(),
        "h7/wire_io"
    );
}

#[tokio::test]
async fn close_is_a_half_close() {
    let t = PipeTransport::new(1 << 20);
    let (mut d, mut a) = connected(&t, "half").await;
    d.tx.close().await.unwrap();
    assert_eq!(soon(a.rx.recv()).await.unwrap(), None);
    // Ended streams stay ended.
    assert_eq!(soon(a.rx.recv()).await.unwrap(), None);
    // The other direction still works.
    let e = env(b"after close".to_vec());
    a.tx.send(e.clone()).await.unwrap();
    assert_eq!(soon(d.rx.recv()).await.unwrap(), Some(e));
}

#[tokio::test]
async fn send_after_close_is_closed() {
    let t = PipeTransport::new(1 << 20);
    let (mut d, _a) = connected(&t, "closed").await;
    d.tx.close().await.unwrap();
    assert_eq!(
        d.tx.send(env(b"late".to_vec())).await.unwrap_err().code(),
        "h7/wire_closed"
    );
}

#[tokio::test]
async fn dropping_a_conn_ends_the_peer() {
    let t = PipeTransport::new(1 << 20);
    let (d, mut a) = connected(&t, "drop").await;
    drop(d);
    assert_eq!(soon(a.rx.recv()).await.unwrap(), None);
}

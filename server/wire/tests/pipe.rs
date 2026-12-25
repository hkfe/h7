#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::{Conn, Transport};

/// A fresh endpoint: a pipe name on Windows, a socket path in a fresh
/// directory on Unix.
fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "h7-wire-test-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    if cfg!(unix) {
        std::env::temp_dir()
            .join(name)
            .join("s.sock")
            .to_string_lossy()
            .into_owned()
    } else {
        name
    }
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
    let path = unique("private");
    let _listener = t.listen(&path).await.unwrap();
    let dir = std::path::Path::new(&path).parent().unwrap();
    assert_eq!(
        std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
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
    let r = env(vec![7; 100_000]);
    a.tx.send(r.clone()).await.unwrap();
    assert_eq!(soon(d.rx.recv()).await.unwrap(), Some(r));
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

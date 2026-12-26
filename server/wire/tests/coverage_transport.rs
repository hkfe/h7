//! Edge paths the other wire tests leave unrun: schemes, a double close on
//! a pipe, a reset WebSocket peer, a busy for an unsent envelope, and a
//! dedupe record of an id already recorded.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::dedupe::DedupeWindow;
use h7_wire::outbox::Outbox;
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{Transport, WireConfig};
use tokio::time::Instant;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn env(payload: &[u8]) -> Envelope {
    Envelope::new(
        Kind::Event,
        a("h7://o/a/thread/1"),
        a("h7://o/b/thread/2"),
        Bytes::copy_from_slice(payload),
    )
}

async fn soon<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), f)
        .await
        .expect("timed out")
}

#[test]
fn every_transport_names_its_scheme() {
    assert_eq!(MemTransport::new(1).scheme(), "mem");
    assert_eq!(WsTransport::new(1024).scheme(), "ws");
    assert_eq!(PipeTransport::new(1024).scheme(), "pipe");
}

#[tokio::test]
async fn closing_a_pipe_twice_writes_one_end_mark() {
    let t = PipeTransport::new(1 << 20);
    let name = format!("h7-wire-cov-close2-{}", std::process::id());
    let mut listener = t.listen(&name).await.unwrap();
    let (dialed, accepted) = tokio::join!(t.dial(&name), listener.accept());
    let (mut d, mut acc) = (dialed.unwrap(), accepted.unwrap());
    d.tx.close().await.unwrap();
    d.tx.close().await.unwrap();
    assert_eq!(soon(acc.rx.recv()).await.unwrap(), None);
    // The second close wrote nothing more: the other direction still works.
    let e = env(b"after two closes");
    acc.tx.send(e.clone()).await.unwrap();
    assert_eq!(soon(d.rx.recv()).await.unwrap(), Some(e));
}

#[cfg(unix)]
#[tokio::test]
async fn listening_on_the_root_path_is_an_io_error() {
    // "/" has no parent to make private, and cannot be bound.
    let err = PipeTransport::new(1024).listen("/").await.err().unwrap();
    assert_eq!(err.code(), "h7/wire_io");
}

#[tokio::test]
async fn a_websocket_peer_that_resets_reads_as_end_of_stream() {
    use tokio_tungstenite::MaybeTlsStream;
    let t = WsTransport::new(1 << 20);
    let mut listener = t.listen("127.0.0.1:0").await.unwrap();
    let addr = split_endpoint(&listener.local_endpoint())
        .unwrap()
        .1
        .to_owned();
    let raw = async {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/h7"))
            .await
            .unwrap();
        ws
    };
    let (mut ws, accepted) = tokio::join!(raw, listener.accept());
    let mut acc = accepted.unwrap();
    let MaybeTlsStream::Plain(tcp) = ws.get_mut() else {
        panic!("plain ws:// is a plain TCP stream");
    };
    // A zero linger makes the close an RST instead of a FIN.
    #[allow(deprecated)]
    tcp.set_linger(Some(Duration::ZERO)).unwrap();
    drop(ws);
    assert_eq!(soon(acc.rx.recv()).await.unwrap(), None);
}

#[test]
fn a_busy_for_an_envelope_not_yet_sent_is_ignored() {
    let cfg = WireConfig {
        lane_window: 1,
        ..WireConfig::default()
    };
    let mut out = Outbox::new(&cfg);
    let (first, second) = (env(b"1"), env(b"2"));
    out.push(first.clone());
    out.push(second.clone());
    let now = Instant::now();
    assert_eq!(out.poll_send(now), vec![first.clone()]);
    // `second` is still waiting for credit, so a busy for it means nothing.
    out.on_busy(second.id, Duration::from_secs(5), now);
    assert_eq!(out.next_deadline(), None);
    out.on_ack(first.id);
    assert_eq!(out.poll_send(now), vec![second]);
}

#[test]
fn recording_an_id_twice_keeps_one_copy() {
    let mut w = DedupeWindow::new(4, 4);
    let from = a("h7://o/a/thread/1");
    let id = MsgId::generate();
    w.record(&from, id);
    w.record(&from, id);
    assert_eq!(w.remembered(&from), 1);
    assert!(w.seen(&from, id));
}

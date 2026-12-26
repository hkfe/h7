#![allow(clippy::unwrap_used, clippy::expect_used)]
//! h7-wire transports on a tokio multi-thread runtime: `wire.mem` (the
//! in-process pair, envelopes moved as values), `wire.pipe` (Unix sockets
//! on Linux, named pipes on Windows) and `wire.quic` (loopback UDP, TLS
//! 1.3); the byte transports encode every envelope. Each group measures a
//! same-task send then recv, a round trip through an echo task, and a
//! pipelined stream of 10,000 envelopes to a receiver task. Nightly only:
//! the bench job compares each run to the baseline it saved on the same
//! runner.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::quic::QuicTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::{Conn, EnvelopeRx, Transport};
use tokio::runtime::Runtime;

/// Envelopes per stream measurement.
const STREAM: usize = 10_000;
/// The default `WireConfig::conn_buffer`.
const CONN_BUFFER: usize = 1_024;
/// The default `WireConfig::max_frame`.
const MAX_FRAME: usize = 16 * 1024 * 1024;

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn env(body: usize) -> Envelope {
    let from: Address = "h7://o/a/client/tui-1".parse().unwrap();
    let to: Address = "h7://o/b/thread/t-42".parse().unwrap();
    Envelope::new(Kind::Event, from, to, Bytes::from(vec![0x5a; body]))
}

/// Two ends of one fresh connection: `dialer` dials what `listener`
/// listens on. The dialer writes one envelope first, because a QUIC
/// acceptor only sees a connection after its first frame (the handshake
/// hello in production).
async fn connect(dialer: &dyn Transport, listener: &dyn Transport, at: &str) -> (Conn, Conn) {
    let mut l = listener.listen(at).await.unwrap();
    let local = l.local_endpoint();
    let (_, target) = split_endpoint(&local).unwrap();
    let hello = env(0);
    let dial = async {
        let mut c = dialer.dial(target).await.unwrap();
        c.tx.send(hello.clone()).await.unwrap();
        c
    };
    let (d, accepted) = tokio::join!(dial, l.accept());
    let mut a = accepted.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), Some(hello));
    (d, a)
}

/// Sends back everything it receives until the peer closes.
async fn echo(mut conn: Conn) {
    while let Ok(Some(e)) = conn.rx.recv().await {
        if conn.tx.send(e).await.is_err() {
            break;
        }
    }
}

fn bench_transport(
    c: &mut Criterion,
    group: &str,
    dialer: &dyn Transport,
    listener: &dyn Transport,
    at: &dyn Fn(&str) -> String,
) {
    let rt = runtime();
    let mut g = c.benchmark_group(group);
    let e = env(64);
    let size = h7_wire::codec::encode(&e).len();

    // Same task: one send, then the recv that takes it (queue plus, on byte
    // transports, encode, socket write and read, decode).
    let (mut a, mut b) = rt.block_on(connect(dialer, listener, &at("sr")));
    g.bench_function("send_recv", |bn| {
        bn.iter_custom(|iters| {
            rt.block_on(async {
                let start = Instant::now();
                for _ in 0..iters {
                    a.tx.send(e.clone()).await.unwrap();
                    b.rx.recv().await.unwrap().unwrap();
                }
                start.elapsed()
            })
        })
    });
    drop((a, b));

    // Round trip through an echo task on another worker.
    let (mut a, b) = rt.block_on(connect(dialer, listener, &at("rtt")));
    let echoer = rt.spawn(echo(b));
    g.bench_function("rtt", |bn| {
        bn.iter_custom(|iters| {
            rt.block_on(async {
                let start = Instant::now();
                for _ in 0..iters {
                    a.tx.send(e.clone()).await.unwrap();
                    a.rx.recv().await.unwrap().unwrap();
                }
                start.elapsed()
            })
        })
    });
    rt.block_on(async {
        a.tx.close().await.unwrap();
        echoer.await.unwrap();
    });
    drop(a);

    // Pipelined: a receiver task drains STREAM envelopes while this task
    // sends them; the clock stops when the last one has arrived.
    let (mut a, b) = rt.block_on(connect(dialer, listener, &at("stream")));
    let mut rx: Option<Box<dyn EnvelopeRx>> = Some(b.rx);
    let _keep = (b.tx, b.guard);
    g.throughput(Throughput::Elements(STREAM as u64));
    g.bench_function(BenchmarkId::new("stream", STREAM), |bn| {
        bn.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let batch: Vec<Envelope> = (0..STREAM).map(|_| e.clone()).collect();
                let mut r = rx.take().unwrap();
                let (elapsed, back) = rt.block_on(async {
                    let start = Instant::now();
                    let drain = tokio::spawn(async move {
                        for _ in 0..STREAM {
                            r.recv().await.unwrap().unwrap();
                        }
                        r
                    });
                    for env in batch {
                        a.tx.send(env).await.unwrap();
                    }
                    let r = drain.await.unwrap();
                    (start.elapsed(), r)
                });
                rx = Some(back);
                total += elapsed;
            }
            total
        })
    });
    g.finish();
    eprintln!("{group}: encoded envelope {size} B; stream MB/s = elem/s x {size} / 1e6");
}

fn bench_mem(c: &mut Criterion) {
    let t = MemTransport::new(CONN_BUFFER);
    bench_transport(c, "wire.mem", &t, &t, &|tag| format!("bench-{tag}"));
}

fn bench_pipe(c: &mut Criterion) {
    static N: AtomicU32 = AtomicU32::new(0);
    let t = PipeTransport::new(MAX_FRAME);
    // Bare names: a named pipe on Windows, a socket in this user's private
    // run dir on Unix (removed when the listener drops).
    bench_transport(c, "wire.pipe", &t, &t, &|tag| {
        format!(
            "h7-wire-bench-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )
    });
}

fn bench_quic(c: &mut Criterion) {
    let ka = Keypair::generate(KeyKind::Node).unwrap();
    let kb = Keypair::generate(KeyKind::Node).unwrap();
    let ta = QuicTransport::new(&ka, MAX_FRAME).unwrap();
    let tb = QuicTransport::new(&kb, MAX_FRAME).unwrap();
    bench_transport(c, "wire.quic", &ta, &tb, &|_| "127.0.0.1:0".to_owned());
}

criterion_group!(benches, bench_mem, bench_pipe, bench_quic);
criterion_main!(benches);

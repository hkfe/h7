//! Byte-level chaos for the stream transports (pipe, WebSocket, QUIC
//! streams): short reads and writes, stalls, a frame cut in the middle,
//! and a dead stream.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use futures_util::task::AtomicWaker;
use h7_kernel::MsgId;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Sleep;

use crate::ctl::Member;
use crate::{ChaosCtl, Dir, Fault, IoFaults, Rng};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Shared<T> {
    id: u64,
    ctl: ChaosCtl,
    faults: Mutex<IoFaults>,
    /// `None` once killed: dropping the stream is what the peer sees.
    io: Mutex<Option<T>>,
    /// A kill drops the stream, which does not wake a task parked on it;
    /// these do.
    read_waker: AtomicWaker,
    write_waker: AtomicWaker,
}

impl<T> Shared<T> {
    fn kill(&self) {
        let io = lock(&self.io).take();
        drop(io);
        self.read_waker.wake();
        self.write_waker.wake();
    }

    fn faults(&self) -> IoFaults {
        lock(&self.faults).clone()
    }

    fn log(&self, dir: Dir, fault: Fault) {
        self.ctl.log(self.id, dir, MsgId::NIL, Some(fault));
    }
}

impl<T: Send> Member for Shared<T> {
    fn kill(&self) {
        if lock(&self.io).is_some() {
            self.log(Dir::Ctl, Fault::Kill);
        }
        Shared::kill(self);
    }

    fn heal(&self) {
        *lock(&self.faults) = IoFaults::none();
    }
}

/// One read or write in progress: what was drawn for it, and its stall.
struct Op {
    /// The most bytes this operation moves.
    limit: usize,
    truncate: bool,
    stall: Option<Pin<Box<Sleep>>>,
}

/// Wraps a byte stream (`T: AsyncRead + AsyncWrite`). Each read and each
/// write draws its faults once, when it starts (`IoFaults::draw`):
/// - split: moves only 1 to n-1 of its n bytes;
/// - stall: waits first (virtual time under `start_paused`);
/// - truncate (writes only): writes a prefix, then kills the stream, so
///   the peer reads a frame cut in the middle and then end of stream;
/// - kill: the stream is dropped (the peer reads end of stream, its
///   writes fail) and every later operation here fails with
///   `ConnectionAborted`.
///
/// Partitions do not apply to byte streams; `ChaosCtl::kill_all` and
/// `heal` do.
pub struct ChaosIo<T> {
    shared: Arc<Shared<T>>,
    read_rng: Rng,
    write_rng: Rng,
    read_op: Option<Op>,
    write_op: Option<Op>,
}

impl<T: Send + 'static> ChaosIo<T> {
    pub fn new(io: T, faults: IoFaults, mut rng: Rng, ctl: &ChaosCtl) -> ChaosIo<T> {
        let shared = Arc::new(Shared {
            id: ctl.next_conn(),
            ctl: ctl.clone(),
            faults: Mutex::new(faults),
            io: Mutex::new(Some(io)),
            read_waker: AtomicWaker::new(),
            write_waker: AtomicWaker::new(),
        });
        let member: Arc<dyn Member> = shared.clone();
        ctl.register(Arc::downgrade(&member));
        ChaosIo {
            shared,
            read_rng: rng.fork(),
            write_rng: rng.fork(),
            read_op: None,
            write_op: None,
        }
    }
}

impl<T> ChaosIo<T> {
    /// Kills this stream (as a kill fault would).
    pub fn kill(&self) {
        self.shared.log(Dir::Ctl, Fault::Kill);
        self.shared.kill();
    }

    pub fn is_killed(&self) -> bool {
        lock(&self.shared.io).is_none()
    }

    pub fn set_faults(&self, faults: IoFaults) {
        *lock(&self.shared.faults) = faults;
    }
}

fn killed() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "h7-chaos: stream killed")
}

/// Draws one operation's faults. `Err` when the draw killed the stream.
fn start<T>(
    shared: &Shared<T>,
    rng: &mut Rng,
    dir: Dir,
    len: usize,
    writes: bool,
) -> io::Result<Op> {
    let draw = shared.faults().draw(rng);
    // Always draw the cut, so the sequence does not depend on the fault.
    let cut = 1 + rng.below(len.saturating_sub(1) as u64) as usize;
    if draw.kill {
        shared.log(dir, Fault::Kill);
        shared.kill();
        return Err(killed());
    }
    let truncate = writes && draw.truncate;
    let limit = if len > 1 && (truncate || draw.split) {
        cut
    } else {
        len
    };
    if truncate {
        shared.log(dir, Fault::Truncate);
    } else if limit < len {
        shared.log(dir, Fault::Split);
    }
    let stall = draw.stall.map(|wait| {
        shared.log(dir, Fault::Delay(wait));
        Box::pin(tokio::time::sleep(wait))
    });
    Ok(Op {
        limit,
        truncate,
        stall,
    })
}

/// Waits out the operation's stall, if any.
fn poll_stall(op: &mut Op, cx: &mut Context<'_>) -> Poll<()> {
    if let Some(stall) = op.stall.as_mut() {
        if stall.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        op.stall = None;
    }
    Poll::Ready(())
}

impl<T: AsyncRead + Unpin> AsyncRead for ChaosIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.shared.read_waker.register(cx.waker());
        if lock(&this.shared.io).is_none() {
            return Poll::Ready(Err(killed()));
        }
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if this.read_op.is_none() {
            let started = start(
                &this.shared,
                &mut this.read_rng,
                Dir::Rx,
                buf.remaining(),
                false,
            );
            match started {
                Ok(op) => this.read_op = Some(op),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
        let Some(op) = this.read_op.as_mut() else {
            return Poll::Ready(Err(killed()));
        };
        if poll_stall(op, cx).is_pending() {
            return Poll::Pending;
        }
        let limit = op.limit.min(buf.remaining());
        let mut guard = lock(&this.shared.io);
        let Some(io) = guard.as_mut() else {
            this.read_op = None;
            return Poll::Ready(Err(killed()));
        };
        let polled = if limit < buf.remaining() {
            // A short read: read into a smaller buffer, then copy.
            let mut scratch = vec![0u8; limit];
            let mut small = ReadBuf::new(&mut scratch);
            match Pin::new(io).poll_read(cx, &mut small) {
                Poll::Ready(Ok(())) => {
                    buf.put_slice(small.filled());
                    Poll::Ready(Ok(()))
                }
                other => other,
            }
        } else {
            Pin::new(io).poll_read(cx, buf)
        };
        drop(guard);
        if polled.is_ready() {
            this.read_op = None;
        }
        polled
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for ChaosIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.shared.write_waker.register(cx.waker());
        if lock(&this.shared.io).is_none() {
            return Poll::Ready(Err(killed()));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if this.write_op.is_none() {
            let started = start(&this.shared, &mut this.write_rng, Dir::Tx, buf.len(), true);
            match started {
                Ok(op) => this.write_op = Some(op),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
        let Some(op) = this.write_op.as_mut() else {
            return Poll::Ready(Err(killed()));
        };
        if poll_stall(op, cx).is_pending() {
            return Poll::Pending;
        }
        let limit = op.limit.min(buf.len());
        let truncate = op.truncate;
        let mut guard = lock(&this.shared.io);
        let Some(io) = guard.as_mut() else {
            this.write_op = None;
            return Poll::Ready(Err(killed()));
        };
        let polled = Pin::new(io).poll_write(cx, buf.get(..limit).unwrap_or(buf));
        drop(guard);
        if polled.is_ready() {
            this.write_op = None;
            if truncate {
                this.shared.kill();
            }
        }
        polled
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.shared.write_waker.register(cx.waker());
        let mut guard = lock(&this.shared.io);
        match guard.as_mut() {
            Some(io) => Pin::new(io).poll_flush(cx),
            None => Poll::Ready(Err(killed())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.shared.write_waker.register(cx.waker());
        let mut guard = lock(&this.shared.io);
        match guard.as_mut() {
            Some(io) => Pin::new(io).poll_shutdown(cx),
            None => Poll::Ready(Err(killed())),
        }
    }
}

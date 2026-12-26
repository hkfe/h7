//! Envelope-level chaos over any `Conn`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use h7_kernel::{Envelope, MsgId};
use h7_wire::{BoxFut, Conn, EnvelopeRx, EnvelopeTx, WireError, codec};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::ctl::Member;
use crate::{ChaosCtl, Dir, Fault, Faults, Rng};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What both halves of one wrapped connection share. The inner halves
/// live in slots so a kill from either half (or the controller) can drop
/// both at once, even while the other half is mid-call.
struct Shared {
    id: u64,
    ctl: ChaosCtl,
    faults: Mutex<Faults>,
    killed: watch::Sender<bool>,
    tx: Mutex<Option<Box<dyn EnvelopeTx>>>,
    rx: Mutex<Option<Box<dyn EnvelopeRx>>>,
}

impl Shared {
    fn is_killed(&self) -> bool {
        *self.killed.borrow()
    }

    fn faults(&self) -> Faults {
        lock(&self.faults).clone()
    }

    /// Drops both inner halves: our peer's `recv` then gives `Ok(None)`
    /// and its `send` fails (on `Conn::pair` and mem, `Closed`). The flag
    /// is set under the tx slot's lock, and a half that has its inner
    /// taken out puts it back under that same lock only when the flag is
    /// clear (`Slot::drop`), so a kill never misses an inner half.
    fn kill(&self) {
        let tx = {
            let mut slot = lock(&self.tx);
            self.killed.send_replace(true);
            slot.take()
        };
        let rx = lock(&self.rx).take();
        drop(tx);
        drop(rx);
    }

    fn log(&self, dir: Dir, id: MsgId, fault: Option<Fault>) {
        self.ctl.log(self.id, dir, id, fault);
    }

    /// A kill that follows a silent violation (realistic faults).
    fn kill_after(&self, dir: Dir) {
        self.log(dir, MsgId::NIL, Some(Fault::Kill));
        self.kill();
    }
}

impl Member for Shared {
    fn kill(&self) {
        if !self.is_killed() {
            self.log(Dir::Ctl, MsgId::NIL, Some(Fault::Kill));
        }
        Shared::kill(self);
    }

    fn heal(&self) {
        *lock(&self.faults) = Faults::none();
    }

    fn set_faults(&self, faults: &Faults) {
        *lock(&self.faults) = faults.clone();
    }
}

/// An inner half taken out of its slot for one call; put back on drop
/// (also when the call is cancelled) unless the connection was killed.
struct TxSlot<'a> {
    shared: &'a Shared,
    inner: Option<Box<dyn EnvelopeTx>>,
}

impl Drop for TxSlot<'_> {
    fn drop(&mut self) {
        let mut slot = lock(&self.shared.tx);
        if !self.shared.is_killed() {
            *slot = self.inner.take();
        }
    }
}

struct RxSlot<'a> {
    shared: &'a Shared,
    inner: Option<Box<dyn EnvelopeRx>>,
}

impl Drop for RxSlot<'_> {
    fn drop(&mut self) {
        // The flag is set before kill takes the rx slot, so checking it
        // under the rx lock is enough.
        let mut slot = lock(&self.shared.rx);
        if !self.shared.is_killed() {
            *slot = self.inner.take();
        }
    }
}

async fn until_killed(killed: &mut watch::Receiver<bool>) {
    // An error means the sender is gone, which cannot happen while we hold
    // the `Shared`; wait forever then rather than report a kill.
    if killed.wait_for(|k| *k).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Wraps `conn` so its envelopes suffer `faults`, drawn from `rng`. Both
/// directions are faulted, each with its own child of `rng`, so the
/// sequence for a seed does not depend on how sends and receives
/// interleave. `ctl` can kill, partition, re-fault and heal the result,
/// and logs every envelope.
///
/// Fault effects (`Faults` says which one applies to an envelope):
/// - drop: the envelope is lost (a send still returns `Ok`).
/// - dup: delivered twice.
/// - reorder: held back behind 1 to `reorder_depth` later envelopes
///   (released at a clean close or end of stream).
/// - delay: waits before it goes on; later envelopes queue behind it, as
///   on a real ordered link.
/// - truncate: on receive, `recv` fails with an `h7/wire_bad_frame`
///   error for that envelope; on send (no frame to cut on a value
///   transport) the connection is killed after the envelope is lost.
/// - kill: both halves fail with `WireError::Closed` from then on; the
///   peer's `recv` gives `Ok(None)`.
///
/// With `faults.kill_after_violation`, each drop, reorder (once the held
/// envelope is released) and truncate also kills the connection.
pub fn chaos_conn(conn: Conn, faults: Faults, mut rng: Rng, ctl: &ChaosCtl) -> Conn {
    let (killed, _) = watch::channel(false);
    let Conn {
        tx,
        rx,
        info,
        guard,
    } = conn;
    let shared = Arc::new(Shared {
        id: ctl.next_conn(),
        ctl: ctl.clone(),
        faults: Mutex::new(faults),
        killed,
        tx: Mutex::new(Some(tx)),
        rx: Mutex::new(Some(rx)),
    });
    let member: Arc<dyn Member> = shared.clone();
    ctl.register(Arc::downgrade(&member));
    let tx_rng = rng.fork();
    let rx_rng = rng.fork();
    Conn {
        tx: Box::new(ChaosTx {
            killed: shared.killed.subscribe(),
            shared: shared.clone(),
            rng: tx_rng,
            held: Vec::new(),
        }),
        rx: Box::new(ChaosRx {
            killed: shared.killed.subscribe(),
            shared,
            rng: rx_rng,
            ready: VecDeque::new(),
            held: Vec::new(),
            delaying: None,
            eof: false,
        }),
        info,
        guard,
    }
}

struct ChaosTx {
    shared: Arc<Shared>,
    killed: watch::Receiver<bool>,
    rng: Rng,
    /// Reordered envelopes: how many more envelopes go before each.
    held: Vec<(usize, Envelope)>,
}

impl ChaosTx {
    async fn forward(&mut self, env: Envelope) -> Result<(), WireError> {
        let inner = lock(&self.shared.tx).take();
        let mut slot = TxSlot {
            shared: &self.shared,
            inner,
        };
        let Some(inner) = slot.inner.as_mut() else {
            return Err(WireError::Closed);
        };
        tokio::select! {
            biased;
            () = until_killed(&mut self.killed) => Err(WireError::Closed),
            sent = inner.send(env) => sent,
        }
    }

    /// Counts one envelope gone past every held one and sends those whose
    /// turn has come.
    async fn release(&mut self, kill_after: bool) -> Result<(), WireError> {
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.held.len() {
            self.held[i].0 = self.held[i].0.saturating_sub(1);
            if self.held[i].0 == 0 {
                due.push(self.held.remove(i).1);
            } else {
                i += 1;
            }
        }
        let released = !due.is_empty();
        for env in due {
            self.forward(env).await?;
        }
        if released && kill_after {
            self.shared.kill_after(Dir::Tx);
        }
        Ok(())
    }

    async fn send_one(&mut self, env: Envelope) -> Result<(), WireError> {
        if self.shared.is_killed() {
            return Err(WireError::Closed);
        }
        if self.shared.ctl.is_partitioned() {
            self.shared.log(Dir::Tx, env.id, Some(Fault::Drop));
            return Ok(());
        }
        let faults = self.shared.faults();
        let draw = faults.draw(&mut self.rng);
        let fault = draw.fault();
        self.shared.log(Dir::Tx, env.id, fault);
        match fault {
            Some(Fault::Kill) => {
                self.shared.kill();
                return Err(WireError::Closed);
            }
            Some(Fault::Drop) => {
                if faults.kill_after_violation {
                    self.shared.kill_after(Dir::Tx);
                }
                return Ok(());
            }
            Some(Fault::Truncate) => {
                self.shared.kill_after(Dir::Tx);
                return Ok(());
            }
            Some(Fault::Reorder) => {
                self.held.push((draw.reorder.unwrap_or(1), env));
                return Ok(());
            }
            Some(Fault::Dup) => {
                self.forward(env.clone()).await?;
                self.forward(env).await?;
            }
            Some(Fault::Delay(wait)) => {
                tokio::select! {
                    biased;
                    () = until_killed(&mut self.killed) => return Err(WireError::Closed),
                    () = tokio::time::sleep(wait) => {}
                }
                self.forward(env).await?;
            }
            Some(Fault::Split) | None => self.forward(env).await?,
        }
        self.release(faults.kill_after_violation).await
    }

    async fn close_inner(&mut self) -> Result<(), WireError> {
        for (_, env) in std::mem::take(&mut self.held) {
            self.forward(env).await?;
        }
        let inner = lock(&self.shared.tx).take();
        let mut slot = TxSlot {
            shared: &self.shared,
            inner,
        };
        let Some(inner) = slot.inner.as_mut() else {
            return Err(WireError::Closed);
        };
        tokio::select! {
            biased;
            () = until_killed(&mut self.killed) => Err(WireError::Closed),
            closed = inner.close() => closed,
        }
    }
}

impl EnvelopeTx for ChaosTx {
    fn send(&mut self, env: Envelope) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(self.send_one(env))
    }

    fn close(&mut self) -> BoxFut<'_, Result<(), WireError>> {
        Box::pin(self.close_inner())
    }
}

struct ChaosRx {
    shared: Arc<Shared>,
    killed: watch::Receiver<bool>,
    rng: Rng,
    /// Envelopes ready to hand out; `true` kills the connection right
    /// after that one is handed out (a released reorder, realistic faults).
    ready: VecDeque<(Envelope, bool)>,
    held: Vec<(usize, Envelope)>,
    /// A delayed envelope and when it may go on. Kept here, not in the
    /// future, so a cancelled `recv` loses nothing (`recv` is cancel safe).
    delaying: Option<(Instant, Envelope)>,
    eof: bool,
}

/// The error a receiver of a cut frame gets: the real decode error of the
/// envelope's first half when that is a bad frame, else a bad varint
/// (same code, `h7/wire_bad_frame`).
fn truncated(env: &Envelope) -> WireError {
    let bytes = codec::encode(env);
    let cut = bytes.get(..bytes.len() / 2).unwrap_or_default();
    match codec::decode(cut) {
        Err(e) if e.code() == "h7/wire_bad_frame" => e,
        _ => WireError::BadVarint,
    }
}

impl ChaosRx {
    /// Hands `env` on, then counts it past every held envelope.
    fn pass(&mut self, env: Envelope, kill_after: bool) {
        self.ready.push_back((env, false));
        let mut i = 0;
        while i < self.held.len() {
            self.held[i].0 = self.held[i].0.saturating_sub(1);
            if self.held[i].0 == 0 {
                let (_, held) = self.held.remove(i);
                self.ready.push_back((held, kill_after));
            } else {
                i += 1;
            }
        }
    }

    async fn next(&mut self) -> Result<Option<Envelope>, WireError> {
        loop {
            if self.shared.is_killed() {
                return Err(WireError::Closed);
            }
            if let Some((env, kill_after)) = self.ready.pop_front() {
                if kill_after {
                    self.shared.kill_after(Dir::Rx);
                }
                return Ok(Some(env));
            }
            if let Some((at, _)) = &self.delaying {
                let at = *at;
                tokio::select! {
                    biased;
                    () = until_killed(&mut self.killed) => return Err(WireError::Closed),
                    () = tokio::time::sleep_until(at) => {}
                }
                if let Some((_, env)) = self.delaying.take() {
                    let kill_after = self.shared.faults().kill_after_violation;
                    self.pass(env, kill_after);
                }
                continue;
            }
            if self.eof {
                if self.held.is_empty() {
                    return Ok(None);
                }
                for (_, env) in std::mem::take(&mut self.held) {
                    self.ready.push_back((env, false));
                }
                continue;
            }
            let got = {
                let inner = lock(&self.shared.rx).take();
                let mut slot = RxSlot {
                    shared: &self.shared,
                    inner,
                };
                let Some(inner) = slot.inner.as_mut() else {
                    return Err(WireError::Closed);
                };
                tokio::select! {
                    biased;
                    () = until_killed(&mut self.killed) => Err(WireError::Closed),
                    got = inner.recv() => got,
                }
            };
            let env = match got? {
                None => {
                    self.eof = true;
                    continue;
                }
                Some(env) => env,
            };
            if self.shared.ctl.is_partitioned() {
                self.shared.log(Dir::Rx, env.id, Some(Fault::Drop));
                continue;
            }
            let faults = self.shared.faults();
            let kill_after = faults.kill_after_violation;
            let draw = faults.draw(&mut self.rng);
            let fault = draw.fault();
            self.shared.log(Dir::Rx, env.id, fault);
            match fault {
                Some(Fault::Kill) => {
                    self.shared.kill();
                    return Err(WireError::Closed);
                }
                Some(Fault::Drop) => {
                    if kill_after {
                        self.shared.kill_after(Dir::Rx);
                        return Err(WireError::Closed);
                    }
                }
                Some(Fault::Truncate) => {
                    if kill_after {
                        self.shared.kill_after(Dir::Rx);
                    }
                    return Err(truncated(&env));
                }
                Some(Fault::Reorder) => self.held.push((draw.reorder.unwrap_or(1), env)),
                Some(Fault::Dup) => {
                    self.pass(env.clone(), kill_after);
                    self.pass(env, kill_after);
                }
                Some(Fault::Delay(wait)) => self.delaying = Some((Instant::now() + wait, env)),
                Some(Fault::Split) | None => self.pass(env, kill_after),
            }
        }
    }
}

impl EnvelopeRx for ChaosRx {
    fn recv(&mut self) -> BoxFut<'_, Result<Option<Envelope>, WireError>> {
        Box::pin(self.next())
    }
}

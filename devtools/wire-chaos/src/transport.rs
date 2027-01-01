//! A `Transport` whose every connection (dialed or accepted) is wrapped by
//! `chaos_conn`.

use std::sync::{Arc, Mutex, PoisonError};

use h7_wire::{BoxFut, Conn, Listener, Transport, WireError};

use crate::{ChaosCtl, Rng, chaos_conn};

/// Wraps `inner`: dials and accepts go through it, and the connections
/// they give come back through `chaos_conn` with the controller's current
/// faults (`ChaosCtl::set_faults`). `scheme` is the inner scheme, so the
/// endpoints a node advertises and dials (`mem:b`, `quic:...`) stay valid.
///
/// While the controller is partitioned, dials fail with an `h7/wire_io`
/// timed-out error and accepted connections are dropped.
///
/// Each connection draws from its own child of `rng`, forked in the order
/// connections are made; concurrent dials can take children in either
/// order, so replay a seed with one dial at a time where order matters.
pub struct ChaosTransport {
    inner: Arc<dyn Transport>,
    ctl: ChaosCtl,
    rng: Mutex<Rng>,
}

impl ChaosTransport {
    pub fn new(inner: Arc<dyn Transport>, ctl: &ChaosCtl, rng: Rng) -> ChaosTransport {
        ChaosTransport {
            inner,
            ctl: ctl.clone(),
            rng: Mutex::new(rng),
        }
    }

    pub fn ctl(&self) -> &ChaosCtl {
        &self.ctl
    }

    fn fork(&self) -> Rng {
        self.rng
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fork()
    }
}

fn partitioned() -> WireError {
    WireError::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "h7-chaos: the network is partitioned",
    ))
}

impl Transport for ChaosTransport {
    fn scheme(&self) -> &'static str {
        self.inner.scheme()
    }

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let target = target.to_owned();
        Box::pin(async move {
            if self.ctl.is_partitioned() {
                return Err(partitioned());
            }
            let conn = self.inner.dial(&target).await?;
            Ok(chaos_conn(conn, self.ctl.faults(), self.fork(), &self.ctl))
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        Box::pin(async move {
            let inner = self.inner.listen(&at).await?;
            Ok(Box::new(ChaosListener {
                inner,
                ctl: self.ctl.clone(),
                rng: self.fork(),
            }) as Box<dyn Listener>)
        })
    }
}

struct ChaosListener {
    inner: Box<dyn Listener>,
    ctl: ChaosCtl,
    rng: Rng,
}

impl Listener for ChaosListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move {
            loop {
                let conn = self.inner.accept().await?;
                if self.ctl.is_partitioned() {
                    drop(conn);
                    continue;
                }
                let rng = self.rng.fork();
                return Ok(chaos_conn(conn, self.ctl.faults(), rng, &self.ctl));
            }
        })
    }

    fn local_endpoint(&self) -> String {
        self.inner.local_endpoint()
    }
}

//! The chaos wrappers with no faults pass h7-wire's transport contract
//! (`h7_wire::testing::contract`), the same suite every real transport
//! passes. Every nightly suite that builds on `ChaosTransport` or
//! `chaos_conn` relies on `Faults::none()` being transparent; this is the
//! check, and it runs in layer 1 (it takes milliseconds).
//!
//! - chaos_pair: `chaos_conn` over both ends of a `Conn::pair` (no
//!   transport, so no `dial` or `scheme` group).
//! - chaos_mem: `ChaosTransport` over the fake transport, so dialed and
//!   accepted conns are both wrapped. It keeps the inner scheme, its
//!   endpoints and its dial errors.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use h7_wire::testing::contract::{Caps, TransportRig};
use h7_wire::{BoxFut, Conn, Transport};
use h7_wire_chaos::{ChaosCtl, ChaosTransport, Faults, Rng, chaos_conn};

/// `chaos_conn` with no faults over both ends of a `Conn::pair`.
struct ChaosPairRig;

impl TransportRig for ChaosPairRig {
    fn new(_max_frame: usize) -> Self {
        ChaosPairRig
    }

    fn caps() -> Caps {
        Caps {
            scheme: None,
            dial_nothing_code: None,
            full_close: false,
        }
    }

    fn connect<'a>(&'a self, _dialer: &'a Self) -> BoxFut<'a, (Conn, Conn)> {
        Box::pin(async {
            let ctl = ChaosCtl::new(1);
            let (d, a) = Conn::pair(16);
            (
                chaos_conn(d, Faults::none(), Rng::new(1), &ctl),
                chaos_conn(a, Faults::none(), Rng::new(2), &ctl),
            )
        })
    }
}

/// `ChaosTransport` with no faults over the fake (mem) transport.
struct ChaosMemRig(ChaosTransport);

impl TransportRig for ChaosMemRig {
    fn new(_max_frame: usize) -> Self {
        let ctl = ChaosCtl::new(1);
        let inner = Arc::new(h7_wire::testing::fake_transport());
        ChaosMemRig(ChaosTransport::new(inner, &ctl, Rng::new(1)))
    }

    fn caps() -> Caps {
        Caps {
            scheme: Some("mem"),
            dial_nothing_code: Some("h7/wire_no_route"),
            full_close: false,
        }
    }

    fn transport(&self) -> Option<&dyn Transport> {
        Some(&self.0)
    }

    fn fresh_endpoint(&self) -> String {
        static N: AtomicU32 = AtomicU32::new(0);
        format!(
            "h7-wire-chaos-contract-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )
    }
}

h7_wire::transport_contract!(chaos_pair, ChaosPairRig);
h7_wire::transport_contract!(chaos_mem, ChaosMemRig; dial, scheme);

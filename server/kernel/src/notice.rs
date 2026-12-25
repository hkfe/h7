//! Coded notices (spec 1.2: "every failure restarts or shows a coded
//! notice"; spec 10.2). The kernel's codes are registered in
//! `h7_errors::BUILTIN` (Plan 1B Task 2). The sink is pluggable: Plan 9's
//! limits keeper turns notices into state-tree notice nodes.

use crate::Address;

/// The kernel's codes. The spike's `E-ACTOR-UNDELIVERED` and `E-ACTOR-COLD`
/// are `ACTOR_UNDELIVERED` and `ACTOR_COLD` here (Plan 11a code grammar).
pub mod codes {
    /// A behaviour panicked or faulted and was rebuilt in place.
    pub const ACTOR_RESTARTED: &str = "h7/actor_restarted";
    /// An actor failed outside its handler (wake or rebuild failed).
    pub const ACTOR_FAILED: &str = "h7/actor_failed";
    /// Accepted letters were dropped because their actor stopped.
    pub const ACTOR_UNDELIVERED: &str = "h7/actor_undelivered";
    /// An address went past its restart budget and is held.
    pub const ACTOR_COLD: &str = "h7/actor_cold";
    pub const ALL: [&str; 4] = [ACTOR_RESTARTED, ACTOR_FAILED, ACTOR_UNDELIVERED, ACTOR_COLD];
}

/// The next step shown with a kernel code (the same text as its
/// `ErrorSpec` in `h7_errors::BUILTIN`).
pub fn next_step(code: &str) -> &'static str {
    match code {
        codes::ACTOR_RESTARTED => {
            "nothing to do: it rebuilt its state from its log and kept its queue"
        }
        codes::ACTOR_FAILED => "it starts again on the next message; h7 log shows the cause",
        codes::ACTOR_UNDELIVERED => "the senders saw their replies drop; send them again",
        codes::ACTOR_COLD => {
            "messages to it answer busy until the hold ends; h7 log shows the cause"
        }
        _ => "h7 log shows the cause",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub code: &'static str,
    /// The actor it is about.
    pub addr: Address,
    /// What happened (the cause). Sinks log and show it verbatim, so build
    /// it from codes, addresses and error kinds only: never letter payloads,
    /// message content or grant tokens.
    pub detail: String,
    pub next: &'static str,
}

impl Notice {
    pub fn new(
        code: &'static str,
        addr: Address,
        detail: impl Into<String>,
        next: &'static str,
    ) -> Notice {
        Notice {
            code,
            addr,
            detail: detail.into(),
            next,
        }
    }

    /// A notice with the kernel's next step for `code`.
    pub fn kernel(code: &'static str, addr: Address, detail: impl Into<String>) -> Notice {
        Notice::new(code, addr, detail, next_step(code))
    }
}

/// Where notices go. Called from actor tasks: keep it quick, never block.
/// It also runs inside `Drop` (a stopped actor's dead-letter notice), so it
/// must never panic: a panic there while another unwinds aborts the process.
/// A notice's `detail` is shown as is (see `Notice::detail`).
pub trait NoticeSink: Send + Sync + 'static {
    fn notice(&self, notice: Notice);
}

/// The default sink: a `tracing` warning per notice.
pub struct TracingNotices;

impl NoticeSink for TracingNotices {
    fn notice(&self, n: Notice) {
        tracing::warn!(code = n.code, addr = %n.addr, detail = %n.detail, next = n.next, "kernel notice");
    }
}

//! Coded notices (spec 1.2: "every failure restarts or shows a coded
//! notice"; spec 10.2). The kernel's codes (`h7/actor_*`) are declared in
//! the schema and named by `h7_errors::codes`. The sink is pluggable: Plan
//! 9's limits keeper turns notices into state-tree notice nodes.

use h7_errors::Code;

use crate::Address;

/// The next step when a code has no spec (never for the kernel's own codes).
const NEXT_UNKNOWN: &str = "h7 log shows the cause";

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
    /// The notice's id when it is a once key's (error codes spec 11.2):
    /// a sink that keeps notices updates the open one with this id
    /// instead of adding one. None gives each notice an id of its own.
    pub id: Option<String>,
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
            id: None,
        }
    }

    /// The notice with the id of its once key.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Notice {
        self.id = Some(id.into());
        self
    }

    /// A notice with the next step of `code`'s spec.
    pub fn kernel(code: Code, addr: Address, detail: impl Into<String>) -> Notice {
        let next = h7_errors::global()
            .get(code)
            .map_or(NEXT_UNKNOWN, |spec| spec.next);
        Notice::new(code.as_str(), addr, detail, next)
    }
}

/// Where notices go. Called from actor tasks: keep it quick, never block.
/// It also runs inside `Drop` (a stopped actor's dead-letter notice), so it
/// must never panic: a panic there while another unwinds aborts the process.
/// A notice's `detail` is shown as is (see `Notice::detail`).
pub trait NoticeSink: Send + Sync + 'static {
    fn notice(&self, notice: Notice);

    /// `addr` works again: what notices said of it is over. A sink that
    /// keeps notices takes them back; one that wraps another passes it on.
    fn recovered(&self, _addr: &Address) {}
}

/// The default sink: a `tracing` warning per notice.
pub struct TracingNotices;

impl NoticeSink for TracingNotices {
    fn notice(&self, n: Notice) {
        tracing::warn!(code = n.code, addr = %n.addr, detail = %n.detail, next = n.next, "kernel notice");
    }
}

//! The service host (Plan 7). It runs a generated service trait as a kernel
//! actor at `h7://<owner>/<node>/svc/<key>`: every call reaches it through
//! the router, whose gate is the Warden; the host asks the Warden for the
//! caller's grant again, enforces the schema's `requires`, runs the call as
//! a bounded task and frames the answer (Plan 5's `h7.svc.common`). It also
//! gives the node its `Classify<Body>`, a log follower for derived indexes,
//! and helpers for a service's own log, and the node's event
//! subscriptions. Services keep no state of their own.

mod behaviour;
mod classify;
mod ctx;
mod error;
pub mod follow;
mod hosted;
pub mod own_log;
pub mod subscribe;
#[cfg(feature = "testing")]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub mod testing;
pub mod thread_events;

pub use behaviour::{HostConfig, ServiceFactory, now_ms, register, service_address};
pub use classify::{HostClassify, UNKNOWN_TOOL};
pub use ctx::{Answered, CallCtx, NoOutbound, Outbound};
pub use error::{bad_argument, codes, denied, internal, refused, store_error};
pub use h7_services_api::{pb, rt};
pub use hosted::{
    Hosted, I1_WITH_CONSENT, admit_call, admit_subscribe, check_requires, consent_tool,
    requires_for,
};
pub use subscribe::Subscriptions;
pub use thread_events::ThreadEvents;

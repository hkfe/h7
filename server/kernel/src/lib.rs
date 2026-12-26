//! H7 0.6 kernel (spec sections 3 to 7): addresses and patterns, workspace
//! handles, message ids, hashes, the ProtoWire envelope and the frozen log
//! entry (Plan 1A), and the actor runtime on ractor (Plan 1B): router,
//! directory, actor wrapper, supervisor, park/wake and timers. The kernel
//! never knows what a thread, agent or permission is (spec 3).

mod address;
mod decode;
mod envelope;
mod hash;
mod hexstr;
mod json;
mod log_entry;
mod msgid;
mod pattern;
pub mod pb;
mod text;
mod workspace;

pub use address::{Address, AddressError, MAX_SEGMENT, NODE_KIND, SCHEME};
pub use decode::DecodeError;
pub use envelope::{Envelope, Grant, Kind, PROTOWIRE_VERSION};
pub use hash::{Hash, HashError};
pub use log_entry::{
    ChainError, ChainHead, LogEntry, entry_hash, genesis_hash, taint, verify_chain,
};
pub use msgid::{MsgId, MsgIdError, MsgIdGen};
pub use pattern::{AddrPattern, PatternError, PatternSegment};
pub use workspace::{WS_SCHEME, WorkspaceError, WorkspaceRef};

// Plan 1B modules.
pub mod actor;
pub mod budget;
mod cell;
mod directory;
pub mod error;
pub mod gate;
pub mod letter;
pub mod mailbox;
pub mod notice;
pub mod park;
pub mod remote;
pub mod router;
pub mod runtime;
pub mod store;
mod supervisor;
/// Fakes and contract suites for tests; see the module docs.
#[cfg(feature = "testing")]
pub mod testing;
pub mod timer;

pub use actor::{Behaviour, Ctx, Factory};
pub use error::{ActorFault, KernelError, SendError};
pub use letter::{Body, Letter};
pub use router::Router;
pub use runtime::{Kernel, KernelConfig, KernelStats, Presence, SpanHook};
pub use timer::Timer;

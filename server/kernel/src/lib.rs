//! H7 0.6 kernel types (spec sections 4 to 6): addresses and patterns,
//! workspace handles, message ids, hashes, the ProtoWire envelope and the
//! frozen log entry. No async and no runtime: the actor wrapper, router and
//! supervisor build on these in Plan 1B.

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
// CI zone probe: a 0.6-only change.

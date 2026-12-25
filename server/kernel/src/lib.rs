//! H7 0.6 kernel types (spec sections 4 to 6): addresses and patterns,
//! workspace handles, message ids, hashes, the ProtoWire envelope and the
//! frozen log entry. No async and no runtime: the actor wrapper, router and
//! supervisor build on these in Plan 1B.

mod address;
mod hash;
mod hexstr;
mod msgid;
mod pattern;
pub mod pb;
mod text;
mod workspace;

pub use address::{Address, AddressError, MAX_SEGMENT, NODE_KIND, SCHEME};
pub use hash::{Hash, HashError};
pub use msgid::{MsgId, MsgIdError, MsgIdGen};
pub use pattern::{AddrPattern, PatternError, PatternSegment};
pub use workspace::{WS_SCHEME, WorkspaceError, WorkspaceRef};

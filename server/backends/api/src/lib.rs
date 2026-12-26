//! H7's `api` backend: light agents that talk to the Claude API with no
//! process (spec 7.3, 11). This crate builds requests; Plan 6B sends them
//! through the SDK (which adds the key at send time) and maps the stream.

mod backend;
pub mod codes;
mod request;
pub mod transport;

pub use backend::{ApiBackend, MANIFEST};
pub use request::{
    ApiMessage, ApiTool, ApiTurn, AssistantBlock, BuildError, Effort, UserBlock, build,
};

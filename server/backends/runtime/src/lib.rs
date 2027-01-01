//! H7 0.6.0 backend runtime (Plan 6B): CLI processes, sessions, mirrored
//! subagents and log recording. Agent-neutral: no agent's names, flags or
//! wire formats appear here; the backend crates implement its traits.

pub mod codec;
mod coded;
pub mod codes;
pub mod handoff;
pub mod helper;
pub mod hot;
pub mod io_tap;
pub mod launch;
pub mod login;
pub mod mirror;
pub mod process;
pub mod rate;
pub mod record;
pub mod rpc;
pub mod session;
#[cfg(feature = "test-util")]
pub mod testing;
pub mod tree;
pub mod warm;

pub use h7_kernel::{Address, MsgId, taint};
pub use launch::LaunchSpec;
pub use rpc::{RpcOutbox, Sent};
pub use session::{
    BoxFuture, CliBackend, CliDriver, DriverError, Engine, EngineError, Input, Life, MCP_TOKEN_ENV,
    McpServer, NoTaint, Observed, Reaction, RunEnd, SecretEnv, SessionEvent, SessionRoute,
    SessionStart, Stopped, TaintPolicy,
};

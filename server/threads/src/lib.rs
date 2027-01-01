//! H7 0.6.0 thread system (spec 7.2 to 7.4, 8, 10.1): one thread actor per
//! thread address in a tree, the approval gate ported from 0.5, budgets
//! charged through the Warden, hot/warm/cold tiers kept by the limits
//! keeper, and a process pool for backend CLIs. Placement lives in
//! `h7-placement`. Every module is declared here once; no later task edits
//! this file.

pub mod account;
pub mod actor;
pub mod approval;
pub mod approve;
pub mod budgets;
pub mod calls;
pub mod children;
pub mod codes;
pub mod context;
pub mod derive;
pub mod error;
pub mod facts;
pub mod grants;
pub mod hooks;
pub mod host;
pub mod keeper;
pub mod kinds;
pub mod limits;
pub mod logins;
pub(crate) mod moves;
pub mod msg;
pub mod payers;
pub mod pool;
pub mod queue;
pub mod route;
pub mod seed;
pub mod seen;
pub mod session;
pub mod settings;
pub mod signals;
pub mod spawnq;
pub mod state;
pub mod stops;
pub mod summarize;
pub mod system;
pub mod tier;
pub mod tool_gate;

pub use error::ThreadError;

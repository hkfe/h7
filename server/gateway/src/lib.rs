//! The H7 gateway (spec 9.3, 9.4): the only part of the server that
//! speaks to clients. One session actor per client connection,
//! subscriptions that stream state-tree deltas into read-only replicas,
//! log streams that never drop, remotes with grant checks and rate
//! limits, Prompt nodes answered first-wins, presence, and intents
//! delivered to windows.

pub mod admit;
pub mod callers;
pub mod codec;
pub mod config;
pub mod deliver;
pub mod desk;
pub mod error;
pub mod gateway;
pub mod grants;
pub mod kinds;
pub mod link;
pub mod logsub;
pub mod prompt;
pub mod queue;
pub mod rate;
pub mod remotes;
pub mod session;
pub mod treesub;

pub use config::GatewayConfig;
pub use error::GatewayError;

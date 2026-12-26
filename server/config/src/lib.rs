//! H7's settings for the 0.6 core: `[limits]` (spec 10.1) and
//! `[isolation]` (spec 8), with built-in defaults and validation. Every
//! bad value is a coded error that names the layer that set it.

mod coded;
mod error;
mod host;
pub mod isolation;
pub mod limits;
mod load;
mod partial;
pub mod rate;
mod source;

pub use error::{CONFIG_INVALID, ConfigError};
pub use host::Host;
pub use isolation::{Effective, Enforce, Isolation, Level};
pub use limits::{HotMemory, Limits};
pub use load::{Config, ENV_ISOLATION, ENV_LIMITS, Layer, config_path, h7_home};
pub use partial::{Partial, PartialIsolation, PartialLimits};
pub use rate::{RateLimit, RateLimits};
pub use source::{Origins, Source};

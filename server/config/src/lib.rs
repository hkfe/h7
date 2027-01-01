//! H7's settings for the 0.6 core: `[limits]` (spec 10.1),
//! `[isolation]` (spec 8), `[plugins] dev` (plugin API v3 spec 16.1),
//! `[hooks]` (plugin API v3 spec 8.3), and `[keys]` and `[aliases]`
//! (plugin API v3 spec 10.2),
//! with built-in defaults and validation. Every bad value is a coded error
//! that names the layer that set it.

mod coded;
mod error;
mod host;
pub mod isolation;
mod keys;
pub mod limits;
mod load;
mod partial;
pub mod rate;
mod source;

pub use error::ConfigError;
pub use host::Host;
pub use isolation::{Effective, Enforce, Isolation, Level};
pub use keys::{Keys, folder_config_path, folder_unbinds};
pub use limits::{HotMemory, Limits};
pub use load::{Config, ENV_ISOLATION, ENV_LIMITS, Layer, config_path, h7_home};
pub use partial::{
    Hooks, Partial, PartialHooks, PartialIsolation, PartialLimits, PartialPlugins, place_dev,
};
pub use rate::{RateLimit, RateLimits};
pub use source::{Origins, Source};

//! The plugin services of API v2 that h7-server hosts (design spec 5).
//!
//! Each file is one service's host: what H7 does behind its methods, with
//! its scope and parameter checks. So far the capability set of task
//! M4.3: [`net`], [`exec`], [`fs`] and [`secrets`]; and of M4.4:
//! [`theme`], [`notify`] and [`clipboard`].
//!
//! Every method takes the calling plugin's [`Caller`] and its declared
//! parameters, and returns `Err(H7Error)` for a failure. The Luau glue
//! decides how a failure shows: `h7/scope_denied` and `h7/bad_argument`
//! are thrown, the rest are error values.
//!
//! Stand-ins until their tasks land: [`Caller`] holds what h7-api's
//! `Grant` will (M1.4), and [`Thread`] what the hub knows of each open
//! thread, its folder and its environment (R6).

// Wired to the generated host traits once h7-api lands (M1.4).
#![allow(dead_code)]

pub mod clipboard;
pub mod exec;
pub mod fs;
pub mod net;
pub mod notify;
pub mod secrets;
pub mod theme;

use std::path::PathBuf;
use std::sync::Arc;

use h7_lua::error::H7Error;
use h7_lua::{Origin, PluginId};

/// A method needs a scope or parameter the manifest did not declare.
pub const SCOPE_DENIED: &str = "h7/scope_denied";
/// A wrong argument.
pub const BAD_ARGUMENT: &str = "h7/bad_argument";
/// Too many calls at once.
pub const TOO_MANY: &str = "h7/too_many";
/// The service cannot work here.
pub const UNAVAILABLE: &str = "h7/unavailable";

/// The plugin calling a method.
#[derive(Debug, Clone)]
pub struct Caller {
    /// Its name: `discord`.
    pub plugin: String,
    /// Where it comes from. Two plugins of one name from different places
    /// share no data folder and no rate limit.
    pub origin: Origin,
    /// The folder of the thread the call is for, if any.
    pub thread: Option<PathBuf>,
}

impl Caller {
    /// One of the user's plugins.
    pub fn new(plugin: impl Into<String>) -> Caller {
        Caller {
            plugin: plugin.into(),
            origin: Origin::Home,
            thread: None,
        }
    }

    pub fn id(&self) -> PluginId {
        PluginId {
            name: self.plugin.clone(),
            origin: self.origin.clone(),
        }
    }

    /// A project folder's plugin: it gets no secrets.
    pub fn folder_view(&self) -> bool {
        matches!(self.origin, Origin::Folder(_))
    }
}

/// One open thread, as the services see it.
#[derive(Debug, Clone, Default)]
pub struct Thread {
    pub folder: PathBuf,
    /// The variables it keeps from the shell that opened it (R6).
    pub env: Vec<(String, String)>,
}

/// Every open thread, asked at each call.
pub type Threads = Arc<dyn Fn() -> Vec<Thread> + Send + Sync>;

/// An error value with a v2 code.
pub fn error(code: &str, message: impl Into<String>) -> H7Error {
    H7Error {
        code: code.to_string(),
        message: message.into(),
        retry: None,
        after_ms: None,
        details: None,
    }
}

/// An `h7/bad_argument`.
pub fn bad_argument(message: impl Into<String>) -> H7Error {
    error(BAD_ARGUMENT, message)
}

/// A time limit in milliseconds as Luau gives it: the default when
/// absent, at most `max`; a value that is not a positive number is wrong.
pub fn time_limit(
    ms: Option<f64>,
    default: std::time::Duration,
    max: std::time::Duration,
) -> Result<std::time::Duration, H7Error> {
    let Some(ms) = ms else {
        return Ok(default);
    };
    if !ms.is_finite() || ms <= 0.0 {
        return Err(bad_argument(format!(
            "TimeoutMs is a number of milliseconds above 0, not {ms}"
        )));
    }
    // Clamped before the conversion: `from_secs_f64` panics on a huge value.
    Ok(std::time::Duration::from_secs_f64(
        (ms / 1000.0).min(max.as_secs_f64()),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;

    #[test]
    fn time_limit_clamps_huge_values_without_panicking() {
        let (default, max) = (Duration::from_secs(30), Duration::from_secs(600));
        for ms in [1e300, f64::MAX, 1e19 * 1000.0] {
            assert_eq!(time_limit(Some(ms), default, max).unwrap(), max, "{ms}");
        }
        assert_eq!(time_limit(None, default, max).unwrap(), default);
        assert_eq!(
            time_limit(Some(1500.0), default, max).unwrap(),
            Duration::from_millis(1500)
        );
        for ms in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(time_limit(Some(ms), default, max).is_err(), "{ms}");
        }
    }
}

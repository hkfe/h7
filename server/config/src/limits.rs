//! `[limits]` (spec 10.1).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::rate::RateLimits;

/// `limits.hot_memory_mb`: `"auto"` (40% of RAM) or a number of MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotMemory {
    Auto,
    Mb(u64),
}

impl Serialize for HotMemory {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            HotMemory::Auto => s.serialize_str("auto"),
            HotMemory::Mb(mb) => s.serialize_u64(*mb),
        }
    }
}

impl<'de> Deserialize<'de> for HotMemory {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Mb(u64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Mb(mb) => Ok(HotMemory::Mb(mb)),
            Raw::Text(text) if text == "auto" => Ok(HotMemory::Auto),
            Raw::Text(text) => Err(serde::de::Error::custom(format_args!(
                "hot_memory_mb = {text:?}: want \"auto\" or a number of MB"
            ))),
        }
    }
}

/// The smallest hot-memory budget, in MB.
pub const HOT_MEMORY_MIN_MB: u64 = 256;
/// `"auto"` is this share of RAM.
pub const AUTO_PERCENT: u64 = 40;
/// `"auto"` when the RAM size cannot be read.
pub const AUTO_FALLBACK_MB: u64 = 2048;

/// The built-in values (spec 10.1).
pub mod defaults {
    pub const WARM_THREADS: u32 = 500;
    pub const MAILBOX: u32 = 1024;
    pub const HELPER_QUEUE: u32 = 32;
    pub const HELPER_TIMEOUT_S: u32 = 30;
    pub const PLUGIN_AGENTS: u32 = 3;
    pub const SYNC_WINDOW_MS: u32 = 50;
    pub const LOG_SIZE_MB: u32 = 10;
    pub const LOG_FILES: u32 = 5;
    /// Off: 0.5 started no CLI before a thread needed it.
    pub const PROCESS_POOL: u32 = 0;
}

/// The inclusive bounds of one number in `[limits]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub key: &'static str,
    pub min: u64,
    pub max: u64,
}

pub const WARM_THREADS: Range = Range {
    key: "warm_threads",
    min: 0,
    max: 1_000_000,
};
pub const MAILBOX: Range = Range {
    key: "mailbox",
    min: 1,
    max: 1_048_576,
};
pub const HELPER_QUEUE: Range = Range {
    key: "helper_queue",
    min: 1,
    max: 65_536,
};
pub const HELPER_TIMEOUT_S: Range = Range {
    key: "helper_timeout_s",
    min: 1,
    max: 3_600,
};
pub const PLUGIN_AGENTS: Range = Range {
    key: "plugin_agents",
    min: 0,
    max: 64,
};
/// 0 would sync on the send path (spec 1.2: zero syncs there).
pub const SYNC_WINDOW_MS: Range = Range {
    key: "sync_window_ms",
    min: 1,
    max: 5_000,
};
pub const LOG_SIZE_MB: Range = Range {
    key: "log_size_mb",
    min: 1,
    max: 1_024,
};
/// Old logs kept besides `server.log` (`server.log.1` newest), so
/// `log_files = 5` means at most 6 files on disk.
pub const LOG_FILES: Range = Range {
    key: "log_files",
    min: 1,
    max: 100,
};

/// CLI processes the pool keeps started ahead of a thread (spec 7.3), at
/// most one per backend and folder that had a fresh start; 0 turns the
/// pool off.
pub const PROCESS_POOL: Range = Range {
    key: "process_pool",
    min: 0,
    max: 16,
};

/// `[limits]`, resolved. Serializable for `/log`-style views; live queue
/// depths ("3 waiting") come from Plan 9's limits keeper, not from here.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Limits {
    /// As configured.
    pub hot_memory: HotMemory,
    /// What `hot_memory` came to on this machine.
    pub hot_memory_mb: u64,
    pub warm_threads: u32,
    pub mailbox: u32,
    pub helper_queue: u32,
    pub helper_timeout_s: u32,
    pub plugin_agents: u32,
    pub sync_window_ms: u32,
    pub log_size_mb: u32,
    pub log_files: u32,
    pub process_pool: u32,
    #[serde(skip)]
    pub(crate) rate: RateLimits,
}

impl Limits {
    pub fn helper_timeout(&self) -> Duration {
        Duration::from_secs(u64::from(self.helper_timeout_s))
    }

    pub fn sync_window(&self) -> Duration {
        Duration::from_millis(u64::from(self.sync_window_ms))
    }

    pub fn hot_memory_bytes(&self) -> u64 {
        self.hot_memory_mb.saturating_mul(1024 * 1024)
    }

    pub fn log_size_bytes(&self) -> u64 {
        u64::from(self.log_size_mb) * 1024 * 1024
    }

    /// `[limits.rate]`, checked. Plan 9's limits keeper builds one
    /// `governor` bucket per entry, shared by every agent using that
    /// account and model (spec 10.1).
    pub fn rate(&self) -> &RateLimits {
        &self.rate
    }
}

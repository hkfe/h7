//! Every limit of the plugin host, in one place.
//!
//! The two marked "manifest" are defaults a plugin's `plugin.toml` may change,
//! up to the maximum beside them.

use std::time::Duration;

/// Luau heap per plugin (manifest `memory_mb`).
pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_MEMORY_BYTES: usize = 256 * 1024 * 1024;

/// Intercept budget per event per plugin (manifest `intercept_ms`).
pub const DEFAULT_INTERCEPT_BUDGET: Duration = Duration::from_millis(200);
pub const MAX_INTERCEPT_BUDGET: Duration = Duration::from_millis(2000);

/// Entry-script load budget.
pub const LOAD_BUDGET: Duration = Duration::from_secs(2);

/// Tool call budget (`timeout_ms` of the tool).
pub const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TOOL_TIMEOUT: Duration = Duration::from_secs(600);

/// Timer and watch callback budget.
pub const CALLBACK_BUDGET: Duration = Duration::from_secs(30);

/// How often the watchdog looks at the plugin threads; also the time slice a
/// handler runs for before it gives its thread back to the executor.
pub const WATCHDOG_TICK: Duration = Duration::from_millis(20);

/// How long after a deadline the gate starts raising instead of yielding.
pub const GATE_GRACE: Duration = Duration::from_millis(50);

/// A plugin thread is unresponsive once one poll of plugin code has run this
/// long.
pub const UNRESPONSIVE_AFTER: Duration = Duration::from_secs(5);

/// How long stopping a plugin waits for its thread.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

/// Job queue per plugin.
pub const JOB_QUEUE: usize = 1024;

/// Faults before a plugin is failed: `FAULT_LIMIT` within `FAULT_WINDOW`.
pub const FAULT_LIMIT: usize = 5;
pub const FAULT_WINDOW: Duration = Duration::from_secs(60);

/// An event passed to or returned by a plugin, as JSON.
pub const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// A value converted from Luau to JSON (`h7.json.encode`, events, tool
/// results, the store), the text `h7.json.encode` makes and the text
/// `h7.json.decode` accepts. A value is measured as it would be expanded,
/// shared tables and strings counted once per reference: `JSON_VALUE_BYTES`
/// per value and key (four values for a Luau `vector`, an array of three
/// once converted), plus the bytes of its strings.
///
/// That measure is a budget proportional to the Rust memory a conversion
/// takes, not a bound on it in bytes. Rust memory outside the plugin's heap
/// limit, for the length of one call: a conversion builds serde's buffered
/// form of the value (for events and other tagged types) and its
/// `serde_json::Value` (32 bytes per value, about 64 per object entry, plus
/// vector slack), and both can be alive at once: about 8 to 10 times the
/// measure, up to about 40 MiB. `h7.json.encode` then writes text of at most
/// this size. `h7.json.decode` builds the `serde_json::Value`
/// of its text before copying it into Luau, and a dense text (`[0,0,...]`, 2
/// bytes per 32-byte value, vectors growing by doubling) can take about 32
/// times its size: up to about 128 MiB per call.
pub const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
/// What one value or key counts towards `MAX_JSON_BYTES`, on top of its
/// string bytes. A unit of the budget, not a cost: a value takes several
/// times this in Rust (see `MAX_JSON_BYTES`).
pub const JSON_VALUE_BYTES: usize = 16;

/// A module file `require` reads.
pub const MAX_MODULE_BYTES: u64 = 4 * 1024 * 1024;

/// Events returned for one event by one plugin.
pub const MAX_EVENTS_RETURNED: usize = 16;

/// Subscriptions (`h7.on` + `h7.session.watch`) per plugin.
pub const MAX_SUBSCRIPTIONS: usize = 64;
/// Tools per plugin.
pub const MAX_TOOLS: usize = 64;
/// Timers per plugin.
pub const MAX_TIMERS: usize = 256;
/// The shortest timer period.
pub const MIN_TIMER_PERIOD: Duration = Duration::from_millis(10);

/// `h7.exec`: concurrent children per plugin.
pub const EXEC_MAX_CHILDREN: usize = 8;
/// `h7.exec`: timeout.
pub const EXEC_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const EXEC_MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// `h7.exec`: output per stream.
pub const EXEC_DEFAULT_OUTPUT_BYTES: usize = 1024 * 1024;
pub const EXEC_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// `h7.store`: key.
pub const STORE_KEY_BYTES: usize = 256;
/// `h7.store`: one value, as JSON.
pub const STORE_VALUE_BYTES: usize = 1024 * 1024;
/// `h7.store`: everything, as JSON.
pub const STORE_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// `h7.store`: write debounce.
pub const STORE_DEBOUNCE: Duration = Duration::from_millis(500);

/// `h7.fs` read or write.
pub const FS_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Tool arguments, and tool result.
pub const TOOL_MAX_BYTES: usize = 1024 * 1024;

/// One log line.
pub const LOG_LINE_BYTES: usize = 8 * 1024;
/// The log file before rotation to `.1`.
pub const LOG_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// `h7.session.send` + `create` per plugin, per minute.
pub const SESSION_SENDS_PER_MINUTE: usize = 120;

/// Install: files.
pub const INSTALL_MAX_FILES: usize = 1000;
/// Install: total size. Symlinks are refused.
pub const INSTALL_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Session creation waits for plugins to load at most this long.
pub const SESSION_READY_WAIT: Duration = Duration::from_secs(10);

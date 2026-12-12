//! Every limit of the plugin host, in one place.

use std::time::Duration;

/// Luau heap per plugin.
pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// Entry-script load budget.
pub const LOAD_BUDGET: Duration = Duration::from_secs(2);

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

/// Faults before a plugin is failed.
pub const FAULT_LIMIT: u32 = 5;

/// An event passed to or returned by a plugin, as JSON.
pub const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// A value converted from Luau to JSON (`h7.json.encode`, events, tool
/// results), the text `h7.json.encode` makes and the text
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

/// One log line.
pub const LOG_LINE_BYTES: usize = 8 * 1024;

/// Per event, per plugin: how long the bus waits for one plugin's hooks.
pub const HOOK_BUDGET: Duration = Duration::from_millis(100);
/// One call of a plugin's `h7.status` function.
pub const STATUS_BUDGET: Duration = Duration::from_millis(100);
/// One run of a slash command.
pub const COMMAND_BUDGET: Duration = Duration::from_secs(10);
/// One widget event handler.
pub const UI_BUDGET: Duration = Duration::from_secs(10);
/// One formatter call.
pub const FORMAT_BUDGET: Duration = Duration::from_millis(50);
/// Formatters one plugin may register.
pub const MAX_FORMATTERS: usize = 32;
/// One call of a plugin tool.
pub const TOOL_BUDGET: Duration = Duration::from_secs(60);
/// A tool may ask for up to this (`timeout_ms`), e.g. to wait for another agent.
pub const MAX_TOOL_BUDGET: Duration = Duration::from_secs(600);
/// `h7.sessions.create` and `h7.sessions.send`, per plugin, per minute.
pub const SESSION_SENDS_PER_MINUTE: usize = 120;
/// `h7.sessions.wait` without a timeout: the calling job's own budget still applies.
pub const WAIT_DEFAULT: Duration = Duration::from_secs(600);
/// `h7.memory.update` tries this many times before it gives up.
pub const UPDATE_RETRIES: u32 = 8;
pub const MAX_HOOKS: usize = 64;
pub const MAX_COMMANDS: usize = 32;
pub const MAX_TOOLS: usize = 32;
pub const MAX_SETTINGS: usize = 32;
/// Declared arguments of one command.
pub const MAX_ARGS: usize = 8;
/// `h7.key` bindings per plugin.
pub const MAX_KEYS: usize = 16;
/// Candidates a plugin's `complete` function may give.
pub const MAX_COMPLETIONS: usize = 100;
/// One call of a plugin's `complete` function.
pub const COMPLETION_BUDGET: Duration = Duration::from_millis(100);
pub const COMMAND_DESCRIPTION_CHARS: usize = 120;
pub const TOOL_DESCRIPTION_BYTES: usize = 2048;
pub const TOOL_SCHEMA_BYTES: usize = 64 * 1024;
/// A tool's result, and a tool's input, as JSON text.
pub const TOOL_IO_BYTES: usize = 1024 * 1024;
/// What a status function returns is cut to this many characters (first line only).
pub const STATUS_CHARS: usize = 32;

/// `h7.fs.read` and `h7.fs.write`.
pub const FS_MAX_BYTES: usize = 8 * 1024 * 1024;
/// `h7.exec` children running at once, per plugin.
pub const EXEC_MAX_CHILDREN: usize = 8;
/// Timers alive at once, per plugin.
pub const MAX_TIMERS: usize = 64;
pub const MIN_AFTER: Duration = Duration::from_millis(1);
pub const MIN_EVERY: Duration = Duration::from_millis(100);
/// One timer callback.
pub const TIMER_BUDGET: Duration = Duration::from_secs(10);

/// Tasks running at once, per plugin.
pub const MAX_TASKS: usize = 64;
/// A task's budget when it asks for none.
pub const TASK_BUDGET: Duration = Duration::from_secs(30 * 60);
/// The most a task may ask for (`timeout`).
pub const MAX_TASK_BUDGET: Duration = Duration::from_secs(4 * 60 * 60);
/// One run of a task's `finally`.
pub const FINALLY_BUDGET: Duration = Duration::from_secs(10);
/// Finished tasks whose outcome is kept for `join` and `status`; older ones are forgotten.
pub const FINISHED_TASKS_KEPT: usize = 256;

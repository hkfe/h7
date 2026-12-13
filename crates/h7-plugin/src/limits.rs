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
/// `h7.sessions.create`, `h7.sessions.send` and `h7.tunnel` sends, counted together, per plugin,
/// per minute (v1 core design, AgentTunnel "Rate").
pub const SESSION_SENDS_PER_MINUTE: usize = 60;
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

// ---- M10 ------------------------------------------------------------------

/// `h7.http` (Task 12): bodies, time, and how many at once and per minute, per plugin.
pub const HTTP_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
pub const HTTP_MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;
pub const HTTP_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const HTTP_MAX_TIMEOUT: Duration = Duration::from_secs(120);
pub const HTTP_MAX_CONCURRENT: usize = 4;
pub const HTTP_PER_MINUTE: usize = 120;
pub const HTTP_MAX_REDIRECTS: usize = 5;
/// Request headers a plugin may set, and their total size.
pub const HTTP_MAX_HEADERS: usize = 64;
/// `h7.text.html_to_text`: the largest page it converts (an `h7.http` response at most).
pub const TEXT_HTML_MAX_BYTES: usize = HTTP_MAX_RESPONSE_BYTES;
/// `h7.text.html_to_text { width }`: the narrowest and widest lines.
pub const TEXT_MIN_WIDTH: usize = 20;
pub const TEXT_MAX_WIDTH: usize = 10_000;
pub const HTTP_HEADER_BYTES: usize = 16 * 1024;

/// `h7.process.spawn` (Task 8): processes alive at once, per plugin.
pub const MAX_PROCESSES: usize = 4;
/// Longest line handed to a `lines` callback; a longer one arrives in pieces marked `partial`.
pub const PROCESS_LINE_BYTES: usize = 64 * 1024;
/// Biggest chunk handed to a `raw` callback.
pub const PROCESS_CHUNK_BYTES: usize = 64 * 1024;
/// Lines or chunks waiting for the plugin, per stream, before H7 stops reading the pipe.
pub const PROCESS_QUEUE: usize = 64;
/// One output or exit callback.
pub const PROCESS_CALLBACK_BUDGET: Duration = Duration::from_secs(1);
/// One `handle:write(data)`.
pub const PROCESS_WRITE_BYTES: usize = 1024 * 1024;

/// `h7.fs.watch` (Task 9).
pub const MAX_WATCHES: usize = 8;
pub const WATCH_DEFAULT_DEBOUNCE: Duration = Duration::from_millis(200);
pub const WATCH_MIN_DEBOUNCE: Duration = Duration::from_millis(50);
pub const WATCH_MAX_DEBOUNCE: Duration = Duration::from_secs(5);
/// Events per callback; more in one window are dropped and the batch says `overflow`.
pub const WATCH_MAX_BATCH: usize = 1000;
pub const WATCH_MAX_IGNORES: usize = 32;
pub const WATCH_CALLBACK_BUDGET: Duration = Duration::from_secs(1);
/// How long one `h7.tunnel.on` or `h7.tunnel.watch` handler call may take.
pub const TUNNEL_HANDLER_BUDGET: Duration = Duration::from_secs(30);

/// Input hooks (Task 14).
pub const SUBMIT_BUDGET: Duration = Duration::from_millis(100);
pub const SUBMIT_CHAIN_BUDGET: Duration = Duration::from_millis(300);
pub const MENTION_BUDGET: Duration = Duration::from_millis(150);
pub const EXPAND_BUDGET: Duration = Duration::from_millis(500);
pub const MAX_MENTION_PROVIDERS: usize = 4;
pub const MAX_MENTION_ITEMS: usize = 50;
/// A rich completion item's label and detail, in characters.
pub const ITEM_LABEL_CHARS: usize = 80;
pub const ITEM_DETAIL_CHARS: usize = 120;

/// Plugin to plugin (Tasks 16-19).
pub const MAX_DEPENDENCIES: usize = 16;
pub const MAX_EXPORTS: usize = 32;
pub const CALL_BUDGET: Duration = Duration::from_secs(5);
pub const MAX_CALL_BUDGET: Duration = Duration::from_secs(60);
pub const MAX_CALL_DEPTH: u32 = 4;
/// Arguments and result of one call, as JSON.
pub const CALL_IO_BYTES: usize = 1024 * 1024;
pub const PLUGIN_EVENT_BUDGET: Duration = Duration::from_millis(100);
pub const PLUGIN_EVENT_BYTES: usize = 64 * 1024;
pub const EMITS_PER_SECOND: usize = 100;

/// `h7.os` (Task 22).
pub const NOTIFY_BURST: usize = 3;
pub const NOTIFY_BURST_WINDOW: Duration = Duration::from_secs(10);
pub const NOTIFY_PER_HOUR: usize = 30;
pub const CLIPBOARD_READS_PER_MINUTE: usize = 10;
pub const CLIPBOARD_WRITES_PER_MINUTE: usize = 30;
pub const NOTIFY_TITLE_CHARS: usize = 100;
pub const NOTIFY_BODY_CHARS: usize = 500;
pub const CLIPBOARD_MAX_BYTES: usize = 1024 * 1024;

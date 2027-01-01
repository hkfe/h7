//! A plugin's own log lines (spec 8.2): `print` (info), `warn` (warn)
//! and the local `Log` service (`Log:Info`, `Log:Warn`, `Log:Error`). All
//! go through one [`Sink`] per VM, kept in its app data, to the host's
//! [`Print`], which puts them in the plugin's log (`plugins.log`).
//!
//! - Each line is redacted in the VM first ([`crate::scrub::redact`]:
//!   home paths, user names, tokens). The host then hides every known
//!   vault value before it stores the line, and cuts it to [`LINE_BYTES`].
//! - A plugin writes at most [`LINES_PER_MINUTE`] lines a minute. Past
//!   that, lines are only counted; the first line of the next minute is
//!   "dropped N lines" at warn, then the line itself. Both count toward
//!   the new minute. The count waits for that next line: a plugin that
//!   goes quiet, or whose VM is dropped, never writes it.
//! - `Log`'s message is text or an error value (`H7Error`), which writes
//!   as "<code>: <message>", then its `fix` when it has one.
//! - `Log`'s optional fields go after the message as JSON. A field named
//!   in `registry::SECRET_FIELDS`, at any depth, shows as `[secret]`.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mlua::{Lua, MultiValue, Table, Value};

use crate::bridge::LocalFn;
use crate::error::bad_argument;
use crate::faults::Level;
use crate::rt::Print;
use crate::scrub::{REDACT_BYTES, redact};

/// The bytes kept of one log line.
pub const LINE_BYTES: usize = 2048;
/// Lines a plugin may write in [`RATE_WINDOW`].
pub const LINES_PER_MINUTE: u32 = 200;
/// The window of [`LINES_PER_MINUTE`].
pub const RATE_WINDOW: Duration = Duration::from_secs(60);

/// What a [`Sink`] reads the time from: a test's clock, or the real one.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// One VM's way to the plugin's log, rate-capped.
pub struct Sink {
    print: Print,
    now: Clock,
    rate: RefCell<Rate>,
}

/// The current window: when it started, the lines written in it and the
/// lines dropped.
#[derive(Default)]
struct Rate {
    start: Option<Instant>,
    written: u32,
    dropped: u64,
}

impl Sink {
    /// A sink to `print` on the real clock.
    pub fn new(print: Print) -> Sink {
        Sink::with_clock(print, Arc::new(Instant::now))
    }

    /// A sink to `print` that reads the time from `now`.
    pub fn with_clock(print: Print, now: Clock) -> Sink {
        Sink {
            print,
            now,
            rate: RefCell::default(),
        }
    }

    /// Hands `text`, redacted already, to the host at `level`, unless
    /// this minute's lines are used up. The first line after a drop says
    /// how many were dropped.
    pub fn line(&self, level: Level, text: &str) {
        self.line_with(level, || text.to_string());
    }

    /// [`Sink::line`] with the text made only when the line is kept, so a
    /// dropped line costs no redaction.
    fn line_with(&self, level: Level, text: impl FnOnce() -> String) {
        let now = (self.now)();
        let dropped = {
            let mut rate = self.rate.borrow_mut();
            let mut dropped = 0;
            if rate
                .start
                .is_none_or(|s| now.duration_since(s) >= RATE_WINDOW)
            {
                dropped = std::mem::take(&mut rate.dropped);
                rate.start = Some(now);
                rate.written = 0;
            }
            if rate.written >= LINES_PER_MINUTE {
                rate.dropped += 1;
                return;
            }
            rate.written += 1;
            // The "dropped" line is one of this minute's lines too.
            if dropped > 0 && rate.written < LINES_PER_MINUTE {
                rate.written += 1;
            }
            dropped
        };
        if dropped > 0 {
            (self.print)(
                Level::Warn,
                &format!("dropped {dropped} lines: more than {LINES_PER_MINUTE} a minute"),
            );
        }
        (self.print)(level, &text());
    }
}

/// Puts `sink` in the VM's app data, for `print`, `warn` and `Log`.
pub fn install(lua: &Lua, sink: Sink) {
    lua.set_app_data(sink);
}

/// Writes `text`, redacted here, through the VM's sink; nothing when the
/// VM has none (no host log).
pub fn write(lua: &Lua, level: Level, text: &str) {
    if let Some(sink) = lua.app_data_ref::<Sink>() {
        sink.line_with(level, || redact(text));
    }
}

/// `text` cut to at most `max` bytes, never inside a character.
pub fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The local `Log` service: `Info`, `Warn` and `Error`, each
/// `(message, fields?)`, to the same sink as `print`. The message is text
/// or an error value.
pub fn local() -> LocalFn {
    Arc::new(|lua: &Lua, _generated: Option<Table>| {
        let table = lua.create_table()?;
        let handle = table.to_pointer() as usize;
        for (method, level) in [
            ("Info", Level::Info),
            ("Warn", Level::Warn),
            ("Error", Level::Error),
        ] {
            let f = lua.create_function(move |lua, args: MultiValue| {
                let mut args = args.into_iter();
                let this = args.next().unwrap_or(Value::Nil);
                if !matches!(&this, Value::Table(t) if t.to_pointer() as usize == handle) {
                    return Err(crate::glue::colon("Log", method));
                }
                let text = line_of(method, args.next(), args.next())?;
                write(lua, level, &text);
                Ok(())
            })?;
            table.raw_set(method, f)?;
        }
        table.set_readonly(true);
        Ok(table)
    })
}

/// `message`, then the fields as JSON when there are any.
fn line_of(method: &str, message: Option<Value>, fields: Option<Value>) -> mlua::Result<String> {
    let mut text = match message {
        Some(Value::String(s)) => s.to_string_lossy(),
        Some(Value::Table(t)) => match error_line(&t) {
            Some(text) => text,
            None => {
                return Err(bad_argument(format!(
                    "Log:{method} takes an error value with a code and a message"
                )));
            }
        },
        _ => {
            return Err(bad_argument(format!(
                "Log:{method} takes the message as a string or an error value"
            )));
        }
    };
    match fields {
        None | Some(Value::Nil) => {}
        Some(value @ Value::Table(_)) => {
            let mut json = crate::exports::copy_of(&value)
                .map_err(|e| bad_argument(format!("Log:{method} fields must be JSON data: {e}")))?;
            hide_fields(&mut json);
            text.push(' ');
            text.push_str(&json.to_string());
        }
        Some(_) => {
            return Err(bad_argument(format!(
                "Log:{method} takes the fields as a table"
            )));
        }
    }
    Ok(text)
}

/// An error value (`H7Error`, error codes spec 8.2) as "<code>: <message>",
/// then "; fix: <fix>" when it has a fix. None when `code` or `message`
/// is not text.
fn error_line(err: &Table) -> Option<String> {
    let text = |key: &str| match err.raw_get::<Value>(key) {
        Ok(Value::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    let mut line = format!("{}: {}", text("code")?, text("message")?);
    if let Some(fix) = text("fix") {
        line.push_str("; fix: ");
        line.push_str(&fix);
    }
    Some(line)
}

/// Every field named in `registry::SECRET_FIELDS`, at any depth, becomes
/// `[secret]`.
pub fn hide_fields(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if is_secret_field(key) {
                    *v = serde_json::Value::String("[secret]".into());
                } else {
                    hide_fields(v);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(hide_fields),
        _ => {}
    }
}

/// Whether some message's field of this name holds a secret.
fn is_secret_field(name: &str) -> bool {
    (h7_services_api::registry::SECRET_FIELDS.iter()).any(|(_, field)| *field == name)
}

/// The text of `print` and `warn`: their arguments as `tostring` gives
/// them, tab apart, as Luau's `print` joins them. Text past
/// [`REDACT_BYTES`] is dropped.
pub fn joined(tostring: &mlua::Function, args: MultiValue) -> mlua::Result<String> {
    let mut text = String::new();
    for (i, arg) in args.into_iter().enumerate() {
        if text.len() >= REDACT_BYTES {
            break;
        }
        if i > 0 {
            text.push('\t');
        }
        let arg: mlua::LuaString = tostring.call(arg)?;
        text.push_str(&arg.to_string_lossy());
    }
    Ok(text)
}

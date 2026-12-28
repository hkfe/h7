//! A process-wide tap on plugin entries, for `h7 debug --kind plugin`:
//! each time a plugin's code runs (its load, an event, a key or command,
//! an export call, a render), how long it took and how it ended. Off
//! unless the server sets a sink, and then only one atomic load per entry.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use crate::fault::Fault;

/// How an entry ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    /// The plugin raised an error (its own, a call's or a handled task's).
    Error,
    /// It ran past its budget.
    Overrun,
    /// The VM died in it (out of memory or a host panic) or was dead.
    Dead,
}

impl Outcome {
    pub fn of<R>(result: &Result<R, Fault>) -> Outcome {
        match result {
            Ok(_) => Outcome::Ok,
            Err(Fault::Error(_) | Fault::CallError(_) | Fault::Handled(_)) => Outcome::Error,
            Err(Fault::Timeout { .. }) => Outcome::Overrun,
            Err(Fault::OutOfMemory | Fault::Panic(_) | Fault::Dead) => Outcome::Dead,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Overrun => "overrun",
            Outcome::Dead => "dead",
        }
    }
}

/// One plugin entry that ran.
#[derive(Clone, Copy, Debug)]
pub struct EntryRun<'a> {
    pub plugin: &'a str,
    /// The kind of entry: `load`, `event`, `key`, `call` or `render`.
    pub entry: &'a str,
    /// What the profile keeps it as: the kind, or a name (`command:/usage`).
    pub name: &'a str,
    /// Host work done for the plugin (a reply), not the plugin's own.
    pub host: bool,
    pub took: Duration,
    pub outcome: Outcome,
    /// The fault's text when it did not end well.
    pub fault: Option<&'a str>,
}

/// Where entries go.
pub type EntrySink = Arc<dyn Fn(&EntryRun<'_>) + Send + Sync>;

static ON: AtomicBool = AtomicBool::new(false);
static SINK: RwLock<Option<EntrySink>> = RwLock::new(None);

/// Sets (or, with `None`, clears) the sink every plugin entry goes to from
/// now on. One per process: the server's debug service sets it while a
/// tap asks for plugin entries.
pub fn set_sink(sink: Option<EntrySink>) {
    let on = sink.is_some();
    *SINK.write().unwrap_or_else(PoisonError::into_inner) = sink;
    ON.store(on, Ordering::Release);
}

/// Whether a sink is set.
pub fn on() -> bool {
    ON.load(Ordering::Acquire)
}

/// Hands one entry to the sink, if one is set.
pub fn emit<R>(
    plugin: &str,
    entry: &str,
    name: &str,
    host: bool,
    took: Duration,
    result: &Result<R, Fault>,
) {
    if !on() {
        return;
    }
    let sink = SINK.read().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(sink) = sink {
        let fault = result.as_ref().err().map(ToString::to_string);
        sink(&EntryRun {
            plugin,
            entry,
            name,
            host,
            took,
            outcome: Outcome::of(result),
            fault: fault.as_deref(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// An entry as the test's sink saw it: its name, outcome and fault.
    type Seen = (String, &'static str, Option<String>);

    /// The only test that sets the process-wide sink; other tests' VMs may
    /// run entries meanwhile, so only this plugin's count.
    #[test]
    fn entries_reach_the_sink_with_their_outcome_and_none_while_it_is_off() {
        const PLUGIN: &str = "fake_entry_tap_plugin";
        let got: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let keep = got.clone();
        emit::<()>(PLUGIN, "event", "event", false, Duration::ZERO, &Ok(()));
        set_sink(Some(Arc::new(move |e: &EntryRun<'_>| {
            if e.plugin == PLUGIN {
                let fault = e.fault.map(String::from);
                keep.lock()
                    .unwrap()
                    .push((e.name.to_string(), e.outcome.as_str(), fault));
            }
        })));
        let ms = Duration::from_millis(2);
        emit::<()>(PLUGIN, "key", "command:/usage", false, ms, &Ok(()));
        emit::<()>(
            PLUGIN,
            "event",
            "event",
            false,
            ms,
            &Err(Fault::Error("boom".into())),
        );
        let overrun = Fault::Timeout {
            budget: ms,
            file: None,
        };
        emit::<()>(PLUGIN, "render", "render", false, ms, &Err(overrun));
        set_sink(None);
        emit::<()>(PLUGIN, "event", "event", false, ms, &Ok(()));
        let got = got.lock().unwrap().clone();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0], ("command:/usage".into(), "ok", None));
        assert_eq!((got[1].1, got[1].2.as_deref()), ("error", Some("boom")));
        assert_eq!(got[2].1, "overrun");
        assert!(!on());
    }
}

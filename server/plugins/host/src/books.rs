//! Fault books outlive incarnations (decision 6): the kernel makes a new
//! actor on restart, the book stays. `PluginNotices` turns the kernel's
//! stop notice for a plugin into the one coded notice the person sees.
//! Hook faults are counted here too, per plugin and point, loud once per
//! plugin version (plugin API v3 8.3), and so are context provider faults,
//! per plugin and source (23.3). So are the counts of the daily plugin
//! report (plugin API v3 17.6, [`crate::reports`]).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use h7_errors::{Code, codes};
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::{Address, Kernel, Presence};
use h7_plugins_runtime::error::PLUGIN_ERROR;
use h7_plugins_runtime::faults::{FaultBook, Level, LogLine, Stopped, next_step};
use h7_plugins_runtime::rt::Print;
use h7_services_api::pb::catalog::{Conflict, ConflictKind};

use crate::redact::LogRedact;
use crate::reports::Reports;

/// `Notice::next` is `&'static str`; the exact next step is in the detail.
pub const NOTICE_NEXT: &str = "it restarts by itself, or /plugin reload · /plugin log";

/// How often, and for how long, a stop notice waits for the kernel to
/// let go of the stopped incarnation before it reads the hold.
const HOLD_POLL: Duration = Duration::from_millis(10);
const HOLD_WAIT: Duration = Duration::from_secs(1);

/// Every plugin's fault book, by name. The plugin host's own lock: held
/// for in-memory bookkeeping only, never across an `.await`.
#[derive(Clone, Default)]
pub struct Books {
    books: Arc<Mutex<BTreeMap<String, FaultBook>>>,
    /// What each plugin's last load found wrong between its declared
    /// commands and keys and its handlers (contract spec 8.6).
    unhandled: Arc<Mutex<BTreeMap<String, Unhandled>>>,
    /// The catalog's conflicts list (contract spec 8.8), as its last merge
    /// wrote it.
    conflicts: Arc<Mutex<Vec<Conflict>>>,
    /// The plugin the catalog names for each named interface, by
    /// interface: the setting `interfaces/<name>`, or the default when
    /// none is set (plugin API v3 13.2).
    interfaces: Arc<Mutex<BTreeMap<String, String>>>,
    /// Each plugin's hook faults: the version they are of, and a row per
    /// point.
    hook_faults: Arc<Mutex<BTreeMap<String, PluginHookFaults>>>,
    /// Each plugin's context provider faults: the version they are of,
    /// and a row per source.
    context_faults: Arc<Mutex<BTreeMap<String, PluginHookFaults>>>,
    /// The counts of the daily plugin report (plugin API v3 17.6).
    reports: Arc<Reports>,
}

/// One plugin's faults: the version they are of, and a row per point (or
/// per source).
type PluginHookFaults = (String, BTreeMap<String, HookFaults>);

/// The faults of one plugin version's hook at one point (plugin API v3
/// 8.3). Each counts as the plugin's `fail` choice. A context source's
/// faults have the same row (23.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFaults {
    /// The point's dotted name, or the context source's name.
    pub point: String,
    /// The last fault's code: `h7/plugin_hook_fault`,
    /// `h7/plugin_hook_timeout` or `h7/plugin_hook_bad_verdict`; for a
    /// source `h7/context_failed`, `h7/context_timeout` or what its
    /// provider raised.
    pub code: String,
    pub count: u64,
    /// Wall-clock milliseconds of the first and the last fault.
    pub first_ms: u64,
    pub last_ms: u64,
}

/// A plugin's declared names with no handler, and handlers with no
/// declaration, as one load of one version found them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unhandled {
    pub version: String,
    /// One line per name, in a fixed order.
    pub problems: Vec<String>,
}

impl Books {
    /// Runs `f` on `name`'s book, which is made on first use.
    pub fn with<R>(&self, name: &str, f: impl FnOnce(&mut FaultBook) -> R) -> R {
        let mut map = self.books.lock().unwrap_or_else(PoisonError::into_inner);
        f(map
            .entry(name.to_string())
            .or_insert_with(|| FaultBook::new(name)))
    }

    /// The counts of the daily plugin report.
    pub fn reports(&self) -> &Arc<Reports> {
        &self.reports
    }

    /// Keeps what `name`'s load found. True when it is new: no earlier
    /// load of this version found the same, so it is raised. A load that
    /// found nothing clears it.
    pub fn set_unhandled(&self, name: &str, found: Option<Unhandled>) -> bool {
        let mut map = self
            .unhandled
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match found {
            None => {
                map.remove(name);
                false
            }
            Some(u) if map.get(name) == Some(&u) => false,
            Some(u) => {
                map.insert(name.to_string(), u);
                true
            }
        }
    }

    /// What `name`'s last load found wrong with its handlers, if anything.
    pub fn unhandled(&self, name: &str) -> Option<Unhandled> {
        let map = self
            .unhandled
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        map.get(name).cloned()
    }

    /// Keeps the catalog's conflicts list, whole.
    pub fn set_conflicts(&self, rows: Vec<Conflict>) {
        *self
            .conflicts
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = rows;
    }

    /// Keeps the catalog's interface winners, whole.
    pub fn set_interfaces(&self, winners: BTreeMap<String, String>) {
        *self
            .interfaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = winners;
    }

    /// The plugin the catalog names for interface `name`, if any.
    pub fn interface(&self, name: &str) -> Option<String> {
        let map = self
            .interfaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        map.get(name).cloned()
    }

    /// The catalog's conflicts `name` is in, as winner or loser.
    pub fn conflicts_of(&self, name: &str) -> Vec<Conflict> {
        let rows = self
            .conflicts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        rows.iter().filter(|r| involves(r, name)).cloned().collect()
    }

    /// Counts a fault of `plugin`'s hook at `point` (dotted) at `now_ms`.
    /// True for the first of its plugin version and point: its full text,
    /// `why`, goes to the plugin's log, and the caller raises the notice.
    /// `why` must be redacted already.
    pub fn hook_fault(
        &self,
        plugin: &str,
        version: &str,
        point: &str,
        code: Code,
        why: &str,
        now_ms: u64,
    ) -> bool {
        let timeout = code.as_str() == codes::PLUGIN_HOOK_TIMEOUT.as_str();
        self.reports.hook(plugin, point, timeout);
        let first = count(
            &self.hook_faults,
            plugin,
            version,
            point,
            code.as_str(),
            now_ms,
        );
        if first {
            let line = format!("{code} on {point}: {why}");
            self.with(plugin, |b| b.write_error(Level::Error, &line));
        }
        first
    }

    /// `plugin`'s hook faults, a row per point.
    pub fn hook_faults(&self, plugin: &str) -> Vec<HookFaults> {
        rows(&self.hook_faults, plugin)
    }

    /// Counts a fault of `plugin`'s context `source` at `now_ms`, with
    /// `code` the provider's or the host's (plugin API v3 23.3). True for
    /// the first of its plugin version and source: its full text, `why`
    /// (which names the source), goes to the plugin's log. `why` must be
    /// redacted already.
    pub fn context_fault(
        &self,
        plugin: &str,
        version: &str,
        source: &str,
        code: &str,
        why: &str,
        now_ms: u64,
    ) -> bool {
        let first = count(&self.context_faults, plugin, version, source, code, now_ms);
        if first {
            let line = format!("{code}: {why}");
            self.with(plugin, |b| b.write_error(Level::Error, &line));
        }
        first
    }

    /// `plugin`'s context provider faults, a row per source.
    pub fn context_faults(&self, plugin: &str) -> Vec<HookFaults> {
        rows(&self.context_faults, plugin)
    }

    pub fn log(&self, name: &str) -> Vec<LogLine> {
        self.with(name, |b| b.log().iter().cloned().collect())
    }

    pub fn revived(&self, name: &str) {
        self.with(name, FaultBook::revived);
    }

    /// Where `name`'s `print`, `warn` and `Log` lines go: its log, with
    /// every known vault value hidden by `redact` first. The values are
    /// read before the books' lock is taken.
    pub fn print_to(&self, name: &str, redact: LogRedact) -> Print {
        let (books, name) = (self.clone(), name.to_string());
        Arc::new(move |level: Level, text: &str| {
            let text = redact.line(text);
            books.with(&name, |b| b.write_plugin(level, &text));
        })
    }
}

/// Counts a fault of `plugin` at `key` in `map`, with `code`, at `now_ms`.
/// True for the first of its plugin version and key. Another version's
/// rows are dropped first.
fn count(
    map: &Mutex<BTreeMap<String, PluginHookFaults>>,
    plugin: &str,
    version: &str,
    key: &str,
    code: &str,
    now_ms: u64,
) -> bool {
    let mut map = map.lock().unwrap_or_else(PoisonError::into_inner);
    let (of, rows) = map.entry(plugin.to_string()).or_default();
    if of != version {
        *of = version.to_string();
        rows.clear();
    }
    match rows.get_mut(key) {
        Some(row) => {
            row.count += 1;
            row.code = code.to_string();
            row.last_ms = row.last_ms.max(now_ms);
            false
        }
        None => {
            let row = HookFaults {
                point: key.to_string(),
                code: code.to_string(),
                count: 1,
                first_ms: now_ms,
                last_ms: now_ms,
            };
            rows.insert(key.to_string(), row);
            true
        }
    }
}

/// `plugin`'s rows in `map`.
fn rows(map: &Mutex<BTreeMap<String, PluginHookFaults>>, plugin: &str) -> Vec<HookFaults> {
    let map = map.lock().unwrap_or_else(PoisonError::into_inner);
    (map.get(plugin).into_iter())
        .flat_map(|(_, rows)| rows.values().cloned())
        .collect()
}

/// Whether plugin `name` is in `row`: by its source `plugin:<name>`, or for
/// a key by its actions, whose ids are `<name>.<action>`.
fn involves(row: &Conflict, name: &str) -> bool {
    let source = format!("plugin:{name}");
    let action = format!("{name}.");
    let is = |who: &String| {
        if row.kind == ConflictKind::Key as i32 {
            who.starts_with(&action)
        } else {
            *who == source
        }
    };
    is(&row.winner) || row.losers.iter().any(is)
}

/// The kernel's notice sink for a node that runs plugins. Plugin stops
/// become one `h7/plugin_error` notice in spec 10.2's shape; every other
/// notice passes through unchanged.
pub struct PluginNotices {
    inner: Arc<dyn NoticeSink>,
    books: Books,
    /// Weak: the kernel holds this sink, so a strong handle would keep
    /// both alive forever (review M8).
    kernel: OnceLock<Weak<Kernel>>,
}

impl PluginNotices {
    pub fn new(inner: Arc<dyn NoticeSink>, books: Books) -> Arc<PluginNotices> {
        Arc::new(PluginNotices {
            inner,
            books,
            kernel: OnceLock::new(),
        })
    }

    /// The kernel is built with this sink, so it is attached after.
    pub fn attach(&self, kernel: &Arc<Kernel>) {
        let _ = self.kernel.set(Arc::downgrade(kernel));
    }
}

/// The hold the kernel put on `addr`; `None` when it holds it until
/// `/plugin reload`, or holds nothing.
fn hold_of(kernel: Option<&Kernel>, addr: &Address) -> (Presence, Option<Duration>) {
    let presence = kernel.map_or(Presence::Parked, |k| k.presence(addr));
    let hold = match presence {
        Presence::Cold { retry_after } => retry_after,
        _ => None,
    };
    (presence, hold)
}

/// What a stop notice knows of the kernel's hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoldRead {
    /// Read once the kernel let go: `None` holds it until `/plugin reload`.
    Known(Option<Duration>),
    /// The kernel never let go in time: the notice claims neither a
    /// restart time nor a park (review M8).
    Unknown,
}

/// The next step a stop notice gives.
fn next_of(name: &str, hold: HoldRead) -> String {
    match hold {
        HoldRead::Known(h) => next_step(name, h),
        HoldRead::Unknown => {
            format!("it may restart by itself, or /plugin reload {name} · /plugin log {name}")
        }
    }
}

/// Renders a plugin's stop and hands it to `inner`.
fn render(inner: &dyn NoticeSink, books: &Books, n: Notice, hold: HoldRead) {
    let name = n.addr.id().unwrap_or_default().to_string();
    // A stop the actor decided left its reason in the book; anything
    // else (a panic in the host code, a store fault) is rendered from the
    // kernel's own detail.
    let s = books
        .with(&name, FaultBook::take_unnoticed)
        .unwrap_or_else(|| Stopped {
            code: PLUGIN_ERROR,
            message: format!("{name} stopped"),
            cause: n.detail.clone(),
        });
    let detail = s.render(&name, &next_of(&name, hold));
    inner.notice(Notice::new(
        PLUGIN_ERROR.as_str(),
        n.addr,
        detail,
        NOTICE_NEXT,
    ));
}

impl NoticeSink for PluginNotices {
    fn notice(&self, n: Notice) {
        if n.addr.kind() != Some("plugin") {
            return self.inner.notice(n);
        }
        if codes::ACTOR_FAILED == n.code {
            // A failing start raises `h7/actor_failed` and then, once
            // charged, `h7/actor_cold`. Every plugin failure is charged
            // (limit 0), so `h7/actor_cold` is the one notice; this one
            // goes to the plugin's log only.
            let name = n.addr.id().unwrap_or_default().to_string();
            self.books.with(&name, |b| {
                b.write(Level::Error, &format!("{}: {}", n.code, n.detail))
            });
            tracing::warn!(code = n.code, addr = %n.addr, detail = %n.detail, "plugin failed");
            return;
        }
        if codes::ACTOR_COLD != n.code {
            return self.inner.notice(n);
        }
        // The kernel raises `h7/actor_cold` while the dying incarnation is
        // still in its directory, where presence answers `Live`. Wait (off
        // the actor's task) until it lets go, then read the hold.
        let kernel = self.kernel.get().cloned().unwrap_or_default();
        let (presence, hold) = hold_of(kernel.upgrade().as_deref(), &n.addr);
        if presence != Presence::Live {
            return render(self.inner.as_ref(), &self.books, n, HoldRead::Known(hold));
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return render(self.inner.as_ref(), &self.books, n, HoldRead::Unknown);
        };
        let (inner, books) = (Arc::clone(&self.inner), self.books.clone());
        rt.spawn(async move {
            let mut waited = Duration::ZERO;
            let mut hold = HoldRead::Unknown;
            while waited < HOLD_WAIT {
                tokio::time::sleep(HOLD_POLL).await;
                waited += HOLD_POLL;
                let (presence, h) = hold_of(kernel.upgrade().as_deref(), &n.addr);
                if presence != Presence::Live {
                    hold = HoldRead::Known(h);
                    break;
                }
            }
            render(inner.as_ref(), &books, n, hold);
        });
    }

    fn recovered(&self, addr: &Address) {
        self.inner.recovered(addr);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[derive(Default)]
    struct Sink(Mutex<Vec<Notice>>);

    impl NoticeSink for Sink {
        fn notice(&self, n: Notice) {
            self.0.lock().unwrap().push(n);
        }
    }

    fn rendered(hold: HoldRead) -> String {
        let sink = Sink::default();
        let addr: Address = "h7://you/laptop/plugin/crash".parse().unwrap();
        let n = Notice::new(codes::ACTOR_COLD.as_str(), addr, "it failed", NOTICE_NEXT);
        render(&sink, &Books::default(), n, hold);
        let notices = sink.0.lock().unwrap();
        notices[0].detail.clone()
    }

    #[test]
    fn a_hold_never_read_claims_no_park() {
        let detail = rendered(HoldRead::Unknown);
        assert!(!detail.contains("stays stopped"), "{detail}");
        assert!(
            detail.ends_with(
                "next:   it may restart by itself, or /plugin reload crash · /plugin log crash"
            ),
            "{detail}"
        );
    }

    #[test]
    fn a_known_hold_names_the_restart_or_the_park() {
        let held = rendered(HoldRead::Known(Some(Duration::from_secs(30))));
        assert!(held.ends_with("it restarts in 30 s, or /plugin reload crash · /plugin log crash"));
        let parked = rendered(HoldRead::Known(None));
        assert!(
            parked.contains("it stays stopped until /plugin reload crash"),
            "{parked}"
        );
    }

    fn row(kind: ConflictKind, name: &str, winner: &str, losers: &[&str]) -> Conflict {
        Conflict {
            name: name.into(),
            kind: kind as i32,
            winner: winner.into(),
            losers: losers.iter().map(|l| (*l).to_owned()).collect(),
        }
    }

    #[test]
    fn a_hook_fault_is_loud_once_per_version_and_point() {
        let books = Books::default();
        let fault = codes::PLUGIN_HOOK_FAULT;
        let long = "x".repeat(400);
        assert!(books.hook_fault("guard", "1.0.0", "tool.check", fault, &long, 10));
        let timeout = codes::PLUGIN_HOOK_TIMEOUT;
        for at in 11..311 {
            assert!(!books.hook_fault("guard", "1.0.0", "tool.check", timeout, "slow", at));
        }
        assert_eq!(
            books.hook_faults("guard"),
            [HookFaults {
                point: "tool.check".into(),
                code: timeout.as_str().into(),
                count: 301,
                first_ms: 10,
                last_ms: 310,
            }]
        );
        // One full line in the log.
        let lines: Vec<String> = (books.log("guard").into_iter())
            .map(|l| l.text)
            .filter(|t| t.contains("tool.check"))
            .collect();
        assert_eq!(
            lines,
            [format!("h7/plugin_hook_fault on tool.check: {long}")]
        );
        // Another point, or a new version, is loud again.
        assert!(books.hook_fault("guard", "1.0.0", "turn.on_stop", fault, "x", 400));
        assert!(books.hook_fault("guard", "1.1.0", "tool.check", fault, "x", 500));
        assert_eq!(books.hook_faults("guard").len(), 1);
        assert!(books.hook_faults("other").is_empty());
    }

    #[test]
    fn a_context_fault_is_loud_once_per_version_and_source() {
        let books = Books::default();
        let failed = codes::CONTEXT_FAILED.as_str();
        let why = "notes.tickets failed: boom";
        assert!(books.context_fault("notes", "1.0.0", "tickets", failed, why, 10));
        for at in 11..21 {
            assert!(!books.context_fault("notes", "1.0.0", "tickets", failed, why, at));
        }
        assert_eq!(
            books.context_faults("notes"),
            [HookFaults {
                point: "tickets".into(),
                code: failed.into(),
                count: 11,
                first_ms: 10,
                last_ms: 20,
            }]
        );
        let lines: Vec<String> = (books.log("notes").into_iter())
            .map(|l| l.text)
            .filter(|t| t.contains("notes.tickets"))
            .collect();
        assert_eq!(lines, ["h7/context_failed: notes.tickets failed: boom"]);
        // Hook rows are apart; a new version is loud again.
        assert!(books.hook_faults("notes").is_empty());
        assert!(books.context_fault("notes", "1.1.0", "tickets", failed, why, 30));
    }

    #[test]
    fn a_plugin_sees_the_conflicts_it_wins_or_loses() {
        let books = Books::default();
        let deploy = row(
            ConflictKind::Command,
            "deploy",
            "plugin:alpha",
            &["plugin:zed"],
        );
        let key = row(
            ConflictKind::Key,
            "ctrl+b",
            "actions.threads",
            &["notes.open"],
        );
        books.set_conflicts(vec![deploy.clone(), key.clone()]);
        assert_eq!(books.conflicts_of("alpha"), std::slice::from_ref(&deploy));
        assert_eq!(books.conflicts_of("zed"), [deploy]);
        assert_eq!(books.conflicts_of("notes"), [key]);
        assert!(books.conflicts_of("note").is_empty(), "by whole name");
        books.set_conflicts(Vec::new());
        assert!(books.conflicts_of("alpha").is_empty());
    }
}

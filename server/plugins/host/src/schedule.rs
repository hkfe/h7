//! Scheduled jobs in plugins (plugin API v3 23.5): the host's side of the
//! schedule service.
//!
//! The service keeps the jobs and says when one is due; the host runs it.
//! [`PluginJobs`] is what the service asks ([`h7_svc_schedule::Owners`]):
//! whether a plugin's jobs may fire now, whether its manifest declares a
//! job, and to run one. A lazy plugin that waits is woken by the firing
//! (each `[schedule.<name>]` is a derived trigger, `schedule:<name>`). A
//! stopped, held or removed plugin's jobs do not fire; the service keeps
//! them.
//!
//! A run goes to the running incarnation: [`JobRegistry`] numbers it,
//! wakes the plugin's actor, and the actor runs the Luau handler as a task
//! ([`h7_plugins_runtime::schedule::serve`]) with caller kind `schedule`.
//! The handler has [`RUN_DEADLINE_MS`]; past that the host stops waiting,
//! the actor drops the task so it never runs again, and the plugin's log
//! says so.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::time::Duration;

use h7_kernel::{Body, Ctx};
use h7_plugins_runtime::faults::Level;
use h7_plugins_runtime::schedule::Outcome;
use h7_services_api::pb::schedule::FiredEvent;
use h7_svc_schedule::{Clock, Owners, RUN_DEADLINE_MS, Schedule, Wait};
use tokio::sync::oneshot;

use crate::actor::{Origin, Stamped, Wake};
use crate::host::{HostState, PluginHost};

/// What one run gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Ran {
    /// The handler ended, or the plugin had no handler after all.
    Outcome(Outcome),
    /// The handler did not end within [`RUN_DEADLINE_MS`].
    TimedOut,
    /// The plugin is not running and could not be woken.
    NotRunning,
}

/// What the host tells the schedule service: look again (a plugin
/// started or stopped), or an uninstalled plugin's jobs go.
pub trait JobsSink: Send + Sync {
    fn wake(&self);
    fn removed(&self, plugin: &str);
}

/// The schedule service as the host's [`JobsSink`]. It holds the service
/// weakly: the services system owns it.
pub struct ScheduleSink(pub Weak<Schedule>);

impl JobsSink for ScheduleSink {
    fn wake(&self) {
        if let Some(s) = self.0.upgrade() {
            s.wake();
        }
    }

    fn removed(&self, plugin: &str) {
        let (Some(s), Ok(rt)) = (self.0.upgrade(), tokio::runtime::Handle::try_current()) else {
            return;
        };
        let plugin = plugin.to_string();
        rt.spawn(async move {
            if let Err(e) = s.clear(&plugin).await {
                tracing::warn!(plugin = %plugin, error = %e, "an uninstalled plugin's jobs were not cleared");
            }
        });
    }
}

/// A run waiting for its plugin's incarnation to take it.
pub(crate) struct Pending {
    plugin: String,
    inc: u64,
    pub(crate) fired: FiredEvent,
    pub(crate) reply: oneshot::Sender<Outcome>,
}

#[derive(Default)]
struct Inner {
    /// The running incarnations of plugins that declare jobs: stamp and
    /// context, by plugin.
    live: BTreeMap<String, (u64, Ctx)>,
    runs: BTreeMap<u64, Pending>,
    next: u64,
}

/// The host's job registry. One per plugin host, shared by its actors.
#[derive(Default)]
pub struct JobRegistry {
    inner: Mutex<Inner>,
    sink: RwLock<Option<Arc<dyn JobsSink>>>,
}

impl JobRegistry {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sink(&self) -> Option<Arc<dyn JobsSink>> {
        self.sink
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Where starts, stops and removals are told from now on; `None`
    /// when the schedule service goes.
    pub fn set_sink(&self, sink: Option<Arc<dyn JobsSink>>) {
        *self.sink.write().unwrap_or_else(PoisonError::into_inner) = sink;
    }

    /// Incarnation `inc` of `plugin`, which declares jobs, started.
    pub fn started(&self, plugin: &str, inc: u64, ctx: Ctx) {
        self.lock().live.insert(plugin.to_string(), (inc, ctx));
        if let Some(sink) = self.sink() {
            sink.wake();
        }
    }

    /// Incarnation `inc` of `plugin` went away. Its waiting runs end
    /// unanswered; the jobs stay with the service.
    pub fn stopped(&self, plugin: &str, inc: u64) {
        let was = {
            let mut g = self.lock();
            g.runs.retain(|_, r| !(r.plugin == plugin && r.inc == inc));
            let mine = g.live.get(plugin).is_some_and(|(i, _)| *i == inc);
            if mine {
                g.live.remove(plugin);
            }
            mine
        };
        if was && let Some(sink) = self.sink() {
            sink.wake();
        }
    }

    /// `plugin` was uninstalled: its jobs go.
    pub fn removed(&self, plugin: &str) {
        if let Some(sink) = self.sink() {
            sink.removed(plugin);
        }
    }

    /// Whether an incarnation of `plugin` takes runs now.
    pub fn is_running(&self, plugin: &str) -> bool {
        self.lock().live.contains_key(plugin)
    }

    /// Hands `fired` to its plugin's running incarnation: the run's id and
    /// where its outcome comes. `None` when no incarnation runs.
    fn deliver(&self, fired: FiredEvent) -> Option<(u64, oneshot::Receiver<Outcome>)> {
        let mut g = self.lock();
        let (inc, ctx) = g.live.get(&fired.plugin).cloned()?;
        g.next += 1;
        let id = g.next;
        let (tx, rx) = oneshot::channel();
        g.runs.insert(
            id,
            Pending {
                plugin: fired.plugin.clone(),
                inc,
                fired,
                reply: tx,
            },
        );
        // An incarnation that ends first drops the run (`stopped`), so
        // the wait for it ends too.
        let wake = Stamped {
            inc,
            wake: Wake::Job(id),
        };
        let _ = ctx.timer_after(Duration::ZERO, Body::local(wake));
        Some((id, rx))
    }

    /// Run `id` passed its deadline. Not taken yet: it never runs. Taken:
    /// the actor drops its task, which never runs again.
    fn expire(&self, plugin: &str, id: u64) {
        let mut g = self.lock();
        if g.runs.remove(&id).is_some() {
            return;
        }
        if let Some((inc, ctx)) = g.live.get(plugin) {
            let wake = Stamped {
                inc: *inc,
                wake: Wake::JobExpired(id),
            };
            let _ = ctx.timer_after(Duration::ZERO, Body::local(wake));
        }
    }

    /// The run `id`, for incarnation `inc` of `plugin` to serve.
    pub(crate) fn take(&self, id: u64, plugin: &str, inc: u64) -> Option<Pending> {
        let mut g = self.lock();
        let mine = g
            .runs
            .get(&id)
            .is_some_and(|r| r.plugin == plugin && r.inc == inc);
        if mine { g.runs.remove(&id) } else { None }
    }
}

/// Runs the job `fired` names in its plugin: wakes a waiting lazy plugin,
/// hands the run to it and waits for the handler, up to
/// [`RUN_DEADLINE_MS`] on `clock`. What is not a clean end goes to the
/// plugin's log.
pub async fn run(host: &PluginHost, fired: FiredEvent, clock: &dyn Clock) -> Ran {
    let (plugin, job) = (fired.plugin.clone(), fired.name.clone());
    host.wake_for_job(&plugin, &job).await;
    let jobs = host.jobs();
    let mut delivered = jobs.deliver(fired.clone());
    if delivered.is_none() && host.0.is_live(&plugin) {
        // Live but still loading: its jobs take runs once the load ends.
        if let Err(e) = host.ensure_plugin(&plugin).await {
            tracing::warn!(plugin = %plugin, error = %e, "waiting for a plugin to load for its job failed");
        }
        delivered = jobs.deliver(fired);
    }
    let Some((id, rx)) = delivered else {
        host.note(
            &plugin,
            Level::Warn,
            &format!("job {job} was due, and {plugin} is not running"),
        );
        return Ran::NotRunning;
    };
    let deadline = clock.sleep_until(clock.now_ms().saturating_add(RUN_DEADLINE_MS));
    let ran = tokio::select! {
        out = rx => match out {
            Ok(outcome) => Ran::Outcome(outcome),
            Err(_) => Ran::NotRunning,
        },
        () = deadline => {
            jobs.expire(&plugin, id);
            Ran::TimedOut
        }
    };
    let line = match &ran {
        Ran::Outcome(Outcome::Done) => None,
        Ran::Outcome(Outcome::NoHandler) => Some((
            Level::Warn,
            format!(
                "job {job} was due, and the plugin gives it no handler: call Schedule:On({job:?}, fn)"
            ),
        )),
        Ran::Outcome(Outcome::Failed(f)) => {
            Some((Level::Error, format!("{}: {}", f.code, f.message)))
        }
        Ran::TimedOut => Some((
            Level::Warn,
            format!(
                "the scheduled run of {job} passed its {} s deadline, so it was stopped",
                RUN_DEADLINE_MS / 1000
            ),
        )),
        Ran::NotRunning => Some((
            Level::Warn,
            format!("the scheduled run of {job} ended as {plugin} stopped"),
        )),
    };
    if let Some((level, line)) = line {
        host.note(&plugin, level, &line);
    }
    ran
}

/// The plugin host as the schedule service's [`Owners`]. It holds the
/// host once it runs, weakly; until then, and after it stops, no job
/// fires and none is declared.
pub struct PluginJobs {
    host: RwLock<Option<Weak<HostState>>>,
    clock: Arc<dyn Clock>,
}

impl PluginJobs {
    /// Runs end on `clock`'s deadline: the wall clock in the server, the
    /// harness's in specs.
    pub fn new(clock: Arc<dyn Clock>) -> PluginJobs {
        PluginJobs {
            host: RwLock::new(None),
            clock,
        }
    }

    /// The host, or `None` when it stops.
    pub fn set(&self, host: Option<&PluginHost>) {
        *self.host.write().unwrap_or_else(PoisonError::into_inner) =
            host.map(|h| Arc::downgrade(&h.0));
    }

    fn host(&self) -> Option<PluginHost> {
        self.host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
            .map(PluginHost)
    }
}

impl Owners for PluginJobs {
    fn live(&self, plugin: &str) -> bool {
        self.host().is_some_and(|h| h.job_live(plugin))
    }

    fn declares(&self, plugin: &str, name: &str) -> bool {
        self.host()
            .and_then(|h| h.spec(plugin))
            .is_some_and(|s| s.manifest.schedule.contains_key(name))
    }

    fn dev(&self, plugin: &str) -> bool {
        self.host()
            .and_then(|h| h.spec(plugin))
            .is_some_and(|s| s.origin == Origin::Dev)
    }

    fn fire(&self, fired: FiredEvent) -> Wait {
        let host = self.host();
        let clock = Arc::clone(&self.clock);
        Box::pin(async move {
            if let Some(host) = host {
                run(&host, fired, clock.as_ref()).await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_for_a_plugin_not_running_is_not_delivered() {
        let jobs = JobRegistry::default();
        let fired = FiredEvent {
            plugin: "notes".into(),
            name: "refresh".into(),
            ..FiredEvent::default()
        };
        assert!(jobs.deliver(fired).is_none());
        assert!(!jobs.is_running("notes"));
    }

    #[test]
    fn an_old_incarnation_taking_a_run_gets_none() {
        let jobs = JobRegistry::default();
        assert!(jobs.take(1, "notes", 1).is_none());
        jobs.stopped("notes", 1);
        assert!(!jobs.is_running("notes"));
    }
}

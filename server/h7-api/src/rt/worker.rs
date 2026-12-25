//! The plugin workers (design spec 7.1): a small pool of threads, each
//! owning the VMs pinned to it. A VM is made on its worker and never
//! moves; everything else reaches it through the worker's queue.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use mlua::Lua;

use super::budget::Entry;
use super::lazy::Cause;
use super::profile::Report;
use super::vm::{Fault, Vm, VmConfig};

/// Workers when `[plugins] workers` is not set.
pub const DEFAULT_WORKERS: usize = 2;
/// The most `[plugins] workers` may ask for.
pub const MAX_WORKERS: usize = 4;

/// Each worker's stack. Reactive updates nest in Rust and Lua (see
/// `MAX_DEPTH` in `reactive`), so give them room in a debug build too.
const WORKER_STACK: usize = 8 << 20;

type Job = Box<dyn FnOnce(Option<&mut Vm>) + Send>;

enum Msg {
    Spawn {
        id: u64,
        name: String,
        config: VmConfig,
        reply: Sender<Result<(), String>>,
    },
    Run {
        id: u64,
        job: Job,
    },
    Remove {
        id: u64,
    },
    Stop,
}

/// VMs on each worker, and the ids of the VMs not yet removed.
struct Load {
    counts: Vec<usize>,
    live: HashSet<u64>,
}

/// What the worker has done with one VM, for callers that poll it
/// without a job (the runtime's pump).
#[derive(Default)]
struct Activity {
    /// Jobs run on the VM so far.
    jobs: AtomicU64,
    /// Whether task slices or kept faults wait for [`Vm::deliver`], as
    /// of the last job.
    queued: AtomicBool,
}

struct Worker {
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

/// The pool. Dropping it stops its workers after the jobs already queued;
/// the VMs on them are dropped, and their handles answer [`Fault::Dead`].
pub struct Pool {
    workers: Vec<Worker>,
    /// VMs on each worker, for placing a new one on the emptiest.
    load: Mutex<Load>,
    next: AtomicU64,
}

impl Default for Pool {
    fn default() -> Self {
        Pool::new(DEFAULT_WORKERS)
    }
}

impl Pool {
    /// A pool of `workers` threads, from 1 to [`MAX_WORKERS`].
    pub fn new(workers: usize) -> Pool {
        let workers: Vec<Worker> = (0..workers.clamp(1, MAX_WORKERS))
            .filter_map(|index| {
                let (tx, rx) = mpsc::channel();
                let thread = std::thread::Builder::new()
                    .name(format!("h7-plugins-{index}"))
                    .stack_size(WORKER_STACK)
                    .spawn(move || serve(rx))
                    .ok()?;
                Some(Worker {
                    tx,
                    thread: Some(thread),
                })
            })
            .collect();
        Pool {
            load: Mutex::new(Load {
                counts: vec![0; workers.len()],
                live: HashSet::new(),
            }),
            workers,
            next: AtomicU64::new(1),
        }
    }

    /// How many workers run.
    pub fn workers(&self) -> usize {
        self.workers.len()
    }

    /// Makes the plugin `name`'s VM on the worker with the fewest VMs.
    pub fn spawn(&self, name: &str, config: VmConfig) -> Result<VmHandle, String> {
        let worker = {
            let mut load = self.load.lock().unwrap_or_else(|e| e.into_inner());
            let (worker, count) = (load.counts.iter_mut().enumerate())
                .min_by_key(|(_, count)| **count)
                .ok_or_else(|| format!("{name}: no plugin worker is running"))?;
            *count += 1;
            worker
        };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let tx = self.workers[worker].tx.clone();
        let (reply, answer) = mpsc::channel();
        let sent = tx.send(Msg::Spawn {
            id,
            name: name.to_string(),
            config,
            reply,
        });
        let made = match sent {
            Ok(()) => answer
                .recv()
                .unwrap_or_else(|_| Err(format!("{name}: its plugin worker stopped"))),
            Err(_) => Err(format!("{name}: its plugin worker stopped")),
        };
        match made {
            Ok(()) => {
                let mut load = self.load.lock().unwrap_or_else(|e| e.into_inner());
                load.live.insert(id);
                drop(load);
                Ok(VmHandle {
                    id,
                    name: name.into(),
                    worker,
                    tx,
                    activity: Arc::default(),
                })
            }
            Err(err) => {
                self.unload(worker);
                Err(err)
            }
        }
    }

    /// Drops `vm` on its worker; its handles answer [`Fault::Dead`].
    /// Removing it again does nothing.
    pub fn remove(&self, vm: &VmHandle) {
        let mut load = self.load.lock().unwrap_or_else(|e| e.into_inner());
        if load.live.remove(&vm.id) {
            if let Some(count) = load.counts.get_mut(vm.worker) {
                *count = count.saturating_sub(1);
            }
            let _ = vm.tx.send(Msg::Remove { id: vm.id });
        }
    }

    fn unload(&self, worker: usize) {
        let mut load = self.load.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = load.counts.get_mut(worker) {
            *count = count.saturating_sub(1);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for worker in &self.workers {
            let _ = worker.tx.send(Msg::Stop);
        }
        for worker in &mut self.workers {
            if let Some(thread) = worker.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// A worker's loop: its VMs by id, and the queue.
fn serve(rx: Receiver<Msg>) {
    let mut vms: HashMap<u64, Vm> = HashMap::new();
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Spawn {
                id,
                name,
                config,
                reply,
            } => {
                let made = Vm::new(&name, config).map(|vm| {
                    vms.insert(id, vm);
                });
                let _ = reply.send(made);
            }
            Msg::Run { id, job } => job(vms.get_mut(&id)),
            Msg::Remove { id } => {
                vms.remove(&id);
            }
            Msg::Stop => break,
        }
    }
}

/// A way to one VM: cheap to clone, usable from any thread.
#[derive(Clone)]
pub struct VmHandle {
    id: u64,
    name: Arc<str>,
    worker: usize,
    tx: Sender<Msg>,
    activity: Arc<Activity>,
}

impl VmHandle {
    /// The plugin's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The worker it is pinned to.
    pub fn worker(&self) -> usize {
        self.worker
    }

    /// Runs `f` on the VM's worker as one `entry`; the answer comes on
    /// the receiver.
    pub fn run<R, F>(&self, entry: Entry, f: F) -> Receiver<Result<R, Fault>>
    where
        R: Send + 'static,
        F: FnOnce(&Lua) -> mlua::Result<R> + Send + 'static,
    {
        self.ask(
            move |vm| match vm {
                Some(vm) => vm.run(entry, f),
                None => Err(Fault::Dead),
            },
            Err(Fault::Dead),
        )
    }

    /// [`VmHandle::run`], kept in the profile as `name`
    /// (`command:/usage`).
    pub fn run_as<R, F>(&self, entry: Entry, name: &str, f: F) -> Receiver<Result<R, Fault>>
    where
        R: Send + 'static,
        F: FnOnce(&Lua) -> mlua::Result<R> + Send + 'static,
    {
        let name = name.to_string();
        let asked = std::time::Instant::now();
        self.ask(
            move |vm| {
                let waited = asked.elapsed();
                let out = match vm {
                    Some(vm) => vm.run_as(entry, &name, f),
                    None => Err(Fault::Dead),
                };
                let total = asked.elapsed();
                if waited > std::time::Duration::from_millis(100)
                    || total > std::time::Duration::from_millis(150)
                {
                    eprintln!("H7PROF job {entry:?} {name} waited {waited:?} total {total:?}");
                }
                out
            },
            Err(Fault::Dead),
        )
    }

    /// Runs the chunk `source`, named `file`, as one `entry`.
    pub fn exec(&self, entry: Entry, file: &str, source: &str) -> Receiver<Result<(), Fault>> {
        let (file, source) = (file.to_string(), source.to_string());
        self.ask(
            move |vm| match vm {
                Some(vm) => vm.exec(entry, &file, &source),
                None => Err(Fault::Dead),
            },
            Err(Fault::Dead),
        )
    }

    /// Whether the VM still runs.
    pub fn alive(&self) -> Receiver<bool> {
        self.ask(|vm| vm.is_some_and(|vm| vm.alive()), false)
    }

    /// The bytes the VM's heap holds now.
    pub fn heap(&self) -> Receiver<usize> {
        self.ask(|vm| vm.map_or(0, |vm| vm.heap()), 0)
    }

    /// The VM's profile; `None` once it is removed.
    pub fn profile(&self) -> Receiver<Option<Report>> {
        self.ask(|vm| vm.map(|vm| vm.profile()), None)
    }

    /// Notes what loaded the plugin, for its profile.
    pub fn loaded_by(&self, cause: Cause) {
        self.post(move |vm| {
            if let Some(vm) = vm {
                vm.loaded_by(&cause);
            }
        });
    }

    /// Runs the task slices queued on the VM ([`Vm::deliver`]): handlers,
    /// waiting tasks, and the replies of calls to other plugins.
    pub fn deliver(&self) -> Receiver<Vec<Fault>> {
        self.ask(|vm| vm.map_or_else(Vec::new, Vm::deliver), Vec::new())
    }

    /// How many jobs have run on the VM so far. A job reads the count
    /// before its own.
    pub fn jobs(&self) -> u64 {
        self.activity.jobs.load(Ordering::Acquire)
    }

    /// Whether task slices or kept faults waited for [`VmHandle::deliver`]
    /// after the last job ran on the VM.
    pub fn queued(&self) -> bool {
        self.activity.queued.load(Ordering::Acquire)
    }

    /// Whether `other` is a handle to the same VM.
    pub fn same(&self, other: &VmHandle) -> bool {
        self.id == other.id && Arc::ptr_eq(&self.name, &other.name)
    }

    /// Runs `f` with the VM on its worker, `None` once it is removed;
    /// nothing answers. A job that never runs, since the worker stopped,
    /// is dropped with what it holds.
    pub(crate) fn post(&self, f: impl FnOnce(Option<&mut Vm>) + Send + 'static) {
        let activity = self.activity.clone();
        let _ = self.tx.send(Msg::Run {
            id: self.id,
            job: Box::new(move |mut vm| {
                f(vm.as_deref_mut());
                note(&activity, vm);
            }),
        });
    }

    /// Runs `f` with the VM on its worker; `gone` when the worker stopped.
    fn ask<T: Send + 'static>(
        &self,
        f: impl FnOnce(Option<&mut Vm>) -> T + Send + 'static,
        gone: T,
    ) -> Receiver<T> {
        let (tx, answer) = mpsc::channel();
        let reply = Reply {
            tx,
            gone: Some(gone),
        };
        let activity = self.activity.clone();
        // The counts change before the reply goes, so a caller holding
        // its answer never reads them stale.
        let job: Job = Box::new(move |mut vm| {
            let value = f(vm.as_deref_mut());
            note(&activity, vm);
            reply.send(value);
        });
        // A job that never runs (the worker stopped first, or the send
        // failed) is dropped, and its reply answers `gone`.
        let _ = self.tx.send(Msg::Run { id: self.id, job });
        answer
    }
}

/// Counts a job that ran on `vm` and notes whether work waits on it.
fn note(activity: &Activity, vm: Option<&mut Vm>) {
    if let Some(vm) = vm {
        activity.queued.store(vm.has_work(), Ordering::Release);
        activity.jobs.fetch_add(1, Ordering::AcqRel);
    }
}

/// A job's answer: `gone` is sent if the job is dropped unrun.
struct Reply<T> {
    tx: Sender<T>,
    gone: Option<T>,
}

impl<T> Reply<T> {
    fn send(mut self, value: T) {
        self.gone = None;
        let _ = self.tx.send(value);
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        if let Some(gone) = self.gone.take() {
            let _ = self.tx.send(gone);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_job_dropped_unrun_answers_dead() {
        let (tx, rx) = mpsc::channel();
        let vm = VmHandle {
            id: 1,
            name: "a".into(),
            worker: 0,
            tx,
            activity: Arc::default(),
        };
        let answer = vm.exec(Entry::Event, "init.luau", "x = 1");
        // The worker stopped with the job still queued.
        drop(rx);
        assert_eq!(answer.recv().unwrap(), Err(Fault::Dead));
        // Once it is gone, a new job answers the same.
        assert_eq!(
            vm.exec(Entry::Event, "init.luau", "x = 1").recv().unwrap(),
            Err(Fault::Dead)
        );
    }

    #[test]
    fn a_handle_tells_the_jobs_run_and_whether_handlers_wait() {
        let pool = Pool::new(1);
        let mut budgets = crate::rt::Budgets::scaled(100);
        budgets.heap = 16 << 20;
        let vm = pool.spawn("p", VmConfig::new(budgets)).unwrap();
        assert_eq!((vm.jobs(), vm.queued()), (0, false));
        let fired = vm.run(Entry::Event, |lua| {
            let signal = crate::rt::Signal::named(lua, "A")?;
            let connect: mlua::Function = lua
                .load("local s = ... s:Connect(function() end)")
                .into_function()?;
            connect.call::<()>(signal.clone())?;
            signal.fire(lua, mlua::MultiValue::new())
        });
        fired.recv().unwrap().unwrap();
        assert_eq!((vm.jobs(), vm.queued()), (1, true));
        assert!(vm.deliver().recv().unwrap().is_empty());
        assert_eq!((vm.jobs(), vm.queued()), (2, false));
        // The counts are set before each answer goes, every time.
        for n in 1..=200u64 {
            vm.alive().recv().unwrap();
            assert_eq!(vm.jobs(), 2 + n);
        }
    }
}

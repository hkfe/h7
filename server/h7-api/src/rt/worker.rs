//! The plugin workers (design spec 7.1): a small pool of threads, each
//! owning the VMs pinned to it. A VM is made on its worker and never
//! moves; everything else reaches it through the worker's queue.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use mlua::Lua;

use super::budget::Entry;
use super::vm::{Fault, Vm, VmConfig};

/// Workers when `[plugins] workers` is not set.
pub const DEFAULT_WORKERS: usize = 2;
/// The most `[plugins] workers` may ask for.
pub const MAX_WORKERS: usize = 4;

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

struct Worker {
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

/// The pool. Dropping it stops its workers once their queues are empty;
/// the VMs on them are dropped, and their handles answer [`Fault::Dead`].
pub struct Pool {
    workers: Vec<Worker>,
    /// VMs on each worker, for placing a new one on the emptiest.
    load: Mutex<Vec<usize>>,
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
                    .spawn(move || serve(rx))
                    .ok()?;
                Some(Worker {
                    tx,
                    thread: Some(thread),
                })
            })
            .collect();
        Pool {
            load: Mutex::new(vec![0; workers.len()]),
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
            let (worker, count) = (load.iter_mut().enumerate())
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
            Ok(()) => Ok(VmHandle {
                id,
                name: name.into(),
                worker,
                tx,
            }),
            Err(err) => {
                self.unload(worker);
                Err(err)
            }
        }
    }

    /// Drops `vm` on its worker; its handles answer [`Fault::Dead`].
    pub fn remove(&self, vm: &VmHandle) {
        if vm.tx.send(Msg::Remove { id: vm.id }).is_ok() {
            self.unload(vm.worker);
        }
    }

    fn unload(&self, worker: usize) {
        let mut load = self.load.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = load.get_mut(worker) {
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

    /// Runs `f` with the VM on its worker; `gone` when the worker stopped.
    fn ask<T: Send + 'static>(
        &self,
        f: impl FnOnce(Option<&mut Vm>) -> T + Send + 'static,
        gone: T,
    ) -> Receiver<T> {
        let (reply, answer) = mpsc::channel();
        let back = reply.clone();
        let job: Job = Box::new(move |vm| {
            let _ = reply.send(f(vm));
        });
        if self.tx.send(Msg::Run { id: self.id, job }).is_err() {
            let _ = back.send(gone);
        }
        answer
    }
}

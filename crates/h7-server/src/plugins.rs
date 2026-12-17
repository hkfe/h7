//! The Luau runtime lives on its own thread (Lua state cannot move between
//! threads). There is one runtime per folder: the built-ins, the user's
//! scripts and installed plugins in `<home>/scripts` (the defaults are
//! seeded there, see [`crate::seed`]) and the folder's `.h7/scripts`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::{Core, Session};
use h7_lua::{ScriptCommand, Scripts, Setup, Size, Ui, UiPiece, next_ui_id};
use h7_protocol::{Event, Level};

use crate::hub::Hub;
use crate::log;

const BUILTIN: &str = include_str!("builtin.luau");

/// How often script files are checked for changes.
const RELOAD_CHECK: Duration = Duration::from_millis(500);

/// What a script showed, and the session it is about.
pub struct Shown {
    pub session_id: Option<String>,
    pub ui: Vec<Ui>,
}

enum Job {
    Commands {
        cwd: PathBuf,
        reply: Sender<Vec<ScriptCommand>>,
    },
    Run {
        cwd: PathBuf,
        name: String,
        args: String,
        session: Option<(String, Session)>,
        reply: Sender<Option<Shown>>,
    },
    Event {
        session_id: String,
        session: Session,
        /// A protocol event, or one only scripts see (`opened`).
        event: serde_json::Value,
    },
    Reply {
        ui_id: String,
        value: Option<u64>,
        reply: Sender<Option<Shown>>,
    },
    Load {
        cwd: PathBuf,
        reply: Sender<Vec<Ui>>,
    },
    Key {
        cwd: PathBuf,
        key: String,
        view: Option<String>,
        size: Size,
        session: Option<(String, Session)>,
        reply: Sender<Option<Shown>>,
    },
}

/// A key for the scripts: a bound key, or one for an open screen or popup.
pub struct Key {
    pub cwd: PathBuf,
    pub key: String,
    pub view: Option<String>,
    pub size: Size,
    pub session: Option<(String, Session)>,
}

pub struct Plugins {
    jobs: Sender<Job>,
}

impl Plugins {
    pub fn start(hub: Weak<Hub>, core: Arc<Core>) -> Plugins {
        let (jobs, queue) = mpsc::channel();
        thread::spawn(move || {
            let mut host = Host {
                hub,
                core,
                runtimes: HashMap::new(),
                picks: HashMap::new(),
            };
            let mut checked = Instant::now();
            loop {
                match queue.recv_timeout(RELOAD_CHECK) {
                    Ok(job) => host.run(job),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if checked.elapsed() >= RELOAD_CHECK {
                    checked = Instant::now();
                    host.reload_changed();
                }
            }
        });
        Plugins { jobs }
    }

    /// The built-ins and script commands for a folder.
    pub fn commands(&self, cwd: PathBuf) -> Vec<ScriptCommand> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Commands { cwd, reply });
        answer.recv().unwrap_or_default()
    }

    /// Runs a command. `None` if no script has it.
    pub fn run(
        &self,
        cwd: PathBuf,
        name: String,
        args: String,
        session: Option<(String, Session)>,
    ) -> Option<Shown> {
        let (reply, answer) = mpsc::channel();
        let job = Job::Run {
            cwd,
            name,
            args,
            session,
            reply,
        };
        let _ = self.jobs.send(job);
        answer.recv().ok().flatten()
    }

    /// Passes a session's event to the scripts; what they show goes to the
    /// session's clients.
    pub fn event(&self, session_id: &str, session: Session, event: Event) {
        if let Ok(event) = serde_json::to_value(&event) {
            let session_id = session_id.into();
            let _ = (self.jobs).send(Job::Event {
                session_id,
                session,
                event,
            });
        }
    }

    /// Tells the scripts a session opened (`{kind = "opened", cwd}`), new
    /// or reopened, before its first message: a script can draw what it
    /// knows of the folder at once.
    pub fn opened(&self, session_id: &str, session: Session) {
        let cwd = session.status().cwd.to_string_lossy().into_owned();
        let event = serde_json::json!({"kind": "opened", "cwd": cwd});
        let session_id = session_id.into();
        let _ = (self.jobs).send(Job::Event {
            session_id,
            session,
            event,
        });
    }

    /// The folder's theme and keys.
    pub fn load(&self, cwd: PathBuf) -> Vec<Ui> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Load { cwd, reply });
        answer.recv().unwrap_or_default()
    }

    /// Passes a key to the scripts. `None` if none took it.
    pub fn key(&self, key: Key) -> Option<Shown> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Key {
            cwd: key.cwd,
            key: key.key,
            view: key.view,
            size: key.size,
            session: key.session,
            reply,
        });
        answer.recv().ok().flatten()
    }

    /// Answers a pick-list. `None` if none waits under `ui_id`.
    pub fn reply(&self, ui_id: String, value: Option<u64>) -> Option<Shown> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Reply {
            ui_id,
            value,
            reply,
        });
        answer.recv().ok().flatten()
    }
}

struct Host {
    hub: Weak<Hub>,
    core: Arc<Core>,
    runtimes: HashMap<PathBuf, Scripts>,
    /// Open pick-lists: the folder whose runtime has it, and its session.
    picks: HashMap<String, (PathBuf, Option<String>)>,
}

impl Host {
    fn run(&mut self, job: Job) {
        match job {
            Job::Commands { cwd, reply } => {
                let _ = reply.send(self.scripts(&cwd).commands());
            }
            Job::Run {
                cwd,
                name,
                args,
                session,
                reply,
            } => {
                let (session_id, session) = session.unzip();
                let scripts = self.scripts(&cwd);
                let shown = scripts
                    .run_command(&name, &args, session.as_ref())
                    .then(|| scripts.take_output())
                    .map(|ui| self.shown(&cwd, session_id, ui));
                let _ = reply.send(shown);
            }
            Job::Event {
                session_id,
                session,
                event,
            } => {
                let cwd = session.status().cwd;
                let scripts = self.scripts(&cwd);
                scripts.dispatch(&event, Some(&session));
                let ui = scripts.take_output();
                if !ui.is_empty() {
                    let shown = self.shown(&cwd, Some(session_id), ui);
                    if let Some(hub) = self.hub.upgrade() {
                        hub.deliver(None, shown);
                    }
                }
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } => {
                let answered = self.picks.remove(&ui_id).and_then(|(cwd, session_id)| {
                    let scripts = self.runtimes.get_mut(&cwd)?;
                    let answered = scripts.reply(&ui_id, value);
                    answered.then(|| (cwd, session_id, scripts.take_output()))
                });
                let shown = answered.map(|(cwd, session_id, ui)| self.shown(&cwd, session_id, ui));
                let _ = reply.send(shown);
            }
            Job::Load { cwd, reply } => {
                let _ = reply.send(self.scripts(&cwd).lasting());
            }
            Job::Key {
                cwd,
                key,
                view,
                size,
                session,
                reply,
            } => {
                let (session_id, session) = session.unzip();
                let scripts = self.scripts(&cwd);
                let handled = match &view {
                    Some(view) => scripts.view_key(view, &key, session.as_ref(), size),
                    None => scripts.key(&key, session.as_ref(), size),
                };
                let shown = handled
                    .then(|| scripts.take_output())
                    .map(|ui| self.shown(&cwd, session_id, ui));
                let _ = reply.send(shown);
            }
        }
    }

    /// Notes the pick-lists in `ui` so their answers find their runtime.
    fn shown(&mut self, cwd: &Path, session_id: Option<String>, ui: Vec<Ui>) -> Shown {
        for piece in &ui {
            if matches!(piece.piece, UiPiece::Pick { .. }) {
                let at = (cwd.to_path_buf(), session_id.clone());
                self.picks.insert(piece.ui_id.clone(), at);
            }
        }
        Shown { session_id, ui }
    }

    fn scripts(&mut self, cwd: &Path) -> &mut Scripts {
        let core = &self.core;
        let hub = self.hub.clone();
        self.runtimes.entry(cwd.to_path_buf()).or_insert_with(|| {
            let disabled = core
                .setting("plugins.disabled")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            Scripts::load_with(Setup {
                dirs: vec![
                    core.h7_home().join("scripts"),
                    cwd.join(".h7").join("scripts"),
                ],
                builtin: Some(BUILTIN),
                disabled,
                core: Some(Arc::clone(core)),
                bundled: Vec::new(),
                sessions: Some(Arc::new({
                    let hub = hub.clone();
                    move || hub.upgrade().map(|hub| hub.infos()).unwrap_or_default()
                })),
                chat_changed: Some(Arc::new(move |id: &str| {
                    if let Some(hub) = hub.upgrade() {
                        hub.chat_changed(id)
                    }
                })),
            })
        })
    }

    /// Reloads changed runtimes and tells the sessions in their folders.
    fn reload_changed(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        for (cwd, scripts) in &mut self.runtimes {
            if !scripts.reload_if_changed() {
                continue;
            }
            log::write(format!("scripts reloaded for {}", cwd.display()));
            let loaded = scripts.loaded();
            let mut ui = scripts.take_output();
            ui.extend(scripts.lasting());
            ui.push(Ui {
                ui_id: next_ui_id(),
                piece: UiPiece::Notice {
                    text: "scripts reloaded".into(),
                    level: Level::Info,
                },
                script: String::new(),
            });
            for session_id in hub.sessions_in(cwd) {
                // What a script that is gone showed leaves every window.
                hub.forget_scripts(&session_id, &loaded);
                hub.deliver(
                    None,
                    Shown {
                        session_id: Some(session_id),
                        ui: ui.clone(),
                    },
                );
            }
        }
    }
}

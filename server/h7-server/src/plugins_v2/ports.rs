//! The hub, as the M4 hosts reach it (the D3 seams): its threads, its
//! windows, its chats, and delivery to windows. Each port holds the
//! runtime weakly and finds the hub on each call, so a host made before
//! the hub is whole (the runtime starts inside `Hub::new`) works once it
//! is.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use h7_lua::{Ui, UiPiece, next_ui_id};
use h7_protocol::{Action, ClientKind, Level};
use mlua::{Lua, Value};

use super::Inner;
use crate::hub::{ForkSpec, Hub};
use crate::plugins::Shown;
use crate::services::Targets;
use crate::services::chat::{ChatPort, ChatRecord};
use crate::services::history::{ChatSummary, ClaudeHistory, Entry, HistoryPort, UsageRow};
use crate::services::sessions::{Seed, SessionPort, SessionsService, Snapshot};
use crate::services::windows::{ClientInfo, WindowPort, WindowSnap};

fn hub(me: &Weak<Inner>) -> Option<Arc<Hub>> {
    me.upgrade()?.hub.upgrade()
}

fn hub_or(me: &Weak<Inner>) -> Result<Arc<Hub>, String> {
    hub(me).ok_or_else(|| "the server is stopping".to_string())
}

/// Sends `piece` to window `window` alone.
fn to_window(hub: &Hub, window: u64, piece: UiPiece) {
    let ui_id = next_ui_id();
    hub.deliver(
        None,
        Shown {
            session_id: None,
            ui: vec![Ui {
                ui_id: ui_id.clone(),
                piece,
                script: String::new(),
            }],
            windows: BTreeMap::from([(ui_id, window)]),
        },
    );
}

/// Sends `piece` to every window.
pub fn to_all(hub: &Hub, piece: UiPiece) {
    hub.deliver(
        None,
        Shown {
            session_id: None,
            ui: vec![Ui {
                ui_id: next_ui_id(),
                piece,
                script: String::new(),
            }],
            windows: BTreeMap::new(),
        },
    );
}

/// An action for window `window` to take (`open_session`, `compose`).
pub fn action(
    hub: &Hub,
    window: u64,
    name: Action,
    arg: Option<String>,
    session_id: Option<String>,
    back: Option<String>,
) -> Result<(), String> {
    if hub.client(window).is_none() {
        return Err(format!("no window {window}"));
    }
    let piece = UiPiece::Action {
        name,
        arg,
        session_id,
        back,
    };
    to_window(hub, window, piece);
    Ok(())
}

/// The hub's threads, for Sessions.
pub struct HubSessions(pub Weak<Inner>);

impl HubSessions {
    fn session(&self, id: &str) -> Result<h7_core::Session, String> {
        hub_or(&self.0)?
            .session(id)
            .ok_or_else(|| format!("no thread {id}"))
    }
}

impl SessionPort for HubSessions {
    fn list(&self) -> Vec<Snapshot> {
        let Some(hub) = hub(&self.0) else {
            return Vec::new();
        };
        (hub.infos().into_iter())
            .map(|info| {
                let session = hub.session(&info.session_id);
                let backend =
                    (session.as_ref()).map_or_else(|| "claude".to_string(), |s| s.backend_id());
                let seed = session.map_or_else(Seed::default, |s| {
                    let status = s.status();
                    Seed {
                        model: status.model,
                        context: (status.context_tokens, status.context_window),
                        cost: (status.cost_usd > 0.0).then_some(status.cost_usd),
                        todos: crate::events::todos(&s.todos()),
                    }
                });
                Snapshot {
                    info,
                    backend,
                    queued: Vec::new(),
                    seed,
                }
            })
            .collect()
    }

    fn send(&self, id: &str, text: &str, _from: &str) -> Result<(), String> {
        self.session(id)?.send(text).map_err(|e| e.to_string())
    }

    fn steer(&self, id: &str, text: &str, from: &str) -> Result<(), String> {
        // No backend writes into a running turn yet: it is queued.
        self.send(id, text, from)
    }

    fn interrupt(&self, id: &str) -> Result<(), String> {
        self.session(id)?.interrupt().map_err(|e| e.to_string())
    }

    fn set_model(&self, id: &str, model: &str) -> Result<(), String> {
        self.session(id)?
            .set_model(model)
            .map_err(|e| e.to_string())
    }

    fn set_mode(&self, id: &str, mode: &str) -> Result<(), String> {
        self.session(id)?.set_mode(mode).map_err(|e| e.to_string())
    }

    fn set_effort(&self, id: &str, effort: &str) -> Result<(), String> {
        self.session(id)?
            .set_effort(effort)
            .map_err(|e| e.to_string())
    }

    fn bypasses(&self, id: &str, mode: &str) -> bool {
        // A thread H7 cannot find counts as bypassing: the scope is asked.
        self.session(id).map_or(true, |s| s.mode_bypasses(mode))
    }
}

/// The hub's windows, for Windows.
pub struct HubWindows(pub Weak<Inner>);

fn kind(kind: ClientKind) -> &'static str {
    match kind {
        ClientKind::Tui => "tui",
        ClientKind::Web | ClientKind::Desktop | ClientKind::Mobile => "remote",
        _ => "other",
    }
}

impl WindowPort for HubWindows {
    fn list(&self) -> Vec<WindowSnap> {
        let Some(hub) = hub(&self.0) else {
            return Vec::new();
        };
        let mut out: Vec<WindowSnap> = (hub.clients().into_iter())
            .filter(|c| c.window)
            .map(|c| WindowSnap {
                id: c.conn,
                client: ClientInfo {
                    kind: kind(c.kind).to_string(),
                    name: c.name,
                    version: c.version,
                    host: c.label,
                },
                // Clients do not send their size or focus yet.
                columns: 0,
                rows: 0,
                session: c.session,
                focused: true,
                last_input_ms: 0,
            })
            .collect();
        out.sort_by_key(|w| w.id);
        out
    }

    fn open_session(&self, window: u64, session: &str) -> Result<(), String> {
        let hub = hub_or(&self.0)?;
        let name = Action::OpenSession;
        action(&hub, window, name, Some(session.to_string()), None, None)
    }

    fn open_agent(
        &self,
        window: u64,
        session: &str,
        agent: &str,
        back: Option<&str>,
    ) -> Result<(), String> {
        let hub = hub_or(&self.0)?;
        action(
            &hub,
            window,
            Action::OpenAgent,
            Some(agent.to_string()),
            Some(session.to_string()),
            back.map(str::to_string),
        )
    }

    fn compose(&self, window: u64, text: &str) -> Result<(), String> {
        let hub = hub_or(&self.0)?;
        action(
            &hub,
            window,
            Action::Compose,
            Some(text.to_string()),
            None,
            None,
        )
    }

    fn new_chat(&self, window: u64, cwd: Option<&str>) -> Result<(), String> {
        let hub = hub_or(&self.0)?;
        // No folder: the one of the thread the window shows. A folder
        // given must be one an open thread is in: any other needs the
        // user to confirm it in the window, which no client offers yet.
        let cwd = match cwd {
            Some(cwd) => {
                let folders = hub.infos().into_iter().map(|info| PathBuf::from(info.cwd));
                open_folder(folders, Path::new(cwd)).ok_or_else(|| {
                    format!(
                        "{cwd} is not the folder of an open thread: a new chat elsewhere needs the user to confirm the folder, which no client offers yet"
                    )
                })?
            }
            None => {
                let shown = (hub.client(window))
                    .ok_or_else(|| format!("no window {window}"))?
                    .session
                    .and_then(|id| hub.session(&id))
                    .ok_or("the window shows no thread, so a folder is needed")?;
                shown.status().cwd
            }
        };
        let id = hub.new_thread(cwd).map_err(|e| e.to_string())?;
        action(&hub, window, Action::OpenSession, Some(id), None, None)
    }

    fn resume(&self, window: u64) -> Result<(), String> {
        let hub = hub_or(&self.0)?;
        action(&hub, window, Action::Resume, None, None, None)
    }
}

/// H7's chat records and the hub's fork, for Chat.
pub struct HubChats {
    pub me: Weak<Inner>,
    /// Chats this port changed: the hub's `chat_changed` for them is not
    /// passed on to Chat, which fired `Changed` itself.
    pub muted: Arc<Mutex<BTreeSet<String>>>,
}

impl HubChats {
    fn told(&self, hub: &Hub, chat_id: &str) {
        (self.muted.lock().unwrap_or_else(|e| e.into_inner())).insert(chat_id.to_string());
        hub.chat_changed(chat_id);
    }
}

fn ms(time: std::time::SystemTime) -> u64 {
    (time.duration_since(std::time::UNIX_EPOCH))
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl ChatPort for HubChats {
    fn get(&self, chat_id: &str) -> Option<ChatRecord> {
        let hub = hub(&self.me)?;
        let (summary, extras) = hub.core.chat(chat_id)?;
        Some(ChatRecord {
            id: summary.id,
            name: extras.name,
            named_by: extras.named_by,
            pinned: extras.pinned,
            cwd: (summary.cwd)
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default(),
            updated_at_ms: ms(summary.modified),
        })
    }

    fn rename(&self, chat_id: &str, name: &str, by: &str) -> Result<Option<String>, String> {
        let hub = hub_or(&self.me)?;
        let named = (hub.core)
            .rename_chat_by(chat_id, name, Some(by))
            .map_err(|e| e.to_string())?;
        self.told(&hub, chat_id);
        Ok(named)
    }

    fn pin(&self, chat_id: &str, pinned: bool) -> Result<(), String> {
        let hub = hub_or(&self.me)?;
        (hub.core)
            .pin_chat(chat_id, pinned)
            .map_err(|e| e.to_string())?;
        self.told(&hub, chat_id);
        Ok(())
    }

    fn fork(&self, session_id: &str, name: &str, at_entry: Option<&str>) -> Result<String, String> {
        let hub = hub_or(&self.me)?;
        let spec = ForkSpec {
            at_entry: at_entry.map(str::to_string),
            name: (!name.is_empty()).then(|| name.to_string()),
        };
        hub.fork(session_id, spec).map_err(|e| e.to_string())
    }
}

/// What a thread or folder target means, for Settings and Storage.
pub struct HubTargets(pub Weak<Inner>);

impl Targets for HubTargets {
    fn chat(&self, lua: &Lua, target: &Value) -> Option<String> {
        if let Value::String(id) = target {
            let id = id.to_str().ok()?.to_string();
            // An id a thread's chat had before: the id it has now.
            let Some(hub) = hub(&self.0) else {
                return Some(id);
            };
            return Some(current_chat(&hub.infos(), id));
        }
        let id = SessionsService::id_of(lua, target)?;
        let hub = hub(&self.0)?;
        (hub.infos().into_iter())
            .find(|i| i.session_id == id)
            .and_then(|i| i.chat_id)
    }

    fn chat_pending(&self, lua: &Lua, target: &Value) -> bool {
        let Some(id) = SessionsService::id_of(lua, target) else {
            return false;
        };
        let Some(hub) = hub(&self.0) else {
            return false;
        };
        (hub.infos().iter()).any(|i| i.session_id == id && i.chat_id.is_none())
    }

    fn folder(&self, lua: &Lua, target: &Value) -> Option<PathBuf> {
        let id = SessionsService::id_of(lua, target)?;
        let hub = hub(&self.0)?;
        (hub.infos().into_iter())
            .find(|i| i.session_id == id)
            .map(|i| PathBuf::from(i.cwd))
    }

    fn folder_key(&self, folder: &Path) -> String {
        crate::services::workspace::key(folder)
    }

    fn in_workspace(&self, folder: &Path) -> bool {
        let Some(hub) = hub(&self.0) else {
            return false;
        };
        let key = crate::services::workspace::key;
        let folder = key(folder);
        (hub.infos().iter()).any(|i| crate::services::git::inside(&folder, &key(Path::new(&i.cwd))))
    }
}

/// Chat `id` as the threads `infos` know it now: a thread whose chat had
/// that id before (an alias) gives the id it has now.
fn current_chat(infos: &[h7_protocol::SessionInfo], id: String) -> String {
    (infos.iter())
        .find(|i| i.aliases.contains(&id))
        .and_then(|i| i.chat_id.clone())
        .unwrap_or(id)
}

/// Problems a host shows (a store turned off): a notice in every window.
pub struct Notices(pub Weak<Inner>);

impl crate::services::log::Notices for Notices {
    fn notice(&self, text: String, level: Level) {
        if let Some(hub) = hub(&self.0) {
            to_all(&hub, UiPiece::Notice { text, level });
        }
    }
}

/// Theme's delivery: each changed piece to every window.
pub fn publish(me: Weak<Inner>) -> crate::services::theme::Publish {
    Arc::new(move |piece| {
        if let Some(hub) = hub(&me) {
            to_all(&hub, piece);
        }
    })
}

/// Threads by id, for Prompt.
pub struct Threads(pub Weak<Inner>);

impl crate::services::prompt::Threads for Threads {
    fn session(&self, session_id: &str) -> Option<h7_core::Session> {
        hub(&self.0)?.session(session_id)
    }
}

/// Claude Code's stored chats, in the folder the hub's core reads.
pub struct History(pub Weak<Inner>);

impl History {
    fn claude(&self) -> io::Result<ClaudeHistory> {
        let hub = hub(&self.0).ok_or_else(|| io::Error::other("the server is stopping"))?;
        Ok(ClaudeHistory {
            dir: hub.core.claude_dir().to_path_buf(),
        })
    }
}

impl HistoryPort for History {
    fn backend(&self) -> &str {
        "claude"
    }

    fn usage(&self, since_ms: Option<u64>) -> io::Result<Vec<UsageRow>> {
        self.claude()?.usage(since_ms)
    }

    fn chats(&self) -> io::Result<Vec<ChatSummary>> {
        self.claude()?.chats()
    }

    fn read(&self, chat_id: &str) -> io::Result<Option<Vec<Entry>>> {
        self.claude()?.read(chat_id)
    }
}

/// Every open thread's folder, and the variables it keeps from the shell
/// that opened it (R6), for Exec, Git and Workspace. An Exec run for a
/// thread (by its session id) gets them over the server's; a thread
/// opened with no shell (a window that sent none) keeps none.
pub fn threads(me: Weak<Inner>) -> crate::services::Threads {
    Arc::new(move || {
        let Some(hub) = hub(&me) else {
            return Vec::new();
        };
        (hub.infos().into_iter())
            .map(|info| {
                let kept = (hub.session(&info.session_id)).and_then(|s| s.env());
                crate::services::Thread {
                    session: info.session_id,
                    folder: PathBuf::from(info.cwd),
                    env: kept
                        .map(|e| e.vars.into_iter().collect())
                        .unwrap_or_default(),
                }
            })
            .collect()
    })
}

/// Whether the user trusted a folder (`trusted.json`).
pub fn trust(me: Weak<Inner>) -> crate::services::workspace::Trust {
    Arc::new(move |dir: &Path| hub(&me).is_some_and(|hub| hub.core.folder_trusted(dir)))
}

/// `UI:Toast`: `text` in window `window`, in the windows that show
/// thread `session`, or (neither) in every window. An info toast is the
/// client's toast; a warning or an error is a notice, which keeps its
/// level.
pub fn toast(hub: &Hub, window: Option<u64>, session: Option<&str>, text: String, level: Level) {
    let piece = || match level {
        Level::Info => UiPiece::Action {
            name: Action::Toast,
            arg: Some(text.clone()),
            session_id: None,
            back: None,
        },
        _ => UiPiece::Notice {
            text: text.clone(),
            level,
        },
    };
    if let Some(window) = window {
        return to_window(hub, window, piece());
    }
    let Some(session) = session else {
        return to_all(hub, piece());
    };
    let showing =
        (hub.clients().into_iter()).filter(|c| c.window && c.session.as_deref() == Some(session));
    for client in showing {
        to_window(hub, client.conn, piece());
    }
}

/// The open thread folder (of `folders`) that `cwd` names, compared as
/// folders are ([`crate::services::workspace::key`]): on Windows, case
/// and separators do not count.
fn open_folder(folders: impl IntoIterator<Item = PathBuf>, cwd: &Path) -> Option<PathBuf> {
    let want = crate::services::workspace::key(cwd);
    (folders.into_iter()).find(|f| crate::services::workspace::key(f) == want)
}

#[cfg(test)]
mod folder_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_new_chat_folder_is_matched_as_folders_are() {
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("Repo");
        std::fs::create_dir_all(&open).unwrap();
        let folders = || vec![open.clone()];
        assert_eq!(open_folder(folders(), &open), Some(open.clone()));
        let other = dir.path().join("elsewhere");
        assert_eq!(open_folder(folders(), &other), None);
        if cfg!(windows) {
            let text = open.to_string_lossy().to_uppercase().replace('\\', "/");
            assert_eq!(open_folder(folders(), Path::new(&text)), Some(open.clone()));
        }
    }
}

#[cfg(test)]
mod chat_tests {
    use super::*;

    #[test]
    fn a_chat_id_a_thread_had_before_gives_the_id_it_has_now() {
        let thread =
            |session: &str, chat: Option<&str>, aliases: &[&str]| h7_protocol::SessionInfo {
                session_id: session.into(),
                chat_id: chat.map(str::to_string),
                aliases: aliases.iter().map(|a| a.to_string()).collect(),
                ..Default::default()
            };
        let infos = vec![
            thread("s1", Some("c3"), &["c1", "c2"]),
            thread("s2", None, &[]),
        ];
        let now = |id: &str| current_chat(&infos, id.to_string());
        assert_eq!(now("c1"), "c3");
        assert_eq!(now("c2"), "c3");
        assert_eq!(now("c3"), "c3");
        // No thread had it: kept as given.
        assert_eq!(now("c9"), "c9");
    }
}

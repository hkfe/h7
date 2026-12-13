//! The sessions the server holds, the clients attached to each, and the
//! per-session event log that new clients get as a transcript.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use h7_core::{Core, Session};
use h7_lua::{Ui, UiPiece};
use h7_protocol::{Event, ServerMessage, SessionInfo, SessionResult};

use crate::conn::Conn;
use crate::events::{self, Status};
use crate::plugins::{Plugins, Shown};

pub struct Hub {
    pub core: Arc<Core>,
    pub plugins: Plugins,
    state: Mutex<State>,
    /// Held while opening a stored chat, so two clients get one session.
    opening: Mutex<()>,
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<String, Live>,
    next: u64,
}

struct Live {
    session: Session,
    /// The seq of the newest event.
    seq: u64,
    /// The transcript: the stored chat, then every live event except the
    /// deltas of blocks that have finished.
    log: Vec<Event>,
    clients: BTreeMap<u64, Conn>,
    /// The footer segments and panels scripts show for this session, by
    /// kind and key, so clients that attach later see them too.
    ui: BTreeMap<(&'static str, String), Ui>,
}

impl Hub {
    pub fn new(core: Core) -> Arc<Hub> {
        let core = Arc::new(core);
        Arc::new_cyclic(|hub| Hub {
            plugins: Plugins::start(hub.clone(), Arc::clone(&core)),
            core,
            state: Mutex::default(),
            opening: Mutex::default(),
        })
    }

    /// Takes in a session and starts passing its events on. Its id.
    pub fn add(self: &Arc<Self>, session: Session) -> String {
        let events = session.subscribe();
        let log: Vec<Event> = session
            .history()
            .iter()
            .filter_map(events::convert)
            .collect();
        let status = session.status();
        let status = Status {
            model: status.model,
            mode: status.mode,
            busy: status.busy,
        };
        let mut state = self.state();
        state.next += 1;
        let id = format!("s{}", state.next);
        let live = Live {
            session,
            seq: log.len() as u64,
            log,
            clients: BTreeMap::new(),
            ui: BTreeMap::new(),
        };
        state.sessions.insert(id.clone(), live);
        drop(state);
        let (hub, session_id) = (Arc::clone(self), id.clone());
        thread::spawn(move || hub.forward(&session_id, events, status));
        id
    }

    /// Opens the stored chat `chat_id`, or finds the session that has it.
    pub fn open_chat(self: &Arc<Self>, chat_id: &str) -> std::io::Result<String> {
        let _opening = self.opening.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(id) = self.find_chat(chat_id) {
            return Ok(id);
        }
        let session = self.core.open(h7_core::Open::Chat(chat_id.into()))?;
        Ok(self.add(session))
    }

    fn find_chat(&self, chat_id: &str) -> Option<String> {
        self.state()
            .sessions
            .iter()
            .find(|(_, live)| live.session.status().session_id.as_deref() == Some(chat_id))
            .map(|(id, _)| id.clone())
    }

    /// Attaches `conn` and replies to request `id` with the transcript;
    /// live events follow the reply. False if there is no such session.
    pub fn attach(&self, session_id: &str, conn: &Conn, id: u64) -> bool {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
        live.clients.insert(conn.id, conn.clone());
        let result = SessionResult {
            session: info(session_id, live),
            transcript: live.log.clone(),
        };
        conn.ok(id, result);
        for ui in live.ui.values() {
            conn.send(ui_message(session_id, ui));
        }
        true
    }

    /// False if there is no such session.
    pub fn detach(&self, session_id: &str, conn_id: u64) -> bool {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
        live.clients.remove(&conn_id);
        true
    }

    /// A client went away: it is attached nowhere any more.
    pub fn disconnect(&self, conn_id: u64) {
        for live in self.state().sessions.values_mut() {
            live.clients.remove(&conn_id);
        }
    }

    pub fn session(&self, session_id: &str) -> Option<Session> {
        let state = self.state();
        state.sessions.get(session_id).map(|l| l.session.clone())
    }

    pub fn infos(&self) -> Vec<SessionInfo> {
        let state = self.state();
        state
            .sessions
            .iter()
            .map(|(id, live)| info(id, live))
            .collect()
    }

    /// Numbers, logs and sends events to the session's clients.
    pub fn publish(&self, session_id: &str, events: Vec<Event>) {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        for event in events {
            live.seq += 1;
            if finishes_block(&event) {
                live.log.retain(|e| !is_delta(e));
            }
            live.log.push(event.clone());
            for conn in live.clients.values() {
                conn.send(ServerMessage::Event {
                    session_id: session_id.into(),
                    seq: live.seq,
                    event: event.clone(),
                });
            }
        }
    }

    /// The sessions running in folder `cwd`.
    pub fn sessions_in(&self, cwd: &Path) -> Vec<String> {
        let state = self.state();
        state
            .sessions
            .iter()
            .filter(|(_, live)| live.session.status().cwd == cwd)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Sends what a script showed. Footer segments and panels of a session
    /// go to all its clients and are kept for later ones; the rest goes to
    /// `conn`, the client that ran the command, or without one to all of
    /// the session's clients.
    pub fn deliver(&self, conn: Option<&Conn>, shown: Shown) {
        let mut state = self.state();
        let live = shown
            .session_id
            .as_deref()
            .and_then(|id| state.sessions.get_mut(id).map(|live| (id, live)));
        let Some((session_id, live)) = live else {
            for ui in shown.ui {
                if let Some(conn) = conn {
                    conn.send(ServerMessage::Ui {
                        ui_id: ui.ui_id,
                        session_id: None,
                        piece: ui.piece,
                    });
                }
            }
            return;
        };
        for ui in shown.ui {
            let lasting = remember(&mut live.ui, &ui);
            match conn {
                Some(conn) if !lasting => conn.send(ui_message(session_id, &ui)),
                _ => {
                    for client in live.clients.values() {
                        client.send(ui_message(session_id, &ui));
                    }
                }
            }
        }
    }

    /// Ends every session (their `claude` processes stop).
    pub fn shutdown(&self) {
        let sessions = std::mem::take(&mut self.state().sessions);
        drop(sessions);
    }

    /// Passes one session's core events on until the session is gone.
    fn forward(&self, session_id: &str, events: Receiver<h7_core::Event>, mut status: Status) {
        for event in events {
            let out: Vec<Event> = [
                events::convert(&event),
                events::after(&event),
                status.follow(&event),
            ]
            .into_iter()
            .flatten()
            .collect();
            self.publish(session_id, out.clone());
            if let Some(session) = self.session(session_id) {
                for event in out {
                    self.plugins.event(session_id, session.clone(), event);
                }
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn info(session_id: &str, live: &Live) -> SessionInfo {
    let status = live.session.status();
    SessionInfo {
        session_id: session_id.into(),
        chat_id: status.session_id,
        cwd: status.cwd.to_string_lossy().into_owned(),
        model: status.model,
        mode: status.mode,
        busy: status.busy,
        attached_clients: live.clients.len() as u32,
    }
}

fn ui_message(session_id: &str, ui: &Ui) -> ServerMessage {
    ServerMessage::Ui {
        ui_id: ui.ui_id.clone(),
        session_id: Some(session_id.into()),
        piece: ui.piece.clone(),
    }
}

/// Keeps a footer segment or panel (an empty one removes it). True for
/// those pieces, which last; false for one-off pieces.
fn remember(kept: &mut BTreeMap<(&'static str, String), Ui>, ui: &Ui) -> bool {
    let (slot, empty) = match &ui.piece {
        UiPiece::Status { key, text, .. } => (("status", key.clone()), text.is_empty()),
        UiPiece::Panel { key, lines, .. } => (("panel", key.clone()), lines.is_empty()),
        _ => return false,
    };
    if empty {
        kept.remove(&slot);
    } else {
        kept.insert(slot, ui.clone());
    }
    true
}

fn is_delta(event: &Event) -> bool {
    matches!(event, Event::TextDelta { .. } | Event::ThinkingDelta { .. })
}

/// Events after which the streamed deltas before them are no longer needed.
fn finishes_block(event: &Event) -> bool {
    matches!(
        event,
        Event::Text { .. } | Event::ToolCall { .. } | Event::TurnEnded { .. } | Event::Ended { .. }
    )
}

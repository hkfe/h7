//! The sessions the server holds, the clients attached to each, and the
//! per-session event log that new clients get as a transcript.

use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use h7_core::{Core, Session};
use h7_protocol::{Event, ServerMessage, SessionInfo, SessionResult};

use crate::conn::Conn;
use crate::events::{self, Status};

pub struct Hub {
    pub core: Core,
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
}

impl Hub {
    pub fn new(core: Core) -> Arc<Hub> {
        Arc::new(Hub {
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
            self.publish(session_id, out);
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

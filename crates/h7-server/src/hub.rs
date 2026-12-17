//! The sessions the server holds, the clients attached to each, and the
//! per-session event log that new clients get as a transcript. Sessions
//! nobody uses are dropped after [`IDLE_TIMEOUT`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::{Change, Core, Session, Update};
use h7_lua::{Ui, UiPiece};
use h7_protocol::{Background, Chat, Event, ServerMessage, SessionInfo, SessionResult, Slot};

use crate::conn::Conn;
use crate::events::{self, Blocks, Status};
use crate::log;
use crate::plugins::{Plugins, Shown};

/// How long a session stays with no client attached, no turn running and
/// no approval or question open. Then it is dropped: its `claude` stops,
/// and the chat, kept in Claude's files, reopens with `--resume`.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Overrides [`IDLE_TIMEOUT`], in milliseconds; for tests.
pub const IDLE_TIMEOUT_ENV: &str = "H7_IDLE_TIMEOUT_MS";

pub struct Hub {
    pub core: Arc<Core>,
    pub plugins: Plugins,
    /// The Discord activity plugins with the `presence` permission show.
    pub presence: Arc<h7_discord::Presence>,
    state: Mutex<State>,
    /// Held while opening a stored chat, so two clients get one session.
    opening: Mutex<()>,
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<String, Live>,
    next: u64,
    /// Every connected client, attached or not, for news about chats.
    conns: BTreeMap<u64, Conn>,
}

struct Live {
    session: Session,
    /// The seq of the newest event.
    seq: u64,
    /// The transcript: the stored chat, then every live event except the
    /// deltas of blocks that have finished.
    log: Vec<Event>,
    clients: BTreeMap<u64, Conn>,
    /// When a client last came or went, or the session last had an event.
    active: Instant,
    /// The footer segments and panels scripts show for this session, by
    /// kind and key, so clients that attach later see them too.
    ui: BTreeMap<(&'static str, String), Ui>,
    /// The session's record as last sent; its `rev` goes up with each change.
    sent: SessionInfo,
    /// The chat's name, pin and Claude's title, read for this chat id.
    naming: Naming,
    /// Ids the chat had before, if Claude gave it a new one on resume.
    aliases: Vec<String>,
    /// A plugin started it in the background, and what it does now.
    background: Option<Background>,
    /// What the turn does now, from its latest tool call.
    action: Option<String>,
}

/// What the record's title comes from, besides the transcript.
#[derive(Default)]
struct Naming {
    chat_id: Option<String>,
    name: Option<String>,
    pinned: bool,
    claude_title: Option<String>,
}

impl Hub {
    pub fn new(core: Core) -> Arc<Hub> {
        let core = Arc::new(core);
        Arc::new_cyclic(|hub| {
            let sweeper = hub.clone();
            thread::spawn(move || sweep(sweeper, idle_timeout()));
            let presence = crate::presence::start(&core);
            Hub {
                plugins: Plugins::start(hub.clone(), Arc::clone(&core), Arc::clone(&presence)),
                presence,
                core,
                state: Mutex::default(),
                opening: Mutex::default(),
            }
        })
    }

    /// Takes in a session and starts passing its events on. Its id.
    pub fn add(self: &Arc<Self>, session: Session) -> String {
        self.add_with(session, None)
    }

    /// Takes in a session a plugin started in the background: the agents
    /// dashboard lists it. Its id.
    pub fn add_background(self: &Arc<Self>, session: Session, background: Background) -> String {
        self.add_with(session, Some(background))
    }

    fn add_with(self: &Arc<Self>, session: Session, background: Option<Background>) -> String {
        let events = session.listen();
        let mut log: Vec<Event> = session
            .history()
            .iter()
            .filter_map(events::convert)
            .collect();
        // The subagents and todos a stored chat had, as live ones are kept.
        log.extend(session.agents().iter().map(|agent| Event::Agent {
            agent: events::agent(agent),
        }));
        let todos = session.todos();
        if !todos.is_empty() {
            log.push(Event::Todos {
                todos: events::todos(&todos),
            });
        }
        let reopened = !log.is_empty();
        let status = session.status();
        let naming = self.naming(status.session_id.clone());
        let status = Status {
            model: status.model,
            mode: status.mode,
            effort: status.effort,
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
            active: Instant::now(),
            ui: BTreeMap::new(),
            sent: SessionInfo::default(),
            naming,
            aliases: Vec::new(),
            background,
            action: None,
        };
        state.sessions.insert(id.clone(), live);
        drop(state);
        self.refresh(&id);
        if let Some(session) = self.session(&id) {
            self.plugins.opened(&id, session);
        }
        if reopened {
            // Scripts draw what a reopened chat has (its context, todos and
            // agents) without waiting for its next turn.
            let session = self.session(&id);
            if let Some(session) = session {
                let status = session.status();
                let event = Event::Status {
                    model: status.model,
                    mode: status.mode,
                    effort: status.effort,
                    busy: status.busy,
                };
                self.plugins.event(&id, session, event);
            }
        }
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
            .find(|(_, live)| {
                live.session.status().session_id.as_deref() == Some(chat_id)
                    || live.aliases.iter().any(|a| a == chat_id)
            })
            .map(|(id, _)| id.clone())
    }

    /// Attaches `conn` and replies to request `id` with the session's
    /// record and transcript; live events follow the reply. False if there
    /// is no such session.
    pub fn attach(&self, session_id: &str, conn: &Conn, id: u64) -> bool {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
        live.clients.insert(conn.id, conn.clone());
        live.active = Instant::now();
        let result = SessionResult {
            session: update(&self.core, session_id, live, Some(conn.id)),
            transcript: live.log.clone(),
        };
        conn.ok(id, result);
        for ui in live.ui.values() {
            conn.send(ui_message(session_id, ui));
        }
        let session = live.session.clone();
        drop(state);
        self.plugins.told(session_id, session, "attached");
        true
    }

    /// False if there is no such session.
    pub fn detach(&self, session_id: &str, conn_id: u64) -> bool {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
        let was = live.clients.remove(&conn_id).is_some();
        live.active = Instant::now();
        update(&self.core, session_id, live, None);
        let session = live.session.clone();
        drop(state);
        if was {
            self.plugins.told(session_id, session, "detached");
        }
        true
    }

    /// A client connected: it hears about chats from now on.
    pub fn connect(&self, conn: &Conn) {
        self.state().conns.insert(conn.id, conn.clone());
    }

    /// A client went away: it is attached nowhere any more.
    pub fn disconnect(&self, conn_id: u64) {
        let mut state = self.state();
        state.conns.remove(&conn_id);
        let mut left = Vec::new();
        for (id, live) in state.sessions.iter_mut() {
            if live.clients.remove(&conn_id).is_some() {
                live.active = Instant::now();
                update(&self.core, id, live, None);
                left.push((id.clone(), live.session.clone()));
            }
        }
        drop(state);
        for (id, session) in left {
            self.plugins.told(&id, session, "detached");
        }
    }

    /// Sends the session's record to its clients if it changed.
    pub fn refresh(&self, session_id: &str) {
        let mut state = self.state();
        if let Some(live) = state.sessions.get_mut(session_id) {
            update(&self.core, session_id, live, None);
        }
    }

    /// A chat was renamed, pinned or unpinned: the sessions that hold it
    /// send their new record, and every client hears `chats_changed`.
    pub fn chat_changed(&self, chat_id: &str) {
        let extra = self.core.chat_extras().remove(chat_id).unwrap_or_default();
        let mut chat = (self.core.chat(chat_id)).map(|(c, e)| crate::requests::chat(c, e));
        let mut state = self.state();
        for (id, live) in state.sessions.iter_mut() {
            if live.naming.chat_id.as_deref() == Some(chat_id) {
                live.naming.name = extra.name.clone();
                live.naming.pinned = extra.pinned;
                let info = update(&self.core, id, live, None);
                // A chat Claude has not written yet is listed as the session has it.
                chat.get_or_insert_with(|| Chat {
                    id: chat_id.into(),
                    title: info.title,
                    cwd: info.cwd,
                    updated_at: now_ms(),
                    pinned: info.pinned,
                    name: info.name,
                });
            }
        }
        let Some(chat) = chat else {
            return;
        };
        for conn in state.conns.values() {
            conn.send(ServerMessage::ChatsChanged { chat: chat.clone() });
        }
    }

    /// The name, pin and Claude's title of chat `chat_id`.
    fn naming(&self, chat_id: Option<String>) -> Naming {
        naming(&self.core, chat_id)
    }

    pub fn session(&self, session_id: &str) -> Option<Session> {
        let state = self.state();
        state.sessions.get(session_id).map(|l| l.session.clone())
    }

    /// The id of a live session, from its handle.
    pub fn id_of(&self, session: &Session) -> Option<String> {
        let state = self.state();
        (state.sessions.iter())
            .find(|(_, live)| live.session.same(session))
            .map(|(id, _)| id.clone())
    }

    pub fn infos(&self) -> Vec<SessionInfo> {
        let mut state = self.state();
        state
            .sessions
            .iter_mut()
            .map(|(id, live)| update(&self.core, id, live, None))
            .collect()
    }

    /// Numbers, logs and sends events to the session's clients. A
    /// subagent's own events are sent but not logged (`session.agent`
    /// returns them); an `agent` or `todos` event replaces the one before it.
    pub fn publish(&self, session_id: &str, events: Vec<Event>) {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        live.active = Instant::now();
        for event in &events {
            match event {
                Event::ToolCall { name, input, .. } => {
                    let cwd = live.session.status().cwd;
                    live.action = Some(h7_core::agents::action(name, input, &cwd));
                }
                Event::User { .. } | Event::TurnEnded { .. } | Event::Ended { .. } => {
                    live.action = None
                }
                _ => {}
            }
        }
        if let Some(background) = &mut live.background {
            let cwd = live.session.status().cwd;
            for event in &events {
                match event {
                    Event::ToolCall { name, input, .. } => {
                        background.action = Some(h7_core::agents::action(name, input, &cwd));
                        background.tools += 1;
                    }
                    Event::User { .. } => background.ended = false,
                    Event::Ended { .. } => background.ended = true,
                    _ => {}
                }
            }
        }
        for event in events {
            live.seq += 1;
            if finishes_block(&event) {
                live.log.retain(|e| !is_delta(e));
            }
            match &event {
                Event::AgentEvent { .. } => {}
                // An answered or withdrawn ask leaves the transcript, so a
                // window that attaches later never shows it as open.
                Event::ApprovalResolved { request_id }
                | Event::ApprovalCancelled { request_id } => {
                    live.log.retain(|e| !asks(e, request_id));
                }
                Event::Agent { agent } => {
                    live.log
                        .retain(|e| !matches!(e, Event::Agent { agent: a } if a.id == agent.id));
                    live.log.push(event.clone());
                }
                Event::Todos { .. } => {
                    live.log.retain(|e| !matches!(e, Event::Todos { .. }));
                    live.log.push(event.clone());
                }
                _ => live.log.push(event.clone()),
            }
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
        let conns: Vec<Conn> = state.conns.values().cloned().collect();
        let live = shown
            .session_id
            .as_deref()
            .and_then(|id| state.sessions.get_mut(id).map(|live| (id, live)));
        let Some((session_id, live)) = live else {
            // About no session: to the client that asked, or, for what
            // comes later (a model call's answer), to every client.
            let all: Vec<Conn> = match conn {
                Some(conn) => vec![conn.clone()],
                None => conns,
            };
            for ui in shown.ui {
                for conn in &all {
                    conn.send(ServerMessage::Ui {
                        ui_id: ui.ui_id.clone(),
                        session_id: None,
                        piece: ui.piece.clone(),
                    });
                }
            }
            return;
        };
        for ui in shown.ui {
            let lasting = remember(&mut live.ui, &ui);
            match conn {
                Some(conn) if !lasting => conn.send(ui_message(session_id, &ui)),
                // A question from a session no window shows (a background
                // one, or one left open): every window gets it, as about no
                // session, or nobody could answer.
                None if live.clients.is_empty() && matches!(ui.piece, UiPiece::Pick { .. }) => {
                    for client in &conns {
                        client.send(ServerMessage::Ui {
                            ui_id: ui.ui_id.clone(),
                            session_id: None,
                            piece: ui.piece.clone(),
                        });
                    }
                }
                _ => {
                    for client in live.clients.values() {
                        client.send(ui_message(session_id, &ui));
                    }
                }
            }
        }
    }

    /// Takes away the status segments, panels and labels of scripts that
    /// are no longer loaded: every window drops them, and later ones never
    /// get them.
    pub fn forget_scripts(&self, session_id: &str, loaded: &std::collections::BTreeSet<String>) {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        let gone: Vec<_> = (live.ui.iter())
            .filter(|(_, ui)| !ui.script.is_empty() && !loaded.contains(&ui.script))
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in gone {
            let Some(ui) = live.ui.remove(&slot) else {
                continue;
            };
            let Some(piece) = emptied(ui.piece) else {
                continue;
            };
            let message = ui_message(
                session_id,
                &Ui {
                    ui_id: h7_lua::next_ui_id(),
                    piece,
                    script: ui.script,
                },
            );
            for client in live.clients.values() {
                client.send(message.clone());
            }
        }
    }

    /// Ends every session (their `claude` processes stop).
    pub fn shutdown(&self) {
        let sessions = std::mem::take(&mut self.state().sessions);
        drop(sessions);
        // What shows on Discord goes with H7.
        self.presence.stop(Duration::from_secs(2));
    }

    /// Drops the sessions idle for `timeout`; their `claude` processes stop
    /// outside the lock.
    fn drop_idle(&self, timeout: Duration) {
        let mut state = self.state();
        let idle: Vec<String> = state
            .sessions
            .iter()
            .filter(|(_, live)| {
                live.clients.is_empty()
                    && live.active.elapsed() >= timeout
                    && !live.session.status().busy
                    && !live.session.has_pending()
            })
            .map(|(id, _)| id.clone())
            .collect();
        let dropped: Vec<(String, Live)> = idle
            .into_iter()
            .filter_map(|id| state.sessions.remove(&id).map(|live| (id, live)))
            .collect();
        drop(state);
        for (id, live) in dropped {
            log::write(format!("session {id}: idle, dropped"));
            // Scripts hear of it once it is gone (`h7.sessions()` no
            // longer lists it).
            let session = live.session.clone();
            drop(live);
            self.plugins.told(&id, session, "dropped");
        }
    }

    /// Passes one session's core events on until the session is gone.
    fn forward(&self, session_id: &str, updates: Receiver<Update>, mut status: Status) {
        let mut blocks = Blocks::default();
        for update in updates {
            let session = self.session(session_id);
            let mut out: Vec<Event> = match update {
                Update::Event(event) => [
                    events::convert(&event),
                    blocks.follow(&event),
                    events::after(&event),
                    status.follow(&event),
                ]
                .into_iter()
                .flatten()
                .collect(),
                Update::Agent(Change::Agent(agent)) => vec![Event::Agent {
                    agent: events::agent(&agent),
                }],
                Update::Agent(Change::Todos(todos)) => vec![Event::Todos {
                    todos: events::todos(&todos),
                }],
                Update::Agent(Change::Event {
                    agent_id,
                    index,
                    event,
                }) => {
                    let nested = events::nested(&agent_id, index, &event);
                    self.publish(session_id, nested.into_iter().collect());
                    continue;
                }
            };
            if let Some(session) = &session {
                for event in &mut out {
                    if let Event::ApprovalNeeded {
                        request_id,
                        agent_id,
                        ..
                    }
                    | Event::Question {
                        request_id,
                        agent_id,
                        ..
                    } = event
                    {
                        *agent_id = session.agent_for_request(request_id);
                    }
                }
            }
            self.publish(session_id, out.clone());
            self.refresh(session_id);
            if let Some(session) = session {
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

/// [`IDLE_TIMEOUT`], or the test override.
fn idle_timeout() -> Duration {
    std::env::var(IDLE_TIMEOUT_ENV)
        .ok()
        .and_then(|ms| ms.trim().parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(IDLE_TIMEOUT)
}

/// Drops idle sessions now and then, until the hub is gone.
fn sweep(hub: Weak<Hub>, timeout: Duration) {
    let every = (timeout / 4).clamp(Duration::from_millis(10), Duration::from_secs(60));
    loop {
        thread::sleep(every);
        match hub.upgrade() {
            Some(hub) => hub.drop_idle(timeout),
            None => return,
        }
    }
}

/// The session's record now, its `rev` raised and sent to its clients
/// (all but `except`) as `session_updated` if anything changed.
fn update(core: &Core, session_id: &str, live: &mut Live, except: Option<u64>) -> SessionInfo {
    let status = live.session.status();
    if status.session_id != live.naming.chat_id {
        if let (Some(old), Some(new)) = (&live.naming.chat_id, &status.session_id) {
            // Claude resumed the chat under a new id: the old one still
            // finds this session, and the name and pin follow.
            if let Err(e) = core.move_chat(old, new) {
                log::write(format!("session {session_id}: {old} -> {new}: {e}"));
            }
            live.aliases.push(old.clone());
        }
        // A new chat's id, once Claude starts: its name and title.
        live.naming = naming(core, status.session_id.clone());
    }
    let first = || {
        live.log.iter().find_map(|e| match e {
            Event::User { text } => Some(h7_core::one_line(text)),
            _ => None,
        })
    };
    let waiting = live.session.waiting();
    let changed =
        live.sent.rev == 0 || live.sent.busy != status.busy || live.sent.waiting != waiting;
    let since_ms = if changed {
        Some(now_ms())
    } else {
        live.sent.since_ms
    };
    let now = SessionInfo {
        session_id: session_id.into(),
        rev: live.sent.rev,
        chat_id: status.session_id,
        aliases: live.aliases.clone(),
        title: (live.naming.name.clone())
            .or_else(|| live.naming.claude_title.clone())
            .or_else(first)
            .unwrap_or_default(),
        name: live.naming.name.clone(),
        pinned: live.naming.pinned,
        cwd: status.cwd.to_string_lossy().into_owned(),
        model: status.model,
        mode: status.mode,
        effort: status.effort,
        busy: status.busy,
        waiting,
        since_ms,
        action: live.action.clone(),
        attached_clients: live.clients.len() as u32,
        background: live.background.clone(),
    };
    if now == live.sent {
        return now;
    }
    live.sent = SessionInfo {
        rev: live.sent.rev + 1,
        ..now
    };
    // It takes no seq of its own: the transcript's events stay numbered
    // one after another, and `rev` orders records.
    for (id, conn) in &live.clients {
        if Some(*id) != except {
            conn.send(ServerMessage::Event {
                session_id: session_id.into(),
                seq: live.seq,
                event: Event::SessionUpdated {
                    session: live.sent.clone(),
                },
            });
        }
    }
    live.sent.clone()
}

/// Unix time in milliseconds.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The name, pin and Claude's title of chat `chat_id`, if it has one.
fn naming(core: &Core, chat_id: Option<String>) -> Naming {
    let Some(id) = chat_id else {
        return Naming::default();
    };
    let extra = core.chat_extras().remove(&id).unwrap_or_default();
    Naming {
        claude_title: core.claude_title(&id),
        name: extra.name,
        pinned: extra.pinned,
        chat_id: Some(id),
    }
}

fn ui_message(session_id: &str, ui: &Ui) -> ServerMessage {
    ServerMessage::Ui {
        ui_id: ui.ui_id.clone(),
        session_id: Some(session_id.into()),
        piece: ui.piece.clone(),
    }
}

/// Keeps a status segment, panel or label (an empty one removes it). True
/// for those pieces, which last; false for one-off pieces.
fn remember(kept: &mut BTreeMap<(&'static str, String), Ui>, ui: &Ui) -> bool {
    let (slot, empty) = match &ui.piece {
        UiPiece::Status {
            key,
            text,
            spans,
            slot,
            ..
        } => (
            match slot {
                Some(Slot::Top) => ("top", key.clone()),
                _ => ("status", key.clone()),
            },
            text.is_empty() && spans.as_ref().is_none_or(|s| s.is_empty()),
        ),
        UiPiece::Panel { key, lines, .. } => (("panel", key.clone()), lines.is_empty()),
        UiPiece::Label { target, text, .. } => (("label", target.clone()), text.is_empty()),
        _ => return false,
    };
    if empty {
        kept.remove(&slot);
    } else {
        kept.insert(slot, ui.clone());
    }
    true
}

/// A status segment, panel or label with nothing in it: it removes the one
/// with its key.
fn emptied(piece: UiPiece) -> Option<UiPiece> {
    Some(match piece {
        UiPiece::Status { key, slot, .. } => UiPiece::Status {
            key,
            text: String::new(),
            style: None,
            spans: None,
            slot,
        },
        UiPiece::Panel { key, title, .. } => UiPiece::Panel {
            key,
            title,
            lines: Vec::new(),
        },
        UiPiece::Label { target, .. } => UiPiece::Label {
            target,
            text: String::new(),
            style: None,
        },
        _ => return None,
    })
}

/// An approval or question with this request id.
fn asks(event: &Event, id: &str) -> bool {
    matches!(event, Event::ApprovalNeeded { request_id, .. } | Event::Question { request_id, .. } if request_id == id)
}

fn is_delta(event: &Event) -> bool {
    matches!(event, Event::TextDelta { .. } | Event::ThinkingDelta { .. })
}

/// Events after which the streamed deltas before them are no longer needed.
fn finishes_block(event: &Event) -> bool {
    matches!(
        event,
        Event::Text { .. }
            | Event::Thinking { .. }
            | Event::ToolCall { .. }
            | Event::TurnEnded { .. }
            | Event::Ended { .. }
    )
}

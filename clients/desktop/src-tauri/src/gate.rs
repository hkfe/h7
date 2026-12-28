//! What the page may ask of h7-server, checked by contents and not only by
//! type: a page gone wrong must not reach a thread it was not given, choose
//! what `claude` runs, or say yes for the user.
//!
//! A [`Gate`] belongs to one link. It hears every message of the server, so
//! it knows what the server named (threads, chats, folders, open asks), and
//! it checks every request against that. What passes is written anew from
//! the fields this app knows: `env` and anything unknown are gone.
//!
//! [`Gate::rule`] is the one table: every request type, whether it is on,
//! and its rule. The rules are in the files below: threads and folders,
//! approvals and other asks, model, mode and commands, plugins' views.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use h7_protocol::{ClientMessage, ErrorCode, QueueOp};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use crate::dialogs::Question;

mod asks;
mod floats;
mod plugins;
mod settings;
pub(crate) mod text;
mod threads;

pub(crate) use threads::UNKNOWN_FOLDER;

/// The longest line the page may send: no request but a message (sent, or
/// edited in the queue) is near it.
const MAX_REQUEST: usize = 256 * 1024;

/// The longest `session.send` or `session.queue`: the TUI's 12 MB of text
/// and images, and room for the fields around them. The server takes lines
/// of 16 MiB.
pub(crate) const MAX_SEND: usize = 12 * 1024 * 1024 + 64 * 1024;

/// The most of a parser's error the page is told: it can quote the line.
const MAX_WHY: usize = 200;

/// The most requests without an answer: more, and the server is stuck.
const MAX_WAITING: usize = 1024;

/// From when a request type may be sent. Each means the ones before it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    /// The page sends it now.
    Page,
    /// Only a `--smoke` run does.
    Smoke,
    /// Its rule is ready, but nothing sends it yet: the change whose page
    /// code does turns it on. Only tests check with this one.
    Later,
}

impl Reach {
    /// The app's own, in a `--smoke` run or not. Never `Later`.
    pub fn of(smoke: bool) -> Reach {
        if smoke { Reach::Smoke } else { Reach::Page }
    }
}

/// What [`Gate::judge`] says of a line.
#[derive(Debug)]
pub enum Verdict {
    Pass(Request),
    /// Goes on if the user says yes in a system dialog.
    Confirm {
        request: Request,
        question: Question,
    },
    Refuse {
        /// The request's, if it could be read.
        id: Option<u64>,
        code: ErrorCode,
        why: String,
    },
}

/// A request that passed: what is written, never the page's own line.
#[derive(Debug)]
pub struct Request {
    pub id: u64,
    pub value: Value,
    /// The page's line in bytes, near enough what `value` holds.
    pub size: usize,
    asked: Asked,
}

/// What a request asked for, as far as its answer teaches the gate.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Open,
    /// Leaves this thread.
    Detach(String),
    Agent,
    /// The list of commands.
    Commands,
    /// What the server says of a folder: also whether to trust it.
    Load,
    /// Chooses `id` in the list of agents, float `view` as opened then.
    Choose {
        view: String,
        opened: u64,
        id: String,
    },
    /// Closes float, split or screen `view`, as opened then.
    Close {
        view: String,
        opened: u64,
    },
    /// Opens the list of agents for `session`. A list opened up to `opened`
    /// is an older one.
    Backend {
        session: String,
        opened: u64,
    },
    Other,
}

/// Why a rule says no.
#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    code: ErrorCode,
    why: String,
}

impl Refusal {
    fn forbidden(why: impl Into<String>) -> Refusal {
        Refusal {
            code: ErrorCode::Forbidden,
            why: why.into(),
        }
    }
}

/// A rule's answer: pass, or pass once the user says yes to the question.
type Ruling = Result<Option<Question>, Refusal>;

/// What the user said yes to in the system's dialogs that lasts as long as
/// the app. Every link has the same: it outlives a reconnect.
#[derive(Debug, Default)]
pub struct Picked {
    /// The folders picked, as the page was given them.
    folders: Mutex<HashSet<String>>,
    /// The threads that are, or may be, in bypass mode and that the page
    /// may write to, by id.
    bypass: Mutex<HashSet<String>>,
    /// The page may write to threads of a server too old to say whether
    /// they may be in bypass mode.
    untold: AtomicBool,
    /// The plugins of the user's own that the page may use, by name.
    plugins: Mutex<HashSet<String>>,
}

impl Picked {
    fn folders(&self) -> MutexGuard<'_, HashSet<String>> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bypass(&self) -> MutexGuard<'_, HashSet<String>> {
        self.bypass.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn plugins(&self) -> MutexGuard<'_, HashSet<String>> {
        self.plugins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add(&self, folder: String) {
        self.folders().insert(folder);
    }

    pub fn has(&self, folder: &str) -> bool {
        self.folders().contains(folder)
    }
}

/// A line of the page, read but not judged. Apart from the gate, so the
/// server's messages need not wait while a large one is read.
pub struct Line {
    size: usize,
    read: Result<(u64, ClientMessage), (Option<u64>, Refusal)>,
}

impl Line {
    pub fn read(line: &str) -> Line {
        Line {
            size: line.len(),
            read: read(line),
        }
    }
}

pub struct Gate {
    threads: threads::Threads,
    asks: asks::Asks,
    floats: floats::Floats,
    commands: plugins::Commands,
    picked: std::sync::Arc<Picked>,
    /// The connection's number in the server, which is the window's.
    window: Option<u64>,
    /// The requests without an answer yet, by id.
    waiting: HashMap<u64, Asked>,
}

impl Gate {
    pub fn new(picked: std::sync::Arc<Picked>) -> Gate {
        Gate {
            threads: threads::Threads::new(picked.clone()),
            asks: asks::Asks::default(),
            floats: floats::Floats::default(),
            commands: plugins::Commands::default(),
            picked,
            window: None,
            waiting: HashMap::new(),
        }
    }

    /// Hello is said: the server knows this window as `conn`.
    pub fn is_window(&mut self, conn: Option<u64>) {
        self.window = conn;
    }

    /// Learns from a message of the server. Called before the page gets it,
    /// so what the page sends in answer is checked against it.
    pub fn heard(&mut self, message: &Value, now: Instant) {
        let answers = self.answered(message);
        self.threads.heard(message, answers.as_ref());
        self.asks.heard(message, answers.as_ref(), now);
        self.floats.heard(message, answers.as_ref());
        self.commands.heard(message, answers.as_ref());
    }

    /// Whether a new thread may use `folder` on this link.
    pub fn knows_folder(&self, folder: &str) -> bool {
        self.threads.knows_folder(folder)
    }

    /// The request `message` answers. One whose answer comes in parts waits
    /// until the last.
    fn answered(&mut self, message: &Value) -> Option<Asked> {
        let id = message["id"].as_u64()?;
        let more = match message["type"].as_str()? {
            "ok" => message["result"]["more"] == true,
            "transcript" => message["last"] != true,
            "error" => false,
            _ => return None,
        };
        if more {
            self.waiting.get(&id).cloned()
        } else {
            self.waiting.remove(&id)
        }
    }

    /// Request `request` is on its way (or waits for the user's yes).
    pub fn sent(&mut self, request: &Request) {
        self.waiting.insert(request.id, request.asked.clone());
    }

    /// Request `id` was not written after all.
    pub fn forget(&mut self, id: u64) {
        self.waiting.remove(&id);
    }

    #[cfg(test)]
    fn check(&self, line: &str, reach: Reach, now: Instant) -> Verdict {
        self.judge(Line::read(line), reach, now)
    }

    /// Whether the page may send `line`, with the types on up to `reach`.
    pub fn judge(&self, line: Line, reach: Reach, now: Instant) -> Verdict {
        let Line { size, read } = line;
        let (id, message) = match read {
            Ok(read) => read,
            Err((id, Refusal { code, why })) => return Verdict::Refuse { id, code, why },
        };
        let ruling = self
            .room_for(id)
            .and_then(|()| self.rule(&message, reach, now));
        let question = match ruling {
            Ok(question) => question,
            Err(Refusal { code, why }) => {
                let id = Some(id);
                return Verdict::Refuse { id, code, why };
            }
        };
        let asked = match &message {
            ClientMessage::SessionOpen { .. } => Asked::Open,
            ClientMessage::SessionDetach { session_id, .. } => Asked::Detach(session_id.clone()),
            ClientMessage::SessionAgent { .. } => Asked::Agent,
            ClientMessage::CommandsList { .. } => Asked::Commands,
            ClientMessage::UiLoad { .. } => Asked::Load,
            ClientMessage::ViewEvent {
                view,
                node,
                event,
                value,
                ..
            } => {
                let event = floats::Event {
                    node,
                    kind: *event,
                    value: value.as_ref(),
                };
                self.floats.asked(view, &event)
            }
            ClientMessage::CommandRun {
                session_id: Some(session),
                name,
                ..
            } if name == settings::BACKEND => Asked::Backend {
                session: session.clone(),
                opened: self.floats.opened(),
            },
            _ => Asked::Other,
        };
        let value = match serde_json::to_value(&message) {
            Ok(value) => value,
            Err(e) => {
                return Verdict::Refuse {
                    id: Some(id),
                    code: ErrorCode::BadRequest,
                    why: format!("not a message: {e}"),
                };
            }
        };
        let request = Request {
            id,
            value,
            size,
            asked,
        };
        match question {
            None => Verdict::Pass(request),
            Some(question) => Verdict::Confirm { request, question },
        }
    }

    /// Whether `request` may still go now that the user said yes to
    /// `question`: what it was about may be gone, or be another by now. Its
    /// words may differ: a thread gets its title while the dialog is up.
    pub fn confirmed(
        &self,
        request: &Request,
        question: &Question,
        reach: Reach,
        now: Instant,
    ) -> Result<(), (ErrorCode, String)> {
        let message = serde_json::from_value(request.value.clone())
            .map_err(|e| (ErrorCode::BadRequest, not_a_message(&e)))?;
        match self.rule(&message, reach, now) {
            Ok(None) => Ok(()),
            Ok(Some(asked)) if asked.about == question.about => {
                if let ClientMessage::SessionSend { session_id, .. }
                | ClientMessage::SessionQueue { session_id, .. }
                | ClientMessage::SessionAnswer { session_id, .. }
                | ClientMessage::SessionApprove { session_id, .. } = &message
                {
                    self.threads.may_write(session_id, question);
                }
                if let Some(plugin) = self.own_plugin(&message) {
                    self.picked.plugins().insert(plugin.to_owned());
                }
                Ok(())
            }
            Ok(Some(_)) => Err((
                ErrorCode::Forbidden,
                "what the user said yes to has changed".into(),
            )),
            Err(Refusal { code, why }) => Err((code, why)),
        }
    }

    /// The plugin of the user's own that `request` uses.
    fn own_plugin(&self, request: &ClientMessage) -> Option<&str> {
        match request {
            ClientMessage::CommandRun { name, .. } => self.commands.own(name),
            ClientMessage::ViewEvent { view, .. } => self.floats.own(view),
            _ => None,
        }
    }

    /// Passes a use of `plugin`, one of the user's own, once they said yes
    /// to it; `wants` is what the page uses it for.
    fn uses(&self, plugin: &str, wants: &str) -> Ruling {
        if self.picked.plugins().contains(plugin) {
            return Ok(None);
        }
        plugins::question(plugin, wants)
    }

    /// Whether a `/backend` has no answer yet.
    fn backend_waits(&self) -> bool {
        (self.waiting.values()).any(|asked| matches!(asked, Asked::Backend { .. }))
    }

    /// Whether what is chosen in the list of agents `view` may be another
    /// once the server has answered.
    fn choice_waits(&self, view: &str) -> bool {
        let chooses = |asked: &Asked| matches!(asked, Asked::Choose { view: v, .. } if v == view);
        self.backend_waits() || self.waiting.values().any(chooses)
    }

    /// An id used twice would leave open which request an answer is for.
    fn room_for(&self, id: u64) -> Result<(), Refusal> {
        if self.waiting.contains_key(&id) {
            return Err(Refusal {
                code: ErrorCode::BadRequest,
                why: format!("request {id} waits for its answer already"),
            });
        }
        if self.waiting.len() >= MAX_WAITING {
            return Err(Refusal {
                code: ErrorCode::Overloaded,
                why: format!("{MAX_WAITING} requests wait for an answer already"),
            });
        }
        Ok(())
    }

    /// The table. Every type is here with all its fields, so a new type or
    /// field in the protocol does not build until someone has decided on it.
    fn rule(&self, request: &ClientMessage, reach: Reach, now: Instant) -> Ruling {
        use ClientMessage as M;
        use Reach::{Page, Smoke};
        let on = |from: Reach| if from <= reach { Ok(()) } else { Err(never()) };
        let threads = &self.threads;
        match request {
            // The sessions list, first read; `sessions_changed` keeps it.
            M::SessionsList { id: _ } => on(Page).map(|()| None),
            // A fresh mount after a patch the page missed or could not apply.
            M::ViewResync { id: _, view: _ } => on(Page).map(|()| None),
            M::ChatsList {
                id: _,
                cwd,
                scope: _,
            } => {
                on(Page)?;
                threads.chats(cwd)
            }
            M::CommandsList {
                id: _,
                session_id,
                cwd,
            } => {
                on(Page)?;
                threads.place(session_id.as_deref(), cwd)
            }
            M::SessionOpen {
                id: _,
                session_id,
                chat_id,
                cwd,
                // `read` took it out.
                env: _,
                full: _,
            } => {
                on(Page)?;
                threads.open(session_id.as_deref(), chat_id.as_deref(), cwd)
            }
            M::SessionDetach { id: _, session_id } => {
                on(Page)?;
                threads.mine(session_id)
            }
            M::SessionAgent {
                id: _,
                session_id,
                agent_id: _,
            } => {
                on(Page)?;
                threads.mine(session_id)
            }
            M::SessionSend {
                id: _,
                session_id,
                // The user's own words.
                text: _,
                attachments,
                send_id,
                // Into the turn that runs, as `SendNow` below may: it
                // answers no approval, and needs the same yes as any words.
                steer: _,
            } => {
                on(Page)?;
                threads.mine(session_id)?;
                let attachments = attachments.as_deref().unwrap_or_default();
                threads::send(attachments, send_id.as_deref())?;
                Ok(threads.unasked(session_id))
            }
            M::SessionQueue {
                id: _,
                session_id,
                item: _,
                rev: _,
                op,
            } => {
                on(Page)?;
                threads.mine(session_id)?;
                // Each is about a message of the thread's own queue, and none
                // does more than sending one: a new op is decided on here.
                // `SendNow` may still put it into a turn that waits on an
                // approval, which it does not answer: that is the server's to
                // say, one message at a time.
                match op {
                    QueueOp::Edit { text: _ } | QueueOp::SendNow => Ok(threads.unasked(session_id)),
                    QueueOp::Withdraw | QueueOp::Move { to: _ } | QueueOp::Get => Ok(None),
                }
            }
            M::SessionInterrupt { id: _, session_id } => {
                on(Page)?;
                threads.mine(session_id)
            }
            M::SessionApprove {
                id: _,
                session_id,
                request_id,
                decision,
                input,
                reason,
                scope,
            } => {
                on(Page)?;
                threads.mine(session_id)?;
                let answer = asks::Approve {
                    decision: *decision,
                    input: input.as_ref(),
                    reason: reason.as_deref(),
                    scope: *scope,
                };
                let asked = self.asks.approve(session_id, request_id, &answer, now)?;
                // A no with a reason goes on with the turn, on the page's
                // words.
                let words = reason.as_ref().is_some_and(|r| !r.trim().is_empty());
                let unasked = || threads.unasked(session_id).filter(|_| words);
                Ok(asked.or_else(unasked))
            }
            // Keeps a notification from coming: only for what is on the
            // screen.
            M::SessionSeen {
                id: _,
                session_id,
                request_id,
            } => {
                on(Page)?;
                threads.mine(session_id)?;
                self.asks.seen(session_id, request_id)
            }
            // So does this: the page speaks for its own window only.
            M::WindowState {
                id: _,
                window,
                focused: _,
                idle_ms: _,
            } => {
                on(Page)?;
                if self.window != Some(*window) {
                    return Err(Refusal::forbidden("that is not this window"));
                }
                Ok(None)
            }
            M::SessionAnswer {
                id: _,
                session_id,
                request_id,
                answers,
            } => {
                on(Page)?;
                threads.mine(session_id)?;
                let own = self.asks.answer(session_id, request_id, answers, now)?;
                Ok(threads.unasked(session_id).filter(|_| own))
            }
            M::UiReply {
                id: _,
                ui_id,
                value,
            } => {
                on(Page)?;
                self.asks.pick(ui_id, *value, now)
            }
            // Has the server ask whether to trust the folder, which it does
            // by itself only on the way from one folder to another.
            M::UiLoad { id: _, cwd } => {
                on(Page)?;
                threads.place(None, cwd)
            }
            // The smoke run needs a thread whose model is known, for the
            // status plugin to draw something.
            M::SessionSetModel {
                id: _,
                session_id,
                model,
            } => {
                on(Smoke)?;
                threads.mine(session_id)?;
                settings::model(model)
            }
            M::SessionSetMode {
                id: _,
                session_id,
                mode,
            } => {
                on(Page)?;
                threads.mine(session_id)?;
                settings::mode(mode, &threads.shown(session_id), threads.folder(session_id))
            }
            M::CommandRun {
                id: _,
                session_id,
                cwd,
                name,
                args,
            } => {
                on(Page)?;
                threads.place(session_id.as_deref(), cwd)?;
                // One that took over a name of H7's is the user's own too.
                if let Some(plugin) = self.commands.own(name) {
                    plugins::arguments(args)?;
                    let name = text::inline(name, text::FOLDER);
                    return self.uses(plugin, &format!("It is to run its command /{name}."));
                }
                // Two at once, and nobody could say whose list is up.
                if name == settings::BACKEND && self.backend_waits() {
                    return Err(Refusal::forbidden("the last /backend has no answer yet"));
                }
                let thread = session_id.as_deref().map(|id| threads.named(id));
                settings::command(name, args, thread.as_ref())
            }
            // Closes a plugin's float or screen, or does there what the
            // table in `floats` has for it.
            M::ViewEvent {
                id: _,
                view,
                node,
                event,
                value,
                // The server's to compare: it drops an event too old.
                rev: _,
            } => {
                on(Page)?;
                let event = floats::Event {
                    node,
                    kind: *event,
                    value: value.as_ref(),
                };
                let ruling = (self.floats).event(view, &event, threads, self.choice_waits(view))?;
                match self.floats.own(view) {
                    Some(plugin) if !event.closes() => self.uses(
                        plugin,
                        "It is to get what is typed and pressed in what it shows.",
                    ),
                    _ => Ok(ruling),
                }
            }
            // Never: they stop the server, watch other clients, drive the
            // plugins, or have had no review of their own.
            M::Hello { .. }
            | M::ServerStop { .. }
            | M::ServerUpdateReady { .. }
            | M::DebugTap { .. }
            | M::DebugUntap { .. }
            | M::DebugState { .. }
            | M::SessionClose { .. }
            | M::SessionChipRemove { .. }
            | M::UiFormReply { .. }
            | M::UiKey { .. }
            | M::BackendsList { .. }
            | M::ViewSize { .. }
            | M::ClipboardReply { .. } => Err(never()),
        }
    }
}

fn never() -> Refusal {
    Refusal::forbidden("the app may not send this request")
}

fn not_a_message(error: &serde_json::Error) -> String {
    let error: String = error.to_string().chars().take(MAX_WHY).collect();
    format!("not a message: {error}")
}

/// The request in `line`, of known fields only and without `env`; else the
/// id to answer, if it has one, and why not.
fn read(line: &str) -> Result<(u64, ClientMessage), (Option<u64>, Refusal)> {
    let Head { id, kind } = serde_json::from_str(line).unwrap_or_default();
    let refuse = |code, why| Err((id, Refusal { code, why }));
    let limit = match kind.as_deref() {
        Some("session.send" | "session.queue") => MAX_SEND,
        _ => MAX_REQUEST,
    };
    if line.len() > limit {
        return refuse(ErrorCode::TooLarge, format!("a request over {limit} bytes"));
    }
    // As a value first: a line break or a second `type` in it hides nothing.
    let request: Value = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(e) => return refuse(ErrorCode::BadRequest, not_a_message(&e)),
    };
    let Some(id) = id else {
        return refuse(ErrorCode::BadRequest, "a request has an id".into());
    };
    match serde_json::from_value(request) {
        Ok(mut message) => {
            // PATH alone decides which `claude` runs.
            if let ClientMessage::SessionOpen { env, .. } = &mut message {
                *env = None;
            }
            Ok((id, message))
        }
        Err(e) => {
            let unknown =
                |kind: &String| (e.to_string()).starts_with(&format!("unknown variant `{kind}`"));
            if kind.as_ref().is_none_or(unknown) {
                return Err((Some(id), never()));
            }
            refuse(ErrorCode::BadRequest, not_a_message(&e))
        }
    }
}

/// A line's `id` and `type`, the last of each as in a [`Value`]. The rest
/// is skipped and not kept, so a line of any size or depth is cheap to
/// refuse, and the page finds its request by the id.
#[derive(Default)]
struct Head {
    id: Option<u64>,
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "lowercase")]
enum Key {
    Id,
    Type,
    #[serde(other)]
    Other,
}

impl<'de> Deserialize<'de> for Head {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Head, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Head;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a request")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Head, A::Error> {
                let mut head = Head::default();
                while let Some(key) = map.next_key()? {
                    match key {
                        Key::Id => {
                            head.id = match map.next_value()? {
                                Word::Number(id) => Some(id),
                                _ => None,
                            }
                        }
                        Key::Type => {
                            head.kind = match map.next_value()? {
                                Word::Text(kind) => Some(kind),
                                _ => None,
                            }
                        }
                        Key::Other => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(head)
            }
        }
        from.deserialize_map(Fields)
    }
}

/// A value of [`Head`]; any other kind is skipped too.
enum Word {
    Number(u64),
    Text(String),
    Other,
}

impl<'de> Deserialize<'de> for Word {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Word, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Word;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any value")
            }

            fn visit_u64<E>(self, n: u64) -> Result<Word, E> {
                Ok(Word::Number(n))
            }

            fn visit_str<E>(self, text: &str) -> Result<Word, E> {
                Ok(Word::Text(text.into()))
            }

            fn visit_i64<E>(self, _: i64) -> Result<Word, E> {
                Ok(Word::Other)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Word, E> {
                Ok(Word::Other)
            }

            fn visit_bool<E>(self, _: bool) -> Result<Word, E> {
                Ok(Word::Other)
            }

            fn visit_unit<E>(self) -> Result<Word, E> {
                Ok(Word::Other)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Word, A::Error> {
                IgnoredAny.visit_seq(seq).map(|_| Word::Other)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Word, A::Error> {
                IgnoredAny.visit_map(map).map(|_| Word::Other)
            }
        }
        from.deserialize_any(Any)
    }
}

#[cfg(test)]
mod tests;

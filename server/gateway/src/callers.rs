//! The caller table (contract spec 5.3). Every call a window makes to
//! `commands.run`, `plugin.command`, `plugin.key`, `plugin.ui_event`,
//! `plugin.ask_page` or `plugin.complete` carries an `intents.Caller` the
//! gateway builds: the window's address, the thread the call names, and an
//! opaque token. A token maps to one session and dies with it. A caller
//! the client sent is never trusted.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_services_api::pb;
use prost::Message;

use pb::intents::{Caller, CallerKind};

/// Live tokens per session. A new one past this drops the oldest.
pub const CAP: usize = 1024;

/// Who a token belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    /// The gateway's id for the session.
    pub session: u64,
    /// The window, `h7://<owner>/<node>/client/<id>`.
    pub client: Address,
}

#[derive(Default)]
struct Book {
    tokens: HashMap<String, Owner>,
    /// Each session's tokens, oldest first.
    sessions: HashMap<u64, VecDeque<String>>,
}

/// Tokens of every live session.
#[derive(Default)]
pub struct Callers {
    book: Mutex<Book>,
}

impl Callers {
    pub fn new() -> Callers {
        Callers::default()
    }

    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A fresh token for `session`, the window `client`. `None` only when
    /// the system has no randomness.
    pub fn mint(&self, session: u64, client: &Address) -> Option<String> {
        let token = fresh_token()?;
        let mut book = self.book();
        let book = &mut *book;
        let mine = book.sessions.entry(session).or_default();
        while mine.len() >= CAP {
            if let Some(old) = mine.pop_front() {
                book.tokens.remove(&old);
            }
        }
        mine.push_back(token.clone());
        book.tokens.insert(
            token.clone(),
            Owner {
                session,
                client: client.clone(),
            },
        );
        Some(token)
    }

    /// The session a token belongs to, while it lives.
    pub fn resolve(&self, token: &str) -> Option<Owner> {
        self.book().tokens.get(token).cloned()
    }

    /// Forgets every token of a session that ended.
    pub fn end(&self, session: u64) {
        let mut book = self.book();
        if let Some(mine) = book.sessions.remove(&session) {
            for t in mine {
                book.tokens.remove(&t);
            }
        }
    }

    /// How many tokens of `session` live.
    pub fn live(&self, session: u64) -> usize {
        self.book().sessions.get(&session).map_or(0, VecDeque::len)
    }
}

/// 128 random bits, base64url with no padding (22 characters).
fn fresh_token() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok()?;
    Some(base64url(&b))
}

fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            let six = (n >> (18 - 6 * i)) & 63;
            out.push(char::from(ABC[six as usize]));
        }
    }
    out
}

/// The calls that carry a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stamped {
    Run,
    Command,
    Key,
    UiEvent,
    AskPage,
    Complete,
}

/// Which stamped call an envelope is, read from its address the way the
/// server's classifiers do: `svc/commands` first, or `plugin/<name>` first.
fn stamped(env: &Envelope, method: &str) -> Option<Stamped> {
    let (kind, id) = env.to.pairs().next()?;
    match (kind, id, method) {
        ("svc", "commands", "run") => Some(Stamped::Run),
        ("plugin", _, "command") => Some(Stamped::Command),
        ("plugin", _, "key") => Some(Stamped::Key),
        ("plugin", _, "ui_event") => Some(Stamped::UiEvent),
        ("plugin", _, "ask_page") => Some(Stamped::AskPage),
        ("plugin", _, "complete") => Some(Stamped::Complete),
        _ => None,
    }
}

/// Fills the caller of a client's call. `session` is the id of the
/// client's live session; with none, the caller is cleared, so a call
/// that did not come through a session never carries one. Any other
/// envelope, and one that does not decode, goes on as it came: the
/// service refuses a bad body itself.
pub fn stamp(callers: &Callers, session: Option<u64>, env: Envelope) -> Envelope {
    stamp_with(env, |client| callers.mint(session?, client))
}

/// `stamp`, with `token` giving the token for the window. It runs only
/// for a stamped call from a client, after the cheap checks, so the
/// caller can take a lock just for that.
pub fn stamp_with(env: Envelope, token: impl FnOnce(&Address) -> Option<String>) -> Envelope {
    if env.kind != Kind::Call {
        return env;
    }
    let Ok(mut call) = pb::common::Call::decode(env.payload.as_ref()) else {
        return env;
    };
    let Some(pb::common::call::Target::Method(method)) = &call.target else {
        return env;
    };
    let Some(which) = stamped(&env, method) else {
        return env;
    };
    let client = (env.from.kind() == Some("client")).then(|| env.from.clone());
    let mint = move |thread: &Option<String>, kind: CallerKind| -> Option<Caller> {
        let client = client?;
        let token = token(&client)?;
        Some(Caller {
            kind: kind as i32,
            client: Some(client.to_string()),
            thread: thread.clone().filter(|t| t.parse::<Address>().is_ok()),
            token,
        })
    };
    let args = &call.args[..];
    let args = match which {
        Stamped::Run => match pb::commands::RunRequest::decode(args) {
            Ok(mut r) => {
                r.caller = mint(&r.thread, CallerKind::Window);
                r.encode_to_vec()
            }
            Err(_) => return env,
        },
        Stamped::Command => match pb::plugin::CommandRequest::decode(args) {
            Ok(mut r) => {
                r.caller = mint(&r.thread, CallerKind::Window);
                r.encode_to_vec()
            }
            Err(_) => return env,
        },
        Stamped::Key => match pb::plugin::KeyRequest::decode(args) {
            Ok(mut r) => {
                r.caller = mint(&r.thread, CallerKind::Key);
                r.encode_to_vec()
            }
            Err(_) => return env,
        },
        Stamped::UiEvent => match pb::plugin::UiEventRequest::decode(args) {
            Ok(mut r) => {
                r.caller = mint(&r.thread, CallerKind::Window);
                r.encode_to_vec()
            }
            Err(_) => return env,
        },
        Stamped::AskPage => match pb::plugin::AskPageRequest::decode(args) {
            Ok(mut r) => {
                r.caller = mint(&r.thread, CallerKind::Window);
                r.encode_to_vec()
            }
            Err(_) => return env,
        },
        Stamped::Complete => match pb::plugin::CompleteRequest::decode(args) {
            Ok(mut r) => {
                r.caller = mint(&r.thread, CallerKind::Window);
                r.encode_to_vec()
            }
            Err(_) => return env,
        },
    };
    call.args = args;
    env.map_payload(|_| Bytes::from(call.encode_to_vec()))
}

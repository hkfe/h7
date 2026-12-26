//! Threads, chats and folders: what the server named on this link, and
//! which threads this link opened.
//!
//! A thread or chat is known once the server named it (`sessions.list`,
//! `sessions_changed`, `chats.list`, `chats_changed`, a `session.open`
//! reply, `session_updated`, an action that opens one), and a folder once
//! it is a known one's or the user picked it. Only a thread this link
//! opened may be used: the server itself takes any thread's id from any
//! window.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use h7_protocol::{Attachment, ErrorCode, MAX_IMAGE_BYTES, MAX_IMAGES};
use serde_json::Value;

use super::text::{FOLDER, quoted};
use super::{Asked, Picked, Refusal, Ruling, settings};
use crate::dialogs::Question;

/// The image types the model reads, as in the server.
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// The longest `send_id`, as in the server.
const MAX_SEND_ID: usize = 128;

/// How many names of one kind are kept at least; at most twice as many.
const MAX_NAMED: usize = 10_000;

/// The longest id kept, and the longest folder (Windows' longest path).
/// The server's own ids are far shorter.
const MAX_ID: usize = 512;
const MAX_FOLDER: usize = 32 * 1024;

/// Why a folder is refused.
pub(crate) const UNKNOWN_FOLDER: &str = "not a folder you picked, or one of a known thread or chat";

pub(super) struct Threads {
    /// The folder of each thread the server holds, by session id.
    sessions: Named,
    /// The title of each of them that has one, by session id.
    titles: Named,
    /// The folder of each chat, by chat id (a thread's `aliases` too).
    chats: Named,
    /// The folders of both, as [`same_folder`] writes them.
    folders: Named,
    /// The threads that run without approvals.
    bypass: Named,
    /// Those whose mode is not known yet, and that Claude's own settings
    /// may start in bypass mode.
    may_bypass: Named,
    /// Those of which the server, an older one, cannot tell.
    untold: Named,
    /// The threads this link opened and has not detached from or lost.
    opened: Named,
    picked: Arc<Picked>,
    /// Whether folders are written as on Windows: tests try both.
    windows: bool,
}

/// A thread as a question names it.
pub(super) struct Thread {
    pub(super) id: String,
    /// Empty if not known.
    pub(super) folder: String,
    /// [`Threads::shown`].
    pub(super) shown: String,
}

/// Names and the folder (or title) of each, empty if not known. Bounded:
/// when `new` is full it becomes `old`, and what was old is forgotten.
#[derive(Default)]
struct Named {
    new: HashMap<String, String>,
    old: HashMap<String, String>,
}

impl Named {
    fn get(&self, name: &str) -> Option<&str> {
        (self.new.get(name).or_else(|| self.old.get(name))).map(String::as_str)
    }

    fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// An empty `folder` does not replace a known one.
    fn add(&mut self, name: &str, folder: &str) {
        let folder = match folder {
            "" => self.get(name).unwrap_or_default(),
            folder => folder,
        };
        let folder = folder.to_owned();
        if self.new.len() >= MAX_NAMED && !self.new.contains_key(name) {
            self.old = std::mem::take(&mut self.new);
        }
        self.new.insert(name.to_owned(), folder);
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        self.new.keys().chain(self.old.keys()).map(String::as_str)
    }

    fn remove(&mut self, name: &str) {
        self.new.remove(name);
        self.old.remove(name);
    }
}

impl Threads {
    pub(super) fn new(picked: Arc<Picked>) -> Threads {
        Threads {
            sessions: Named::default(),
            titles: Named::default(),
            chats: Named::default(),
            folders: Named::default(),
            bypass: Named::default(),
            may_bypass: Named::default(),
            untold: Named::default(),
            opened: Named::default(),
            picked,
            windows: cfg!(windows),
        }
    }

    /// Learns from a message of the server; `answers` is the request it
    /// answers, if any.
    pub(super) fn heard(&mut self, message: &Value, answers: Option<&Asked>) {
        match message["type"].as_str() {
            Some("ok") => self.replied(&message["result"], answers),
            // One marked `full` replaces nothing here: it comes first.
            Some("sessions_changed") => {
                self.listed(&message["sessions"], Threads::session);
                for id in items(&message["removed"]).filter_map(Value::as_str) {
                    self.sessions.remove(id);
                    self.titles.remove(id);
                    self.asks_again(id);
                    self.opened.remove(id);
                }
            }
            Some("chats_changed") => self.chat(&message["chat"]),
            Some("event") if message["event"]["kind"] == "session_updated" => {
                self.session(&message["event"]["session"]);
            }
            Some("ui") if message["piece"]["kind"] == "action" => self.action(&message["piece"]),
            _ => {}
        }
    }

    fn replied(&mut self, result: &Value, answers: Option<&Asked>) {
        match answers {
            Some(Asked::Open) => {
                let session = &result["session"];
                self.session(session);
                if let Some(id) = id(&session["session_id"]) {
                    self.opened.add(id, text(&session["cwd"]));
                }
            }
            Some(Asked::Detach(id)) => self.opened.remove(id),
            // `sessions.list` and `chats.list`: no other reply has these.
            Some(Asked::Other) => {
                self.listed(&result["sessions"], Threads::session);
                self.listed(&result["chats"], Threads::chat);
            }
            Some(
                Asked::Agent
                | Asked::Load
                | Asked::Choose { .. }
                | Asked::Close { .. }
                | Asked::Backend { .. },
            )
            | Some(Asked::Commands)
            | None => {}
        }
    }

    /// From the last: a list has the newest first, and those are kept if it
    /// is too long.
    fn listed(&mut self, list: &Value, learn: fn(&mut Threads, &Value)) {
        for item in items(list).rev() {
            learn(self, item);
        }
    }

    /// A `SessionInfo`.
    fn session(&mut self, session: &Value) {
        let folder = text(&session["cwd"]);
        self.know_folder(folder);
        if let Some(id) = id(&session["session_id"]) {
            self.sessions.add(id, folder);
            self.titles.add(id, text(&session["title"]));
            self.mode(id, session);
        }
        let aliases = items(&session["aliases"]);
        for chat in aliases.chain([&session["chat_id"]]).filter_map(id) {
            self.chats.add(chat, folder);
        }
    }

    /// What the `SessionInfo` of thread `id` says of its approvals.
    fn mode(&mut self, id: &str, session: &Value) {
        let Some(mode) = session["mode"].as_str() else {
            return;
        };
        if settings::is_bypass(mode) {
            return self.bypass.add(id, "");
        }
        let may = session["may_bypass"].as_bool();
        // Turned on again, it is asked about again.
        if may != Some(true) || self.bypass.has(id) {
            self.asks_again(id);
        }
        if may == Some(true) {
            self.may_bypass.add(id, "");
        }
        // `default` is also what a thread has before its mode is known.
        // Only Claude has settings of its own that H7 leaves it to.
        if may.is_none() && mode == "default" && session["backend"].is_null() {
            self.untold.add(id, "");
        }
    }

    /// A `Chat`.
    fn chat(&mut self, chat: &Value) {
        let folder = text(&chat["cwd"]);
        self.know_folder(folder);
        if let Some(id) = id(&chat["id"]) {
            self.chats.add(id, folder);
        }
    }

    /// An action that sends the window to a thread or chat may come before
    /// any list with it (a plugin's new thread, a search hit).
    fn action(&mut self, piece: &Value) {
        let (session, chat) = match piece["name"].as_str() {
            Some("open_session") => (&piece["arg"], &Value::Null),
            Some("open_agent") => (&piece["session_id"], &Value::Null),
            Some("open_chat") => (&Value::Null, &piece["arg"]),
            _ => return,
        };
        if let Some(id) = id(session) {
            self.sessions.add(id, "");
        }
        if let Some(id) = id(chat) {
            self.chats.add(id, "");
        }
    }

    fn know_folder(&mut self, folder: &str) {
        if let Some(folder) = same_folder(folder, self.windows) {
            self.folders.add(&folder, "");
        }
    }

    /// Whether `folder` is picked or a known thread's or chat's.
    pub(super) fn knows_folder(&self, folder: &str) -> bool {
        // As it was picked first: the smoke run's `/` is no whole path on
        // Windows.
        if self.picked.has(folder) {
            return true;
        }
        let same = |folder: &str| same_folder(folder, self.windows);
        same(folder).is_some_and(|folder| {
            self.folders.has(&folder)
                || (self.picked.folders().iter()).any(|p| same(p).as_ref() == Some(&folder))
        })
    }

    /// `session.open`: a thread or chat the server named, else a new thread
    /// in a known folder.
    pub(super) fn open(&self, session: Option<&str>, chat: Option<&str>, cwd: &str) -> Ruling {
        for (id, known, what) in [
            (session, &self.sessions, "thread"),
            (chat, &self.chats, "chat"),
        ] {
            if id.is_some_and(|id| !known.has(id)) {
                let why = format!("the server named no such {what} on this connection");
                return Err(Refusal::forbidden(why));
            }
        }
        // A chat opens in the folder it is stored with: the server does not
        // read `cwd`, and the page may have it in another spelling.
        if chat.is_some() {
            return Ok(None);
        }
        // With a thread's id alone the server makes a new thread in `cwd` if
        // that one has just gone. Its own folder will do, whatever it is.
        let own = session.is_some_and(|id| self.sessions.get(id) == Some(cwd));
        if own || self.knows_folder(cwd) {
            return Ok(None);
        }
        Err(unknown_folder())
    }

    /// Passes only for a thread this link opened.
    pub(super) fn mine(&self, session: &str) -> Ruling {
        if self.opened.has(session) {
            return Ok(None);
        }
        Err(Refusal::forbidden("this window has not opened that thread"))
    }

    fn asks_again(&mut self, session: &str) {
        self.bypass.remove(session);
        self.may_bypass.remove(session);
        self.untold.remove(session);
        self.picked.bypass().remove(session);
    }

    /// What the user is asked before the page's words go to `session`: once
    /// while it is in bypass mode, or may be, where nothing else would ask.
    pub(super) fn unasked(&self, session: &str) -> Option<Question> {
        if self.picked.bypass().contains(session) {
            return None;
        }
        let shown = || self.shown(session);
        if self.bypass.has(session) {
            return Some(settings::bypass(&shown(), session));
        }
        if self.may_bypass.has(session) {
            return Some(settings::may_bypass(&shown(), session));
        }
        let ask = self.untold.has(session) && !self.picked.untold.load(Ordering::Relaxed);
        ask.then(|| settings::untold(&shown()))
    }

    /// The user said yes to `question`: if it is that of
    /// [`Threads::unasked`], it is not asked again.
    pub(super) fn may_write(&self, session: &str, question: &Question) {
        if self.unasked(session).map(|asked| asked.about) != Some(question.about.clone()) {
            return;
        }
        if self.bypass.has(session) || self.may_bypass.has(session) {
            self.picked.bypass().insert(session.to_owned());
        } else {
            self.picked.untold.store(true, Ordering::Relaxed);
        }
    }

    /// The folder of thread `session`, empty if not known.
    pub(super) fn folder(&self, session: &str) -> &str {
        self.sessions.get(session).unwrap_or_default()
    }

    /// Thread `session`, for a question about what is done in its folder.
    pub(super) fn named(&self, session: &str) -> Thread {
        Thread {
            id: session.to_owned(),
            folder: self.folder(session).to_owned(),
            shown: self.shown(session),
        }
    }

    /// Thread `session` as a dialog names it: its title and its folder. If
    /// others look the same, it says so: the page may mean one of those.
    pub(super) fn shown(&self, session: &str) -> String {
        let named = |session: &str| {
            let folder = quoted(self.folder(session), FOLDER).text;
            match self.titles.get(session).unwrap_or_default() {
                "" => format!("In the thread without a title yet, in the folder\n{folder}"),
                title => {
                    let title = quoted(title, FOLDER).text;
                    format!("In the thread\n{title}\nin the folder\n{folder}")
                }
            }
        };
        let shown = named(session);
        let mut others = self.sessions.names().filter(|other| *other != session);
        if !others.any(|other| named(other) == shown) {
            return shown;
        }
        let id = quoted(session, FOLDER).text;
        format!(
            "{shown}\n\nOther threads have the same title and folder: \
             this may not be the one you see. Its id is\n{id}"
        )
    }

    /// `chats.list` of folder `cwd`: any whole path on this machine, as it
    /// lists chats and starts nothing, and the page may ask for a folder no
    /// thread has any more. On Windows looking at a network path signs in to
    /// its machine: today's server only compares the text, but an unknown
    /// one does not even get there.
    pub(super) fn chats(&self, cwd: &str) -> Ruling {
        // `/` is what the page has before it knows a folder, on Windows too.
        if cwd == "/" || self.knows_folder(cwd) {
            return Ok(None);
        }
        match same_folder(cwd, self.windows) {
            Some(folder) if !self.windows || on_drive(&folder) => Ok(None),
            Some(_) => Err(unknown_folder()),
            None => Err(Refusal::forbidden("not the whole path of a folder")),
        }
    }

    /// Where a command is listed or run: the thread, if one is named, and
    /// the folder.
    pub(super) fn place(&self, session: Option<&str>, cwd: &str) -> Ruling {
        if let Some(session) = session {
            self.mine(session)?;
            if self.sessions.get(session) == Some(cwd) {
                return Ok(None);
            }
        }
        if self.knows_folder(cwd) {
            return Ok(None);
        }
        Err(unknown_folder())
    }
}

/// `session.send`, to a thread that is [`Threads::mine`]. The server
/// checks the same; here it saves sending megabytes for nothing.
pub(super) fn send(attachments: &[Attachment], send_id: Option<&str>) -> Ruling {
    if send_id.is_some_and(|id| id.is_empty() || id.len() > MAX_SEND_ID) {
        return Err(bad(format!("a send_id is 1 to {MAX_SEND_ID} bytes")));
    }
    if attachments.len() > MAX_IMAGES {
        let n = attachments.len();
        let why = format!("{n} images: a message takes at most {MAX_IMAGES}");
        return Err(bad(why));
    }
    for (i, attachment) in attachments.iter().enumerate() {
        let Attachment::Image { media_type, data } = attachment;
        let n = i + 1;
        if !IMAGE_TYPES.contains(&media_type.as_str()) {
            let why = format!("image #{n} is not a PNG, JPEG, GIF or WebP");
            return Err(bad(why));
        }
        if data.len() > MAX_IMAGE_BYTES {
            let why = format!("image #{n} is over {MAX_IMAGE_BYTES} bytes of base64");
            return Err(bad(why));
        }
        if !is_base64(data) {
            return Err(bad(format!("image #{n} is not base64")));
        }
    }
    Ok(None)
}

fn bad(why: String) -> Refusal {
    Refusal {
        code: ErrorCode::BadRequest,
        why,
    }
}

fn unknown_folder() -> Refusal {
    Refusal::forbidden(UNKNOWN_FOLDER)
}

fn items(list: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

/// An id worth keeping.
fn id(value: &Value) -> Option<&str> {
    (value.as_str()).filter(|id| !id.is_empty() && id.len() <= MAX_ID)
}

/// A folder or title as the server wrote it; empty if there is none to keep.
fn text(folder: &Value) -> &str {
    (folder.as_str())
        .filter(|folder| folder.len() <= MAX_FOLDER)
        .unwrap_or_default()
}

/// `folder` as every spelling of it that counts as the same one is written:
/// without separators at its end, and on Windows with `\` for `/`. None if
/// it is no whole path. Nothing else is evened out: `..`, a link or another
/// case may lead elsewhere, so those match only as the server wrote them.
fn same_folder(folder: &str, windows: bool) -> Option<String> {
    if folder.len() > MAX_FOLDER {
        return None;
    }
    if !windows {
        let whole = folder.starts_with('/');
        let folder = folder.trim_end_matches('/');
        return whole.then(|| if folder.is_empty() { "/" } else { folder }.to_owned());
    }
    // In a `\\?\` path a `/` is no separator.
    let folder = match folder.starts_with(r"\\?\") {
        true => folder.to_owned(),
        false => folder.replace('/', r"\"),
    };
    let share =
        (folder.strip_prefix(r"\\")).is_some_and(|rest| !rest.trim_matches('\\').is_empty());
    if !on_drive(&folder) && !share {
        return None;
    }
    let trimmed = folder.trim_end_matches('\\');
    // `C:` alone is the drive's current folder, not its root.
    let root = if trimmed.ends_with(':') { r"\" } else { "" };
    Some(format!("{trimmed}{root}"))
}

/// Whether `folder`, as [`same_folder`] writes it on Windows, begins with a
/// drive: every other whole path there is a share or a device.
fn on_drive(folder: &str) -> bool {
    let folder = folder.strip_prefix(r"\\?\").unwrap_or(folder);
    matches!(folder.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic())
}

/// As the server checks it: at most two `=` at the end, and none inside.
fn is_base64(data: &str) -> bool {
    let body = data.trim_end_matches('=');
    !data.is_empty()
        && data.len().is_multiple_of(4)
        && data.len() - body.len() <= 2
        && (body.bytes()).all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::time::Instant;

    use serde_json::json;

    use super::super::{Gate, Reach, Verdict};
    use super::*;

    /// Folders of this system: `at("a")` is a whole path.
    fn at(name: &str) -> String {
        match cfg!(windows) {
            true => format!(r"C:\{name}"),
            false => format!("/{name}"),
        }
    }

    fn check(gate: &Gate, line: &str) -> Result<Value, ErrorCode> {
        match gate.check(line, Reach::Later, Instant::now()) {
            Verdict::Pass(request) => Ok(request.value),
            Verdict::Refuse { code, .. } => Err(code),
            Verdict::Confirm { question, .. } => panic!("{line}: {question:?}"),
        }
    }

    fn passes(gate: &Gate, request: &Value) -> bool {
        match check(gate, &request.to_string()) {
            Ok(_) => true,
            Err(ErrorCode::Forbidden) => false,
            Err(code) => panic!("{request}: {code:?}"),
        }
    }

    fn hear(gate: &mut Gate, message: &Value) {
        gate.heard(message, Instant::now());
    }

    /// Sends `request`, which must pass, and has the server answer `result`.
    fn asked(gate: &mut Gate, request: &Value, result: &Value) {
        let verdict = gate.check(&request.to_string(), Reach::Later, Instant::now());
        let Verdict::Pass(sent) = verdict else {
            panic!("{request}: {verdict:?}");
        };
        gate.sent(&sent);
        hear(gate, &json!({"type":"ok","id":sent.id,"result":result}));
    }

    fn info(id: &str, folder: &str) -> Value {
        json!({"session_id":id,"chat_id":format!("chat-{id}"),"cwd":folder})
    }

    /// Thread `mine` in folder `a` is open here; `other`, in `b`, is only
    /// listed.
    fn gate() -> Gate {
        let mut gate = Gate::new(Arc::default());
        let sessions = [info("mine", &at("a")), info("other", &at("b"))];
        let changed = json!({"type":"sessions_changed","sessions":sessions,"full":true});
        hear(&mut gate, &changed);
        asked(
            &mut gate,
            &open(json!({"session_id":"mine","cwd":at("a")})),
            &json!({"session":info("mine", &at("a")),"transcript":[],"more":false}),
        );
        gate
    }

    fn open(mut fields: Value) -> Value {
        fields["id"] = json!(50);
        fields["type"] = json!("session.open");
        fields
    }

    #[test]
    fn a_new_thread_needs_a_picked_or_known_folder() {
        let picked = Arc::new(Picked::default());
        let gate = Gate::new(picked.clone());
        let new = |folder: &str| open(json!({"cwd":folder}));
        assert!(!passes(&gate, &new(&at("p"))));
        picked.add(at("p"));
        assert!(passes(&gate, &new(&at("p"))));
        let sep = std::path::MAIN_SEPARATOR;
        assert!(passes(&gate, &new(&format!("{}{sep}", at("p")))));
        for folder in [
            String::new(),
            ".".into(),
            "p".into(),
            at(""),
            at("P"),
            at("p2"),
            at("p "),
            at("p\0"),
            at("p\n"),
            format!("{}{sep}..", at("p")),
            format!("{}{sep}..{sep}q", at("p")),
            format!("{}{sep}sub", at("p")),
            format!("{}{sep}.", at("p")),
            at(&"p".repeat(100_000)),
        ] {
            assert!(!passes(&gate, &new(&folder)), "{folder:.80}");
        }
        // A known thread's or chat's folder will do as well.
        assert!(passes(&self::gate(), &new(&at("b"))));
        // Picked on one link, picked on all.
        assert!(passes(&Gate::new(picked), &new(&at("p"))));
    }

    #[test]
    fn only_a_thread_or_chat_named_on_this_link_opens() {
        let gate = gate();
        for (fields, ok) in [
            (json!({"session_id":"other","cwd":at("b")}), true),
            (json!({"session_id":"other","cwd":at("a")}), true),
            (json!({"chat_id":"chat-other","cwd":at("b")}), true),
            (
                json!({"session_id":"mine","chat_id":"chat-mine","cwd":at("a"),"full":true}),
                true,
            ),
            // The server would make a new thread there if it went meanwhile.
            (json!({"session_id":"other","cwd":at("evil")}), false),
            // A chat opens where it is stored, whatever the page says.
            (json!({"chat_id":"chat-other","cwd":at("evil")}), true),
            (json!({"chat_id":"chat-other","cwd":""}), true),
            (
                json!({"session_id":"other","chat_id":"chat-other","cwd":at("evil")}),
                true,
            ),
            (
                json!({"session_id":"other","chat_id":"nope","cwd":at("b")}),
                false,
            ),
            (json!({"session_id":"nope","cwd":at("a")}), false),
            (json!({"session_id":"","cwd":at("a")}), false),
            (json!({"session_id":"Mine","cwd":at("a")}), false),
            (json!({"chat_id":"../../x","cwd":at("a")}), false),
            // A good one does not cover for a bad one, nor one kind for
            // the other.
            (
                json!({"session_id":"mine","chat_id":"nope","cwd":at("a")}),
                false,
            ),
            (
                json!({"session_id":"nope","chat_id":"chat-mine","cwd":at("a")}),
                false,
            ),
            (json!({"session_id":"chat-mine","cwd":at("a")}), false),
            (json!({"chat_id":"mine","cwd":at("a")}), false),
        ] {
            assert_eq!(passes(&gate, &open(fields.clone())), ok, "{fields}");
        }
        // Another connection's ids are unknown here.
        let other = Gate::new(Arc::default());
        let request = open(json!({"session_id":"mine","cwd":at("a")}));
        assert!(!passes(&other, &request));
    }

    #[test]
    fn an_open_is_written_anew_without_what_it_smuggles() {
        let gate = gate();
        let request = open(json!({
            "session_id":"mine","cwd":at("a"),"env":{"PATH":"/evil"},"mode":"bypassPermissions",
        }));
        let written = check(&gate, &request.to_string()).unwrap();
        assert_eq!(written, open(json!({"session_id":"mine","cwd":at("a")})));
        let a = json!(at("a"));
        let evil = json!(at("evil"));
        // The last of two counts, for the check and for what is written.
        let twice = |first: &Value, last: &Value| {
            format!(r#"{{"id":50,"type":"session.open","cwd":{first},"cwd":{last}}}"#)
        };
        assert_eq!(check(&gate, &twice(&a, &evil)), Err(ErrorCode::Forbidden));
        let written = check(&gate, &twice(&evil, &a)).unwrap();
        assert_eq!(written, open(json!({"cwd":a})));
        for wrong in [
            json!({"cwd":[at("a")]}),
            json!({"session_id":["mine"],"cwd":at("a")}),
            json!({"chat_id":7,"cwd":at("a")}),
            json!({"cwd":at("a"),"full":"yes"}),
            json!({"cwd":at("a"),"env":"PATH=/evil"}),
            json!({"session_id":"mine"}),
        ] {
            let line = open(wrong).to_string();
            assert_eq!(check(&gate, &line), Err(ErrorCode::BadRequest), "{line}");
        }
    }

    #[test]
    fn the_server_s_messages_teach_ids_and_folders() {
        let chat = |id: &str, folder: &str| json!({"id":id,"title":"t","cwd":folder});
        let session = |id: &str| json!({"session_id":id,"cwd":at("n")});
        let chat_n = json!({"chat_id":"n","cwd":at("n")});
        let session_n = json!({"session_id":"n","cwd":at("n")});
        for (message, opens) in [
            (
                json!({"type":"chats_changed","chat":chat("n", &at("n"))}),
                &chat_n,
            ),
            (
                json!({"type":"sessions_changed","sessions":[session("n")]}),
                &session_n,
            ),
            (
                json!({"type":"event","session_id":"n","seq":1,
                       "event":{"kind":"session_updated","session":session("n")}}),
                &session_n,
            ),
            (
                json!({"type":"event","session_id":"x","seq":1,"event":{"kind":"session_updated",
                       "session":{"session_id":"x","chat_id":"m","aliases":["l","n"],"cwd":at("n")}}}),
                &chat_n,
            ),
        ] {
            let mut gate = Gate::new(Arc::default());
            assert!(!passes(&gate, &open(opens.clone())));
            hear(&mut gate, &message);
            assert!(passes(&gate, &open(opens.clone())), "{message}");
        }

        let mut gate = Gate::new(Arc::default());
        asked(
            &mut gate,
            &json!({"id":2,"type":"sessions.list"}),
            &json!({"sessions":[session("n")]}),
        );
        assert!(passes(&gate, &open(session_n)));
        assert!(!passes(&gate, &open(chat_n.clone())));
        // Before any folder is known the page lists by `/`.
        asked(
            &mut gate,
            &json!({"id":3,"type":"chats.list","cwd":"/","scope":"all"}),
            &json!({"chats":[chat("n", &at("n")), chat("lost", "")]}),
        );
        assert!(passes(&gate, &open(chat_n)));
        // One whose folder is not known too: the server says what is wrong.
        for folder in ["", "/"] {
            let lost = open(json!({"chat_id":"lost","cwd":folder}));
            assert!(passes(&gate, &lost), "{folder}");
        }
        assert!(!passes(&gate, &open(json!({"cwd":""}))));
    }

    #[test]
    fn an_action_names_the_thread_it_opens_and_no_folder() {
        let mut gate = gate();
        let action = |name: &str, arg: &str| json!({"type":"ui","ui_id":"u","piece":{"kind":"action","name":name,"arg":arg}});
        hear(&mut gate, &action("open_session", "new"));
        hear(&mut gate, &action("open_chat", "hit"));
        hear(&mut gate, &action("compose", "text"));
        // Named again without its folder, it keeps the one it has.
        hear(&mut gate, &action("open_session", "other"));
        for (fields, ok) in [
            (json!({"session_id":"new","cwd":at("a")}), true),
            (json!({"session_id":"new","cwd":at("evil")}), false),
            (json!({"chat_id":"hit","cwd":at("a")}), true),
            (json!({"session_id":"text","cwd":at("a")}), false),
            (json!({"chat_id":"text","cwd":at("a")}), false),
            (json!({"session_id":"other","cwd":""}), false),
        ] {
            assert_eq!(passes(&gate, &open(fields.clone())), ok, "{fields}");
        }
    }

    #[test]
    fn what_only_looks_like_a_list_teaches_nothing() {
        let mut gate = gate();
        let named = json!({"session":info("x", &at("x")),"sessions":[info("x", &at("x"))],
                           "chats":[{"id":"x","cwd":at("x")}]});
        // Answers to nothing, words in a transcript, and broken shapes.
        for message in [
            json!({"type":"ok","id":999,"result":named}),
            json!({"type":"ok","result":named}),
            json!({"type":"event","session_id":"mine","seq":2,
                   "event":{"kind":"text","text":named.to_string(),"session":info("x", &at("x"))}}),
            json!({"type":"sessions_changed","sessions":"x","removed":"mine"}),
            json!({"type":"sessions_changed","sessions":[7,null,{"session_id":["x"],"cwd":3}]}),
            json!({"type":"chats_changed"}),
            json!({"type":"ui","piece":{"kind":"action","name":"open_session"}}),
            json!([]),
            json!("ok"),
        ] {
            hear(&mut gate, &message);
        }
        // A subagent's reply is what an agent wrote.
        asked(
            &mut gate,
            &json!({"id":2,"type":"session.agent","session_id":"mine","agent_id":"t"}),
            &named,
        );
        for fields in [
            json!({"session_id":"x","cwd":at("a")}),
            json!({"chat_id":"x","cwd":at("a")}),
            json!({"cwd":at("x")}),
        ] {
            assert!(!passes(&gate, &open(fields.clone())), "{fields}");
        }
        let detach = json!({"id":3,"type":"session.detach","session_id":"mine"});
        assert!(passes(&gate, &detach));
    }

    /// Every request on one open thread that asks nothing more than that.
    fn uses(session: &str) -> [Value; 5] {
        [
            json!({"id":3,"type":"session.detach","session_id":session}),
            json!({"id":3,"type":"session.agent","session_id":session,"agent_id":"toolu_1"}),
            json!({"id":3,"type":"session.interrupt","session_id":session}),
            json!({"id":3,"type":"session.send","session_id":session,"text":"hi"}),
            json!({"id":3,"type":"session.queue","session_id":session,"item":"q1","rev":1,
                   "op":{"kind":"withdraw"}}),
        ]
    }

    #[test]
    fn only_a_thread_this_link_opened_is_used() {
        let mut gate = gate();
        for request in uses("mine") {
            assert!(passes(&gate, &request), "{request}");
        }
        let long = "mine".repeat(10_000);
        for session in ["other", "chat-mine", "", "MINE", "mine ", &long] {
            for request in uses(session) {
                assert!(!passes(&gate, &request), "{request:.200}");
            }
        }
        // An open the server has not answered, or refused, opens nothing.
        let request = open(json!({"session_id":"other","cwd":at("b")})).to_string();
        let Verdict::Pass(sent) = gate.check(&request, Reach::Later, Instant::now()) else {
            panic!("refused");
        };
        gate.sent(&sent);
        assert!(!passes(&gate, &uses("other")[0]));
        hear(
            &mut gate,
            &json!({"type":"error","id":50,"code":"not_found","message":"",
                    "result":{"session":info("other", &at("b"))}}),
        );
        assert!(!passes(&gate, &uses("other")[0]));
        // The thread that counts is the reply's: a stale id makes a new one.
        asked(
            &mut gate,
            &open(json!({"session_id":"other","cwd":at("b")})),
            &json!({"session":info("fresh", &at("b")),"transcript":[],"more":false}),
        );
        assert!(!passes(&gate, &uses("other")[0]));
        assert!(passes(&gate, &uses("fresh")[0]));
    }

    #[test]
    fn a_thread_opened_before_the_shown_one_can_still_be_left() {
        let mut gate = gate();
        asked(
            &mut gate,
            &open(json!({"session_id":"other","cwd":at("b")})),
            &json!({"session":info("other", &at("b")),"transcript":[],"more":false}),
        );
        for session in ["mine", "other"] {
            let detach = uses(session)[0].clone();
            assert!(passes(&gate, &detach), "{session}");
            asked(&mut gate, &detach, &json!({}));
            assert!(!passes(&gate, &detach), "{session}");
        }
    }

    #[test]
    fn a_dialog_names_the_thread_by_its_newest_title_and_folder() {
        let mut gate = gate();
        let shown = gate.threads.shown("mine");
        assert!(shown.contains("without a title"), "{shown}");
        assert!(shown.contains(&at("a")), "{shown}");
        let mut named = info("mine", &at("a"));
        named["title"] = json!("Fix\n\nthe build");
        hear(
            &mut gate,
            &json!({"type":"sessions_changed","sessions":[named]}),
        );
        let shown = gate.threads.shown("mine");
        assert!(shown.contains("│ Fix\n│ \n│ the build\n"), "{shown}");
        assert!(shown.ends_with(&format!("│ {}", at("a"))), "{shown}");
    }

    #[test]
    fn a_dialog_tells_threads_that_look_the_same_apart() {
        let mut gate = gate();
        let alone = gate.threads.shown("mine");
        let mut list = |sessions: Value| {
            let changed = json!({"type":"sessions_changed","sessions":sessions});
            hear(&mut gate, &changed);
            (gate.threads.shown("mine"), gate.threads.shown("twin"))
        };
        // Two new threads of one folder have no title yet.
        let (mine, twin) = list(json!([info("twin", &at("a"))]));
        assert_ne!(mine, twin);
        assert!(mine.starts_with(&alone), "{mine}");
        assert!(mine.ends_with("│ mine") && twin.ends_with("│ twin"));
        // Titles that look the same where they are cut are no better.
        let long = |end: &str| format!("{}{end}{}", "x".repeat(5000), "x".repeat(5000));
        let titled = |id: &str, title: &str| {
            let mut info = info(id, &at("a"));
            info["title"] = json!(title);
            info
        };
        let both = json!([titled("mine", &long("a")), titled("twin", &long("b"))]);
        let (mine, twin) = list(both);
        assert_ne!(mine, twin);
        let (mine, _) = list(json!([titled("twin", "another")]));
        assert!(!mine.contains("Other threads"), "{mine}");
    }

    #[test]
    fn a_network_folder_is_listed_on_windows_only_if_it_is_known() {
        let picked = Arc::new(Picked::default());
        let mut threads = Threads::new(picked.clone());
        threads.windows = true;
        let network = [
            r"\\evil\share",
            "//evil/share",
            r"/\evil\share",
            r"\\?\UNC\evil\share",
            r"\\?\unc\evil\share",
            "//?/UNC/evil/share",
            r"\\.\UNC\evil\share",
            r"\\.\pipe\x",
            r"\\.\C:\x",
            r"\\?\GLOBALROOT\Device\Mup\evil\share",
            r"\\evil\C:\x",
        ];
        for folder in network {
            assert!(threads.chats(folder).is_err(), "{folder}");
        }
        for folder in ["/", r"C:\gone", "c:/gone/", r"\\?\C:\gone", r"C:\"] {
            assert!(threads.chats(folder).is_ok(), "{folder}");
        }
        for folder in ["", "gone", "C:gone", "C:", r"\gone", "/gone"] {
            assert!(threads.chats(folder).is_err(), "{folder}");
        }
        // Named by the server, or picked, in either spelling.
        threads.session(&info("s", r"\\evil\share"));
        assert!(threads.chats("//evil/share/").is_ok());
        assert!(threads.chats(r"\\evil\other").is_err());
        picked.add(r"\\picked\share".into());
        assert!(threads.chats(r"\\picked\share").is_ok());

        // Elsewhere two slashes are one.
        threads.windows = false;
        assert!(threads.chats("//a/b").is_ok());
        assert!(threads.chats(r"\\a\b").is_err());
    }

    #[test]
    fn a_thread_left_or_gone_is_used_no_more() {
        let mut gate = gate();
        let detach = uses("mine")[0].clone();
        let refused = json!({"type":"error","id":3,"code":"busy","message":""});
        let Verdict::Pass(sent) = gate.check(&detach.to_string(), Reach::Later, Instant::now())
        else {
            panic!("refused");
        };
        gate.sent(&sent);
        hear(&mut gate, &refused);
        assert!(passes(&gate, &detach));
        asked(&mut gate, &detach, &json!({}));
        assert!(!passes(&gate, &detach));

        // Left, it may be opened again; gone, it may not.
        let again = open(json!({"session_id":"mine","cwd":at("a")}));
        asked(
            &mut gate,
            &again,
            &json!({"session":info("mine", &at("a"))}),
        );
        assert!(passes(&gate, &detach));
        let gone = json!({"type":"sessions_changed","sessions":[],"removed":["mine",3]});
        hear(&mut gate, &gone);
        assert!(!passes(&gate, &detach));
        assert!(!passes(&gate, &again));
        // Its chat is stored still.
        let chat = open(json!({"chat_id":"chat-mine","cwd":at("a")}));
        assert!(passes(&gate, &chat));
    }

    #[test]
    fn chats_are_listed_of_any_whole_path_and_commands_of_a_known_folder() {
        let gate = gate();
        let chats = |folder: &str, scope: &str| json!({"id":3,"type":"chats.list","cwd":folder,"scope":scope});
        for scope in ["here", "all"] {
            assert!(passes(&gate, &chats(&at("b"), scope)));
            assert!(passes(&gate, &chats("/", scope)));
            // Also one that no thread has any more.
            assert!(passes(&gate, &chats(&at("gone"), scope)));
            for folder in ["", "..", "a", "~", "./a"] {
                assert!(!passes(&gate, &chats(folder, scope)), "{folder}");
            }
        }
        // The smoke run asks for them too.
        let line = chats("/", "all").to_string();
        for reach in [Reach::Page, Reach::Smoke] {
            let verdict = gate.check(&line, reach, Instant::now());
            assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
        }
        let wrong = chats(&at("b"), "everywhere").to_string();
        assert_eq!(check(&gate, &wrong), Err(ErrorCode::BadRequest));

        for (session, folder, ok) in [
            (None, at("b"), true),
            (Some("mine"), at("a"), true),
            (Some("mine"), at("b"), true),
            (Some("mine"), at("evil"), false),
            (Some("other"), at("b"), false),
            (Some("nope"), at("a"), false),
            (None, at("evil"), false),
            (None, "/".into(), false),
            (None, String::new(), false),
        ] {
            let list = json!({"id":3,"type":"commands.list","session_id":session,"cwd":folder});
            assert_eq!(passes(&gate, &list), ok, "{list}");
            // Run there too: on the home screen without a thread.
            let run = json!({"id":3,"type":"command.run","session_id":session,"cwd":folder,
                             "name":"resume","args":""});
            assert_eq!(passes(&gate, &run), ok, "{run}");
        }
    }

    #[test]
    fn a_folder_is_the_same_without_its_last_separators_only() {
        for (folder, same) in [
            ("/a/b", Some("/a/b")),
            ("/a/b//", Some("/a/b")),
            ("/", Some("/")),
            ("//", Some("/")),
            ("/a/../b", Some("/a/../b")),
            (r"/a\", Some(r"/a\")),
            ("a", None),
            ("./a", None),
            ("~", None),
            ("", None),
        ] {
            assert_eq!(same_folder(folder, false).as_deref(), same, "{folder}");
        }
        for (folder, same) in [
            (r"C:\a\b", Some(r"C:\a\b")),
            (r"C:\a\b\", Some(r"C:\a\b")),
            ("C:/a/b/", Some(r"C:\a\b")),
            (r"C:\", Some(r"C:\")),
            ("C:/", Some(r"C:\")),
            (r"C:\a\..\b", Some(r"C:\a\..\b")),
            (r"c:\A", Some(r"c:\A")),
            (r"\\host\share\", Some(r"\\host\share")),
            ("//host/share", Some(r"\\host\share")),
            (r"\\?\C:\a\", Some(r"\\?\C:\a")),
            (r"\\?\C:\a/b", Some(r"\\?\C:\a/b")),
            // The drive's current folder, and the current drive's.
            ("C:", None),
            ("C:a", None),
            (r"\a", None),
            ("/a", None),
            ("/", None),
            (r"\\", None),
            ("é:\\a", None),
            ("", None),
        ] {
            assert_eq!(same_folder(folder, true).as_deref(), same, "{folder}");
        }
        assert_eq!(same_folder(&"/".repeat(MAX_FOLDER + 1), false), None);
    }

    #[test]
    fn what_is_kept_is_bounded_and_the_newest_stays() {
        let mut named = Named::default();
        for n in 0..5 * MAX_NAMED {
            named.add(&n.to_string(), "/a");
            assert!(named.new.len() + named.old.len() <= 2 * MAX_NAMED);
        }
        assert!(!named.has("0"));
        assert!(named.has(&(4 * MAX_NAMED).to_string()));
        assert!(named.has(&(5 * MAX_NAMED - 1).to_string()));

        // A list has its newest first.
        let mut threads = Threads::new(Arc::default());
        let chats: Vec<Value> = (0..3 * MAX_NAMED)
            .map(|n| json!({"id":n.to_string(),"cwd":"/a"}))
            .collect();
        threads.listed(&json!(chats), Threads::chat);
        assert!(threads.chats.has("0"));
        assert!(!threads.chats.has(&(3 * MAX_NAMED - 1).to_string()));

        // No id or folder of any length.
        threads.session(&json!({"session_id":"x".repeat(MAX_ID + 1),"cwd":"/a"}));
        threads.session(&json!({"session_id":"s","cwd":at(&"x".repeat(MAX_FOLDER))}));
        assert_eq!(threads.sessions.new.len(), 1);
        assert_eq!(threads.sessions.get("s"), Some(""));
    }

    fn send(more: Value) -> String {
        let mut request = json!({"id":3,"type":"session.send","session_id":"mine","text":"hi"});
        for (field, value) in more.as_object().unwrap() {
            request[field] = value.clone();
        }
        request.to_string()
    }

    fn image(kind: &str, data: &str) -> Value {
        json!({"kind":"image","media_type":kind,"data":data})
    }

    #[test]
    fn a_message_takes_ten_images_of_four_types_and_the_server_s_size() {
        let gate = gate();
        let images = |images: Vec<Value>| check(&gate, &send(json!({"attachments":images})));
        for kind in IMAGE_TYPES {
            assert!(images(vec![image(kind, "aGk=")]).is_ok(), "{kind}");
        }
        assert!(images(vec![]).is_ok());
        let png = || image("image/png", "aGk=");
        assert!(images(vec![png(); MAX_IMAGES]).is_ok());
        let most = "A".repeat(MAX_IMAGE_BYTES);
        assert!(images(vec![image("image/png", &most)]).is_ok());
        for wrong in [
            vec![png(); MAX_IMAGES + 1],
            vec![png(), image("image/svg+xml", "aGk=")],
            vec![image("IMAGE/PNG", "aGk=")],
            vec![image("image/png ", "aGk=")],
            vec![image("", "aGk=")],
            vec![image("image/png", "")],
            vec![image("image/png", "====")],
            vec![image("image/png", "a===")],
            vec![image("image/png", "aGk")],
            vec![image("image/png", "aG=k")],
            vec![image("image/png", "aG\nk")],
            vec![image("image/png", "aé+")],
            vec![image("image/png", "data:image/png;base64,aGk=")],
            vec![image("image/png", &format!("{most}AAAA"))],
            vec![json!({"kind":"file","path":"/etc/passwd"})],
            vec![json!({"kind":"image","media_type":"image/png","path":"/etc/passwd"})],
            vec![json!("aGk=")],
        ] {
            let what = format!("{wrong:?}");
            assert_eq!(images(wrong), Err(ErrorCode::BadRequest), "{what:.200}");
        }
        // Only what an image has goes on.
        let mut named = png();
        named["path"] = json!("/etc/passwd");
        let written = images(vec![named]).unwrap();
        assert_eq!(written["attachments"], json!([png()]));
    }

    #[test]
    fn a_message_has_a_short_id_and_may_steer() {
        let gate = gate();
        let longest = "x".repeat(MAX_SEND_ID);
        for (more, code) in [
            (json!({"send_id":"w1-1"}), None),
            (json!({"send_id":longest}), None),
            (json!({"steer":false}), None),
            (json!({"send_id":""}), Some(ErrorCode::BadRequest)),
            (
                json!({"send_id":format!("{longest}x")}),
                Some(ErrorCode::BadRequest),
            ),
            // Bytes, as the server counts.
            (
                json!({"send_id":"é".repeat(65)}),
                Some(ErrorCode::BadRequest),
            ),
            (json!({"send_id":7}), Some(ErrorCode::BadRequest)),
            (json!({"text":["hi"]}), Some(ErrorCode::BadRequest)),
            (json!({"steer":true}), None),
            (json!({"steer":"true"}), Some(ErrorCode::BadRequest)),
        ] {
            assert_eq!(check(&gate, &send(more.clone())).err(), code, "{more}");
        }
        // Into a thread this window did not open, no more than any other.
        let other =
            r#"{"id":3,"type":"session.send","session_id":"other","text":"a","steer":true}"#;
        assert_eq!(check(&gate, other), Err(ErrorCode::Forbidden));
        let twice =
            r#"{"id":3,"type":"session.send","session_id":"mine","session_id":"other","text":"a"}"#;
        assert_eq!(check(&gate, twice), Err(ErrorCode::Forbidden));
    }

    #[test]
    fn a_queued_message_takes_the_known_changes_only() {
        let gate = gate();
        let queue = |op: Value| {
            let request = json!({"id":3,"type":"session.queue","session_id":"mine","item":"q1",
                                 "rev":1,"op":op});
            check(&gate, &request.to_string()).err()
        };
        for op in [
            json!({"kind":"edit","text":"new"}),
            json!({"kind":"withdraw"}),
            json!({"kind":"move","to":0}),
            json!({"kind":"send_now"}),
            json!({"kind":"get"}),
        ] {
            assert_eq!(queue(op.clone()), None, "{op}");
        }
        for op in [
            json!({"kind":"steer"}),
            json!({"kind":"move","to":-1}),
            json!({"kind":"edit"}),
            json!("withdraw"),
            json!({}),
        ] {
            assert_eq!(queue(op.clone()), Some(ErrorCode::BadRequest), "{op}");
        }
    }

    #[test]
    fn the_page_reads_threads_and_writes_to_its_own() {
        let gate = gate();
        let on = |request: &Value| {
            let verdict = gate.check(&request.to_string(), Reach::Page, Instant::now());
            matches!(verdict, Verdict::Pass(_))
        };
        for request in [
            json!({"id":3,"type":"sessions.list"}),
            json!({"id":3,"type":"view.resync","view":"git/branch#w1"}),
            json!({"id":3,"type":"chats.list","cwd":at("a"),"scope":"all"}),
            json!({"id":3,"type":"commands.list","cwd":at("a")}),
            open(json!({"session_id":"mine","cwd":at("a")})),
        ] {
            assert!(on(&request), "{request}");
        }
        for request in uses("mine") {
            assert!(on(&request), "{request}");
        }
        for request in ["other", "chat-mine", "nope", ""]
            .iter()
            .flat_map(|s| uses(s))
        {
            assert!(!on(&request), "{request}");
        }
    }
}

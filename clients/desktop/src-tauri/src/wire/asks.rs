//! What waits for the user's answer on a link, as the core reads it
//! on its way to the page: the asks in the logs of the threads the window
//! follows (`thread.approval_needed`, `thread.question`) and the prompts in
//! its tree (`Prompt` nodes). With them what a system dialog says of a
//! thread: its title, folder and mode.
//!
//! Only an ask or a prompt the server sent on this link may be answered,
//! and not in its first second, so a click or key meant for something else
//! never answers it. An ask behind
//! another comes up only when the one in front goes, and its second starts
//! then. Whether it is still open is the server's to say.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::dialogs::GUARD;
use crate::wire::accounts::Accounts;
use crate::wire::commands::PluginCommands;
use crate::wire::modes::Modes;
use crate::wire::pb::{self, Value, kind};
use crate::wire::settings::Settings;

/// The most asks a thread keeps, and the most prompts and titles kept:
/// past that the oldest go, and an answer to one of them is refused.
const MOST: usize = 1024;

/// Where the server's streams come from (gateway.toml): their items are
/// `ServerEvent`s, in the `ok` of a `Reply` (`ok` = 1).
const GATEWAY: &str = "/gateway/main";

/// Where the lists of accounts come from (accounts.toml).
const ACCOUNTS: &str = "/svc/accounts";

/// The log entries that open, and that close, an ask (thread.toml).
const ASKS: [&str; 2] = ["thread.approval_needed", "thread.question"];
const ANSWERS: [&str; 3] = [
    "thread.approval",
    "thread.answer",
    "thread.approval_cancelled",
];
const CLOSED: &str = "thread.closed";

/// The state tree's node types read here (tree.toml), and the number of
/// the property each is read for: a prompt's `question` and `choices`, a
/// thread's `title`, `status`, `mode`, the catalog's `commands` and
/// `settings`. A prompt's `choices_detail` are encoded `AskChoice`s (id = 1,
/// label = 2, detail = 3). `Value.raw` is 6, `Value.text` is 5, `Value.items` 9 (a
/// `ValueList`: items = 1).
const PROMPT: &str = "Prompt";
const CATALOG: &str = "Catalog";
const THREAD: &str = "Thread";
const QUESTION: u64 = 1;
const CHOICES: u64 = 2;
const CHOICES_DETAIL: u64 = 9;
const VALUE_BYTES: u64 = 6;
const TITLE: u64 = 1;
const STATUS: u64 = 2;
const MODE: u64 = 18;
const BUSY: u64 = 22;
const COMMANDS: u64 = 1;
const SETTINGS: u64 = 2;
const ACTIONS: u64 = 3;
const MODEL: &str = "Model";
const OPTIONS: u64 = 3;

/// Said when the answer is to nothing heard of, or no more.
pub const GONE: &str = "nothing waits for this answer: it was answered or withdrawn";
/// Said when the answer came too soon.
pub const EARLY: &str = "it came up less than a second ago: read it, then answer again";

#[derive(Debug, Default)]
pub struct Asks {
    /// By the thread's address.
    threads: HashMap<String, Thread>,
    /// By the prompt's address.
    prompts: HashMap<String, Prompt>,
    /// Each thread's title, by its address.
    titles: HashMap<String, String>,
    /// The mode the tree says each thread is in, by address: also of one
    /// whose log this window does not follow, or that another client moved
    /// to another backend.
    in_mode: HashMap<String, String>,
    /// What the modes of the listed models allow.
    modes: Modes,
    /// The threads the tree says run a turn or wait for an answer, and
    /// those it says are busy: also one whose subagent works on.
    working: HashSet<String>,
    busy: HashSet<String>,
    /// The key actions of plugins the catalog lists.
    actions: crate::wire::commands::PluginActions,
    /// The settings it lists.
    settings: Settings,
    /// The commands of plugins it lists.
    commands: PluginCommands,
    /// The accounts the server listed last.
    accounts: Accounts,
}

#[derive(Debug, Default)]
struct Thread {
    /// The open asks by id, oldest first: the first is the one in front.
    open: Vec<String>,
    /// Each ask heard of, by id. A log sent again from its start keeps
    /// them: what it has again is not new.
    heard: HashMap<String, Asked>,
    /// As its log says: where it runs, and the mode it is in.
    folder: String,
    mode: String,
    /// The login it runs on, as its log says: its coding agent, or an
    /// account of it.
    backend: String,
}

/// An ask: when it came up, and for an approval what it would run.
#[derive(Debug)]
pub struct Asked {
    shown: Instant,
    pub tool: String,
    /// The tool's input, as JSON.
    pub input: String,
}

#[derive(Debug)]
pub struct Prompt {
    shown: Instant,
    pub question: String,
    /// The answers it takes; empty: any words. None until the server said.
    pub choices: Option<Vec<String>>,
    /// The server's words for a choice, by its id.
    pub words: HashMap<String, String>,
}

impl Thread {
    fn front(&self) -> Option<&str> {
        self.open.first().map(String::as_str)
    }

    fn entry(&mut self, kind: &str, payload: &[u8], now: Instant) {
        let text = |n| pb::text_at(payload, n).unwrap_or_default().to_owned();
        match kind {
            CLOSED => self.open.clear(),
            // thread.created: backend = 2, cwd = 4, mode = 10.
            "thread.created" => {
                (self.backend, self.folder, self.mode) = (text(2), text(4), text(10));
            }
            // thread.backend_swapped: backend = 1, mode = 4.
            "thread.backend_swapped" => (self.backend, self.mode) = (text(1), text(4)),
            // thread.route_changed: route = 1 (backend = 1, account = 3),
            // mode = 5. A new model alone need not name the mode.
            "thread.route_changed" => {
                let to = pb::bytes_at(payload, 1).unwrap_or_default();
                let part = |n| pb::text_at(to, n).unwrap_or_default();
                // As the ids of the accounts service are.
                let to = match part(3) {
                    "" => part(1).to_owned(),
                    account => format!("{}.{account}", part(1)),
                };
                let mode = text(5);
                if to != self.backend || !mode.is_empty() {
                    self.mode = mode;
                }
                self.backend = to;
            }
            // thread.session_started: cwd = 3, mode = 4.
            "thread.session_started" => (self.folder, self.mode) = (text(3), text(4)),
            "thread.mode_changed" => self.mode = text(1),
            _ => {}
        }
        let Ok(id) = pb::text_at(payload, 1) else {
            return;
        };
        if ASKS.contains(&kind) {
            if !self.open.iter().any(|open| open == id) {
                self.open.push(id.to_owned());
            }
            // thread.approval_needed: tool = 2, input_json = 3.
            let asked = || Asked {
                shown: now,
                tool: text(2),
                input: text(3),
            };
            self.heard.entry(id.to_owned()).or_insert_with(asked);
        } else if ANSWERS.contains(&kind) {
            self.open.retain(|open| open != id);
        }
    }

    /// The ask in front changed: its first second starts now, so the second
    /// half of a double press does not answer it.
    fn note_front(&mut self, before: Option<&str>, now: Instant) {
        if let Some(front) = self.open.first()
            && Some(front.as_str()) != before
            && let Some(asked) = self.heard.get_mut(front)
        {
            asked.shown = asked.shown.max(now);
        }
    }

    fn bound(&mut self) {
        if self.heard.len() > MOST {
            let open = &self.open;
            self.heard.retain(|id, _| open.contains(id));
        }
    }
}

impl Asks {
    /// Learns from an envelope of the server's. The threads it says have
    /// left the mode without approvals.
    pub fn heard(&mut self, env: &pb::Envelope<'_>, now: Instant) -> Vec<String> {
        let mut left = Vec::new();
        if env.kind == kind::REPLY && env.from.ends_with(ACCOUNTS) {
            self.accounts.hear(env.payload);
            return left;
        }
        if env.kind != kind::STREAM_CHUNK || !env.from.ends_with(GATEWAY) {
            return left;
        }
        let Ok(event) = pb::bytes_at(env.payload, 1).and_then(pb::fields) else {
            return left;
        };
        for (field, value) in event {
            match (field, value) {
                (2, Value::Bytes(tree)) => left.extend(self.tree(tree, now)),
                (4, Value::Bytes(log)) => left.extend(self.log(log, now)),
                _ => {}
            }
        }
        left
    }

    /// A `LogBatch`: thread = 1, entries = 2 (each a `LogEntry`: kind = 6,
    /// payload = 8), reset = 4.
    fn log(&mut self, batch: &[u8], now: Instant) -> Option<String> {
        let (Ok(address), Ok(entries)) = (pb::text_at(batch, 1), pb::fields(batch)) else {
            return None;
        };
        if self.threads.len() >= MOST && !self.threads.contains_key(address) {
            self.threads.retain(|_, t| !t.open.is_empty());
        }
        let was = self.without_approvals(address);
        let thread = self.threads.entry(address.to_owned()).or_default();
        // Taken first: an ask in front before a log sent again from #1 is
        // not new when it is in front again.
        let before = thread.front().map(str::to_owned);
        // From #1 again: what is open is told again.
        if pb::uint_at(batch, 4).unwrap_or_default() != 0 {
            thread.open.clear();
        }
        for (field, value) in entries {
            let (2, Value::Bytes(entry)) = (field, value) else {
                continue;
            };
            if let (Ok(kind), Ok(payload)) = (pb::text_at(entry, 6), pb::bytes_at(entry, 8)) {
                thread.entry(kind, payload, now);
            }
        }
        thread.note_front(before.as_deref(), now);
        thread.bound();
        (was && !self.without_approvals(address)).then(|| address.to_owned())
    }

    /// A `TreeBatch`: deltas = 4, each a `Delta` with set = 1 (`PropDelta`:
    /// node = 1, node_type = 2, prop = 3, value = 4) or removed = 2
    /// (`Removed`: node = 1, node_type = 2). The threads that have left the
    /// mode without approvals.
    fn tree(&mut self, batch: &[u8], now: Instant) -> Vec<String> {
        let mut left = Vec::new();
        let Ok(fields) = pb::fields(batch) else {
            return left;
        };
        for (field, value) in fields {
            let (4, Value::Bytes(delta)) = (field, value) else {
                continue;
            };
            let Ok(delta) = pb::fields(delta) else {
                continue;
            };
            for (change, value) in delta {
                let Value::Bytes(node) = value else { continue };
                let (Ok(address), Ok(node_type)) = (pb::text_at(node, 1), pb::text_at(node, 2))
                else {
                    continue;
                };
                let prop = pb::uint_at(node, 3).unwrap_or_default();
                let text = || {
                    let value = pb::bytes_at(node, 4).unwrap_or_default();
                    pb::text_at(value, 5).unwrap_or_default().to_owned()
                };
                match (change, node_type) {
                    (1, PROMPT) => {
                        let prompt = self.prompt(address, now);
                        if prop == QUESTION {
                            prompt.question = text();
                        } else if prop == CHOICES {
                            prompt.choices = pb::bytes_at(node, 4).and_then(texts).ok();
                        } else if prop == CHOICES_DETAIL {
                            prompt.words =
                                pb::bytes_at(node, 4).and_then(words).unwrap_or_default();
                        }
                    }
                    (1, THREAD) if prop == TITLE => {
                        if self.titles.len() >= MOST {
                            self.titles.clear();
                        }
                        self.titles.insert(address.to_owned(), text());
                    }
                    (1, THREAD) if prop == STATUS => {
                        if matches!(text().as_str(), "running" | "waiting") {
                            self.working.insert(address.to_owned());
                        } else {
                            self.working.remove(address);
                        }
                    }
                    // `Value.flag` is 1.
                    (1, THREAD) if prop == BUSY => {
                        let value = pb::bytes_at(node, 4).unwrap_or_default();
                        if pb::uint_at(value, 1).unwrap_or_default() != 0 {
                            self.busy.insert(address.to_owned());
                        } else {
                            self.busy.remove(address);
                        }
                    }
                    (1, THREAD) if prop == MODE => {
                        let was = self.without_approvals(address);
                        if self.in_mode.len() >= MOST && !self.in_mode.contains_key(address) {
                            self.in_mode.clear();
                        }
                        self.in_mode.insert(address.to_owned(), text());
                        if was && !self.without_approvals(address) {
                            left.push(address.to_owned());
                        }
                    }
                    (1, MODEL) if prop == OPTIONS => {
                        (self.modes).hear(address, pb::bytes_at(node, 4).unwrap_or_default());
                    }
                    (2, MODEL) => self.modes.forget(address),
                    (1, CATALOG) if prop == COMMANDS => {
                        (self.commands).hear(pb::bytes_at(node, 4).unwrap_or_default());
                    }
                    (1, CATALOG) if prop == SETTINGS => {
                        (self.settings).hear(pb::bytes_at(node, 4).unwrap_or_default());
                    }
                    (1, CATALOG) if prop == ACTIONS => {
                        (self.actions).hear(pb::bytes_at(node, 4).unwrap_or_default());
                    }
                    (2, CATALOG) => {
                        self.settings.clear();
                        self.commands.clear();
                        self.actions.clear();
                    }
                    (2, PROMPT) => {
                        self.prompts.remove(address);
                    }
                    (2, THREAD) => {
                        self.titles.remove(address);
                        self.in_mode.remove(address);
                        self.working.remove(address);
                        self.busy.remove(address);
                    }
                    _ => {}
                }
            }
        }
        left
    }

    fn prompt(&mut self, address: &str, now: Instant) -> &mut Prompt {
        if self.prompts.len() >= MOST
            && !self.prompts.contains_key(address)
            && let Some(oldest) = (self.prompts.iter())
                .min_by_key(|(_, prompt)| prompt.shown)
                .map(|(address, _)| address.clone())
        {
            self.prompts.remove(&oldest);
        }
        let prompt = || Prompt {
            shown: now,
            question: String::new(),
            choices: None,
            words: HashMap::new(),
        };
        self.prompts
            .entry(address.to_owned())
            .or_insert_with(prompt)
    }

    /// Ask `request` of `thread`, if it may be answered now. A subagent's
    /// ask is in its own log (`<thread>/agent/<id>`, in a workflow
    /// `<thread>/workflow/<id>/agent/<id>`), but the thread takes the answer.
    pub fn ask(&self, thread: &str, request: &str, now: Instant) -> Result<&Asked, &'static str> {
        let within = |log: &str| {
            log.strip_prefix(thread).is_some_and(|below| {
                below.is_empty() || below.starts_with("/agent/") || below.starts_with("/workflow/")
            })
        };
        let asked = (self.threads.iter())
            .filter(|(log, t)| within(log) && t.open.iter().any(|id| id == request))
            .filter_map(|(_, t)| t.heard.get(request))
            .max_by_key(|asked| asked.shown)
            .ok_or(GONE)?;
        guard(asked.shown, now).map(|()| asked)
    }

    /// The prompt at `address`, if it may be answered now.
    pub fn prompt_open(&self, address: &str, now: Instant) -> Result<&Prompt, &'static str> {
        match self.prompts.get(address) {
            Some(prompt) => guard(prompt.shown, now).map(|()| prompt),
            None => Err(GONE),
        }
    }

    /// Whether `thread` runs without approvals, as its log or the tree says.
    /// The two come apart for a moment: either is enough to ask the user.
    pub fn without_approvals(&self, thread: &str) -> bool {
        let told = self.threads.get(thread).map(|t| &t.mode);
        (told.into_iter().chain(self.in_mode.get(thread))).any(|mode| self.modes.bypass(mode))
    }

    pub fn modes(&self) -> &Modes {
        &self.modes
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn actions(&self) -> &crate::wire::commands::PluginActions {
        &self.actions
    }

    pub fn commands(&self) -> &PluginCommands {
        &self.commands
    }

    /// The threads that run a turn, wait for an answer or have a subagent at
    /// work, by address.
    pub fn working(&self) -> Vec<&str> {
        let mut all: Vec<&str> = (self.working.union(&self.busy).map(String::as_str)).collect();
        all.sort_unstable();
        all
    }

    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// The login `thread` is on, as its log says; empty when it did not.
    pub fn login(&self, thread: &str) -> &str {
        self.threads.get(thread).map_or("", |t| t.backend.as_str())
    }

    /// The coding agent `thread` runs on; empty when its log did not say.
    /// An account's id (`claude.k7fm2q9x`) is its agent's: the catalog lists
    /// no accounts, and no pick there changes one.
    pub fn backend(&self, thread: &str) -> &str {
        let id = self.login(thread);
        id.split_once('.').map_or(id, |(agent, _)| agent)
    }

    /// What a dialog calls `thread`: its title, else its address, and its
    /// folder when its log names one.
    pub fn named<'a>(&'a self, thread: &'a str) -> (&'a str, &'a str) {
        let title = self.titles.get(thread).map(String::as_str);
        let title = title.filter(|t| !t.trim().is_empty()).unwrap_or(thread);
        let folder = self.threads.get(thread).map(|t| t.folder.as_str());
        (title, folder.unwrap_or_default())
    }
}

/// The texts of a list `Value`. One that is no list, or holds anything else,
/// is unreadable: it must not pass for an empty one.
fn texts(value: &[u8]) -> Result<Vec<String>, pb::Bad> {
    let (mut out, mut list) = (Vec::new(), false);
    for (field, value) in pb::fields(value)? {
        let (9, Value::Bytes(items)) = (field, value) else {
            return Err(pb::Bad("not a list"));
        };
        list = true;
        for (field, item) in pb::fields(items)? {
            let (1, Value::Bytes(item)) = (field, item) else {
                return Err(pb::Bad("not a list of values"));
            };
            let fields = pb::fields(item)?;
            let [(5, Value::Bytes(_))] = fields[..] else {
                return Err(pb::Bad("not a text"));
            };
            out.push(pb::text_at(item, 5)?.to_owned());
        }
    }
    if list {
        Ok(out)
    } else {
        Err(pb::Bad("no list"))
    }
}

/// The label and detail of each `AskChoice` in a list `Value`, by its id.
fn words(value: &[u8]) -> Result<HashMap<String, String>, pb::Bad> {
    let mut out = HashMap::new();
    for (field, item) in pb::fields(pb::bytes_at(value, 9)?)? {
        let (1, Value::Bytes(item)) = (field, item) else {
            return Err(pb::Bad("not a list of values"));
        };
        let choice = pb::bytes_at(item, VALUE_BYTES)?;
        let text = |n| pb::text_at(choice, n);
        let said = format!("{}  {}", text(2)?, text(3)?);
        out.insert(text(1)?.to_owned(), said.trim_end().to_owned());
    }
    Ok(out)
}

fn guard(shown: Instant, now: Instant) -> Result<(), &'static str> {
    if now.saturating_duration_since(shown) < GUARD {
        return Err(EARLY);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;
    use crate::wire::pb::{Out, encode, envelope, put_bytes, put_uint};

    pub const NODE: &str = "h7://ann/box";
    pub const THREAD: &str = "h7://ann/box/thread/7";

    /// A gateway stream item of the server's, as the page gets it.
    pub fn item(field: u64, body: &[u8]) -> Vec<u8> {
        let mut event = Vec::new();
        put_bytes(&mut event, field, body);
        let mut reply = Vec::new();
        put_bytes(&mut reply, 1, &event);
        encode(&Out {
            ver: 1,
            kind: kind::STREAM_CHUNK,
            id: &[2; 16],
            from: &format!("{NODE}{GATEWAY}"),
            to: "h7://ann/box/client/desktop",
            cause: &[3; 16],
            payload: &reply,
        })
    }

    /// A `LogBatch` of `thread` with entries of (kind, request id).
    pub fn log(thread: &str, entries: &[(&str, &str)], reset: bool) -> Vec<u8> {
        let mut batch = Vec::new();
        put_bytes(&mut batch, 1, thread.as_bytes());
        for (kind, id) in entries {
            let mut payload = Vec::new();
            put_bytes(&mut payload, 1, id.as_bytes());
            let mut entry = Vec::new();
            put_bytes(&mut entry, 6, kind.as_bytes());
            put_bytes(&mut entry, 8, &payload);
            put_bytes(&mut batch, 2, &entry);
        }
        put_uint(&mut batch, 4, u64::from(reset));
        item(4, &batch)
    }

    /// A `LogBatch` of `thread` with one entry of `kind`, its payload's
    /// string fields by number.
    pub fn entry(thread: &str, kind: &str, fields: &[(u64, &str)]) -> Vec<u8> {
        let mut payload = Vec::new();
        for (n, v) in fields {
            put_bytes(&mut payload, *n, v.as_bytes());
        }
        let mut entry = Vec::new();
        put_bytes(&mut entry, 6, kind.as_bytes());
        put_bytes(&mut entry, 8, &payload);
        let mut batch = Vec::new();
        put_bytes(&mut batch, 1, thread.as_bytes());
        put_bytes(&mut batch, 2, &entry);
        item(4, &batch)
    }

    /// A `TreeBatch` that sets (`1`) or removes (`2`) a node.
    pub fn tree(change: u64, address: &str, node_type: &str) -> Vec<u8> {
        let mut node = Vec::new();
        put_bytes(&mut node, 1, address.as_bytes());
        put_bytes(&mut node, 2, node_type.as_bytes());
        let mut delta = Vec::new();
        put_bytes(&mut delta, change, &node);
        let mut batch = Vec::new();
        put_bytes(&mut batch, 4, &delta);
        item(2, &batch)
    }

    /// A `TreeBatch` that sets text property `prop` of a node.
    pub fn tree_text(address: &str, node_type: &str, prop: u64, text: &str) -> Vec<u8> {
        let mut value = Vec::new();
        put_bytes(&mut value, 5, text.as_bytes());
        tree_value(address, node_type, prop, &value)
    }

    /// The same of any `Value`.
    pub fn tree_value(address: &str, node_type: &str, prop: u64, value: &[u8]) -> Vec<u8> {
        let mut node = Vec::new();
        put_bytes(&mut node, 1, address.as_bytes());
        put_bytes(&mut node, 2, node_type.as_bytes());
        put_uint(&mut node, 3, prop);
        put_bytes(&mut node, 4, value);
        let mut delta = Vec::new();
        put_bytes(&mut delta, 1, &node);
        let mut batch = Vec::new();
        put_bytes(&mut batch, 4, &delta);
        item(2, &batch)
    }

    /// A `TreeBatch` that sets the choices of the prompt at `address`.
    pub fn choices(address: &str, choices: &[&str]) -> Vec<u8> {
        let mut list = Vec::new();
        for choice in choices {
            let mut value = Vec::new();
            put_bytes(&mut value, 5, choice.as_bytes());
            put_bytes(&mut list, 1, &value);
        }
        // Written out: `put_bytes` leaves out an empty list.
        let mut value = vec![(9 << 3) | 2, u8::try_from(list.len()).unwrap()];
        value.extend(list);
        tree_value(address, PROMPT, CHOICES, &value)
    }

    /// One that sets its `choices_detail`: id, label and detail of each.
    pub fn details(address: &str, choices: &[(&str, &str, &str)]) -> Vec<u8> {
        let mut list = Vec::new();
        for (id, label, detail) in choices {
            let mut choice = Vec::new();
            for (n, text) in [(1, id), (2, label), (3, detail)] {
                put_bytes(&mut choice, n, text.as_bytes());
            }
            let mut value = Vec::new();
            put_bytes(&mut value, VALUE_BYTES, &choice);
            put_bytes(&mut list, 1, &value);
        }
        let mut value = Vec::new();
        put_bytes(&mut value, 9, &list);
        tree_value(address, PROMPT, CHOICES_DETAIL, &value)
    }

    pub fn hear(asks: &mut Asks, bytes: &[u8], now: Instant) {
        asks.heard(&envelope(bytes).unwrap(), now);
    }

    const LATER: Duration = Duration::from_millis(1000);
    const SOON: Duration = Duration::from_millis(999);

    #[test]
    fn an_ask_is_answered_only_after_its_first_second() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let opened = log(THREAD, &[("thread.approval_needed", "r1")], false);
        hear(&mut asks, &opened, t0);
        assert_eq!(asks.ask(THREAD, "r1", t0 + SOON).map(|_| ()), Err(EARLY));
        assert_eq!(asks.ask(THREAD, "r1", t0 + LATER).map(|_| ()), Ok(()));
        // Not of another thread, nor another ask.
        let other = "h7://ann/box/thread/8";
        assert_eq!(asks.ask(other, "r1", t0 + LATER).map(|_| ()), Err(GONE));
        assert_eq!(asks.ask(THREAD, "r2", t0 + LATER).map(|_| ()), Err(GONE));
    }

    #[test]
    fn an_ask_answered_or_withdrawn_or_of_a_closed_thread_is_gone() {
        for end in [
            "thread.approval",
            "thread.answer",
            "thread.approval_cancelled",
        ] {
            let (mut asks, t0) = (Asks::default(), Instant::now());
            let both = [("thread.question", "r1"), (end, "r1")];
            hear(&mut asks, &log(THREAD, &both, false), t0);
            assert_eq!(
                asks.ask(THREAD, "r1", t0 + LATER).map(|_| ()),
                Err(GONE),
                "{end}"
            );
        }
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let closed = [("thread.approval_needed", "r1"), ("thread.closed", "")];
        hear(&mut asks, &log(THREAD, &closed, false), t0);
        assert_eq!(asks.ask(THREAD, "r1", t0 + LATER).map(|_| ()), Err(GONE));
    }

    #[test]
    fn an_ask_behind_another_comes_up_when_that_one_goes() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let two = [
            ("thread.approval_needed", "r1"),
            ("thread.approval_needed", "r2"),
        ];
        hear(&mut asks, &log(THREAD, &two, false), t0);
        let t1 = t0 + Duration::from_secs(5);
        hear(
            &mut asks,
            &log(THREAD, &[("thread.approval", "r1")], false),
            t1,
        );
        assert_eq!(asks.ask(THREAD, "r2", t1 + SOON).map(|_| ()), Err(EARLY));
        assert_eq!(asks.ask(THREAD, "r2", t1 + LATER).map(|_| ()), Ok(()));
    }

    #[test]
    fn a_log_sent_again_from_its_start_keeps_when_an_ask_came_up() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let opened = [("thread.approval_needed", "r1")];
        hear(&mut asks, &log(THREAD, &opened, false), t0);
        let t1 = t0 + Duration::from_secs(5);
        hear(&mut asks, &log(THREAD, &opened, true), t1);
        assert_eq!(asks.ask(THREAD, "r1", t1).map(|_| ()), Ok(()));
        // What it no longer has is no longer open.
        hear(&mut asks, &log(THREAD, &[], true), t1);
        assert_eq!(asks.ask(THREAD, "r1", t1).map(|_| ()), Err(GONE));
    }

    #[test]
    fn a_prompt_is_answered_only_after_its_first_second() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let prompt = "h7://ann/box/svc/plugins/prompt/install-1";
        hear(&mut asks, &tree(1, prompt, PROMPT), t0);
        assert_eq!(asks.prompt_open(prompt, t0 + SOON).map(|_| ()), Err(EARLY));
        // A later change of it is not a new prompt.
        hear(&mut asks, &tree(1, prompt, PROMPT), t0 + SOON);
        assert_eq!(asks.prompt_open(prompt, t0 + LATER).map(|_| ()), Ok(()));
        hear(&mut asks, &tree(2, prompt, PROMPT), t0 + LATER);
        assert_eq!(asks.prompt_open(prompt, t0 + LATER).map(|_| ()), Err(GONE));
        // A node of another type is no prompt.
        let thread = "h7://ann/box/thread/7";
        hear(&mut asks, &tree(1, thread, "Thread"), t0);
        assert_eq!(asks.prompt_open(thread, t0 + LATER).map(|_| ()), Err(GONE));
    }

    #[test]
    fn a_prompt_takes_any_words_only_once_the_server_said_it_has_no_choices() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let prompt = "h7://ann/box/svc/notes/prompt/p1";
        let said = |asks: &Asks| {
            asks.prompt_open(prompt, t0 + LATER)
                .unwrap()
                .choices
                .clone()
        };
        hear(&mut asks, &tree(1, prompt, PROMPT), t0);
        assert_eq!(said(&asks), None);
        hear(&mut asks, &choices(prompt, &[]), t0);
        assert_eq!(said(&asks), Some(vec![]));
        hear(&mut asks, &choices(prompt, &["yes", "no"]), t0);
        assert_eq!(said(&asks), Some(vec!["yes".into(), "no".into()]));
        // What cannot be read is not "no choices".
        hear(&mut asks, &tree_text(prompt, PROMPT, CHOICES, "x"), t0);
        assert_eq!(said(&asks), None);
        hear(&mut asks, &tree_value(prompt, PROMPT, CHOICES, &[]), t0);
        assert_eq!(said(&asks), None);
    }

    #[test]
    fn a_thread_without_approvals_is_known_from_the_tree_too() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let mode = |to: &str| tree_text(THREAD, "Thread", MODE, to);
        let told = |asks: &mut Asks, bytes: &[u8]| asks.heard(&envelope(bytes).unwrap(), t0);
        // Its log was never followed here.
        assert!(told(&mut asks, &mode("bypassPermissions")).is_empty());
        assert!(asks.without_approvals(THREAD));
        assert_eq!(told(&mut asks, &mode("default")), vec![THREAD.to_owned()]);
        assert!(!asks.without_approvals(THREAD));
        // Either is enough, and it has left the mode once both say so.
        let created = [(4, "/w"), (10, "bypassPermissions")];
        hear(&mut asks, &entry(THREAD, "thread.created", &created), t0);
        hear(&mut asks, &mode("bypassPermissions"), t0);
        assert!(told(&mut asks, &mode("default")).is_empty());
        assert!(asks.without_approvals(THREAD));
        let changed = entry(THREAD, "thread.mode_changed", &[(1, "default")]);
        assert_eq!(told(&mut asks, &changed), vec![THREAD.to_owned()]);
        assert!(!asks.without_approvals(THREAD));
    }

    #[test]
    fn a_thread_s_mode_and_folder_are_its_log_s() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let created = [(4, "/w"), (10, "bypassPermissions")];
        hear(&mut asks, &entry(THREAD, "thread.created", &created), t0);
        assert!(asks.without_approvals(THREAD));
        assert_eq!(asks.named(THREAD), (THREAD, "/w"));
        let changed = entry(THREAD, "thread.mode_changed", &[(1, "default")]);
        let left = asks.heard(&envelope(&changed).unwrap(), t0);
        assert_eq!(left, vec![THREAD.to_owned()]);
        assert!(!asks.without_approvals(THREAD));
        let started = [(3, "/w"), (4, "bypassPermissions")];
        hear(
            &mut asks,
            &entry(THREAD, "thread.session_started", &started),
            t0,
        );
        assert!(asks.without_approvals(THREAD));
    }

    #[test]
    fn only_the_gateway_s_stream_items_teach() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let bytes = log(THREAD, &[("thread.approval_needed", "r1")], false);
        let env = envelope(&bytes).unwrap();
        let from_elsewhere = Out {
            ver: 1,
            kind: kind::STREAM_CHUNK,
            id: env.id,
            from: "h7://ann/box/svc/threads",
            to: env.to,
            cause: env.cause,
            payload: env.payload,
        };
        hear(&mut asks, &encode(&from_elsewhere), t0);
        assert_eq!(asks.ask(THREAD, "r1", t0 + LATER).map(|_| ()), Err(GONE));
    }
}

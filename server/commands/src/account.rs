//! `/account`: shows the user's logins and moves the thread to one of them,
//! by the user's word only. It never picks an account, and at a limit it
//! names none but the one that was typed.
//!
//! The rules are elsewhere: the thread decides whether it can move and what
//! must be asked (`thread.use_account`), the accounts service has the list.
//! Here the words get their meaning and the answers their text. A move says
//! nothing here, because the thread itself notes it.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_services_api::errors::CommandsError;
use h7_services_api::pb::{accounts as a, backends as b, thread as t, usage as u};
use h7_services_api::rt::ServiceError;
use icu_normalizer::ComposingNormalizerBorrowed;
use prost::Message;

use crate::plugin::plain;
use crate::service::Caller;

pub const USAGE: &str =
    "/account [<name> | <provider> <name> | all | fresh | default <name> | agree <name>]";

/// Words of `h7 account`, which has what needs a terminal.
const IN_A_TERMINAL: [&str; 7] = [
    "add", "agreed", "folder", "login", "remove", "rename", "status",
];

/// Questions kept at most.
const KEPT: usize = 256;

/// What the user was asked and did not answer yet, by thread and account.
/// A "yes" accepts what was shown and nothing else: with a restart between
/// them, or when there is more to ask by then, the question comes again.
#[derive(Default)]
pub struct Asked(Mutex<HashMap<(String, String), Vec<String>>>);

impl Asked {
    fn map(&self) -> MutexGuard<'_, HashMap<(String, String), Vec<String>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn shown(&self, thread: &str, login: &str) -> Vec<String> {
        let key = (thread.to_owned(), login.to_owned());
        self.map().get(&key).cloned().unwrap_or_default()
    }

    /// Keeps `list` as what was asked; an empty one: nothing is open.
    fn set(&self, thread: &str, login: &str, list: Vec<String>) {
        let key = (thread.to_owned(), login.to_owned());
        let mut map = self.map();
        if list.is_empty() {
            map.remove(&key);
            return;
        }
        if map.len() >= KEPT && !map.contains_key(&key) {
            map.clear();
        }
        map.insert(key, list);
    }
}

/// How names are compared: as `h7_accounts::name_key`, which this crate must
/// not use (devtools/lints/tests/it/imports.rs). A test holds the two together.
pub fn key(text: &str) -> String {
    let drawing = |c: char| matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}');
    let text: String = text.chars().filter(|c| !drawing(*c)).collect();
    let text = ComposingNormalizerBorrowed::new_nfc().normalize(&text);
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// The text inside quotes, if all of `text` is one quoted word, as a shell
/// has it: H7's own hints quote names with spaces that way.
fn unquoted(text: &str) -> Option<String> {
    let quote = text.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (escaped, plain) = match quote {
        '"' => ("\\\"", "\""),
        _ => ("'\\''", "'"),
    };
    let mut rest = &text[1..];
    let mut out = String::new();
    loop {
        if let Some(after) = rest.strip_prefix(escaped) {
            out.push_str(plain);
            rest = after;
        } else if let Some(after) = rest.strip_prefix(quote) {
            return after.is_empty().then_some(out);
        } else {
            let c = rest.chars().next()?;
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
}

/// `text` without a "yes" at its end; `None`: there is none.
fn without_yes(text: &str) -> Option<&str> {
    let text = text.trim_end();
    let last = text.split_whitespace().next_back()?;
    let rest = text.strip_suffix(last)?;
    last.eq_ignore_ascii_case("yes").then(|| rest.trim_end())
}

fn is_yes(text: &str) -> bool {
    without_yes(text).is_some_and(str::is_empty)
}

/// The first word of `text`, and what comes after it.
fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim();
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (first, rest.trim())
}

/// "a", "a and b", "a, b and c"
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    Move,
    /// A new chat, on the thread's account or another one.
    Fresh,
    Default,
    Agree,
}

impl Verb {
    /// The word it is typed with, and a space.
    fn typed(self) -> &'static str {
        match self {
            Verb::Move => "",
            Verb::Fresh => "fresh ",
            Verb::Default => "default ",
            Verb::Agree => "agree ",
        }
    }

    /// Whether it can ask something, so that a "yes" may follow.
    fn asks(self) -> bool {
        matches!(self, Verb::Move | Verb::Fresh)
    }
}

/// One way to read what was typed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Meant {
    verb: Verb,
    /// The login's id.
    login: String,
    yes: bool,
}

/// The logins there are, and where the thread is.
struct Book {
    logins: Vec<a::AccountInfo>,
    /// The backends' names for people, by id.
    names: HashMap<String, String>,
    /// The login the thread is on; `None` without a thread.
    on: Option<String>,
    /// H7 has no account with the id in `on`.
    lost: bool,
}

/// The provider of a login: an added account's id is `<provider>.<8 characters>`.
pub(crate) fn provider_of(id: &str) -> &str {
    id.split_once('.').map_or(id, |(provider, _)| provider)
}

impl Book {
    /// "Claude Code"
    fn provider_name<'a>(&'a self, provider: &'a str) -> &'a str {
        self.names.get(provider).map_or(provider, String::as_str)
    }

    fn login(&self, id: &str) -> Option<&a::AccountInfo> {
        self.logins.iter().find(|l| l.id == id)
    }

    /// "Work"; also a removed account's.
    fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.login(id).map_or(id, |l| l.name.as_str())
    }

    fn removed(&self, id: &str) -> bool {
        self.login(id).is_some_and(|l| l.removed)
    }

    /// "Work", or "Work (removed)": a new account can have the same name.
    fn shown(&self, id: &str) -> String {
        let removed = if self.removed(id) { " (removed)" } else { "" };
        format!("{}{removed}", self.name(id))
    }

    /// "Claude Code (Work)", or "Claude Code (Work, removed)"
    fn full_name(&self, id: &str) -> String {
        let removed = if self.removed(id) { ", removed" } else { "" };
        format!(
            "{} ({}{removed})",
            self.provider_name(provider_of(id)),
            self.name(id)
        )
    }

    /// The provider of the thread.
    fn own(&self) -> Option<&str> {
        self.on.as_deref().map(provider_of)
    }

    /// Each provider once, in the order of the list.
    fn providers(&self) -> Vec<&str> {
        let mut all: Vec<&str> = Vec::new();
        for login in &self.logins {
            if !all.contains(&login.backend.as_str()) {
                all.push(&login.backend);
            }
        }
        all
    }

    /// Whether `word` is how somebody types `provider`: its id or its name.
    fn is_provider(&self, provider: &str, word: &str) -> bool {
        [provider, self.provider_name(provider)]
            .iter()
            .any(|p| key(p) == key(word))
    }

    /// The logins of `provider`, or of any, that `text` names. Never a
    /// removed one.
    fn named(&self, provider: Option<&str>, text: &str) -> Vec<String> {
        let there = |l: &&a::AccountInfo| !l.removed && provider.is_none_or(|p| p == l.backend);
        let ids = |is: &dyn Fn(&a::AccountInfo) -> bool| -> Vec<String> {
            let named = self.logins.iter().filter(there).filter(|l| is(l));
            named.map(|l| l.id.clone()).collect()
        };
        let quoted = unquoted(text.trim());
        // Two names of an older list can look the same. In quotes a name is
        // meant to the letter, if there is one.
        let exact = ids(&|l| quoted.as_deref() == Some(l.name.as_str()));
        if !exact.is_empty() {
            return exact;
        }
        let mut wanted = vec![key(text)];
        wanted.extend(quoted.map(|t| key(&t)));
        ids(&|l| wanted.contains(&key(&l.name)))
    }

    /// What `text` says after the name of a provider, for each provider it
    /// can begin with.
    fn after_provider<'t>(&self, text: &'t str) -> Vec<(&str, &'t str)> {
        let mut found = Vec::new();
        for (at, _) in text.match_indices(char::is_whitespace) {
            let (word, rest) = text.split_at(at);
            // Only once for several spaces in a row.
            if word.ends_with(char::is_whitespace) {
                continue;
            }
            let providers = self.providers().into_iter();
            let begins = providers.filter(|p| self.is_provider(p, word));
            found.extend(begins.map(|p| (p, rest.trim())));
        }
        found
    }

    /// The logins that `text` can mean: of the thread's provider by their
    /// name alone, of any by the id or with the provider before the name.
    fn meant(&self, text: &str) -> Vec<String> {
        // An added account's id is no name: it needs no provider.
        let is_id = |l: &&a::AccountInfo| !l.removed && l.id != l.backend && l.id == key(text);
        let mut ids: Vec<String> = self
            .logins
            .iter()
            .filter(is_id)
            .map(|l| l.id.clone())
            .collect();
        ids.extend(self.named(self.own(), text));
        for (provider, name) in self.after_provider(text) {
            ids.extend(self.named(Some(provider), name));
        }
        ids
    }

    /// Every way to read `text`. A name may hold spaces, begin with a word
    /// of this command or end in "yes", so there can be several.
    fn read(&self, text: &str) -> Vec<Meant> {
        let (first, rest) = first_word(text);
        let mut lines = vec![(Verb::Move, text)];
        match first.to_lowercase().as_str() {
            "fresh" => lines.push((Verb::Fresh, rest)),
            "default" => lines.push((Verb::Default, rest)),
            "agree" => lines.push((Verb::Agree, rest)),
            _ => {}
        }
        let mut all: Vec<Meant> = Vec::new();
        for (verb, text) in lines {
            let mut found = Vec::new();
            if verb == Verb::Fresh
                && (text.is_empty() || is_yes(text))
                && let Some(on) = &self.on
            {
                found.push((on.clone(), is_yes(text)));
            }
            found.extend(self.meant(text).into_iter().map(|id| (id, false)));
            if let Some(name) = without_yes(text).filter(|_| verb.asks()) {
                found.extend(self.meant(name).into_iter().map(|id| (id, true)));
            }
            for (login, yes) in found {
                let meant = Meant { verb, login, yes };
                if !all.contains(&meant) {
                    all.push(meant);
                }
            }
        }
        all
    }

    /// `meant` as a line to type that can be read in no other way.
    fn typed(&self, meant: &Meant) -> String {
        let id = meant.login.as_str();
        let provider = provider_of(id);
        let name = match id == provider {
            true => "main",
            false => self.name(id),
        };
        let quoted = match name.contains('"') {
            true => format!("'{name}'"),
            false => format!("\"{name}\""),
        };
        let yes = if meant.yes { "yes" } else { "" };
        let line = |who: &str| {
            let line = format!("{}{who} {yes}", meant.verb.typed());
            line.trim_end().to_owned()
        };
        let mut lines = Vec::new();
        if meant.verb == Verb::Fresh && self.on.as_deref() == Some(id) {
            lines.push(format!("fresh {yes}").trim_end().to_owned());
        }
        lines.push(line(name));
        lines.push(line(&quoted));
        lines.push(line(&format!("{provider} {name}")));
        lines.push(line(&format!("{provider} {quoted}")));
        let clear = lines.into_iter().find(|line| {
            let read = self.read(line);
            read.len() == 1 && read.contains(meant)
        });
        format!("/account {}", clear.unwrap_or_else(|| line(id)))
    }

    /// Why `text` names no login.
    fn unknown(&self, text: &str) -> CommandsError {
        let (first, rest) = first_word(text);
        let text = match first.to_lowercase().as_str() {
            "fresh" | "default" | "agree" if !rest.is_empty() => rest,
            _ => text,
        };
        let text = without_yes(text).filter(|t| !t.is_empty()).unwrap_or(text);
        let (named, name) = match self.after_provider(text).first() {
            Some((provider, name)) => (Some(*provider), *name),
            None => (None, text),
        };
        let name = unquoted(name).unwrap_or_else(|| name.to_owned());
        // Its name is another provider's: the user must say so.
        if let (None, Some(own)) = (named, self.own()) {
            let there = self.named(None, text);
            let lines: Vec<String> = there
                .iter()
                .map(|id| {
                    self.typed(&Meant {
                        verb: Verb::Move,
                        login: id.clone(),
                        yes: false,
                    })
                })
                .collect();
            if let Some(id) = there.first() {
                let providers = there.iter().map(|id| self.provider_name(provider_of(id)));
                let providers: Vec<String> = providers.map(str::to_owned).collect();
                return refusal(
                    h7_errors::codes::ACCOUNT_UNKNOWN.as_str(),
                    format!(
                        "{} is an account of {}, and this thread is on {}.",
                        self.name(id),
                        listed(&providers),
                        self.provider_name(own)
                    ),
                    format!("to move it there, type {}", lines.join(" or ")),
                );
            }
        }
        let among = named.or(self.own());
        let providers = match among {
            Some(provider) => self.provider_name(provider).to_owned(),
            None => {
                let all = self.providers().into_iter();
                let names: Vec<&str> = all.map(|p| self.provider_name(p)).collect();
                names.join(" or ")
            }
        };
        let mut have: Vec<String> = Vec::new();
        for login in &self.logins {
            let name = match login.id == login.backend {
                true => "main".to_owned(),
                false => login.name.clone(),
            };
            let shown = !login.removed && among.is_none_or(|p| p == login.backend);
            if shown && !have.contains(&name) {
                have.push(name);
            }
        }
        refusal(
            h7_errors::codes::ACCOUNT_UNKNOWN.as_str(),
            format!(
                "There is no {providers} account called {:?}. You have: {}.",
                plain(&name),
                have.join(", ")
            ),
            "/account shows them".to_owned(),
        )
    }

    fn several(&self, all: &[Meant]) -> CommandsError {
        let lines: Vec<String> = all.iter().map(|m| self.typed(m)).collect();
        refusal(
            h7_errors::codes::ACCOUNT_UNKNOWN.as_str(),
            "That can mean more than one thing. Nothing was changed.".to_owned(),
            format!("type {}", lines.join(" or ")),
        )
    }

    /// The table of `provider`, or of every one.
    fn table(&self, provider: Option<&str>) -> String {
        let providers = match provider {
            Some(p) => vec![p],
            None => self.providers(),
        };
        let mut blocks = Vec::new();
        let mut added = false;
        for provider in providers {
            let on = |l: &a::AccountInfo| self.on.as_deref() == Some(l.id.as_str());
            let logins = self.logins.iter().filter(|l| l.backend == provider);
            // A removed one is of interest only to a thread that is on it.
            let logins: Vec<_> = logins.filter(|l| !l.removed || on(l)).collect();
            if let [] | [_] = logins.as_slice() {
                blocks.push(self.one_login(provider, !logins.is_empty()));
                continue;
            }
            added = true;
            let mut lines = vec![self.provider_name(provider).to_owned()];
            let width = |s: &str| s.chars().count();
            let names = logins.iter().map(|l| width(&l.name)).max().unwrap_or(0);
            let states = logins.iter().map(|l| width(state(l))).max().unwrap_or(0);
            for login in logins {
                let here = if on(login) { '>' } else { ' ' };
                let row = format!(
                    "{here} {:names$}  {:states$}  {}",
                    login.name,
                    state(login),
                    notes(login)
                );
                lines.push(row.trim_end().to_owned());
            }
            blocks.push(lines.join("\n"));
        }
        if self.lost {
            blocks.push(
                "This thread is on an account that H7 no longer has. /account main moves it."
                    .to_owned(),
            );
        } else if added {
            let how = match self.on {
                Some(_) => "/account <name> moves this thread. > marks where it is now.",
                None => "In a thread, /account <name> moves it.",
            };
            blocks.push(how.to_owned());
        }
        blocks.join("\n\n")
    }

    fn one_login(&self, provider: &str, more: bool) -> String {
        let name = self.provider_name(provider);
        match more {
            true => format!(
                "{name} has one login here. Add another on the computer H7 runs on: h7 account \
                 add {provider} <name>"
            ),
            false => format!("{name} has one login here. H7 cannot add another."),
        }
    }

    /// The question before `login` gets text or somebody else may pay.
    /// `asked` has ids of accounts, and whole sentences.
    fn question(&self, meant: &Meant, asked: &[String], limit: Option<String>) -> String {
        let id = meant.login.as_str();
        let to = self.full_name(id);
        let stays = self.on.as_deref() == Some(id);
        let (mut lines, end) = match meant.verb {
            Verb::Fresh => (vec![format!("Start a new chat on {to}?")], "to start it."),
            _ if stays => (vec![format!("This thread is on {to}.")], "to agree."),
            _ => (vec![format!("Move this thread to {to}?")], "to move it."),
        };
        let (settings, from): (Vec<_>, Vec<_>) = asked.iter().partition(|q| q.contains(' '));
        if !from.is_empty() {
            // One provider needs no name.
            let mut involved = from.iter().map(|f| f.as_str()).chain(self.on.as_deref());
            let one = involved.all(|f| provider_of(f) == provider_of(id));
            let name = |id: &str| match one {
                true => self.shown(id),
                false => self.full_name(id),
            };
            let from: Vec<String> = from.iter().map(|f| name(f)).collect();
            let who = self.name(id);
            let costs = match self.login(id).is_some_and(|l| l.billing == "per_token") {
                true => format!("{who} is billed per token."),
                false => "The first answer uses more of the limit, or paid extra usage if that \
                          is on."
                    .to_owned(),
            };
            lines.push(format!(
                "Your next message also sends this conversation, including commands and file \
                 contents, from {} to {}. If {who} belongs to an organisation, its admins may be \
                 able to read it. {who} may keep notes from it for this project. {costs}",
                listed(&from),
                name(id),
            ));
        }
        lines.extend(settings.iter().map(|s| plain(s)));
        lines.extend(limit);
        let yes = Meant {
            yes: true,
            ..meant.clone()
        };
        lines.push(format!("Type {} {end}", self.typed(&yes)));
        lines.join("\n")
    }
}

fn state(login: &a::AccountInfo) -> &'static str {
    match login.state.as_str() {
        _ if login.removed => "removed",
        "login_saved" => "login saved",
        "signed_out" => "signed out",
        "not_ready" => "not ready",
        "missing" => "folder missing",
        _ => "not known",
    }
}

/// What else there is to know of a login, and what helps it.
fn notes(login: &a::AccountInfo) -> String {
    if login.removed {
        return String::new();
    }
    let mut notes = Vec::new();
    if login.is_default {
        notes.push("new threads".to_owned());
    }
    if login.billing == "per_token" {
        notes.push("billed per token".to_owned());
    }
    let who = match login.id == login.backend {
        true => format!("{} main", login.backend),
        false => format!("{} {}", login.backend, shell_word(&login.name)),
    };
    match login.state.as_str() {
        "signed_out" | "not_ready" => notes.push(format!("h7 account login {who}")),
        "missing" => notes.push(format!("h7 account folder {who} <new path>")),
        _ => {}
    }
    notes.join("  ")
}

/// A name as one word of a shell command, as `h7_accounts::shell_word` has
/// it: commands reach the accounts through their service only.
fn shell_word(name: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    if name.chars().all(safe) {
        name.to_owned()
    } else if cfg!(windows) {
        format!("\"{}\"", name.replace('"', "\\\""))
    } else {
        format!("'{}'", name.replace('\'', r"'\''"))
    }
}

fn refusal(code: &str, message: String, next: String) -> CommandsError {
    CommandsError::Other(ServiceError::new(code, message, next))
}

/// How long until `at_ms`, in words. No time of day: the window can be in
/// another time zone than the server.
fn until(at_ms: u64) -> Option<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let left = Duration::from_millis(at_ms).checked_sub(now)?;
    let minutes = left.as_secs().div_ceil(60);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    Some(match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, h) => format!("{h} h {minutes} min"),
        (d, h) => format!("{d} d {h} h"),
    })
}

fn decode<M: Message + Default>(bytes: &[u8], what: &str) -> Result<M, CommandsError> {
    M::decode(bytes).map_err(|_| CommandsError::CommandFailed { what: what.into() })
}

/// One `/account` line.
struct Run<'a, C: Caller + ?Sized> {
    caller: &'a C,
    asked: &'a Asked,
    thread: Option<&'a str>,
}

impl<C: Caller + ?Sized> Run<'_, C> {
    async fn call<M: Message + Default>(
        &self,
        service: &str,
        method: &str,
        args: impl Message,
    ) -> Result<M, CommandsError> {
        let bytes = self.caller.call(service, method, args.encode_to_vec());
        let bytes = bytes.await.map_err(own_words)?;
        decode(&bytes, &format!("{service}.{method}"))
    }

    async fn thread_call<M: Message + Default>(
        &self,
        method: &str,
        args: impl Message,
    ) -> Result<M, CommandsError> {
        let Some(thread) = self.thread else {
            return Err(refusal(
                h7_errors::codes::BAD_ARGUMENT.as_str(),
                "No thread is open.".to_owned(),
                "open a thread, then type it again".to_owned(),
            ));
        };
        let bytes = self
            .caller
            .call_thread(thread, method, args.encode_to_vec());
        let bytes = bytes.await.map_err(own_words)?;
        decode(&bytes, &format!("thread.{method}"))
    }

    /// `ask`: each provider's program is asked who is signed in, if the
    /// caller may do that.
    async fn logins(
        &self,
        backend: Option<&str>,
        ask: bool,
    ) -> Result<Vec<a::AccountInfo>, CommandsError> {
        let backend = backend.map(str::to_owned);
        if ask {
            let req = a::CheckRequest {
                backend: backend.clone(),
            };
            let known: Result<a::CheckReply, _> = self.call("accounts", "check", req).await;
            if let Ok(known) = known {
                return Ok(known.accounts);
            }
        }
        let req = a::ListRequest { backend };
        let list: a::ListReply = self.call("accounts", "list", req).await?;
        Ok(list.accounts)
    }

    async fn book(&self) -> Result<Book, CommandsError> {
        let on = match self.thread {
            Some(_) => {
                let at: t::AccountReply = self.thread_call("account", t::AccountRequest {}).await?;
                Some(at.account)
            }
            None => None,
        };
        let logins = self.logins(None, false).await?;
        // Names are only for reading: without them the ids do.
        let names: Result<b::ListReply, _> = self.call("backends", "list", b::ListRequest {}).await;
        let names = names.map(|r| r.backends).unwrap_or_default();
        Ok(Book {
            // A main login is not in the list when its provider can have
            // no other.
            lost: on
                .as_ref()
                .is_some_and(|on| on.contains('.') && logins.iter().all(|l| l.id != *on)),
            logins,
            names: names.into_iter().map(|b| (b.id, b.name)).collect(),
            on,
        })
    }

    async fn show(&self, mut book: Book, provider: Option<&str>) -> Result<String, CommandsError> {
        book.logins = self.logins(provider, true).await?;
        Ok(book.table(provider))
    }

    /// That `login` is at its limit, as far as H7 knows. It is the account
    /// the user named, and no other is.
    async fn limit(&self, book: &Book, login: &str) -> Option<String> {
        let req = u::LimitsRequest {};
        let known: Result<u::LimitsReply, _> = self.call("usage", "limits", req).await;
        let limits = known.ok()?.limits;
        let limit = limits.into_iter().find(|l| l.backend == login)?;
        if !limit.limited {
            return None;
        }
        let resets = limit.resets_at_ms.and_then(until);
        let resets = resets.map_or_else(String::new, |t| format!(" It resets in {t}."));
        Some(format!(
            "{} has reached its limit.{resets}",
            book.name(login)
        ))
    }

    async fn use_account(&self, book: &Book, meant: &Meant) -> Result<String, CommandsError> {
        let login = meant.login.as_str();
        let thread = self.thread.unwrap_or_default();
        let accepted = match meant.yes {
            true => self.asked.shown(thread, login),
            false => Vec::new(),
        };
        let agreed = !accepted.is_empty();
        let req = t::UseAccountRequest {
            account: login.to_owned(),
            model: None,
            accepted,
            fresh: meant.verb == Verb::Fresh,
        };
        let done: t::UseAccountReply = self.thread_call("use_account", req).await?;
        self.asked.set(thread, login, done.needs_ok.clone());
        if !done.needs_ok.is_empty() {
            let limit = self.limit(book, login).await;
            return Ok(book.question(meant, &done.needs_ok, limit));
        }
        if done.pending {
            return Ok(format!(
                "This thread moves to {} when its turn ends.",
                book.shown(login)
            ));
        }
        Ok(match (done.moved, agreed) {
            // The thread says it.
            (true, _) => String::new(),
            (false, true) => format!("Agreed. This thread stays on {}.", book.shown(login)),
            (false, false) => format!("already on {}", book.shown(login)),
        })
    }

    async fn set_default(&self, book: &Book, login: &str) -> Result<String, CommandsError> {
        let account = login.to_owned();
        let req = a::SetDefaultRequest { account };
        let _: a::SetDefaultReply = self.call("accounts", "set_default", req).await?;
        Ok(format!(
            "New {} threads start on {}. Open threads stay where they are.",
            book.provider_name(provider_of(login)),
            book.name(login)
        ))
    }

    /// Agrees for every account that has text of the conversation, as an
    /// agent it starts elsewhere could have text of all of them.
    async fn agree(&self, book: &Book, login: &str) -> Result<String, CommandsError> {
        let at: t::AccountReply = self.thread_call("account", t::AccountRequest {}).await?;
        let from: Vec<String> = at.told.into_iter().filter(|f| f != login).collect();
        if from.is_empty() {
            return Ok(format!(
                "There is nothing to agree to: only {} has text of this conversation.",
                book.full_name(login)
            ));
        }
        for from in &from {
            let req = a::AgreeRequest {
                from: from.clone(),
                to: login.to_owned(),
                on: true,
            };
            let _: a::AgreeReply = self.call("accounts", "agree", req).await?;
        }
        let from: Vec<String> = from.iter().map(|f| book.full_name(f)).collect();
        Ok(format!(
            "You agreed that conversations may go from {} to {}, in all your threads. This \
             thread stays on {}. To take it back, on the computer H7 runs on: h7 account agreed",
            listed(&from),
            book.full_name(login),
            book.shown(&at.account)
        ))
    }
}

/// A refusal in the words of this command.
fn own_words(e: ServiceError) -> CommandsError {
    CommandsError::Other(match e.code.as_str() {
        code if code == h7_errors::codes::TOOL_NOT_GRANTED.as_str() => ServiceError::new(
            h7_errors::codes::TOOL_NOT_GRANTED.as_str(),
            "This device may not change accounts.",
            "the owner can pair it again with --tools '*,accounts:use'",
        ),
        _ => e,
    })
}

/// Runs what was typed after `/account` in `thread`; the text to show.
pub async fn run<C: Caller + ?Sized>(
    typed: &str,
    thread: Option<&str>,
    asked: &Asked,
    caller: &C,
) -> Result<String, CommandsError> {
    let run = Run {
        caller,
        asked,
        thread,
    };
    let typed = typed.trim();
    let book = run.book().await?;
    let all = match typed {
        "" => Vec::new(),
        typed => book.read(typed),
    };
    let meant = match all.as_slice() {
        [] => return run.words(book, typed).await,
        [meant] => meant,
        several => return Err(book.several(several)),
    };
    match meant.verb {
        Verb::Move | Verb::Fresh => run.use_account(&book, meant).await,
        Verb::Default => run.set_default(&book, &meant.login).await,
        Verb::Agree => run.agree(&book, &meant.login).await,
    }
}

impl<C: Caller + ?Sized> Run<'_, C> {
    /// A line that names no login.
    async fn words(&self, book: Book, typed: &str) -> Result<String, CommandsError> {
        let (first, rest) = first_word(typed);
        let usage = |usage: &str| {
            Err(CommandsError::CommandUsage {
                usage: usage.to_owned(),
            })
        };
        match (first.to_lowercase().as_str(), rest) {
            ("" | "list", "") => {
                let own = book.own().map(str::to_owned);
                self.show(book, own.as_deref()).await
            }
            ("all", "") => self.show(book, None).await,
            // Without a thread there is nothing to start afresh.
            ("fresh", rest) if rest.is_empty() || is_yes(rest) => self
                .thread_call("account", t::AccountRequest {})
                .await
                .map(|_: t::AccountReply| String::new()),
            ("default", "") => usage("/account default <name>"),
            ("agree", "") => usage("/account agree <name>"),
            (word, _) if IN_A_TERMINAL.contains(&word) => Ok(format!(
                "{} on the computer H7 runs on. Run there: h7 account {}",
                match word {
                    "add" => "Accounts are added",
                    _ => "That is done",
                },
                plain(&self.for_terminal(&book, word, rest))
            )),
            _ => {
                let mut providers = book.providers().into_iter();
                let provider = providers.find(|p| book.is_provider(p, typed));
                match provider.map(str::to_owned) {
                    Some(provider) => self.show(book, Some(&provider)).await,
                    None => Err(book.unknown(typed)),
                }
            }
        }
    }

    /// `h7 account add` needs the provider; the others take what was typed.
    fn for_terminal(&self, book: &Book, word: &str, rest: &str) -> String {
        if word != "add" {
            return format!("{word} {rest}").trim_end().to_owned();
        }
        let providers = book.providers();
        let named = book.after_provider(rest).first().copied();
        let named = named.or_else(|| {
            let provider = providers.iter().find(|p| book.is_provider(p, rest))?;
            Some((*provider, ""))
        });
        let (provider, name) = named.unwrap_or((book.own().unwrap_or("<provider>"), rest));
        let name = match name {
            "" => "<name>".to_owned(),
            name => shell_word(&unquoted(name).unwrap_or_else(|| name.to_owned())),
        };
        format!("add {provider} {name}")
    }
}

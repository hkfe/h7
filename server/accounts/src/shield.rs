//! What of the accounts nobody but the user and the provider's own program
//! should touch or see: the files that hold a login, the folders around
//! them, and in texts (`server.log`, a bug report, a handoff) the folders,
//! ids and names.
//!
//! It guards against mistakes and curious agents, not against an attacker:
//! a program that an agent starts in a shell never asks here.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, SystemTime};

use crate::file::{FILE, LOCK};
use crate::folder::{FOLDERS, marked, marker, plain};
use crate::id::AccountId;
use crate::{Accounts, AccountsFile};

/// How long the login folders have to answer when the list is read. A
/// folder on a disk that does not answer is then known by its spelling.
const FOLDERS_ANSWER: Duration = Duration::from_secs(2);

/// Pairing gives a client the right to use accounts.
const CLIENTS: &str = "clients.toml";

/// What stands for a login folder and everything named below it.
pub const FOLDER_GONE: &str = "<account folder>";
/// What stands for an account's name and the random part of its id.
pub const ACCOUNT_GONE: &str = "<account>";
/// What stands for an email address.
pub const EMAIL_GONE: &str = "<email>";

/// How one provider keeps its logins. The caller has it from the backend's
/// manifest; this crate names no agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Provider {
    pub backend: String,
    /// The files in a login folder that hold the login itself.
    pub login_files: Vec<String>,
    /// Folders in an added account's folder that hold nothing but logins.
    pub login_folders: Vec<String>,
    /// Where the main login may be: the program's default folder, and the
    /// one its variable names now.
    pub main: Vec<PathBuf>,
}

/// Where a search or a listing of a folder leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Past no login.
    Clear,
    /// Over a folder somewhere above a login folder.
    Above,
    /// Through a login folder itself.
    Login,
}

/// The accounts of one H7 home, for protection. It reads `accounts.toml`
/// again whenever the file changed; while the file cannot be read, the last
/// list that could be stays in force.
#[derive(Debug)]
pub struct Shield {
    file: AccountsFile,
    home: PathBuf,
    providers: Vec<Provider>,
    seen: Mutex<Option<(Stamp, Arc<View>)>>,
}

type Stamp = Option<(Option<SystemTime>, u64, u64)>;

/// One reading of the list, with every folder where it really is.
#[derive(Debug, Default)]
struct View {
    readable: bool,
    places: Vec<Place>,
    /// Never written without asking, wherever the caller works.
    always: Vec<Key>,
    /// The same, unless the caller's own folder is inside.
    outside: Vec<Key>,
    /// How texts may spell the login folders, in lower case, longest first.
    spelled: Vec<String>,
    names: Vec<String>,
    backends: Vec<String>,
}

/// A folder with a login in it.
#[derive(Debug)]
struct Place {
    dir: Key,
    path: PathBuf,
    files: Vec<String>,
    folders: Vec<String>,
}

/// A path as its parts, written one way: no case, and none of the endings
/// Windows drops. A second spelling must not get past; that `A` and `a` are
/// two folders on some systems only makes this stricter.
type Key = Vec<String>;

fn plain_name(name: &std::ffi::OsStr) -> String {
    let name = name.to_string_lossy().to_lowercase();
    // `name:stream` is the file `name`; `C:` never gets here.
    let name = name.split(':').next().unwrap_or_default();
    name.trim_end_matches(['.', ' ']).to_owned()
}

fn key(path: &Path) -> Key {
    path.components()
        .map(|c| match c {
            Component::Normal(name) => plain_name(name),
            other => other.as_os_str().to_string_lossy().to_lowercase(),
        })
        .collect()
}

/// Where `path` really is: links followed as far as it exists, `..` folded
/// after that.
fn real(path: &Path) -> PathBuf {
    let path = plain(path);
    let mut rest = Vec::new();
    let mut at = path.as_path();
    let mut out = loop {
        if let Ok(found) = std::fs::canonicalize(at) {
            break plain(&found);
        }
        // Without its last part: `file_name` has none for `..`.
        match (at.components().next_back(), at.parent()) {
            (Some(last), Some(parent)) => {
                rest.push(last.as_os_str().to_owned());
                at = parent;
            }
            _ => break at.to_owned(),
        }
    };
    for part in rest.iter().rev() {
        if part == ".." {
            out.pop();
        } else {
            out.push(part);
        }
    }
    out
}

fn below(inner: &[String], outer: &[String]) -> bool {
    !outer.is_empty() && inner.starts_with(outer)
}

/// Whether both are one file under two names (a hard link).
#[cfg(unix)]
fn linked(path: &Path, login: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let of = |p: &Path| std::fs::metadata(p).ok();
    of(path)
        .filter(|a| a.nlink() > 1)
        .is_some_and(|a| of(login).is_some_and(|b| (a.dev(), a.ino()) == (b.dev(), b.ino())))
}

#[cfg(not(unix))]
fn linked(_path: &Path, _login: &Path) -> bool {
    false
}

impl Shield {
    /// `home` is `H7_HOME`. Nothing is read before the first question.
    pub fn new(home: &Path, providers: Vec<Provider>) -> Shield {
        Shield {
            file: AccountsFile::new(home),
            home: plain(home),
            providers,
            seen: Mutex::new(None),
        }
    }

    /// Whether the list can be read now. While it cannot, names and folders
    /// that were added since are not known here.
    pub fn readable(&self) -> bool {
        self.view().readable
    }

    /// Whether `path` is a file that holds a login: of an added account, a
    /// main one, or whatever else lies in H7's folder of accounts. Blocks.
    pub fn is_login(&self, path: &Path) -> bool {
        let view = self.view();
        let there = real(path);
        let at = key(&there);
        view.places.iter().any(|place| {
            if place.holds(&at) {
                return true;
            }
            place
                .files
                .iter()
                .any(|f| linked(path, &place.path.join(f)))
        }) || self.is_stray_login(&at)
            || self.is_marked_login(&there)
    }

    /// A login in a folder with an account's marker. The list may not name
    /// that folder: it could never be read, or the account is another
    /// home's. `path` is where the file really is.
    fn is_marked_login(&self, path: &Path) -> bool {
        let named = |path: &Path, names: fn(&Provider) -> &Vec<String>| {
            let name = path.file_name().map(plain_name).unwrap_or_default();
            let has = |p: &&Provider| names(p).iter().any(|n| n.to_lowercase() == name);
            let known: Vec<&Provider> = self.providers.iter().filter(has).collect();
            let folder = path.parent().filter(|_| !known.is_empty());
            let Some(folder) = folder.filter(|f| marked(f)) else {
                return false;
            };
            // Whose files count there. An odd marker: everybody's.
            let id = marker(folder).ok().flatten();
            match id.as_deref().and_then(AccountId::parse) {
                Some(id) => known.iter().any(|p| p.backend == id.backend()),
                None => true,
            }
        };
        named(path, |p| &p.login_files)
            || path.ancestors().any(|dir| named(dir, |p| &p.login_folders))
    }

    /// A login file in a folder of `<home>/accounts` that the list does not
    /// name (any more).
    fn is_stray_login(&self, at: &[String]) -> bool {
        let mut files = self.providers.iter().flat_map(|p| &p.login_files);
        let all = key(&real(&self.home.join(FOLDERS)));
        below(at, &all)
            && at.len() == all.len() + 2
            && at
                .last()
                .is_some_and(|name| files.any(|f| f.to_lowercase() == *name))
    }

    /// Whether a change of `path` always needs a person's own yes: it is in
    /// `H7_HOME` or in a login folder. `base` is the folder the caller
    /// works in: when that is itself inside H7's home, only the login
    /// folders and the files that say who may use them count. Blocks.
    pub fn guards(&self, path: &Path, base: &Path) -> bool {
        let view = self.view();
        let there = real(path);
        let at = key(&there);
        if view.always.iter().any(|dir| below(&at, dir)) || there.ancestors().any(marked) {
            return true;
        }
        let mut outside = view.outside.iter().filter(|dir| below(&at, dir)).peekable();
        if outside.peek().is_none() {
            return false;
        }
        let base = key(&real(base));
        outside.any(|dir| !below(&base, dir))
    }

    /// Whether reading everything below `path` reads a login. Blocks.
    pub fn reach(&self, path: &Path) -> Reach {
        let view = self.view();
        let there = real(path);
        if marked(&there) || self.is_marked_login(&there) {
            return Reach::Login;
        }
        let at = key(&there);
        let ours = key(&real(&self.home));
        let mut above = false;
        for place in &view.places {
            if at == place.dir || place.holds(&at) {
                return Reach::Login;
            }
            above |= below(&place.dir, &at);
        }
        // H7's own folder holds nothing an agent needs to search.
        if at == key(&real(&self.home.join(FOLDERS))) || (above && below(&at, &ours)) {
            return Reach::Login;
        }
        if above { Reach::Above } else { Reach::Clear }
    }

    /// `text` without the login folders and what is named below them: for
    /// what an agent or a client reads, where the names and ids may stay.
    pub fn without_folders<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let view = self.view();
        match cut_folders(text, &view.spelled, false) {
            Some(cut) => Cow::Owned(open_marks(&cut)),
            None => Cow::Borrowed(text),
        }
    }

    /// `text` as `server.log` may keep it: no login folder, id, name or
    /// email address.
    pub fn for_log(&self, text: &str) -> String {
        self.clean(text, false)
    }

    /// `text` for a report that leaves the computer: as [`Self::for_log`],
    /// and names in any case.
    pub fn for_report(&self, text: &str) -> String {
        self.clean(text, true)
    }

    fn clean(&self, text: &str, any_case: bool) -> String {
        let view = self.view();
        // A person's text must not hold our marks.
        let text = match text.contains([FOLDER_MARK, ACCOUNT_MARK, EMAIL_MARK]) {
            true => Cow::Owned(text.replace([FOLDER_MARK, ACCOUNT_MARK, EMAIL_MARK], "?")),
            false => Cow::Borrowed(text),
        };
        let text = cut_folders(&text, &view.spelled, true).map_or(text, Cow::Owned);
        let text = cut_ids(&text, &view.backends);
        let text = cut_emails(&text);
        let text = cut_names(&text, &view.names, any_case);
        open_marks(&text)
    }

    fn view(&self) -> Arc<View> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let stamp = self.stamp();
        if let Some((at, view)) = &*seen
            && *at == stamp
            && view.readable
        {
            return view.clone();
        }
        let view = match (self.file.read(), &*seen) {
            (Ok(list), _) => Arc::new(self.look(Some(&list))),
            // Not readable now: what was known still holds.
            (Err(_), Some((_, old))) => Arc::new(old.unreadable()),
            (Err(_), None) => Arc::new(self.look(None)),
        };
        *seen = Some((stamp, view.clone()));
        view
    }

    fn stamp(&self) -> Stamp {
        let meta = std::fs::metadata(self.file.path()).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some((meta.modified().ok(), meta.len(), inode))
    }

    fn look(&self, list: Option<&Accounts>) -> View {
        let accounts = list.map(Accounts::all).unwrap_or_default();
        let folders: Vec<PathBuf> = accounts.iter().map(|a| a.folder.clone()).collect();
        let found = where_they_are(folders.clone());
        let home = real(&self.home);
        let ours = home.join(FOLDERS);

        let mut view = View {
            readable: list.is_some(),
            // Each may be a link: neither it nor what it leads to.
            always: [FILE, LOCK, CLIENTS, FOLDERS]
                .iter()
                .flat_map(|n| [key(&home.join(n)), key(&real(&home.join(n)))])
                .collect(),
            outside: vec![key(&home)],
            backends: self.providers.iter().map(|p| p.backend.clone()).collect(),
            ..View::default()
        };
        for (account, at) in accounts.iter().zip(&found) {
            let provider = self.provider(account.backend());
            view.places.push(Place {
                dir: key(at),
                path: at.clone(),
                files: provider.map(Provider::files).unwrap_or_default(),
                folders: provider
                    .map(|p| p.login_folders.clone())
                    .unwrap_or_default(),
            });
            view.always.push(key(at));
            view.names.push(account.name.clone());
            view.names.extend(account.before.iter().cloned());
            if provider.is_none() {
                view.backends.push(account.backend().to_owned());
            }
        }
        for provider in &self.providers {
            let recorded = list.and_then(|l| l.main_folder(&provider.backend));
            let recorded = recorded.map(PathBuf::from).filter(|p| p.is_absolute());
            for main in provider.main.iter().chain(&recorded) {
                let at = real(main);
                let dir = key(&at);
                // A home folder as the login folder must not make every
                // project below it a protected one.
                if !below(&key(&home), &dir) {
                    view.outside.push(dir.clone());
                }
                view.places.push(Place {
                    dir,
                    path: at,
                    files: provider.files(),
                    folders: Vec::new(),
                });
            }
        }
        let mut all = vec![self.home.join(FOLDERS), ours];
        all.extend(folders);
        all.extend(found);
        view.spelled = spellings(&all);
        // Emails go first, so what is then left of a name that holds one is
        // a name too. A name that is only an email leaves nothing.
        let cut = view.names.iter().map(|n| (cut_emails(n), n));
        let cut = cut.filter(|(cut, name)| cut != *name && cut.contains(char::is_alphanumeric));
        let cut: Vec<String> = cut.map(|(cut, _)| cut).collect();
        view.names.extend(cut);
        view.names
            .sort_by_key(|n| std::cmp::Reverse(n.chars().count()));
        view.names.dedup();
        view
    }

    fn provider(&self, backend: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.backend == backend)
    }
}

impl Provider {
    fn files(&self) -> Vec<String> {
        self.login_files.iter().map(|f| f.to_lowercase()).collect()
    }
}

impl Place {
    /// Whether `at` is one of the login's files.
    fn holds(&self, at: &[String]) -> bool {
        let Some(rest) = at.strip_prefix(self.dir.as_slice()) else {
            return false;
        };
        match rest {
            [] => false,
            [name] if self.files.contains(name) => true,
            [first, ..] => self.folders.contains(first),
        }
    }
}

impl View {
    fn unreadable(&self) -> View {
        View {
            readable: false,
            places: self
                .places
                .iter()
                .map(|p| Place {
                    dir: p.dir.clone(),
                    path: p.path.clone(),
                    files: p.files.clone(),
                    folders: p.folders.clone(),
                })
                .collect(),
            always: self.always.clone(),
            outside: self.outside.clone(),
            spelled: self.spelled.clone(),
            names: self.names.clone(),
            backends: self.backends.clone(),
        }
    }
}

/// [`real`] of each, or its own spelling where a disk does not answer.
fn where_they_are(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    if folders.is_empty() {
        return folders;
    }
    let (say, hear) = mpsc::channel();
    let mut found = folders.clone();
    let asked = std::thread::Builder::new()
        .name("h7-login-folders".to_owned())
        .spawn(move || {
            for (n, folder) in folders.iter().enumerate() {
                if say.send((n, real(folder))).is_err() {
                    return;
                }
            }
        });
    if asked.is_ok() {
        let until = std::time::Instant::now() + FOLDERS_ANSWER;
        while let Ok((n, at)) =
            hear.recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
        {
            found[n] = at;
        }
    }
    found
}

/// How a text may write these folders: as given, with either slash, with
/// the doubled backslashes of JSON, and from `~`.
fn spellings(folders: &[PathBuf]) -> Vec<String> {
    let user = std::env::home_dir().filter(|h| h.is_absolute());
    let mut out = Vec::new();
    for folder in folders {
        let from_user = user.as_deref().and_then(|u| folder.strip_prefix(u).ok());
        let short = from_user.map(|rest| Path::new("~").join(rest));
        for path in short.iter().chain([folder]) {
            let text = path.to_string_lossy().to_ascii_lowercase();
            let text = text.trim_end_matches(['/', '\\']);
            // A root alone would take every path away.
            if !text.contains(['/', '\\']) {
                continue;
            }
            out.push(text.replace('\\', "/"));
            if cfg!(windows) {
                out.push(text.replace('/', "\\"));
                out.push(text.replace('/', "\\").replace('\\', "\\\\"));
            }
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out.dedup();
    out
}

// While a text is worked on, one private character stands for each marker,
// so that an account called "email" does not spoil another's marker.
const FOLDER_MARK: char = '\u{e0a0}';
const ACCOUNT_MARK: char = '\u{e0a1}';
const EMAIL_MARK: char = '\u{e0a2}';

fn open_marks(text: &str) -> String {
    text.replace(FOLDER_MARK, FOLDER_GONE)
        .replace(ACCOUNT_MARK, ACCOUNT_GONE)
        .replace(EMAIL_MARK, EMAIL_GONE)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `text` with every folder in `spelled` replaced, along with the rest of
/// its path. `None`: there is none in it. `strict`: a file's name may hold
/// spaces, so more is taken away rather than a part of one left.
fn cut_folders(text: &str, spelled: &[String], strict: bool) -> Option<String> {
    let low = text.to_ascii_lowercase();
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for folder in spelled {
        for (at, _) in low.match_indices(folder.as_str()) {
            let end = at + folder.len();
            let before = text[..at].chars().next_back();
            let after = text[end..].chars().next();
            // `/w` is neither in `/home/w` nor in `/w2`.
            let whole = !before.is_some_and(|c| is_word(c) || matches!(c, '.' | '-'))
                && !after.is_some_and(|c| is_word(c) || c == '-');
            if whole {
                hits.push((at, end));
            }
        }
    }
    hits.sort_by_key(|(at, end)| (*at, std::cmp::Reverse(*end)));
    let mut out = String::new();
    let mut done = 0;
    for (at, end) in hits {
        if at < done {
            continue;
        }
        out.push_str(&text[done..at]);
        out.push(FOLDER_MARK);
        done = end + rest_of_path(&text[end..], text[..at].chars().next_back(), strict);
    }
    if done == 0 {
        return None;
    }
    out.push_str(&text[done..]);
    Some(out)
}

/// How many bytes of `rest` still belong to the path before it.
fn rest_of_path(rest: &str, before: Option<char>, strict: bool) -> usize {
    if !rest.starts_with(['/', '\\']) {
        return 0;
    }
    let line = rest.split(['\n', '\r']).next().unwrap_or_default();
    if let Some(quote) = before.filter(|c| matches!(c, '"' | '\'' | '`'))
        && let Some(end) = line.find(quote)
    {
        // `\"` ends a quote inside a JSON text.
        return line[..end].trim_end_matches('\\').len();
    }
    let quoted = line.find(['"', '`', '<', '>']).unwrap_or(line.len());
    let line = &line[..quoted];
    if strict {
        let ends = [": ", ", ", " (", ") ", "; "]
            .iter()
            .filter_map(|e| line.find(e));
        return ends.min().unwrap_or(line.len());
    }
    let word = line.split(char::is_whitespace).next().unwrap_or_default();
    word.trim_end_matches(['.', ',', ':', ';', ')', '!', '?', '\''])
        .len()
}

/// `text` without the random part of every account id.
fn cut_ids(text: &str, backends: &[String]) -> String {
    let id_char = |c: char| c.is_ascii_alphanumeric() || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(dot) = rest.find('.') {
        let (head, tail) = rest.split_at(dot);
        let start = head.rfind(|c| !id_char(c)).map_or(0, |n| {
            n + head[n..].chars().next().map_or(0, char::len_utf8)
        });
        let backend = &head[start..];
        let random = tail[1..].find(|c| !id_char(c)).unwrap_or(tail.len() - 1);
        let random = &tail[1..=random];
        out.push_str(head);
        out.push('.');
        rest = &tail[1..];
        let is_id = backends.iter().any(|b| b == backend)
            && AccountId::parse(&format!("{backend}.{random}")).is_some();
        if is_id {
            out.push(ACCOUNT_MARK);
            rest = &rest[random.len()..];
        }
    }
    out.push_str(rest);
    out
}

fn cut_emails(text: &str) -> String {
    let local = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let domain = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let (head, tail) = (&rest[..at], &rest[at + 1..]);
        let from = head.trim_end_matches(local).len();
        let to = tail.find(|c| !domain(c)).unwrap_or(tail.len());
        let host = tail[..to].trim_end_matches(['.', '-']);
        // `pkg@1.2.3` is a version.
        let top = host.rsplit_once('.').map(|(_, top)| top);
        let is_email = from < head.len()
            && top.is_some_and(|t| t.chars().count() > 1 && t.chars().all(char::is_alphabetic));
        if is_email {
            out.push_str(&head[..from]);
            out.push(EMAIL_MARK);
            rest = &tail[host.len()..];
        } else {
            out.push_str(&rest[..=at]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// `text` without `names` (longest first) where they stand as whole words.
fn cut_names(text: &str, names: &[String], any_case: bool) -> String {
    if names.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut before = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let starts = |name: &&String| -> Option<usize> {
            let first = name.chars().next()?;
            if before.is_some_and(is_word) && is_word(first) {
                return None;
            }
            let len = starts_with(rest, name, any_case)?;
            let last = name.chars().next_back()?;
            let next = rest[len..].chars().next();
            (!(is_word(last) && next.is_some_and(is_word))).then_some(len)
        };
        if let Some(len) = names.iter().find_map(|n| starts(&n)) {
            out.push(ACCOUNT_MARK);
            before = rest[..len].chars().next_back();
            rest = &rest[len..];
        } else {
            out.push(c);
            before = Some(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The bytes of `text` that spell `name` at its start.
fn starts_with(text: &str, name: &str, any_case: bool) -> Option<usize> {
    if !any_case {
        return text.starts_with(name).then_some(name.len());
    }
    let mut chars = text.char_indices();
    for want in name.chars() {
        let (_, have) = chars.next()?;
        if have != want && !have.to_lowercase().eq(want.to_lowercase()) {
            return None;
        }
    }
    Some(chars.next().map_or(text.len(), |(at, _)| at))
}

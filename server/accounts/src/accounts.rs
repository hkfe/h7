//! One reading of `accounts.toml`, and every change to it. Changes are made
//! inside [`crate::AccountsFile::update`]; nothing here writes the file.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AccountsError, Gone};
use crate::file::FILE;
use crate::folder::{self, Around};
use crate::id::{AccountId, backend_of, is_backend, is_main};
use crate::name::{self, MAIN, check_name};

/// The version of the file this H7 writes, and the only one it reads.
const VERSION: u32 = 1;

type Result<T, E = AccountsError> = std::result::Result<T, E>;

/// The accounts of one H7 home. A main login has no entry: it is the
/// backend's own id, and always exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accounts {
    version: u32,
    /// The `H7_HOME` this file was written in.
    home: PathBuf,
    /// Backend to the account its new threads start on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    default: BTreeMap<String, String>,
    /// Backend to its folder variable's value for Main; "" is "not set".
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    main: BTreeMap<String, String>,
    /// Backend to how often Main became another login: its folder changed,
    /// or another person signed in there.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    main_login: BTreeMap<String, u32>,
    #[serde(default, rename = "account", skip_serializing_if = "Vec::is_empty")]
    accounts: Vec<Account>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    agreed: Vec<Agreed>,
    /// Settings files the user was told about and accepted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paid_by: Vec<PaidBy>,
    /// The `H7_HOME` it is read in.
    #[serde(skip)]
    here: PathBuf,
}

/// An added account. A removed one stays, so that old threads can show its
/// name and its id is never given out again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    /// The names it had before: texts from then hold them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    /// Absolute, and handed to the provider's program byte for byte: a
    /// login can be tied to the exact spelling.
    pub folder: PathBuf,
    #[serde(default)]
    pub made_by_h7: bool,
    /// The user confirmed who is signed in there.
    #[serde(default)]
    pub ready: bool,
    /// Nobody was confirmed yet, or somebody signed in who was not: "the
    /// same as before" would not say who.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unsure: bool,
    /// Somebody was confirmed at some time: the chats and the agreements are
    /// theirs, also while a later login is not confirmed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub confirmed: bool,
    /// Counts logins and changes of folder: a process that started under
    /// another count has another login.
    #[serde(default)]
    pub login: u32,
    /// Counts how often another person may have signed in: the chats and
    /// the agreements from before are not theirs.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub person: u32,
    #[serde(default)]
    pub removed: bool,
    /// The home its folder belongs to, when that is not the file's: the
    /// home was moved or copied, and nobody named the folder again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    home: Option<PathBuf>,
}

/// The user agreed that text may go from one login to another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agreed {
    pub from: String,
    pub to: String,
}

/// The user knows that a setting can make somebody else pay for what runs
/// on an account. Another setting, or the same one in another file, is
/// asked about anew.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaidBy {
    pub account: String,
    /// The settings file, absolute.
    pub file: String,
    /// The setting's name. Never its value.
    pub sets: String,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Account {
    pub fn backend(&self) -> &str {
        self.id.backend()
    }

    /// Writes and removes a small file in the folder, to find a full or
    /// read-only disk. Blocks.
    pub fn check_writable(&self) -> Result<()> {
        folder::writable(&self.folder).map_err(|source| AccountsError::NotWritable {
            name: self.name.clone(),
            source,
        })
    }

    fn missing(&self, why: Gone) -> AccountsError {
        AccountsError::Missing {
            backend: self.backend().to_owned(),
            name: self.name.clone(),
            folder: self.folder.clone(),
            why,
        }
    }

    fn gone(&self) -> AccountsError {
        AccountsError::Removed {
            backend: self.backend().to_owned(),
            name: self.name.clone(),
        }
    }

    fn not_ready(&self) -> AccountsError {
        AccountsError::NotReady {
            backend: self.backend().to_owned(),
            name: self.name.clone(),
        }
    }
}

// Reading.
impl Accounts {
    /// No accounts: what a home without the file has.
    pub(crate) fn none(here: &Path) -> Accounts {
        Accounts {
            version: VERSION,
            home: here.to_owned(),
            default: BTreeMap::new(),
            main: BTreeMap::new(),
            main_login: BTreeMap::new(),
            accounts: Vec::new(),
            agreed: Vec::new(),
            paid_by: Vec::new(),
            here: here.to_owned(),
        }
    }

    /// The accounts of `backend` in the order they were added, without the
    /// removed ones and without Main.
    pub fn of<'a>(&'a self, backend: &'a str) -> impl Iterator<Item = &'a Account> {
        self.accounts
            .iter()
            .filter(move |a| !a.removed && a.backend() == backend)
    }

    /// Every account ever added, removed ones too, of all providers.
    pub fn all(&self) -> &[Account] {
        &self.accounts
    }

    /// The account with this id, also a removed one.
    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id.as_str() == id)
    }

    /// What people call this login: "Main", or the account's name (also a
    /// removed one's). `None` for an id nobody knows.
    pub fn name_of(&self, id: &str) -> Option<&str> {
        if is_main(id) {
            return Some("Main");
        }
        self.get(id).map(|a| a.name.as_str())
    }

    /// The id of the login of `backend` that somebody typed as `text`: its
    /// name as [`crate::name_key`] compares them, `main`, or an id.
    /// `provider` is how the backend is shown, for the error.
    pub fn find(&self, backend: &str, provider: &str, text: &str) -> Result<String> {
        let key = name::name_key(text);
        if key == MAIN || key == backend {
            return Ok(backend.to_owned());
        }
        // Two in an older file can look the same: the exact one is meant.
        let typed = name::typed(text);
        self.of(backend)
            .find(|a| name::typed(&a.name) == typed)
            .or_else(|| {
                self.of(backend)
                    .find(|a| name::name_key(&a.name) == key || a.id.as_str() == key)
            })
            .map(|a| a.id.to_string())
            .ok_or_else(|| AccountsError::Unknown {
                provider: provider.to_owned(),
                text: text.trim().to_owned(),
                have: std::iter::once(MAIN.to_owned())
                    .chain(self.of(backend).map(|a| a.name.clone()))
                    .collect(),
            })
    }

    /// The login new threads of `backend` start on: an account's id, or the
    /// backend's own for Main.
    pub fn default_for<'a>(&'a self, backend: &'a str) -> &'a str {
        self.default.get(backend).map_or(backend, String::as_str)
    }

    /// The account and its folder, when the folder is there and is this
    /// account's. For signing in; to start a process use [`Self::usable`].
    /// Blocks.
    pub fn with_folder(&self, id: &str) -> Result<&Account> {
        let account = self.known(id)?;
        let home = account.home.as_ref().unwrap_or(&self.home);
        if !folder::same(home, &self.here) {
            return Err(account.missing(Gone::OtherHome));
        }
        folder::check(&account.folder, &account.id).map_err(|why| account.missing(why))?;
        Ok(account)
    }

    /// The account, when a process may start on it now: known, not removed,
    /// its folder there and marked, its login confirmed. The error is final:
    /// no other account may stand in. Blocks.
    pub fn usable(&self, id: &str) -> Result<&Account> {
        let account = self.with_folder(id)?;
        if account.ready {
            Ok(account)
        } else {
            Err(account.not_ready())
        }
    }

    /// Whether Main of `backend` is still the login it was when its first
    /// account was added. `value` is the folder variable as this process
    /// has it, `usual` where the program keeps Main's login without one.
    /// With only one login nothing is checked, except that Main is never an
    /// account's folder. Blocks, but on no disk except that of Main's own
    /// folder.
    pub fn check_main(
        &self,
        backend: &str,
        value: Option<&OsStr>,
        usual: Option<&Path>,
    ) -> Result<()> {
        self.not_an_account(backend, value, usual)?;
        if self.of(backend).next().is_none() {
            return Ok(());
        }
        // No record: somebody edited the file. Main could be anything.
        match (self.main.get(backend), main_text(value)) {
            (Some(old), Ok(new)) if *old == new => Ok(()),
            _ => Err(AccountsError::MainChanged {
                backend: backend.to_owned(),
            }),
        }
    }

    /// The recorded value of Main's folder variable: `Some("")` when it was
    /// not set, `None` when nothing was recorded.
    pub fn main_folder(&self, backend: &str) -> Option<&str> {
        self.main.get(backend).map(String::as_str)
    }

    /// Which login Main of `backend` is: another count than before is another
    /// folder, which has none of the chats of the one before, or another
    /// person.
    pub fn main_login(&self, backend: &str) -> u32 {
        self.main_login.get(backend).copied().unwrap_or_default()
    }

    /// Whose the login `id` is: a chat goes on only under the count it was
    /// made under.
    pub fn person(&self, id: &str) -> u32 {
        match is_main(id) {
            true => self.main_login(id),
            false => self.get(id).map_or(0, |a| a.person),
        }
    }

    /// Every folder that holds or held a login, for the file protection and
    /// for taking paths out of texts: also of removed accounts, and the
    /// recorded Main folders.
    pub fn folders(&self) -> BTreeSet<&Path> {
        self.accounts
            .iter()
            .map(|a| a.folder.as_path())
            .chain(self.main_folders())
            .collect()
    }

    /// The accounts whose running processes must stop now that `new` is the
    /// list: removed or gone, not ready, signed in again, or moved.
    pub fn to_stop(&self, new: &Accounts) -> Vec<&AccountId> {
        self.accounts
            .iter()
            .filter(|old| {
                new.get(old.id.as_str()).is_none_or(|a| {
                    a.removed || !a.ready || a.login != old.login || a.folder != old.folder
                })
            })
            .map(|a| &a.id)
            .collect()
    }

    /// What the user agreed to, oldest first.
    pub fn agreed(&self) -> &[Agreed] {
        &self.agreed
    }

    pub fn has_agreed(&self, from: &str, to: &str) -> bool {
        self.agreed.iter().any(|a| a.from == from && a.to == to)
    }

    /// The settings files the user accepted, oldest first.
    pub fn paid_by(&self) -> &[PaidBy] {
        &self.paid_by
    }

    /// The logins the user must be asked about before the conversation moves
    /// to `target`: empty, or every login in `seen` whose text it holds and
    /// for which that direction was not agreed.
    ///
    /// `seen` is every login a message of the thread was sent to, also one
    /// whose turn failed. `hands_over` is whether the next message will send
    /// text at all. Where only main logins are involved nothing is asked.
    pub fn needs_ok<'a>(
        &self,
        seen: impl IntoIterator<Item = &'a str>,
        target: &str,
        hands_over: bool,
    ) -> Vec<String> {
        if !hands_over {
            return Vec::new();
        }
        let mut from: Vec<&str> = Vec::new();
        for id in seen {
            if id != target && !from.contains(&id) {
                from.push(id);
            }
        }
        if is_main(target) && from.iter().all(|id| is_main(id)) {
            return Vec::new();
        }
        from.retain(|id| !self.has_agreed(id, target));
        from.into_iter().map(str::to_owned).collect()
    }

    /// The account `id`, or why it is no longer one.
    fn known(&self, id: &str) -> Result<&Account> {
        match self.get(id) {
            Some(a) if a.removed => Err(a.gone()),
            Some(a) => Ok(a),
            None => Err(AccountsError::UnknownId(id.to_owned())),
        }
    }

    fn main_folders(&self) -> impl Iterator<Item = &Path> {
        self.main
            .values()
            .map(Path::new)
            .filter(|p| p.is_absolute())
    }

    /// Refuses a folder of Main that is an account's: H7 was started from
    /// inside one of its threads, or from a shell set up for that account,
    /// or the usual folder is a link to it now.
    ///
    /// The marker tells, also of an account this list does not name: another
    /// H7 home's, or one of a list that was deleted. No account's folder is
    /// looked at, as its disk may not answer; one that lost its marker is
    /// known by its path.
    fn not_an_account(
        &self,
        backend: &str,
        value: Option<&OsStr>,
        usual: Option<&Path>,
    ) -> Result<()> {
        let set = value.filter(|v| !v.is_empty()).map(Path::new);
        let Some(main) = set.or(usual).map(folder::plain) else {
            return Ok(());
        };
        let real = |path: &Path| fs::canonicalize(path).map(|p| folder::plain(&p));
        let there = real(&main).unwrap_or_else(|_| main.clone());
        let home = real(&self.here).unwrap_or_else(|_| self.here.clone());
        let marker = folder::marker(&main).ok().flatten();
        let is = |a: &&Account| {
            let in_home = a.folder.strip_prefix(&self.here);
            marker.as_deref() == Some(a.id.as_str())
                || a.folder == main
                || a.folder == there
                || in_home.is_ok_and(|rest| home.join(rest) == there)
        };
        let name = match self.accounts.iter().find(is) {
            Some(account) => account.name.clone(),
            None if folder::marked(&main) => "an added account".to_owned(),
            None => return Ok(()),
        };
        Err(AccountsError::MainIsAccount {
            backend: backend.to_owned(),
            name,
        })
    }
}

// Changing.
impl Accounts {
    /// Refuses a name that looks like the one of another account of `backend`. A
    /// removed account does not keep its name; `me` may change its case.
    fn free_name(&self, backend: &str, name: &str, me: Option<&str>) -> Result<String> {
        let name = check_name(backend, name)?;
        let key = name::name_key(name);
        if self
            .of(backend)
            .any(|a| name::name_key(&a.name) == key && Some(a.id.as_str()) != me)
        {
            return Err(AccountsError::BadName {
                name: name.to_owned(),
                why: "another account has it".to_owned(),
            });
        }
        Ok(name.to_owned())
    }

    /// Everything about a new account that can be refused before a folder is
    /// made for it. Returns the name as it will be stored.
    pub(crate) fn check_new(
        &self,
        backend: &str,
        name: &str,
        main: Option<&OsStr>,
    ) -> Result<String> {
        if !is_backend(backend) {
            return Err(AccountsError::UnknownId(backend.to_owned()));
        }
        let name = self.free_name(backend, name, None)?;
        self.not_an_account(backend, main, None)?;
        main_text(main)?;
        Ok(name)
    }

    /// The folder somebody chose for `me` (or for a new account), as it will
    /// be stored.
    pub(crate) fn check_folder(
        &self,
        folder: &Path,
        main: Option<&OsStr>,
        around: &Around,
        me: Option<&str>,
    ) -> Result<PathBuf> {
        let folder = folder::chosen(folder)?;
        let bad = |why: &str| {
            Err(AccountsError::BadFolder {
                folder: folder.clone(),
                why: why.to_owned(),
            })
        };
        folder::apart(&folder, &self.here, around)?;
        let main = main.filter(|v| !v.is_empty()).map(PathBuf::from);
        if self
            .main_folders()
            .chain(main.as_deref())
            .any(|m| folder::overlap(&folder, m))
        {
            return bad("the usual login is there");
        }
        // Removed accounts too: their chats are still in the folder.
        if self
            .accounts
            .iter()
            .filter(|a| Some(a.id.as_str()) != me)
            .any(|a| folder::overlap(&folder, &a.folder))
        {
            return bad("it is an account's folder already, or holds or is inside one");
        }
        Ok(folder)
    }

    /// Adds an account that is not signed in yet. Main's folder is recorded
    /// with the first one: until then another value changes nothing.
    pub(crate) fn push(
        &mut self,
        id: AccountId,
        name: String,
        folder: PathBuf,
        made_by_h7: bool,
        main: Option<&OsStr>,
    ) -> Result<()> {
        let backend = id.backend().to_owned();
        if self.of(&backend).next().is_none() {
            self.record_main(&backend, main_text(main)?);
        }
        self.accounts.push(Account {
            id,
            name,
            before: Vec::new(),
            folder,
            made_by_h7,
            ready: false,
            unsure: true,
            confirmed: false,
            login: 0,
            person: 0,
            removed: false,
            home: None,
        });
        Ok(())
    }

    /// Gives an account another name. Its id, folder and login stay.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<()> {
        self.added(id, "rename")?;
        let backend = self.known(id)?.backend().to_owned();
        let name = self.free_name(&backend, name, Some(id))?;
        let account = self.added(id, "rename")?;
        let old = std::mem::replace(&mut account.name, name);
        if old != account.name && !account.before.contains(&old) {
            account.before.push(old);
        }
        Ok(())
    }

    /// Removes an account: its default and agreements go, its folder stays
    /// where it is. The entry stays, so that old threads can show the name.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let account = self.added(id, "remove")?;
        account.removed = true;
        account.ready = false;
        self.default.retain(|_, v| v != id);
        self.drop_agreed(id);
        self.paid_by.retain(|p| p.account != id);
        Ok(())
    }

    /// A login starts: nothing may run on the account until
    /// [`Self::end_login`]. Returns the count to end it with.
    pub fn begin_login(&mut self, id: &str) -> Result<u32> {
        let account = self.added(id, "sign in again on")?;
        account.confirmed |= account.ready;
        account.ready = false;
        account.unsure = true;
        account.login = account.login.wrapping_add(1);
        Ok(account.login)
    }

    /// The login that began with `count` ended with nobody signed in: the
    /// person before is still the last one there.
    pub fn no_login(&mut self, id: &str, count: u32) -> Result<()> {
        let account = self.added(id, "sign in again on")?;
        account.unsure &= account.login != count;
        Ok(())
    }

    /// The user confirmed who is signed in. Refused when another login or a
    /// new folder came in between: the answer was about something else.
    pub fn end_login(&mut self, id: &str, count: u32) -> Result<()> {
        let account = self.added(id, "sign in again on")?;
        if account.login != count {
            return Err(account.not_ready());
        }
        account.ready = true;
        account.unsure = false;
        account.confirmed = true;
        Ok(())
    }

    /// Names the folder of an account whose folder or `H7_HOME` was moved.
    /// It must hold this account's marker, and it needs a new login: a login
    /// that was copied must not be used in two places. Blocks.
    pub fn set_folder(&mut self, id: &str, folder: &Path, around: &Around) -> Result<()> {
        self.added(id, "move")?;
        let known = self.known(id)?;
        let old = known.home.as_ref().unwrap_or(&self.home).clone();
        let recorded = known.folder.clone();
        let folder = self.check_folder(folder, None, around, Some(id))?;
        let why = |why: &str| AccountsError::BadFolder {
            folder: folder.clone(),
            why: why.to_owned(),
        };
        // A copied home must not take the original's folders, also not one
        // that lies outside of it, nor those of the home that was copied
        // before.
        let copied = !folder::same(&old, &self.here) && old.is_dir();
        let theirs = folder::within(&folder, &old)
            || (old.join(FILE).exists() && folder::same(&folder, &recorded));
        if (copied && theirs) || folder::of_another_home(&folder, &self.here) {
            return Err(why("it belongs to the H7 home this one was copied from"));
        }
        let account = self.added(id, "move")?;
        folder::check(&folder, &account.id).map_err(|gone| match gone {
            Gone::OtherAccount => why("it is another account's folder"),
            Gone::Unreadable(kind) => why(&format!("it cannot be read ({kind})")),
            _ => why("it has no .h7-account file of this account"),
        })?;
        account.folder = folder;
        account.home = None;
        account.ready = false;
        account.login = account.login.wrapping_add(1);
        Ok(())
    }

    /// Where new threads of the login's provider start. A main login's id
    /// brings Main back.
    pub fn set_default(&mut self, id: &str) -> Result<()> {
        if is_main(id) {
            self.default.remove(id);
            return Ok(());
        }
        let backend = self.known(id)?.backend().to_owned();
        self.default.insert(backend, id.to_owned());
        Ok(())
    }

    /// Records that text may go from one login to the other. `from` may be a
    /// removed account: its threads must be able to leave it.
    pub fn agree(&mut self, from: &str, to: &str) -> Result<()> {
        if backend_of(from).is_none() {
            return Err(AccountsError::UnknownId(from.to_owned()));
        }
        if !is_main(to) {
            self.known(to)?;
        }
        if from != to && !self.has_agreed(from, to) {
            self.agreed.push(Agreed {
                from: from.to_owned(),
                to: to.to_owned(),
            });
        }
        Ok(())
    }

    /// Records that the user accepted a setting that can make somebody else
    /// pay for what runs on an added account.
    pub fn accept_payer(&mut self, payer: PaidBy) -> Result<()> {
        self.known(&payer.account)?;
        if !self.paid_by.contains(&payer) {
            self.paid_by.push(payer);
        }
        Ok(())
    }

    /// Takes an agreement back. Whether there was one.
    pub fn disagree(&mut self, from: &str, to: &str) -> bool {
        let before = self.agreed.len();
        self.agreed.retain(|a| a.from != from || a.to != to);
        self.agreed.len() != before
    }

    /// Somebody else may be signed in on `id` now: what the user agreed to
    /// was about the person before, and so were the chats
    /// ([`Self::person`]). Whether anything was agreed.
    pub fn forget_agreed(&mut self, id: &str) -> bool {
        if is_main(id) {
            self.another_main(id);
        } else if let Some(a) = self.accounts.iter_mut().find(|a| a.id.as_str() == id) {
            a.person = a.person.wrapping_add(1);
        }
        self.drop_agreed(id)
    }

    fn another_main(&mut self, backend: &str) {
        let count = self.main_login.entry(backend.to_owned()).or_default();
        *count = count.wrapping_add(1);
    }

    fn drop_agreed(&mut self, id: &str) -> bool {
        let before = self.agreed.len();
        self.agreed.retain(|a| a.from != id && a.to != id);
        self.agreed.len() != before
    }

    /// The user accepts the folder Main has now. What was agreed about the
    /// Main before does not hold for this one. The arguments are those of
    /// [`Self::check_main`]. Blocks.
    pub fn accept_main(
        &mut self,
        backend: &str,
        value: Option<&OsStr>,
        usual: Option<&Path>,
    ) -> Result<()> {
        if !is_backend(backend) {
            return Err(AccountsError::UnknownId(backend.to_owned()));
        }
        self.not_an_account(backend, value, usual)?;
        self.record_main(backend, main_text(value)?);
        Ok(())
    }

    fn record_main(&mut self, backend: &str, value: String) {
        if self.main.get(backend) != Some(&value) {
            self.drop_agreed(backend);
            if self.main.contains_key(backend) {
                self.another_main(backend);
            }
            self.main.insert(backend.to_owned(), value);
        }
    }

    /// The entry to change, or why it cannot be: Main, removed or unknown.
    fn added(&mut self, id: &str, verb: &'static str) -> Result<&mut Account> {
        if is_main(id) {
            return Err(AccountsError::IsMain(verb));
        }
        self.known(id)?;
        self.accounts
            .iter_mut()
            .find(|a| a.id.as_str() == id)
            .ok_or_else(|| AccountsError::UnknownId(id.to_owned()))
    }

    /// Makes the home it is read in the file's own. The accounts keep the
    /// home their folders belong to, so each stays missing until its folder
    /// is named again; a home that was moved back finds them.
    pub(crate) fn settle_here(&mut self) {
        if folder::same(&self.home, &self.here) {
            return;
        }
        let old = std::mem::replace(&mut self.home, self.here.clone());
        for account in &mut self.accounts {
            let home = account.home.take().unwrap_or_else(|| old.clone());
            account.home = Some(home).filter(|h| *h != self.here);
        }
    }
}

/// The value of a folder variable as the file holds it; "" is "not set",
/// which is also how the programs read an empty one.
fn main_text(value: Option<&OsStr>) -> Result<String> {
    let value = value.unwrap_or_default();
    match value.to_str() {
        Some(text) => Ok(text.to_owned()),
        None => Err(AccountsError::BadFolder {
            folder: PathBuf::from(value),
            why: "accounts.toml cannot hold this path".to_owned(),
        }),
    }
}

// The file's text.
impl Accounts {
    /// Reads the text of the file. Anything it does not know is an error: a
    /// field that was dropped here would be lost at the next change.
    pub(crate) fn parse(text: &str, here: &Path) -> Result<Accounts> {
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let broken = |e: toml::de::Error| {
            let at = match e.span() {
                Some(span) => {
                    let before = text.get(..span.start).unwrap_or(text);
                    format!("line {}", before.matches('\n').count() + 1)
                }
                None => "it is not valid".to_owned(),
            };
            AccountsError::Unreadable {
                at,
                why: e.message().to_owned(),
            }
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let Version { version } = toml::from_str(text).map_err(broken)?;
        if version != VERSION {
            let why = format!("it has version {version}, and this H7 reads version {VERSION}");
            return Err(AccountsError::Unreadable {
                at: why.clone(),
                why,
            });
        }
        let mut accounts: Accounts = toml::from_str(text).map_err(broken)?;
        accounts.here = here.to_owned();
        match accounts.problem() {
            None => Ok(accounts),
            Some((at, why)) => Err(AccountsError::Unreadable { at, why }),
        }
    }

    /// What the types let through: the place, without anything private, and
    /// the reason.
    fn problem(&self) -> Option<(String, String)> {
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (n, a) in self.accounts.iter().enumerate() {
            let at = format!("account number {}", n + 1);
            if !ids.insert(a.id.as_str()) {
                return Some((at, "its id is there twice".to_owned()));
            }
            if let Some(why) = name::misshapen(&a.name) {
                return Some((at, why.to_owned()));
            }
            if !a.removed && !names.insert((a.backend(), name::typed(&a.name))) {
                return Some((at, "two accounts of a provider have its name".to_owned()));
            }
        }
        for (backend, id) in &self.default {
            let main = id == backend && is_backend(backend);
            if !main && !self.of(backend).any(|a| a.id.as_str() == id) {
                let why = "it names no account of that provider";
                return Some(("[default]".to_owned(), why.to_owned()));
            }
        }
        let mut mains = self.main.keys().chain(self.main_login.keys());
        if !mains.all(|b| is_backend(b)) {
            return Some(("[main]".to_owned(), "it names no provider".to_owned()));
        }
        for a in &self.agreed {
            if backend_of(&a.from).is_none() || backend_of(&a.to).is_none() {
                let why = "it names something that is no login";
                return Some(("[[agreed]]".to_owned(), why.to_owned()));
            }
        }
        if self.paid_by.iter().any(|p| self.get(&p.account).is_none()) {
            let why = "it names no account";
            return Some(("[[paid_by]]".to_owned(), why.to_owned()));
        }
        None
    }

    pub(crate) fn to_text(&self) -> std::result::Result<String, toml::ser::Error> {
        toml::to_string(self)
    }
}

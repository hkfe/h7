//! The logins the threads' processes start on. A backend's own id is its
//! main login ("Main"): the server's environment as it is. An added
//! account's id (`<backend>.<8 letters and digits>`) is the same program in
//! the account's own folder.
//!
//! A process starts on the login the thread names, or not at all: nothing
//! here picks another one. The accounts file is read again at every check,
//! and [`Logins::watch`] notices a change while nobody asks.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use h7_accounts::{Account, Accounts, AccountsError, AccountsFile, is_main};
use h7_backend_contract::{BackendManifest, EnvChanges};
use h7_backend_runtime::login::{Status, ask_status};
use h7_backend_runtime::{BoxFuture, SessionStart, TaintPolicy};

use crate::ThreadError;
use crate::codes;
use crate::host::{EngineFactory, host_addr};
use crate::payers::{self, Payer};
use crate::pool::Prestarted;

/// How often the accounts file is looked at.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);

/// How long the disk of a login folder may take to answer.
pub const CHECK_LIMIT: Duration = Duration::from_secs(2);

/// Which login of an account a process has. The account's count of logins
/// never goes back, so another count is another login, maybe of somebody
/// else; and somebody can write another folder into the file. For a main
/// login it counts as [`Accounts::person`] does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Login {
    pub count: u32,
    /// The folder's hash: enough to see that it changed.
    pub folder: u64,
}

impl Login {
    /// The login of `account` as the list has it.
    pub fn of(account: &Account) -> Login {
        let mut folder = DefaultHasher::new();
        account.folder.hash(&mut folder);
        Login {
            count: account.login,
            folder: folder.finish(),
        }
    }
}

/// The accounts of an H7 home, and the environment its processes inherit.
pub struct Logins {
    file: AccountsFile,
    /// The server's environment. No `Debug`: it can hold keys.
    env: Vec<(OsString, OsString)>,
    /// The list as it was read last. `None`: it never could be.
    list: RwLock<Option<Arc<Accounts>>>,
    /// Held for a read of the file, so that `list` never goes back.
    reading: Mutex<()>,
    /// One check at a time for each login, so that a disk that does not
    /// answer holds one thread of the runtime and not one for each message.
    checking: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    limit: Duration,
}

impl Logins {
    /// The accounts in `home` (`H7_HOME`) for a server whose environment is
    /// `env`. Reads the file. Blocks.
    pub fn open(home: &Path, env: impl IntoIterator<Item = (OsString, OsString)>) -> Arc<Logins> {
        let logins = Logins {
            file: AccountsFile::new(home),
            env: env.into_iter().collect(),
            list: RwLock::new(None),
            reading: Mutex::new(()),
            checking: Mutex::default(),
            limit: CHECK_LIMIT,
        };
        if let Err(e) = logins.read() {
            warn_unreadable(&e);
        }
        Arc::new(logins)
    }

    /// Reads the file every [`WATCH_EVERY`] until the last handle is
    /// dropped: a thread that runs on an account that was removed stops
    /// without being asked. Call it in a tokio runtime.
    pub fn watch(self: &Arc<Self>) {
        let logins = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut readable = true;
            loop {
                tokio::time::sleep(WATCH_EVERY).await;
                let Some(logins) = logins.upgrade() else {
                    return;
                };
                let read = tokio::task::spawn_blocking(move || logins.read().map(drop));
                match read.await {
                    Ok(Ok(())) => readable = true,
                    Ok(Err(e)) => {
                        if std::mem::take(&mut readable) {
                            warn_unreadable(&e);
                        }
                    }
                    Err(_) => return,
                }
            }
        });
    }

    fn list(&self) -> Option<Arc<Accounts>> {
        let list = self.list.read().unwrap_or_else(PoisonError::into_inner);
        list.clone()
    }

    /// The file as it is now.
    fn read(&self) -> Result<Arc<Accounts>, AccountsError> {
        let _one = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Arc::new(self.file.read()?);
        let mut list = self.list.write().unwrap_or_else(PoisonError::into_inner);
        *list = Some(now.clone());
        Ok(now)
    }

    /// The server's value of the variable `name`.
    fn var(&self, name: &str) -> Option<&OsStr> {
        let is = |have: &OsStr| match cfg!(windows) {
            true => have.eq_ignore_ascii_case(name),
            false => have == name,
        };
        self.env
            .iter()
            .find(|(have, _)| is(have))
            .map(|(_, value)| value.as_os_str())
    }

    /// The user's home folder, where a program of this server looks for it.
    fn user_home(&self) -> Option<PathBuf> {
        let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let set = self.var(var).filter(|v| !v.is_empty());
        set.map(PathBuf::from).or_else(std::env::home_dir)
    }

    /// The account `id` of the backend, or `None` for its main login, when a
    /// process may start on it now. The error is final: no other login may
    /// stand in.
    pub async fn check(
        self: &Arc<Self>,
        manifest: &BackendManifest,
        id: &str,
    ) -> Result<Option<Account>, AccountsError> {
        // Without the table it has one login, and nothing to mix up.
        let Some(table) = &manifest.accounts else {
            return Ok(None);
        };
        let main = self.var(&table.folder_env).map(OsStr::to_owned);
        let usual = table.default_folder.as_ref();
        let usual = usual.and_then(|f| Some(self.user_home()?.join(f)));
        let (logins, login) = (self.clone(), id.to_owned());
        let value = main.clone();
        let look = move || logins.look(&login, value.as_deref(), usual.as_deref());
        let found = self.in_time(id, look).await;
        found.unwrap_or_else(|| Err(self.no_answer(id, main)))
    }

    /// What `work`, which may block on the disk of `id`, comes to; `None`
    /// when it takes too long.
    async fn in_time<T: Send + 'static>(
        &self,
        id: &str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let turn = {
            let mut checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
            checking.entry(id.to_owned()).or_default().clone()
        };
        let work = async move {
            let turn = turn.lock_owned().await;
            // It goes on after the time limit, and keeps its turn.
            tokio::task::spawn_blocking(move || {
                let _turn = turn;
                work()
            })
            .await
        };
        tokio::time::timeout(self.limit, work).await.ok()?.ok()
    }

    /// Why nothing can be written in the folder of the account `id`: asked
    /// after something failed there, as a full or read-only disk can be the
    /// cause. `None` for a main login, and when that is not it.
    pub(crate) async fn not_writable(&self, id: &str) -> Option<AccountsError> {
        let account = self.list()?.get(id)?.clone();
        let look = move || account.check_writable();
        match self.in_time(id, look).await {
            Some(Err(why)) => Some(why),
            _ => None,
        }
    }

    fn no_answer(&self, id: &str, main: Option<OsString>) -> AccountsError {
        let list = self.list();
        let list = list.as_deref();
        let folder = match list.and_then(|l| l.get(id)) {
            Some(account) => account.folder.clone(),
            None => main.map_or_else(|| self.file.path(), PathBuf::from),
        };
        let name = match list.and_then(|l| l.name_of(id)) {
            Some(name) => name,
            None if is_main(id) => "Main",
            None => id,
        };
        AccountsError::NoAnswer {
            name: name.to_owned(),
            folder,
        }
    }

    /// [`Self::check`] on a thread that may block.
    fn look(
        &self,
        id: &str,
        main: Option<&OsStr>,
        usual: Option<&Path>,
    ) -> Result<Option<Account>, AccountsError> {
        let read = self.read();
        if !is_main(id) {
            return read?.usable(id).map(|a| Some(a.clone()));
        }
        // Main goes on with a list that cannot be read, but still never in
        // the folder of an account.
        let list = read.ok().or_else(|| self.list());
        let list = list.unwrap_or_else(|| Arc::new(self.file.none()));
        list.check_main(id, main, usual)?;
        Ok(None)
    }

    /// Whether a process that started on `login` of `id` still has it, by
    /// the list as it was read last.
    pub(crate) fn holds(&self, id: &str, login: Login) -> bool {
        let same = |list: Arc<Accounts>| {
            let account = list.get(id);
            account.is_some_and(|a| !a.removed && a.ready && Login::of(a) == login)
        };
        match is_main(id) {
            true => self.main(id) == login,
            false => self.list().is_none_or(same),
        }
    }

    /// The login of a process that starts on the main login `id` now.
    pub(crate) fn main(&self, id: &str) -> Login {
        Login {
            count: self.person(id).unwrap_or_default(),
            folder: 0,
        }
    }

    /// How often another person or folder took over the login `id`, by the
    /// list as it was read last. `None`: it never could be.
    pub(crate) fn person(&self, id: &str) -> Option<u32> {
        self.list().map(|l| l.person(id))
    }

    /// [`Self::person`] by the file as it is now. A main login goes on with
    /// a list that cannot be read.
    pub async fn person_now(self: &Arc<Self>, id: &str) -> Result<u32, AccountsError> {
        match self.now().await {
            Ok(list) => Ok(list.person(id)),
            Err(_) if is_main(id) => Ok(self.person(id).unwrap_or_default()),
            Err(e) => Err(e),
        }
    }

    /// Whether the user removed the account `id`, by the list as it was read
    /// last.
    pub(crate) fn removed(&self, id: &str) -> bool {
        let list = self.list();
        list.is_some_and(|l| l.get(id).is_some_and(|a| a.removed))
    }

    /// Whether any account was ever added, by the file as it is now.
    pub async fn any_added(self: &Arc<Self>) -> Result<bool, AccountsError> {
        Ok(!self.now().await?.all().is_empty())
    }

    /// The file as it is now.
    pub(crate) async fn now(self: &Arc<Self>) -> Result<Arc<Accounts>, AccountsError> {
        let logins = self.clone();
        let read = self.in_time("", move || logins.read()).await;
        read.unwrap_or_else(|| {
            Err(AccountsError::NoAnswer {
                name: "H7".to_owned(),
                folder: self.file.path(),
            })
        })
    }

    /// Changes the file. It waits for whoever else is changing it.
    pub(crate) async fn update(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Accounts) -> Result<(), AccountsError> + Send + 'static,
    ) -> Result<(), AccountsError> {
        let logins = self.clone();
        let done = tokio::task::spawn_blocking(move || {
            logins.file.update(change)?;
            logins.read().map(drop)
        });
        let stopped = |e| AccountsError::NotSaved(std::io::Error::other(e));
        done.await.unwrap_or_else(|e| Err(stopped(e)))
    }

    /// The logins that must be asked about before the text of `seen` goes to
    /// `target`: [`Accounts::needs_ok`] by the file as it is now. While only
    /// main logins are involved the file does not matter.
    pub(crate) async fn needs_ok(
        self: &Arc<Self>,
        seen: &BTreeSet<String>,
        target: &str,
    ) -> Result<Vec<String>, AccountsError> {
        if is_main(target) && seen.iter().all(|id| is_main(id)) {
            return Ok(Vec::new());
        }
        let seen = seen.iter().map(String::as_str);
        Ok(self.now().await?.needs_ok(seen, target, true))
    }

    /// The settings of a project in `cwd` and of the account `id` itself
    /// that can make somebody else pay, without those the user accepted.
    /// `None`: a disk did not answer. Nothing is asked about a main login,
    /// which uses what the user has set up.
    pub(crate) async fn payers(
        self: &Arc<Self>,
        manifest: &BackendManifest,
        id: &str,
        cwd: &Path,
    ) -> Result<Option<Vec<Payer>>, AccountsError> {
        let mut found = self.all_payers(manifest, id, cwd).await?;
        if let Some(found) = found.as_mut().filter(|f| !f.is_empty()) {
            let list = self.now().await?;
            found.retain(|p| !list.paid_by().contains(&p.key));
        }
        Ok(found)
    }

    /// [`Self::payers`] with those the user accepted.
    pub(crate) async fn all_payers(
        self: &Arc<Self>,
        manifest: &BackendManifest,
        id: &str,
        cwd: &Path,
    ) -> Result<Option<Vec<Payer>>, AccountsError> {
        let Some(table) = manifest.accounts.clone().filter(|_| !is_main(id)) else {
            return Ok(Some(Vec::new()));
        };
        let Some(account) = self.now().await?.get(id).cloned() else {
            return Ok(Some(Vec::new()));
        };
        let turn = format!("{id} in {}", cwd.display());
        let cwd = cwd.to_owned();
        let look = move || payers::find(&table, &account, &cwd);
        Ok(self.in_time(&turn, look).await)
    }

    /// Asks the program of `manifest` who is signed in on `id`, for at most
    /// `limit`, in the environment a session there gets. `own` is set or
    /// removed besides. `None`: nobody can say, and no cause is given, as it
    /// could hold a path.
    pub async fn status(
        self: &Arc<Self>,
        manifest: &BackendManifest,
        folder: Option<&Path>,
        own: &EnvChanges,
        limit: Duration,
    ) -> Option<Status> {
        let (install, table) = (manifest.install.as_ref()?, manifest.accounts.as_ref()?);
        let env = match folder {
            None => {
                // What this server has as Main may be another login than the
                // user's Main; its state would be shown under the wrong name.
                self.check(manifest, &manifest.backend.id).await.ok()?;
                manifest.without_nested(own)
            }
            Some(folder) => {
                manifest
                    .account_env(folder, self.inherited(), own)
                    .ok()?
                    .env
            }
        };
        // A folder of nobody's project: a project's settings must not answer.
        let path = self.file.path();
        let cwd = path.parent()?;
        ask_status(install, table, &env, cwd, limit).await.ok()
    }

    /// The login new threads of `backend` start on.
    pub(crate) async fn default_for(
        self: &Arc<Self>,
        backend: &str,
    ) -> Result<String, AccountsError> {
        Ok(self.now().await?.default_for(backend).to_owned())
    }

    /// Whether `backend` has added accounts, by the file as it is now.
    pub(crate) async fn several(self: &Arc<Self>, backend: &str) -> Result<bool, AccountsError> {
        Ok(self.now().await?.of(backend).next().is_some())
    }

    /// What people call the login `id`, without its provider.
    pub(crate) fn name_of(&self, id: &str) -> String {
        let list = self.list();
        let name = list.as_deref().and_then(|l| l.name_of(id));
        match name {
            Some(name) => name.to_owned(),
            None if is_main(id) => "Main".to_owned(),
            None => id.to_owned(),
        }
    }

    /// The names of the variables a process of this server inherits.
    pub fn inherited(&self) -> impl Iterator<Item = &OsString> {
        self.env.iter().map(|(name, _)| name)
    }

    /// The name for people of the login `id` of a backend called `backend`:
    /// with the account's, once the backend has more than one login.
    pub(crate) fn shown(&self, backend: &str, id: &str) -> String {
        let list = self.list();
        let name = list
            .as_deref()
            .filter(|l| !is_main(id) || l.of(id).next().is_some())
            .and_then(|l| l.name_of(id));
        match name {
            Some(name) => format!("{backend} ({name})"),
            None => backend.to_owned(),
        }
    }

    /// `factory`, a backend's own, for starts that belong to no thread: each
    /// one checks the main login first.
    pub fn guard(self: &Arc<Self>, factory: Arc<dyn EngineFactory>) -> Arc<dyn EngineFactory> {
        Arc::new(MainFactory {
            logins: self.clone(),
            base: factory,
        })
    }
}

fn warn_unreadable(e: &AccountsError) {
    // Not the detail: it can quote the file.
    tracing::warn!(code = e.code(), "{}", e.without_paths());
}

/// See [`Logins::guard`].
struct MainFactory {
    logins: Arc<Logins>,
    base: Arc<dyn EngineFactory>,
}

impl EngineFactory for MainFactory {
    fn manifest(&self) -> &BackendManifest {
        self.base.manifest()
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        self.base.taint()
    }

    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let (logins, base) = (self.logins.clone(), self.base.clone());
        let start = start.clone();
        Box::pin(async move {
            let manifest = base.manifest();
            let checked = logins.check(manifest, &manifest.backend.id).await;
            checked.map_err(|why| ThreadError::login(&host_addr(), why))?;
            base.start(&start).await
        })
    }
}

/// A backend on one of its added accounts: the same program, in the
/// account's folder and without the variables that name another login. The
/// caller has checked that the account can be used.
pub struct AccountFactory {
    logins: Arc<Logins>,
    base: Arc<dyn EngineFactory>,
    manifest: BackendManifest,
    folder: PathBuf,
}

impl AccountFactory {
    pub(crate) fn new(
        logins: Arc<Logins>,
        base: Arc<dyn EngineFactory>,
        account: &Account,
    ) -> AccountFactory {
        let mut manifest = base.manifest().clone();
        manifest.backend.name = format!("{} ({})", manifest.backend.name, account.name);
        manifest.backend.id = account.id.to_string();
        AccountFactory {
            logins,
            base,
            manifest,
            folder: account.folder.clone(),
        }
    }
}

impl EngineFactory for AccountFactory {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        self.base.taint()
    }

    /// `start` itself stays as it is: a session keeps it, and must never
    /// hold the folder.
    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let inherited = self.logins.inherited();
        match start.on_account(self.base.manifest(), &self.folder, inherited) {
            Ok((mut start, left_out)) => {
                let table = self.base.manifest().accounts.iter();
                if start.model.is_some() {
                    for (name, value) in table.flat_map(|t| &t.model_env) {
                        start.env.insert(name.clone(), Some(value.clone()));
                    }
                }
                let account = &self.manifest.backend.id;
                tracing::debug!(%account, ?left_out, "started without these variables");
                self.base.start(&start)
            }
            Err(e) => {
                let e = ThreadError::Session {
                    addr: host_addr(),
                    code: codes::THREAD_SESSION_FAILED,
                    source: ThreadError::source_of(e),
                };
                Box::pin(async move { Err(e) })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_accounts::{Around, NewAccount};

    use super::*;

    fn manifest() -> BackendManifest {
        let toml = "[backend]\nid = \"agent\"\nname = \"Agent\"\nkind = \"cli\"\n\
                    protocol = \"p\"\n\n[install]\nprogram = \"agent\"\n\n\
                    [accounts]\nfolder_env = \"AGENT_HOME\"\nlogin = [\"in\"]\n\
                    logout = [\"out\"]\nstatus = [\"status\"]\nlogin_files = [\"auth.json\"]\n";
        BackendManifest::parse(toml).unwrap()
    }

    #[tokio::test]
    async fn a_disk_that_does_not_answer_refuses_in_time_and_only_its_own_account() {
        let home = tempfile::tempdir().unwrap();
        let file = AccountsFile::new(home.path());
        let mut ids = Vec::new();
        for name in ["Work", "Lab"] {
            let new = NewAccount {
                backend: "agent",
                name,
                folder: None,
                main: None,
                around: Around::default(),
            };
            let id = file.add(&new).unwrap().id.to_string();
            let count = file.update(|a| a.begin_login(&id)).unwrap();
            file.update(|a| a.end_login(&id, count)).unwrap();
            ids.push(id);
        }
        let mut logins = Logins::open(home.path(), []);
        Arc::get_mut(&mut logins).unwrap().limit = Duration::from_millis(100);
        // A check that never comes back has its turn.
        let turn = Arc::<tokio::sync::Mutex<()>>::default();
        let stuck = turn.clone().lock_owned().await;
        logins.checking.lock().unwrap().insert(ids[0].clone(), turn);

        let agent = manifest();
        let e = logins.check(&agent, &ids[0]).await.unwrap_err();
        assert_eq!(e.code(), h7_errors::codes::ACCOUNT_MISSING.as_str());
        assert!(e.to_string().starts_with("Work's folder does not answer"));
        let lab = logins.check(&agent, &ids[1]).await.unwrap().unwrap();
        assert_eq!(lab.name, "Lab");
        assert_eq!(logins.check(&agent, "agent").await.unwrap(), None);
        // It answers again.
        drop(stuck);
        assert!(logins.check(&agent, &ids[0]).await.is_ok());
    }
}

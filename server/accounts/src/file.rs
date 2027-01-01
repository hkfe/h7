//! `<H7_HOME>/accounts.toml`: read whole, changed under a lock, replaced
//! whole. Whoever reads sees the old file or the new one.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use h7_store::atomic;

use crate::folder::{self, Around};
use crate::{Account, AccountId, Accounts, AccountsError};

pub const FILE: &str = "accounts.toml";

/// Held while the file is changed. It stays there, empty.
pub const LOCK: &str = "accounts.toml.lock";

/// Far more than thousands of accounts need.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

const HEADER: &str = "# The accounts H7 knows. Change them with `h7 account`: H7 rewrites this file,\n\
                      # and comments are not kept. It holds no password and no token.\n\n";

type Result<T> = std::result::Result<T, AccountsError>;

/// The accounts file of one H7 home. It keeps nothing open and nothing in
/// memory: every [`Self::read`] is the file as it is now.
#[derive(Clone, Debug)]
pub struct AccountsFile {
    home: PathBuf,
}

/// What [`AccountsFile::add`] needs to know.
#[derive(Clone, Copy, Debug)]
pub struct NewAccount<'a> {
    /// The backend's id, which must be one that has accounts.
    pub backend: &'a str,
    pub name: &'a str,
    /// An existing folder to use; `None`: H7 makes one.
    pub folder: Option<&'a Path>,
    /// The provider's folder variable as this process has it.
    pub main: Option<&'a OsStr>,
    /// What a chosen `folder` must stay out of.
    pub around: Around<'a>,
}

impl AccountsFile {
    /// `home` is `H7_HOME` (`h7_config::h7_home()`).
    pub fn new(home: &Path) -> AccountsFile {
        AccountsFile {
            home: folder::plain(home),
        }
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub fn path(&self) -> PathBuf {
        self.home.join(FILE)
    }

    /// The accounts as the file has them now; none when there is no file. A
    /// file that cannot be read is an error, never "none".
    pub fn read(&self) -> Result<Accounts> {
        let unreadable = |e: io::Error| AccountsError::Unreadable {
            at: e.kind().to_string(),
            why: e.to_string(),
        };
        let path = self.path();
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(self.none());
            }
            Err(e) => return Err(unreadable(e)),
        }
        // From here on "not found" is a link to nothing, not "no accounts".
        let meta = fs::metadata(&path).map_err(unreadable)?;
        let wrong = |why: &str| AccountsError::Unreadable {
            at: why.to_owned(),
            why: why.to_owned(),
        };
        if !meta.is_file() {
            return Err(wrong("it is not a file"));
        }
        let mut bytes = Vec::new();
        File::open(&path)
            .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
            .map_err(unreadable)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(wrong("it is too large"));
        }
        let text = String::from_utf8(bytes).map_err(|_| wrong("it is not UTF-8 text"))?;
        Accounts::parse(&text, &self.home)
    }

    /// What a home without the file has: only main logins.
    pub fn none(&self) -> Accounts {
        Accounts::none(&self.home)
    }

    /// Reads the file, lets `change` change it, and replaces it, all under
    /// the lock: a second H7 waits, and both changes are kept. After an
    /// error, from `change` or from the disk, the file is as it was.
    ///
    /// Keep questions and logins out of `change`: everybody else waits.
    pub fn update<T>(&self, change: impl FnOnce(&mut Accounts) -> Result<T>) -> Result<T> {
        folder::private_dirs(&self.home).map_err(AccountsError::NotSaved)?;
        let lock = self.lock().map_err(AccountsError::NotSaved)?;
        let mut accounts = self.read()?;
        accounts.settle_here();
        let before = accounts.clone();
        let done = change(&mut accounts)?;
        if accounts != before {
            self.write(&accounts)?;
        }
        drop(lock);
        Ok(done)
    }

    /// Adds an account that is not signed in yet: checks its name and
    /// folder, makes the folder unless one was chosen, marks it and saves
    /// the entry. After an error no folder and no marker is left behind.
    pub fn add(&self, new: &NewAccount) -> Result<Account> {
        let mut made: Option<(PathBuf, bool)> = None;
        let added = self.update(|accounts| {
            let name = accounts.check_new(new.backend, new.name, new.main)?;
            let id = loop {
                let id = AccountId::random(new.backend).map_err(AccountsError::NotSaved)?;
                let taken = accounts.get(id.as_str()).is_some()
                    || self.home.join(folder::FOLDERS).join(id.as_str()).exists();
                if !taken {
                    break id;
                }
            };
            let not_writable = |source| AccountsError::NotWritable {
                name: name.clone(),
                source,
            };
            let folder = match new.folder {
                None => folder::make(&self.home, &id).map_err(not_writable)?,
                Some(chosen) => {
                    let folder = accounts.check_folder(chosen, new.main, &new.around, None)?;
                    if !matches!(folder::marker(&folder), Ok(None)) {
                        return Err(AccountsError::BadFolder {
                            folder,
                            why: "it has another account's .h7-account file".to_owned(),
                        });
                    }
                    folder::mark(&folder, &id).map_err(not_writable)?;
                    folder
                }
            };
            made = Some((folder.clone(), new.folder.is_none()));
            // H7_HOME itself may be a path the file cannot hold.
            if folder.to_str().is_none() {
                return Err(AccountsError::BadFolder {
                    folder,
                    why: "accounts.toml cannot hold this path".to_owned(),
                });
            }
            folder::writable(&folder).map_err(not_writable)?;
            accounts.push(id.clone(), name, folder, new.folder.is_none(), new.main)?;
            let added = accounts.get(id.as_str()).cloned();
            added.ok_or(AccountsError::UnknownId(id.into()))
        });
        if let (Err(_), Some((folder, by_h7))) = (&added, made) {
            folder::unmake(&folder, by_h7);
        }
        added
    }

    fn lock(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(self.home.join(LOCK))?;
        file.lock()?;
        Ok(file)
    }

    /// Call it with the lock held.
    fn write(&self, accounts: &Accounts) -> Result<()> {
        let text = accounts
            .to_text()
            .map_err(|e| AccountsError::NotSaved(io::Error::other(e)))?;
        let text = format!("{HEADER}{text}");
        // Never write a file the next read would refuse.
        Accounts::parse(&text, &self.home)
            .map_err(|e| AccountsError::NotSaved(io::Error::other(e)))?;
        // A link, into somebody's dotfiles say, stays one: the file it leads
        // to is replaced.
        let path =
            fs::canonicalize(self.path()).map_or_else(|_| self.path(), |p| folder::plain(&p));
        let (dir, name) = (path.parent().unwrap_or(&self.home), path.file_name());
        // Of an H7 that was killed: no one else writes while we hold the lock.
        atomic::remove_temps(dir, |of| name.is_some_and(|name| name == of));
        atomic::write(&path, text.as_bytes()).map_err(AccountsError::NotSaved)?;
        // The file is replaced already. A power loss could bring the old one
        // back; reporting that as "nothing changed" would be wrong.
        let _ = atomic::sync_dir(dir);
        Ok(())
    }
}

//! A temporary H7 home with an accounts file.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_accounts::{Account, Accounts, AccountsError, AccountsFile, Around, NewAccount};

pub struct Home {
    pub tmp: tempfile::TempDir,
    pub path: PathBuf,
    pub file: AccountsFile,
}

pub fn home() -> Home {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("h7");
    std::fs::create_dir(&path).unwrap();
    Home {
        file: AccountsFile::new(&path),
        path,
        tmp,
    }
}

pub fn new<'a>(backend: &'a str, name: &'a str) -> NewAccount<'a> {
    NewAccount {
        backend,
        name,
        folder: None,
        main: None,
        around: Around::default(),
    }
}

impl Home {
    pub fn read(&self) -> Accounts {
        self.file.read().unwrap()
    }

    /// Adds an account and confirms its login.
    pub fn ready(&self, backend: &str, name: &str) -> Account {
        let id = self.file.add(&new(backend, name)).unwrap().id;
        self.sign_in(id.as_str());
        self.read().get(id.as_str()).unwrap().clone()
    }

    pub fn sign_in(&self, id: &str) {
        let count = self.file.update(|a| a.begin_login(id)).unwrap();
        self.file.update(|a| a.end_login(id, count)).unwrap();
    }

    pub fn add_in(&self, name: &str, folder: &Path) -> Result<Account, AccountsError> {
        self.add_around(name, folder, None, Around::default())
    }

    pub fn add_around(
        &self,
        name: &str,
        folder: &Path,
        main: Option<&OsStr>,
        around: Around,
    ) -> Result<Account, AccountsError> {
        self.file.add(&NewAccount {
            backend: "claude",
            name,
            folder: Some(folder),
            main,
            around,
        })
    }

    pub fn text(&self) -> String {
        std::fs::read_to_string(self.file.path()).unwrap()
    }

    /// Puts `text` into the file, whatever it is.
    pub fn write(&self, text: &str) {
        std::fs::write(self.file.path(), text).unwrap();
    }

    /// The path of a new folder outside the home.
    pub fn outside(&self, name: &str) -> PathBuf {
        let path = self.tmp.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}

/// A copy of a folder with everything in it, as somebody backs up a home.
pub fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

pub fn code<T: std::fmt::Debug>(result: Result<T, AccountsError>) -> &'static str {
    result.unwrap_err().code()
}
